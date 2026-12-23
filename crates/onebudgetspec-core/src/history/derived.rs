//! What the cache holds of one repository, worked out once from its fetched entries: each
//! budget's readings in every run held, what it measured at each, and what the compact file
//! carried and counted as left out. [`Held`] is that, and the derived file a cache keeps per
//! repository is it written down, so that a query reads one file instead of parsing every
//! entry. It holds no analysis, so a changed setting needs no rebuild, and it never changes
//! an answer: [`Held::analyse`] gives what [`analyse`](super::analyse) gives over the entries
//! it was built from.

use std::borrow::Cow;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::pack::{CarriedPart, Dropped};
use super::rows::{BudgetRow, budget_row};
use super::{
    AnalysisSettings, Base, BudgetHistory, CarriedCounts, Commit, HISTORY_COMMITS, History,
    HistoryPack, Judge, Judged, ListingIncomplete, Newest, PastFoldLimit, Reach, Read, Reading,
    Rejected, SampleRange, SavedRuns, Taken, Unavailable, Window, judge_each_by, readings, replays,
    same_measurement, window,
};
use crate::ListedBudget;
use crate::comparison::validate_run;
use crate::measured::SavedAnalysis;
use crate::measured::{BudgetExtras, Link, MeasuredRun};

mod file;

pub(super) use file::Opened;
#[cfg(any(test, feature = "testing"))]
pub(crate) use file::{derived_from_view, derived_in_layout_before, derived_view};

/// What the cache holds of one repository's base branch.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct Held {
    /// The base branch, its commits newest first.
    pub base: Base,
    /// Whether every run could be analysed, or only the newest 20-commit file.
    pub reach: Reach,
    /// Every budget a held run catalogs, by file then id.
    pub budgets: Vec<HeldBudget>,
    /// The saved runs left out because they did not parse or were not valid.
    pub rejected: Vec<Rejected>,
    /// What the compact history left out for size, when it left out anything.
    pub dropped: Option<Dropped>,
    /// The newest run held: its id, and the `analysis` its project file stated, which is
    /// the repository's own settings wherever its history is read.
    pub newest: Option<NewestRun>,
    /// The base position of each run held, oldest first.
    positions: Vec<usize>,
    /// Where each run held shows its results, as `positions`.
    run_urls: Vec<Option<String>>,
    /// The compact history the analysis starts from, without its runs or any budget's
    /// carried history, which each budget holds apart.
    pack: Option<HistoryPack>,
    /// The carried histories of budgets no run held reads, by file then id: what a current
    /// result declaring one of them is judged with.
    carried_only: Vec<CarriedPart>,
    /// The derived file its budgets are read from one at a time, when they were not read
    /// whole into `budgets`, which is then empty.
    records: Option<file::Lazy>,
    /// Why its history is unavailable, when it is: it then holds nothing.
    // llmlint: ignore[invalid_states_unrepresentable] `base`, `budgets` and `newest` stay the public fields earlier releases read; the cause is private, set only by `Held::unavailable` over an empty base and no runs, and every question asks `why_unavailable` before it reads a budget, so a caller filling an unavailable `Held` changes no answer.
    unavailable: Option<Unavailable>,
}

// llmlint: ignore-block[invalid_states_unrepresentable] `run_id` is the id a provider gave the run, opaque to this library; a saved run with a blank one is refused before it enters the cache, and a derived file naming a blank one is damaged and rebuilt (`runs_hold_together`).
/// The newest run a repository's history holds, which states its own settings.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewestRun {
    /// The `run_id` its saved result states.
    pub run_id: String,
    /// What its project file stated of `analysis`; `None` when it stated none.
    pub analysis: Option<SavedAnalysis>,
}
// llmlint: ignore-end[invalid_states_unrepresentable]

