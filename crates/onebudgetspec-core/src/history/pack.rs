//! The compact saved history, [`PACK_FILE`]: up to [`PACK_RUNS`] base commits of results in
//! one file, and enough of what came before them that a reader holding only this file
//! judges every budget as one that saw every run does.
//!
//! [`pack_append`] builds it from the file before and new runs. The runs it holds read back
//! as [`MeasuredRun`]s, one per commit, the newest attempt of each, as the 20-commit file's
//! runs do; a result's `detail`, host readings and notes are not kept. Its `carried` part
//! holds each budget's older steps as summaries of their measurements and no verdict, so
//! every reader works out noise, normal level, openings, closings and size again under its
//! own settings ([`analyse`](super::analyse) starts from them whenever it is handed such a
//! file).
//!
//! # What a budget's carried history keeps
//!
//! However long its history, its newest [`NEWEST_STEPS`] steps, unbroken, and, where it has
//! had more, at most three older ones that say how things stood when those began, within
//! the stretch the oldest of them is in: the step last held as normal, the first worsening
//! step after it, and the step that opened the regression open then. Of its limits: each
//! kept step's limit when it began and the loosening that accepted it, the newest
//! [`NEWEST_LIMITS`] changes, and for a regression open where its steps end, the loosest
//! limit since it opened. A limit change whose step is no longer held states that step's
//! mean. Of its changes of what is measured: the ones that began and ended each kept step's
//! stretch, and the newest. Everything else it had is counted in its `left_out`.
//!
//! # Size
//!
//! When the file would pass the limit handed over ([`PACK_LIMIT_BYTES`] by default), it
//! leaves out, in this order and each only as far as needed: the links of results, oldest
//! runs first; runs, oldest first, never the newest, whose results then join the carried
//! history; the older steps of budgets with no open regression, oldest first, a budget's
//! newest carried step staying; then whole budgets' carried history, those with no open
//! regression first, then open ones, the smallest first, ties by file and id. `dropped`
//! counts what went and [`Packed::notes`] says it in one sentence a kind.

mod wire;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::io;

use chrono::{DateTime, Duration, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub use wire::Dropped;
use wire::{
    CarriedWire, CommitWire, ExtraWire, GapWire, LimitWire, MoveWire, PackRunWire, PackWire,
    RemeasuredWire, ResultWire, StepWire, SuspectsWire,
};

use super::carried::{
    Before, CarriedBudget, CarriedChange, CarriedLimit, CarriedStep, CarriedStretch, MoveIn,
};
use super::{
    AnalysisSettings, Base, Commit, Context, HISTORY_COMMITS, MarkAt, Read, SUSPECTS_LISTED, Span,
    Suspects, Taken, Worked, sample_range, steps, stretches,
};
use crate::comparison::{self, BudgetRun, UnavailableBudget};
use crate::measured::{BudgetExtras, Extras, Link, ListedWire, MeasuredRun, SavedAnalysis};
use crate::{CheckReport, CheckResult, Host, ListedBudget, Verdict, judge};

pub use super::carried::LeftOut;

/// The compact history's file name.
pub const PACK_FILE: &str = "budget-history.json";
/// The most runs it holds one by one: one per base commit.
pub const PACK_RUNS: usize = HISTORY_COMMITS;
/// The size a reader reads one file up to, 64 MB, which [`pack_append`] shrinks the file
/// toward.
pub const PACK_LIMIT_BYTES: usize = 64_000_000;
/// The newest steps of a budget always kept, unbroken.
pub const NEWEST_STEPS: usize = 10;
/// The newest changes of a budget's limit always kept.
pub const NEWEST_LIMITS: usize = 10;

/// A compact saved history, read and checked, or built by [`pack_append`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryPack {
    wire: PackWire,
}

/// What [`pack_append`] built, and one plain sentence for each kind of thing it left out for
/// size, with its number, for whoever saves the file to print.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct Packed {
    /// The file.
    pub history: HistoryPack,
    /// What it left out, such as "Left out for size: the earlier history of 12 budgets that
    /// are still worse".
    pub notes: Vec<String>,
}

/// Why runs could not be packed.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackError {
    /// What is wrong.
    pub reason: String,
}

impl fmt::Display for PackError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.reason)
    }
}

impl std::error::Error for PackError {}

pub(super) fn refused(reason: impl Into<String>) -> PackError {
    PackError {
        reason: reason.into(),
    }
}

/// What a budget's carried history holds, by count.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CarriedCounts {
    /// Its older steps.
    pub steps: usize,
    /// Its newest changes of limit.
    pub limits: usize,
    /// The loosenings its steps name as having accepted them.
    pub accepted: usize,
    /// Whether it holds the loosest limit since an open regression opened.
    pub loosest: bool,
    /// Its changes of what is measured.
    pub remeasured: usize,
    /// What it no longer holds.
    pub left_out: LeftOut,
}

impl HistoryPack {
    /// The repository every run states.
    #[must_use]
    pub fn repository(&self) -> &str {
        &self.wire.repository
    }

    /// The base branch every run states.
    #[must_use]
    pub fn base_ref(&self) -> &str {
        &self.wire.base_ref
    }

    /// The `analysis` values the newest run's project file states.
    #[must_use]
    pub fn analysis(&self) -> Option<&SavedAnalysis> {
        self.wire.analysis.as_ref()
    }

    /// The settings it was packed under: what `analysis` states, each default elsewhere.
    #[must_use]
    pub fn settings(&self) -> AnalysisSettings {
        settings_of(self.wire.analysis.as_ref())
    }

    /// How many runs it holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.wire.runs.len()
    }

    /// Whether it holds no run.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.wire.runs.is_empty()
    }

    /// Every base commit from the oldest run's to the newest's, oldest first.
    #[must_use]
    pub fn commits(&self) -> Vec<Commit> {
        self.wire.commits.iter().map(commit_of).collect()
    }

    /// The commits its carried history names that are older than [`HistoryPack::commits`].
    #[must_use]
    pub fn earlier(&self) -> Vec<Commit> {
        self.wire.earlier.iter().map(commit_of).collect()
    }

    /// Run `index`, counted from 0 the oldest.
    #[must_use]
    pub fn run(&self, index: usize) -> Option<MeasuredRun> {
        let run = self.wire.runs.get(index)?;
        let newest = index + 1 == self.wire.runs.len();
        expand(&self.wire, run, newest).ok()
    }

    /// Every run, oldest first.
    #[must_use]
    pub fn runs(&self) -> Vec<MeasuredRun> {
        (0..self.len())
            .filter_map(|index| self.run(index))
            .collect()
    }

    /// What it left out for size, when it left out anything.
    #[must_use]
    pub fn dropped(&self) -> Option<Dropped> {
        self.wire.dropped
    }

    /// What the carried history of budget `id` of `file` holds, when it has one.
    #[must_use]
    pub fn carried(&self, file: &str, id: &str) -> Option<CarriedCounts> {
        let item = self.wire.carried.iter().find(|item| {
            self.wire
                .budgets
                .get(item.budget)
                .is_some_and(|budget| budget.file == file && budget.id == id)
        })?;
        Some(counts_of(item))
    }

    /// What budget `id` of `file` no longer holds, when it counts anything.
    #[must_use]
    pub fn left_out(&self, file: &str, id: &str) -> Option<LeftOut> {
        self.carried(file, id)
            .map(|counts| counts.left_out)
            .filter(|left_out| !left_out.is_empty())
    }

    /// Every budget's carried history, its commits placed by their order in `earlier`.
    pub(super) fn carried_budgets(&self) -> BTreeMap<(String, String), CarriedBudget> {
        decode(&self.wire, &|index| index)
    }

    /// The same file without its runs: what a reader needs once the runs are read apart,
    /// its carried history, commits and settings.
    #[cfg(any(test, feature = "testing"))]
    pub(super) fn without_runs(&self) -> Self {
        let mut wire = self.wire.clone();
        wire.runs.clear();
        Self { wire }
    }

    /// The same file without its runs and without any budget's carried history: what is
    /// read of it beside each budget's [`CarriedPart`], its commits, settings and what it
    /// left out.
    pub(super) fn shell(&self) -> Self {
        let wire = &self.wire;
        Self {
            wire: PackWire {
                schema_version: wire.schema_version,
                repository: wire.repository.clone(),
                base_ref: wire.base_ref.clone(),
                analysis: wire.analysis.clone(),
                commits: wire.commits.clone(),
                budgets: Vec::new(),
                catalogs: Vec::new(),
                reasons: Vec::new(),
                links: Vec::new(),
                carried: Vec::new(),
                earlier: wire.earlier.clone(),
                runs: Vec::new(),
                dropped: wire.dropped,
            },
        }
    }

    /// Every budget's carried history apart from the rest, by file and id, each read
    /// against this file's [`HistoryPack::shell`] by [`HistoryPack::carried_part`].
    pub(super) fn carried_parts(&self) -> BTreeMap<(String, String), CarriedPart> {
        let wire = &self.wire;
        wire.carried
            .iter()
            .filter_map(|item| {
                let own = wire.budgets.get(item.budget)?;
                let mut named: Vec<usize> = Vec::new();
                let mut local = |entry: usize| {
                    named
                        .iter()
                        .position(|seen| *seen == entry)
                        .unwrap_or_else(|| {
                            named.push(entry);
                            named.len() - 1
                        })
                };
                let mut item = item.clone();
                item.budget = local(item.budget);
                for change in &mut item.remeasured {
                    change.from = local(change.from);
                    change.to = local(change.to);
                }
                let budgets = named
                    .iter()
                    .map(|entry| wire.budgets.get(*entry).cloned())
                    .collect::<Option<_>>()?;
                Some((
                    (own.file.clone(), own.id.clone()),
                    CarriedPart { budgets, item },
                ))
            })
            .collect()
    }

    /// The carried history `part` holds, its commits this file's; `None` when it names
    /// something this file does not hold, or is not valid, as a whole file holding it would
    /// be refused.
    pub(super) fn carried_part(&self, part: &CarriedPart) -> Option<CarriedBudget> {
        let tables = Tables {
            budgets: &part.budgets,
            earlier: &self.wire.earlier,
            commits: &self.wire.commits,
            carried: std::slice::from_ref(&part.item),
        };
        validate_carried(&tables).ok()?;
        let decoding = Decoding {
            tables: &tables,
            order: &|index| index,
        };
        Some(decoding.item(&part.item))
    }

    /// The commit of the oldest run it holds.
    pub(super) fn oldest_sha(&self) -> Option<&str> {
        let run = self.wire.runs.first()?;
        self.wire.commits.get(run.commit).map(|c| c.sha.as_str())
    }

    /// The commit of the newest run it holds.
    pub(super) fn newest_sha(&self) -> Option<&str> {
        let run = self.wire.runs.last()?;
        self.wire.commits.get(run.commit).map(|c| c.sha.as_str())
    }
}

