//! The questions a history answers, the same in every layer: [`list`], [`tree`],
//! [`budget`], [`shifts`] and [`change`](self::change), and [`export`], which writes their
//! answers as static files.
//!
//! Every query reads what the cache holds of each repository asked about and sends nothing
//! remote, except that a repository the cache has never held is fetched once first, and a
//! query asked to `refresh` looks for newer results before answering.
//!
//! # Whose settings
//!
//! A repository's history is judged by that repository's own settings wherever it is read:
//! the `analysis` its newest saved base result states stands as the project layer
//! ([`config::resolve_for_unit`]), and a change by its own result's. The project file where
//! the reader stands states no `analysis` here; a flag or variable covers every repository
//! at once, and a named `--config` file takes the user file's place.
//!
//! # Filters
//!
//! [`Filter`] keeps a budget under a path, carrying at least one of some labels, and whose
//! id, budgets file or description contains a text, ignoring case; a budget has to pass
//! each given. Totals count the budgets that pass; a state narrows the rows alone.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::{self, Write as _};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::sync::{Mutex, PoisonError};

use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};

use super::cache::write_atomically;
use super::change::{BaseHistoryOf, judge_change_over};
use super::documents::{
    BudgetLeftOut, BudgetLimit, BudgetPoint, BudgetStep, BudgetStretch, ExportedChange,
    HistoryBudget, HistoryIndex, HistoryList, HistoryShifts, HistoryTree, HistoryUnavailable,
    IndexChange, IndexRemoved, IndexRow, ListedUnit, Shift, ShiftsUnit, TreeChild, TreeKind,
};
use super::rows::{budget_row, position_of, read_as_removed};
use super::store::{held_opened, held_rebuilt};
use super::{
    AnalysisSettings, Baseline, BudgetHistory, BudgetRow, BudgetState, ChangeKind, ChangeQuery,
    Commit, Dropped, EarlierLeftOut, Found, Held, History, HistoryChange, HistoryError,
    HistorySetup, ListingIncomplete, Measurements, PastFoldLimit, Reach, RegressionState, Rejected,
    Store, Stretch, Suspects, Totals, Unavailable, Unit, Window, between, held_branch_head,
    held_change_result, overview, refresh, refreshed_at, totals,
};
use crate::Direction;
use crate::config::{self, Analysis, ConfigError, Sources};
use crate::measured::{MeasuredRun, result_name};
use crate::model::SCHEMA_VERSION;

/// How many rows a page holds when no limit is given.
pub const PAGE_ROWS: NonZeroU32 = NonZeroU32::MIN.saturating_add(49);

/// Why a query could not be answered.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub enum QueryError {
    /// A setting is invalid, at the layer it names.
    Settings(ConfigError),
    /// The cache or the provider failed.
    History(HistoryError),
    /// The question names nothing there is, such as a budget no history holds or a cursor
    /// no query gave.
    Invalid(String),
    /// The question is of one budget of a repository whose history is unavailable.
    Unavailable(Box<HistoryUnavailable>),
}

impl fmt::Display for QueryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Settings(error) => write!(formatter, "{error}"),
            Self::History(error) => write!(formatter, "{error}"),
            Self::Invalid(reason) => formatter.write_str(reason),
            Self::Unavailable(unavailable) => formatter.write_str(&unavailable.reason),
        }
    }
}

impl std::error::Error for QueryError {}

impl From<HistoryError> for QueryError {
    fn from(error: HistoryError) -> Self {
        Self::History(error)
    }
}

impl From<ConfigError> for QueryError {
    fn from(error: ConfigError) -> Self {
        Self::Settings(error)
    }
}

/// What every query reads with: the store, the sources settings are resolved from, and
/// where history comes from.
pub struct Reader<'a> {
    store: &'a Store,
    sources: &'a Sources,
    setup: &'a HistorySetup,
}

impl fmt::Debug for Reader<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Reader")
            .field("setup", &self.setup)
            .finish_non_exhaustive()
    }
}

impl<'a> Reader<'a> {
    /// Read through `store`, resolving each repository's settings from `sources`, the
    /// repositories `setup` lists.
    #[must_use]
    pub fn new(store: &'a Store, sources: &'a Sources, setup: &'a HistorySetup) -> Self {
        Self {
            store,
            sources,
            setup,
        }
    }

    /// The units `named` picks, as [`Store::units`] gives them; a name that names nothing a
    /// provider can be asked about is a question refused, before anything is read.
    fn units(&self, named: &[String]) -> Result<Vec<Unit>, QueryError> {
        let units = self.store.units(self.setup, named)?;
        match units.iter().find_map(Unit::problem) {
            Some(problem) => Err(QueryError::Invalid(problem)),
            None => Ok(units),
        }
    }

    fn unit(&self, named: &str) -> Result<Unit, QueryError> {
        self.units(&[named.to_owned()])?
            .pop()
            .ok_or_else(|| QueryError::Invalid(format!("no repository {named}")))
    }

    /// `work` of what the cache holds of `unit`, its budgets read from its derived file one
    /// at a time as `work` works them out; where what was read did not hold together, the
    /// derived file is rebuilt and `work` done again over it.
    fn with_held<T>(
        &self,
        unit: &Unit,
        work: impl Fn(&Held) -> Result<T, QueryError>,
    ) -> Result<T, QueryError> {
        let held = held_opened(self.store, unit)?;
        let done = work(&held);
        if !held.is_damaged() {
            release(held);
            return done;
        }
        // Let go of the file read before it is written again.
        drop((done, held));
        let held = held_rebuilt(self.store, unit)?;
        let done = work(&held);
        release(held);
        done
    }

    /// `work` of what the cache holds of `unit`, as [`Reader::with_held`] does it but once:
    /// `None` where what was read did not hold together, the derived file then rebuilt for
    /// the next question to read, so that whatever `work` shares is begun again whole.
    fn with_held_once<T>(
        &self,
        unit: &Unit,
        work: impl Fn(&Held) -> Result<T, QueryError>,
    ) -> Result<Option<T>, QueryError> {
        let held = held_opened(self.store, unit)?;
        let done = work(&held);
        if !held.is_damaged() {
            release(held);
            return done.map(Some);
        }
        drop((done, held));
        release(held_rebuilt(self.store, unit)?);
        Ok(None)
    }

    /// What the cache holds of `unit`, judged by its own settings.
    fn load(&self, unit: &Unit) -> Result<Loaded, QueryError> {
        self.with_held(unit, |held| {
            let analysis = self.analysis_of(held)?;
            let history = held.analyse(None, &analysis.values());
            Ok(Loaded {
                refreshed_at: refreshed_at(self.store, unit)?,
                unit: unit.clone(),
                held: held.clone(),
                analysis,
                history,
            })
        })
    }

    fn load_all(&self, units: &[Unit]) -> Result<Vec<Loaded>, QueryError> {
        each_unit(units, |unit| self.load(unit))
    }

    /// `each` of the row of every budget of `unit` over `window`, by file then id, and what
    /// a list says of it beside them. Each budget's history is dropped once its row is
    /// worked out, and what the cache held once every row is, so a large repository is never
    /// held whole beside the others. `None` where its derived file did not hold together:
    /// `each` has then been given rows of it that no answer may count, and the file is
    /// rebuilt for the question to be asked again.
    fn load_rows<R: Send>(
        &self,
        unit: &Unit,
        window: &Window,
        each: impl Fn(BudgetRow) -> Option<R> + Sync,
    ) -> Result<Option<(Summary, Vec<R>)>, QueryError> {
        self.with_held_once(unit, |held| {
            let analysis = self.analysis_of(held)?;
            let rows = held.each_row(
                &analysis.values(),
                &unit.repository,
                window,
                |_, _| true,
                &each,
            );
            let summary = Summary::new(unit, held, analysis, refreshed_at(self.store, unit)?);
            Ok((summary, rows))
        })
    }

