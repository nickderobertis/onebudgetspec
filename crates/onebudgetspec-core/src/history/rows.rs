//! One row per budget, its state, the rank rows are ordered by and the totals beside them,
//! all over one [`Window`], by the rules the module documentation states under *What a row
//! shows*.

use std::cmp::Ordering;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use chrono::{DateTime, Duration, Utc};

use super::carried::EarlierLeftOut;
use super::regressions::Level;
use super::{
    AnalysisSettings, Baseline, BudgetHistory, Change, ChangeKind, History, Point, Regression,
    RegressionState, Remeasured, Removed, Step, Stretch, Suspects, steps,
};
use crate::measured::Link;
use crate::{Direction, Verdict, judge};

/// Why a budget whose earlier history its compact history left out for size is learning.
pub const HISTORY_LEFT_OUT: &str = "earlier history left out for size";

/// The default window: the last this many days.
pub const WINDOW_DAYS: u32 = 7;
/// The most points a row's trend holds.
pub const TREND_POINTS: usize = 60;

/// What a row shows, sends and counts: `since` to `until`, both included. It never limits
/// what is analysed.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Window {
    /// Its start.
    pub since: DateTime<Utc>,
    /// Its end.
    pub until: DateTime<Utc>,
}

impl Window {
    /// `since` to `until`.
    #[must_use]
    pub fn new(since: DateTime<Utc>, until: DateTime<Utc>) -> Self {
        Self { since, until }
    }

    /// The default: the [`WINDOW_DAYS`] days up to `until`.
    #[must_use]
    pub fn ending(until: DateTime<Utc>) -> Self {
        Self::days(until, WINDOW_DAYS)
    }

    /// The `days` days up to `until`, from the earliest time there is where they reach
    /// further back.
    #[must_use]
    pub fn days(until: DateTime<Utc>, days: u32) -> Self {
        let since = until
            .checked_sub_signed(Duration::days(i64::from(days)))
            .unwrap_or(DateTime::<Utc>::MIN_UTC);
        Self::new(since, until)
    }

    /// Whether `at` is inside it.
    #[must_use]
    pub fn contains(&self, at: DateTime<Utc>) -> bool {
        self.since <= at && at <= self.until
    }
}

// llmlint: ignore-block[invalid_states_unrepresentable] These are the shapes the history contract fixes for every later part (`BudgetRow`, `Totals`, `trend`, `samples`, `unconfirmed`), named and typed as it states them: `commit_related` and `over_limit` are booleans there and each value is a valid state, and every member is derived by `row` from a history `analyse` found.
/// A budget's one state. Only [`BudgetState::Worse`] asks for attention.
#[non_exhaustive]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum BudgetState {
    /// A regression is open, whatever its age.
    Worse,
    /// Its latest regression was fixed inside the window.
    Fixed,
    /// Its latest regression was accepted inside the window.
    Accepted,
    /// Its change inside the window is an improvement.
    Better,
    /// Anything else.
    Normal,
    /// Too few measurements for a baseline, or statistics past the finite range.
    Learning,
    /// No result in the analysed history.
    Unmeasured,
}

impl BudgetState {
    /// Every state, in the order a row takes the first that holds.
    pub const ALL: [Self; 7] = [
        Self::Unmeasured,
        Self::Learning,
        Self::Worse,
        Self::Fixed,
        Self::Accepted,
        Self::Better,
        Self::Normal,
    ];

    /// Its name in a document.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Worse => "worse",
            Self::Fixed => "fixed",
            Self::Accepted => "accepted",
            Self::Better => "better",
            Self::Normal => "normal",
            Self::Learning => "learning",
            Self::Unmeasured => "unmeasured",
        }
    }
}

/// The smallest and largest of a measurement's samples, and how many it took.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SampleRange {
    /// How many samples.
    pub count: u32,
    /// The smallest.
    pub low: f64,
    /// The largest.
    pub high: f64,
}

/// A new result outside its expected range that later ones have not confirmed. Filled in by
/// a later part; `None` here.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Unconfirmed {
    /// The figure.
    pub value: f64,
    /// Its time.
    pub measured_at: DateTime<Utc>,
    /// The level of the results after it.
    pub later: Level,
}

/// One point of a row's trend.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrendPoint {
    /// Its time.
    pub at: DateTime<Utc>,
    /// Its figure.
    pub value: f64,
    /// The index of its step in the newest stretch; `None` before a baseline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<usize>,
}

