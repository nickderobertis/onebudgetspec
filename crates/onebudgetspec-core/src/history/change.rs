//! One change's result judged by the one definition of worse: [`change`] gives the
//! `history-change` document, which a pull request's report states as its flags and which
//! follows the change after it lands.
//!
//! # Before it lands
//!
//! The change's newest result is judged against the base history as it stood before the
//! change landed, so that reading never moves later. A row's `change` is of kind
//! [`ChangeKind::Result`]: the result outside its expected range. It reads
//!
//! - `worse` when that change is adverse and the budget is commit related;
//! - `accepted` instead when the change's own limit is looser than the base's newest and
//!   the result is within it: its `regression` has that state, the change as what closed
//!   it and both limits; an open regression on the base that the loosened limit takes in
//!   is accepted so too. Over the new limit it still reads `worse`;
//! - `better` when the change is an improvement, else `normal`;
//! - `learning` with no baseline and no change where the result measures something else
//!   than the base's newest stretch: it carries `remeasured` with what differs and, where
//!   the base had a regression open, that regression as closed by this change. A
//!   `learning` or `unmeasured` row says why in `reason`.
//!
//! Every other row carries the latest regression of its newest stretch on the base, open
//! or closed, which by itself does not make the row worse. A budget the newest base run
//! declares with a regression open, and the change's result does not declare, is listed in
//! `removed` with that regression; it is in no row and no count.
//!
//! # After it lands
//!
//! Given its landed commit, each row keeps the reading taken before landing, and its state
//! follows the base:
//!
//! - a regression that opened at that commit gives its state: `worse` while open, `fixed`
//!   or `accepted` once it closed so, and `normal`, carrying `removed`, once a later base
//!   commit no longer declares the budget while it is open;
//! - once a later base commit measures the budget differently, or no longer declares it, a
//!   row still reading `worse` reads `normal` and carries `remeasured` or `removed` with
//!   that commit, whether or not the confirming results had all arrived;
//! - once the base has `min_measurements_after` later distinct measurements, replays not
//!   among them, and no regression opened there, a row still reading `worse` reads
//!   `normal` and carries [`Unconfirmed`]: the value that first read worse beside the
//!   base's level since.
//!
//! `worse` counts only rows still worse.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::regressions::{Level, changed};
use super::rows::{budget_row, rank, read_as_removed, totals};
use super::{
    Base, BudgetHistory, BudgetRow, BudgetState, Change, Commit, Current, History, LimitChange,
    ListingIncomplete, MeasuredAs, NOT_COMPARABLE, PastFoldLimit, Reading, Regression,
    RegressionState, Remeasured, SavedRuns, Standing, Step, Stretch, Suspects, Totals, Unconfirmed,
    Window, analyse, open_regression,
};
use crate::comparison::{self, precedence};
use crate::config::Analysis;
use crate::measured::MeasuredRun;
use crate::{Direction, ListedBudget, Verdict, judge};

// llmlint: ignore-block[invalid_states_unrepresentable] These are the `history-change` shapes the history contract fixes (`{analysis, unit, ref, head?, commit?, state, reason?, totals, rows, removed, next_cursor?}` and `removed: [{file, id, measure_unit, direction, regression}]`), named and typed as it states them; `head` is a commit hash as the version control system gives it, and every other value is derived by `change` from runs `validate_run` accepted.
/// What `history-change` is asked about: a change, by the reference it is known by, its head
/// commit, and once it has landed, the base commit it landed as.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeQuery {
    /// What the change is known by, such as its pull request.
    pub reference: String,
    /// Its head commit, whose newest result is judged.
    pub head: Option<String>,
    /// The base commit it landed as; `None` before it lands.
    pub commit: Option<String>,
}

impl ChangeQuery {
    /// The change `reference`, not yet landed, its head not given.
    #[must_use]
    pub fn new(reference: impl Into<String>) -> Self {
        Self {
            reference: reference.into(),
            head: None,
            commit: None,
        }
    }

    /// The same change, its head commit `sha`.
    #[must_use]
    pub fn head(mut self, sha: impl Into<String>) -> Self {
        self.head = Some(sha.into());
        self
    }