    /// The shifts of `unit` that began inside `window`, unranked, and its settings; each
    /// budget's history is worked out and dropped in turn once its shifts are taken. With no
    /// window, as for a question refused once each repository is read, none are taken.
    fn load_shifts(
        &self,
        unit: &Unit,
        window: Option<&Window>,
    ) -> Result<(ShiftsUnit, Vec<Shift>), QueryError> {
        self.with_held(unit, |held| {
            let analysis = self.analysis_of(held)?;
            // Read as `load` reads it, so that a repository whose cache cannot say when it
            // was refreshed is refused here as there.
            refreshed_at(self.store, unit)?;
            let shifts = window.map_or_else(Vec::new, |window| {
                held.analyse_each(
                    None,
                    None,
                    &analysis.values(),
                    false,
                    |_, _, _| true,
                    |budget| budget_shifts(&unit.repository, &budget, window),
                )
                .concat()
            });
            let listed = ShiftsUnit {
                unit: unit.repository.clone(),
                analysis,
                past_fold_limit: past_fold_limit(held.why_unavailable()),
                listing_incomplete: listing_incomplete(held.why_unavailable()),
            };
            Ok((listed, shifts))
        })
    }

    /// The settings `held`'s repository is judged by: its newest saved run's.
    fn analysis_of(&self, held: &Held) -> Result<Analysis, QueryError> {
        let newest = held.newest.as_ref();
        let name = newest.map_or_else(String::new, |run| format!("run {}", run.run_id));
        Ok(config::resolve_for_unit(
            self.sources,
            newest.and_then(|run| run.analysis.as_ref()),
            &name,
        )?
        .analysis)
    }

    fn refreshed(&self, units: &[Unit], asked: bool) -> Result<(), QueryError> {
        if asked {
            refresh(self.store, units)?;
        }
        Ok(())
    }
}

/// The most repositories a question asked across several reads and analyses at once: each
/// one's analysis already spreads over the threads the host offers, so more side by side
/// would only hold more histories at once.
pub(crate) const UNITS_AT_ONCE: usize = 4;

/// `work` of each repository, in their order, no more than [`UNITS_AT_ONCE`] at once, each
/// thread taking the next repository as it finishes the last; one that panics answers as a
/// history that could not be read.
fn each_unit<R: Send>(
    units: &[Unit],
    work: impl Fn(&Unit) -> Result<R, QueryError> + Sync,
) -> Result<Vec<R>, QueryError> {
    // Unwind safe because nothing a panicking repository leaves half done is read: its
    // answer is an error, and every question returns the first error before it reads what
    // the work shares, such as a list's kept rows; the cache is written a whole file at once.
    let guarded = |unit: &Unit| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(unit))).unwrap_or_else(|_| {
            Err(QueryError::Invalid(
                "a repository's history could not be read".into(),
            ))
        })
    };
    let threads = UNITS_AT_ONCE.min(units.len());
    let answers: Vec<Mutex<Option<Result<R, QueryError>>>> =
        units.iter().map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    let drain = || {
        loop {
            let index = next.fetch_add(1, AtomicOrdering::Relaxed);
            let (Some(unit), Some(answer)) = (units.get(index), answers.get(index)) else {
                break;
            };
            let worked = guarded(unit);
            *answer.lock().unwrap_or_else(PoisonError::into_inner) = Some(worked);
        }
    };
    let drain = &drain;
    std::thread::scope(|scope| {
        // A thread the host refuses to start leaves its repositories to the others and to
        // this one, which drains the same queue: no test can make the host refuse, and this
        // thread alone drains it for a question of one repository, as every test of one
        // asks. A worker never panics, as each repository's work is guarded.
        let workers: Vec<_> = (1..threads)
            .filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, drain).ok())
            .collect();
        drain();
        for worker in workers {
            let _ = worker.join();
        }
    });
    answers
        .into_iter()
        .map(|answer| {
            answer
                .into_inner()
                .unwrap_or_else(PoisonError::into_inner)
                .unwrap_or_else(|| {
                    Err(QueryError::Invalid(
                        "a repository's history could not be read".into(),
                    ))
                })
        })
        .collect()
}

/// A repository's history as the cache holds it, judged.
struct Loaded {
    unit: Unit,
    held: Held,
    analysis: Analysis,
    history: History,
    refreshed_at: Option<DateTime<Utc>>,
}

impl Loaded {
    fn summary(&self) -> Summary {
        Summary::new(
            &self.unit,
            &self.held,
            self.analysis.clone(),
            self.refreshed_at,
        )
    }
}

/// What a list says of a repository beside its rows.
struct Summary {
    unit: Unit,
    analysis: Analysis,
    refreshed_at: Option<DateTime<Utc>>,
    runs: u32,
    limited: bool,
    rejected: Vec<Rejected>,
    dropped: Option<Dropped>,
    unavailable: Option<Unavailable>,
}

impl Summary {
    fn new(
        unit: &Unit,
        held: &Held,
        analysis: Analysis,
        refreshed_at: Option<DateTime<Utc>>,
    ) -> Self {
        Self {
            unit: unit.clone(),
            analysis,
            refreshed_at,
            runs: u32::try_from(held.commits().len()).unwrap_or(u32::MAX),
            limited: held.reach == Reach::Limited,
            rejected: held.rejected.clone(),
            dropped: held.dropped,
            unavailable: held.why_unavailable().cloned(),
        }
    }
}

/// How rows are ordered.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    /// By the rank: each row's change in multiples of its noise, largest first.
    #[default]
    Change,
    /// Alphabetically by id, then budgets file, then repository.
    Name,
}

impl Sort {
    /// Every order, the default first.
    pub const ALL: [Self; 2] = [Self::Change, Self::Name];

    /// Its name on the command line and in each SDK.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Change => "change",
            Self::Name => "name",
        }
    }
}

/// Which budgets a query keeps.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Filter {
    /// Keep a budget whose budgets file is this file or under this folder; the repository's
    /// root when `None` or empty.
    pub path: Option<String>,
    /// Keep a budget carrying at least one of these; any when empty.
    pub labels: Vec<String>,
    /// Keep a budget whose id, budgets file or description contains this, ignoring case.
    pub search: Option<String>,
}

impl Filter {
    /// Keeps every budget.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn path(&self) -> &str {
        self.path.as_deref().unwrap_or_default().trim_matches('/')
    }

    /// Whether `row` passes.
    #[must_use]
    pub fn keeps(&self, row: &BudgetRow) -> bool {
        under(&row.file, self.path())
            && (self.labels.is_empty()
                || row.labels.iter().any(|label| self.labels.contains(label)))
            && searched(self.search.as_deref(), row)
    }
}

/// Whether `file` is `path` or under the folder `path`; every file is under the root.
fn under(file: &str, path: &str) -> bool {
    path.is_empty()
        || file == path
        || file
            .strip_prefix(path)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Whether `row`'s id, budgets file or description contains `search`, ignoring case.
fn searched(search: Option<&str>, row: &BudgetRow) -> bool {
    let Some(search) = search.filter(|search| !search.is_empty()) else {
        return true;
    };
    let search = search.to_lowercase();
    [Some(&row.id), Some(&row.file), row.description.as_ref()]
        .into_iter()
        .flatten()
        .any(|text| text.to_lowercase().contains(&search))
}

/// The window from `since` and `until`: by default the [`WINDOW_DAYS`](super::WINDOW_DAYS)
/// days up to now; refused when it would start after it ends.
fn window_of(
    since: Option<DateTime<Utc>>,
    until: Option<DateTime<Utc>>,
) -> Result<Window, QueryError> {
    let until = until.unwrap_or_else(Utc::now);
    match since {
        Some(since) if since > until => Err(QueryError::Invalid(format!(
            "the window would start at {} after it ends at {}; give a start no later than its end",
            since.to_rfc3339(),
            until.to_rfc3339()
        ))),
        Some(since) => Ok(Window::new(since, until)),
        None => Ok(Window::ending(until)),
    }
}

// llmlint: ignore-block[invalid_states_unrepresentable] A repository, budget id, budgets file, reference and head are whatever the configuration, the saved results and the provider name them, opaque to this library, so a question keeps them as the program gave them: `Reader` refuses a blank or unconfigured repository, `unaskable` a blank reference or commit, and `export` every change it holds, each before anything is read, and a budget id or file the history does not hold, a blank one included, is refused once it is read; all as `QueryError::Invalid`, which the CLI exits 2 on.
/// `list`'s question.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ListQuery {
    /// The repositories; the configured ones, else the checkout's, when empty.
    pub units: Vec<String>,
    /// Which budgets.
    pub filter: Filter,
    /// Keep only rows in these states; every state when empty.
    pub states: Vec<BudgetState>,
    /// The order.
    pub sort: Sort,
    /// The window's start; 7 days before its end by default.
    pub since: Option<DateTime<Utc>>,
    /// The window's end; now by default.
    pub until: Option<DateTime<Utc>>,
    /// The rows a page holds; [`PAGE_ROWS`] by default.
    pub limit: Option<NonZeroU32>,
    /// Where the page starts: a `next_cursor` an earlier answer gave.
    pub cursor: Option<Cursor>,
    /// Look for newer results first.
    pub refresh: bool,
}