/// One budget's carried history apart from the rest of its file: the declarations it names,
/// and the history, naming them by their place here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct CarriedPart {
    budgets: Vec<ListedWire>,
    item: CarriedWire,
}

impl CarriedPart {
    /// What it holds, by count.
    pub(super) fn counts(&self) -> CarriedCounts {
        counts_of(&self.item)
    }

    /// The file and id of the budget it is of.
    pub(super) fn key(&self) -> Option<(&str, &str)> {
        self.budgets
            .get(self.item.budget)
            .map(|budget| (budget.file.as_str(), budget.id.as_str()))
    }
}

fn counts_of(item: &CarriedWire) -> CarriedCounts {
    CarriedCounts {
        steps: item.steps.len(),
        limits: item.limits.len(),
        accepted: item.steps.iter().filter(|s| s.accepted.is_some()).count(),
        loosest: item.loosest.is_some(),
        remeasured: item.remeasured.len(),
        left_out: item.left_out.unwrap_or_default(),
    }
}

impl Serialize for HistoryPack {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for HistoryPack {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = PackWire::deserialize(deserializer)?;
        validate(&wire).map_err(serde::de::Error::custom)?;
        Ok(Self { wire })
    }
}

impl JsonSchema for HistoryPack {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        PackWire::schema_name()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        PackWire::json_schema(generator)
    }
}

/// The settings `analysis` states, each default where it states none.
pub(super) fn settings_of(analysis: Option<&SavedAnalysis>) -> AnalysisSettings {
    let mut settings = AnalysisSettings::default();
    if let Some(analysis) = analysis {
        if let Some(value) = analysis.min_noise_ratio {
            settings.min_noise_ratio = value;
        }
        if let Some(value) = analysis.confidence {
            settings.confidence = value;
        }
        if let Some(value) = analysis.min_measurements {
            settings.min_measurements = value;
        }
        if let Some(value) = analysis.min_measurements_after {
            settings.min_measurements_after = value;
        }
        if let Some(value) = analysis.noise_floor_percent {
            settings.noise_floor_percent = value;
        }
    }
    settings
}

fn commit_of(wire: &CommitWire) -> Commit {
    Commit {
        sha: wire.sha.clone(),
        summary: wire.summary.clone(),
        author: wire.author.clone(),
        committed_at: wire.committed_at,
        url: wire.url.clone(),
    }
}

fn commit_wire(commit: &Commit) -> CommitWire {
    CommitWire {
        sha: commit.sha.clone(),
        summary: commit.summary.clone(),
        author: commit.author.clone(),
        committed_at: commit.committed_at,
        url: commit.url.clone(),
    }
}

fn completed(text: &str) -> Result<DateTime<Utc>, String> {
    DateTime::parse_from_rfc3339(text)
        .map(|time| time.with_timezone(&Utc))
        .map_err(|error| format!("completed_at: {error}"))
}

/// Run `run` of `wire` as the run it was packed from; the newest carries the file's
/// `analysis`.
fn expand(wire: &PackWire, run: &PackRunWire, newest: bool) -> Result<MeasuredRun, String> {
    let done = completed(&run.completed_at)?;
    let commit = wire
        .commits
        .get(run.commit)
        .ok_or("a run's commit is not listed")?;
    let catalog: Vec<&ListedWire> = wire
        .catalogs
        .get(run.catalog)
        .ok_or("a run's catalog is not listed")?
        .iter()
        .map(|entry| {
            wire.budgets
                .get(*entry)
                .ok_or("a catalog's budget is not listed")
        })
        .collect::<Result<_, _>>()?;
    let declared: Vec<(ListedBudget, BudgetExtras)> = catalog
        .iter()
        .map(|entry| (*entry).clone().split())
        .collect();
    let mut results = Vec::with_capacity(run.results.len());
    let mut extras = Vec::new();
    for result in &run.results {
        let (budget, _) = declared
            .get(result.budget)
            .ok_or("a result's budget is not in its run's catalog")?;
        let (checked, kept) = result_of(wire, budget, result, done)?;
        extras.push((budget.file.clone(), budget.id.clone(), kept));
        results.push(checked);
    }
    let unavailable = run
        .unavailable
        .iter()
        .map(|gap| {
            let (budget, _) = declared
                .get(gap.budget)
                .ok_or("an unavailable budget is not in its run's catalog")?;
            Ok(UnavailableBudget {
                file: budget.file.clone(),
                id: budget.id.clone(),
                reason: wire
                    .reasons
                    .get(gap.reason)
                    .cloned()
                    .ok_or("a reason is not listed")?,
            })
        })
        .collect::<Result<Vec<_>, &str>>()?;
    let mut measured = MeasuredRun::new(BudgetRun {
        schema_version: 1,
        repository: wire.repository.clone(),
        head_sha: commit.sha.clone(),
        base_ref: wire.base_ref.clone(),
        run_id: run.run_id.clone(),
        run_url: run.run_url.clone(),
        attempt: run.attempt,
        completed_at: run.completed_at.clone(),
        catalog: declared.iter().map(|(budget, _)| budget.clone()).collect(),
        results: CheckReport {
            schema_version: 1,
            results,
        },
        unavailable,
        enforcement_exclude_labels: Vec::new(),
        result_notes: Vec::new(),
    });
    for (budget, budget_extras) in &declared {
        measured.set_budget_extras(&budget.file, &budget.id, budget_extras.clone());
    }
    for (file, id, kept) in extras {
        measured.set_extras(&file, &id, kept);
    }
    if newest {
        measured.analysis.clone_from(&wire.analysis);
    }
    Ok(measured)
}

/// One packed result of `budget` as the check result and extras it was packed from, its
/// run completed at `done`.
fn result_of(
    wire: &PackWire,
    budget: &ListedBudget,
    result: &ResultWire,
    done: DateTime<Utc>,
) -> Result<(CheckResult, Extras), String> {
    // A completion time RFC 3339 can state, less or plus the 292 years an `i64` of
    // nanoseconds spans, stays far inside chrono's range, so no file that parsed is refused
    // here and none is tested; the arithmetic is checked so that none can panic.
    let started = done
        .checked_sub_signed(Duration::nanoseconds(result.start))
        .ok_or("a result's start is out of range")?;
    let ended = started
        .checked_add_signed(Duration::nanoseconds(result.length))
        .ok_or("a result's length is out of range")?;
    let extra = result.extra.clone().unwrap_or_default();
    let error = extra
        .error
        .map(|reason| {
            wire.reasons
                .get(reason)
                .cloned()
                .ok_or("a reason is not listed")
        })
        .transpose()?;
    let mut checked = CheckResult {
        id: budget.id.clone(),
        file: budget.file.clone(),
        labels: budget.labels.clone(),
        unit: budget.unit.clone(),
        direction: budget.direction,
        threshold: budget.threshold,
        verdict: Verdict::Error,
        actual: None,
        headroom: None,
        headroom_percent: None,
        detail: None,
        error: None,
        started_at: started,
        ended_at: ended,
        host: Host {
            load1: None,
            cpus: 0,
            mem_available_mib: None,
            conditions: BTreeMap::new(),
        },
    };
    match result.value {
        Some(value) => {
            let (verdict, headroom, percent) = judge(budget.direction, budget.threshold, value);
            checked.verdict = verdict;
            checked.actual = Some(value);
            checked.headroom = Some(headroom);
            checked.headroom_percent = percent;
        }
        None => checked.error = Some(error.unwrap_or_else(|| "measurement error".into())),
    }
    let link = extra
        .link
        .map(|link| wire.links.get(link).cloned().ok_or("a link is not listed"))
        .transpose()?;
    let kept = Extras {
        samples: extra.samples,
        measured_at: extra.measured_at,
        link,
    };
    Ok((checked, kept))
}

/// Every index of `wire` held to its table, every number finite, and every run read back
/// valid, so nothing past this reads out of range.
fn validate(wire: &PackWire) -> Result<(), String> {
    if wire.schema_version != 1 {
        return Err("unsupported schema_version".into());
    }
    if wire.repository.trim().is_empty() || wire.base_ref.trim().is_empty() {
        return Err("repository and base_ref required".into());
    }
    if wire.runs.len() > PACK_RUNS {
        return Err(format!("at most {PACK_RUNS} runs"));
    }
    let mut shas = HashSet::with_capacity(wire.earlier.len() + wire.commits.len());
    if !wire
        .earlier
        .iter()
        .chain(&wire.commits)
        .all(|commit| shas.insert(commit.sha.as_str()))
    {
        return Err("a commit is listed twice".into());
    }
    let catalog_sizes: Vec<usize> = wire.catalogs.iter().map(Vec::len).collect();
    if wire
        .catalogs
        .iter()
        .flatten()
        .any(|entry| *entry >= wire.budgets.len())
    {
        return Err("a catalog names a budget that is not listed".into());
    }
    let mut last = None;
    for run in &wire.runs {
        if last.is_some_and(|last| run.commit <= last) {
            return Err("runs are not one per commit, oldest first".into());
        }
        last = Some(run.commit);
        let size = *catalog_sizes
            .get(run.catalog)
            .ok_or("a run's catalog is not listed")?;
        for result in &run.results {
            let extra = result.extra.as_ref();
            if result.budget >= size
                || result.value.is_some_and(|value| !value.is_finite())
                || (result.value.is_some() && extra.is_some_and(|extra| extra.error.is_some()))
                || result.length < 0
                || extra.is_some_and(|extra| {
                    extra.error.is_some_and(|error| error >= wire.reasons.len())
                        || extra.link.is_some_and(|link| link >= wire.links.len())
                        || extra.samples.iter().any(|sample| !sample.is_finite())
                })
            {
                return Err("a result names something not listed or is not finite".into());
            }
        }
        if run
            .unavailable
            .iter()
            .any(|gap| gap.budget >= size || gap.reason >= wire.reasons.len())
        {
            return Err("an unavailable budget names something not listed".into());
        }
    }
    validate_carried(&Tables::of(wire))?;
    for (index, run) in wire.runs.iter().enumerate() {
        let newest = index + 1 == wire.runs.len();
        let expanded = expand(wire, run, newest)?;
        comparison::validate_run(&expanded.run)?;
        if expanded.run.repository != wire.repository {
            return Err("a run of another repository".into());
        }
    }
    Ok(())
}