/// One budget's readings in the runs held.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct HeldBudget {
    /// Its budgets file.
    pub file: String,
    /// Its id.
    pub id: String,
    /// What the compact history carried of it from before its runs, and counted as left
    /// out; `None` when it carried nothing of it.
    pub carried: Option<CarriedCounts>,
    /// Each distinct declaration it was measured under, oldest first.
    versions: Vec<(ListedBudget, BudgetExtras)>,
    /// Its reading in every run held that catalogs it, oldest first.
    reads: Vec<HeldRead>,
    /// What the compact history carried of it from before its runs.
    part: Option<CarriedPart>,
}

#[derive(Debug, Clone, PartialEq)]
struct HeldRead {
    position: usize,
    version: usize,
    reading: Result<f64, String>,
    measured_at: Option<DateTime<Utc>>,
    started_at: Option<DateTime<Utc>>,
    ended_at: Option<DateTime<Utc>>,
    /// Its link and samples, held apart since most readings state neither: a repository's
    /// every reading is held at once.
    stated: Option<Box<Stated>>,
}

/// A reading's link and samples, when it states any.
#[derive(Debug, Clone, PartialEq)]
struct Stated {
    link: Option<Link>,
    samples: Option<SampleRange>,
    sample_values: Vec<f64>,
}

impl Stated {
    fn held(
        link: Option<Link>,
        samples: Option<SampleRange>,
        sample_values: Vec<f64>,
    ) -> Option<Box<Self>> {
        (link.is_some() || samples.is_some() || !sample_values.is_empty()).then(|| {
            Box::new(Self {
                link,
                samples,
                sample_values,
            })
        })
    }
}

impl HeldRead {
    fn taken(&self) -> Taken {
        Taken {
            reading: self.reading.clone(),
            measured_at: self.measured_at,
            started_at: self.started_at,
            ended_at: self.ended_at,
            link: self.link().cloned(),
            samples: self.samples(),
            sample_values: self.sample_values().to_vec(),
        }
    }

    fn link(&self) -> Option<&Link> {
        self.stated.as_ref().and_then(|stated| stated.link.as_ref())
    }

    fn samples(&self) -> Option<SampleRange> {
        self.stated.as_ref().and_then(|stated| stated.samples)
    }

    fn sample_values(&self) -> &[f64] {
        self.stated
            .as_ref()
            .map_or(&[], |stated| stated.sample_values.as_slice())
    }
}

/// One distinct measurement of a budget, at the first commit that held it.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct Measurement {
    /// The commit whose run first held it.
    pub commit: Commit,
    /// The value and its time, or why there is none.
    pub reading: Reading,
    /// How many later commits replayed it from a build cache.
    pub replays: u32,
    /// The range of its samples, when it states any.
    pub samples: Option<SampleRange>,
    /// The budget's limit then.
    pub limit: f64,
    /// What it measured: the declaration it was taken under.
    pub measured_as: ListedBudget,
}

impl HeldBudget {
    /// Each distinct declaration it was measured under, oldest first.
    #[must_use]
    pub fn declarations(&self) -> Vec<&ListedBudget> {
        self.versions.iter().map(|(budget, _)| budget).collect()
    }
}