impl ListQuery {
    /// Every budget of the configured repositories, ranked, the first page.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

/// `tree`'s question.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeQuery {
    /// The repository.
    pub unit: String,
    /// Which budgets; its `path` is the folder answered for.
    pub filter: Filter,
    /// The window's start.
    pub since: Option<DateTime<Utc>>,
    /// The window's end.
    pub until: Option<DateTime<Utc>>,
    /// Look for newer results first.
    pub refresh: bool,
}

impl TreeQuery {
    /// The root of `unit`.
    #[must_use]
    pub fn new(unit: impl Into<String>) -> Self {
        Self {
            unit: unit.into(),
            filter: Filter::new(),
            since: None,
            until: None,
            refresh: false,
        }
    }
}

/// `budget`'s question.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetQuery {
    /// The repository.
    pub unit: String,
    /// The budget's id.
    pub id: String,
    /// Its budgets file, where the id is in several.
    pub file: Option<String>,
    /// The window's start.
    pub since: Option<DateTime<Utc>>,
    /// The window's end.
    pub until: Option<DateTime<Utc>>,
    /// Look for newer results first.
    pub refresh: bool,
}

impl BudgetQuery {
    /// Budget `id` of `unit`.
    #[must_use]
    pub fn new(unit: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            unit: unit.into(),
            id: id.into(),
            file: None,
            since: None,
            until: None,
            refresh: false,
        }
    }
}

/// `shifts`' question.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ShiftsQuery {
    /// The repositories; the configured ones, else the checkout's, when empty.
    pub units: Vec<String>,
    /// The window's start.
    pub since: Option<DateTime<Utc>>,
    /// The window's end.
    pub until: Option<DateTime<Utc>>,
    /// Look for newer results first.
    pub refresh: bool,
}

impl ShiftsQuery {
    /// The configured repositories' shifts over the default window.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

/// `change`'s question.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeRowsQuery {
    /// The repository.
    pub unit: String,
    /// The change.
    pub change: ChangeQuery,
    /// Keep a row whose id, budgets file or description contains this, ignoring case.
    pub search: Option<String>,
    /// Keep only rows in these states.
    pub states: Vec<BudgetState>,
    /// The order.
    pub sort: Sort,
    /// The rows a page holds; [`PAGE_ROWS`] by default, every row for `Some(NonZeroU32::MAX)`.
    pub limit: Option<NonZeroU32>,
    /// Where the page starts: a `next_cursor` an earlier answer gave.
    pub cursor: Option<Cursor>,
    /// Look for newer results first.
    pub refresh: bool,
}

impl ChangeRowsQuery {
    /// Change `change` of `unit`, the first page.
    #[must_use]
    pub fn new(unit: impl Into<String>, change: ChangeQuery) -> Self {
        Self {
            unit: unit.into(),
            change,
            search: None,
            states: Vec::new(),
            sort: Sort::Change,
            limit: None,
            cursor: None,
            refresh: false,
        }
    }
}

/// A change an export is told to hold: the repository, reference and head `change` takes.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportChange {
    /// The repository.
    pub unit: String,
    /// What the change is known by.
    pub reference: String,
    /// Its head commit.
    pub head: Option<String>,
}

impl ExportChange {
    /// Change `reference` of `unit`, its head `head`.
    #[must_use]
    pub fn new(
        unit: impl Into<String>,
        reference: impl Into<String>,
        head: Option<String>,
    ) -> Self {
        Self {
            unit: unit.into(),
            reference: reference.into(),
            head,
        }
    }

    /// `UNIT:REF[:HEAD]`, as `--change` takes it: neither a repository nor a branch name
    /// holds a colon. `None` for text that is not.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let parts: Vec<&str> = text.split(':').collect();
        let blank = |part: &&str| part.trim().is_empty();
        match parts.as_slice() {
            [unit, reference] if !blank(unit) && !blank(reference) => {
                Some(Self::new(*unit, *reference, None))
            }
            [unit, reference, head] if !blank(unit) && !blank(reference) && !blank(head) => {
                Some(Self::new(*unit, *reference, Some((*head).to_owned())))
            }
            _ => None,
        }
    }
}

/// `export`'s question.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportQuery {
    /// The directory written.
    pub out: PathBuf,
    /// The repositories; the configured ones, else the checkout's, when empty.
    pub units: Vec<String>,
    /// The changes to hold.
    pub changes: Vec<ExportChange>,
    /// Look for newer results first.
    pub refresh: bool,
}

impl ExportQuery {
    /// Export to `out`, holding no change.
    #[must_use]
    pub fn new(out: impl Into<PathBuf>) -> Self {
        Self {
            out: out.into(),
            units: Vec::new(),
            changes: Vec::new(),
            refresh: false,
        }
    }
}
// llmlint: ignore-end[invalid_states_unrepresentable]

/// A repository's short name: the repository without a leading host, a first segment
/// holding a dot.
fn label(repository: &str) -> String {
    match repository.split_once('/') {
        Some((host, rest)) if host.contains('.') && !rest.is_empty() => rest.to_owned(),
        _ => repository.to_owned(),
    }
}

fn listed_unit(summary: &Summary, totals: Totals) -> ListedUnit {
    ListedUnit {
        unit: summary.unit.repository.clone(),
        label: label(&summary.unit.repository),
        refreshed_at: summary.refreshed_at,
        runs: summary.runs,
        limited: summary.limited,
        analysis: summary.analysis.clone(),
        totals,
        past_fold_limit: past_fold_limit(summary.unavailable.as_ref()),
        listing_incomplete: listing_incomplete(summary.unavailable.as_ref()),
    }
}

fn past_fold_limit(why: Option<&Unavailable>) -> Option<PastFoldLimit> {
    match why {
        Some(Unavailable::PastFoldLimit(past)) => Some(past.clone()),
        _ => None,
    }
}

fn listing_incomplete(why: Option<&Unavailable>) -> Option<ListingIncomplete> {
    match why {
        Some(Unavailable::ListingIncomplete(incomplete)) => Some(incomplete.clone()),
        _ => None,
    }
}

/// Each saved run left out and why, and what each compact file left out for size.
fn notes(summaries: &[Summary]) -> Vec<String> {
    let mut notes = Vec::new();
    for summary in summaries {
        let unit = &summary.unit.repository;
        for rejected in &summary.rejected {
            notes.push(format!(
                "{unit}: left out {}: {}",
                rejected.name, rejected.reason
            ));
        }
        if let Some(dropped) = summary.dropped.filter(|dropped| !dropped.is_empty()) {
            let mut parts = Vec::new();
            let count = |count: u32, one: &str, many: &str| {
                format!("{count} {}", if count == 1 { one } else { many })
            };
            if dropped.links > 0 {
                parts.push(format!(
                    "the links of {}",
                    count(dropped.links, "result", "results")
                ));
            }
            if dropped.runs > 0 {
                parts.push(format!(
                    "the {}, whose results joined the earlier history",
                    count(dropped.runs, "oldest run", "oldest runs")
                ));
            }
            if dropped.steps > 0 {
                parts.push(count(dropped.steps, "older step", "older steps"));
            }
            if dropped.budgets > 0 {
                parts.push(format!(
                    "the whole earlier history of {}",
                    count(dropped.budgets, "budget", "budgets")
                ));
            }
            notes.push(format!(
                "{unit}: its compact history left out for size {}",
                parts.join(", ")
            ));
        }
    }
    notes
}