    /// The same change, landed as base commit `sha`.
    #[must_use]
    pub fn landed(mut self, sha: impl Into<String>) -> Self {
        self.commit = Some(sha.into());
        self
    }
}

/// Whether a change has a result to judge.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChangeState {
    /// Its result holds a value for at least one budget.
    Measured,
    /// No result exists yet for the head it was asked about.
    Pending,
    /// Its result holds no value for any budget.
    Unmeasured,
    /// Its result, or the commit it was asked about, cannot be judged; `reason` says why.
    Unavailable,
}

/// A budget the base declared with a regression open that the change's result does not
/// declare, because the change removed, renamed or moved it.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemovedBudget {
    /// Its budgets file.
    pub file: String,
    /// Its id.
    pub id: String,
    /// The unit of its figure.
    pub measure_unit: String,
    /// Its direction.
    pub direction: Direction,
    /// The regression open on the base.
    pub regression: Regression,
}

impl RemovedBudget {
    /// Budget `id` of `file`, measured in `measure_unit` under `direction`, worse on the base
    /// by `regression`.
    #[must_use]
    pub fn new(
        file: impl Into<String>,
        id: impl Into<String>,
        measure_unit: impl Into<String>,
        direction: Direction,
        regression: Regression,
    ) -> Self {
        Self {
            file: file.into(),
            id: id.into(),
            measure_unit: measure_unit.into(),
            direction,
            regression,
        }
    }
}

/// The `history-change` document: one change's result judged against the base, and,
/// after it lands, followed.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "history-change")]
pub struct HistoryChange {
    /// The settings it was judged by.
    pub analysis: Analysis,
    /// What its budgets are of, such as its repository.
    pub unit: String,
    /// What the change is known by.
    #[serde(rename = "ref")]
    pub reference: String,
    /// The head commit whose result is judged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// The base commit it landed as.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<Commit>,
    /// Whether it has a result to judge.
    pub state: ChangeState,
    /// Why, for a change unavailable or pending.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// How many rows are in each state.
    pub totals: Totals,
    /// One row per budget the change's result declares, ranked.
    pub rows: Vec<BudgetRow>,
    /// The budgets worse on the base that the change's result does not declare.
    pub removed: Vec<RemovedBudget>,
    /// Where the next page starts; `None` on the last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// Set where its base history is unavailable because more base pushes follow its newest
    /// checkpoint than a reader folds: it then holds no rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub past_fold_limit: Option<PastFoldLimit>,
    /// Set where its base history is unavailable because the listing of its base pushes stopped
    /// short: it then holds no rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listing_incomplete: Option<ListingIncomplete>,
}

// llmlint: ignore-end[invalid_states_unrepresentable]

/// How one row of a change was judged, beside the row itself.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Judged {
    pub row: BudgetRow,
    /// The limits from and to, where this change's own loosening accepted the row.
    pub accepted: Option<(f64, f64)>,
    /// What this change measures differently from the base's newest stretch, where it does.
    pub remeasured_here: Option<Remeasured>,
}

/// A change judged: the document, and how each row was judged.
pub(crate) struct Judgement {
    pub document: HistoryChange,
    pub judged: Vec<Judged>,
}

/// The `history-change` document of the change `query` names, from `base`'s commits and the
/// `saved` runs, judged by `analysis`'s values and stating them, its rows of `unit`. The
/// change's result is the newest valid run of its head among `saved`; with no head, once
/// landed, the base run of its commit.
#[must_use]
pub fn change(
    base: &Base,
    saved: &SavedRuns,
    query: &ChangeQuery,
    analysis: &Analysis,
    unit: &str,
) -> HistoryChange {
    let sha = query.head.as_deref().or(query.commit.as_deref());
    let result = sha.map_or(Ok(None), |sha| result_of(base, saved, sha));
    judge_change(base, saved, result, query, analysis, unit).document
}