/// One budget's row: one state and the one change it shows.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BudgetRow {
    /// What it is a budget of, such as its repository: the first tie-break of the rank.
    pub unit: String,
    /// Its budgets file.
    pub file: String,
    /// Its id.
    pub id: String,
    /// The folder segments of its budgets file.
    pub path: Vec<String>,
    /// Its labels.
    pub labels: Vec<String>,
    /// Its description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The unit of its figure.
    pub measure_unit: String,
    /// Its direction.
    pub direction: Direction,
    /// Its limit.
    pub limit: f64,
    /// Its state.
    pub state: BudgetState,
    /// Why, for one learning or unmeasured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Whether commits cause its figure.
    pub commit_related: bool,
    /// Its own link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<Link>,
    /// Its latest figure inside the window, else its latest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<f64>,
    /// The time of `current`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_at: Option<DateTime<Utc>>,
    /// `current`'s own link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_link: Option<Link>,
    /// `current`'s samples.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub samples: Option<SampleRange>,
    /// Whether `current` is over its limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub over_limit: Option<bool>,
    /// `current` from the baseline in signed multiples of its noise, positive meaning worse
    /// whatever the unit or direction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<f64>,
    /// The newest step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<Step>,
    /// The step before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<Step>,
    /// The one change it shows: its open regression's, else the largest substantial change
    /// that began inside the window, the newest on a tie.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<Change>,
    /// Its open regression, or the one fixed or accepted inside the window that gives its
    /// state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regression: Option<Regression>,
    /// Filled in by a later part; `None` here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unconfirmed: Option<Unconfirmed>,
    /// The newest change of what it measures in the analysed history, whatever the window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remeasured: Option<Remeasured>,
    /// Where it was removed, for a budget asked about by file and id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<Removed>,
    /// The commits suspected of `change`; `None` for a budget that is not commit related.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suspects: Option<Suspects>,
    /// Its figures inside the window and the newest stretch, at most [`TREND_POINTS`].
    pub trend: Vec<TrendPoint>,
}

impl BudgetRow {
    /// What it ranks by: its change's size in multiples of noise.
    #[must_use]
    pub fn noise_ratio(&self) -> Option<f64> {
        self.change.as_ref().map(|change| change.noise_ratio)
    }
}

/// How many budgets are in each state, and over their limit.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Totals {
    /// Every budget.
    pub budgets: u32,
    /// Worse.
    pub worse: u32,
    /// Fixed.
    pub fixed: u32,
    /// Accepted.
    pub accepted: u32,
    /// Better.
    pub better: u32,
    /// Normal.
    pub normal: u32,
    /// Learning.
    pub learning: u32,
    /// Unmeasured.
    pub unmeasured: u32,
    /// Over their limit now.
    pub over_limit: u32,
}

impl Totals {
    /// How many budgets are in `state`.
    #[must_use]
    pub fn of(&self, state: BudgetState) -> u32 {
        match state {
            BudgetState::Worse => self.worse,
            BudgetState::Fixed => self.fixed,
            BudgetState::Accepted => self.accepted,
            BudgetState::Better => self.better,
            BudgetState::Normal => self.normal,
            BudgetState::Learning => self.learning,
            BudgetState::Unmeasured => self.unmeasured,
        }
    }

    /// Count one more budget, in `state`, over its limit now where `over_limit` says so.
    pub(super) fn count(&mut self, state: BudgetState, over_limit: Option<bool>) {
        self.budgets += 1;
        let count = match state {
            BudgetState::Worse => &mut self.worse,
            BudgetState::Fixed => &mut self.fixed,
            BudgetState::Accepted => &mut self.accepted,
            BudgetState::Better => &mut self.better,
            BudgetState::Normal => &mut self.normal,
            BudgetState::Learning => &mut self.learning,
            BudgetState::Unmeasured => &mut self.unmeasured,
        };
        *count += 1;
        if over_limit == Some(true) {
            self.over_limit += 1;
        }
    }
}

/// The rows of every budget the newest base run declares, ranked, and their totals.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct Overview {
    /// The rows, by [`rank`].
    pub rows: Vec<BudgetRow>,
    /// Their totals.
    pub totals: Totals,
}

// llmlint: ignore-end[invalid_states_unrepresentable]

/// The one definition of worse in a history: the open regression of a budget's newest
/// stretch. State, totals, the list filter, the rank and every badge come from it.
#[must_use]
pub fn open_regression(budget: &BudgetHistory) -> Option<&Regression> {
    budget
        .newest()?
        .regressions
        .last()
        .filter(|regression| regression.is_open())
}

