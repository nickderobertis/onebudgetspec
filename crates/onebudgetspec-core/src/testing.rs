//! One seeded generator of saved base-branch histories, for tests of anything that reads
//! them: this crate's and its dependents'. Built only with the `testing` feature.
//!
//! A [`Scenario`] names a repository, its commits and its budgets; each [`BudgetScenario`] says
//! how its figure behaves (its level, its noise, and [`Event`]s such as shifts, gradual
//! moves, fixes, limit and timeout changes, changes of what is measured, removals, renames
//! and moves to another file), whether commits cause it, and how it is saved (replays,
//! failures, samples, links). [`Scenario::generate`] gives the same [`Generated`] history for
//! the same scenario on every machine.
//!
//! Every figure is drawn from its budget's own random stream whatever the events, so two
//! scenarios that differ only in a limit or a timeout give the same values.
//!
//! ```
//! use onebudgetspec_core::history::{AnalysisSettings, analyse};
//! use onebudgetspec_core::testing::{BudgetScenario, Event, Scenario};
//!
//! let mut scenario = Scenario::new(7, 120);
//! let mut budget = BudgetScenario::new("build-seconds", 100.0, 5.0);
//! budget.events.push(Event::Shift { at: 60, by: 6.0 });
//! scenario.budgets.push(budget);
//! let generated = scenario.generate();
//! let history = analyse(&generated.base, &generated.saved(), None, &AnalysisSettings::default());
//! let stretch = history.budgets[0].newest().unwrap();
//! assert_eq!(stretch.changes[0].suspects.commits[0], *generated.commit(60));
//! ```

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Duration, Utc};

use crate::comparison::BudgetRun;
use std::path::Path;

use crate::history::cache::{Cache, CacheError, HostCache};
use crate::history::provider::{
    CommitListing, CommitsQuery, Cost, Downloaded, EntriesQuery, ListedEntry, Listing, Provider,
    ProviderError, Workspace,
};
use crate::history::{
    AnalysisSettings, Base, Commit, DEFAULT_HISTORY_ARTIFACT, DEFAULT_RESULTS_ARTIFACT, History,
    PACK_FILE, PackError, RUN_FILE, SavedRuns, Store, Unit, pack_append, refresh,
};
use crate::measured::{BudgetExtras, Extras, Link, MeasuredRun};
use crate::{CheckReport, CheckResult, Direction, Host, ListedBudget, Measure, Verdict, judge};

/// A `OnceLock` of a plain `fn`, not a closure: set from any test thread with no lock
/// taken on the path every analysis passes, and no allocation the heap tests would count.
static ANALYSIS_BEGINS: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// Call `hook` each time a history's budgets begin to be worked out one by one, once what
/// the analysis reads and what it says of the history as a whole are held: so that a test
/// can tell what analysing them holds from what reading the history held before. The first
/// hook given stays.
pub fn when_analysis_begins(hook: fn()) {
    let _ = ANALYSIS_BEGINS.set(hook);
}

pub(crate) fn analysis_begins() {
    if let Some(hook) = ANALYSIS_BEGINS.get() {
        hook();
    }
}

/// `SplitMix64`: small, seeded, and the same on every machine.
#[derive(Debug, Clone)]
pub struct Random(pub u64);

impl Random {
    /// The next 64 random bits.
    pub fn next_bits(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `[0, 1)`.
    pub fn unit(&mut self) -> f64 {
        // 53 random bits, exactly representable, over 2^53.
        let bits = self.next_bits();
        let high = u32::try_from(bits >> 32).unwrap_or(0);
        let low = u32::try_from((bits >> 11) & 0x1F_FFFF).unwrap_or(0);
        (f64::from(high) * 2_097_152.0 + f64::from(low)) / 9_007_199_254_740_992.0
    }

    /// Standard normal, by Box–Muller.
    pub fn normal(&mut self) -> f64 {
        (-2.0 * (1.0 - self.unit()).ln()).sqrt() * (std::f64::consts::TAU * self.unit()).cos()
    }
}

/// The shape of a budget's noise, scaled to mean 0 and deviation 1.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// Independent and bell shaped.
    Bell,
    /// Independent with a right tail, as most timings have: log-normal.
    RightTailed,
}

impl Shape {
    fn draw(self, random: &mut Random) -> f64 {
        match self {
            Self::Bell => random.normal(),
            Self::RightTailed => {
                let sigma = 0.385_f64;
                let spread = (sigma * sigma).exp();
                ((sigma * random.normal()).exp() - spread.sqrt()) / (spread * (spread - 1.0)).sqrt()
            }
        }
    }
}