/// The change's result among `saved`: the run of `sha` that counts, by the precedence a
/// history picks by; `None` when there is none, or why every one there is not valid.
fn result_of<'a>(
    base: &Base,
    saved: &'a SavedRuns,
    sha: &str,
) -> Result<Option<&'a MeasuredRun>, String> {
    let mut invalid = None;
    let mut chosen: Option<&MeasuredRun> = None;
    for entry in &saved.entries {
        let Ok(run) = &entry.run else { continue };
        let stated = &run.run;
        if stated.head_sha != sha
            || stated.repository != base.repository
            || stated.base_ref != base.base_ref
        {
            continue;
        }
        if let Err(reason) = comparison::validate_run(stated) {
            invalid.get_or_insert(reason);
            continue;
        }
        if chosen.is_none_or(|held| precedence(stated) > precedence(&held.run)) {
            chosen = Some(run);
        }
    }
    match (chosen, invalid) {
        (Some(run), _) => Ok(Some(run)),
        (None, Some(reason)) => Err(reason),
        (None, None) => Ok(None),
    }
}

impl Judgement {
    fn alone(document: HistoryChange) -> Self {
        Self {
            document,
            judged: Vec::new(),
        }
    }
}

/// [`change`] with the change's result given: `Ok(None)` when there is none yet, `Err` with
/// why it is not valid.
pub(crate) fn judge_change(
    base: &Base,
    saved: &SavedRuns,
    result: Result<Option<&MeasuredRun>, String>,
    query: &ChangeQuery,
    analysis: &Analysis,
    unit: &str,
) -> Judgement {
    judge_change_over(&Runs { base, saved }, result, query, analysis, unit)
}

/// What a change is judged over: a base branch's history, analysed as it stood before a base
/// position or whole.
pub(crate) trait BaseHistoryOf {
    fn base(&self) -> &Base;
    /// `each` of the history, as it stood before base position `landed` (or whole, for
    /// `None`) with `current` judged against it, of every budget `keep` passes, by file then
    /// id. `keep` is given a budget's file, its id, and whether the history's newest run
    /// declares it, which every budget it counts as declared is.
    fn each_budget<R: Send>(
        &self,
        landed: Option<usize>,
        current: Option<&MeasuredRun>,
        settings: &super::AnalysisSettings,
        keep: impl Fn(&str, &str, bool) -> bool,
        each: impl Fn(&BudgetHistory) -> R + Sync,
    ) -> Vec<R>;
}

struct Runs<'a> {
    base: &'a Base,
    saved: &'a SavedRuns,
}

impl Runs<'_> {
    fn analysed(
        &self,
        landed: Option<usize>,
        current: Option<&MeasuredRun>,
        settings: &super::AnalysisSettings,
    ) -> History {
        match landed {
            Some(position) => {
                let before = Base {
                    repository: self.base.repository.clone(),
                    base_ref: self.base.base_ref.clone(),
                    commits: self.base.commits[position + 1..].to_vec(),
                };
                analyse(&before, self.saved, current, settings)
            }
            None => analyse(self.base, self.saved, current, settings),
        }
    }
}

impl BaseHistoryOf for Runs<'_> {
    fn base(&self) -> &Base {
        self.base
    }

    /// Every budget's history is worked out at once, as [`analyse`] works it out, and those
    /// `keep` passes are each handed to `each`.
    fn each_budget<R: Send>(
        &self,
        landed: Option<usize>,
        current: Option<&MeasuredRun>,
        settings: &super::AnalysisSettings,
        keep: impl Fn(&str, &str, bool) -> bool,
        each: impl Fn(&BudgetHistory) -> R + Sync,
    ) -> Vec<R> {
        self.analysed(landed, current, settings)
            .budgets
            .iter()
            .filter(|budget| keep(&budget.file, &budget.id, budget.declared()))
            .map(each)
            .collect()
    }
}

impl BaseHistoryOf for super::Held {
    fn base(&self) -> &Base {
        &self.base
    }

