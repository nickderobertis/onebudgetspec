//! The documents the history queries answer with, each a root of `onebudgetspec schema` at
//! `schema_version` 1: `history-list`, `history-tree`, `history-budget`, `history-shifts`
//! and the `history-index` an export writes beside them.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    BudgetRow, BudgetState, Change, ChangeKind, Commit, ListingIncomplete, Noise, PastFoldLimit,
    Regression, Remeasured, Suspects, Totals, Window,
};
use crate::config::Analysis;
use crate::measured::Link;
use crate::{Direction, Measure};

// llmlint: ignore-block[invalid_states_unrepresentable] These are the `history-list`, `history-tree`, `history-budget`, `history-shifts` and `history-index` shapes the history contract fixes for every later part, named and typed as it states them (`refreshed_at?`, `next_cursor?`, a point's `commit?`, `samples?`, `low?`, `high?`, `limit?`, `step?`, `left_out?`); every value is derived by the queries from a history `analyse` found, and a reader of an export reads them as written.
/// One repository answered for in a list, and how many of its budgets are in each state.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListedUnit {
    /// The repository.
    pub unit: String,
    /// Its short name: the repository without its host.
    pub label: String,
    /// When the cache last looked for its newer results; absent when it never looked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refreshed_at: Option<DateTime<Utc>>,
    /// The base runs held.
    pub runs: u32,
    /// Whether only its newest 20-commit file could be read.
    pub limited: bool,
    /// The settings it is judged by: its own, as its newest saved result states them.
    pub analysis: Analysis,
    /// Its budgets passing the path, search and label asked for, by state.
    pub totals: Totals,
    /// Set where its history is unavailable because more base pushes follow its newest
    /// checkpoint than a reader folds: it then holds no rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub past_fold_limit: Option<PastFoldLimit>,
    /// Set where its history is unavailable because the listing of its base pushes stopped
    /// short: it then holds no rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listing_incomplete: Option<ListingIncomplete>,
}

/// The `history-list` document: every budget's row across the repositories asked about,
/// ranked, a page at a time.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "history-list")]
pub struct HistoryList {
    /// Always `1`.
    #[schemars(schema_with = "crate::model::schema_version_schema")]
    pub schema_version: u32,
    /// When it was answered.
    pub observed_at: DateTime<Utc>,
    /// What its rows show and count.
    pub window: Window,
    /// Each repository asked about, in the order asked.
    pub units: Vec<ListedUnit>,
    /// Every budget passing the path, search and label asked for, by state; `--state`
    /// narrows the rows alone.
    pub totals: Totals,
    /// This page's rows.
    pub rows: Vec<BudgetRow>,
    /// Where the next page starts; absent on the last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// Each saved run left out and why, and what a compact file left out for size.
    pub notes: Vec<String>,
}

/// What one child of a tree is.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TreeKind {
    /// A folder holding budgets files.
    Folder,
    /// A budgets file.
    File,
}

/// One folder or budgets file under the path a tree answers for.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TreeChild {
    /// Its own name.
    pub name: String,
    /// Its path from the repository's root, as `--path` takes it.
    pub path: String,
    /// A folder or a file.
    pub kind: TreeKind,
    /// Its budgets passing the search and label asked for, by state.
    pub totals: Totals,
}

/// The `history-tree` document: one level of a repository's folders and budgets files.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "history-tree")]
pub struct HistoryTree {
    /// Always `1`.
    #[schemars(schema_with = "crate::model::schema_version_schema")]
    pub schema_version: u32,
    /// The repository.
    pub unit: String,
    /// The folder it answers for; empty for the repository's root.
    pub path: String,
    /// What it counts.
    pub window: Window,
    /// The settings it is judged by.
    pub analysis: Analysis,
    /// Every budget under `path` passing the search and label asked for, by state.
    pub totals: Totals,
    /// The folders and files directly under `path` with a budget that passes, by name.
    pub children: Vec<TreeChild>,
    /// Set where its history is unavailable because more base pushes follow its newest
    /// checkpoint than a reader folds: it then holds no rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub past_fold_limit: Option<PastFoldLimit>,
    /// Set where its history is unavailable because the listing of its base pushes stopped
    /// short: it then holds no rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listing_incomplete: Option<ListingIncomplete>,
}

/// One measurement of a budget.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BudgetPoint {
    /// The base commit it measured; absent for a budget that is not commit related.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<Commit>,
    /// The figure.
    pub value: f64,
    /// Its samples, in the order taken; absent for a measurement without samples.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub samples: Option<Vec<f64>>,
    /// The smallest sample.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low: Option<f64>,
    /// The largest sample.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub high: Option<f64>,
    /// Its time: its stated `measured_at`, else when it ended.
    pub measured_at: DateTime<Utc>,
    /// Whether it is the measurement of the commit before, replayed.
    pub replayed: bool,
    /// Where its run's results are shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_url: Option<String>,
    /// Its result's own link, else its budget's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<Link>,
    /// Its result's own link alone; absent where its result carried none, even when its
    /// budget has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_link: Option<Link>,
    /// Its figure from its stretch's newest baseline in signed multiples of the noise,
    /// positive meaning worse, as a row whose `current` it is gives `position`; absent for
    /// a point of an earlier stretch, one with no baseline yet, and past the finite range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<f64>,
    /// The budget's limit then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<f64>,
    /// The index in `steps` of the step it belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<usize>,
    /// The index in `stretches` of its stretch.
    pub stretch: usize,
}