/// Something that happens to a budget at a commit, counted from 0, the oldest.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Its level moves by `by` times its noise from commit `at` on.
    Shift {
        /// The commit that moves it.
        at: usize,
        /// The move, in multiples of noise.
        by: f64,
    },
    /// Its level moves by `by` times its noise, evenly over `commits` commits from `from`.
    Gradual {
        /// The first commit of the move.
        from: usize,
        /// How many commits it takes.
        commits: usize,
        /// The whole move, in multiples of noise.
        by: f64,
    },
    /// Its level returns to where it began, undoing every shift and move before.
    Fix {
        /// The commit that fixes it.
        at: usize,
    },
    /// Its limit becomes `threshold`.
    Limit {
        /// The commit that changes it.
        at: usize,
        /// The new limit.
        threshold: f64,
    },
    /// Its timeout becomes `seconds`.
    Timeout {
        /// The commit that changes it.
        at: usize,
        /// The new timeout.
        seconds: Option<u64>,
    },
    /// Its unit becomes `unit`, and its figures are `factor` times what they would otherwise be.
    Unit {
        /// The commit that changes it.
        at: usize,
        /// The new unit.
        unit: String,
        /// What every figure is multiplied by from then on.
        factor: f64,
    },
    /// Its direction becomes `direction`.
    Direction {
        /// The commit that changes it.
        at: usize,
        /// The new direction.
        direction: Direction,
    },
    /// Its way of measuring becomes `measure`.
    Measure {
        /// The commit that changes it.
        at: usize,
        /// The new way.
        measure: Measure,
    },
    /// Its command becomes `command`.
    Command {
        /// The commit that changes it.
        at: usize,
        /// The new argv.
        command: Vec<String>,
    },
    /// It leaves the catalog.
    Remove {
        /// The first commit without it.
        at: usize,
    },
    /// Its id becomes `id`.
    Rename {
        /// The first commit with the new id.
        at: usize,
        /// The new id.
        id: String,
    },
    /// It moves to the budgets file `file`.
    Move {
        /// The first commit with it in the new file.
        at: usize,
        /// The new budgets file.
        file: String,
    },
}

/// How a replayed measurement is saved.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayTimes {
    /// With the start and end of the measurement it replays.
    Same,
    /// With fresh times, so nothing tells it is a replay.
    Fresh,
    /// With fresh times, but stating the `measured_at` of the measurement it replays; every
    /// result of the budget states one.
    MeasuredAt,
}

/// A share of commits whose measurement a build cache replays from the commit before.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Replays {
    /// The share of commits, from 0 to 1. A shift's or fix's commit never replays.
    pub share: f64,
    /// How the replays are saved.
    pub times: ReplayTimes,
}

impl Replays {
    /// `share` of commits replayed, saved as `times` says.
    #[must_use]
    pub fn new(share: f64, times: ReplayTimes) -> Self {
        Self { share, times }
    }
}

/// One budget of a [`Scenario`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetScenario {
    /// Its id until a rename.
    pub id: String,
    /// Its budgets file.
    pub file: String,
    /// Its unit until a change.
    pub unit: String,
    /// Its direction until a change.
    pub direction: Direction,
    /// Its way of measuring until a change.
    pub measure: Measure,
    /// Its command until a change.
    pub command: Vec<String>,
    /// Its limit until a change.
    pub threshold: f64,
    /// Its timeout until a change.
    pub timeout_seconds: Option<u64>,
    /// Its level at the start.
    pub mean: f64,
    /// Its noise's deviation, in its unit.
    pub noise_sd: f64,
    /// Its noise's shape.
    pub noise: Shape,
    /// What happens to it.
    pub events: Vec<Event>,
    /// Which measurements a build cache replays.
    pub replays: Option<Replays>,
    /// The share of commits whose measurement fails, from 0 to 1.
    pub failures: f64,
    /// How many samples each measurement states; 0 states none.
    pub samples: usize,
    /// Whether each measurement links to a trace of its own.
    pub link: bool,
    /// Whether commits cause its figure; `false` declares `commit_related: false`.
    pub commit_related: bool,
    /// Its figure at each commit, given rather than drawn, when not empty: `figures[at]` at
    /// commit `at`, the last one past its end, times a changed unit's factor. Its level,
    /// noise and level events then play no part.
    pub figures: Vec<f64>,
    /// Its labels, the same at every commit.
    pub labels: Vec<String>,
}

impl BudgetScenario {
    /// A `reported` budget `id` in `budgets.yaml`, in seconds under `max`, at `mean` with
    /// bell-shaped noise of deviation `noise_sd`, its limit twice its mean, nothing
    /// happening to it.
    #[must_use]
    pub fn new(id: impl Into<String>, mean: f64, noise_sd: f64) -> Self {
        let id = id.into();
        Self {
            command: vec!["node".into(), "measure.js".into(), id.clone()],
            id,
            file: "budgets.yaml".into(),
            unit: "s".into(),
            direction: Direction::Max,
            measure: Measure::Reported,
            threshold: (2.0 * mean).abs().max(1.0),
            timeout_seconds: None,
            mean,
            noise_sd,
            noise: Shape::Bell,
            events: Vec::new(),
            replays: None,
            failures: 0.0,
            samples: 0,
            link: false,
            commit_related: true,
            figures: Vec::new(),
            labels: Vec::new(),
        }
    }