    /// Only the budgets `keep` passes are worked out, one at a time.
    fn each_budget<R: Send>(
        &self,
        landed: Option<usize>,
        current: Option<&MeasuredRun>,
        settings: &super::AnalysisSettings,
        keep: impl Fn(&str, &str, bool) -> bool,
        each: impl Fn(&BudgetHistory) -> R + Sync,
    ) -> Vec<R> {
        self.analyse_each(landed, current, settings, false, keep, |budget| {
            each(&budget)
        })
    }
}

/// What the base as it stood before a change landed gives of one budget: the row of one
/// its result declares, or of one only the base declares, what the change removes.
enum BeforeOf {
    Declared(usize, Box<Judged>),
    Removed(Option<Box<RemovedBudget>>),
}

/// [`judge_change`] over any [`BaseHistoryOf`], such as what a cache holds.
pub(crate) fn judge_change_over(
    history: &impl BaseHistoryOf,
    result: Result<Option<&MeasuredRun>, String>,
    query: &ChangeQuery,
    analysis: &Analysis,
    unit: &str,
) -> Judgement {
    let base = history.base();
    let mut document = HistoryChange {
        analysis: analysis.clone(),
        unit: unit.to_owned(),
        reference: query.reference.clone(),
        head: query.head.clone(),
        commit: None,
        state: ChangeState::Pending,
        reason: None,
        totals: Totals::default(),
        rows: Vec::new(),
        removed: Vec::new(),
        next_cursor: None,
        past_fold_limit: None,
        listing_incomplete: None,
    };
    let unavailable = |mut document: HistoryChange, reason: String| {
        document.state = ChangeState::Unavailable;
        document.reason = Some(reason);
        Judgement::alone(document)
    };
    let landed = match &query.commit {
        None => None,
        Some(sha) => match base.commits.iter().position(|commit| commit.sha == *sha) {
            Some(position) => Some(position),
            None => {
                return unavailable(
                    document,
                    format!("commit {sha} is not on {}", base.base_ref),
                );
            }
        },
    };
    document.commit = landed.map(|position| base.commits[position].clone());
    let current = match result {
        Ok(Some(run)) => run,
        Ok(None) => {
            document.reason = Some(match (&query.head, &query.commit) {
                (Some(head), _) | (None, Some(head)) => format!("no result for {head} yet"),
                (None, None) => "no head was given".to_owned(),
            });
            return Judgement::alone(document);
        }
        Err(reason) => return unavailable(document, format!("its result is not valid: {reason}")),
    };
    if let Err(reason) = comparison::validate_run(&current.run) {
        return unavailable(document, format!("its result is not valid: {reason}"));
    }
    // The base as it stood before the change landed, so its reading never moves later. Only
    // the budgets the result declares and those the base's newest run declares that it does
    // not are worked out, each in turn.
    let settings = analysis.values();
    let closer = closer(current, document.commit.as_ref());
    let reading = BeforeLanding {
        settings: &settings,
        current,
        unit,
        closer: &closer,
        remeasured_by: document.commit.as_ref().map(|commit| Suspects {
            commits: vec![commit.clone()],
            total: 1,
            span: None,
        }),
    };
    let (mut judged, removed) = judge_before(history, landed, &reading);
    document.removed = removed;
    if let (Some(position), Some(commit)) = (landed, &document.commit) {
        follow_landed(history, &settings, (position, commit), &mut judged);
    }
    document.state = if judged.iter().any(|judged| judged.row.current.is_some()) {
        ChangeState::Measured
    } else {
        ChangeState::Unmeasured
    };
    let mut rows: Vec<BudgetRow> = judged.iter().map(|judged| judged.row.clone()).collect();
    rank(&mut rows);
    document.totals = totals(&rows);
    document.rows = rows;
    Judgement { document, judged }
}

