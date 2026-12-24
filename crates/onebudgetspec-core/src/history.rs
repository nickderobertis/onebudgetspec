//! A budget's history over the saved runs of its repository's base branch: its baseline
//! steps, the changes between them and the commits suspected of each, and how a new result
//! stands against the newest step. [`analyse`] reads no disk or network: the caller hands
//! over the base branch's commits and the saved runs.
//!
//! The numbers it is judged by are the `analysis` section of the configuration
//! ([`crate::config`]); they apply to every budget of a repository, and no budget overrides
//! them. Each default, and each constant beside them, is declared here and nowhere else.
//!
//! # The words
//!
//! - A *measurement* is one value with its start and end time. Consecutive commits hold one
//!   measurement, replayed by a build cache, when both results state the same
//!   `measured_at` or, where either states none, when both have the same start and end
//!   time. A replay counts once in every statistic, its later points are marked
//!   [`replayed`](Reading::Value), and a commit that only replayed is never suspected.
//!   Equal values alone never make a replay, since a count that never varies looks the
//!   same.
//! - A measurement's *time* is its stated `measured_at`, else when it ended.
//! - A *budget* is its budgets file and its id. Two results of one are *comparable* only
//!   where they measure the same thing: the same unit, direction, way of measuring and
//!   command, which [`same_measurement`] decides. A limit, a timeout, a label, a
//!   description or a link never separates results in a history, because none of them
//!   changes what a figure means. ([`crate::compare`] also leaves out a result whose
//!   timeout differs, beside this test.)
//! - A [*stretch*](Stretch) is a run of base commits over which a budget is comparable. It
//!   begins at the first base run whose catalog states something else than the one before,
//!   whether or not that run measured the budget, and names the range of commits when those
//!   between were not measured. Undoing such a change begins a third stretch; the first is
//!   not joined on again. A commit whose catalog lacks the budget begins none. Everything
//!   below is worked out within one stretch, so the newest learns from its own first
//!   measurements like a new budget.
//! - A [*baseline step*](Step) is a run of commits whose measurements share one level. A
//!   *lasting shift* is the move between two steps.
//! - *History analysed* is the newest [`HISTORY_COMMITS`] measured base commits, in the base
//!   branch's own commit order and never by creation time. A [*limited*](Reach::Limited)
//!   unit, whose repository saves only the 20-commit file, is analysed over the commits of
//!   its newest such file.
//! - [*Noise*](Noise) is the standard deviation of a step's distinct measurements, and never
//!   less than `noise_floor_percent` of the absolute step mean. A step at exactly 0 with no
//!   spread has no percentage to take, so a move away from it is measured by the floor of
//!   the new level: a move from 0 is 100 times noise at the default floor.
//!   [`Change::noise_ratio`] and [`Standing::Judged`]'s `position` are capped at
//!   [`LARGEST_RATIO`], so every answer is a finite number.
//! - The *expected range* of a step is the interval a new single measurement falls in with
//!   the stated `confidence`: a prediction interval, so a short step has a wider one.
//! - A *substantial change* is, in a history, a lasting shift whose size over the whole of
//!   both steps is at least `min_noise_ratio` times the earlier step's noise, or a gradual
//!   move; for one new result, a result outside the expected range.
//! - A budget is *commit related* unless its budgets file says `commit_related: false`, for a
//!   figure commits do not cause, such as free cache space. One that is not has its points
//!   in the order they were measured, names no suspect, commit list or step commit, and one
//!   new result of it is never called worse or better. A change of its limit or of what it
//!   measures still names its commits, since that is a change to the budgets file.
//! - A change *begins* at the commit time of its first commit, or at the time of measurement
//!   for a budget that is not commit related ([`Found::begins`]).
//!
//! # An open regression
//!
//! The one definition of worse in a history, which [`open_regression`] gives: the state, the
//! totals, the rank and every badge come from it.
//!
//! - The *normal level* starts as a stretch's first step and moves only to a step better
//!   than it by at least `min_noise_ratio` times its noise, or to the level of an accepted
//!   regression. A worsening too small to count never moves it, so several add up.
//! - A [`Regression`] *opens* at the step where the baseline is worse than the normal level
//!   by at least `min_noise_ratio` times the normal level's noise, or at a gradual move for
//!   the worse. Its suspects are that step's. Where that step alone is too small to count,
//!   it is `gradual`, and its span starts at the first worsening step after the normal level.
//!   Further worsening steps belong to it. Its *size* is from the normal level to the newest
//!   baseline, or its largest gradual move's own size where that is larger.
//! - It closes as [`fixed`](RegressionState::Fixed) at a later step worse than the normal
//!   level by less than `min_noise_ratio` times noise, or by less than half of that for one
//!   that opened at a gradual move smaller than `min_noise_ratio`. A fix is a step like any
//!   other, so it needs the same measurements; a partial fix leaves it open.
//! - It closes as [`accepted`](RegressionState::Accepted) when the limit is loosened (higher
//!   under `max`, lower under `min`) in the commit that opened it or later, with the baseline
//!   then within the new limit; that level becomes the normal level. A loosening is dated to
//!   the first measured run that states the new limit and names the commits since the run
//!   before. Limits are compared inside a stretch only. Where a regression opened at its
//!   stretch's first run, no earlier limit is recorded: nothing in its opening commit counts
//!   as a loosening, and [`BudgetHistory::limit_known_from`] names that run's commit.
//! - It closes as [`measured_differently`](RegressionState::MeasuredDifferently) when its
//!   stretch ends, naming the commits that changed what is measured
//!   ([`Remeasured`]); a later undoing does not reopen it. Otherwise it stays open however
//!   old it is.
//!
//! # What a row shows
//!
//! [`overview`] gives a [`BudgetRow`] for each budget the newest base run declares, ranked,
//! with [`Totals`]; [`row`] answers for any budget by file and id, a removed one naming
//! where in [`Removed`]. Each counts budgets, never commits, over one [`Window`], by default
//! the last [`WINDOW_DAYS`] days, which limits what is shown and counted and never what is
//! analysed. A row shows its open regression's change, else the largest substantial change
//! that began inside the window, the newest on a tie; its state is the first of
//! [`BudgetState::ALL`] that holds. [`rank`] orders rows by that change's `noise_ratio`,
//! each under its own repository's settings, largest first, then those with none; ties by
//! unit, then id, then file.
//!
//! # Finding a shift
//!
//! After each new distinct measurement, take the split of the current step that leaves the
//! least squared spread around its two means, with at least `min_measurements` before it.
//! Accept it when at least `min_measurements_after` lie after it, the newest of those all
//! lie nearer the new mean than the old, the means differ by at least `min_noise_ratio`
//! times the earlier side's noise, and a two-sided t test, its pooled deviation held to the
//! noise floor, says the two levels differ at [`SHIFT_EVIDENCE`] (skipped where neither side
//! ever varied). An accepted step never moves; a shift whose size later settles under
//! `min_noise_ratio` stays a step but claims no change.
//!
//! # Finding a gradual move
//!
//! When no split is accepted, fit a least-squares line to the current step's distinct
//! measurements, at least [`GRADUAL_MIN_MEASUREMENTS`] of them. It is a gradual move when the
//! line's change from first to last is at least [`GRADUAL_SHARE`] of `min_noise_ratio`
//! times the deviation around the line (held to the floor), and a two-sided t test says the
//! slope is not zero at [`GRADUAL_EVIDENCE`]. The newest third becomes the new step. No
//! single commit explains it, so it names no suspect, only the [`Span`] it covers.
//!
//! # Which saved results count
//!
//! A saved run that does not parse or does not pass [`crate::comparison::validate_run`] is
//! left out alone, also inside a file of many, and named in [`History::rejected`]. A run
//! belongs to the base history only when it states the repository and base branch and its
//! commit is one of the base branch's. Of several runs of one commit the valid one with the
//! highest attempt counts, then the latest `completed_at`, then the highest run id, as in
//! [`crate::compare`]. The current result's commit is never part of its own baseline. A
//! failed, unavailable or missing measurement gives no value and is never filled in; its
//! saved reason is kept. Where finite values give a mean, deviation or difference past the
//! largest finite number, no baseline or change is given and the reason says so.

pub mod cache;
mod carried;
mod change;
pub(crate) mod checkpoint;
mod derived;
mod documents;
mod folder;
mod pack;
pub mod provider;
pub mod query;
mod regressions;
pub mod rolling;
mod rows;
pub(crate) mod setup;
mod steps;
mod store;

pub use carried::EarlierLeftOut;
pub use change::{ChangeQuery, ChangeState, HistoryChange, RemovedBudget, change};
pub(crate) use change::{Judgement, judge_change};
pub(crate) use checkpoint::Unavailable;
pub use checkpoint::{
    FILLED_SCHEMA_VERSION, Folded, HistoryUpdate, ListingIncomplete, PastFoldLimit, UPDATE_FILE,
    UPDATE_SCHEMA_VERSION, Update, fold, updates_after,
};
pub use derived::{Held, HeldBudget, Measurement, NewestRun};
#[cfg(any(test, feature = "testing"))]
pub(crate) use derived::{derived_from_view, derived_in_layout_before, derived_view};
pub use documents::{
    BudgetLeftOut, BudgetLimit, BudgetPoint, BudgetStep, BudgetStretch, ExportedChange,
    HistoryBudget, HistoryIndex, HistoryList, HistoryShifts, HistoryTree, HistoryUnavailable,
    IndexChange, IndexRemoved, IndexRow, ListedUnit, Shift, ShiftsUnit, TreeChild, TreeKind,
};
pub use folder::{
    LOAD_FROM_ENV, LOAD_POLL, LoadLimit, QUIET_WAIT_DEFAULT, Quiet, folder_run, one_minute_load,
    record, wait_until_quiet,
};
pub use pack::{
    CarriedCounts, Dropped, HistoryPack, LeftOut, NEWEST_LIMITS, NEWEST_STEPS, PACK_FILE,
    PACK_LIMIT_BYTES, PACK_RUNS, PackError, Packed, pack_append, pack_append_shrinking_toward,
};
pub use query::{
    BudgetQuery, ChangeRowsQuery, Cursor, ExportChange, ExportQuery, Filter, ListQuery, PAGE_ROWS,
    QueryError, Reader, ShiftsQuery, Sort, TreeQuery, budget, export, list, shifts, tree,
};
pub use rolling::{ROLLING_ARTIFACT, fold_rolled};
pub use setup::{
    CacheChoice, CheckpointSetup, DEFAULT_BASE_REF, DEFAULT_CHECKPOINT_EVERY, DEFAULT_FOLD_LIMIT,
    DEFAULT_HISTORY_ARTIFACT, DEFAULT_RESULTS_ARTIFACT, HistorySetup, Measurements, Unit,
};
pub use store::{
    HistoryError, KEY_LAYOUT, Push, PushListings, RENEW_EVERY, ROLLING_FILE, RUN_FILE, Refreshed,
    RolledPush, Store, change_result, held, held_branch_head, held_change_result, read_run,
    refresh, refreshed_at, roll, roll_listed,
};

pub use regressions::{
    Level, LimitChange, MeasuredAs, Regression, RegressionState, Remeasure, Remeasured, Removed,
};
pub use rows::{
    BudgetRow, BudgetState, HISTORY_LEFT_OUT, Overview, SampleRange, TREND_POINTS, Totals,
    TrendPoint, Unconfirmed, WINDOW_DAYS, Window, compare_rows, open_regression, overview, rank,
    row, totals,
};

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use std::borrow::Cow;