    /// The declaration at commit `at`, or `None` once it is removed.
    fn declared(&self, at: usize) -> Option<(ListedBudget, f64)> {
        let mut budget = ListedBudget {
            id: self.id.clone(),
            file: self.file.clone(),
            description: Some(format!("{} as generated", self.id)),
            labels: self.labels.clone(),
            measure: self.measure,
            command: self.command.clone(),
            unit: self.unit.clone(),
            direction: self.direction,
            threshold: self.threshold,
            timeout_seconds: self.timeout_seconds,
        };
        let mut factor = 1.0;
        for event in &self.events {
            match event {
                Event::Remove { at: from } if *from <= at => return None,
                Event::Limit {
                    at: from,
                    threshold,
                } if *from <= at => budget.threshold = *threshold,
                Event::Timeout { at: from, seconds } if *from <= at => {
                    budget.timeout_seconds = *seconds;
                }
                Event::Unit {
                    at: from,
                    unit,
                    factor: by,
                } if *from <= at => {
                    budget.unit.clone_from(unit);
                    factor = *by;
                }
                Event::Direction {
                    at: from,
                    direction,
                } if *from <= at => budget.direction = *direction,
                Event::Measure { at: from, measure } if *from <= at => budget.measure = *measure,
                Event::Command { at: from, command } if *from <= at => {
                    budget.command.clone_from(command);
                }
                Event::Rename { at: from, id } if *from <= at => budget.id.clone_from(id),
                Event::Move { at: from, file } if *from <= at => budget.file.clone_from(file),
                _ => {}
            }
        }
        Some((budget, factor))
    }

    /// The intended level at commit `at`, before noise, in multiples of noise from the mean.
    fn offset(&self, at: usize) -> f64 {
        let fixed = self
            .events
            .iter()
            .filter_map(|event| match event {
                Event::Fix { at: from } if *from <= at => Some(*from),
                _ => None,
            })
            .max();
        let after_fix = |from: usize| fixed.is_none_or(|fix| from > fix);
        self.events
            .iter()
            .map(|event| match event {
                Event::Shift { at: from, by } if *from <= at && after_fix(*from) => *by,
                Event::Gradual { from, commits, by } if *from <= at && after_fix(*from) => {
                    let done = (at - from + 1).min(*commits);
                    by * ratio(done, (*commits).max(1))
                }
                _ => 0.0,
            })
            .sum()
    }

    /// Whether commit `at` moves its level, so a build cache cannot replay it.
    fn moves_at(&self, at: usize) -> bool {
        self.events.iter().any(|event| match event {
            Event::Shift { at: from, .. } | Event::Fix { at: from } => *from == at,
            Event::Gradual { from, commits, .. } => (*from..from + commits).contains(&at),
            _ => false,
        })
    }

    fn event_commits(&self) -> impl Iterator<Item = usize> + '_ {
        self.events.iter().map(|event| match event {
            Event::Shift { at, .. }
            | Event::Fix { at }
            | Event::Limit { at, .. }
            | Event::Timeout { at, .. }
            | Event::Unit { at, .. }
            | Event::Direction { at, .. }
            | Event::Measure { at, .. }
            | Event::Command { at, .. }
            | Event::Remove { at }
            | Event::Rename { at, .. }
            | Event::Move { at, .. } => *at,
            Event::Gradual { from, .. } => *from,
        })
    }
}

fn ratio(part: usize, whole: usize) -> f64 {
    f64::from(u32::try_from(part).unwrap_or(u32::MAX))
        / f64::from(u32::try_from(whole).unwrap_or(u32::MAX))
}

/// A repository's base branch and its budgets.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct Scenario {
    /// What every random draw follows from.
    pub seed: u64,
    /// The repository every run states.
    pub repository: String,
    /// The base branch every run states.
    pub base_ref: String,
    /// How many commits the branch has.
    pub commits: usize,
    /// Its budgets.
    pub budgets: Vec<BudgetScenario>,
    /// Commits with no saved run.
    pub unmeasured: BTreeSet<usize>,
    /// The share of other commits with no saved run, from 0 to 1; never a commit an event
    /// names.
    pub gaps: f64,
}

impl Scenario {
    /// `commits` commits of `owner/repo`'s `main`, every one measured, with no budgets yet.
    #[must_use]
    pub fn new(seed: u64, commits: usize) -> Self {
        Self {
            seed,
            repository: "owner/repo".into(),
            base_ref: "main".into(),
            commits,
            budgets: Vec::new(),
            unmeasured: BTreeSet::new(),
            gaps: 0.0,
        }
    }