/// How each budget the change's result declares was judged over the base as it stood
/// before base position `landed`, in the order it declares them, and what the change removes:
/// only those budgets and the ones the base's newest run declares are worked out, each in
/// turn.
fn judge_before(
    history: &impl BaseHistoryOf,
    landed: Option<usize>,
    reading: &BeforeLanding<'_>,
) -> (Vec<Judged>, Vec<RemovedBudget>) {
    let catalog = &reading.current.run.catalog;
    let declared: HashMap<(&str, &str), usize> = catalog
        .iter()
        .enumerate()
        .map(|(index, budget)| ((budget.file.as_str(), budget.id.as_str()), index))
        .collect();
    let mut rows: Vec<Option<Judged>> = vec![None; catalog.len()];
    let mut removed = Vec::new();
    for before in history.each_budget(
        landed,
        Some(reading.current),
        reading.settings,
        |file, id, newest| newest || declared.contains_key(&(file, id)),
        |budget| match declared.get(&(budget.file.as_str(), budget.id.as_str())) {
            Some(index) => BeforeOf::Declared(
                *index,
                Box::new(reading.judge(&catalog[*index], Some(budget))),
            ),
            None => BeforeOf::Removed(removed_by_change(budget).map(Box::new)),
        },
    ) {
        match before {
            BeforeOf::Declared(index, judged) => rows[index] = Some(*judged),
            BeforeOf::Removed(gone) => removed.extend(gone.map(|gone| *gone)),
        }
    }
    let judged = rows
        .into_iter()
        .zip(catalog)
        .map(|(judged, budget)| judged.unwrap_or_else(|| reading.judge(budget, None)))
        .collect();
    (judged, removed)
}

/// Follow each of `judged`, a change that landed as `landed`, its base position and
/// commit, over the whole base's history, working out only the budgets of its rows.
fn follow_landed(
    history: &impl BaseHistoryOf,
    settings: &super::AnalysisSettings,
    (position, commit): (usize, &Commit),
    judged: &mut [Judged],
) {
    let positions: HashMap<&str, usize> = history
        .base()
        .commits
        .iter()
        .enumerate()
        .map(|(at, commit)| (commit.sha.as_str(), at))
        .collect();
    let following = Following {
        positions: &positions,
        landed: position,
        commit,
        min_after: settings.min_measurements_after,
    };
    let rows: HashMap<(&str, &str), usize> = judged
        .iter()
        .enumerate()
        .map(|(index, judged)| ((judged.row.file.as_str(), judged.row.id.as_str()), index))
        .collect();
    let followed = history.each_budget(
        None,
        None,
        settings,
        |file, id, _| rows.contains_key(&(file, id)),
        |budget| {
            let index = *rows.get(&(budget.file.as_str(), budget.id.as_str()))?;
            let mut row = judged[index].row.clone();
            following.follow(&mut row, budget);
            Some((index, row))
        },
    );
    for (index, row) in followed.into_iter().flatten() {
        judged[index].row = row;
    }
}

/// What closes a regression this change ends: its landed commit, else its head as its
/// result states it.
fn closer(current: &MeasuredRun, landed: Option<&Commit>) -> Suspects {
    let commit = landed.cloned().unwrap_or_else(|| {
        Commit::new(
            current.run.head_sha.clone(),
            "",
            "",
            super::completed(&current.run),
        )
    });
    Suspects {
        commits: vec![commit],
        total: 1,
        span: None,
    }
}

/// What a change whose result does not declare `budget` removes: the regression open on it,
/// where the newest base run declares it with one open.
fn removed_by_change(budget: &BudgetHistory) -> Option<RemovedBudget> {
    if !budget.declared() {
        return None;
    }
    let newest = budget.newest()?;
    let open = open_regression(budget)?;
    Some(RemovedBudget::new(
        budget.file.clone(),
        budget.id.clone(),
        newest.budget.unit.clone(),
        newest.budget.direction,
        open.clone(),
    ))
}

/// What each row of a change is read with, before it lands.
struct BeforeLanding<'a> {
    settings: &'a super::AnalysisSettings,
    current: &'a MeasuredRun,
    unit: &'a str,
    closer: &'a Suspects,
    /// The commits a change of what is measured is dated by, once landed.
    remeasured_by: Option<Suspects>,
}