/// Every index the carried histories of `wire` name held to its table and in order, every
/// declaration they name valid and of their own budget, every number finite, and every
/// limit and deviation not below zero.
fn validate_carried(wire: &Tables<'_>) -> Result<(), String> {
    let declared: Vec<ListedBudget> = wire
        .budgets
        .iter()
        .map(|budget| budget.clone().split().0)
        .collect();
    comparison::validate_declarations(&declared)
        .map_err(|reason| format!("a listed budget is not valid: {reason}"))?;
    let earlier = wire.earlier.len();
    let mut items = HashSet::with_capacity(wire.carried.len());
    for item in wire.carried {
        let own = declared
            .get(item.budget)
            .map(|budget| (&budget.file, &budget.id));
        if !own.is_some_and(|own| items.insert(own)) {
            return Err(
                "a carried history is of a budget not listed, or of one already carried".into(),
            );
        }
        let of_own = |entry: usize| {
            declared
                .get(entry)
                .is_some_and(|budget| Some((&budget.file, &budget.id)) == own)
        };
        let remeasured_ok = item.remeasured.iter().all(|change| {
            of_own(change.from)
                && of_own(change.to)
                && !super::same_measurement(&declared[change.from], &declared[change.to])
                && change.commit < earlier
                && suspects_ok(&change.suspects, earlier)
        }) && item
            .remeasured
            .windows(2)
            .all(|pair| pair[0].commit < pair[1].commit);
        let steps_ok = item
            .steps
            .iter()
            .all(|step| step_ok(step, earlier, wire.commits.len()))
            && item
                .steps
                .windows(2)
                .all(|pair| pair[0].last < pair[1].first);
        let limits_ok = item.limits.iter().all(|limit| limit_ok(limit, earlier))
            && item.limits.windows(2).all(|pair| pair[0].at <= pair[1].at);
        if !steps_ok
            || !limits_ok
            || !item
                .loosest
                .as_ref()
                .is_none_or(|limit| limit_ok(limit, earlier))
            || !remeasured_ok
        {
            return Err(
                "a carried history names something not listed, out of order or not valid".into(),
            );
        }
    }
    Ok(())
}

/// Whether `commits`, of `total` suspected, are at most [`SUSPECTS_LISTED`] distinct
/// commits of `earlier`, oldest first.
fn listed_ok(total: u32, commits: &[usize], earlier: usize) -> bool {
    commits.len() <= SUSPECTS_LISTED
        && usize::try_from(total).is_ok_and(|total| total >= commits.len())
        && commits.windows(2).all(|pair| pair[0] < pair[1])
        && commits.iter().all(|commit| *commit < earlier)
}

fn suspects_ok(suspects: &SuspectsWire, earlier: usize) -> bool {
    listed_ok(suspects.total, &suspects.commits, earlier)
}

fn limit_ok(limit: &LimitWire, earlier: usize) -> bool {
    limit.from.is_finite()
        && limit.from >= 0.0
        && limit.to.is_finite()
        && limit.to >= 0.0
        && suspects_ok(&limit.suspects, earlier)
        && limit.level.is_none_or(f64::is_finite)
}

/// Whether `step` names commits of `earlier` in order, and the move into it, whose span may
/// end among the `held` commits after them, names them too.
fn step_ok(step: &StepWire, earlier: usize, held: usize) -> bool {
    // Its times of measurement, `from` and `to`, are not held to an order: a run of an older
    // commit may be measured after a newer one's, and its commits give a step its order.
    step.first <= step.last
        && step.last < earlier
        && step.mean.is_finite()
        && step.sd.is_finite()
        && step.sd >= 0.0
        && step.measurements > 0
        && step.limit.is_finite()
        && step.limit >= 0.0
        && step.line.is_none_or(f64::is_finite)
        && step
            .gradual
            .is_none_or(|[amount, sd]| amount.is_finite() && sd.is_finite() && sd >= 0.0)
        && step
            .accepted
            .as_ref()
            .is_none_or(|limit| limit_ok(limit, earlier))
        && step.suspects.as_ref().is_none_or(|into| {
            listed_ok(into.total, &into.commits, earlier)
                && into.span.is_none_or(|[first, last]| {
                    first < earlier && first <= last && last < earlier + held
                })
                && into.claimed.is_none_or(f64::is_finite)
                && (into.claimed.is_none() || into.gap == Some(true))
                && (into.begins.is_some() || !into.commits.is_empty() || into.span.is_some())
        })
}

/// Each budget's carried history, its commits placed in commit order by `order`, which maps
/// an index into `earlier`.
fn decode(
    wire: &PackWire,
    order: &dyn Fn(usize) -> usize,
) -> BTreeMap<(String, String), CarriedBudget> {
    let tables = Tables::of(wire);
    let decoding = Decoding {
        tables: &tables,
        order,
    };
    wire.carried
        .iter()
        .map(|item| {
            let carried = decoding.item(item);
            let key = (carried.budget.0.file.clone(), carried.budget.0.id.clone());
            (key, carried)
        })
        .collect()
}

/// What a carried history names by index: the declarations and the commits, and the
/// carried histories themselves, of a whole file or of one budget's part of it.
struct Tables<'w> {
    budgets: &'w [ListedWire],
    earlier: &'w [CommitWire],
    commits: &'w [CommitWire],
    carried: &'w [CarriedWire],
}

impl<'w> Tables<'w> {
    fn of(wire: &'w PackWire) -> Self {
        Self {
            budgets: &wire.budgets,
            earlier: &wire.earlier,
            commits: &wire.commits,
            carried: &wire.carried,
        }
    }
}

/// A file's carried histories being read, their commits placed in commit order by `order`.
struct Decoding<'w> {
    tables: &'w Tables<'w>,
    order: &'w dyn Fn(usize) -> usize,
}

impl Decoding<'_> {
    /// Commit `index`: of `earlier`, or past its end of `commits`, where a gradual move's
    /// line can end.
    fn commit(&self, index: usize) -> Commit {
        let tables = self.tables;
        tables.earlier.get(index).map_or_else(
            || commit_of(&tables.commits[index - tables.earlier.len()]),
            commit_of,
        )
    }

    fn suspects(&self, stated: &SuspectsWire) -> Suspects {
        Suspects {
            commits: stated
                .commits
                .iter()
                .map(|index| self.commit(*index))
                .collect(),
            total: stated.total,
            span: None,
        }
    }

    fn limit(&self, stated: &LimitWire) -> CarriedLimit {
        CarriedLimit {
            from: stated.from,
            to: stated.to,
            at: stated.at,
            commits: self.suspects(&stated.suspects),
            level: stated.level,
            order: stated
                .suspects
                .commits
                .last()
                .map_or(0, |last| (self.order)(*last)),
        }
    }

    fn declared(&self, entry: usize) -> (ListedBudget, BudgetExtras) {
        self.tables.budgets[entry].clone().split()
    }

    fn step(&self, step: &StepWire) -> CarriedStep {
        let into = step.suspects.as_ref().map(|into| MoveIn {
            // Left out, it is the commit time of the first commit named.
            begins: into.begins.unwrap_or_else(|| {
                into.commits
                    .first()
                    .or(into.span.as_ref().map(|[first, _]| first))
                    .map_or(DateTime::<Utc>::MIN_UTC, |index| {
                        self.commit(*index).committed_at
                    })
            }),
            suspects: Suspects {
                commits: into
                    .commits
                    .iter()
                    .map(|index| self.commit(*index))
                    .collect(),
                total: into.total,
                span: into.span.map(|[first, last]| Span {
                    first: self.commit(first),
                    last: self.commit(last),
                }),
            },
            began_at: into.began_at,
            before: if into.gap == Some(true) {
                Before::Gone {
                    claimed: into.claimed,
                }
            } else {
                Before::Held
            },
        });
        CarriedStep {
            first: self.commit(step.first),
            last: self.commit(step.last),
            order: (self.order)(step.first),
            from: step.from,
            to: step.to,
            mean: step.mean,
            sd: step.sd,
            measurements: step.measurements,
            gradual: step.gradual.map(|[amount, sd]| (amount, sd)),
            limit: step.limit,
            accepted: step.accepted.as_ref().map(|limit| self.limit(limit)),
            into,
            line: step.line,
        }
    }

    fn item(&self, item: &CarriedWire) -> CarriedBudget {
        let budget = self.declared(item.budget);
        let changes: Vec<CarriedChange> = item
            .remeasured
            .iter()
            .map(|change| CarriedChange {
                at: change.at,
                commits: self.suspects(&change.suspects),
                order: (self.order)(change.commit),
                from: self.declared(change.from),
                to: self.declared(change.to),
            })
            .collect();
        // Each change of what is measured begins a stretch; the declaration a stretch last
        // states is the one the change after it left, or for the newest, the item's own.
        let last_of = |index: usize| {
            changes
                .get(index)
                .map_or_else(|| budget.clone(), |change| change.from.clone())
        };
        let mut stretches: Vec<CarriedStretch> = (0..=changes.len())
            .map(|index| {
                let (declared, extras) = last_of(index);
                CarriedStretch {
                    budget: declared,
                    extras,
                    began: index.checked_sub(1).map(|before| changes[before].clone()),
                    steps: Vec::new(),
                    limits: Vec::new(),
                }
            })
            .collect();
        let stretch_of = |at: usize| {
            changes
                .iter()
                .rposition(|change| change.order <= at)
                .map_or(0, |index| index + 1)
        };
        let mut limits: Vec<CarriedLimit> = item.limits.iter().map(|l| self.limit(l)).collect();
        limits.extend(item.loosest.as_ref().map(|l| self.limit(l)));
        for step in &item.steps {
            let carried = self.step(step);
            limits.extend(carried.accepted.clone());
            stretches[stretch_of(carried.order)].steps.push(carried);
        }
        limits.sort_by(|left, right| {
            (left.order, left.at)
                .cmp(&(right.order, right.at))
                .then(left.from.total_cmp(&right.from))
                .then(left.to.total_cmp(&right.to))
        });
        limits.dedup_by(|later, earlier| {
            later.order == earlier.order
                && later.at == earlier.at
                && later.from.total_cmp(&earlier.from).is_eq()
                && later.to.total_cmp(&earlier.to).is_eq()
        });
        for carried in limits {
            stretches[stretch_of(carried.order)].limits.push(carried);
        }
        CarriedBudget {
            budget,
            stretches,
            left_out: item.left_out.unwrap_or_default(),
        }
    }
}