fn compare(sort: Sort, left: &BudgetRow, right: &BudgetRow) -> Ordering {
    match sort {
        Sort::Change => super::compare_rows(left, right),
        Sort::Name => left
            .id
            .to_lowercase()
            .cmp(&right.id.to_lowercase())
            .then_with(|| left.id.cmp(&right.id))
            .then_with(|| left.file.cmp(&right.file))
            .then_with(|| left.unit.cmp(&right.unit)),
    }
}

/// Where a page starts, as a `next_cursor` an answer gave it: the rows before it in the
/// question's order. Read from the text an answer wrote, and refused when it is no such
/// position; one past the rows a question has is refused when that question is answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor(usize);

impl std::str::FromStr for Cursor {
    type Err = QueryError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse::<usize>().map(Cursor).map_err(|_| {
            QueryError::Invalid(format!(
                "{text:?} is not a cursor this question gave; start again without one"
            ))
        })
    }
}

impl fmt::Display for Cursor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

/// The page of `rows` `cursor` starts and `limit` holds, and the next page's cursor.
fn page<T>(
    rows: Vec<T>,
    limit: Option<NonZeroU32>,
    cursor: Option<Cursor>,
) -> Result<(Vec<T>, Option<String>), QueryError> {
    let matched = rows.len();
    page_of(rows, matched, limit, cursor)
}

/// [`page`] of `matched` rows in order, of which `rows` holds at least the first the page
/// ends at.
fn page_of<T>(
    mut rows: Vec<T>,
    matched: usize,
    limit: Option<NonZeroU32>,
    cursor: Option<Cursor>,
) -> Result<(Vec<T>, Option<String>), QueryError> {
    let limit = limit.unwrap_or(PAGE_ROWS).get();
    let start = match cursor {
        None => 0,
        Some(Cursor(start)) if start <= matched => start,
        Some(cursor) => {
            return Err(QueryError::Invalid(format!(
                "\"{cursor}\" is not a cursor this question gave; start again without one"
            )));
        }
    };
    let end = start.saturating_add(limit as usize).min(matched);
    let next = (end < matched).then(|| Cursor(end).to_string());
    rows.truncate(end);
    rows.drain(..start.min(rows.len()));
    Ok((rows, next))
}

/// The most times a list is worked out, each after a damaged derived file was rebuilt: a
/// file just rebuilt holds together unless the cache does not keep what it is given.
const LIST_PASSES: usize = 3;

/// The first rows in a question's order of those offered, as many as its page ends at, and
/// how many were offered: never more than twice those rows at once, whatever is offered.
struct Leading {
    sort: Sort,
    keep: usize,
    rows: Vec<BudgetRow>,
    offered: usize,
}

impl Leading {
    fn new(sort: Sort, limit: Option<NonZeroU32>, cursor: Option<Cursor>) -> Self {
        let limit = limit.unwrap_or(PAGE_ROWS).get() as usize;
        let start = cursor.map_or(0, |Cursor(start)| start);
        Self {
            sort,
            keep: start.saturating_add(limit),
            rows: Vec::new(),
            offered: 0,
        }
    }

    fn offer(&mut self, row: BudgetRow) {
        self.offered += 1;
        self.rows.push(row);
        if self.rows.len() >= self.keep.saturating_mul(2) {
            self.cut();
        }
    }

    /// Only the first `keep` rows, in order. Rows that compare equal are of one budget of a
    /// repository asked about twice, alike whichever is kept.
    fn cut(&mut self) {
        let sort = self.sort;
        self.rows.sort_by(|left, right| compare(sort, left, right));
        self.rows.truncate(self.keep);
    }

    fn page(
        mut self,
        limit: Option<NonZeroU32>,
        cursor: Option<Cursor>,
    ) -> Result<(Vec<BudgetRow>, Option<String>), QueryError> {
        self.cut();
        page_of(self.rows, self.offered, limit, cursor)
    }
}

/// Every budget's row across the repositories asked about, ranked, a page at a time. No
/// more than a fixed few repositories are read and analysed at once, however many are
/// asked about, and no more rows
/// are kept than the page and those before it, beside what each budget counts for.
///
/// # Errors
/// When a setting is invalid, the cache or provider fails, or the cursor or limit is one
/// no query gives.
pub fn list(reader: &Reader<'_>, query: &ListQuery) -> Result<HistoryList, QueryError> {
    let units = reader.units(&query.units)?;
    reader.refreshed(&units, query.refresh)?;
    let window = window_of(query.since, query.until)?;
    // Every repository's rows are offered to one page, so a repository whose derived file
    // proves damaged once some of its rows are offered begins the page again, over the file
    // rebuilt, rather than offering its rows twice.
    let mut passes = 0;
    let (leading, loaded) = loop {
        let leading = Mutex::new(Leading::new(query.sort, query.limit, query.cursor));
        let loaded = each_unit(&units, |unit| {
            reader.load_rows(unit, &window, |row| {
                if !query.filter.keeps(&row) {
                    return None;
                }
                let counted = (row.state, row.over_limit);
                if query.states.is_empty() || query.states.contains(&row.state) {
                    leading
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .offer(row);
                }
                Some(counted)
            })
        })?;
        if let Some(loaded) = loaded.into_iter().collect::<Option<Vec<_>>>() {
            break (leading, loaded);
        }
        passes += 1;
        if passes == LIST_PASSES {
            return Err(QueryError::History(HistoryError::new(
                "a repository's derived history did not hold together, even rebuilt",
            )));
        }
    };
    let mut all = Totals::default();
    let mut listed = Vec::new();
    let mut summaries = Vec::new();
    for (summary, counted) in loaded {
        let mut unit_totals = Totals::default();
        for (state, over_limit) in counted {
            unit_totals.count(state, over_limit);
            all.count(state, over_limit);
        }
        listed.push(listed_unit(&summary, unit_totals));
        summaries.push(summary);
    }
    let leading = leading.into_inner().unwrap_or_else(PoisonError::into_inner);
    let (rows, next_cursor) = leading.page(query.limit, query.cursor)?;
    let notes = notes(&summaries);
    Ok(HistoryList {
        schema_version: SCHEMA_VERSION,
        observed_at: Utc::now(),
        window,
        units: listed,
        totals: all,
        rows,
        next_cursor,
        notes,
    })
}

/// Free `value` on a thread of its own: a large history takes a while to free, and the
/// answer is ready before it is. A process that ends meanwhile ends that thread with it.
fn release<T: Send + 'static>(value: T) {
    // A thread that cannot be started frees it here instead, as the closure is dropped.
    let _ = std::thread::Builder::new().spawn(move || drop(value));
}

/// What a tree keeps of a budget's row: the child of its level it counts in, if any, and
/// what it counts as.
struct Counted {
    child: Option<(String, TreeKind)>,
    state: BudgetState,
    over_limit: Option<bool>,
}

/// One level of a repository's folders and budgets files: those directly under the filter's
/// path holding a budget that passes it.
///
/// # Errors
/// As [`list`].
pub fn tree(reader: &Reader<'_>, query: &TreeQuery) -> Result<HistoryTree, QueryError> {
    let unit = reader.unit(&query.unit)?;
    reader.refreshed(std::slice::from_ref(&unit), query.refresh)?;
    reader.with_held(&unit, |held| tree_of(reader, query, &unit, held))
}