impl BeforeLanding<'_> {
    /// The row of `budget`, as the change's result declares it, and how it was judged, from
    /// its `history` on the base, where the base holds it.
    fn judge(&self, budget: &ListedBudget, history: Option<&BudgetHistory>) -> Judged {
        let window = Window::ending(super::completed(&self.current.run));
        let mut row = history
            .and_then(|history| budget_row(self.settings, history, self.unit, &window))
            .unwrap_or_else(|| fresh_row(self.unit, budget));
        self.declared_as(&mut row, budget);
        let mut judged = Judged {
            row,
            accepted: None,
            remeasured_here: None,
        };
        let newest = history.and_then(BudgetHistory::newest);
        let current = history.and_then(|history| history.current.as_ref());
        let row = &mut judged.row;
        row.regression = newest.and_then(|stretch| stretch.regressions.last().cloned());
        row.removed = None;
        row.reason = None;
        row.unconfirmed = None;
        let Some(Current { reading, standing }) = current else {
            unjudged(row, "no base run measures it", BudgetState::Learning);
            return judged;
        };
        let at = match reading {
            Reading::Value { at, .. } => Some(*at),
            Reading::Absent { .. } => None,
        };
        row.measured_at = at;
        match standing {
            Standing::Unjudged { reason } if reason == NOT_COMPARABLE => {
                if let (Some(stretch), Some(history), Some(at)) = (newest, history, at) {
                    self.remeasure(row, history, stretch, budget, at);
                    judged.remeasured_here.clone_from(&row.remeasured);
                }
            }
            Standing::Unjudged { reason } => {
                let state = if at.is_some() {
                    BudgetState::Learning
                } else {
                    BudgetState::Unmeasured
                };
                unjudged(row, reason, state);
            }
            Standing::Judged { position, change } => {
                row.position = Some(*position);
                judged.accepted = self.judged(row, newest, change.as_ref());
            }
        }
        judged
    }

    /// Give `row` what the change's result declares and measured of its budget.
    fn declared_as(&self, row: &mut BudgetRow, budget: &ListedBudget) {
        let (file, id) = (budget.file.as_str(), budget.id.as_str());
        let extras = self.current.budget_extras(file, id).cloned();
        row.labels.clone_from(&budget.labels);
        row.description.clone_from(&budget.description);
        row.measure_unit.clone_from(&budget.unit);
        row.direction = budget.direction;
        row.limit = budget.threshold;
        if let Some(extras) = extras {
            row.commit_related = extras.commit_related;
            if extras.link.is_some() {
                row.link = extras.link;
            }
        } else {
            row.commit_related = true;
        }
        let result = self
            .current
            .run
            .results
            .results
            .iter()
            .find(|result| result.file == file && result.id == id);
        row.current = result.and_then(|result| result.actual);
        row.over_limit = row
            .current
            .map(|value| judge(budget.direction, budget.threshold, value).0 == Verdict::Over);
        let own = self.current.extras(file, id);
        row.result_link = own.and_then(|extras| extras.link.clone());
        row.samples = own.and_then(super::sample_range);
        row.change = None;
        row.suspects = None;
        row.position = None;
    }

    /// Read `row`, comparable with its newest base stretch, by the result's `change`; the
    /// limits from and to where this change's own loosening accepts it.
    fn judged(
        &self,
        row: &mut BudgetRow,
        newest: Option<&Stretch>,
        change: Option<&Change>,
    ) -> Option<(f64, f64)> {
        let stretch = newest?;
        let direction = row.direction;
        let base_limit = stretch.budget.threshold;
        let loosened = match direction {
            Direction::Max => row.limit > base_limit,
            Direction::Min => row.limit < base_limit,
        };
        let within_new = row
            .current
            .is_some_and(|value| judge(direction, row.limit, value).0 != Verdict::Over);
        let accepts = loosened && within_new;
        let suspects = row.commit_related.then(|| self.closer.clone());
        match change {
            Some(found) if worse(direction, found.amount) > 0.0 => {
                row.change = Some(found.clone());
                row.suspects.clone_from(&suspects);
                if accepts {
                    let step = row.baseline.as_ref()?;
                    row.state = BudgetState::Accepted;
                    row.regression = Some(Regression {
                        state: RegressionState::Accepted,
                        opened_at: found.began_at,
                        gradual: false,
                        normal: level_of(step),
                        noise_ratio: found.noise_ratio,
                        amount: found.amount,
                        percent: found.percent,
                        suspects,
                        saved_steps: None,
                        closed_at: Some(found.began_at),
                        closed_by: Some(self.closer.clone()),
                        limit: Some(LimitChange {
                            from: base_limit,
                            to: row.limit,
                        }),
                    });
                    return Some((base_limit, row.limit));
                }
                row.state = BudgetState::Worse;
            }
            Some(found) => {
                row.change = Some(found.clone());
                row.suspects = suspects;
                row.state = BudgetState::Better;
            }
            None => {
                row.state = BudgetState::Normal;
                // An open regression on the base that this change's loosened limit takes in.
                if accepts && let Some(open) = row.regression.as_mut().filter(|open| open.is_open())
                {
                    open.state = RegressionState::Accepted;
                    open.closed_at = row.measured_at;
                    open.closed_by = Some(self.closer.clone());
                    open.limit = Some(LimitChange {
                        from: base_limit,
                        to: row.limit,
                    });
                    row.state = BudgetState::Accepted;
                    return Some((base_limit, row.limit));
                }
            }
        }
        None
    }

    /// Read `row`, whose result measures something else than its newest base `stretch`, as
    /// learning, carrying what this change measures differently.
    fn remeasure(
        &self,
        row: &mut BudgetRow,
        history: &BudgetHistory,
        stretch: &Stretch,
        budget: &ListedBudget,
        at: DateTime<Utc>,
    ) {
        let commits = self.remeasured_by.clone();
        let closed_by = commits.clone().unwrap_or_else(|| self.closer.clone());
        let regression = open_regression(history).cloned().map(|mut open| {
            open.state = RegressionState::MeasuredDifferently;
            open.closed_at = Some(at);
            open.closed_by = Some(closed_by);
            open
        });
        row.remeasured = Some(Remeasured {
            at,
            changed: changed(&stretch.budget, budget),
            from: MeasuredAs {
                measure_unit: stretch.budget.unit.clone(),
                direction: stretch.budget.direction,
            },
            commits,
            regression,
        });
        row.regression = None;
        unjudged(row, NOT_COMPARABLE, BudgetState::Learning);
    }
}