use carried::{Before, CarriedBudget, CarriedLimit, CarriedStep, CarriedStretch};
use regressions::Mark;

use crate::comparison::UnavailableBudget;
use crate::comparison::{self, BudgetRun};
use crate::measured::{BudgetExtras, Link, MeasuredRun};
use crate::{CheckResult, ListedBudget};

/// Default smallest shift, in multiples of noise.
pub const MIN_NOISE_RATIO: f64 = 3.0;
/// Default confidence of the expected range.
pub const CONFIDENCE: f64 = 0.997;
/// Default number of distinct measurements before a budget has a baseline.
pub const MIN_MEASUREMENTS: u32 = 5;
/// Default number of distinct measurements on the new side of a shift.
pub const MIN_MEASUREMENTS_AFTER: u32 = 3;
/// Default least noise, as a percentage of the mean.
pub const NOISE_FLOOR_PERCENT: f64 = 1.0;

/// How sure the shift rule's t test must be that two levels differ: the chance, at most,
/// that levels this far apart are one. Not a setting.
pub const SHIFT_EVIDENCE: f64 = 1e-6;
/// How sure the gradual-move rule's t test must be that a slope is not zero. Not a setting.
pub const GRADUAL_EVIDENCE: f64 = 1e-8;
/// The share of `min_noise_ratio` a gradual move's line must change by. Not a setting.
pub const GRADUAL_SHARE: f64 = 2.0 / 3.0;
/// The fewest distinct measurements a line is fitted to. Not a setting.
pub const GRADUAL_MIN_MEASUREMENTS: usize = 15;
/// The largest `noise_ratio` or `position` given; any larger is given as this.
pub const LARGEST_RATIO: f64 = 1e6;
/// The measured base commits a history analyses: the newest this many.
pub const HISTORY_COMMITS: usize = 200;
/// The most suspected commits listed; [`Suspects::total`] counts them all.
pub const SUSPECTS_LISTED: usize = 20;

/// The `analysis` settings' values. [`Default`] is each default above.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalysisSettings {
    /// The smallest shift, in multiples of noise; above 0.
    pub min_noise_ratio: f64,
    /// The confidence of the expected range; between 0 and 1.
    pub confidence: f64,
    /// Distinct measurements before a budget has a baseline; at least 2.
    pub min_measurements: u32,
    /// Distinct measurements on the new side of a shift; at least 2.
    pub min_measurements_after: u32,
    /// The least noise, as a percentage of the mean; above 0.
    pub noise_floor_percent: f64,
}

impl Default for AnalysisSettings {
    fn default() -> Self {
        Self {
            min_noise_ratio: MIN_NOISE_RATIO,
            confidence: CONFIDENCE,
            min_measurements: MIN_MEASUREMENTS,
            min_measurements_after: MIN_MEASUREMENTS_AFTER,
            noise_floor_percent: NOISE_FLOOR_PERCENT,
        }
    }
}

impl AnalysisSettings {
    /// Why these settings are outside what the `analysis` keys accept, naming the first
    /// key that is, or `None` when every one is inside. [`analyse`] gives no baseline under
    /// settings that have one.
    #[must_use]
    pub fn problem(&self) -> Option<String> {
        [
            ("min_noise_ratio", self.min_noise_ratio),
            ("confidence", self.confidence),
            ("min_measurements", f64::from(self.min_measurements)),
            (
                "min_measurements_after",
                f64::from(self.min_measurements_after),
            ),
            ("noise_floor_percent", self.noise_floor_percent),
        ]
        .into_iter()
        .find_map(|(key, value)| {
            crate::config::analysis_range_problem(key, value)
                .map(|reason| format!("the analysis settings are invalid: analysis.{key} {reason}"))
        })
    }
}

/// Whether two declarations of one budget measure the same thing: the same unit,
/// direction, way of measuring and command, each exactly equal. Its limit, timeout,
/// labels, description and link never matter.
#[must_use]
pub fn same_measurement(left: &ListedBudget, right: &ListedBudget) -> bool {
    left.unit == right.unit
        && left.direction == right.direction
        && left.measure == right.measure
        && left.command == right.command
}

// llmlint: ignore-block[invalid_states_unrepresentable] These are the shapes the history contract fixes for every later part (`Commit { sha, summary, author, committed_at, url? }`, `Change`'s `from_zero`, a point's `replayed`), named and typed as it states them; a commit's text comes from the version control system as it is, and `analyse` derives every other value from runs `validate_run` accepted.
/// A commit of the base branch, as its version control system describes it.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Commit {
    /// Its full hash.
    pub sha: String,
    /// The first line of its message.
    pub summary: String,
    /// Who wrote it.
    pub author: String,
    /// When it was committed.
    pub committed_at: DateTime<Utc>,
    /// Where its host shows it, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

impl Commit {
    /// A commit with no address.
    #[must_use]
    pub fn new(
        sha: impl Into<String>,
        summary: impl Into<String>,
        author: impl Into<String>,
        committed_at: DateTime<Utc>,
    ) -> Self {
        Self {
            sha: sha.into(),
            summary: summary.into(),
            author: author.into(),
            committed_at,
            url: None,
        }
    }
}

/// The base branch a history belongs to.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Base {
    /// The repository every run must state.
    pub repository: String,
    /// The base branch every run must state.
    pub base_ref: String,
    /// The branch's commits, newest first, as its version control system lists them.
    pub commits: Vec<Commit>,
}

impl Base {
    /// `repository`'s branch `base_ref`, whose commits are `commits`, newest first.
    #[must_use]
    pub fn new(
        repository: impl Into<String>,
        base_ref: impl Into<String>,
        commits: Vec<Commit>,
    ) -> Self {
        Self {
            repository: repository.into(),
            base_ref: base_ref.into(),
            commits,
        }
    }
}

/// The saved runs handed to [`analyse`], each with the name it is reported by, and any
/// compact histories ([`HistoryPack`]) among them.
#[derive(Debug, Clone, Default)]
pub struct SavedRuns {
    entries: Vec<Entry>,
    documents: usize,
    /// How many of the documents are single runs or compact histories rather than files of
    /// many.
    singles: usize,
    packs: Vec<HistoryPack>,
}

#[derive(Debug, Clone)]
struct Entry {
    name: String,
    document: usize,
    run: Result<MeasuredRun, String>,
}

#[derive(Deserialize)]
struct Probe<'a> {
    #[serde(borrow, default)]
    runs: Option<Vec<&'a RawValue>>,
    #[serde(borrow, default)]
    carried: Option<&'a RawValue>,
}

impl SavedRuns {
    /// No runs.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A run already read, reported as `name`.
    pub fn add(&mut self, name: impl Into<String>, run: MeasuredRun) {
        self.push(name.into(), Ok(run));
        self.documents += 1;
        self.singles += 1;
    }

    /// A compact history already read, reported as `name`: its runs, each named
    /// `<name>, run <index>`, and the carried history its analysis starts from.
    pub fn add_pack(&mut self, name: impl Into<String>, pack: HistoryPack) {
        let name = name.into();
        for (index, run) in pack.runs().into_iter().enumerate() {
            self.push(format!("{name}, run {index}"), Ok(run));
        }
        self.packs.push(pack);
        self.documents += 1;
        self.singles += 1;
    }

    /// The saved document `bytes`, named `name`: one run, a compact history, or a file of
    /// many whose `runs` holds them, such as the 20-commit file. A run inside a file of many
    /// that does not parse is left out alone, named `<name>, run <index>`; the others still
    /// count. A compact history larger than [`PACK_LIMIT_BYTES`], or that does not parse or
    /// is not valid, is left out whole.
    pub fn read(&mut self, name: impl Into<String>, bytes: &[u8]) {
        let name = name.into();
        match serde_json::from_slice::<Probe>(bytes) {
            Ok(Probe {
                carried: Some(_), ..
            }) if bytes.len() > PACK_LIMIT_BYTES => {
                self.push(
                    name,
                    Err(format!(
                        "compact history of {} bytes is larger than the {PACK_LIMIT_BYTES} a reader reads",
                        bytes.len()
                    )),
                );
                self.singles += 1;
            }
            Ok(Probe {
                carried: Some(_), ..
            }) => match serde_json::from_slice::<HistoryPack>(bytes) {
                Ok(pack) => return self.add_pack(name, pack),
                Err(error) => {
                    self.push(name, Err(format!("invalid compact history: {error}")));
                    self.singles += 1;
                }
            },
            Ok(Probe {
                runs: Some(runs), ..
            }) => {
                for (index, raw) in runs.into_iter().enumerate() {
                    let run = serde_json::from_str(raw.get())
                        .map_err(|error| format!("invalid saved run: {error}"));
                    self.push(format!("{name}, run {index}"), run);
                }
            }
            Ok(Probe { runs: None, .. }) => {
                let run = serde_json::from_slice(bytes)
                    .map_err(|error| format!("invalid saved run: {error}"));
                self.push(name, run);
                self.singles += 1;
            }
            Err(error) => {
                self.push(name, Err(format!("invalid saved run: {error}")));
                self.singles += 1;
            }
        }
        self.documents += 1;
    }

    fn push(&mut self, name: String, run: Result<MeasuredRun, String>) {
        self.entries.push(Entry {
            name,
            document: self.documents,
            run,
        });
    }
}

impl SavedRuns {
    /// Every run that parsed, in the order handed over, compact histories' runs among them.
    pub(crate) fn parsed(&self) -> impl Iterator<Item = &MeasuredRun> {
        self.entries
            .iter()
            .filter_map(|entry| entry.run.as_ref().ok())
    }
}

/// Everything a caller has of a base branch's history: its commits and the saved runs, a
/// compact history as read back, a folder's runs or any other store's.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct BaseHistory {
    /// The base branch and its commits.
    pub base: Base,
    /// The saved runs.
    pub saved: SavedRuns,
}

impl BaseHistory {
    /// `base`'s history over the `saved` runs.
    #[must_use]
    pub fn new(base: Base, saved: SavedRuns) -> Self {
        Self { base, saved }
    }
}

/// A saved run left out, by its name, and why.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejected {
    /// The name it was handed over by.
    pub name: String,
    /// Why it was left out.
    pub reason: String,
}

/// How much of a repository's history was there to analyse.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// Every run handed over, up to [`HISTORY_COMMITS`] measured base commits.
    Full,
    /// Only files of many runs were handed over, the 20-commit file a repository saves
    /// beside its pull request comments, so only the newest one's commits were analysed.
    Limited,
}

/// What [`analyse`] found.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct History {
    /// Whether every run handed over could be analysed, or only the newest 20-commit file.
    pub reach: Reach,
    /// The measured base commits analysed, oldest first.
    pub commits: Vec<Commit>,
    /// Every budget a base run or the current run catalogs, by file then id.
    pub budgets: Vec<BudgetHistory>,
    /// The saved runs left out because they did not parse or were not valid.
    pub rejected: Vec<Rejected>,
    /// The settings it was analysed under, its repository's own.
    pub settings: AnalysisSettings,
    /// What the compact history it was read from left out for size, when it left out
    /// anything.
    pub dropped: Option<Dropped>,
}