/// Append `runs` to `previous`, the file before, shrinking it toward [`PACK_LIMIT_BYTES`] as
/// [`pack_append_shrinking_toward`] does. One run alone is under it wherever that run's own
/// saved run could be read, so in practice the file is.
///
/// `commits` is the base branch's commits, oldest first: each run is placed by its commit
/// there, a commit already held keeps its newest attempt (the highest attempt, then the
/// latest completion, then the highest run id), and the newest [`PACK_RUNS`] commits'
/// runs are held one by one, the results of older ones joining the carried history under
/// the settings the newest run's project file states. A commit of `previous` that
/// `commits` does not list is taken to be older than every one it does.
///
/// # Errors
/// A run that is not valid, states settings out of range or a sample that is not finite,
/// states another repository or base branch, holds a time more than 292 years from its
/// completion, or whose commit `commits` does not list; a commit `commits` lists twice; or
/// no run and no file before, which would leave a file of no repository. Nothing is packed.
pub fn pack_append(
    previous: Option<&HistoryPack>,
    runs: &[MeasuredRun],
    commits: &[Commit],
) -> Result<Packed, PackError> {
    pack_append_shrinking_toward(previous, runs, commits, PACK_LIMIT_BYTES)
}

/// [`pack_append`], shrinking the file toward `limit` bytes instead: leaving out, stage by
/// stage, until it is under `limit` or nothing but the newest run is left, which is then
/// the smallest file there is and is returned whole even where it is larger than `limit`.
///
/// # Errors
/// As [`pack_append`].
pub fn pack_append_shrinking_toward(
    previous: Option<&HistoryPack>,
    runs: &[MeasuredRun],
    commits: &[Commit],
    limit: usize,
) -> Result<Packed, PackError> {
    let mut listed = HashSet::with_capacity(commits.len());
    if let Some(twice) = commits
        .iter()
        .find(|commit| !listed.insert(commit.sha.as_str()))
    {
        return Err(refused(format!(
            "the base branch's commits list {} twice",
            twice.sha
        )));
    }
    if previous.is_none() && runs.is_empty() {
        return Err(refused("there is no run to pack and no file before it"));
    }
    let mut model = Model::new(previous, commits);
    for run in runs {
        model.add(run)?;
    }
    let (wire, notes) = model.within_or_smallest(limit);
    Ok(Packed {
        notes,
        history: HistoryPack { wire },
    })
}

/// `runs` beyond the newest [`PACK_RUNS`] folded into a carried history, as a folder's saved
/// runs are read, with no size limit.
pub(super) fn fold_unbounded(
    previous: Option<&HistoryPack>,
    runs: &[&MeasuredRun],
    commits: &[Commit],
) -> Result<HistoryPack, PackError> {
    let mut model = Model::new(previous, commits);
    for run in runs {
        model.add(run)?;
    }
    let (wire, _) = model.within_or_smallest(usize::MAX);
    Ok(HistoryPack { wire })
}

/// One plain sentence for each kind of thing left out, with its number: `worse` of the
/// budgets whose earlier history went are still worse.
fn notes(dropped: &Dropped, worse: u32) -> Vec<String> {
    let plural = |count: u32, one: &str, many: &str| {
        if count == 1 {
            format!("1 {one}")
        } else {
            format!("{count} {many}")
        }
    };
    let mut notes = Vec::new();
    if dropped.links > 0 {
        notes.push(format!(
            "Left out for size: the links of {} in the oldest runs",
            plural(dropped.links, "result", "results")
        ));
    }
    if dropped.runs > 0 {
        notes.push(format!(
            "Left out for size: the {}, whose results joined the earlier history",
            plural(dropped.runs, "oldest run", "oldest runs")
        ));
    }
    if dropped.steps > 0 {
        notes.push(format!(
            "Left out for size: {} of budgets that are not worse",
            plural(dropped.steps, "older step", "older steps")
        ));
    }
    let not_worse = dropped.budgets.saturating_sub(worse);
    if not_worse > 0 {
        notes.push(format!(
            "Left out for size: the earlier history of {} not worse",
            plural(not_worse, "budget that is", "budgets that are")
        ));
    }
    if worse > 0 {
        notes.push(format!(
            "Left out for size: the earlier history of {} still worse",
            plural(worse, "budget that is", "budgets that are")
        ));
    }
    notes
}

/// A run being packed: its commit's place in commit order, and its results by catalog
/// position.
#[derive(Debug, Clone)]
struct ModelRun {
    order: usize,
    run_id: String,
    run_url: String,
    attempt: u32,
    completed_at: String,
    completed: DateTime<Utc>,
    analysis: Option<SavedAnalysis>,
    /// Entries of the model's declarations.
    catalog: Vec<usize>,
    results: Vec<ModelResult>,
    unavailable: Vec<(usize, String)>,
}

#[derive(Debug, Clone)]
struct ModelResult {
    budget: usize,
    /// Its value, or why it gave none where it said.
    reading: Result<f64, Option<String>>,
    start: i64,
    length: i64,
    samples: Vec<f64>,
    measured_at: Option<DateTime<Utc>>,
    link: Option<Link>,
}

impl ModelRun {
    fn precedence(&self) -> (u32, DateTime<Utc>, &str) {
        (self.attempt, self.completed, &self.run_id)
    }
}

/// A budget's place in one run: the run, its catalog position, its result and its
/// unavailable entry.
type Slot<'m> = (&'m ModelRun, usize, Option<usize>, Option<usize>);

/// Everything a compact history is written from.
struct Model {
    repository: Option<String>,
    base_ref: Option<String>,
    /// Every commit known, oldest first.
    universe: Vec<Commit>,
    order: HashMap<String, usize>,
    /// Each distinct declaration, and where it is.
    entries: Vec<(ListedBudget, BudgetExtras)>,
    entry_index: HashMap<String, usize>,
    runs: BTreeMap<usize, ModelRun>,
    carried: BTreeMap<(String, String), CarriedBudget>,
}

/// How far each stage of leaving out for size reaches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Leaving {
    /// The oldest runs held one by one whose results' links are left out.
    links: usize,
    /// Runs left out, oldest first.
    runs: usize,
    /// Older steps of budgets with no open regression left out.
    steps: usize,
    /// Budgets whose earlier history is left out.
    budgets: usize,
}

impl Model {
    fn new(previous: Option<&HistoryPack>, commits: &[Commit]) -> Self {
        let given: HashSet<&str> = commits.iter().map(|c| c.sha.as_str()).collect();
        let mut universe: Vec<Commit> = Vec::new();
        if let Some(previous) = previous {
            universe.extend(
                previous
                    .wire
                    .earlier
                    .iter()
                    .chain(&previous.wire.commits)
                    .filter(|c| !given.contains(c.sha.as_str()))
                    .map(commit_of),
            );
        }
        universe.extend(commits.iter().cloned());
        let mut order = HashMap::with_capacity(universe.len());
        universe.retain(|commit| {
            let next = order.len();
            order.insert(commit.sha.clone(), next).is_none()
        });
        let mut model = Self {
            repository: previous.map(|p| p.wire.repository.clone()),
            base_ref: previous.map(|p| p.wire.base_ref.clone()),
            universe,
            order,
            entries: Vec::new(),
            entry_index: HashMap::new(),
            runs: BTreeMap::new(),
            carried: BTreeMap::new(),
        };
        if let Some(previous) = previous {
            model.take_previous(&previous.wire);
        }
        model
    }

    fn intern(&mut self, budget: &ListedBudget, extras: &BudgetExtras) -> usize {
        let key = serde_json::to_string(&ListedWire::new(budget, Some(extras))).unwrap_or_default();
        if let Some(found) = self.entry_index.get(&key) {
            return *found;
        }
        let index = self.entries.len();
        self.entries.push((budget.clone(), extras.clone()));
        self.entry_index.insert(key, index);
        index
    }

    /// The file before's runs and carried history, placed in this model's commit order.
    fn take_previous(&mut self, wire: &PackWire) {
        let entries: Vec<usize> = wire
            .budgets
            .iter()
            .map(|entry| {
                let (budget, extras) = entry.clone().split();
                self.intern(&budget, &extras)
            })
            .collect();
        for (index, run) in wire.runs.iter().enumerate() {
            let Some(order) = self.order.get(&wire.commits[run.commit].sha).copied() else {
                continue;
            };
            let Ok(done) = completed(&run.completed_at) else {
                continue;
            };
            let catalog: Vec<usize> = wire.catalogs[run.catalog]
                .iter()
                .map(|entry| entries[*entry])
                .collect();
            let results = run
                .results
                .iter()
                .map(|result| {
                    let extra = result.extra.clone().unwrap_or_default();
                    ModelResult {
                        budget: result.budget,
                        reading: result
                            .value
                            .ok_or_else(|| extra.error.map(|reason| wire.reasons[reason].clone())),
                        start: result.start,
                        length: result.length,
                        samples: extra.samples,
                        measured_at: extra.measured_at,
                        link: extra.link.map(|link| wire.links[link].clone()),
                    }
                })
                .collect();
            let newest = index + 1 == wire.runs.len();
            self.runs.insert(
                order,
                ModelRun {
                    order,
                    run_id: run.run_id.clone(),
                    run_url: run.run_url.clone(),
                    attempt: run.attempt,
                    completed_at: run.completed_at.clone(),
                    completed: done,
                    analysis: if newest { wire.analysis.clone() } else { None },
                    catalog,
                    results,
                    unavailable: run
                        .unavailable
                        .iter()
                        .map(|gap| (gap.budget, wire.reasons[gap.reason].clone()))
                        .collect(),
                },
            );
        }
        let order = &self.order;
        let positions: Vec<usize> = wire
            .earlier
            .iter()
            .chain(&wire.commits)
            .map(|commit| order.get(&commit.sha).copied().unwrap_or(0))
            .collect();
        self.carried = decode(wire, &|index| positions[index]);
    }