/// The rows of every budget `history`'s newest base run declares, of `unit`, over `window`,
/// ranked, with their totals.
#[must_use]
pub fn overview(history: &History, unit: &str, window: &Window) -> Overview {
    let mut rows: Vec<BudgetRow> = history
        .budgets
        .iter()
        .filter(|budget| budget.declared())
        .filter_map(|budget| budget_row(&history.settings, budget, unit, window))
        .collect();
    rank(&mut rows);
    Overview {
        totals: totals(&rows),
        rows,
    }
}

/// The row of budget `id` of `file`, also one no longer declared, which then names where it
/// was removed and keeps its state as it stood before, where the history documents read one
/// that was worse as `normal` and removed; `None` when no base run holds it.
#[must_use]
pub fn row(
    history: &History,
    unit: &str,
    file: &str,
    id: &str,
    window: &Window,
) -> Option<BudgetRow> {
    budget_row(&history.settings, history.budget(file, id)?, unit, window)
}

/// Order rows by their own `noise_ratio`, largest first, then those with no change; ties
/// by unit, then id, then file. Rows of repositories with other settings keep each their
/// own ratio, since each is a multiple of that budget's own noise.
pub fn rank(rows: &mut [BudgetRow]) {
    rows.sort_by(compare_rows);
}

/// The order [`rank`] gives.
#[must_use]
pub fn compare_rows(left: &BudgetRow, right: &BudgetRow) -> Ordering {
    match (left.noise_ratio(), right.noise_ratio()) {
        (Some(a), Some(b)) => b.total_cmp(&a),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
    .then_with(|| left.unit.cmp(&right.unit))
    .then_with(|| left.id.cmp(&right.id))
    .then_with(|| left.file.cmp(&right.file))
}

/// How many of `rows` are in each state, and over their limit.
#[must_use]
pub fn totals(rows: &[BudgetRow]) -> Totals {
    let mut totals = Totals::default();
    for row in rows {
        totals.count(row.state, row.over_limit);
    }
    totals
}

fn worse(direction: Direction, amount: f64) -> f64 {
    match direction {
        Direction::Max => amount,
        Direction::Min => -amount,
    }
}

/// The row of `budget`, judged under `settings`; `None` when no base run holds it.
pub(super) fn budget_row(
    settings: &AnalysisSettings,
    budget: &BudgetHistory,
    unit: &str,
    window: &Window,
) -> Option<BudgetRow> {
    let newest = budget.newest()?;
    let declared = &newest.budget;
    let commit_related = newest.commit_related;
    let values: Vec<&Point> = newest
        .points
        .iter()
        .filter(|point| point.value().is_some())
        .collect();
    // Its latest inside the window, else its latest up to the window's end, else its latest.
    let shown = values
        .iter()
        .rev()
        .find(|point| window.contains(point.at()))
        .or_else(|| values.iter().rev().find(|point| point.at() <= window.until))
        .or_else(|| values.last())
        .copied();
    let baseline = newest.level().cloned();
    let previous = match newest.baseline {
        Baseline::Steady if newest.steps.len() > 1 => {
            newest.steps.get(newest.steps.len() - 2).cloned()
        }
        _ => None,
    };
    let current = shown.and_then(Point::value);
    let position = match (current, &baseline) {
        (Some(value), Some(step)) => position_of(settings, declared.direction, value, step),
        _ => None,
    };
    let open = open_regression(budget);
    let (change, suspects) = shown_change(newest, open, window);
    let closed = newest.regressions.last().filter(|regression| {
        matches!(
            regression.state,
            RegressionState::Fixed | RegressionState::Accepted
        ) && regression.closed_at.is_some_and(|at| window.contains(at))
    });
    let (state, reason) = state_of(budget, newest, open, closed, change.as_ref());
    let in_window: Vec<&Point> = values
        .iter()
        .filter(|point| window.contains(point.at()))
        .copied()
        .collect();
    Some(BudgetRow {
        unit: unit.to_owned(),
        file: budget.file.clone(),
        id: budget.id.clone(),
        path: folders(&budget.file),
        labels: declared.labels.clone(),
        description: declared.description.clone(),
        measure_unit: declared.unit.clone(),
        direction: declared.direction,
        limit: declared.threshold,
        state,
        reason,
        commit_related,
        link: newest.link.clone(),
        current,
        measured_at: shown.map(Point::at),
        result_link: shown.and_then(|point| point.link.clone()),
        samples: shown.and_then(|point| point.samples),
        over_limit: current
            .map(|value| judge(declared.direction, declared.threshold, value).0 == Verdict::Over),
        position,
        baseline,
        previous,
        change,
        regression: open.or(closed).cloned(),
        unconfirmed: None,
        remeasured: newest.remeasured.clone(),
        removed: budget.removed.clone(),
        suspects,
        trend: trend(&in_window),
    })
}

/// Read `row`, of a budget the base no longer declares, as removed: neither worse nor with
/// a regression open, since a removal ends one. What changed, and its suspects, stay.
pub(super) fn read_as_removed(row: &mut BudgetRow, removed: &Removed) {
    if row.state == BudgetState::Worse {
        row.state = BudgetState::Normal;
    }
    if row.regression.as_ref().is_some_and(Regression::is_open) {
        row.regression = None;
    }
    row.removed = Some(removed.clone());
}

/// A budgets file's folder segments.
fn folders(file: &str) -> Vec<String> {
    let mut segments: Vec<String> = file.split('/').map(str::to_owned).collect();
    segments.pop();
    segments
}

/// At most [`TREND_POINTS`] of `points`, evenly spread, the first and the newest kept.
fn trend(points: &[&Point]) -> Vec<TrendPoint> {
    let count = points.len();
    let picked: Vec<usize> = if count <= TREND_POINTS {
        (0..count).collect()
    } else {
        (0..TREND_POINTS)
            .map(|at| at * (count - 1) / (TREND_POINTS - 1))
            .collect()
    };
    picked
        .into_iter()
        .filter_map(|index| {
            let point = points[index];
            point.value().map(|value| TrendPoint {
                at: point.at(),
                value,
                step: point.step,
            })
        })
        .collect()
}

/// `value` from the baseline `step`, in signed multiples of its noise, positive meaning
/// worse; `None` past the finite range.
pub(super) fn position_of(
    settings: &AnalysisSettings,
    direction: Direction,
    value: f64,
    step: &Step,
) -> Option<f64> {
    let level = steps::Level {
        mean: step.mean,
        sd: step.sd,
        noise: step.noise,
        low: step.low,
        high: step.high,
    };
    let amount = worse(direction, value - step.mean);
    let noise = steps::moved_noise(&level, value, settings);
    amount
        .is_finite()
        .then(|| steps::ratio(amount, noise).copysign(amount))
}

/// The one change a row shows, and its suspects: the open regression's, else the largest
/// substantial change that began inside the window, the newest on a tie.
fn shown_change(
    newest: &Stretch,
    open: Option<&Regression>,
    window: &Window,
) -> (Option<Change>, Option<Suspects>) {
    if let Some(regression) = open {
        return (
            Some(Change {
                amount: regression.amount,
                percent: regression.percent,
                noise_ratio: regression.noise_ratio,
                kind: if regression.gradual {
                    ChangeKind::Gradual
                } else {
                    ChangeKind::Shift
                },
                began_at: regression.opened_at,
                from_zero: regression.normal.noise == 0.0,
            }),
            regression.suspects.clone(),
        );
    }
    newest
        .changes
        .iter()
        .enumerate()
        .filter(|(_, found)| window.contains(found.begins))
        .max_by(|(left_at, left), (right_at, right)| {
            left.change
                .noise_ratio
                .total_cmp(&right.change.noise_ratio)
                .then(left_at.cmp(right_at))
        })
        .map_or((None, None), |(_, found)| {
            (
                Some(found.change.clone()),
                newest.commit_related.then(|| found.suspects.clone()),
            )
        })
}

/// The first state that holds, and why for one learning or unmeasured.
fn state_of(
    budget: &BudgetHistory,
    newest: &Stretch,
    open: Option<&Regression>,
    closed: Option<&Regression>,
    change: Option<&Change>,
) -> (BudgetState, Option<String>) {
    let direction = newest.budget.direction;
    // A carried step summarises measurements no run held one by one holds.
    let measured = budget.stretches.iter().any(|stretch| {
        !stretch.steps.is_empty() || stretch.points.iter().any(|point| point.value().is_some())
    });
    if !measured {
        (
            BudgetState::Unmeasured,
            Some("no result in the analysed history".to_owned()),
        )
    } else if let Baseline::Learning { reason } = &newest.baseline {
        let reason = if matches!(budget.left_out, Some(EarlierLeftOut::Whole(_))) {
            HISTORY_LEFT_OUT.to_owned()
        } else {
            reason.clone()
        };
        (BudgetState::Learning, Some(reason))
    } else if open.is_some() {
        (BudgetState::Worse, None)
    } else if let Some(regression) = closed {
        let state = if regression.state == RegressionState::Fixed {
            BudgetState::Fixed
        } else {
            BudgetState::Accepted
        };
        (state, None)
    } else if change.is_some_and(|change| worse(direction, change.amount) < 0.0) {
        (BudgetState::Better, None)
    } else {
        (BudgetState::Normal, None)
    }
}