/// [`tree`] of what the cache holds of `unit`.
fn tree_of(
    reader: &Reader<'_>,
    query: &TreeQuery,
    unit: &Unit,
    held: &Held,
) -> Result<HistoryTree, QueryError> {
    let analysis = reader.analysis_of(held)?;
    let window = window_of(query.since, query.until)?;
    let path = query.filter.path().to_owned();
    // Only the budgets under the level are worked out, each kept as its state and the child
    // it counts in, if any: a budgets file asked for is a level with no children.
    let kept: Vec<Counted> = held.each_row(
        &analysis.values(),
        &unit.repository,
        &window,
        |file, _| under(file, &path),
        |row| {
            if !query.filter.keeps(&row) {
                return None;
            }
            let rest = if path.is_empty() {
                Some(row.file.as_str())
            } else {
                row.file
                    .strip_prefix(&path)
                    .and_then(|rest| rest.strip_prefix('/'))
            };
            let child = rest.map(|rest| match rest.split_once('/') {
                Some((folder, _)) => (folder.to_owned(), TreeKind::Folder),
                None => (rest.to_owned(), TreeKind::File),
            });
            Some(Counted {
                child,
                state: row.state,
                over_limit: row.over_limit,
            })
        },
    );
    let mut all = Totals::default();
    let mut children: BTreeMap<String, (TreeKind, Totals)> = BTreeMap::new();
    for counted in kept {
        all.count(counted.state, counted.over_limit);
        if let Some((name, kind)) = counted.child {
            children
                .entry(name)
                .or_insert_with(|| (kind, Totals::default()))
                .1
                .count(counted.state, counted.over_limit);
        }
    }
    let children = children
        .into_iter()
        .map(|(name, (kind, totals))| TreeChild {
            path: if path.is_empty() {
                name.clone()
            } else {
                format!("{path}/{name}")
            },
            name,
            kind,
            totals,
        })
        .collect();
    Ok(HistoryTree {
        schema_version: SCHEMA_VERSION,
        unit: unit.repository.clone(),
        path,
        window,
        analysis,
        totals: all,
        children,
        past_fold_limit: past_fold_limit(held.why_unavailable()),
        listing_incomplete: listing_incomplete(held.why_unavailable()),
    })
}