    /// Add `run`, refusing one that is not valid or not of this branch.
    fn add(&mut self, run: &MeasuredRun) -> Result<(), PackError> {
        let stated = &run.run;
        comparison::validate_run(stated)
            .and_then(|()| match &run.analysis {
                Some(analysis) => analysis.range_problem().map_or(Ok(()), Err),
                None => Ok(()),
            })
            .map_err(|reason| {
                refused(format!(
                    "the run of {} is not valid: {reason}",
                    stated.head_sha
                ))
            })?;
        let repository = self
            .repository
            .get_or_insert_with(|| stated.repository.clone());
        if *repository != stated.repository {
            return Err(refused(format!(
                "the run of {} states the repository {}, not {repository}",
                stated.head_sha, stated.repository
            )));
        }
        let base_ref = self.base_ref.get_or_insert_with(|| stated.base_ref.clone());
        if *base_ref != stated.base_ref {
            return Err(refused(format!(
                "the run of {} states the base branch {}, not {base_ref}",
                stated.head_sha, stated.base_ref
            )));
        }
        let order = *self.order.get(&stated.head_sha).ok_or_else(|| {
            refused(format!(
                "the run of {} is of a commit the base branch's commits do not list",
                stated.head_sha
            ))
        })?;
        let done = completed(&stated.completed_at).map_err(refused)?;
        let catalog: Vec<usize> = stated
            .catalog
            .iter()
            .map(|budget| {
                let extras = run
                    .budget_extras(&budget.file, &budget.id)
                    .cloned()
                    .unwrap_or_default();
                self.intern(budget, &extras)
            })
            .collect();
        let place: HashMap<(&str, &str), usize> = stated
            .catalog
            .iter()
            .enumerate()
            .map(|(index, budget)| ((budget.file.as_str(), budget.id.as_str()), index))
            .collect();
        let results = model_results(run, &place, done)?;
        let unavailable = stated
            .unavailable
            .iter()
            .map(|gap| {
                (
                    place[&(gap.file.as_str(), gap.id.as_str())],
                    gap.reason.clone(),
                )
            })
            .collect();
        let packed = ModelRun {
            order,
            run_id: stated.run_id.clone(),
            run_url: stated.run_url.clone(),
            attempt: stated.attempt,
            completed_at: stated.completed_at.clone(),
            completed: done,
            analysis: run.analysis.clone().filter(|analysis| !analysis.is_empty()),
            catalog,
            results,
            unavailable,
        };
        match self.runs.get(&order) {
            Some(held) if held.precedence() >= packed.precedence() => {}
            _ => {
                self.runs.insert(order, packed);
            }
        }
        Ok(())
    }

    /// The base branch as the analysis reads it: every known commit, newest first.
    fn base(&self) -> Base {
        Base::new(
            self.repository.clone().unwrap_or_default(),
            self.base_ref.clone().unwrap_or_default(),
            self.universe.iter().rev().cloned().collect(),
        )
    }

    fn position(&self, order: usize) -> usize {
        self.universe.len() - 1 - order
    }

    /// The runs held one by one when `left_out` of the oldest go for size.
    fn held(&self, left_out: usize) -> Vec<&ModelRun> {
        let all: Vec<&ModelRun> = self.runs.values().collect();
        let start = all.len().saturating_sub(PACK_RUNS);
        let start = (start + left_out).min(all.len().saturating_sub(1));
        all[start..].to_vec()
    }

    /// The analysis settings of the newest run.
    fn settings(&self) -> (AnalysisSettings, Option<SavedAnalysis>) {
        let analysis = self
            .runs
            .values()
            .next_back()
            .and_then(|run| run.analysis.clone());
        (settings_of(analysis.as_ref()), analysis)
    }

    /// Each budget's carried history when the runs before `boundary`, a commit order, are
    /// no longer held one by one.
    fn carry(&self, boundary: usize, held: &[&ModelRun]) -> Vec<Selection> {
        let base = self.base();
        let (settings, _) = self.settings();
        let ctx = Context {
            base: &base,
            settings: &settings,
            saved: None,
            dated: false,
        };
        let declared: BTreeSet<(&str, &str)> = held
            .iter()
            .flat_map(|run| run.catalog.iter())
            .map(|entry| {
                let budget = &self.entries[*entry].0;
                (budget.file.as_str(), budget.id.as_str())
            })
            .collect();
        // Each budget's place in every run: the run, its catalog position, its result.
        let mut slots: BTreeMap<(&str, &str), Vec<Slot<'_>>> = BTreeMap::new();
        for run in self.runs.values() {
            let mut results: Vec<Option<usize>> = vec![None; run.catalog.len()];
            for (index, result) in run.results.iter().enumerate() {
                results[result.budget] = Some(index);
            }
            let mut gaps: Vec<Option<usize>> = vec![None; run.catalog.len()];
            for (index, (budget, _)) in run.unavailable.iter().enumerate() {
                gaps[*budget] = Some(index);
            }
            for (position, entry) in run.catalog.iter().enumerate() {
                let budget = &self.entries[*entry].0;
                let key = (budget.file.as_str(), budget.id.as_str());
                if declared.contains(&key) {
                    slots.entry(key).or_default().push((
                        run,
                        position,
                        results[position],
                        gaps[position],
                    ));
                }
            }
        }
        let boundary_position = self.position(boundary);
        let mut selections = Vec::new();
        for (key, slots) in slots {
            let carried = self.carried.get(&(key.0.to_owned(), key.1.to_owned()));
            let dropped_slot = slots.iter().rev().find(|(run, ..)| run.order < boundary);
            if dropped_slot.is_none() && carried.is_none() {
                continue;
            }
            let reads: Vec<Read<'_>> = slots
                .iter()
                .map(|(run, position, result, gap)| self.read(run, *position, *result, *gap))
                .collect();
            let (worked, _) = stretches(&ctx, reads, carried);
            let budget = dropped_slot.map_or_else(
                || carried.map(|carried| carried.budget.clone()),
                |(run, position, ..)| Some(self.entries[run.catalog[*position]].clone()),
            );
            let Some(budget) = budget else {
                continue;
            };
            selections.push(select(
                self,
                &worked,
                &budget,
                carried.map(|carried| carried.left_out).unwrap_or_default(),
                boundary_position,
            ));
        }
        selections
    }

    fn read<'m>(
        &'m self,
        run: &'m ModelRun,
        position: usize,
        result: Option<usize>,
        gap: Option<usize>,
    ) -> Read<'m> {
        let (budget, extras) = &self.entries[run.catalog[position]];
        let result = result.map(|index| &run.results[index]);
        let reading = match (gap, result) {
            (Some(gap), _) => Err(run.unavailable[gap].1.clone()),
            (None, None) => Err("measurement absent or incomplete".to_owned()),
            (None, Some(result)) => result
                .reading
                .clone()
                .map_err(|reason| reason.unwrap_or_else(|| "measurement error".to_owned())),
        };
        // A held result's times are in range: a file's were checked as it was read, and a
        // run's were taken from its own times.
        let started = result.and_then(|result| {
            run.completed
                .checked_sub_signed(Duration::nanoseconds(result.start))
        });
        let ended = result.zip(started).and_then(|(result, started)| {
            started.checked_add_signed(Duration::nanoseconds(result.length))
        });
        let mut extra = Extras::default();
        if let Some(result) = result {
            extra.samples.clone_from(&result.samples);
        }
        Read {
            position: self.position(run.order),
            budget,
            extras: std::borrow::Cow::Borrowed(extras),
            taken: Taken {
                reading,
                measured_at: result.and_then(|result| result.measured_at),
                started_at: started,
                ended_at: ended,
                link: result.and_then(|result| result.link.clone()),
                samples: sample_range(&extra),
                sample_values: extra.samples,
            },
        }
    }

    /// The file under `limit` bytes, leaving out only as much as it must, and a sentence for
    /// each kind of thing it left out; where even the newest run alone passes `limit`, the
    /// smallest file it can make.
    fn within_or_smallest(&self, limit: usize) -> (PackWire, Vec<String>) {
        if self.runs.is_empty() {
            return self.done(&Leaving::default(), &[]);
        }
        let mut leaving = Leaving::default();
        let mut carried = self.carry_for(&leaving);
        let fits = |leaving: &Leaving, carried: &[Selection]| {
            limit == usize::MAX || size(&self.write(leaving, carried)) <= limit
        };
        if fits(&leaving, &carried) {
            return self.done(&leaving, &carried);
        }
        let held = self.held(0).len();
        // Each stage reaches as far as the smallest number that fits; the size falls as each
        // number grows, so the search halves its range each time.
        leaving.links = smallest(1, held - 1, |links| {
            fits(&Leaving { links, ..leaving }, &carried)
        });
        if fits(&leaving, &carried) {
            return self.done(&leaving, &carried);
        }
        leaving.links = held - 1;
        let runs = smallest(1, held - 1, |runs| {
            let trial = Leaving {
                runs,
                links: held - 1 - runs,
                ..leaving
            };
            fits(&trial, &self.carry_for(&trial))
        });
        leaving.runs = runs;
        leaving.links = held - 1 - runs;
        carried = self.carry_for(&leaving);
        if fits(&leaving, &carried) {
            return self.done(&leaving, &carried);
        }
        let steps = older_steps(&carried).len();
        leaving.steps = smallest(1, steps, |steps| {
            fits(&Leaving { steps, ..leaving }, &carried)
        });
        if fits(&leaving, &carried) {
            return self.done(&leaving, &carried);
        }
        leaving.steps = steps;
        let budgets = carried.len();
        leaving.budgets = smallest(1, budgets, |budgets| {
            fits(&Leaving { budgets, ..leaving }, &carried)
        });
        self.done(&leaving, &carried)
    }

    fn carry_for(&self, leaving: &Leaving) -> Vec<Selection> {
        let held = self.held(leaving.runs);
        let boundary = held.first().map_or(0, |run| run.order);
        self.carry(boundary, &held)
    }

    fn done(&self, leaving: &Leaving, carried: &[Selection]) -> (PackWire, Vec<String>) {
        let mut wire = self.write(leaving, carried);
        let dropped = wire.dropped.unwrap_or_default();
        if dropped.is_empty() {
            wire.dropped = None;
        }
        let worse = emptied_order(carried)
            .into_iter()
            .take(leaving.budgets)
            .filter(|index| carried[*index].open.is_some())
            .count();
        (wire, notes(&dropped, count(worse)))
    }

    /// The file `leaving` leaves, from the carried histories `carried`.
    #[expect(
        clippy::too_many_lines,
        reason = "one pass writes every table of the file, each index into the one before; split up, each part would take the same half-built tables"
    )]
    fn write(&self, leaving: &Leaving, carried: &[Selection]) -> PackWire {
        let held = if self.runs.is_empty() {
            Vec::new()
        } else {
            self.held(leaving.runs)
        };
        let (_, analysis) = self.settings();
        let first_order = held.first().map_or(0, |run| run.order);
        let last_order = held.last().map_or(0, |run| run.order);
        // Tables are written in the order things are first named.
        let mut budgets: Vec<ListedWire> = Vec::new();
        let mut budget_index: HashMap<usize, usize> = HashMap::new();
        let mut entry = |index: usize, budgets: &mut Vec<ListedWire>| {
            *budget_index.entry(index).or_insert_with(|| {
                let (budget, extras) = &self.entries[index];
                budgets.push(ListedWire::new(budget, Some(extras)));
                budgets.len() - 1
            })
        };
        let mut catalogs: Vec<Vec<usize>> = Vec::new();
        let mut catalog_index: HashMap<Vec<usize>, usize> = HashMap::new();
        let mut reasons: Vec<String> = Vec::new();
        let mut reason_index: HashMap<String, usize> = HashMap::new();
        let mut reason = |text: &str, reasons: &mut Vec<String>| {
            if let Some(found) = reason_index.get(text) {
                return *found;
            }
            reasons.push(text.to_owned());
            reason_index.insert(text.to_owned(), reasons.len() - 1);
            reasons.len() - 1
        };
        let mut links: Vec<Link> = Vec::new();
        let mut link_index: HashMap<Link, usize> = HashMap::new();
        let mut dropped = Dropped {
            runs: count(leaving.runs),
            ..Dropped::default()
        };
        let mut runs = Vec::with_capacity(held.len());
        for (index, run) in held.iter().enumerate() {
            let catalog: Vec<usize> = run
                .catalog
                .iter()
                .map(|e| entry(*e, &mut budgets))
                .collect();
            let next = catalogs.len();
            let catalog = *catalog_index.entry(catalog.clone()).or_insert_with(|| {
                catalogs.push(catalog);
                next
            });
            let without_links = index < leaving.links;
            let results = run
                .results
                .iter()
                .map(|result| {
                    let link = match &result.link {
                        Some(_) if without_links => {
                            dropped.links = dropped.links.saturating_add(1);
                            None
                        }
                        Some(link) => {
                            let next = links.len();
                            Some(*link_index.entry(link.clone()).or_insert_with(|| {
                                links.push(link.clone());
                                next
                            }))
                        }
                        None => None,
                    };
                    let extra = ExtraWire {
                        error: result
                            .reading
                            .as_ref()
                            .err()
                            .and_then(Option::as_deref)
                            .map(|text| reason(text, &mut reasons)),
                        samples: result.samples.clone(),
                        measured_at: result.measured_at,
                        link,
                    };
                    ResultWire {
                        budget: result.budget,
                        value: result.reading.as_ref().ok().copied(),
                        start: result.start,
                        length: result.length,
                        extra: (!extra.is_empty()).then_some(extra),
                    }
                })
                .collect();
            let unavailable = run
                .unavailable
                .iter()
                .map(|(budget, text)| GapWire {
                    budget: *budget,
                    reason: reason(text, &mut reasons),
                })
                .collect();
            runs.push(PackRunWire {
                commit: run.order - first_order,
                run_id: run.run_id.clone(),
                run_url: run.run_url.clone(),
                attempt: run.attempt,
                completed_at: run.completed_at.clone(),
                catalog,
                results,
                unavailable,
            });
        }
        let older = older_steps(carried);
        let gone: HashSet<(usize, usize)> = older.iter().take(leaving.steps).copied().collect();
        dropped.steps = count(gone.len());
        let emptied: HashSet<usize> = emptied_order(carried)
            .into_iter()
            .take(leaving.budgets)
            .collect();
        dropped.budgets = count(emptied.len());
        let items: Vec<ItemModel> = carried
            .iter()
            .enumerate()
            .map(|(index, selection)| {
                let gone: HashSet<usize> = gone
                    .iter()
                    .filter(|(at, _)| *at == index)
                    .map(|(_, step)| *step)
                    .collect();
                selection.item(&gone, emptied.contains(&index))
            })
            .collect();
        let named: BTreeSet<usize> = items.iter().flat_map(ItemModel::orders).collect();
        let mut earlier_index: HashMap<usize, usize> = named
            .iter()
            .filter(|order| **order < first_order || held.is_empty())
            .enumerate()
            .map(|(index, order)| (*order, index))
            .collect();
        let older = earlier_index.len();
        let earlier: Vec<CommitWire> = named
            .iter()
            .filter(|order| earlier_index.contains_key(order))
            .map(|order| commit_wire(&self.universe[*order]))
            .collect();
        // A commit of `commits` a carried history names is counted on past `earlier`.
        for order in named
            .iter()
            .filter(|order| **order >= first_order && !held.is_empty())
        {
            earlier_index.insert(*order, older + order - first_order);
        }
        let carried_wire: Vec<CarriedWire> = items
            .into_iter()
            .map(|item| {
                item.wire(&earlier_index, &self.universe, &mut |index| {
                    entry(index, &mut budgets)
                })
            })
            .collect();
        let commits = if held.is_empty() {
            Vec::new()
        } else {
            self.universe[first_order..=last_order]
                .iter()
                .map(commit_wire)
                .collect()
        };
        PackWire {
            schema_version: 1,
            repository: self.repository.clone().unwrap_or_default(),
            base_ref: self.base_ref.clone().unwrap_or_default(),
            analysis,
            commits,
            budgets,
            catalogs,
            reasons,
            links,
            carried: carried_wire,
            earlier,
            runs,
            dropped: Some(dropped),
        }
    }
}

