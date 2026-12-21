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

mod steps;

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::value::RawValue;

use crate::comparison::UnavailableBudget;
use crate::comparison::{self, BudgetRun};
use crate::measured::MeasuredRun;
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
#[derive(Debug, Clone, PartialEq, Eq)]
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

/// The saved runs handed to [`analyse`], each with the name it is reported by.
#[derive(Debug, Clone, Default)]
pub struct SavedRuns {
    entries: Vec<Entry>,
    documents: usize,
    /// How many of the documents are single runs rather than files of many.
    singles: usize,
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

    /// The saved document `bytes`, named `name`: one run, or a file of many whose `runs`
    /// holds them, such as the 20-commit file. A run inside it that does not parse is left
    /// out alone, named `<name>, run <index>`; the others still count.
    pub fn read(&mut self, name: impl Into<String>, bytes: &[u8]) {
        let name = name.into();
        match serde_json::from_slice::<Probe>(bytes) {
            Ok(Probe { runs: Some(runs) }) => {
                for (index, raw) in runs.into_iter().enumerate() {
                    let run = serde_json::from_str(raw.get())
                        .map_err(|error| format!("invalid saved run: {error}"));
                    self.push(format!("{name}, run {index}"), run);
                }
            }
            Ok(Probe { runs: None }) => {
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
}

impl BudgetHistory {
    /// The newest stretch, when the base history holds any.
    #[must_use]
    pub fn newest(&self) -> Option<&Stretch> {
        self.stretches.last()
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// The commit of its first distinct measurement.
    pub first: Option<Commit>,
    /// The commit of its last distinct measurement.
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    /// The signed move, in the budget's unit.
    pub amount: f64,
    /// The move as a percentage of the level it left; `None` from 0 or past the finite
    /// range.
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
#[derive(Debug, Clone, PartialEq)]
pub struct Suspects {
    /// At most [`SUSPECTS_LISTED`] of them, the newest, oldest first: one named commit, or
    /// the unmeasured commits since the last measurement and the one that measured it.
    pub commits: Vec<Commit>,
    /// How many there are.
    pub total: u32,
    /// For a gradual move, which names none, the span it covers.
    pub span: Option<Span>,
}

/// The first and last commit a gradual move covers.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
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
    /// The commits suspected of it.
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
    let mut rejected = Vec::new();
    let (reach, window) = window(base, saved, current, &mut rejected);
    let current_error = current.and_then(|current| comparison::validate_run(&current.run).err());
    // Each run is read once, whatever the number of budgets.
    let mut readings: BTreeMap<(&str, &str), Vec<Read<'_>>> = BTreeMap::new();
    for (position, run) in &window {
        let index = Index::new(run);
        for budget in &run.run.catalog {
            readings
                .entry((budget.file.as_str(), budget.id.as_str()))
                .or_default()
                .push(Read {
                    position: *position,
                    budget,
                    taken: index.taken(budget),
                });
        }
    }
    let current = current
        .filter(|_| current_error.is_none())
        .map(|run| (run, Index::new(run)));
    if let Some((run, _)) = &current {
        for budget in &run.run.catalog {
            readings
                .entry((budget.file.as_str(), budget.id.as_str()))
                .or_default();
        }
    }
    let budgets = readings
        .into_iter()
        .map(|((file, id), reads)| {
            let stretches = stretches(base, reads, settings);
            let current = match (&current, &current_error) {
                (_, Some(reason)) => Some(Current {
                    reading: Reading::Absent {
                        reason: reason.clone(),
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
                        judge_current(
                            &run.run,
                            index.taken(budget),
                            budget,
                            stretches.last(),
                            settings,
                        )
                    }),
                (None, None) => None,
            };
            BudgetHistory {
                file: file.to_owned(),
                id: id.to_owned(),
                stretches,
                current,
            }
        })
        .collect();
    History {
        reach,
        commits: window
            .iter()
            .map(|(position, _)| base.commits[*position].clone())
            .collect(),
        budgets,
        rejected,
    }
}

/// The runs a history analyses, by base position (newest first) and oldest first, and
/// whether they reach every run handed over; each one left out as invalid is in `rejected`.
fn window<'a>(
    base: &Base,
    saved: &'a SavedRuns,
    current: Option<&MeasuredRun>,
    rejected: &mut Vec<Rejected>,
) -> (Reach, Vec<(usize, &'a MeasuredRun)>) {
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
    let mut window: Vec<(usize, &MeasuredRun)> = chosen.into_iter().take(HISTORY_COMMITS).collect();
    window.reverse();
    (reach, window)
}

/// One budget's reading in a run, with what tells a replay: its stated `measured_at`, and
/// its start and end.
struct Taken {
    reading: Result<f64, String>,
    measured_at: Option<DateTime<Utc>>,
    started_at: Option<DateTime<Utc>>,
    ended_at: Option<DateTime<Utc>>,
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
        Taken {
            reading: comparison::reading_of(self.unavailable.get(&key).copied(), result),
            measured_at: self
                .run
                .extras(&budget.file, &budget.id)
                .and_then(|extras| extras.measured_at),
            started_at: result.map(|r| r.started_at),
            ended_at: result.map(|r| r.ended_at),
        }
    }
}

/// One base run's reading of one budget.
struct Read<'a> {
    position: usize,
    budget: &'a ListedBudget,
    taken: Taken,
}

fn replays(before: &Taken, after: &Taken) -> bool {
    match (before.measured_at, after.measured_at) {
        (Some(left), Some(right)) => left == right,
        _ => before.started_at == after.started_at && before.ended_at == after.ended_at,
    }
}

/// The commits after base position `older` up to and including `newer`, newest first in
/// `base`.
fn between(base: &Base, older: Option<usize>, newer: usize) -> Suspects {
    let end = older.unwrap_or(newer + 1);
    let total = end - newer;
    let listed = newer..(newer + total.min(SUSPECTS_LISTED));
    Suspects {
        commits: listed.rev().map(|at| base.commits[at].clone()).collect(),
        total: u32::try_from(total).unwrap_or(u32::MAX),
        span: None,
    }
}

/// A stretch being gathered: its points with what tells their replays.
struct Gathering {
    budget: ListedBudget,
    began: Option<Suspects>,
    points: Vec<(usize, Taken)>,
}

fn stretches(base: &Base, reads: Vec<Read<'_>>, settings: &AnalysisSettings) -> Vec<Stretch> {
    let mut gathered: Vec<Gathering> = Vec::new();
    let mut previous: Option<usize> = None;
    for read in reads {
        let continues = gathered
            .last()
            .is_some_and(|stretch| same_measurement(&stretch.budget, read.budget));
        if !continues {
            gathered.push(Gathering {
                budget: read.budget.clone(),
                began: previous.map(|older| between(base, Some(older), read.position)),
                points: Vec::new(),
            });
        }
        if let Some(stretch) = gathered.last_mut() {
            stretch.budget.clone_from(read.budget);
            stretch.points.push((read.position, read.taken));
        }
        previous = Some(read.position);
    }
    gathered
        .into_iter()
        .map(|stretch| finish(base, stretch, settings))
        .collect()
}

/// One distinct measurement: its value, time and the index of its point.
struct Distinct {
    value: f64,
    at: DateTime<Utc>,
    point: usize,
}

fn finish(base: &Base, stretch: Gathering, settings: &AnalysisSettings) -> Stretch {
    let mut points = Vec::with_capacity(stretch.points.len());
    let mut distinct: Vec<Distinct> = Vec::new();
    let mut before_this: Option<&Taken> = None;
    for (index, (position, taken)) in stretch.points.iter().enumerate() {
        let commit = base.commits[*position].clone();
        let reading = match &taken.reading {
            Ok(value) => {
                let replayed = before_this.is_some_and(|before| replays(before, taken));
                let at = taken
                    .measured_at
                    .or(taken.ended_at)
                    .unwrap_or(commit.committed_at);
                if !replayed {
                    distinct.push(Distinct {
                        value: *value,
                        at,
                        point: index,
                    });
                }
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
        points.push(Point { commit, reading });
    }
    let mut finished = Stretch {
        budget: stretch.budget,
        began: stretch.began,
        points,
        steps: Vec::new(),
        changes: Vec::new(),
        baseline: Baseline::Steady,
    };
    if let Some(reason) = settings.problem() {
        finished.baseline = Baseline::Learning { reason };
        return finished;
    }
    let least = settings.min_measurements as usize;
    if distinct.len() < least {
        finished.baseline = Baseline::Learning {
            reason: format!(
                "{} of the {least} distinct measurements a baseline needs",
                distinct.len()
            ),
        };
        return finished;
    }
    let values: Vec<f64> = distinct.iter().map(|d| d.value).collect();
    let segments = match steps::segment(&values, settings) {
        Ok(segments) => segments,
        Err(reason) => {
            finished.baseline = Baseline::Learning { reason };
            return finished;
        }
    };
    let positions: Vec<usize> = stretch
        .points
        .iter()
        .map(|(position, _)| *position)
        .collect();
    let commit_of = |index: usize| finished.points[distinct[index].point].commit.clone();
    finished.steps = segments
        .steps
        .iter()
        .map(|segment| Step {
            first: Some(commit_of(segment.from)),
            last: Some(commit_of(segment.to - 1)),
            from: distinct[segment.from].at,
            to: distinct[segment.to - 1].at,
            mean: segment.level.mean,
            low: segment.level.low,
            high: segment.level.high,
            sd: segment.level.sd,
            noise: segment.level.noise,
            measurements: u32::try_from(segment.to - segment.from).unwrap_or(u32::MAX),
        })
        .collect();
    finished.changes = segments
        .moves
        .iter()
        .map(|found| {
            suspected(
                base,
                &finished,
                &distinct,
                &positions,
                &segments.steps,
                found,
            )
        })
        .collect();
    finished
}

/// A substantial move as a change, with the commits suspected of it.
fn suspected(
    base: &Base,
    stretch: &Stretch,
    distinct: &[Distinct],
    positions: &[usize],
    segments: &[steps::Segment],
    found: &steps::Move,
) -> Found {
    let commit_of = |index: usize| stretch.points[distinct[index].point].commit.clone();
    let (change, suspects, step) = match *found {
        steps::Move::Gradual {
            step,
            first,
            last,
            size,
        } => (
            change(size, ChangeKind::Gradual, distinct[first].at, false),
            Suspects {
                commits: Vec::new(),
                total: 0,
                span: Some(Span {
                    first: commit_of(first),
                    last: commit_of(last),
                }),
            },
            step,
        ),
        steps::Move::Shift { step, size } => {
            let first = segments[step].from;
            let point = distinct[first].point;
            // The point before it holding a value bounds the range: what lies between was
            // not measured, and a replay before it was the old level's.
            let older = (0..point)
                .rev()
                .find(|at| matches!(stretch.points[*at].reading, Reading::Value { .. }))
                .map(|at| positions[at]);
            let from_zero = stretch.steps[step - 1].noise == Noise::Zero;
            (
                change(size, ChangeKind::Shift, distinct[first].at, from_zero),
                between(base, older, positions[point]),
                step,
            )
        }
    };
    Found {
        change,
        suspects,
        step,
    }
}

fn change(size: steps::Size, kind: ChangeKind, began_at: DateTime<Utc>, from_zero: bool) -> Change {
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
            change: outside.then(|| Change {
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