impl History {
    /// The history of budget `id` of `file`.
    #[must_use]
    pub fn budget(&self, file: &str, id: &str) -> Option<&BudgetHistory> {
        self.budgets
            .iter()
            .find(|budget| budget.file == file && budget.id == id)
    }
}

/// One budget's history.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetHistory {
    /// The budgets file.
    pub file: String,
    /// The budget's id within it.
    pub id: String,
    /// Its stretches, oldest first.
    pub stretches: Vec<Stretch>,
    /// How the current result stands against the newest stretch, when one was handed over
    /// and catalogs this budget.
    pub current: Option<Current>,
    /// Where the newest base run no longer declares it: the first commit that does not.
    /// Such a budget leaves every row, count and rank, and answers only by file and id.
    pub removed: Option<Removed>,
    /// The commit its limit is known from, where its newest stretch holds a regression that
    /// opened at its first run, so that no limit before the opening is recorded and no
    /// loosening in its opening commit can be seen.
    pub limit_known_from: Option<Commit>,
    /// What its compact history no longer holds of it, when it counts anything.
    pub left_out: Option<EarlierLeftOut>,
}

impl BudgetHistory {
    /// The newest stretch, when the base history holds any.
    #[must_use]
    pub fn newest(&self) -> Option<&Stretch> {
        self.stretches.last()
    }

    /// Whether the newest base run declares it, so that it has a row.
    #[must_use]
    pub fn declared(&self) -> bool {
        !self.stretches.is_empty() && self.removed.is_none()
    }
}

/// A run of base commits over which a budget is comparable.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct Stretch {
    /// The budget as the stretch's newest run declares it.
    pub budget: ListedBudget,
    /// Where it began, when a change of what is measured began it: the commit, or the range
    /// of commits since the last run that catalogs the budget. `None` for the oldest.
    pub began: Option<Suspects>,
    /// Each analysed base commit whose catalog states the budget, oldest first.
    pub points: Vec<Point>,
    /// Its baseline steps, oldest first; none until it has a baseline.
    pub steps: Vec<Step>,
    /// Its substantial changes, oldest first.
    pub changes: Vec<Found>,
    /// Whether it has a baseline yet.
    pub baseline: Baseline,
    /// The time of its first point: its commit's, or for a budget that is not commit
    /// related, its measurement's.
    pub from: DateTime<Utc>,
    /// The time of its last point, as `from`.
    pub to: DateTime<Utc>,
    /// Whether commits cause its figure, as its newest run's budget says: when not, its
    /// points are in the order they were measured and it names no suspect.
    pub commit_related: bool,
    /// The budget's own link, as its newest run states it.
    pub link: Option<Link>,
    /// The change of what is measured that began it; `None` for the oldest held.
    pub remeasured: Option<Remeasured>,
    /// Its regressions, oldest first, each followed to its end.
    pub regressions: Vec<Regression>,
}

impl Stretch {
    /// The newest step: the level a new result is judged against.
    #[must_use]
    pub fn level(&self) -> Option<&Step> {
        match self.baseline {
            Baseline::Steady => self.steps.last(),
            Baseline::Learning { .. } => None,
        }
    }
}

/// Whether a stretch has a baseline.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Baseline {
    /// Its newest step is the baseline.
    Steady,
    /// It claims no baseline and no change.
    Learning {
        /// Why: too few distinct measurements, or statistics past the finite range.
        reason: String,
    },
}

/// One base commit of a stretch.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct Point {
    /// The commit.
    pub commit: Commit,
    /// What its run says of the budget.
    pub reading: Reading,
    /// The budget's limit, as its run's catalog states it.
    pub limit: f64,
    /// The index in [`Stretch::steps`] of the step its value belongs to; `None` without a
    /// value or a baseline.
    pub step: Option<usize>,
    /// Its result's own link.
    pub link: Option<Link>,
    /// The range of its result's samples, when it states any.
    pub samples: Option<SampleRange>,
    /// Its result's samples, in the order they were taken; empty when it states none.
    pub sample_values: Vec<f64>,
}

impl Point {
    /// Its time: its value's, else its commit's.
    #[must_use]
    pub fn at(&self) -> DateTime<Utc> {
        match self.reading {
            Reading::Value { at, .. } => at,
            Reading::Absent { .. } => self.commit.committed_at,
        }
    }

    /// Its value, when it has one.
    #[must_use]
    pub fn value(&self) -> Option<f64> {
        match self.reading {
            Reading::Value { value, .. } => Some(value),
            Reading::Absent { .. } => None,
        }
    }
}

/// What one run says of a budget.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub enum Reading {
    /// A value.
    Value {
        /// The figure.
        value: f64,
        /// Its time: its stated `measured_at`, else when it ended.
        at: DateTime<Utc>,
        /// Whether it is the measurement of the commit before, replayed.
        replayed: bool,
    },
    /// No value: it failed, was unavailable or is missing.
    Absent {
        /// The saved reason.
        reason: String,
    },
}

/// How a step's noise was found.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Noise {
    /// The deviation of its distinct measurements.
    Measured,
    /// The floor, `noise_floor_percent` of its absolute mean, which was larger.
    Floor,
    /// Its mean is exactly 0 with no spread, so there is no floor to take.
    Zero,
}

/// A baseline step.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// The commit of its first distinct measurement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first: Option<Commit>,
    /// The commit of its last distinct measurement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<Commit>,
    /// The time of its first distinct measurement.
    pub from: DateTime<Utc>,
    /// The time of its last distinct measurement.
    pub to: DateTime<Utc>,
    /// The mean of its distinct measurements.
    pub mean: f64,
    /// Its expected range's lower end.
    pub low: f64,
    /// Its expected range's upper end.
    pub high: f64,
    /// Its noise: the deviation, or the floor where [`Step::noise`] says so.
    pub sd: f64,
    /// How its noise was found.
    pub noise: Noise,
    /// How many distinct measurements it holds.
    pub measurements: u32,
}

/// What kind of change.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    /// A lasting shift between two steps.
    Shift,
    /// A gradual move no single commit explains.
    Gradual,
    /// One new result outside the expected range.
    Result,
}

/// A substantial change.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Change {
    /// The signed move, in the budget's unit.
    pub amount: f64,
    /// The move as a percentage of the level it left; `None` from 0 or past the finite
    /// range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<f64>,
    /// The move in multiples of the earlier level's noise, at most [`LARGEST_RATIO`].
    pub noise_ratio: f64,
    /// What kind of change.
    pub kind: ChangeKind,
    /// The time of the first measurement at the new level.
    pub began_at: DateTime<Utc>,
    /// Whether the earlier level was exactly 0 with no spread.
    pub from_zero: bool,
}

/// The commits a change, or a stretch's beginning, is suspected of.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Suspects {
    /// At most [`SUSPECTS_LISTED`] of them, the newest, oldest first: one named commit, or
    /// the unmeasured commits since the last measurement and the one that measured it.
    pub commits: Vec<Commit>,
    /// How many there are.
    pub total: u32,
    /// For a gradual move, which names none, the span it covers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span: Option<Span>,
}

/// The first and last commit a gradual move covers.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Span {
    /// The commit of its first distinct measurement.
    pub first: Commit,
    /// The commit of its last distinct measurement.
    pub last: Commit,
}

/// A substantial change in a stretch, and who is suspected of it.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// The change.
    pub change: Change,
    /// When it began: the commit time of its first commit, or, for a budget that is not
    /// commit related, the time of its first measurement at the new level.
    pub begins: DateTime<Utc>,
    /// The commits suspected of it; none for a budget that is not commit related.
    pub suspects: Suspects,
    /// The index in [`Stretch::steps`] of the step it leads into.
    pub step: usize,
}

/// The current result of one budget, and how it stands.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct Current {
    /// What the current run says of the budget.
    pub reading: Reading,
    /// How it stands against the newest stretch's baseline.
    pub standing: Standing,
}

/// How a current result stands.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub enum Standing {
    /// Against the newest step.
    Judged {
        /// Its distance from the step's mean in multiples of noise, signed, at most
        /// [`LARGEST_RATIO`] either way.
        position: f64,
        /// A change of kind [`ChangeKind::Result`] when it lies outside the expected range.
        change: Option<Change>,
    },
    /// Not judged.
    Unjudged {
        /// Why.
        reason: String,
    },
}

// llmlint: ignore-end[invalid_states_unrepresentable]

/// The current result measures something else than the newest stretch.
const NOT_COMPARABLE: &str = "it measures something else than its base history";

/// The history of `base` over the `saved` runs, and, when `current` is given, how each of
/// its results stands. `current`'s commit is never part of the history it is judged by.
#[must_use]
pub fn analyse(
    base: &Base,
    saved: &SavedRuns,
    current: Option<&MeasuredRun>,
    settings: &AnalysisSettings,
) -> History {
    analyse_holding(base, saved, current, settings, HISTORY_COMMITS)
}

/// [`analyse`], holding at most `most` runs one by one and folding the older ones into a
/// carried history.
pub(crate) fn analyse_holding(
    base: &Base,
    saved: &SavedRuns,
    current: Option<&MeasuredRun>,
    settings: &AnalysisSettings,
    most: usize,
) -> History {
    let mut rejected = Vec::new();
    let held = window(base, saved, current, most, &mut rejected);
    let positions: Vec<usize> = held.runs.iter().map(|(position, _)| *position).collect();
    let newest_catalog = held.runs.last().map_or(Newest::Unknown, |(_, run)| {
        Newest::Catalog(
            run.run
                .catalog
                .iter()
                .map(|budget| (budget.file.as_str(), budget.id.as_str()))
                .collect(),
        )
    });
    judge_held(
        &Judged {
            base,
            settings,
            reach: held.reach,
            positions: &positions,
            newest_catalog,
            pack: held.pack.as_deref(),
        },
        readings(&held.runs),
        rejected,
        current,
    )
}

/// What a held window of runs is judged with, however it was read: from the saved runs
/// themselves, or from the derived file a cache keeps of them.
pub(in crate::history) struct Judged<'a> {
    pub base: &'a Base,
    pub settings: &'a AnalysisSettings,
    pub reach: Reach,
    /// The base position of each run held, oldest first.
    pub positions: &'a [usize],
    /// The budgets the newest run held declares.
    pub newest_catalog: Newest<'a>,
    /// The compact history the window's analysis starts from.
    pub pack: Option<&'a HistoryPack>,
}

/// The budgets the newest run held declares, as a history knows them.
pub(in crate::history) enum Newest<'a> {
    /// No run is held.
    Unknown,
    /// Its catalog.
    Catalog(std::collections::HashSet<(&'a str, &'a str)>),
    /// Every budget whose newest reading analysed is at this base position, the newest
    /// run's: what a held history knows of its newest run's catalog.
    ReadAt(usize),
}

impl Newest<'_> {
    /// Whether the newest run declares budget `id` of `file`, whose newest reading analysed
    /// is at base position `last`; `None` when no run is held.
    fn declares(&self, file: &str, id: &str, last: Option<usize>) -> Option<bool> {
        match self {
            Self::Unknown => None,
            Self::Catalog(catalog) => Some(catalog.contains(&(file, id))),
            Self::ReadAt(newest) => Some(last == Some(*newest)),
        }
    }
}