/// A baseline step, and the stretch it belongs to.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BudgetStep {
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
    /// Its noise.
    pub sd: f64,
    /// How its noise was found.
    pub noise: Noise,
    /// How many distinct measurements it holds.
    pub measurements: u32,
    /// The index in `stretches` of its stretch.
    pub stretch: usize,
}

/// A run of base commits over which a budget is comparable.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BudgetStretch {
    /// The time of its first point.
    pub from: DateTime<Utc>,
    /// The time of its last point.
    pub to: DateTime<Utc>,
    /// The unit of its figure.
    pub measure_unit: String,
    /// Its direction.
    pub direction: Direction,
    /// Its way of measuring.
    pub measure: Measure,
    /// Its command.
    pub command: Vec<String>,
    /// Whether commits cause its figure.
    pub commit_related: bool,
    /// Why it has no baseline yet; absent once it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub learning: Option<String>,
    /// The change of what is measured that began it; absent for the oldest held.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remeasured: Option<Remeasured>,
}

/// A change of a budget's limit, or the limit it was first held under.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BudgetLimit {
    /// The limit before; absent for the first held.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<f64>,
    /// The limit from then on.
    pub to: f64,
    /// The time of the first measurement under it.
    pub at: DateTime<Utc>,
    /// The commits that changed it: those since the measurement before, up to the first
    /// under it.
    pub commits: Suspects,
}

/// What a compact file no longer holds of a budget, and in `links` how many result links of
/// its whole repository.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BudgetLeftOut {
    /// Results of its repository whose own link was left out.
    pub links: u32,
    /// Its older steps.
    pub steps: u32,
    /// Its changes of limit.
    pub limits: u32,
    /// Its changes of what is measured.
    pub remeasured: u32,
    /// Whether all its earlier history went.
    pub history: bool,
}

/// The `history-budget` document: one budget's whole story over the analysed history.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "history-budget")]
pub struct HistoryBudget {
    /// Always `1`.
    #[schemars(schema_with = "crate::model::schema_version_schema")]
    pub schema_version: u32,
    /// What its row shows, and the points it holds.
    pub window: Window,
    /// The settings it is judged by.
    pub analysis: Analysis,
    /// Its row.
    pub row: BudgetRow,
    /// Its measurements inside the window, oldest first.
    pub points: Vec<BudgetPoint>,
    /// Its baseline steps, oldest first, every one, also a shift that settled under the
    /// smallest size.
    pub steps: Vec<BudgetStep>,
    /// Its stretches, oldest first.
    pub stretches: Vec<BudgetStretch>,
    /// Its regressions, oldest first, each followed to its end.
    pub regressions: Vec<Regression>,
    /// Its limits, oldest first: the first held, then each change.
    pub limits: Vec<BudgetLimit>,
    /// Where its limit is known from, when a regression opened at its stretch's first run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_known_from: Option<Commit>,
    /// The base commits inside the window since its first measurement with no value of it.
    pub unmeasured_commits: Vec<Commit>,
    /// What the compact file no longer holds of it; absent where its repository's file left
    /// nothing out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_out: Option<BudgetLeftOut>,
}

/// The settings of one repository a list of shifts was found under.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShiftsUnit {
    /// The repository.
    pub unit: String,
    /// The settings it is judged by.
    pub analysis: Analysis,
    /// Set where its history is unavailable because more base pushes follow its newest
    /// checkpoint than a reader folds: it then holds no rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub past_fold_limit: Option<PastFoldLimit>,
    /// Set where its history is unavailable because the listing of its base pushes stopped
    /// short: it then holds no rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listing_incomplete: Option<ListingIncomplete>,
}

/// One substantial lasting shift or gradual move.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Shift {
    /// The repository.
    pub unit: String,
    /// The budgets file.
    pub file: String,
    /// The budget's id.
    pub id: String,
    /// The commit suspected of it, where one is named: never for a gradual move or a budget
    /// that is not commit related.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<Commit>,
    /// When it began.
    pub at: DateTime<Utc>,
    /// Whether it is a gradual move.
    pub gradual: bool,
    /// What became of it: `worse` while the regression it opened is open, `fixed` or
    /// `accepted` once that closed so, `better` for an improvement, else `normal`.
    pub state: BudgetState,
    /// Its size in multiples of the noise before it.
    pub noise_ratio: f64,
}