impl Held {
    /// What `saved` holds of `base`, analysed as [`analyse`](super::analyse) would with no
    /// current run.
    #[must_use]
    pub(super) fn from_runs(base: Base, saved: &SavedRuns) -> Self {
        let mut rejected = Vec::new();
        let windowed = window(&base, saved, None, HISTORY_COMMITS, &mut rejected);
        let positions: Vec<usize> = windowed
            .runs
            .iter()
            .map(|(position, _)| *position)
            .collect();
        let run_urls: Vec<Option<String>> = windowed
            .runs
            .iter()
            .map(|(_, run)| Some(run.run.run_url.clone()).filter(|url| !url.is_empty()))
            .collect();
        let newest = windowed.runs.last().map(|(_, run)| NewestRun {
            run_id: run.run.run_id.clone(),
            analysis: run.analysis.clone(),
        });
        let pack = windowed.pack.as_deref();
        let mut parts = pack.map(HistoryPack::carried_parts).unwrap_or_default();
        let budgets = readings(&windowed.runs)
            .into_iter()
            .map(|((file, id), reads)| {
                let mut versions: Vec<(ListedBudget, BudgetExtras)> = Vec::new();
                let reads = reads
                    .into_iter()
                    .map(|read| {
                        let same = versions.last().is_some_and(|(budget, extras)| {
                            budget == read.budget && *extras == *read.extras
                        });
                        if !same {
                            versions.push((read.budget.clone(), read.extras.clone().into_owned()));
                        }
                        HeldRead {
                            position: read.position,
                            version: versions.len() - 1,
                            reading: read.taken.reading,
                            measured_at: read.taken.measured_at,
                            started_at: read.taken.started_at,
                            ended_at: read.taken.ended_at,
                            stated: Stated::held(
                                read.taken.link,
                                read.taken.samples,
                                read.taken.sample_values,
                            ),
                        }
                    })
                    .collect();
                let part = parts.remove(&(file.to_owned(), id.to_owned()));
                HeldBudget {
                    file: file.to_owned(),
                    id: id.to_owned(),
                    carried: part.as_ref().map(CarriedPart::counts),
                    versions,
                    reads,
                    part,
                }
            })
            .collect();
        Self {
            reach: windowed.reach,
            dropped: pack.and_then(HistoryPack::dropped),
            base,
            budgets,
            rejected,
            newest,
            positions,
            run_urls,
            pack: pack.map(HistoryPack::shell),
            carried_only: parts.into_values().collect(),
            records: None,
            unavailable: None,
        }
    }

    /// A unit's history that is unavailable for `why`: it holds nothing of `base_ref`'s.
    pub(super) fn unavailable(repository: &str, base_ref: &str, why: Unavailable) -> Self {
        let mut held = Self::from_runs(
            Base::new(repository, base_ref, Vec::new()),
            &SavedRuns::new(),
        );
        held.unavailable = Some(why);
        held
    }

    pub(crate) fn why_unavailable(&self) -> Option<&Unavailable> {
        self.unavailable.as_ref()
    }

    /// More updates follow its newest checkpoint than the reader folds, when they do: it then
    /// holds nothing.
    #[must_use]
    pub fn past_fold_limit(&self) -> Option<&PastFoldLimit> {
        match &self.unavailable {
            Some(Unavailable::PastFoldLimit(past)) => Some(past),
            _ => None,
        }
    }

    /// Its listing of base pushes stopped short, when it did: it then holds nothing.
    #[must_use]
    pub fn listing_incomplete(&self) -> Option<&ListingIncomplete> {
        match &self.unavailable {
            Some(Unavailable::ListingIncomplete(incomplete)) => Some(incomplete),
            _ => None,
        }
    }

    /// Where the run held of commit `sha` shows its results, when it says.
    #[must_use]
    pub fn run_url(&self, sha: &str) -> Option<&str> {
        let position = self
            .base
            .commits
            .iter()
            .position(|commit| commit.sha == sha)?;
        // Positions fall, oldest run first.
        self.positions
            .binary_search_by(|held| position.cmp(held))
            .ok()
            .and_then(|index| self.run_urls.get(index))
            .and_then(Option::as_deref)
    }

    /// The commits of the runs held, oldest first.
    #[must_use]
    pub fn commits(&self) -> Vec<&Commit> {
        self.positions
            .iter()
            .filter_map(|position| self.base.commits.get(*position))
            .collect()
    }

    /// Budget `id` of `file`, of a history read whole, as [`held`](super::held) gives it.
    #[must_use]
    pub fn budget(&self, file: &str, id: &str) -> Option<&HeldBudget> {
        self.budgets
            .iter()
            .find(|budget| budget.file == file && budget.id == id)
    }