/// Every budget's history from its `readings`, and, when `current` is given, how each of
/// its results stands.
pub(in crate::history) fn judge_held<'a>(
    held: &Judged<'a>,
    mut readings: BTreeMap<(&'a str, &'a str), Vec<Read<'a>>>,
    rejected: Vec<Rejected>,
    current: Option<&'a MeasuredRun>,
) -> History {
    let valid = current.filter(|current| comparison::validate_run(&current.run).is_ok());
    for budget in valid.iter().flat_map(|run| &run.run.catalog) {
        readings
            .entry((budget.file.as_str(), budget.id.as_str()))
            .or_default();
    }
    let budgets = judge_each(
        held,
        readings.into_iter().collect(),
        current,
        false,
        |reads| reads,
        |budget| budget,
    );
    History {
        reach: held.reach,
        commits: held
            .positions
            .iter()
            .map(|position| held.base.commits[*position].clone())
            .collect(),
        budgets,
        rejected,
        settings: *held.settings,
        dropped: held.pack.and_then(HistoryPack::dropped),
    }
}

/// `each` of every budget's history, in the order of `budgets`, each worked out from the
/// key and reads `reads_of` gives it and given to `each` as soon as it is, so that no more
/// than one budget's history a thread is held at once when `each` keeps less of it. Where
/// `dated`, each point holds only its commit's time, as [`Context::dated`] says.
pub(in crate::history) fn judge_each<'a, T: Send, R: Send>(
    held: &Judged<'a>,
    budgets: Vec<T>,
    current: Option<&'a MeasuredRun>,
    dated: bool,
    reads_of: impl Fn(T) -> ((&'a str, &'a str), Vec<Read<'a>>) + Sync,
    each: impl Fn(BudgetHistory) -> R + Sync,
) -> Vec<R> {
    judge_each_by(held, budgets, current, dated, |budget, judge| {
        let ((file, id), reads) = reads_of(budget);
        each(judge.budget(file, id, reads, None))
    })
}

/// What [`judge_each_by`] hands each budget's work: what a budget's history is worked out
/// and its current result judged with.
pub(in crate::history) struct Judge<'j> {
    judging: Judging<'j>,
    carried: &'j BTreeMap<(String, String), CarriedBudget>,
}

impl Judge<'_> {
    /// The history of budget `id` of `file` from its `reads`, oldest first, and its
    /// carried history: `carried` where given, else what the compact history the window
    /// starts from carries of it.
    pub(in crate::history) fn budget(
        &self,
        file: &str,
        id: &str,
        reads: Vec<Read<'_>>,
        carried: Option<&CarriedBudget>,
    ) -> BudgetHistory {
        let carried = carried.or_else(|| self.carried.get(&(file.to_owned(), id.to_owned())));
        self.judging.budget(file, id, reads, carried)
    }
}

/// `work` of each of `budgets`, in their order, as [`judge_each`] does it, each handed what
/// its history is worked out with, so that it may read the budget's readings itself and
/// hold them no longer than its history takes.
pub(in crate::history) fn judge_each_by<'a, T: Send, R: Send>(
    held: &Judged<'a>,
    budgets: Vec<T>,
    current: Option<&'a MeasuredRun>,
    dated: bool,
    work: impl Fn(T, &Judge<'_>) -> R + Sync,
) -> Vec<R> {
    let carried = held
        .pack
        .map(HistoryPack::carried_budgets)
        .unwrap_or_default();
    let ctx = Context {
        base: held.base,
        settings: held.settings,
        saved: held.pack.map(HistoryPack::settings),
        dated,
    };
    let current_error = current.and_then(|current| comparison::validate_run(&current.run).err());
    let current = current
        .filter(|_| current_error.is_none())
        .map(|run| (run, Index::new(run)));
    let judge = Judge {
        judging: Judging {
            ctx: &ctx,
            positions: held.positions,
            newest_catalog: &held.newest_catalog,
            current: current.as_ref(),
            current_error: current_error.as_deref(),
        },
        carried: &carried,
    };
    #[cfg(feature = "testing")]
    crate::testing::analysis_begins();
    side_by_side(budgets, |budget| work(budget, &judge))
}

/// The fewest budgets that are worth a thread of their own: [`side_by_side`] starts no more
/// threads than there are such shares.
const BUDGETS_A_THREAD: usize = 64;

/// How many chunks [`side_by_side`] cuts each thread's share into.
const CHUNKS_A_THREAD: usize = 8;

/// `work` done on each of `items`, in their order, spread over the threads the host offers:
/// each budget's history is worked out alone, so the order of the answer never depends on
/// how many there are. Each thread takes the next few items as it finishes the last, so
/// one slow stretch of items holds none of the others back.
pub(in crate::history) fn side_by_side<T: Send, R: Send>(
    items: Vec<T>,
    work: impl Fn(T) -> R + Sync,
) -> Vec<R> {
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(items.len().div_ceil(BUDGETS_A_THREAD))
        .max(1);
    if threads == 1 {
        return items.into_iter().map(work).collect();
    }
    // Several chunks a thread, so that a thread finishing early takes more.
    let size = items.len().div_ceil(threads * CHUNKS_A_THREAD).max(1);
    let mut chunks: Vec<std::sync::Mutex<(Vec<T>, Vec<R>)>> = Vec::new();
    let mut items = items.into_iter();
    loop {
        let chunk: Vec<T> = items.by_ref().take(size).collect();
        if chunk.is_empty() {
            break;
        }
        chunks.push(std::sync::Mutex::new((chunk, Vec::new())));
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let drain = || {
        loop {
            let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let Some(slot) = chunks.get(index) else {
                break;
            };
            let mut slot = slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let taken = std::mem::take(&mut slot.0);
            slot.1 = taken.into_iter().map(&work).collect();
        }
    };
    let drain = &drain;
    std::thread::scope(|scope| {
        // A thread that cannot be started leaves its share to the others and to this one.
        let handles: Vec<_> = (1..threads)
            .filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, drain).ok())
            .collect();
        drain();
        for handle in handles {
            if let Err(panicked) = handle.join() {
                std::panic::resume_unwind(panicked);
            }
        }
    });
    chunks
        .into_iter()
        .flat_map(|slot| {
            slot.into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .1
        })
        .collect()
}

/// Each budget's reading in every run of `window`, oldest first, each run read once
/// whatever the number of budgets.
pub(in crate::history) fn readings<'a>(
    window: &[(usize, &'a MeasuredRun)],
) -> BTreeMap<(&'a str, &'a str), Vec<Read<'a>>> {
    let mut readings: BTreeMap<(&str, &str), Vec<Read<'_>>> = BTreeMap::new();
    for (position, run) in window {
        let index = Index::new(run);
        for budget in &run.run.catalog {
            readings
                .entry((budget.file.as_str(), budget.id.as_str()))
                .or_default()
                .push(Read {
                    position: *position,
                    budget,
                    extras: run
                        .budget_extras(&budget.file, &budget.id)
                        .map_or_else(|| Cow::Owned(BudgetExtras::default()), Cow::Borrowed),
                    taken: index.taken(budget),
                });
        }
    }
    readings
}

/// What every budget's history is worked out and its current result judged with.
struct Judging<'a> {
    ctx: &'a Context<'a>,
    positions: &'a [usize],
    newest_catalog: &'a Newest<'a>,
    current: Option<&'a (&'a MeasuredRun, Index<'a>)>,
    current_error: Option<&'a str>,
}

impl Judging<'_> {
    /// The history of budget `id` of `file` from its `reads` and `carried` history.
    fn budget(
        &self,
        file: &str,
        id: &str,
        reads: Vec<Read<'_>>,
        carried: Option<&CarriedBudget>,
    ) -> BudgetHistory {
        let base = self.ctx.base;
        let last = reads.last().map(|read| read.position);
        let (worked, limit_known_from) = stretches(self.ctx, reads, carried);
        let stretches: Vec<Stretch> = worked.into_iter().map(|worked| worked.stretch).collect();
        let current = match (self.current, self.current_error) {
            (_, Some(reason)) => Some(Current {
                reading: Reading::Absent {
                    reason: reason.to_owned(),
                },
                standing: Standing::Unjudged {
                    reason: format!("the current run is not valid: {reason}"),
                },
            }),
            (Some((run, index)), None) => run
                .run
                .catalog
                .iter()
                .find(|b| b.file == file && b.id == id)
                .map(|budget| {
                    let commit_related = run
                        .budget_extras(file, id)
                        .is_none_or(|extras| extras.commit_related);
                    judge_current(
                        &run.run,
                        index.taken(budget),
                        budget,
                        stretches.last(),
                        commit_related,
                        self.ctx.settings,
                    )
                }),
            (None, None) => None,
        };
        BudgetHistory {
            file: file.to_owned(),
            id: id.to_owned(),
            removed: last.and_then(|last| {
                let declared = self.newest_catalog.declares(file, id, Some(last));
                removed(base, self.positions, declared, last)
            }),
            limit_known_from,
            stretches,
            current,
            left_out: carried.and_then(CarriedBudget::earlier_left_out),
        }
    }
}

/// Where the newest base run no longer declares a budget, as `declared` says, that was last
/// declared at base position `last`: the first analysed run after it, and the
/// commits since.
fn removed(
    base: &Base,
    positions: &[usize],
    declared: Option<bool>,
    last: usize,
) -> Option<Removed> {
    if declared? {
        return None;
    }
    // Positions count from the newest commit, so the first run after `last` is the first
    // with a smaller position.
    let first = positions.iter().find(|position| **position < last)?;
    Some(Removed {
        at: base.commits[*first].committed_at,
        commits: between(base, Some(last), *first),
    })
}

/// The runs a history analyses, by base position (newest first) and oldest first, whether
/// they reach every run handed over, and the compact history their analysis starts from.
pub(in crate::history) struct Windowed<'a> {
    pub reach: Reach,
    pub runs: Vec<(usize, &'a MeasuredRun)>,
    pub pack: Option<Cow<'a, HistoryPack>>,
}