    /// The history this scenario gives.
    #[must_use]
    pub fn generate(&self) -> Generated {
        let measured = self.measured_commits();
        let runs: Vec<MeasuredRun> = self.stream().collect();
        Generated {
            base: self.base(),
            runs,
            measured,
        }
    }

    /// Its base branch, commits newest first, as [`Scenario::generate`] gives it.
    #[must_use]
    pub fn base(&self) -> Base {
        let mut newest_first = self.branch();
        newest_first.reverse();
        Base::new(self.repository.clone(), self.base_ref.clone(), newest_first)
    }

    /// Its runs one at a time, oldest first, the same as [`Scenario::generate`]'s, so that a
    /// history too large to hold whole can still be built.
    #[must_use]
    pub fn stream(&self) -> Runs<'_> {
        Runs {
            scenario: self,
            commits: self.branch(),
            measured: self.measured_commits().into_iter().collect(),
            streams: (0..self.budgets.len())
                .map(|index| Streams::new(self.seed, index))
                .collect(),
            last: vec![None; self.budgets.len()],
            at: 0,
        }
    }

    /// The branch's commits, oldest first.
    fn branch(&self) -> Vec<Commit> {
        let mut naming = Random(self.seed ^ 0x5EED_0FC0_3317);
        let start: DateTime<Utc> = DateTime::from_timestamp(1_767_225_600, 0).unwrap_or_default();
        (0..self.commits)
            .map(|at| {
                let sha = format!(
                    "{:016x}{:016x}{:08x}",
                    naming.next_bits(),
                    naming.next_bits(),
                    naming.next_bits() >> 32
                );
                let mut commit = Commit::new(
                    sha.clone(),
                    format!("commit {at}"),
                    "Generated Author",
                    start + Duration::hours(i64::try_from(at).unwrap_or(0)),
                );
                commit.url = Some(format!(
                    "https://example.test/{}/commit/{sha}",
                    self.repository
                ));
                commit
            })
            .collect()
    }

    /// The commits with a saved run: every one but those `unmeasured` names and the random
    /// `gaps`, which never fall on a commit an event names, so that each event is saved.
    fn measured_commits(&self) -> Vec<usize> {
        let named: BTreeSet<usize> = self
            .budgets
            .iter()
            .flat_map(BudgetScenario::event_commits)
            .collect();
        let mut gaps = Random(self.seed ^ 0x6A95);
        (0..self.commits)
            .filter(|at| {
                let gap = gaps.unit() < self.gaps && !named.contains(at);
                !gap && !self.unmeasured.contains(at)
            })
            .collect()
    }

    /// Budget `budget`'s declaration, result and extras at measured commit `at`; `None`
    /// once it is removed. `last` is its last saved measurement, which a replay copies.
    fn measure(
        &self,
        budget: &BudgetScenario,
        index: usize,
        at: usize,
        commit: &Commit,
        draws: &Draws,
        last: &mut Option<Saved>,
    ) -> Option<Taken> {
        let (declared, factor) = budget.declared(at)?;
        // A result starts inside its run, which completes half an hour after its commit,
        // however many budgets measure before it.
        let started = commit.committed_at
            + Duration::minutes(10)
            + Duration::seconds(10 * i64::try_from(index % 100).unwrap_or(0));
        let level = budget.mean + budget.noise_sd * (budget.offset(at) + draws.noise);
        let given = budget.figures.get(at).or(budget.figures.last()).copied();
        let mut fresh = Saved {
            value: given.unwrap_or(level) * factor,
            started_at: started,
            ended_at: started + Duration::seconds(5),
            measured_at: None,
        };
        let times = budget.replays.map(|replays| replays.times);
        if times == Some(ReplayTimes::MeasuredAt) {
            fresh.measured_at = Some(fresh.ended_at);
        }
        let replays = budget
            .replays
            .is_some_and(|replays| draws.replay < replays.share && !budget.moves_at(at));
        let saved = match (replays, last.as_ref(), times) {
            (true, Some(before), Some(ReplayTimes::Same)) => before.clone(),
            (true, Some(before), Some(ReplayTimes::Fresh)) => Saved {
                value: before.value,
                ..fresh
            },
            (true, Some(before), Some(ReplayTimes::MeasuredAt)) => Saved {
                value: before.value,
                measured_at: before.measured_at,
                ..fresh
            },
            _ => fresh,
        };
        let failed = draws.failure < budget.failures && !budget.moves_at(at);
        let result = result(&declared, (!failed).then_some(&saved));
        let mut extras = Extras::default();
        if !failed {
            extras.measured_at = saved.measured_at;
            extras.samples = draws
                .samples
                .iter()
                .map(|z| saved.value + 0.1 * budget.noise_sd * z)
                .collect();
            if budget.link {
                extras.link = Link::new(
                    format!(
                        "https://example.test/{}/trace/{}/{}",
                        self.repository, commit.sha, declared.id
                    ),
                    "trace",
                )
                .ok();
            }
            *last = Some(saved);
        }
        let budget_extras = BudgetExtras {
            commit_related: budget.commit_related,
            ..BudgetExtras::default()
        };
        Some((declared, result, extras, budget_extras))
    }

    /// Saved as attempt 2 and completed half an hour after its commit, so that an earlier
    /// attempt or a later completion of the same commit can be made beside it.
    fn run(&self, at: usize, commit: &Commit, taken: Vec<Taken>) -> MeasuredRun {
        let mut catalog = Vec::with_capacity(taken.len());
        let mut results = Vec::with_capacity(taken.len());
        let mut extras = Vec::with_capacity(taken.len());
        for (budget, result, extra, budget_extras) in taken {
            extras.push((budget.file.clone(), budget.id.clone(), extra, budget_extras));
            catalog.push(budget);
            results.push(result);
        }
        let mut run = MeasuredRun::new(BudgetRun {
            schema_version: 1,
            repository: self.repository.clone(),
            head_sha: commit.sha.clone(),
            base_ref: self.base_ref.clone(),
            run_id: format!("{}", 1_000_000 + at),
            run_url: format!(
                "https://example.test/{}/runs/{}",
                self.repository,
                1_000_000 + at
            ),
            attempt: 2,
            completed_at: (commit.committed_at + Duration::minutes(30)).to_rfc3339(),
            catalog,
            results: CheckReport {
                schema_version: 1,
                results,
            },
            unavailable: Vec::new(),
            enforcement_exclude_labels: Vec::new(),
            result_notes: Vec::new(),
        });
        for (file, id, extra, budget_extras) in extras {
            run.set_extras(&file, &id, extra);
            run.set_budget_extras(&file, &id, budget_extras);
        }
        run
    }
}