    /// `budget`'s distinct measurements, oldest first, each with how many later commits
    /// replayed it; a failed or missing reading is one of its own.
    #[must_use]
    pub fn measurements(&self, budget: &HeldBudget) -> Vec<Measurement> {
        let mut measurements: Vec<Measurement> = Vec::new();
        let mut before: Option<Taken> = None;
        for read in &budget.reads {
            let Some(commit) = self.base.commits.get(read.position) else {
                continue;
            };
            let taken = read.taken();
            let (measured_as, _) = &budget.versions[read.version];
            let replay = read.reading.is_ok()
                && before
                    .as_ref()
                    .is_some_and(|before| before.reading.is_ok() && replays(before, &taken));
            match (replay, measurements.last_mut()) {
                (true, Some(last)) => last.replays += 1,
                _ => measurements.push(Measurement {
                    commit: commit.clone(),
                    reading: match &read.reading {
                        Ok(value) => Reading::Value {
                            value: *value,
                            at: read
                                .measured_at
                                .or(read.ended_at)
                                .unwrap_or(commit.committed_at),
                            replayed: false,
                        },
                        Err(reason) => Reading::Absent {
                            reason: reason.clone(),
                        },
                    },
                    replays: 0,
                    samples: read.samples(),
                    limit: measured_as.threshold,
                    measured_as: measured_as.clone(),
                }),
            }
            before = Some(taken);
        }
        measurements
    }

    /// The commit of the first run of each of `budget`'s stretches held, oldest first: where
    /// what it measures changed.
    #[must_use]
    pub fn stretch_starts(&self, budget: &HeldBudget) -> Vec<&Commit> {
        let mut starts = Vec::new();
        let mut before: Option<&ListedBudget> = None;
        for read in &budget.reads {
            let (declared, _) = &budget.versions[read.version];
            if before.is_none_or(|before| !same_measurement(before, declared))
                && let Some(commit) = self.base.commits.get(read.position)
            {
                starts.push(commit);
            }
            before = Some(declared);
        }
        starts
    }

    /// The history of what is held, and, when `current` is given, how each of its results
    /// stands, as [`analyse`](super::analyse) gives it over the runs this was built from.
    /// `current`'s commit is never part of the history it is judged by; where the runs held
    /// were more than [`HISTORY_COMMITS`] and `current` is one of them, the older ones were
    /// already folded with it among them.
    #[must_use]
    pub fn analyse(&self, current: Option<&MeasuredRun>, settings: &AnalysisSettings) -> History {
        self.analyse_before(None, current, settings)
    }

    /// [`Held::analyse`] over the runs older than base position `landed` alone: the history
    /// as it stood before that commit; every run held for `None`.
    pub(super) fn analyse_before(
        &self,
        landed: Option<usize>,
        current: Option<&MeasuredRun>,
        settings: &AnalysisSettings,
    ) -> History {
        let scope = Scope::of(self, landed, current);
        History {
            reach: self.reach,
            commits: scope
                .positions
                .iter()
                .map(|position| self.base.commits[*position].clone())
                .collect(),
            budgets: self.analyse_each(landed, current, settings, false, |_, _, _| true, |b| b),
            rejected: self.rejected.clone(),
            settings: *settings,
            dropped: self.pack.as_ref().and_then(HistoryPack::dropped),
        }
    }