/// The `history-shifts` document: every substantial shift that began inside the window.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "history-shifts")]
pub struct HistoryShifts {
    /// Always `1`.
    #[schemars(schema_with = "crate::model::schema_version_schema")]
    pub schema_version: u32,
    /// What it holds.
    pub window: Window,
    /// Each repository asked about, and its settings.
    pub units: Vec<ShiftsUnit>,
    /// The shifts, largest first.
    pub shifts: Vec<Shift>,
}

/// One substantial change of a budget's newest stretch, and what became of it.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IndexChange {
    /// The signed move, in the budget's unit.
    pub amount: f64,
    /// The move as a percentage of the level it left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<f64>,
    /// The move in multiples of the earlier level's noise.
    pub noise_ratio: f64,
    /// What kind of change.
    pub kind: ChangeKind,
    /// The time of the first measurement at the new level.
    pub began_at: DateTime<Utc>,
    /// Whether the earlier level was exactly 0 with no spread.
    pub from_zero: bool,
    /// What became of it, as a shift's `state`.
    pub state: BudgetState,
    /// The commits suspected of it, as a row showing it gives its `suspects`: `null` where
    /// none are named, for a budget that is not commit related. Only an export written
    /// before changes carried them leaves the key out, which reads as `None`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "stated"
    )]
    #[schemars(with = "Option<Suspects>")]
    pub suspects: Option<Option<Suspects>>,
}

/// A key that is present, its value `null` or not: `Some` of what it holds, so that a key
/// left out, which takes the default, stays apart from one stated as `null`.
fn stated<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// A row of an export's index, naming the file its budget is written to.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct IndexRow {
    /// The row.
    #[serde(flatten)]
    pub row: BudgetRow,
    /// Every substantial change of its newest stretch, oldest first, with its time.
    pub changes: Vec<IndexChange>,
    /// Its file: `budgets/<key>.json`.
    pub key: String,
}

/// A budget held but no longer declared, by its old file and id.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IndexRemoved {
    /// The repository.
    pub unit: String,
    /// Its budgets file.
    pub file: String,
    /// Its id.
    pub id: String,
    /// Its file: `budgets/<key>.json`.
    pub key: String,
}

/// A change an export was told to hold.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportedChange {
    /// The repository.
    pub unit: String,
    /// What the change is known by.
    #[serde(rename = "ref")]
    pub reference: String,
    /// Its head commit, when one was named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// Its file: `changes/<key>.json`.
    pub key: String,
}

/// The `history-index` document an export writes as `index.json`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "history-index")]
pub struct HistoryIndex {
    /// Always `1`.
    #[schemars(schema_with = "crate::model::schema_version_schema")]
    pub schema_version: u32,
    /// When it was written.
    pub observed_at: DateTime<Utc>,
    /// The whole analysed history.
    pub window: Window,
    /// Each repository.
    pub units: Vec<ListedUnit>,
    /// Every budget declared, by state.
    pub totals: Totals,
    /// Every budget declared, ranked.
    pub rows: Vec<IndexRow>,
    /// Always absent: an index holds every row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// As a list's.
    pub notes: Vec<String>,
    /// The budgets held but no longer declared.
    pub removed: Vec<IndexRemoved>,
    /// The changes it was told to hold.
    pub exported_changes: Vec<ExportedChange>,
}

impl IndexChange {
    pub(super) fn new(change: &Change, state: BudgetState, suspects: Option<Suspects>) -> Self {
        Self {
            amount: change.amount,
            percent: change.percent,
            noise_ratio: change.noise_ratio,
            kind: change.kind,
            began_at: change.began_at,
            from_zero: change.from_zero,
            state,
            suspects: Some(suspects),
        }
    }
}
// llmlint: ignore-end[invalid_states_unrepresentable]

// llmlint: ignore-block[invalid_states_unrepresentable] `{schema_version, unit, reason, past_fold_limit?, listing_incomplete?}` is the `history-unavailable` wire shape both SDKs generate their models from, its causes the same optional markers every other history document carries; `budget_of` builds it in one place from `Unavailable`, an enum holding exactly one cause, at `SCHEMA_VERSION`, and the history journeys hold each cause's document to its root.
/// The `history-unavailable` document a question about one budget answers with, and exits 2,
/// where its repository's history is unavailable: why, by the same marker the other documents
/// carry.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "history-unavailable")]
pub struct HistoryUnavailable {
    /// Always `1`.
    #[schemars(schema_with = "crate::model::schema_version_schema")]
    pub schema_version: u32,
    /// The repository.
    pub unit: String,
    /// Why, in one line.
    pub reason: String,
    /// Set where more base pushes follow its newest checkpoint than a reader folds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub past_fold_limit: Option<PastFoldLimit>,
    /// Set where the listing of its base pushes stopped short.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listing_incomplete: Option<ListingIncomplete>,
}
// llmlint: ignore-end[invalid_states_unrepresentable]