/// Mark `row` unjudged in `state`, for `reason`: no baseline and no change.
fn unjudged(row: &mut BudgetRow, reason: &str, state: BudgetState) {
    row.state = state;
    row.reason = Some(reason.to_owned());
    row.baseline = None;
    row.previous = None;
    row.position = None;
    row.change = None;
    row.suspects = None;
}

/// The row of a budget no base run holds, before the change's result fills it in.
fn fresh_row(unit: &str, budget: &ListedBudget) -> BudgetRow {
    let mut path: Vec<String> = budget.file.split('/').map(str::to_owned).collect();
    path.pop();
    BudgetRow {
        unit: unit.to_owned(),
        file: budget.file.clone(),
        id: budget.id.clone(),
        path,
        labels: Vec::new(),
        description: None,
        measure_unit: budget.unit.clone(),
        direction: budget.direction,
        limit: budget.threshold,
        state: BudgetState::Learning,
        reason: None,
        commit_related: true,
        link: None,
        current: None,
        measured_at: None,
        result_link: None,
        samples: None,
        over_limit: None,
        position: None,
        baseline: None,
        previous: None,
        change: None,
        regression: None,
        unconfirmed: None,
        remeasured: None,
        removed: None,
        suspects: None,
        trend: Vec::new(),
    }
}

fn level_of(step: &Step) -> Level {
    Level {
        mean: step.mean,
        noise: step.sd,
        measurements: step.measurements,
    }
}

fn worse(direction: Direction, amount: f64) -> f64 {
    match direction {
        Direction::Max => amount,
        Direction::Min => -amount,
    }
}

/// What a landed change's rows are followed with: the whole base's history.
struct Following<'a> {
    positions: &'a HashMap<&'a str, usize>,
    /// The landed commit's base position, newest first.
    landed: usize,
    commit: &'a Commit,
    min_after: u32,
}