    /// `each` of the history of every budget [`Held::analyse_before`] gives that `keep`
    /// passes, by file then id, as that analysis gives it: each budget worked out and handed
    /// to `each` in turn, so that no more than one budget's history a thread is held at once
    /// and a budget `keep` refuses is never worked out. `keep` is given a budget's file, its
    /// id, and whether the newest run held declares it, which every budget the history
    /// counts as declared is. Where `dated`, each point holds only its commit's time, as
    /// rows need.
    pub(super) fn analyse_each<'h, R: Send>(
        &'h self,
        landed: Option<usize>,
        current: Option<&'h MeasuredRun>,
        settings: &AnalysisSettings,
        dated: bool,
        keep: impl Fn(&str, &str, bool) -> bool,
        each: impl Fn(BudgetHistory) -> R + Sync,
    ) -> Vec<R> {
        let scope = Scope::of(self, landed, current);
        let newest = scope.positions.last().copied();
        let Some(chosen) = self.choose(&scope, current, keep) else {
            return Vec::new();
        };
        let judged = Judged {
            base: &self.base,
            settings,
            reach: self.reach,
            positions: &scope.positions,
            newest_catalog: newest.map_or(Newest::Unknown, Newest::ReadAt),
            pack: self.pack.as_ref(),
        };
        judge_each_by(&judged, chosen, current, dated, |chosen, judge| {
            self.work_out(&scope, &chosen, judge).map(&each)
        })
        .into_iter()
        .collect::<Option<Vec<R>>>()
        .unwrap_or_default()
    }

    /// Every budget a run `scope` keeps reads that `keep` passes, and every one a valid
    /// `current` declares that it passes, by file then id, as `judge_held` takes them;
    /// `None` where the derived file's records do not hold together.
    fn choose<'h>(
        &'h self,
        scope: &Scope,
        current: Option<&'h MeasuredRun>,
        keep: impl Fn(&str, &str, bool) -> bool,
    ) -> Option<Vec<Chosen<'h>>> {
        let newest = scope.positions.last().copied();
        // Every budget a valid `current` declares, by file then id, and whether a budget
        // held is it: one declared by `current` alone has no reads.
        let valid = current.filter(|current| validate_run(&current.run).is_ok());
        let mut declared: Vec<(&str, &str)> = valid
            .iter()
            .flat_map(|run| &run.run.catalog)
            .map(|budget| (budget.file.as_str(), budget.id.as_str()))
            .collect();
        declared.sort_unstable();
        declared.dedup();
        let mut found = vec![false; declared.len()];
        let mut chosen: Vec<Chosen<'h>> = Vec::new();
        // A budget given whether it is a budget held and its newest reading kept.
        let mut consider = |file: Cow<'h, str>,
                            id: Cow<'h, str>,
                            kept: Option<Option<usize>>,
                            source: Source<'h>| {
            let at = declared.binary_search(&(file.as_ref(), id.as_ref())).ok();
            if let Some(at) = at {
                found[at] = true;
            }
            let last_kept = kept.flatten();
            let in_newest = newest.is_some() && last_kept == newest;
            if !(last_kept.is_some() || at.is_some()) || !keep(&file, &id, in_newest) {
                return;
            }
            // A budget whose readings no run kept is judged by its carried history alone.
            let source = if last_kept.is_some() {
                source
            } else {
                source.unread()
            };
            chosen.push(Chosen { file, id, source });
        };
        let newest_kept = |positions: &mut dyn DoubleEndedIterator<Item = usize>| {
            positions.rev().find(|position| scope.keeps(*position))
        };
        let complete = match &self.records {
            None => {
                for budget in &self.budgets {
                    let last_kept = newest_kept(&mut budget.reads.iter().map(|read| read.position));
                    consider(
                        Cow::Borrowed(&budget.file),
                        Cow::Borrowed(&budget.id),
                        Some(last_kept),
                        Source::Budget(budget),
                    );
                }
                for part in &self.carried_only {
                    if let Some((file, id)) = part.key() {
                        consider(
                            Cow::Borrowed(file),
                            Cow::Borrowed(id),
                            None,
                            Source::Carried(part),
                        );
                    }
                }
                true
            }
            Some(records) => records.scan(|scanned| {
                let last_kept = match &scanned.kind {
                    file::Kind::Budget(positions) => {
                        Some(newest_kept(&mut positions.iter().copied()))
                    }
                    file::Kind::Carried => None,
                };
                consider(
                    Cow::Owned(scanned.file),
                    Cow::Owned(scanned.id),
                    last_kept,
                    Source::Record(scanned.location),
                );
            }),
        };
        if !complete {
            return None;
        }
        for ((file, id), found) in declared.iter().zip(found) {
            if !found && keep(file, id, false) {
                chosen.push(Chosen {
                    file: Cow::Borrowed(file),
                    id: Cow::Borrowed(id),
                    source: Source::Declared,
                });
            }
        }
        chosen.sort_by(|left, right| (&left.file, &left.id).cmp(&(&right.file, &right.id)));
        Some(chosen)
    }

    /// The history of budget `chosen`, its readings and carried history read as `scope`
    /// keeps them; `None`, and the derived file said damaged, where they do not hold
    /// together.
    fn work_out(
        &self,
        scope: &Scope,
        chosen: &Chosen<'_>,
        judge: &Judge<'_>,
    ) -> Option<BudgetHistory> {
        #[cfg(test)]
        analysed::record(&self.base.repository, (&chosen.file, &chosen.id));
        let kept = |budget| Scope::kept(scope, budget);
        let record;
        let (reads, part) = match chosen.source {
            Source::Budget(budget) => (kept(budget), budget.part.as_ref()),
            Source::Carried(part) => (Vec::new(), Some(part)),
            Source::Declared => (Vec::new(), None),
            Source::Record(location) | Source::RecordCarried(location) => {
                record = self
                    .records
                    .as_ref()?
                    .read(&location, &chosen.file, &chosen.id)?;
                match (&chosen.source, &record) {
                    (Source::Record(_), file::Record::Budget(budget)) => {
                        (kept(budget), budget.part.as_ref())
                    }
                    _ => (Vec::new(), record.part()),
                }
            }
        };
        let carried = match part {
            Some(part) => {
                let carried = self.pack.as_ref().and_then(|pack| pack.carried_part(part));
                if carried.is_none() {
                    self.damaged();
                    return None;
                }
                carried
            }
            None => None,
        };
        Some(judge.budget(&chosen.file, &chosen.id, reads, carried.as_ref()))
    }

    /// This with every budget its derived file holds read into it, when it was opened to be
    /// read one budget at a time; `None` where they do not hold together.
    pub(super) fn whole(self) -> Option<Self> {
        file::whole(self)
    }

    /// Whether what was read of its derived file one budget at a time did not hold
    /// together: an answer worked out from it is no answer, and the file is rebuilt.
    pub(super) fn is_damaged(&self) -> bool {
        self.records.as_ref().is_some_and(file::Lazy::is_damaged)
    }

    fn damaged(&self) {
        if let Some(records) = &self.records {
            records.mark_damaged();
        }
    }

    /// `each` of the row [`overview`](super::overview) gives of every budget of a file and
    /// id `keep` passes, unranked, by file then id; a budget `keep` refuses is never worked
    /// out, and each budget's history is dropped once its row is.
    pub(super) fn each_row<R: Send>(
        &self,
        settings: &AnalysisSettings,
        unit: &str,
        window: &Window,
        keep: impl Fn(&str, &str) -> bool,
        each: impl Fn(BudgetRow) -> Option<R> + Sync,
    ) -> Vec<R> {
        self.analyse_each(
            None,
            None,
            settings,
            true,
            |file, id, _| keep(file, id),
            |history| {
                history
                    .declared()
                    .then(|| budget_row(settings, &history, unit, window))
                    .flatten()
                    .and_then(&each)
            },
        )
        .into_iter()
        .flatten()
        .collect()
    }

    /// The derived file: this, and the names of what it was built from.
    pub(super) fn to_file(&self, built_from: &[String]) -> Vec<u8> {
        file::write(self, built_from)
    }

    /// What a derived file holds, read whole, when it is of this layout or the one before,
    /// names a repository and the branch `base_ref` it is kept under, was built from exactly
    /// `built_from` and holds together; `None` for one that is missing, unreadable, of
    /// another layout or branch, names no repository, or is behind, or whose parts
    /// disagree, its compact history among them.
    #[cfg(test)]
    pub(super) fn from_file(bytes: &[u8], base_ref: &str, built_from: &[String]) -> Option<Self> {
        file::read_whole(bytes, base_ref, built_from)
    }

    /// What derived file `value` holds, as [`Held::from_file`] reads it, but with its
    /// budgets read one at a time as a question works them out; a file of the layout before
    /// is read whole, and said to be.
    pub(super) fn open(
        value: Box<dyn crate::history::cache::CachedValue>,
        base_ref: &str,
        built_from: &[String],
    ) -> Option<Opened> {
        file::open(value, base_ref, built_from)
    }
}