/// The runs a history analyses, each one left out as invalid in `rejected`. Runs older than
/// the newest compact history's oldest are already in its carried history; where more than
/// `most` remain, the older ones are folded into it, as a folder's are.
pub(in crate::history) fn window<'a>(
    base: &Base,
    saved: &'a SavedRuns,
    current: Option<&MeasuredRun>,
    most: usize,
    rejected: &mut Vec<Rejected>,
) -> Windowed<'a> {
    let positions: HashMap<&str, usize> = base
        .commits
        .iter()
        .enumerate()
        .map(|(position, commit)| (commit.sha.as_str(), position))
        .collect();
    let mut eligible: Vec<(&Entry, &MeasuredRun, usize)> = Vec::new();
    for entry in &saved.entries {
        let run = match &entry.run {
            Ok(run) => run,
            Err(reason) => {
                rejected.push(Rejected {
                    name: entry.name.clone(),
                    reason: reason.clone(),
                });
                continue;
            }
        };
        if let Err(reason) = comparison::validate_run(&run.run) {
            rejected.push(Rejected {
                name: entry.name.clone(),
                reason,
            });
            continue;
        }
        let stated = &run.run;
        if stated.repository != base.repository
            || stated.base_ref != base.base_ref
            || current.is_some_and(|current| current.run.head_sha == stated.head_sha)
        {
            continue;
        }
        if let Some(position) = positions.get(stated.head_sha.as_str()) {
            eligible.push((entry, run, *position));
        }
    }
    let reach = if saved.singles == 0 && saved.documents > 0 {
        // Only 20-commit files: the newest one alone is what its pull requests compared with.
        if let Some(newest) = eligible
            .iter()
            .min_by_key(|(entry, _, position)| (*position, std::cmp::Reverse(entry.document)))
            .map(|(entry, _, _)| entry.document)
        {
            eligible.retain(|(entry, _, _)| entry.document == newest);
        }
        Reach::Limited
    } else {
        Reach::Full
    };
    let mut chosen: BTreeMap<usize, &MeasuredRun> = BTreeMap::new();
    for (_, run, position) in eligible {
        let held = chosen.entry(position).or_insert(run);
        if comparison::precedence(&run.run) > comparison::precedence(&held.run) {
            *held = run;
        }
    }
    // The newest compact history of this branch: what is older than its oldest run, it
    // already carries.
    let pack = saved
        .packs
        .iter()
        .filter(|pack| pack.repository() == base.repository && pack.base_ref() == base.base_ref)
        .filter_map(|pack| {
            let newest = positions.get(pack.newest_sha()?)?;
            let oldest = positions.get(pack.oldest_sha()?)?;
            Some((*newest, *oldest, pack))
        })
        .min_by_key(|(newest, _, _)| *newest);
    let mut pack: Option<Cow<'a, HistoryPack>> = pack.map(|(_, oldest, pack)| {
        chosen.retain(|position, _| *position <= oldest);
        Cow::Borrowed(pack)
    });
    let mut window: Vec<(usize, &MeasuredRun)> = chosen.into_iter().collect();
    window.reverse();
    if window.len() > most {
        let oldest_first: Vec<Commit> = base.commits.iter().rev().cloned().collect();
        let runs: Vec<&MeasuredRun> = window.iter().map(|(_, run)| *run).collect();
        // Folding also refuses what a compact history cannot hold, such as a time more than
        // 292 years from its run's completion; then that is said, and the older runs go
        // uncarried.
        match pack::fold_unbounded(pack.as_deref(), &runs, &oldest_first) {
            Ok(folded) => pack = Some(Cow::Owned(folded)),
            Err(error) => rejected.push(Rejected {
                name: format!("the saved runs older than the newest {most}"),
                reason: error.reason,
            }),
        }
        window.drain(..window.len() - most);
    }
    Windowed {
        reach,
        runs: window,
        pack,
    }
}

/// One budget's reading in a run, with what tells a replay: its stated `measured_at`, and
/// its start and end.
pub(in crate::history) struct Taken {
    pub reading: Result<f64, String>,
    pub measured_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub ended_at: Option<DateTime<Utc>>,
    pub link: Option<Link>,
    pub samples: Option<SampleRange>,
    /// Every sample, in the order the measurement took them.
    pub sample_values: Vec<f64>,
}

/// One run's results and unavailable budgets by budget, so each is found once.
struct Index<'a> {
    run: &'a MeasuredRun,
    results: HashMap<(&'a str, &'a str), &'a CheckResult>,
    unavailable: HashMap<(&'a str, &'a str), &'a UnavailableBudget>,
}

impl<'a> Index<'a> {
    fn new(run: &'a MeasuredRun) -> Self {
        Self {
            run,
            results: run
                .run
                .results
                .results
                .iter()
                .map(|r| ((r.file.as_str(), r.id.as_str()), r))
                .collect(),
            unavailable: run
                .run
                .unavailable
                .iter()
                .map(|u| ((u.file.as_str(), u.id.as_str()), u))
                .collect(),
        }
    }

    fn taken(&self, budget: &ListedBudget) -> Taken {
        let key = (budget.file.as_str(), budget.id.as_str());
        let result = self.results.get(&key).copied();
        let extras = self.run.extras(&budget.file, &budget.id);
        Taken {
            reading: comparison::reading_of(self.unavailable.get(&key).copied(), result),
            measured_at: extras.and_then(|extras| extras.measured_at),
            started_at: result.map(|r| r.started_at),
            ended_at: result.map(|r| r.ended_at),
            link: extras.and_then(|extras| extras.link.clone()),
            samples: extras.and_then(sample_range),
            sample_values: extras
                .map(|extras| extras.samples.clone())
                .unwrap_or_default(),
        }
    }
}

/// The range of a result's samples, when it states any.
pub(in crate::history) fn sample_range(extras: &crate::measured::Extras) -> Option<SampleRange> {
    extras.sample_range().map(|(low, high)| SampleRange {
        count: u32::try_from(extras.samples.len()).unwrap_or(u32::MAX),
        low,
        high,
    })
}

/// One base run's reading of one budget.
pub(in crate::history) struct Read<'a> {
    pub position: usize,
    pub budget: &'a ListedBudget,
    pub extras: Cow<'a, BudgetExtras>,
    pub taken: Taken,
}

pub(in crate::history) fn replays(before: &Taken, after: &Taken) -> bool {
    match (before.measured_at, after.measured_at) {
        (Some(left), Some(right)) => left == right,
        _ => before.started_at == after.started_at && before.ended_at == after.ended_at,
    }
}

/// The commits after base position `older` up to and including `newer`, newest first in
/// `base`.
pub(in crate::history) fn between(base: &Base, older: Option<usize>, newer: usize) -> Suspects {
    // Positions out of commit order, or past the branch, suspect nothing rather than panic.
    let end = older.unwrap_or(newer + 1).min(base.commits.len());
    let total = end.saturating_sub(newer);
    let listed = newer..(newer + total.min(SUSPECTS_LISTED));
    Suspects {
        commits: listed
            .rev()
            .filter_map(|at| base.commits.get(at).cloned())
            .collect(),
        total: u32::try_from(total).unwrap_or(u32::MAX),
        span: None,
    }
}

fn no_suspects() -> Suspects {
    Suspects {
        commits: Vec::new(),
        total: 0,
        span: None,
    }
}

/// What a budget's stretches are worked out with.
pub(in crate::history) struct Context<'a> {
    pub base: &'a Base,
    pub settings: &'a AnalysisSettings,
    /// The settings the older steps of its compact history were found under, where it has
    /// one.
    pub saved: Option<AnalysisSettings>,
    /// Whether each point is given only its commit's time, its other details left empty:
    /// for rows alone, which read a point's time and never the rest of its commit.
    pub dated: bool,
}

impl Context<'_> {
    /// Whether the reader's settings differ from the saved ones in anything but
    /// `confidence`, which finds no step.
    fn differs(&self) -> bool {
        self.saved.is_some_and(|saved| {
            let (mine, theirs) = (self.settings, saved);
            mine.min_noise_ratio
                .total_cmp(&theirs.min_noise_ratio)
                .is_ne()
                || mine.min_measurements != theirs.min_measurements
                || mine.min_measurements_after != theirs.min_measurements_after
                || mine
                    .noise_floor_percent
                    .total_cmp(&theirs.noise_floor_percent)
                    .is_ne()
        })
    }
}

/// A stretch being gathered: its points with what tells their replays, and the budget's
/// declaration and extras as its first and newest runs state them.
struct Gathering {
    budget: ListedBudget,
    extras: BudgetExtras,
    first: (ListedBudget, BudgetExtras),
    began: Option<Suspects>,
    points: Vec<(usize, Taken, f64)>,
}

/// Where a stretch comes from.
enum Source<'c> {
    /// Only a compact history holds it.
    Carried(&'c CarriedStretch),
    /// Runs held one by one, continuing the carried stretch given, if any.
    Held(Box<Gathering>, Option<&'c CarriedStretch>),
}

/// Where a mark of a stretch lies: in a carried history, by its place in the base branch's
/// commit order, or at a held point's base position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::history) enum MarkAt {
    Carried(usize),
    Held(usize),
}

/// One stretch worked out, with what a compact history is cut from.
pub(in crate::history) struct Worked {
    pub stretch: Stretch,
    pub limit_unseen: bool,
    /// The declaration its first and newest runs state.
    pub first: (ListedBudget, BudgetExtras),
    pub last: (ListedBudget, BudgetExtras),
    /// The carried stretch it begins with.
    pub carried: Option<CarriedStretch>,
    /// How many of its steps are carried whole.
    pub whole: usize,
    /// The measurements of the carried step its first held step begins with.
    pub block: Option<steps::Block>,
    /// Each held distinct measurement: its point, value and time.
    pub distinct: Vec<(usize, f64, DateTime<Utc>)>,
    /// Each held point's base position.
    pub positions: Vec<usize>,
    /// Each step's measurements by index, after the block's; `None` for one carried whole.
    pub ranges: Vec<Option<(usize, usize)>>,
    /// Each step's limit when it began.
    pub step_limits: Vec<f64>,
    pub marks: Vec<Mark>,
    pub mark_at: Vec<MarkAt>,
    pub first_marks: Vec<usize>,
    /// When the move into each step began and who is suspected of it.
    pub boundaries: Vec<(DateTime<Utc>, Suspects)>,
    /// Every change into a step, also one claimed across steps no longer held.
    pub moves: Vec<Found>,
    /// For each step a gradual move led into, the deviation around its line.
    pub deviations: Vec<Option<f64>>,
    pub standings: Vec<regressions::Standing>,
    pub open_since: Vec<Option<usize>>,
}

impl Worked {
    /// The step in force at mark `mark`.
    pub(super) fn step_at(&self, mark: usize) -> Option<usize> {
        self.first_marks
            .iter()
            .rposition(|first| *first <= mark)
            .or_else(|| (!self.first_marks.is_empty()).then_some(0))
    }
}