/// A scenario's runs, one at a time, oldest first.
#[derive(Debug)]
pub struct Runs<'a> {
    scenario: &'a Scenario,
    commits: Vec<Commit>,
    measured: BTreeSet<usize>,
    streams: Vec<Streams>,
    last: Vec<Option<Saved>>,
    at: usize,
}

impl Iterator for Runs<'_> {
    type Item = MeasuredRun;

    fn next(&mut self) -> Option<MeasuredRun> {
        while self.at < self.commits.len() {
            let at = self.at;
            self.at += 1;
            let commit = &self.commits[at];
            let is_measured = self.measured.contains(&at);
            let mut taken = Vec::new();
            for (index, budget) in self.scenario.budgets.iter().enumerate() {
                // Every draw happens at every commit, so no event or gap moves another's.
                let draws = self.streams[index].draw(budget);
                if is_measured {
                    taken.extend(self.scenario.measure(
                        budget,
                        index,
                        at,
                        commit,
                        &draws,
                        &mut self.last[index],
                    ));
                }
            }
            if is_measured {
                return Some(self.scenario.run(at, commit, taken));
            }
        }
        None
    }
}

/// The history `saved` gives a reader that holds every run one by one, however many, with
/// no carried history: what a compact history's reader is held to.
#[must_use]
pub fn analyse_every_run(base: &Base, saved: &SavedRuns, settings: &AnalysisSettings) -> History {
    crate::history::analyse_holding(base, saved, None, settings, usize::MAX)
}

/// One budget's declaration, result, result extras and budget extras at one commit.
type Taken = (ListedBudget, CheckResult, Extras, BudgetExtras);

/// One budget's draws at one commit.
struct Draws {
    noise: f64,
    replay: f64,
    failure: f64,
    samples: Vec<f64>,
}

/// Each budget's own random streams, one per kind of draw.
#[derive(Debug)]
struct Streams {
    noise: Random,
    replay: Random,
    failure: Random,
    samples: Random,
}

impl Streams {
    fn new(seed: u64, index: usize) -> Self {
        let budget = u64::try_from(index)
            .unwrap_or(0)
            .wrapping_mul(0xA24B_AED4_963E_E407);
        let stream = |kind: u64| Random(seed ^ budget ^ kind.wrapping_mul(0x9FB2_1C65_1E98_DF25));
        Self {
            noise: stream(1),
            replay: stream(2),
            failure: stream(3),
            samples: stream(4),
        }
    }

    fn draw(&mut self, budget: &BudgetScenario) -> Draws {
        Draws {
            noise: budget.noise.draw(&mut self.noise),
            replay: self.replay.unit(),
            failure: self.failure.unit(),
            samples: (0..budget.samples).map(|_| self.samples.normal()).collect(),
        }
    }
}