/// The results of `run`, completed at `done`, each by its position in the run's catalog,
/// which `place` gives.
fn model_results(
    run: &MeasuredRun,
    place: &HashMap<(&str, &str), usize>,
    done: DateTime<Utc>,
) -> Result<Vec<ModelResult>, PackError> {
    let stated = &run.run;
    let nanoseconds = |from: DateTime<Utc>, to: DateTime<Utc>| {
        (to - from).num_nanoseconds().ok_or_else(|| {
            refused(format!(
                "the run of {} holds a time too far from its completion",
                stated.head_sha
            ))
        })
    };
    stated
        .results
        .results
        .iter()
        .map(|result| {
            let extras = run
                .extras(&result.file, &result.id)
                .cloned()
                .unwrap_or_default();
            if extras.samples.iter().any(|sample| !sample.is_finite()) {
                return Err(refused(format!(
                    "the run of {} states a sample of {} that is not finite",
                    stated.head_sha, result.id
                )));
            }
            let value = (result.verdict != Verdict::Error)
                .then_some(result.actual)
                .flatten();
            Ok(ModelResult {
                budget: place[&(result.file.as_str(), result.id.as_str())],
                reading: value.ok_or_else(|| result.error.clone()),
                start: nanoseconds(result.started_at, done)?,
                length: nanoseconds(result.started_at, result.ended_at)?,
                samples: extras.samples,
                measured_at: extras.measured_at,
                link: extras.link,
            })
        })
        .collect()
}

/// The smallest number from `low` to `high` for which `fits` holds, else `high`; `fits` is
/// taken to hold for every number past one it holds for.
fn smallest(low: usize, high: usize, fits: impl Fn(usize) -> bool) -> usize {
    if high < low {
        return high;
    }
    let (mut low, mut high) = (low, high);
    if !fits(high) {
        return high;
    }
    while low < high {
        let middle = low + (high - low) / 2;
        if fits(middle) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

struct Counter(usize);

impl io::Write for Counter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The bytes `wire` takes as written.
fn size(wire: &PackWire) -> usize {
    let mut counter = Counter(0);
    match serde_json::to_writer(&mut counter, wire) {
        Ok(()) => counter.0,
        Err(_) => usize::MAX,
    }
}

/// The older steps stage 3 may leave out, oldest first over every budget with no open
/// regression: each kept step but a budget's newest, by the selection and step index.
fn older_steps(carried: &[Selection]) -> Vec<(usize, usize)> {
    let mut older: Vec<(DateTime<Utc>, &str, &str, usize, usize)> = carried
        .iter()
        .enumerate()
        .filter(|(_, selection)| selection.open.is_none())
        .flat_map(|(index, selection)| {
            let kept: Vec<usize> = (0..selection.steps.len())
                .filter(|step| selection.kept[*step])
                .collect();
            let newest = kept.last().copied();
            kept.into_iter()
                .filter(move |step| Some(*step) != newest)
                .map(move |step| {
                    (
                        selection.steps[step].to,
                        selection.file.as_str(),
                        selection.id.as_str(),
                        index,
                        step,
                    )
                })
        })
        .collect();
    older.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    older
        .into_iter()
        .map(|(.., index, step)| (index, step))
        .collect()
}

/// The order stage 4 leaves out whole budgets' earlier history in: those with no open
/// regression first, then open ones, the smallest first, ties by file and id.
fn emptied_order(carried: &[Selection]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..carried.len()).collect();
    order.sort_by(|left, right| {
        let (a, b) = (&carried[*left], &carried[*right]);
        (a.open.is_some(), a.open.unwrap_or(0.0))
            .partial_cmp(&(b.open.is_some(), b.open.unwrap_or(0.0)))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| (&a.file, &a.id).cmp(&(&b.file, &b.id)))
    });
    order
}

/// A step that may be carried: a summary of its measurements up to where the held runs
/// begin.
#[derive(Debug, Clone)]
struct StepModel {
    /// Its stretch, and its index there.
    stretch: usize,
    index: usize,
    first: usize,
    last: usize,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    mean: f64,
    sd: f64,
    measurements: u32,
    gradual: Option<[f64; 2]>,
    limit: f64,
    /// The loosening that accepted it, among the limit candidates.
    accepted: Option<usize>,
    into: Option<MoveModel>,
    /// The substantial shift into it the saved settings found, whether or not the step
    /// before it is held; claimed in the file only once that step is gone.
    shift: Option<f64>,
    /// How its measurements lie along their order, kept for the step the held runs begin
    /// again.
    line: Option<f64>,
}

#[derive(Debug, Clone)]
struct MoveModel {
    begins: DateTime<Utc>,
    total: u32,
    commits: Vec<usize>,
    span: Option<[usize; 2]>,
    began_at: Option<DateTime<Utc>>,
    /// Whether the step before it is still held, and the shift claimed into it where not.
    before: Before,
}

#[derive(Debug, Clone)]
struct LimitModel {
    from: f64,
    to: f64,
    at: DateTime<Utc>,
    total: u32,
    commits: Vec<usize>,
    /// The level a carried history already stated for it.
    level: Option<f64>,
    order: usize,
    /// The step in force then, among the candidates, and its mean.
    step: Option<usize>,
    mean: f64,
}

#[derive(Debug, Clone)]
struct RemeasureModel {
    from: usize,
    to: usize,
    commit: usize,
    at: DateTime<Utc>,
    total: u32,
    commits: Vec<usize>,
    /// The stretch it begins.
    begins: usize,
}