/// The budget `query` names among `budgets`: the one of its file, else the one declared of
/// those with its id, else the only one.
fn find<'h>(
    budgets: &'h [BudgetHistory],
    unit: &str,
    id: &str,
    file: Option<&str>,
) -> Result<&'h BudgetHistory, QueryError> {
    let matching: Vec<&BudgetHistory> = budgets
        .iter()
        .filter(|budget| budget.id == id && file.is_none_or(|file| budget.file == file))
        .filter(|budget| !budget.stretches.is_empty())
        .collect();
    let declared: Vec<&BudgetHistory> = matching
        .iter()
        .copied()
        .filter(|budget| budget.declared())
        .collect();
    match (matching.as_slice(), declared.as_slice()) {
        ([], _) => Err(QueryError::Invalid(format!(
            "{unit}'s history holds no budget {id}{}; `onebudgetspec history list --unit {unit} --search {id}` lists those it holds",
            file.map_or_else(String::new, |file| format!(" in {file}"))
        ))),
        ([only], _) | (_, [only]) => Ok(only),
        (several, _) => Err(QueryError::Invalid(format!(
            "{unit}'s history holds a budget {id} in {}; name one with --file",
            several
                .iter()
                .map(|budget| budget.file.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// One budget's whole story: its row, measurements, steps, stretches, regressions and
/// limits.
///
/// # Errors
/// As [`list`], and when no budget, or more than one, has the id asked for.
pub fn budget(reader: &Reader<'_>, query: &BudgetQuery) -> Result<HistoryBudget, QueryError> {
    let unit = reader.unit(&query.unit)?;
    reader.refreshed(std::slice::from_ref(&unit), query.refresh)?;
    reader.with_held(&unit, |held| budget_of(reader, query, &unit, held))
}

/// [`budget`] of what the cache holds of `unit`.
fn budget_of(
    reader: &Reader<'_>,
    query: &BudgetQuery,
    unit: &Unit,
    held: &Held,
) -> Result<HistoryBudget, QueryError> {
    if let Some(why) = held.why_unavailable() {
        return Err(QueryError::Unavailable(Box::new(HistoryUnavailable {
            schema_version: SCHEMA_VERSION,
            unit: unit.repository.clone(),
            reason: why.line(&unit.repository),
            past_fold_limit: past_fold_limit(Some(why)),
            listing_incomplete: listing_incomplete(Some(why)),
        })));
    }
    let analysis = reader.analysis_of(held)?;
    let window = window_of(query.since, query.until)?;
    let settings = analysis.values();
    let file = query.file.as_deref();
    // Only the budgets with the id asked for, of its file where one is named, are worked out.
    let named = held.analyse_each(
        None,
        None,
        &settings,
        false,
        |held_file, id, _| id == query.id && file.is_none_or(|file| file == held_file),
        |budget| budget,
    );
    let found = find(&named, &unit.repository, &query.id, file)?;
    let document = budget_document(
        &Described {
            held,
            analysis: &analysis,
            settings: &settings,
            unit: &unit.repository,
        },
        found,
        &window,
    );
    Ok(document)
}

/// What a budget's document is written from beside its history: what its repository holds,
/// and the settings it was judged by.
struct Described<'a> {
    held: &'a Held,
    analysis: &'a Analysis,
    settings: &'a AnalysisSettings,
    unit: &'a str,
}

impl Loaded {
    fn described(&self) -> Described<'_> {
        Described {
            held: &self.held,
            analysis: &self.analysis,
            settings: &self.history.settings,
            unit: &self.unit.repository,
        }
    }
}

fn budget_document(
    described: &Described<'_>,
    budget: &BudgetHistory,
    window: &Window,
) -> HistoryBudget {
    let base = &described.held.base;
    let mut row = budget_row(described.settings, budget, described.unit, window)
        .unwrap_or_else(|| unreachable_row(budget));
    if let Some(removed) = &budget.removed {
        read_as_removed(&mut row, removed);
    }
    let positions: HashMap<&str, usize> = base
        .commits
        .iter()
        .enumerate()
        .map(|(position, commit)| (commit.sha.as_str(), position))
        .collect();
    let mut steps = Vec::new();
    let mut points = Vec::new();
    let newest = budget.stretches.len().checked_sub(1);
    for (index, stretch) in budget.stretches.iter().enumerate() {
        // Only the newest stretch's baseline places a figure: a row shows no other.
        let settings = (Some(index) == newest).then_some(described.settings);
        points.extend(points_of(
            described.held,
            stretch,
            index,
            steps.len(),
            window,
            settings,
        ));
        steps.extend(stretch.steps.iter().map(|step| BudgetStep {
            first: step.first.clone(),
            last: step.last.clone(),
            from: step.from,
            to: step.to,
            mean: step.mean,
            low: step.low,
            high: step.high,
            sd: step.sd,
            noise: step.noise,
            measurements: step.measurements,
            stretch: index,
        }));
    }
    let left_out = described
        .held
        .dropped
        .filter(|dropped| !dropped.is_empty())
        .map(|dropped| {
            let counts = budget
                .left_out
                .map(|left| left.counts())
                .unwrap_or_default();
            BudgetLeftOut {
                links: dropped.links,
                steps: counts.steps,
                limits: counts.limits,
                remeasured: counts.remeasured,
                history: matches!(budget.left_out, Some(EarlierLeftOut::Whole(_))),
            }
        });
    HistoryBudget {
        schema_version: SCHEMA_VERSION,
        window: *window,
        analysis: described.analysis.clone(),
        row,
        points,
        steps,
        stretches: budget.stretches.iter().map(stretch_document).collect(),
        regressions: budget
            .stretches
            .iter()
            .flat_map(|stretch| &stretch.regressions)
            // A removal ends an open regression.
            .filter(|regression| budget.removed.is_none() || !regression.is_open())
            .cloned()
            .collect(),
        limits: limits_of(base, &positions, budget),
        limit_known_from: budget.limit_known_from.clone(),
        unmeasured_commits: unmeasured_commits(base, &positions, budget, window),
        left_out,
    }
}

/// The points of `stretch`, the `index`th, with a value inside `window`; its steps begin at
/// `first_step` in the document's. Each is placed from the stretch's newest baseline under
/// `settings`, given for the newest stretch alone.
fn points_of(
    held: &Held,
    stretch: &Stretch,
    index: usize,
    first_step: usize,
    window: &Window,
    settings: Option<&AnalysisSettings>,
) -> Vec<BudgetPoint> {
    let placed = settings.zip(stretch.level());
    stretch
        .points
        .iter()
        .filter(|point| window.contains(point.at()))
        .filter_map(|point| {
            let value = point.value()?;
            Some(BudgetPoint {
                commit: stretch.commit_related.then(|| point.commit.clone()),
                value,
                samples: (!point.sample_values.is_empty()).then(|| point.sample_values.clone()),
                low: point.samples.map(|range| range.low),
                high: point.samples.map(|range| range.high),
                measured_at: point.at(),
                replayed: matches!(point.reading, super::Reading::Value { replayed: true, .. }),
                run_url: held.run_url(&point.commit.sha).map(str::to_owned),
                link: point.link.clone().or_else(|| stretch.link.clone()),
                result_link: point.link.clone(),
                position: placed.and_then(|(settings, step)| {
                    position_of(settings, stretch.budget.direction, value, step)
                }),
                limit: Some(point.limit),
                step: point.step.map(|step| first_step + step),
                stretch: index,
            })
        })
        .collect()
}

/// `budget`'s limits, oldest first: the first held, then each change from the run before,
/// naming the commits since that run. A budget that is not commit related still names
/// them: a limit is changed in its budgets file.
fn limits_of(
    base: &super::Base,
    positions: &HashMap<&str, usize>,
    budget: &BudgetHistory,
) -> Vec<BudgetLimit> {
    let mut points: Vec<(usize, &super::Point)> = budget
        .stretches
        .iter()
        .flat_map(|stretch| stretch.points.iter())
        .filter_map(|point| Some((*positions.get(point.commit.sha.as_str())?, point)))
        .collect();
    // In commit order, oldest first, whatever order a budget's points are measured in.
    points.sort_by_key(|(position, _)| std::cmp::Reverse(*position));
    let mut limits: Vec<BudgetLimit> = Vec::new();
    let mut before: Option<(f64, usize)> = None;
    for (position, point) in points {
        if before.is_none_or(|(limit, _)| limit.total_cmp(&point.limit).is_ne()) {
            limits.push(BudgetLimit {
                from: before.map(|(limit, _)| limit),
                to: point.limit,
                at: point.commit.committed_at,
                commits: match before {
                    Some((_, older)) => between(base, Some(older), position),
                    None => Suspects {
                        commits: vec![point.commit.clone()],
                        total: 1,
                        span: None,
                    },
                },
            });
        }
        before = Some((point.limit, position));
    }
    limits
}

/// The base commits inside `window`, since `budget`'s first measurement, with no value of
/// it; none for a budget that is not commit related.
fn unmeasured_commits(
    base: &super::Base,
    positions: &HashMap<&str, usize>,
    budget: &BudgetHistory,
    window: &Window,
) -> Vec<Commit> {
    if !budget.newest().is_none_or(|stretch| stretch.commit_related) {
        return Vec::new();
    }
    let measured: HashSet<&str> = budget
        .stretches
        .iter()
        .flat_map(|stretch| stretch.points.iter())
        .filter(|point| point.value().is_some())
        .map(|point| point.commit.sha.as_str())
        .collect();
    let Some(oldest) = measured.iter().filter_map(|sha| positions.get(sha)).max() else {
        return Vec::new();
    };
    base.commits[..=*oldest]
        .iter()
        .rev()
        .filter(|commit| window.contains(commit.committed_at))
        .filter(|commit| !measured.contains(commit.sha.as_str()))
        .cloned()
        .collect()
}

/// A budget with stretches always has a row; this stands where it would not.
fn unreachable_row(budget: &BudgetHistory) -> BudgetRow {
    let newest = budget.newest();
    BudgetRow {
        unit: String::new(),
        file: budget.file.clone(),
        id: budget.id.clone(),
        path: Vec::new(),
        labels: Vec::new(),
        description: None,
        measure_unit: newest.map(|s| s.budget.unit.clone()).unwrap_or_default(),
        direction: newest.map_or(Direction::Max, |s| s.budget.direction),
        limit: newest.map_or(0.0, |s| s.budget.threshold),
        state: BudgetState::Unmeasured,
        reason: Some("no result in the analysed history".into()),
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
        removed: budget.removed.clone(),
        suspects: None,
        trend: Vec::new(),
    }
}

fn stretch_document(stretch: &Stretch) -> BudgetStretch {
    BudgetStretch {
        from: stretch.from,
        to: stretch.to,
        measure_unit: stretch.budget.unit.clone(),
        direction: stretch.budget.direction,
        measure: stretch.budget.measure,
        command: stretch.budget.command.clone(),
        commit_related: stretch.commit_related,
        learning: match &stretch.baseline {
            Baseline::Learning { reason } => Some(reason.clone()),
            Baseline::Steady => None,
        },
        remeasured: stretch.remeasured.clone(),
    }
}

/// What became of `found`, a substantial change of `stretch`: the state of the regression
/// it opened, `better` for an improvement, else `normal`.
fn found_state(stretch: &Stretch, found: &Found) -> BudgetState {
    let opened = stretch
        .regressions
        .iter()
        .find(|regression| regression.opened_at == found.begins);
    if let Some(regression) = opened {
        return match regression.state {
            RegressionState::Open => BudgetState::Worse,
            RegressionState::Fixed => BudgetState::Fixed,
            RegressionState::Accepted => BudgetState::Accepted,
            _ => BudgetState::Normal,
        };
    }
    let worse = match stretch.budget.direction {
        Direction::Max => found.change.amount,
        Direction::Min => -found.change.amount,
    };
    if worse < 0.0 {
        BudgetState::Better
    } else {
        BudgetState::Normal
    }
}

/// The commit suspected of `found`, where one is named.
fn suspect(stretch: &Stretch, found: &Found) -> Option<Commit> {
    if !stretch.commit_related || found.change.kind == ChangeKind::Gradual {
        return None;
    }
    found.suspects.commits.last().cloned()
}

/// Every substantial shift and gradual move of `loaded` that began inside `window`.
fn shifts_of(loaded: &Loaded, window: &Window) -> Vec<Shift> {
    loaded
        .history
        .budgets
        .iter()
        .flat_map(|budget| budget_shifts(&loaded.unit.repository, budget, window))
        .collect()
}

/// Every substantial shift and gradual move of `budget` of `unit` that began inside `window`.
fn budget_shifts(unit: &str, budget: &BudgetHistory, window: &Window) -> Vec<Shift> {
    let mut shifts = Vec::new();
    for stretch in &budget.stretches {
        for found in &stretch.changes {
            if found.change.kind == ChangeKind::Result || !window.contains(found.begins) {
                continue;
            }
            let state = match found_state(stretch, found) {
                // A removal ends the regression it opened.
                BudgetState::Worse if budget.removed.is_some() => BudgetState::Normal,
                state => state,
            };
            shifts.push(Shift {
                unit: unit.to_owned(),
                file: budget.file.clone(),
                id: budget.id.clone(),
                commit: suspect(stretch, found),
                at: found.begins,
                gradual: found.change.kind == ChangeKind::Gradual,
                state,
                noise_ratio: found.change.noise_ratio,
            });
        }
    }
    shifts
}

fn rank_shifts(shifts: &mut [Shift]) {
    shifts.sort_by(|left, right| {
        right
            .noise_ratio
            .total_cmp(&left.noise_ratio)
            .then_with(|| left.unit.cmp(&right.unit))
            .then_with(|| left.id.cmp(&right.id))
            .then_with(|| left.file.cmp(&right.file))
            .then_with(|| left.at.cmp(&right.at))
    });
}

/// Every substantial lasting shift and gradual move that began inside the window, largest
/// first. A shift that later settled under the smallest size is not one. No more than the
/// fixed few repositories [`list`] reads are read at once, and each budget's history is worked out
/// and dropped in turn once its shifts are taken.
///
/// # Errors
/// As [`list`].
pub fn shifts(reader: &Reader<'_>, query: &ShiftsQuery) -> Result<HistoryShifts, QueryError> {
    let units = reader.units(&query.units)?;
    reader.refreshed(&units, query.refresh)?;
    // A window refused is told once every repository is read, so that one that cannot be
    // read is told first.
    let window = window_of(query.since, query.until);
    let loaded = each_unit(&units, |unit| {
        reader.load_shifts(unit, window.as_ref().ok())
    })?;
    let window = window?;
    let mut shifts = Vec::new();
    let mut listed = Vec::new();
    for (unit, found) in loaded {
        listed.push(unit);
        shifts.extend(found);
    }
    rank_shifts(&mut shifts);
    Ok(HistoryShifts {
        schema_version: SCHEMA_VERSION,
        window,
        units: listed,
        shifts,
    })
}

/// One change's result judged against the base by the one definition of worse, as
/// [`super::change`] judges it, its rows searched, narrowed, sorted and paged; its totals
/// stay the whole change's. Its settings are its own result's, else its repository's.
///
/// # Errors
/// As [`list`], and when its repository keeps its measurements in a folder.
pub fn change(reader: &Reader<'_>, query: &ChangeRowsQuery) -> Result<HistoryChange, QueryError> {
    let unit = reader.unit(&query.unit)?;
    unaskable(&unit, &query.change)?;
    reader.refreshed(std::slice::from_ref(&unit), query.refresh)?;
    let mut document = reader.with_held(&unit, |held| {
        judged_change(reader, &unit, held, &query.change)
    })?;
    document.rows.retain(|row| {
        searched(query.search.as_deref(), row)
            && (query.states.is_empty() || query.states.contains(&row.state))
    });
    document
        .rows
        .sort_by(|left, right| compare(query.sort, left, right));
    let rows = std::mem::take(&mut document.rows);
    let (rows, next) = page(rows, query.limit, query.cursor)?;
    document.rows = rows;
    document.next_cursor = next;
    Ok(document)
}

/// Why `change` of `unit` is no change a result can be asked for: a blank reference or
/// commit, or a repository whose measurements are kept in a folder, which holds none.
fn unaskable(unit: &Unit, change: &ChangeQuery) -> Result<(), QueryError> {
    let repository = &unit.repository;
    if change.reference.trim().is_empty() {
        return Err(QueryError::Invalid(format!(
            "a change of {repository} is named by its reference, and it was blank"
        )));
    }
    if [&change.head, &change.commit]
        .into_iter()
        .flatten()
        .any(|sha| sha.trim().is_empty())
    {
        return Err(QueryError::Invalid(format!(
            "a change of {repository} was named by a blank commit"
        )));
    }
    if matches!(unit.measurements, Measurements::Folder { .. }) {
        return Err(QueryError::Invalid(format!(
            "{repository} keeps its measurements in a folder, which holds no change's result"
        )));
    }
    Ok(())
}

fn judged_change(
    reader: &Reader<'_>,
    unit: &Unit,
    held: &Held,
    change: &ChangeQuery,
) -> Result<HistoryChange, QueryError> {
    judged_change_over(reader, unit, held, held, change)
}

/// [`judged_change`] with the base history it is judged over worked out by `over`.
fn judged_change_over(
    reader: &Reader<'_>,
    unit: &Unit,
    held: &Held,
    over: &impl BaseHistoryOf,
    change: &ChangeQuery,
) -> Result<HistoryChange, QueryError> {
    // A change asked about by its reference alone is its branch's newest result.
    let mut change = change.clone();
    if change.head.is_none() && change.commit.is_none() {
        change.head = held_branch_head(reader.store, unit, &change.reference)?;
    }
    let change = &change;
    let sha = change.head.as_deref().or(change.commit.as_deref());
    let result: Option<MeasuredRun> = match sha {
        Some(sha) => held_change_result(reader.store, unit, sha)?,
        None => None,
    };
    let analysis = match &result {
        Some(run) => {
            config::resolve_for_unit(reader.sources, run.analysis.as_ref(), &result_name(run))?
                .analysis
        }
        None => reader.analysis_of(held)?,
    };
    let mut document = judge_change_over(
        over,
        Ok(result.as_ref()),
        change,
        &analysis,
        &unit.repository,
    )
    .document;
    if change.head.is_none() && change.commit.is_none() {
        document.reason = Some(format!("no result of branch {} yet", change.reference));
    }
    if let Some(why) = held.why_unavailable() {
        // Nothing of an unavailable base is judged against, so no row is given.
        document.state = super::ChangeState::Unavailable;
        document.reason = Some(why.line(&unit.repository));
        document.totals = Totals::default();
        document.rows.clear();
        document.removed.clear();
        document.past_fold_limit = past_fold_limit(Some(why));
        document.listing_incomplete = listing_incomplete(Some(why));
    }
    Ok(document)
}

/// A name for a file that is the same wherever it is worked out: the first 20 hexadecimal
/// digits of the SHA-256 of `parts`, each ended by a zero byte.
fn key(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0]);
    }
    hasher
        .finalize()
        .iter()
        .take(10)
        .fold(String::new(), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}

/// The file `budgets/<key>.json` of budget `id` of `file` of `unit`.
#[must_use]
pub fn budget_key(unit: &str, file: &str, id: &str) -> String {
    key(&["budget", unit, file, id])
}

/// The file `changes/<key>.json` of change `reference` of `unit` at `head`.
#[must_use]
pub fn change_key(unit: &str, reference: &str, head: Option<&str>) -> String {
    key(&["change", unit, reference, head.unwrap_or_default()])
}

/// The whole analysed history of `loaded`: from its oldest commit or measurement to `until`.
fn whole_window(loaded: &[Loaded], until: DateTime<Utc>) -> Window {
    let since = loaded
        .iter()
        .flat_map(|loaded| {
            let commits = loaded
                .history
                .commits
                .iter()
                .map(|commit| commit.committed_at);
            let points = loaded.history.budgets.iter().flat_map(|budget| {
                budget.stretches.iter().flat_map(|stretch| {
                    stretch
                        .points
                        .iter()
                        .map(super::Point::at)
                        .chain(stretch.steps.iter().map(|step| step.from))
                        .chain(stretch.regressions.iter().map(|r| r.opened_at))
                })
            });
            commits.chain(points).collect::<Vec<_>>()
        })
        .min();
    match since {
        Some(since) if since <= until => Window::new(since, until),
        _ => Window::ending(until),
    }
}

/// Write each repository's history to `query.out` as static files any reader can fetch:
/// `index.json` (a `history-index`), `budgets/<key>.json` (each budget's `history-budget`
/// over the whole analysed history), `shifts.json`, and `changes/<key>.json` for each change
/// it is told to hold, the `history-change` [`change`](self::change) gives with every row,
/// of a repository exported or not. The `.json` files an earlier export left in `budgets` and `changes` are removed first.
///
/// # Errors
/// As [`list`], and when a file cannot be written.
pub fn export(reader: &Reader<'_>, query: &ExportQuery) -> Result<HistoryIndex, QueryError> {
    let units = reader.units(&query.units)?;
    let asked = askable_changes(reader, &query.changes)?;
    // A change of a repository not exported is looked for under `--refresh` as well.
    let mut looked_at = units.clone();
    for (unit, _) in &asked {
        if !looked_at.contains(unit) {
            looked_at.push(unit.clone());
        }
    }
    reader.refreshed(&looked_at, query.refresh)?;
    let (loaded, changes_written) = loaded_and_judged(reader, &units, &asked)?;
    let observed_at = Utc::now();
    let window = whole_window(&loaded, observed_at);
    let mut rows = Vec::new();
    let mut listed = Vec::new();
    let mut removed = Vec::new();
    let mut budgets: Vec<(String, HistoryBudget)> = Vec::new();
    for loaded in &loaded {
        let repository = &loaded.unit.repository;
        let overview = overview(&loaded.history, repository, &window);
        listed.push(listed_unit(&loaded.summary(), overview.totals));
        for row in overview.rows {
            let changes = loaded
                .history
                .budget(&row.file, &row.id)
                .and_then(BudgetHistory::newest)
                .map(|stretch| {
                    stretch
                        .changes
                        .iter()
                        .map(|found| {
                            IndexChange::new(
                                &found.change,
                                found_state(stretch, found),
                                stretch.commit_related.then(|| found.suspects.clone()),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            rows.push(IndexRow {
                key: budget_key(repository, &row.file, &row.id),
                row,
                changes,
            });
        }
        for budget in &loaded.history.budgets {
            if budget.stretches.is_empty() {
                continue;
            }
            let key = budget_key(repository, &budget.file, &budget.id);
            if budget.removed.is_some() {
                removed.push(IndexRemoved {
                    unit: repository.clone(),
                    file: budget.file.clone(),
                    id: budget.id.clone(),
                    key: key.clone(),
                });
            }
            budgets.push((key, budget_document(&loaded.described(), budget, &window)));
        }
    }
    let all: Vec<BudgetRow> = rows.iter().map(|row| row.row.clone()).collect();
    rows.sort_by(|left, right| super::compare_rows(&left.row, &right.row));
    let mut shifts: Vec<Shift> = loaded
        .iter()
        .flat_map(|loaded| shifts_of(loaded, &window))
        .collect();
    rank_shifts(&mut shifts);
    let index = HistoryIndex {
        schema_version: SCHEMA_VERSION,
        observed_at,
        window,
        units: listed,
        totals: totals(&all),
        rows,
        next_cursor: None,
        notes: notes(&loaded.iter().map(Loaded::summary).collect::<Vec<_>>()),
        removed,
        exported_changes: changes_written
            .iter()
            .map(|(entry, _)| entry.clone())
            .collect(),
    };
    let shifts = HistoryShifts {
        schema_version: SCHEMA_VERSION,
        window,
        units: loaded
            .iter()
            .map(|loaded| ShiftsUnit {
                unit: loaded.unit.repository.clone(),
                analysis: loaded.analysis.clone(),
                past_fold_limit: past_fold_limit(loaded.held.why_unavailable()),
                listing_incomplete: listing_incomplete(loaded.held.why_unavailable()),
            })
            .collect(),
        shifts,
    };
    write_export(&query.out, &index, &shifts, &budgets, &changes_written)?;
    Ok(index)
}

/// A change an export holds, and the entry naming its file.
type Exported = (ExportedChange, HistoryChange);

/// What the cache holds of each of `units`, and each change `asked` for judged over it.
/// Judging a change can read a record loading did not, a budget only its result declares,
/// and find it does not hold together: that repository's file is then rebuilt and every
/// part read again, so that no answer is worked out from a file found damaged; one found
/// damaged again is refused.
fn loaded_and_judged(
    reader: &Reader<'_>,
    units: &[Unit],
    asked: &[(Unit, ChangeQuery)],
) -> Result<(Vec<Loaded>, Vec<Exported>), QueryError> {
    let loaded = reader.load_all(units)?;
    let changes_written = exported_changes(reader, &loaded, asked)?;
    let damaged: Vec<Unit> = loaded
        .iter()
        .filter(|loaded| loaded.held.is_damaged())
        .map(|loaded| loaded.unit.clone())
        .collect();
    if damaged.is_empty() {
        return Ok((loaded, changes_written));
    }
    drop((loaded, changes_written));
    for unit in &damaged {
        release(held_rebuilt(reader.store, unit)?);
    }
    let loaded = reader.load_all(units)?;
    let changes_written = exported_changes(reader, &loaded, asked)?;
    // A cache that kept the damaged file over its rebuild leaves a change judged without
    // what it could not read, which is refused rather than exported short.
    if let Some(loaded) = loaded.iter().find(|loaded| loaded.held.is_damaged()) {
        return Err(QueryError::History(HistoryError::new(format!(
            "{}'s derived history did not hold together, even rebuilt",
            loaded.unit.repository
        ))));
    }
    Ok((loaded, changes_written))
}

/// Each change an export is told to hold, as `change` asks it, refused before anything is
/// read when it names a blank repository, reference or head: `ExportChange::new` takes any
/// text, where `--change` refuses a blank part as it parses.
fn askable_changes(
    reader: &Reader<'_>,
    changes: &[ExportChange],
) -> Result<Vec<(Unit, ChangeQuery)>, QueryError> {
    changes
        .iter()
        .map(|asked| {
            let unit = reader.unit(&asked.unit)?;
            let mut change = ChangeQuery::new(asked.reference.clone());
            change.head.clone_from(&asked.head);
            unaskable(&unit, &change)?;
            Ok((unit, change))
        })
        .collect()
}

/// Each change `asked` for, judged with every row, and the entry naming its file.
fn exported_changes(
    reader: &Reader<'_>,
    loaded: &[Loaded],
    asked: &[(Unit, ChangeQuery)],
) -> Result<Vec<(ExportedChange, HistoryChange)>, QueryError> {
    let mut changes_written = Vec::new();
    for (unit, change) in asked {
        let document = match loaded.iter().find(|loaded| loaded.unit == *unit) {
            Some(loaded) => judged_change(reader, unit, &loaded.held, change)?,
            None => reader.with_held(unit, |held| judged_change(reader, unit, held, change))?,
        };
        let key = change_key(&unit.repository, &change.reference, change.head.as_deref());
        changes_written.push((
            ExportedChange {
                unit: unit.repository.clone(),
                reference: change.reference.clone(),
                head: change.head.clone(),
                key: key.clone(),
            },
            document,
        ));
    }
    Ok(changes_written)
}

/// Write an export's files under `out`, removing the `.json` files an earlier one left in
/// `budgets` and `changes`.
fn write_export(
    out: &Path,
    index: &HistoryIndex,
    shifts: &HistoryShifts,
    budgets: &[(String, HistoryBudget)],
    changes_written: &[(ExportedChange, HistoryChange)],
) -> Result<(), QueryError> {
    let written = |error: std::io::Error, path: &Path| {
        QueryError::History(HistoryError {
            reason: format!("cannot write {}: {error}", path.display()),
        })
    };
    for folder in ["budgets", "changes"] {
        let directory = out.join(folder);
        std::fs::create_dir_all(&directory).map_err(|error| written(error, &directory))?;
        let stale = std::fs::read_dir(&directory).map_err(|error| written(error, &directory))?;
        for entry in stale.flatten() {
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|extension| extension == "json")
            {
                std::fs::remove_file(&path).map_err(|error| written(error, &path))?;
            }
        }
    }
    let write = |path: PathBuf, value: &dyn erased::Json| -> Result<(), QueryError> {
        write_atomically(&path, &value.bytes()).map_err(|error| written(error, &path))
    };
    for (key, document) in budgets {
        write(out.join("budgets").join(format!("{key}.json")), document)?;
    }
    for (entry, document) in changes_written {
        write(
            out.join("changes").join(format!("{}.json", entry.key)),
            document,
        )?;
    }
    write(out.join("shifts.json"), shifts)?;
    write(out.join("index.json"), index)?;
    Ok(())
}

mod erased {
    pub trait Json {
        fn bytes(&self) -> Vec<u8>;
    }

    impl<T: serde::Serialize> Json for T {
        fn bytes(&self) -> Vec<u8> {
            serde_json::to_vec(self).unwrap_or_default()
        }
    }
}

/// The settings `unit`'s history is judged by: its newest saved result's `analysis` at the
/// project layer, as `config show --unit` prints them.
///
/// # Errors
/// As [`list`].
pub fn unit_configuration(
    reader: &Reader<'_>,
    unit: &str,
) -> Result<config::Configuration, QueryError> {
    let unit = reader.unit(unit)?;
    // Its newest run is read from the head of its derived file, which is checked whole.
    let held = held_opened(reader.store, &unit)?;
    let newest = held.newest.as_ref();
    let name = newest.map_or_else(String::new, |run| format!("run {}", run.run_id));
    Ok(config::resolve_for_unit(
        reader.sources,
        newest.and_then(|run| run.analysis.as_ref()),
        &name,
    )?)
}

#[cfg(test)]
mod tests;