/// One saved measurement, which a replay copies.
#[derive(Debug, Clone)]
struct Saved {
    value: f64,
    started_at: DateTime<Utc>,
    ended_at: DateTime<Utc>,
    measured_at: Option<DateTime<Utc>>,
}

fn result(budget: &ListedBudget, saved: Option<&Saved>) -> CheckResult {
    let started = saved.map_or_else(DateTime::default, |saved| saved.started_at);
    let mut result = CheckResult {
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
        error: Some("the command exited with status 1".into()),
        started_at: started,
        ended_at: saved.map_or(started, |saved| saved.ended_at),
        host: Host {
            load1: None,
            cpus: 1,
            mem_available_mib: None,
            conditions: BTreeMap::new(),
        },
    };
    if let Some(saved) = saved {
        let (verdict, headroom, percent) = judge(budget.direction, budget.threshold, saved.value);
        result.verdict = verdict;
        result.actual = Some(saved.value);
        result.headroom = Some(headroom);
        result.headroom_percent = percent;
        result.error = None;
    }
    result
}

/// A saved run that must be left out of a history.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Invalid {
    /// Text that is not a saved run.
    Unparseable,
    /// A run whose first verdict contradicts its value.
    ContradictedVerdict,
    /// A run whose first value is a number too large to be finite.
    TooLarge,
    /// A run of another repository.
    OtherRepository,
    /// A run of another base branch.
    OtherBase,
    /// A pull request's run, whose commit never reached the base branch.
    PullRequest,
    /// An earlier attempt at a commit already held (attempt 1 of 2), completed later, with
    /// other values.
    EarlierAttempt,
}

/// A generated history: its base branch and one saved run per measured commit.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct Generated {
    /// The base branch, its commits newest first.
    pub base: Base,
    /// One run per measured commit, oldest first.
    pub runs: Vec<MeasuredRun>,
    /// The commit, counted from 0 the oldest, each run measured.
    pub measured: Vec<usize>,
}

impl Generated {
    /// Commit `at`, counted from 0, the oldest.
    ///
    /// # Panics
    /// When the branch has no commit `at`.
    #[must_use]
    pub fn commit(&self, at: usize) -> &Commit {
        let count = self.base.commits.len();
        &self.base.commits[count - 1 - at]
    }

    /// The run of commit `at`, when it was measured.
    #[must_use]
    pub fn run_at(&self, at: usize) -> Option<&MeasuredRun> {
        self.measured
            .iter()
            .position(|measured| *measured == at)
            .map(|index| &self.runs[index])
    }

    /// Every run, each added by the name `run <commit>`.
    #[must_use]
    pub fn saved(&self) -> SavedRuns {
        let mut saved = SavedRuns::new();
        for (run, at) in self.runs.iter().zip(&self.measured) {
            saved.add(format!("run {at}"), run.clone());
        }
        saved
    }

    /// The compact history CI saves at the newest measured commit: every run packed, the
    /// newest [`PACK_RUNS`](crate::history::PACK_RUNS) one by one.
    ///
    /// # Errors
    /// When the runs cannot be packed, as [`pack_append`] says.
    pub fn pack(&self) -> Result<Vec<u8>, PackError> {
        let mut oldest_first = self.base.commits.clone();
        oldest_first.reverse();
        let packed = pack_append(None, &self.runs, &oldest_first)?;
        serde_json::to_vec(&packed.history).map_err(|error| PackError {
            reason: error.to_string(),
        })
    }

    /// Fill `directory`, a host cache directory, as a provider would have filled it with
    /// this history: one compact history entry, [`Generated::pack`], saved at the newest
    /// measured commit of the base branch and listed under the default artifact, with its
    /// derived file. A program reading that directory then holds what one filled through a
    /// provider from the same history holds, and asks the provider nothing.
    ///
    /// # Errors
    /// When the runs cannot be packed or the directory cannot be written.
    pub fn write_cache(&self, directory: &Path) -> Result<(), String> {
        let provider = self.filled(&[])?;
        let store = Store::new(provider, HostCache::new(directory));
        refresh(&store, &[self.unit()]).map_err(|error| error.reason)?;
        Ok(())
    }

    /// A store over a cache held in memory whose provider has saved this history as
    /// [`Generated::write_cache`] says, and each of `changes` as a change's result, under
    /// the default results artifact, of branch `change-<n>` for the `n`th. Nothing is
    /// fetched until a question asks; the cache is then filled as a provider would fill it.
    ///
    /// # Errors
    /// When the runs cannot be packed.
    pub fn store(&self, changes: &[MeasuredRun]) -> Result<Store, String> {
        self.store_in(changes, InMemory::default())
    }

    /// [`Generated::store`] over `cache`, so that a test can read and damage what the
    /// questions leave in it.
    ///
    /// # Errors
    /// When the runs cannot be packed.
    pub fn store_in(
        &self,
        changes: &[MeasuredRun],
        cache: impl Cache + 'static,
    ) -> Result<Store, String> {
        Ok(Store::new(self.filled(changes)?, cache))
    }