/// A budget's stretches, each with what a compact history is cut from, and the commit its
/// limit is known from where its newest stretch holds a regression that opened at its
/// first point.
pub(in crate::history) fn stretches(
    ctx: &Context<'_>,
    reads: Vec<Read<'_>>,
    carried: Option<&CarriedBudget>,
) -> (Vec<Worked>, Option<Commit>) {
    let base = ctx.base;
    let carried_stretches: &[CarriedStretch] = carried.map_or(&[], |c| &c.stretches);
    let mut gathered: Vec<Gathering> = Vec::new();
    let mut previous: Option<usize> = None;
    // Where the read before was taken under: a read pointing at the very same declaration
    // and extras continues its stretch with nothing of either to compare or copy.
    let mut previous_declared: Option<(*const ListedBudget, *const BudgetExtras)> = None;
    for read in reads {
        let declared = match &read.extras {
            Cow::Borrowed(extras) => {
                Some((std::ptr::from_ref(read.budget), std::ptr::from_ref(*extras)))
            }
            Cow::Owned(_) => None,
        };
        let repeated = declared.is_some() && declared == previous_declared && !gathered.is_empty();
        let continues = repeated
            || gathered
                .last()
                .is_some_and(|stretch| same_measurement(&stretch.budget, read.budget));
        if !continues {
            let began = match previous {
                Some(older) => Some(between(base, Some(older), read.position)),
                // A change just at the oldest run a compact history holds.
                None if !carried_stretches.is_empty() => Some(between(base, None, read.position)),
                None => None,
            };
            gathered.push(Gathering {
                budget: read.budget.clone(),
                extras: read.extras.clone().into_owned(),
                first: (read.budget.clone(), read.extras.clone().into_owned()),
                began,
                points: Vec::new(),
            });
        }
        if let Some(stretch) = gathered.last_mut() {
            // The newest declaration of the stretch; most reads repeat the one before.
            if !repeated && stretch.budget != *read.budget {
                stretch.budget.clone_from(read.budget);
            }
            if !repeated && stretch.extras != *read.extras {
                stretch.extras = read.extras.into_owned();
            }
            stretch
                .points
                .push((read.position, read.taken, read.budget.threshold));
        }
        previous = Some(read.position);
        previous_declared = declared;
    }
    let joined = match (carried_stretches.last(), gathered.first()) {
        (Some(last), Some(first)) => same_measurement(&last.budget, &first.first.0),
        _ => false,
    };
    let alone = carried_stretches.len() - usize::from(joined);
    let mut sources: Vec<Source<'_>> = carried_stretches[..alone]
        .iter()
        .map(Source::Carried)
        .collect();
    for (index, gathering) in gathered.into_iter().enumerate() {
        let prefix = (index == 0 && joined)
            .then(|| carried_stretches.last())
            .flatten();
        sources.push(Source::Held(Box::new(gathering), prefix));
    }
    let mut finished: Vec<Worked> = sources
        .into_iter()
        .map(|source| finish(ctx, source))
        .collect();
    for newer in 1..finished.len() {
        let (older, rest) = finished.split_at_mut(newer);
        if let (Some(before), Some(after)) = (older.last_mut(), rest.first_mut()) {
            let at = after
                .carried
                .as_ref()
                .and_then(|carried| carried.began.as_ref())
                .map(|began| began.at);
            regressions::remeasure(&mut before.stretch, &mut after.stretch, at);
        }
    }
    let known_from = finished
        .last()
        .filter(|worked| worked.limit_unseen)
        .and_then(|worked| {
            worked
                .stretch
                .steps
                .first()
                .and_then(|step| step.first.clone())
                .or_else(|| {
                    worked
                        .positions
                        .first()
                        .map(|position| base.commits[*position].clone())
                })
        });
    (finished, known_from)
}

/// One distinct measurement: its value, time and the index of its point.
struct Distinct {
    value: f64,
    at: DateTime<Utc>,
    point: usize,
}

/// A stretch's points in commit order, each with its base position, whether it replays the
/// one before, and the change of limit from the point before it.
struct Gathered {
    points: Vec<Point>,
    positions: Vec<usize>,
    replayed: Vec<bool>,
    limits: Vec<Option<Box<regressions::LimitStep>>>,
}

/// The points of `stretch`, the first compared with limit `start` where a carried history
/// states the one in force before it.
fn gather(base: &Base, stretch: &Gathering, start: Option<f64>, dated: bool) -> Gathered {
    let mut gathered = Gathered {
        points: Vec::with_capacity(stretch.points.len()),
        positions: Vec::with_capacity(stretch.points.len()),
        replayed: Vec::with_capacity(stretch.points.len()),
        limits: Vec::with_capacity(stretch.points.len()),
    };
    let mut before_this: Option<&Taken> = None;
    let mut before: Option<(Option<usize>, f64)> = start.map(|limit| (None, limit));
    for (position, taken, limit) in &stretch.points {
        let commit = if dated {
            let committed_at = base.commits[*position].committed_at;
            Commit::new(String::new(), String::new(), String::new(), committed_at)
        } else {
            base.commits[*position].clone()
        };
        let mut replayed = false;
        let reading = match &taken.reading {
            Ok(value) => {
                replayed = before_this.is_some_and(|before| replays(before, taken));
                let at = taken
                    .measured_at
                    .or(taken.ended_at)
                    .unwrap_or(commit.committed_at);
                before_this = Some(taken);
                Reading::Value {
                    value: *value,
                    at,
                    replayed,
                }
            }
            Err(reason) => Reading::Absent {
                reason: reason.clone(),
            },
        };
        // Limits are compared inside a stretch only, each with the run before.
        gathered.limits.push(
            before
                .filter(|(_, from)| from.total_cmp(limit).is_ne())
                .map(|(older, from)| {
                    Box::new(regressions::LimitStep {
                        from,
                        to: *limit,
                        commits: between(base, older, *position),
                    })
                }),
        );
        before = Some((Some(*position), *limit));
        gathered.points.push(Point {
            commit,
            reading,
            limit: *limit,
            step: None,
            link: taken.link.clone(),
            samples: taken.samples,
            sample_values: taken.sample_values.clone(),
        });
        gathered.positions.push(*position);
        gathered.replayed.push(replayed);
    }
    gathered
}

impl Gathered {
    /// The points in the order they were measured, for a budget that is not commit related.
    fn by_time(self) -> Self {
        let mut order: Vec<usize> = (0..self.points.len()).collect();
        order.sort_by_key(|index| self.points[*index].at());
        let Self {
            points,
            positions,
            replayed,
            limits,
        } = self;
        let mut points: Vec<Option<Point>> = points.into_iter().map(Some).collect();
        let mut limits: Vec<Option<Box<regressions::LimitStep>>> = limits;
        let mut sorted = Self {
            points: Vec::with_capacity(order.len()),
            positions: Vec::with_capacity(order.len()),
            replayed: Vec::with_capacity(order.len()),
            limits: Vec::with_capacity(order.len()),
        };
        for index in order {
            if let Some(point) = points[index].take() {
                sorted.points.push(point);
                sorted.positions.push(positions[index]);
                sorted.replayed.push(replayed[index]);
                sorted.limits.push(limits[index].take());
            }
        }
        sorted
    }
}

/// A carried step as a step under the reader's settings.
fn carried_step(step: &CarriedStep, settings: &AnalysisSettings) -> Step {
    let level = steps::level_of(step.mean, step.sd, step.measurements as usize, settings);
    Step {
        first: Some(step.first.clone()),
        last: Some(step.last.clone()),
        from: step.from,
        to: step.to,
        mean: level.mean,
        low: level.low,
        high: level.high,
        sd: level.sd,
        noise: level.noise,
        measurements: step.measurements,
    }
}

/// The time a carried step is placed at among its stretch's moments.
fn carried_time(step: &CarriedStep, commit_related: bool) -> DateTime<Utc> {
    if commit_related {
        step.first.committed_at
    } else {
        step.from
    }
}

/// The move into carried step `step`, at index `index`, from `before`: its gradual move
/// where its line still counts under the reader's settings; across a gap, only the shift
/// the saved settings claimed, which is followed but never shown; else a shift between the
/// two levels when it is substantial. The second value says whether it is shown.
fn carried_move(
    step: &CarriedStep,
    index: usize,
    before: Option<&Step>,
    this: &Step,
    settings: &AnalysisSettings,
) -> Option<(Found, bool)> {
    let into = step.into.as_ref()?;
    let found = |change: Change| Found {
        change,
        begins: into.begins,
        suspects: into.suspects.clone(),
        step: index,
    };
    if let Some((amount, deviation)) = step.gradual {
        // The line ran from the step before to this one: its mean lies between theirs.
        let middle = before.map_or(this.mean, |before| f64::midpoint(before.mean, this.mean));
        let noise = deviation.max(steps::floor(middle, settings));
        let least = GRADUAL_SHARE * settings.min_noise_ratio * noise;
        return (amount != 0.0 && amount.abs() >= least).then(|| {
            let from = before.map_or(this.mean - amount, |before| before.mean);
            (
                found(Change {
                    amount,
                    percent: steps::percent(amount, from),
                    noise_ratio: steps::ratio(amount, noise),
                    kind: ChangeKind::Gradual,
                    began_at: into.began_at.unwrap_or(this.from),
                    from_zero: false,
                }),
                true,
            )
        });
    }
    if let Before::Gone { claimed } = into.before {
        return claimed.map(|amount| {
            (
                found(Change {
                    amount,
                    percent: None,
                    noise_ratio: settings.min_noise_ratio,
                    kind: ChangeKind::Shift,
                    began_at: this.from,
                    from_zero: false,
                }),
                false,
            )
        });
    }
    let before = before?;
    let size = steps::shift(&level(before), &level(this), settings)?;
    Some((
        found(sized_change(
            size,
            ChangeKind::Shift,
            this.from,
            before.noise == Noise::Zero,
        )),
        true,
    ))
}

fn level(step: &Step) -> steps::Level {
    steps::Level {
        mean: step.mean,
        sd: step.sd,
        noise: step.noise,
        low: step.low,
        high: step.high,
    }
}

/// One moment of a carried stretch, in order.
enum Moment<'a> {
    Step(usize),
    Limit(&'a CarriedLimit),
}

/// A carried stretch's step beginnings and changes of limit, in commit order, or by time for
/// a budget that is not commit related; a step before a change of limit at the same place.
fn carried_moments(stretch: &CarriedStretch, commit_related: bool) -> Vec<Moment<'_>> {
    let key_step = |step: &CarriedStep| {
        if commit_related {
            (step.order, DateTime::<Utc>::MIN_UTC)
        } else {
            (0, step.from)
        }
    };
    let key_limit = |limit: &CarriedLimit| {
        if commit_related {
            (limit.order, DateTime::<Utc>::MIN_UTC)
        } else {
            (0, limit.at)
        }
    };
    let mut moments: Vec<((usize, DateTime<Utc>), u8, Moment<'_>)> = stretch
        .steps
        .iter()
        .enumerate()
        .map(|(index, step)| (key_step(step), 0, Moment::Step(index)))
        .chain(
            stretch
                .limits
                .iter()
                .map(|limit| (key_limit(limit), 1, Moment::Limit(limit))),
        )
        .collect();
    moments.sort_by_key(|(key, kind, _)| (*key, *kind));
    moments.into_iter().map(|(_, _, moment)| moment).collect()
}

/// A stretch worked out: its steps, carried and found, each point's step, its changes and
/// its regressions, and what a compact history is cut from.
fn finish(ctx: &Context<'_>, source: Source<'_>) -> Worked {
    let (mut worked, mut stage) = Finishing::begin(ctx, source);
    let segments = match stage.segments(ctx.settings) {
        Ok(segments) => segments,
        Err(reason) => {
            worked.stretch.points = std::mem::take(&mut stage.points);
            worked.stretch.baseline = Baseline::Learning { reason };
            worked.open_since = vec![None; worked.marks.len()];
            return worked;
        }
    };
    let FoundSteps {
        steps,
        limits: step_limits,
        ranges,
    } = stage.steps(
        &segments,
        ctx.settings,
        &Timing {
            base: ctx.base,
            positions: &worked.positions,
            commit_related: stage.commit_related,
        },
    );
    stage.place_points(&segments);
    worked.stretch.points = std::mem::take(&mut stage.points);
    let StepMoves {
        moves,
        deviations,
        boundaries,
    } = stage.moves(ctx, &worked, &steps, &segments);
    let mut first_marks = std::mem::take(&mut stage.first_marks);
    first_marks.extend(segments.steps.iter().enumerate().map(|(index, segment)| {
        match stage.block_mark {
            Some(mark) if index == 0 => mark,
            _ => stage.carried_marks + stage.distinct[stage.held(segment.from)].point,
        }
    }));
    let all: Vec<Found> = moves.iter().map(|(found, _)| found.clone()).collect();
    let commit_related = stage.commit_related;
    let mut followed = regressions::follow(&regressions::Timeline {
        steps: &steps,
        changes: &all,
        marks: &worked.marks,
        first_marks: &first_marks,
        boundaries: &boundaries,
        direction: worked.stretch.budget.direction,
        commit_related,
        settings: ctx.settings,
    });
    // A regression that opened before the oldest run held one by one was opened at steps
    // the repository's own settings found, which other settings cannot find again.
    if ctx.differs() {
        for (regression, opened) in followed.regressions.iter_mut().zip(&followed.opened) {
            if *opened < stage.carried_marks {
                regression.saved_steps = Some(true);
            }
        }
    }
    worked.stretch.changes = moves
        .iter()
        .filter(|(_, shown)| *shown)
        .map(|(found, _)| found.clone())
        .collect();
    worked.stretch.steps = steps;
    worked.stretch.regressions = std::mem::take(&mut followed.regressions);
    worked.limit_unseen = followed.limit_unseen && stage.prefix.is_none();
    if !commit_related {
        // Its figure is not caused by commits, so nothing of it names one.
        for step in &mut worked.stretch.steps {
            step.first = None;
            step.last = None;
        }
        for found in &mut worked.stretch.changes {
            found.suspects = no_suspects();
        }
    }
    worked.ranges = ranges;
    worked.step_limits = step_limits;
    worked.first_marks = first_marks;
    worked.boundaries = boundaries;
    worked.moves = all;
    worked.deviations = deviations;
    worked.standings = followed.standings;
    worked.open_since = followed.open_since;
    worked
}