/// One budget's carried history before anything is left out for size.
#[derive(Debug, Clone)]
struct Selection {
    file: String,
    id: String,
    /// Its declaration last stated before the oldest run held one by one.
    budget: usize,
    /// The size of the regression open at its newest result, if any.
    open: Option<f64>,
    steps: Vec<StepModel>,
    /// Which steps its bounds keep.
    kept: Vec<bool>,
    limits: Vec<LimitModel>,
    /// The newest limit changes.
    newest_limits: Vec<usize>,
    loosest: Option<usize>,
    remeasured: Vec<RemeasureModel>,
    /// What the file before had already left out.
    left_out: LeftOut,
}

/// One budget's carried history as it is written.
struct ItemModel {
    budget: usize,
    steps: Vec<(StepModel, Option<LimitModel>, Option<MoveModel>)>,
    limits: Vec<LimitModel>,
    loosest: Option<LimitModel>,
    remeasured: Vec<RemeasureModel>,
    left_out: LeftOut,
}

fn count(items: usize) -> u32 {
    u32::try_from(items).unwrap_or(u32::MAX)
}

impl Selection {
    /// What it writes when the steps `gone` go for size, or nothing but its count when it is
    /// `emptied`.
    fn item(&self, gone: &HashSet<usize>, emptied: bool) -> ItemModel {
        let kept: Vec<bool> = (0..self.steps.len())
            .map(|step| self.kept[step] && !gone.contains(&step) && !emptied)
            .collect();
        let accepted: BTreeSet<usize> = self
            .steps
            .iter()
            .zip(&kept)
            .filter(|(_, kept)| **kept)
            .filter_map(|(step, _)| step.accepted)
            .collect();
        let mut limits_kept: BTreeSet<usize> = BTreeSet::new();
        if !emptied {
            limits_kept.extend(&self.newest_limits);
            limits_kept.extend(self.loosest);
            limits_kept.extend(&accepted);
        }
        let level = |limit: &LimitModel| {
            limit.level.or_else(|| {
                limit
                    .step
                    .is_none_or(|step| !kept[step])
                    .then_some(limit.mean)
            })
        };
        let with_level = |index: usize| {
            let mut limit = self.limits[index].clone();
            limit.level = level(&limit);
            limit
        };
        let steps = self
            .steps
            .iter()
            .enumerate()
            .filter(|(index, _)| kept[*index])
            .map(|(index, step)| {
                let before_gone = step.index > 0 && index > 0 && !kept[index - 1];
                let into = step.into.clone().map(|mut into| {
                    if before_gone && into.before == Before::Held {
                        into.before = Before::Gone {
                            claimed: step.shift,
                        };
                    }
                    into
                });
                let accepted = step.accepted.map(|limit| {
                    let mut limit = self.limits[limit].clone();
                    limit.level = None;
                    limit
                });
                (step.clone(), accepted, into)
            })
            .collect();
        let stretches: BTreeSet<usize> = self
            .steps
            .iter()
            .zip(&kept)
            .filter(|(_, kept)| **kept)
            .map(|(step, _)| step.stretch)
            .collect();
        let mut remeasured_kept: BTreeSet<usize> = BTreeSet::new();
        if !emptied {
            for (index, change) in self.remeasured.iter().enumerate() {
                if stretches.contains(&change.begins)
                    || change.begins > 0 && stretches.contains(&(change.begins - 1))
                    || index + 1 == self.remeasured.len()
                {
                    remeasured_kept.insert(index);
                }
            }
        }
        let left_out = self.left_out.add(LeftOut {
            steps: count(kept.iter().filter(|kept| !**kept).count()),
            limits: count(self.limits.len() - limits_kept.len()),
            remeasured: count(self.remeasured.len() - remeasured_kept.len()),
        });
        ItemModel {
            budget: self.budget,
            steps,
            limits: if emptied {
                Vec::new()
            } else {
                self.newest_limits
                    .iter()
                    .map(|index| with_level(*index))
                    .collect()
            },
            loosest: self.loosest.filter(|_| !emptied).map(with_level),
            remeasured: remeasured_kept
                .into_iter()
                .map(|index| self.remeasured[index].clone())
                .collect(),
            left_out,
        }
    }
}

impl ItemModel {
    /// Every commit it names, by commit order.
    fn orders(&self) -> Vec<usize> {
        let mut orders = Vec::new();
        let limit = |limit: &LimitModel, orders: &mut Vec<usize>| orders.extend(&limit.commits);
        for (step, accepted, into) in &self.steps {
            orders.push(step.first);
            orders.push(step.last);
            if let Some(accepted) = accepted {
                limit(accepted, &mut orders);
            }
            if let Some(into) = into {
                orders.extend(&into.commits);
                orders.extend(into.span.iter().flatten());
            }
        }
        for each in self.limits.iter().chain(&self.loosest) {
            limit(each, &mut orders);
        }
        for change in &self.remeasured {
            orders.push(change.commit);
            orders.extend(&change.commits);
        }
        orders
    }

    fn wire(
        self,
        earlier: &HashMap<usize, usize>,
        universe: &[Commit],
        entry: &mut dyn FnMut(usize) -> usize,
    ) -> CarriedWire {
        let at = |order: usize| earlier.get(&order).copied().unwrap_or(0);
        let all = |orders: &[usize]| orders.iter().map(|order| at(*order)).collect();
        let limit = |limit: LimitModel| LimitWire {
            from: limit.from,
            to: limit.to,
            at: limit.at,
            suspects: SuspectsWire {
                total: limit.total,
                commits: all(&limit.commits),
            },
            level: limit.level,
        };
        CarriedWire {
            budget: entry(self.budget),
            steps: self
                .steps
                .into_iter()
                .map(|(step, accepted, into)| StepWire {
                    first: at(step.first),
                    last: at(step.last),
                    from: step.from,
                    to: step.to,
                    mean: step.mean,
                    sd: step.sd,
                    measurements: step.measurements,
                    gradual: step.gradual,
                    limit: step.limit,
                    line: step.line,
                    accepted: accepted.map(limit),
                    suspects: into.map(|into| {
                        // When it began is left out where the first commit it names says it.
                        let named = into
                            .commits
                            .first()
                            .or(into.span.as_ref().map(|[first, _]| first));
                        let said =
                            named.is_some_and(|order| universe[*order].committed_at == into.begins);
                        MoveWire {
                            total: into.total,
                            commits: all(&into.commits),
                            begins: (!said).then_some(into.begins),
                            span: into.span.map(|[first, last]| [at(first), at(last)]),
                            began_at: into.began_at,
                            gap: matches!(into.before, Before::Gone { .. }).then_some(true),
                            claimed: into.before.claimed(),
                        }
                    }),
                })
                .collect(),
            limits: self.limits.into_iter().map(limit).collect(),
            loosest: self.loosest.map(limit),
            remeasured: self
                .remeasured
                .into_iter()
                .map(|change| RemeasuredWire {
                    from: entry(change.from),
                    to: entry(change.to),
                    commit: at(change.commit),
                    at: change.at,
                    suspects: SuspectsWire {
                        total: change.total,
                        commits: all(&change.commits),
                    },
                })
                .collect(),
            left_out: (!self.left_out.is_empty()).then_some(self.left_out),
        }
    }
}