    /// Its repository's base branch, as a question names it.
    #[must_use]
    pub fn unit(&self) -> Unit {
        Unit::new(self.base.repository.clone()).on(self.base.base_ref.clone())
    }

    fn filled(&self, changes: &[MeasuredRun]) -> Result<Filled, String> {
        let pack = self.pack().map_err(|error| error.reason)?;
        let newest = self
            .measured
            .last()
            .map(|at| self.commit(*at).clone())
            .ok_or("the history has no measured commit")?;
        let entry = ListedEntry::new(
            format!("generated-{}", newest.sha),
            self.base.base_ref.clone(),
            newest.sha.clone(),
            newest.committed_at + Duration::minutes(30),
        );
        let results = changes
            .iter()
            .enumerate()
            .map(|(index, run)| {
                let listed = ListedEntry::new(
                    format!("result-{index}"),
                    format!("change-{index}"),
                    run.run.head_sha.clone(),
                    newest.committed_at + Duration::minutes(40),
                );
                (listed, serde_json::to_vec(run).unwrap_or_default())
            })
            .collect();
        Ok(Filled {
            entry,
            pack,
            results,
        })
    }

    /// Each run as the JSON document a host saves, by the name `run <commit>.json`.
    #[must_use]
    pub fn documents(&self) -> Vec<(String, Vec<u8>)> {
        self.runs
            .iter()
            .zip(&self.measured)
            .map(|(run, at)| {
                (
                    format!("run {at}.json"),
                    serde_json::to_vec(run).unwrap_or_default(),
                )
            })
            .collect()
    }

    /// A saved document that a history must leave out, made from the run of commit `at`.
    ///
    /// # Panics
    /// When commit `at` was not measured.
    #[must_use]
    pub fn invalid(&self, kind: Invalid, at: usize) -> Vec<u8> {
        let Some(run) = self.run_at(at) else {
            panic!("commit {at} has no run to make an invalid one from");
        };
        let mut run = run.clone();
        match kind {
            Invalid::Unparseable => return b"{\"schema_version\": 1, \"repository\": ".to_vec(),
            Invalid::ContradictedVerdict => {
                let result = &mut run.run.results.results[0];
                result.verdict = match result.verdict {
                    Verdict::Within => Verdict::Over,
                    _ => Verdict::Within,
                };
            }
            Invalid::TooLarge => {
                run.run.results.results[0].actual = Some(123_456_789.0);
                let text = serde_json::to_string(&run).unwrap_or_default();
                return text.replacen("123456789.0", "1e999", 1).into_bytes();
            }
            Invalid::OtherRepository => run.run.repository = "someone/else".into(),
            Invalid::OtherBase => run.run.base_ref = "release".into(),
            Invalid::PullRequest => {
                run.run.head_sha = format!("{}-pull-request", run.run.head_sha);
                run.run.run_id = format!("{}-pull-request", run.run.run_id);
            }
            Invalid::EarlierAttempt => {
                run.run.attempt = 1;
                run.run.completed_at = "2099-01-01T00:00:00+00:00".into();
                for result in &mut run.run.results.results {
                    if let Some(actual) = result.actual {
                        let moved = actual * 3.0 + 1.0;
                        let (verdict, headroom, percent) =
                            judge(result.direction, result.threshold, moved);
                        result.actual = Some(moved);
                        result.verdict = verdict;
                        result.headroom = Some(headroom);
                        result.headroom_percent = percent;
                    }
                }
            }
        }
        serde_json::to_vec(&run).unwrap_or_default()
    }
}

/// The provider [`Generated::write_cache`] fills a cache from: one compact history entry,
/// and the results [`Generated::store`] was given, at no cost.
struct Filled {
    entry: ListedEntry,
    pack: Vec<u8>,
    results: Vec<(ListedEntry, Vec<u8>)>,
}

impl Provider for Filled {
    fn workspace(&self, _: &Path) -> Result<Workspace, ProviderError> {
        Err(ProviderError::new("a generated history has no checkout"))
    }

    fn entries(&self, query: &EntriesQuery) -> Result<Listing, ProviderError> {
        let entries = match query.artifact.as_str() {
            DEFAULT_HISTORY_ARTIFACT => vec![self.entry.clone()],
            DEFAULT_RESULTS_ARTIFACT => self
                .results
                .iter()
                .rev()
                .map(|(entry, _)| entry.clone())
                .collect(),
            _ => Vec::new(),
        };
        Ok(Listing::new(entries, true, None, Cost::default()))
    }