impl Following<'_> {
    /// Follow `row` over its `budget`'s whole history on the base, keeping the reading taken
    /// before landing.
    fn follow(&self, row: &mut BudgetRow, budget: &BudgetHistory) {
        if matches!(
            row.state,
            BudgetState::Learning | BudgetState::Unmeasured | BudgetState::Accepted
        ) {
            return;
        }
        if let Some(regression) = self.opened_here(budget) {
            // A removal ends an open regression.
            if let Some(removed) = budget.removed.as_ref().filter(|_| regression.is_open()) {
                row.state = BudgetState::Normal;
                read_as_removed(row, removed);
                return;
            }
            row.state = match regression.state {
                RegressionState::Open => BudgetState::Worse,
                RegressionState::Fixed => BudgetState::Fixed,
                RegressionState::Accepted => BudgetState::Accepted,
                RegressionState::MeasuredDifferently => BudgetState::Normal,
            };
            row.regression = Some(regression.clone());
            if regression.state == RegressionState::MeasuredDifferently {
                row.remeasured = self.later_remeasure(budget).cloned();
            }
            return;
        }
        if row.state != BudgetState::Worse {
            return;
        }
        if let Some(removed) = budget
            .removed
            .as_ref()
            .filter(|removed| removed.at >= self.commit.committed_at)
        {
            read_as_removed(row, removed);
            return;
        }
        if let Some(remeasured) = self.later_remeasure(budget) {
            row.state = BudgetState::Normal;
            row.remeasured = Some(remeasured.clone());
            return;
        }
        if let Some(later) = self.unconfirmed(budget) {
            row.state = BudgetState::Normal;
            row.unconfirmed = Some(Unconfirmed {
                value: row.current.unwrap_or_default(),
                measured_at: row.measured_at.unwrap_or(self.commit.committed_at),
                later,
            });
        }
    }

    /// The regression that opened at the landed commit, in the stretch that holds it.
    fn opened_here<'h>(&self, budget: &'h BudgetHistory) -> Option<&'h Regression> {
        budget
            .stretches
            .iter()
            .flat_map(|stretch| &stretch.regressions)
            .find(|regression| {
                regression.suspects.as_ref().is_some_and(|suspects| {
                    suspects
                        .commits
                        .iter()
                        .any(|commit| commit.sha == self.commit.sha)
                })
            })
    }

    /// The change of what is measured that began the newest stretch after the landed
    /// commit, when one did.
    fn later_remeasure<'h>(&self, budget: &'h BudgetHistory) -> Option<&'h Remeasured> {
        let newest = budget.newest()?;
        let first = newest.points.first()?;
        let position = self.positions.get(first.commit.sha.as_str())?;
        (*position < self.landed)
            .then_some(newest.remeasured.as_ref())
            .flatten()
    }

    /// The base's level since the landed commit, once it holds `min_after` later distinct
    /// measurements and no regression opened there.
    fn unconfirmed(&self, budget: &BudgetHistory) -> Option<Level> {
        let newest = budget.newest()?;
        let later: Vec<f64> = newest
            .points
            .iter()
            .filter(|point| {
                self.positions
                    .get(point.commit.sha.as_str())
                    .is_some_and(|position| *position < self.landed)
            })
            .filter_map(|point| match point.reading {
                Reading::Value {
                    value,
                    replayed: false,
                    ..
                } => Some(value),
                _ => None,
            })
            .collect();
        let count = u32::try_from(later.len()).unwrap_or(u32::MAX);
        if count < self.min_after {
            return None;
        }
        Some(newest.level().map_or_else(
            || {
                let n = f64::from(count);
                let mean = later.iter().sum::<f64>() / n;
                let spread = later
                    .iter()
                    .map(|value| (value - mean).powi(2))
                    .sum::<f64>();
                Level {
                    mean,
                    noise: (spread / (n - 1.0)).sqrt(),
                    measurements: count,
                }
            },
            level_of,
        ))
    }
}