/// The carried history of one budget whose stretches are `worked`, when the runs at base
/// positions past `boundary` are no longer held one by one: every step and change before
/// it, and which of them its bounds keep.
#[expect(
    clippy::too_many_lines,
    reason = "one walk over the budget's stretches gathers its steps, limits and changes together, since each names the others by index"
)]
fn select(
    model: &Model,
    worked: &[Worked],
    budget: &(ListedBudget, BudgetExtras),
    left_out: LeftOut,
    boundary: usize,
) -> Selection {
    let order_of = |sha: &str| model.order.get(sha).copied().unwrap_or(0);
    let orders = |suspects: &Suspects| -> Vec<usize> {
        suspects.commits.iter().map(|c| order_of(&c.sha)).collect()
    };
    let dropped = |at: MarkAt| match at {
        MarkAt::Carried(_) => true,
        MarkAt::Held(position) => position > boundary,
    };
    let mut entries: HashMap<String, usize> = HashMap::new();
    let mut entry = |declared: &(ListedBudget, BudgetExtras)| {
        let key = serde_json::to_string(&ListedWire::new(&declared.0, Some(&declared.1)))
            .unwrap_or_default();
        *entries
            .entry(key.clone())
            .or_insert_with(|| model.entry_index.get(&key).copied().unwrap_or(0))
    };
    let mut steps: Vec<StepModel> = Vec::new();
    let mut limits: Vec<LimitModel> = Vec::new();
    let mut remeasured: Vec<RemeasureModel> = Vec::new();
    // Each candidate step by its stretch and index there.
    let mut placed: HashMap<(usize, usize), usize> = HashMap::new();
    let mut last_mark: Option<(usize, usize)> = None;
    for (index, stretch) in worked.iter().enumerate() {
        let held_from = stretch.block.map_or(0, |block| block.count);
        let points = &stretch.stretch.points;
        let dropped_distinct = stretch
            .distinct
            .iter()
            .take_while(|(point, ..)| stretch.positions[*point] > boundary)
            .count();
        let cut = held_from + dropped_distinct;
        let begins_dropped =
            stretch.carried.is_some() || stretch.positions.first().is_some_and(|p| *p > boundary);
        if index > 0 && begins_dropped {
            let began = stretch.carried.as_ref().and_then(|c| c.began.as_ref());
            let (at, commits, commit) = if let Some(began) = began {
                (began.at, began.commits.clone(), began.order)
            } else {
                let first = &points[0].commit;
                (
                    first.committed_at,
                    stretch
                        .stretch
                        .began
                        .clone()
                        .unwrap_or_else(super::no_suspects),
                    order_of(&first.sha),
                )
            };
            remeasured.push(RemeasureModel {
                from: entry(&worked[index - 1].last),
                to: entry(&stretch.first),
                commit,
                at,
                total: commits.total,
                commits: orders(&commits),
                begins: index,
            });
        }
        let commit_at = |distinct: usize| -> (usize, DateTime<Utc>) {
            let (point, _, at) = stretch.distinct[distinct];
            (order_of(&points[point].commit.sha), at)
        };
        let block_step = stretch
            .carried
            .as_ref()
            .and_then(|c| c.steps.get(stretch.whole));
        let values = |from: usize, to: usize| -> steps::Block {
            let held: Vec<f64> = stretch.distinct[from.max(held_from) - held_from..to - held_from]
                .iter()
                .map(|(_, value, _)| *value)
                .collect();
            let held = steps::Block::of(&held);
            match (stretch.block, from < held_from) {
                (Some(block), true) => block.join(held),
                _ => held,
            }
        };
        let summary = |from: usize, to: usize| {
            let (first, first_at) = match block_step {
                Some(block) if from < held_from => (block.order, block.from),
                _ => commit_at(from - held_from),
            };
            let (last, last_at) = match block_step {
                Some(block) if to <= held_from => (order_of(&block.last.sha), block.to),
                _ => commit_at(to - 1 - held_from),
            };
            (first, first_at, last, last_at, values(from, to))
        };
        let mut candidates: Vec<(usize, StepModel)> = Vec::new();
        if stretch.stretch.steps.is_empty() {
            // No baseline yet: its measurements are carried as one step, which the reader
            // begins its own again.
            if cut > 0 {
                let (first, from, last, to, block) = summary(0, cut);
                candidates.push((
                    0,
                    StepModel {
                        stretch: index,
                        index: 0,
                        first,
                        last,
                        from,
                        to,
                        mean: block.mean,
                        sd: block.sd,
                        measurements: count(block.count),
                        gradual: block_step.and_then(|b| b.gradual).map(|(a, s)| [a, s]),
                        limit: block_step.map_or_else(
                            || stretch.stretch.points.first().map_or(0.0, |p| p.limit),
                            |b| b.limit,
                        ),
                        accepted: None,
                        into: block_step
                            .and_then(|b| b.into.as_ref())
                            .map(|into| moved(into, &orders, &order_of)),
                        shift: block_step
                            .and_then(|b| b.into.as_ref())
                            .and_then(|into| into.before.claimed()),
                        line: block.line,
                    },
                ));
            }
        } else {
            for step_index in 0..stretch.stretch.steps.len() {
                let carried = match stretch.ranges[step_index] {
                    None => stretch
                        .carried
                        .as_ref()
                        .and_then(|c| c.steps.get(step_index)),
                    Some(_) if step_index == stretch.whole => block_step,
                    Some(_) => None,
                };
                let (first, from, last, to, block) = match stretch.ranges[step_index] {
                    None => {
                        let Some(carried) = carried else { continue };
                        let block = steps::Block {
                            count: carried.measurements as usize,
                            mean: carried.mean,
                            sd: carried.sd,
                            line: carried.line,
                        };
                        (
                            carried.order,
                            carried.from,
                            order_of(&carried.last.sha),
                            carried.to,
                            block,
                        )
                    }
                    Some((from, to)) => {
                        if from >= cut {
                            break;
                        }
                        summary(from, to.min(cut))
                    }
                };
                let found = stretch.moves.iter().find(|found| found.step == step_index);
                let gradual = match (found, stretch.deviations[step_index]) {
                    (Some(found), Some(deviation))
                        if found.change.kind == super::ChangeKind::Gradual =>
                    {
                        Some([found.change.amount, deviation])
                    }
                    _ => carried.and_then(|c| c.gradual).map(|(a, s)| [a, s]),
                };
                let claimed = stretch
                    .moves
                    .iter()
                    .find(|found| {
                        found.step == step_index && found.change.kind == super::ChangeKind::Shift
                    })
                    .map(|found| found.change.amount);
                let carried_into = carried.and_then(|c| c.into.as_ref());
                let shift = claimed.or(carried_into.and_then(|into| into.before.claimed()));
                let into = match carried_into {
                    Some(into) => Some(MoveModel {
                        before: match into.before {
                            Before::Gone { .. } => Before::Gone { claimed: shift },
                            Before::Held => Before::Held,
                        },
                        ..moved(into, &orders, &order_of)
                    }),
                    None if step_index > 0 => {
                        let (begins, suspects) = stretch_boundary(stretch, step_index);
                        let began_at = found
                            .filter(|found| found.change.kind == super::ChangeKind::Gradual)
                            .map(|found| found.change.began_at);
                        Some(MoveModel {
                            begins,
                            total: suspects.total,
                            commits: orders(&suspects),
                            span: suspects
                                .span
                                .as_ref()
                                .map(|span| [order_of(&span.first.sha), order_of(&span.last.sha)]),
                            began_at,
                            before: Before::Held,
                        })
                    }
                    None => None,
                };
                candidates.push((
                    step_index,
                    StepModel {
                        stretch: index,
                        index: step_index,
                        first,
                        last,
                        from,
                        to,
                        mean: block.mean,
                        sd: block.sd,
                        measurements: count(block.count),
                        gradual,
                        limit: stretch.step_limits[step_index],
                        accepted: None,
                        into,
                        shift,
                        line: block.line,
                    },
                ));
            }
        }
        // How its measurements lie along their order is kept for the step the held runs
        // begin again only: the newest carried step of a stretch they go on with.
        let goes_on = stretch
            .positions
            .iter()
            .any(|position| *position <= boundary);
        let newest = candidates.len().checked_sub(1);
        for (at, (_, candidate)) in candidates.iter_mut().enumerate() {
            if !goes_on || Some(at) != newest {
                candidate.line = None;
            }
        }
        for (step_index, candidate) in candidates {
            placed.insert((index, step_index), steps.len());
            steps.push(candidate);
        }
        // Its changes of limit before the boundary.
        let direction = stretch.stretch.budget.direction;
        for (mark_index, (mark, at)) in stretch.marks.iter().zip(&stretch.mark_at).enumerate() {
            if !dropped(*at) {
                continue;
            }
            last_mark = Some((index, mark_index));
            let Some(limit) = &mark.limit else { continue };
            // A change whose step the history no longer holds states that step's mean, and
            // the step before it held was not in force then.
            let in_force = match mark.level {
                Some(_) => None,
                None => stretch.step_at(mark_index),
            };
            let step = in_force.and_then(|step| placed.get(&(index, step)).copied());
            let mean = mark.level.unwrap_or_else(|| {
                in_force
                    .and_then(|step| stretch.stretch.steps.get(step))
                    .map_or(0.0, |step| step.mean)
            });
            let order = match at {
                MarkAt::Carried(order) => *order,
                MarkAt::Held(position) => model.universe.len() - 1 - position,
            };
            let candidate = limits.len();
            limits.push(LimitModel {
                from: limit.from,
                to: limit.to,
                at: mark.time,
                total: limit.commits.total,
                commits: orders(&limit.commits),
                level: mark.level,
                order,
                step,
                mean,
            });
            // The first loosening during a step that put its level within the limit.
            if let Some(step) = step
                && steps[step].accepted.is_none()
                && limit.loosens(direction)
                && judge(direction, limit.to, mean).0 != Verdict::Over
            {
                steps[step].accepted = Some(candidate);
            }
        }
    }
    // The bounds: the newest steps, unbroken, and how things stood when they began.
    let mut kept = vec![false; steps.len()];
    let newest_from = steps.len().saturating_sub(NEWEST_STEPS);
    for keep in &mut kept[newest_from..] {
        *keep = true;
    }
    if let Some(oldest) = steps.get(newest_from).filter(|_| newest_from > 0) {
        let stretch = &worked[oldest.stretch];
        if let Some(standing) = stretch.standings.get(oldest.index) {
            let step_means: Vec<f64> = stretch.stretch.steps.iter().map(|s| s.mean).collect();
            let worse = |amount: f64| match stretch.stretch.budget.direction {
                crate::Direction::Max => amount,
                crate::Direction::Min => -amount,
            };
            let first_worse = (standing.normal + 1..oldest.index)
                .find(|at| worse(step_means[*at] - step_means[at - 1]) > 0.0);
            let mut held = vec![standing.normal];
            held.extend(first_worse);
            if let Some((opening, worse_first)) = standing.open {
                held.push(opening);
                held.push(worse_first);
            }
            for step in held {
                if step < oldest.index
                    && let Some(candidate) = placed.get(&(oldest.stretch, step))
                {
                    kept[*candidate] = true;
                }
            }
        }
    }
    let newest_limits: Vec<usize> =
        (limits.len().saturating_sub(NEWEST_LIMITS)..limits.len()).collect();
    // For a regression open where the carried steps end, the loosest limit since it opened.
    let loosest = last_mark.and_then(|(stretch_index, mark)| {
        let stretch = &worked[stretch_index];
        let opened = stretch.open_since.get(mark).copied().flatten()?;
        let direction = stretch.stretch.budget.direction;
        let from_order = match stretch.mark_at.get(opened)? {
            MarkAt::Carried(order) => *order,
            MarkAt::Held(position) => model.universe.len() - 1 - position,
        };
        (0..limits.len())
            .filter(|index| limits[*index].order >= from_order)
            .max_by(|left, right| {
                let (a, b) = (limits[*left].to, limits[*right].to);
                match direction {
                    crate::Direction::Max => a.total_cmp(&b),
                    crate::Direction::Min => b.total_cmp(&a),
                }
            })
    });
    let open = worked
        .last()
        .and_then(|stretch| stretch.stretch.regressions.last())
        .filter(|regression| regression.is_open())
        .map(|regression| regression.noise_ratio);
    Selection {
        file: budget.0.file.clone(),
        id: budget.0.id.clone(),
        budget: entry(budget),
        open,
        steps,
        kept,
        limits,
        newest_limits,
        loosest,
        remeasured,
        left_out,
    }
}

/// When the move into step `step` of `stretch` began and who is suspected of it.
fn stretch_boundary(stretch: &Worked, step: usize) -> (DateTime<Utc>, Suspects) {
    stretch.boundaries[step].clone()
}

fn moved(
    into: &MoveIn,
    orders: &dyn Fn(&Suspects) -> Vec<usize>,
    order_of: &dyn Fn(&str) -> usize,
) -> MoveModel {
    MoveModel {
        begins: into.begins,
        total: into.suspects.total,
        commits: orders(&into.suspects),
        span: into
            .suspects
            .span
            .as_ref()
            .map(|span| [order_of(&span.first.sha), order_of(&span.last.sha)]),
        began_at: into.began_at,
        before: into.before,
    }
}

#[cfg(test)]
mod tests {
    use super::smallest;

    #[test]
    fn the_smallest_number_that_fits_is_found_or_the_largest_given() {
        assert_eq!(smallest(1, 10, |n| n >= 7), 7);
        assert_eq!(smallest(1, 10, |_| true), 1);
        assert_eq!(smallest(1, 10, |_| false), 10);
        assert_eq!(smallest(1, 0, |_| true), 0);
    }

    #[test]
    fn a_unit_with_no_samples_summarises_to_nothing() {
        let empty = super::steps::Block::of(&[]);
        assert_eq!(empty.count, 0);
        let joined = super::steps::Block::of(&[1.0, 3.0]).join(super::steps::Block::of(&[5.0]));
        assert_eq!(joined.count, 3);
        assert!((joined.mean - 3.0).abs() < 1e-12);
        assert!((joined.sd - 2.0).abs() < 1e-12);
    }
}