/// A stretch's steps, each one's limit when it began, and its measurements' indexes, after
/// a block's; `None` for one carried whole.
struct FoundSteps {
    steps: Vec<Step>,
    limits: Vec<f64>,
    ranges: Vec<Option<(usize, usize)>>,
}

/// Each change into a stretch's steps and whether it is shown, each gradual move's
/// deviation, and when the move into each step began and who is suspected of it.
struct StepMoves {
    moves: Vec<(Found, bool)>,
    deviations: Vec<Option<f64>>,
    boundaries: Vec<(DateTime<Utc>, Suspects)>,
}

/// A stretch being worked out: what it continues from a carried history, its held points
/// and distinct measurements, and the marks the carried history begins with.
struct Finishing<'c> {
    prefix: Option<&'c CarriedStretch>,
    /// The carried steps held whole, and the one its first held step begins again.
    whole: &'c [CarriedStep],
    block_step: Option<&'c CarriedStep>,
    block: Option<steps::Block>,
    held_from: usize,
    commit_related: bool,
    points: Vec<Point>,
    replayed: Vec<bool>,
    distinct: Vec<Distinct>,
    /// The marks each carried step held whole begins at, and the block step's.
    first_marks: Vec<usize>,
    block_mark: Option<usize>,
    carried_marks: usize,
}

/// The declarations a stretch's first and newest runs state.
fn declarations(
    source: &Source<'_>,
) -> ((ListedBudget, BudgetExtras), (ListedBudget, BudgetExtras)) {
    match source {
        Source::Carried(prefix) => (
            prefix.first_declared(),
            (prefix.budget.clone(), prefix.extras.clone()),
        ),
        Source::Held(gathering, prefix) => (
            prefix.map_or_else(|| gathering.first.clone(), CarriedStretch::first_declared),
            (gathering.budget.clone(), gathering.extras.clone()),
        ),
    }
}

impl<'c> Finishing<'c> {
    /// The stretch's points, marks and distinct measurements, and its record before any
    /// step is found.
    fn begin(ctx: &Context<'_>, source: Source<'c>) -> (Worked, Self) {
        let (first, last) = declarations(&source);
        let (gathering, prefix) = match source {
            Source::Carried(carried) => (None, Some(carried)),
            Source::Held(gathering, prefix) => (Some(*gathering), prefix),
        };
        let commit_related = last.1.commit_related;
        let carried_steps: &[CarriedStep] = prefix.map_or(&[], |prefix| &prefix.steps);
        // A carried stretch that runs on into held runs begins its newest carried step again.
        let (whole, block_step) = match (gathering.is_some(), carried_steps.split_last()) {
            (true, Some((block, whole))) => (whole, Some(block)),
            _ => (carried_steps, None),
        };
        let block = block_step.map(|step| steps::Block {
            count: step.measurements as usize,
            mean: step.mean,
            sd: step.sd,
            line: step.line,
        });
        let mut gathered = gathering.as_ref().map_or_else(
            || Gathered {
                points: Vec::new(),
                positions: Vec::new(),
                replayed: Vec::new(),
                limits: Vec::new(),
            },
            |gathering| {
                gather(
                    ctx.base,
                    gathering,
                    prefix.and_then(CarriedStretch::end_limit),
                    ctx.dated,
                )
            },
        );
        if !commit_related {
            gathered = gathered.by_time();
        }
        let mut stage = Self {
            prefix,
            whole,
            block_step,
            block,
            held_from: block.map_or(0, |block| block.count),
            commit_related,
            points: Vec::new(),
            replayed: gathered.replayed,
            distinct: Vec::new(),
            first_marks: Vec::new(),
            block_mark: None,
            carried_marks: 0,
        };
        let (marks, mark_at) = stage.marks(&gathered.points, gathered.limits, &gathered.positions);
        stage.distinct = distinct_of(&gathered.points, &stage.replayed);
        stage.points = gathered.points;
        let began = match (prefix, &gathering) {
            (Some(prefix), _) => prefix.began.as_ref().map(|began| began.commits.clone()),
            (None, Some(gathering)) => gathering.began.clone(),
            (None, None) => None,
        };
        let (from, to) = stage.span();
        let worked = Worked {
            stretch: Stretch {
                budget: last.0.clone(),
                began,
                points: Vec::new(),
                steps: Vec::new(),
                changes: Vec::new(),
                baseline: Baseline::Steady,
                from,
                to,
                commit_related,
                link: last.1.link.clone(),
                remeasured: None,
                regressions: Vec::new(),
            },
            limit_unseen: false,
            first,
            last,
            carried: prefix.cloned(),
            whole: whole.len(),
            block,
            distinct: stage
                .distinct
                .iter()
                .map(|distinct| (distinct.point, distinct.value, distinct.at))
                .collect(),
            positions: gathered.positions,
            ranges: Vec::new(),
            step_limits: Vec::new(),
            marks,
            mark_at,
            first_marks: Vec::new(),
            boundaries: Vec::new(),
            moves: Vec::new(),
            deviations: Vec::new(),
            standings: Vec::new(),
            open_since: Vec::new(),
        };
        (worked, stage)
    }

    /// Every mark: the carried history's step beginnings and changes of limit, then each
    /// held point.
    fn marks(
        &mut self,
        points: &[Point],
        limits: Vec<Option<Box<regressions::LimitStep>>>,
        positions: &[usize],
    ) -> (Vec<Mark>, Vec<MarkAt>) {
        let mut marks = Vec::with_capacity(points.len());
        let mut mark_at = Vec::with_capacity(points.len());
        if let Some(prefix) = self.prefix {
            for moment in carried_moments(prefix, self.commit_related) {
                match moment {
                    Moment::Step(index) => {
                        let step = &prefix.steps[index];
                        if index < self.whole.len() {
                            self.first_marks.push(marks.len());
                        } else {
                            self.block_mark = Some(marks.len());
                        }
                        marks.push(Mark {
                            time: carried_time(step, self.commit_related),
                            limit: None,
                            level: None,
                        });
                        mark_at.push(MarkAt::Carried(step.order));
                    }
                    Moment::Limit(limit) => {
                        marks.push(Mark {
                            time: limit.at,
                            limit: Some(Box::new(limit.step())),
                            level: limit.level,
                        });
                        mark_at.push(MarkAt::Carried(limit.order));
                    }
                }
            }
        }
        self.carried_marks = marks.len();
        for ((point, limit), position) in points.iter().zip(limits).zip(positions) {
            marks.push(Mark {
                time: if self.commit_related {
                    point.commit.committed_at
                } else {
                    point.at()
                },
                limit,
                level: None,
            });
            mark_at.push(MarkAt::Held(*position));
        }
        (marks, mark_at)
    }

    /// The time of the stretch's first and last point, or carried step.
    fn span(&self) -> (DateTime<Utc>, DateTime<Utc>) {
        let commit_related = self.commit_related;
        let time = |point: &Point| {
            if commit_related {
                point.commit.committed_at
            } else {
                point.at()
            }
        };
        let carried: &[CarriedStep] = self.prefix.map_or(&[], |prefix| &prefix.steps);
        let from = carried
            .first()
            .map(|step| carried_time(step, commit_related))
            .or_else(|| self.points.first().map(time))
            .unwrap_or_default();
        let to = self
            .points
            .last()
            .map(time)
            .or_else(|| {
                carried.last().map(|step| {
                    if commit_related {
                        step.last.committed_at
                    } else {
                        step.to
                    }
                })
            })
            .unwrap_or_default();
        (from, to)
    }

    /// The index into the held distinct measurements of measurement `index`, which is the
    /// block's first where it is inside the block.
    fn held(&self, index: usize) -> usize {
        index.max(self.held_from) - self.held_from
    }

    /// The steps found among the held measurements, after the block's, or why there are
    /// none: too few measurements, or statistics past the finite range.
    fn segments(&self, settings: &AnalysisSettings) -> Result<steps::Segments, String> {
        let measured = self
            .whole
            .iter()
            .map(|step| step.measurements as usize)
            .sum::<usize>()
            + self.held_from
            + self.distinct.len();
        let needed = settings.min_measurements as usize;
        if let Some(reason) = settings.problem() {
            return Err(reason);
        }
        if measured < needed {
            return Err(format!(
                "{measured} of the {needed} distinct measurements a baseline needs"
            ));
        }
        let values: Vec<f64> = self.distinct.iter().map(|d| d.value).collect();
        if values.is_empty() && self.block.is_none() {
            return Ok(steps::Segments::default());
        }
        steps::segment(self.block, &values, settings)
    }

    /// Each step, carried whole first, then each found among the held measurements, with
    /// its limit when it began and its measurements' indexes.
    fn steps(
        &self,
        segments: &steps::Segments,
        settings: &AnalysisSettings,
        timing: &Timing<'_>,
    ) -> FoundSteps {
        let held_from = self.held_from;
        let mut steps: Vec<Step> = self
            .whole
            .iter()
            .map(|s| carried_step(s, settings))
            .collect();
        let mut step_limits: Vec<f64> = self.whole.iter().map(|step| step.limit).collect();
        let mut ranges: Vec<Option<(usize, usize)>> = vec![None; self.whole.len()];
        let distinct = &self.distinct;
        let commit_of = |index: usize| timing.commit(distinct[index - held_from].point);
        for segment in &segments.steps {
            let (first, from) = match self.block_step {
                Some(block) if segment.from < held_from => (block.first.clone(), block.from),
                _ => (
                    commit_of(segment.from),
                    distinct[segment.from - held_from].at,
                ),
            };
            let (last, to) = match self.block_step {
                Some(block) if segment.to <= held_from => (block.last.clone(), block.to),
                _ => (
                    commit_of(segment.to - 1),
                    distinct[segment.to - 1 - held_from].at,
                ),
            };
            step_limits.push(match self.block_step {
                Some(block) if segment.from < held_from => block.limit,
                _ => self.points[distinct[segment.from - held_from].point].limit,
            });
            ranges.push(Some((segment.from, segment.to)));
            steps.push(Step {
                first: Some(first),
                last: Some(last),
                from,
                to,
                mean: segment.level.mean,
                low: segment.level.low,
                high: segment.level.high,
                sd: segment.level.sd,
                noise: segment.level.noise,
                measurements: u32::try_from(segment.to - segment.from).unwrap_or(u32::MAX),
            });
        }
        FoundSteps {
            steps,
            limits: step_limits,
            ranges,
        }
    }