/// The runs an analysis of a held history reads: those older than a landed commit, where
/// one is given, less the run of the current result's own commit.
struct Scope {
    /// The base position of each run read, oldest first.
    positions: Vec<usize>,
    own: Option<usize>,
    landed: Option<usize>,
}

impl Scope {
    fn of(held: &Held, landed: Option<usize>, current: Option<&MeasuredRun>) -> Self {
        let own = current.and_then(|current| {
            held.base
                .commits
                .iter()
                .position(|commit| commit.sha == current.run.head_sha)
        });
        let mut scope = Self {
            positions: Vec::new(),
            own,
            landed,
        };
        scope.positions = held
            .positions
            .iter()
            .copied()
            .filter(|position| scope.keeps(*position))
            .collect();
        scope
    }

    /// The readings of `budget` at the runs read, oldest first.
    fn kept<'b>(&self, budget: &'b HeldBudget) -> Vec<Read<'b>> {
        budget.reads_where(|position| self.keeps(position))
    }

    /// Whether the run at base `position` is read.
    fn keeps(&self, position: usize) -> bool {
        Some(position) != self.own && self.landed.is_none_or(|landed| position > landed)
    }
}

impl HeldBudget {
    /// Its reads at the positions `keep` keeps, oldest first, as the analysis reads them.
    fn reads_where(&self, keep: impl Fn(usize) -> bool) -> Vec<Read<'_>> {
        self.reads
            .iter()
            .filter(|read| keep(read.position))
            .map(|read| {
                let (declared, extras) = &self.versions[read.version];
                Read {
                    position: read.position,
                    budget: declared,
                    extras: std::borrow::Cow::Borrowed(extras),
                    taken: read.taken(),
                }
            })
            .collect()
    }
}