    fn entry(&self, _: &str, key: &str, output: &Path) -> Result<Downloaded, ProviderError> {
        let (name, bytes) = if key == self.entry.key {
            (PACK_FILE, &self.pack)
        } else {
            let (_, bytes) = self
                .results
                .iter()
                .find(|(entry, _)| entry.key == key)
                .ok_or_else(|| ProviderError::new(format!("no entry {key}")))?;
            (RUN_FILE, bytes)
        };
        std::fs::write(output.join(name), bytes)
            .map_err(|error| ProviderError::new(error.to_string()))?;
        Ok(Downloaded::new(vec![name.into()], Cost::default()))
    }

    fn commits(&self, _: &CommitsQuery) -> Result<CommitListing, ProviderError> {
        Ok(CommitListing::new(Vec::new(), true, Cost::default()))
    }
}

/// The most repositories a question asked across several reads and analyses at once.
pub const UNITS_AT_ONCE: usize = crate::history::query::UNITS_AT_ONCE;

/// A store over a cache held in memory whose provider has saved each of `histories` under
/// its own repository, as [`Generated::store`] saves one with no change's result: a history
/// of several repositories, each asked about by its [`Generated::unit`].
///
/// # Errors
/// When the runs of one cannot be packed.
pub fn store_of(histories: &[Generated]) -> Result<Store, String> {
    Ok(Store::new(provider_of(histories)?, InMemory::default()))
}

/// The provider [`store_of`] reads through.
pub(crate) fn provider_of(histories: &[Generated]) -> Result<impl Provider + use<>, String> {
    let mut filled = std::collections::HashMap::new();
    for history in histories {
        filled.insert(history.base.repository.clone(), history.filled(&[])?);
    }
    Ok(Several(filled))
}

/// The providers of several generated histories, each answering for its own repository.
struct Several(std::collections::HashMap<String, Filled>);

impl Several {
    fn of(&self, repository: &str) -> Result<&Filled, ProviderError> {
        self.0
            .get(repository)
            .ok_or_else(|| ProviderError::new(format!("no repository {repository}")))
    }
}

impl Provider for Several {
    fn workspace(&self, _: &Path) -> Result<Workspace, ProviderError> {
        Err(ProviderError::new("a generated history has no checkout"))
    }

    fn entries(&self, query: &EntriesQuery) -> Result<Listing, ProviderError> {
        self.of(&query.repository)?.entries(query)
    }

    fn entry(
        &self,
        repository: &str,
        key: &str,
        output: &Path,
    ) -> Result<Downloaded, ProviderError> {
        self.of(repository)?.entry(repository, key, output)
    }

    fn commits(&self, query: &CommitsQuery) -> Result<CommitListing, ProviderError> {
        self.of(&query.repository)?.commits(query)
    }
}

/// A cache held in memory, which offers no claims.
#[derive(Default)]
pub(crate) struct InMemory(std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>);

impl Cache for InMemory {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, CacheError> {
        Ok(self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(key)
            .cloned())
    }

    fn put(&self, key: &str, value: &[u8]) -> Result<(), CacheError> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.to_owned(), value.to_vec());
        Ok(())
    }
}

/// Derived file `bytes` of the host cache written as a release before this one wrote it,
/// `pack` the compact history it was built from, for a test to see it read as it was and
/// written again; `None` for bytes that are not a derived file this release writes, or a
/// `pack` that is no compact history.
#[must_use]
pub fn derived_in_layout_before(bytes: &[u8], pack: &[u8]) -> Option<Vec<u8>> {
    crate::history::derived_in_layout_before(bytes, pack)
}

/// A derived file of the host cache as JSON, its readings among the rest, for a test to
/// damage and write back with [`derived_from_view`]; `None` for bytes that are not one.
#[must_use]
pub fn derived_view(bytes: &[u8]) -> Option<serde_json::Value> {
    crate::history::derived_view(bytes)
}

/// The bytes of the derived file `view` describes, written whatever it holds, so a test
/// can see a damaged one read as none; `None` for a view not of its shape.
#[must_use]
pub fn derived_from_view(view: &serde_json::Value) -> Option<Vec<u8>> {
    crate::history::derived_from_view(view)
}

/// [`history::fold`](crate::history::fold), each push's file shrunk toward `limit` bytes as
/// [`pack_append_shrinking_toward`](crate::history::pack_append_shrinking_toward) shrinks it:
/// what folding gives where every push wrote toward that limit, for tests that cannot write
/// files of [`PACK_LIMIT_BYTES`](crate::history::PACK_LIMIT_BYTES).
///
/// # Errors
/// As [`history::fold`](crate::history::fold).
pub fn fold_shrinking_toward(
    checkpoint: Option<&crate::history::HistoryPack>,
    updates: &[crate::history::Update],
    commits: &[Commit],
    limit: usize,
) -> Result<crate::history::Folded, PackError> {
    crate::history::checkpoint::fold_shrinking_toward(checkpoint, updates, commits, limit)
}