    /// Each point's step: a distinct measurement's own, and a replay's the one it replays.
    fn place_points(&mut self, segments: &steps::Segments) {
        let offset = self.whole.len();
        let mut step = None;
        let mut next = self.held_from;
        for (index, point) in self.points.iter_mut().enumerate() {
            if point.value().is_none() {
                continue;
            }
            if !self.replayed[index] {
                step = segments
                    .steps
                    .iter()
                    .position(|segment| (segment.from..segment.to).contains(&next))
                    .map(|found| offset + found);
                next += 1;
            }
            point.step = step;
        }
    }

    /// Each change into a step and whether it is shown, each gradual move's deviation, and
    /// when the move into each step began and who is suspected of it.
    fn moves(
        &self,
        ctx: &Context<'_>,
        worked: &Worked,
        steps: &[Step],
        segments: &steps::Segments,
    ) -> StepMoves {
        let (offset, held_from, block_step) = (self.whole.len(), self.held_from, self.block_step);
        let mut moves: Vec<(Found, bool)> = Vec::new();
        let mut deviations: Vec<Option<f64>> = vec![None; steps.len()];
        let carried_into = self
            .whole
            .iter()
            .enumerate()
            .chain(block_step.map(|block| (offset, block)));
        for (index, carried) in carried_into {
            deviations[index] = carried.gradual.map(|(_, deviation)| deviation);
            let before = index.checked_sub(1).map(|before| &steps[before]);
            if let Some(found) = carried_move(carried, index, before, &steps[index], ctx.settings) {
                moves.push(found);
            }
        }
        let timing = Timing {
            base: ctx.base,
            positions: &worked.positions,
            commit_related: self.commit_related,
        };
        for found in &segments.moves {
            if let steps::Move::Gradual {
                step, deviation, ..
            } = found
            {
                deviations[offset + step] = Some(*deviation);
            }
            let placed = Placed {
                timing: &timing,
                stretch: &worked.stretch,
                steps,
                distinct: &self.distinct,
                block: block_step,
                held_from,
                offset,
                segments: &segments.steps,
            };
            moves.push((placed.suspected(found), true));
        }
        let boundaries = (0..steps.len())
            .map(|index| {
                let carried = match block_step {
                    Some(block) if index == offset => Some(block),
                    _ => self.whole.get(index),
                };
                if let Some(carried) = carried {
                    return carried.into.as_ref().map_or_else(
                        || (carried_time(carried, self.commit_related), no_suspects()),
                        |into| (into.begins, into.suspects.clone()),
                    );
                }
                let first = segments.steps[index - offset].from;
                let first_point = self.distinct.get(self.held(first)).map_or(0, |d| d.point);
                moves
                    .iter()
                    .find(|(found, shown)| *shown && found.step == index)
                    .map_or_else(
                        || timing.boundary(&worked.stretch, first_point),
                        |(found, _)| (found.begins, found.suspects.clone()),
                    )
            })
            .collect();
        StepMoves {
            moves,
            deviations,
            boundaries,
        }
    }
}

/// The distinct measurements of `points`: each with a value that replays none before it.
fn distinct_of(points: &[Point], replayed: &[bool]) -> Vec<Distinct> {
    points
        .iter()
        .enumerate()
        .filter(|(index, _)| !replayed[*index])
        .filter_map(|(index, point)| match point.reading {
            Reading::Value { value, at, .. } => Some(Distinct {
                value,
                at,
                point: index,
            }),
            Reading::Absent { .. } => None,
        })
        .collect()
}

/// How a stretch's changes are dated and who is suspected of them.
struct Timing<'a> {
    base: &'a Base,
    positions: &'a [usize],
    commit_related: bool,
}

impl Timing<'_> {
    /// The commit of the stretch's point `point`.
    fn commit(&self, point: usize) -> Commit {
        self.base.commits[self.positions[point]].clone()
    }

    /// When a move into the step whose first distinct measurement is at `point` began, and
    /// the commits suspected of it: those since the point before it holding a value. A
    /// budget that is not commit related begins at the measurement.
    fn boundary(&self, stretch: &Stretch, point: usize) -> (DateTime<Utc>, Suspects) {
        // The point before it holding a value bounds the range: what lies between was not
        // measured, and a replay before it was the old level's.
        let older = (0..point)
            .rev()
            .find(|at| matches!(stretch.points[*at].reading, Reading::Value { .. }))
            .map(|at| self.positions[at]);
        // Points of a budget that is not commit related are in measurement order, which
        // need not be commit order, and it names no commit anyway.
        let suspects = if self.commit_related {
            between(self.base, older, self.positions[point])
        } else {
            no_suspects()
        };
        let at = stretch.points[point].at();
        (self.begins(older, self.positions[point], at), suspects)
    }

    /// The commit time of the first commit after base position `older` up to `newer`, or
    /// `at` for a budget that is not commit related.
    fn begins(&self, older: Option<usize>, newer: usize, at: DateTime<Utc>) -> DateTime<Utc> {
        if !self.commit_related {
            return at;
        }
        let first = older.map_or(newer, |older| older.saturating_sub(1).max(newer));
        self.base.commits[first].committed_at
    }
}

/// Where a stretch's moves found among its held measurements are placed: its steps, its
/// distinct measurements after the `held_from` a carried step begins with, and the steps
/// carried whole before them.
struct Placed<'a> {
    timing: &'a Timing<'a>,
    stretch: &'a Stretch,
    steps: &'a [Step],
    distinct: &'a [Distinct],
    block: Option<&'a CarriedStep>,
    held_from: usize,
    offset: usize,
    segments: &'a [steps::Segment],
}

impl Placed<'_> {
    /// The commit and time of distinct measurement `index`, counted after the block's.
    fn measurement(&self, index: usize) -> (Commit, DateTime<Utc>) {
        match self.block {
            Some(block) if index < self.held_from => (block.first.clone(), block.from),
            _ => {
                let distinct = &self.distinct[index - self.held_from];
                (self.timing.commit(distinct.point), distinct.at)
            }
        }
    }

    /// A substantial move as a change, with the commits suspected of it.
    fn suspected(&self, found: &steps::Move) -> Found {
        let (change, begins, suspects, step) = match *found {
            steps::Move::Gradual {
                step,
                first,
                last,
                size,
                ..
            } => {
                let (first_commit, at) = self.measurement(first);
                let begins = if self.timing.commit_related {
                    first_commit.committed_at
                } else {
                    at
                };
                (
                    sized_change(size, ChangeKind::Gradual, at, false),
                    begins,
                    Suspects {
                        commits: Vec::new(),
                        total: 0,
                        span: Some(Span {
                            first: first_commit,
                            last: self.measurement(last).0,
                        }),
                    },
                    step,
                )
            }
            steps::Move::Shift { step, size } => {
                // A split never falls among a block's measurements.
                let first = &self.distinct[self.segments[step].from - self.held_from];
                let (begins, suspects) = self.timing.boundary(self.stretch, first.point);
                let from_zero = self.steps[self.offset + step - 1].noise == Noise::Zero;
                (
                    sized_change(size, ChangeKind::Shift, first.at, from_zero),
                    begins,
                    suspects,
                    step,
                )
            }
        };
        Found {
            change,
            begins,
            suspects,
            step: self.offset + step,
        }
    }
}

fn sized_change(
    size: steps::Size,
    kind: ChangeKind,
    began_at: DateTime<Utc>,
    from_zero: bool,
) -> Change {
    Change {
        amount: size.amount,
        percent: size.percent,
        noise_ratio: size.noise_ratio,
        kind,
        began_at,
        from_zero,
    }
}

fn judge_current(
    current: &BudgetRun,
    taken: Taken,
    budget: &ListedBudget,
    newest: Option<&Stretch>,
    commit_related: bool,
    settings: &AnalysisSettings,
) -> Current {
    let unjudged = |reading: Reading, reason: &str| Current {
        reading,
        standing: Standing::Unjudged {
            reason: reason.to_owned(),
        },
    };
    let value = match taken.reading {
        Ok(value) => value,
        Err(reason) => {
            return unjudged(
                Reading::Absent {
                    reason: reason.clone(),
                },
                &reason,
            );
        }
    };
    let at = taken
        .measured_at
        .or(taken.ended_at)
        .unwrap_or_else(|| completed(current));
    let reading = Reading::Value {
        value,
        at,
        replayed: false,
    };
    let Some(stretch) = newest else {
        return unjudged(reading, "no base run measures it");
    };
    if !same_measurement(&stretch.budget, budget) {
        return unjudged(reading, NOT_COMPARABLE);
    }
    let step = match (&stretch.baseline, stretch.steps.last()) {
        (Baseline::Steady, Some(step)) => step,
        (Baseline::Learning { reason }, _) => return unjudged(reading, reason),
        (Baseline::Steady, None) => return unjudged(reading, "no baseline step"),
    };
    let amount = value - step.mean;
    if !amount.is_finite() {
        return unjudged(
            reading,
            "the result's difference from its baseline exceeds the largest finite number",
        );
    }
    let level = steps::Level {
        mean: step.mean,
        sd: step.sd,
        noise: step.noise,
        low: step.low,
        high: step.high,
    };
    let noise = steps::moved_noise(&level, value, settings);
    let position = steps::ratio(amount, noise).copysign(amount);
    let outside = value < step.low || value > step.high;
    Current {
        reading,
        standing: Standing::Judged {
            position,
            // One new result of a figure commits do not cause is never called worse or
            // better: only its lasting changes are.
            change: (outside && commit_related).then(|| Change {
                amount,
                percent: steps::percent(amount, step.mean),
                noise_ratio: position.abs(),
                kind: ChangeKind::Result,
                began_at: at,
                from_zero: step.noise == Noise::Zero,
            }),
        },
    }
}

fn completed(run: &BudgetRun) -> DateTime<Utc> {
    chrono::DateTime::parse_from_rfc3339(&run.completed_at)
        .map(|time| time.with_timezone(&Utc))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{Base, Commit, between};
    use chrono::{DateTime, Utc};

    fn base() -> Base {
        let commits = (0..4)
            .map(|at| Commit::new(format!("c{at}"), "", "", DateTime::<Utc>::UNIX_EPOCH))
            .collect();
        Base::new("owner/repo", "main", commits)
    }

    #[test]
    fn between_names_the_commits_after_older_up_to_newer() {
        let found = between(&base(), Some(3), 1);
        let shas: Vec<&str> = found.commits.iter().map(|c| c.sha.as_str()).collect();
        assert_eq!(shas, vec!["c2", "c1"]);
        assert_eq!(found.total, 2);
    }

    #[test]
    fn between_positions_out_of_commit_order_suspect_nothing() {
        // Measurement order can put a newer commit before an older one.
        let found = between(&base(), Some(1), 3);
        assert!(found.commits.is_empty());
        assert_eq!(found.total, 0);
        let past = between(&base(), None, 9);
        assert!(past.commits.is_empty());
        assert_eq!(past.total, 0);
    }
}