/// A budget a question works out, and where its readings and carried history are read from.
struct Chosen<'h> {
    file: Cow<'h, str>,
    id: Cow<'h, str>,
    source: Source<'h>,
}

/// Where a budget's readings and carried history are read from.
enum Source<'h> {
    /// Held in memory, its readings that a run kept read.
    Budget(&'h HeldBudget),
    /// Its carried history alone, held in memory.
    Carried(&'h CarriedPart),
    /// A record of the derived file, read as the budget is worked out, its readings that a
    /// run kept read.
    Record(file::Location),
    /// A record of the derived file, read as the budget is worked out, its carried history
    /// alone read: no run kept a reading of it.
    RecordCarried(file::Location),
    /// Nothing: a budget the current result alone declares.
    Declared,
}

impl Source<'_> {
    /// Where the same budget's carried history alone is read from, when no run kept a
    /// reading of it.
    fn unread(self) -> Self {
        match self {
            Self::Budget(budget) => budget.part.as_ref().map_or(Self::Declared, Self::Carried),
            Self::Record(location) => Self::RecordCarried(location),
            other => other,
        }
    }
}

/// Which budgets were analysed from a held history, by repository, so that a test can tell
/// which a question worked out while tests of other repositories run alongside.
#[cfg(test)]
pub(super) mod analysed {
    use std::sync::Mutex;

    static SEEN: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());

    pub(in crate::history) fn record(repository: &str, (file, id): (&str, &str)) {
        SEEN.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((repository.to_owned(), file.to_owned(), id.to_owned()));
    }

    /// The budgets of `repository` analysed since the last take, by file and id, forgetting
    /// them.
    pub(in crate::history) fn take(repository: &str) -> Vec<(String, String)> {
        let mut seen = SEEN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (taken, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut *seen)
            .into_iter()
            .partition(|(seen, _, _)| seen == repository);
        *seen = kept;
        taken.into_iter().map(|(_, file, id)| (file, id)).collect()
    }
}
