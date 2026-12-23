//! What the cache holds of one repository, worked out once from its fetched entries: each
//! budget's readings in every run held, what it measured at each, and what the compact file
//! carried and counted as left out. [`Held`] is that, and the derived file a cache keeps per
//! repository is it written down, so that a query reads one file instead of parsing every
//! entry. It holds no analysis, so a changed setting needs no rebuild, and it never changes
//! an answer: [`Held::analyse`] gives what [`analyse`](super::analyse) gives over the entries
//! it was built from.

use std::collections::{BTreeMap, HashSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::pack::Dropped;
use super::rows::{BudgetRow, budget_row, rank};
use super::{
    AnalysisSettings, Base, BudgetHistory, CarriedCounts, Commit, HISTORY_COMMITS, History,
    HistoryPack, Judged, Reach, Read, Reading, Rejected, SampleRange, SavedRuns, Taken, Window,
    judge_each, readings, replays, same_measurement, side_by_side, window,
};
use crate::ListedBudget;
use crate::comparison::validate_run;
use crate::measured::SavedAnalysis;
use crate::measured::{BudgetExtras, Link, ListedWire, MeasuredRun};

/// The version of the derived file's layout; a file of another is rebuilt.
pub(super) const LAYOUT: u32 = 3;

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
    /// The compact history the analysis starts from, without its runs.
    pack: Option<HistoryPack>,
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
        let pack = windowed.pack.as_deref().map(HistoryPack::without_runs);
        let mut carried = pack
            .as_ref()
            .map(HistoryPack::carried_counts)
            .unwrap_or_default();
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
                HeldBudget {
                    file: file.to_owned(),
                    id: id.to_owned(),
                    carried: carried.remove(&(file.to_owned(), id.to_owned())),
                    versions,
                    reads,
                }
            })
            .collect();
        Self {
            reach: windowed.reach,
            dropped: pack.as_ref().and_then(HistoryPack::dropped),
            base,
            budgets,
            rejected,
            newest,
            positions,
            run_urls,
            pack,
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

    /// Budget `id` of `file`.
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
    pub(super) fn analyse_each<R: Send>(
        &self,
        landed: Option<usize>,
        current: Option<&MeasuredRun>,
        settings: &AnalysisSettings,
        dated: bool,
        keep: impl Fn(&str, &str, bool) -> bool,
        each: impl Fn(BudgetHistory) -> R + Sync,
    ) -> Vec<R> {
        let scope = Scope::of(self, landed, current);
        let newest = scope.positions.last().copied();
        let last_kept = |budget: &HeldBudget| {
            budget
                .reads
                .iter()
                .rev()
                .map(|read| read.position)
                .find(|position| scope.keeps(*position))
        };
        let newest_catalog: HashSet<(&str, &str)> = self
            .budgets
            .iter()
            .filter(|budget| newest.is_some() && last_kept(budget) == newest)
            .map(|budget| (budget.file.as_str(), budget.id.as_str()))
            .collect();
        // Every budget a run kept reads, and every one a valid `current` declares, as
        // `judge_held` takes them: a budget declared by `current` alone has no reads.
        let mut chosen: BTreeMap<(&str, &str), Option<&HeldBudget>> = BTreeMap::new();
        for budget in &self.budgets {
            let key = (budget.file.as_str(), budget.id.as_str());
            if last_kept(budget).is_some() && keep(key.0, key.1, newest_catalog.contains(&key)) {
                chosen.insert(key, Some(budget));
            }
        }
        let valid = current.filter(|current| validate_run(&current.run).is_ok());
        for declared in valid.iter().flat_map(|run| &run.run.catalog) {
            let key = (declared.file.as_str(), declared.id.as_str());
            if !chosen.contains_key(&key) && keep(key.0, key.1, newest_catalog.contains(&key)) {
                chosen.insert(key, None);
            }
        }
        let judged = Judged {
            base: &self.base,
            settings,
            reach: self.reach,
            positions: &scope.positions,
            newest_catalog: newest.map(|_| newest_catalog),
            pack: self.pack.as_ref(),
        };
        judge_each(
            &judged,
            chosen.into_iter().collect(),
            current,
            dated,
            |(key, budget)| {
                #[cfg(test)]
                analysed::record(&self.base.repository, key);
                let reads = budget.map_or_else(Vec::new, |budget| {
                    budget.reads_where(|position| scope.keeps(position))
                });
                (key, reads)
            },
            each,
        )
    }

    /// The rows [`overview`](super::overview) gives over [`Held::analyse`]'s history, ranked,
    /// each budget's history worked out and dropped in turn rather than held all at once.
    pub(super) fn rows(
        &self,
        settings: &AnalysisSettings,
        unit: &str,
        window: &Window,
    ) -> Vec<BudgetRow> {
        let mut rows = self.each_row(settings, unit, window, |_, _| true, Some);
        rank(&mut rows);
        rows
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
        let file = DerivedFile {
            layout: LAYOUT,
            built_from: built_from.to_vec(),
            repository: self.base.repository.clone(),
            base_ref: self.base.base_ref.clone(),
            commits: self.base.commits.iter().map(CommitDoc::new).collect(),
            reach: match self.reach {
                Reach::Limited => ReachDoc::Limited,
                _ => ReachDoc::Full,
            },
            rejected: self
                .rejected
                .iter()
                .map(|rejected| [rejected.name.clone(), rejected.reason.clone()])
                .collect(),
            positions: self.positions.clone(),
            run_urls: self.run_urls.clone(),
            newest: self.newest.clone(),
            pack: self.pack.clone(),
            budgets: self
                .budgets
                .iter()
                .map(|budget| BudgetDoc {
                    file: budget.file.clone(),
                    id: budget.id.clone(),
                    versions: budget
                        .versions
                        .iter()
                        .map(|(declared, extras)| VersionDoc {
                            threshold: declared.threshold.to_bits(),
                            listed: ListedWire::new(declared, Some(extras)),
                        })
                        .collect(),
                    reads: budget.reads.iter().map(ReadDoc::new).collect(),
                    encoded: None,
                    encoded_bytes: None,
                })
                .collect(),
        };
        file.encode()
    }

    /// What a derived file holds, when it is of this layout, names a repository and the
    /// branch `base_ref` it is kept under, was built from exactly `built_from` and holds
    /// together; `None` for one that is missing, unreadable, of another layout or branch,
    /// names no repository, or is behind, or whose parts disagree, its compact history among
    /// them.
    pub(super) fn from_file(bytes: &[u8], base_ref: &str, built_from: &[String]) -> Option<Self> {
        let (mut file, sections) = DerivedFile::split(bytes)?;
        if file.layout != LAYOUT || file.built_from != built_from || !file.runs_hold_together() {
            return None;
        }
        // It names a repository and the branch it is kept under: a blank repository or another
        // branch is no history this cache built.
        if file.repository.trim().is_empty() || file.base_ref != base_ref {
            return None;
        }
        // The compact history it carries is of its own repository and base branch.
        if file.pack.as_ref().is_some_and(|pack| {
            pack.repository() != file.repository || pack.base_ref() != file.base_ref
        }) {
            return None;
        }
        // Each commit it names has a hash, and no hash is named twice.
        if !super::store::distinct_names(file.commits.iter().map(|commit| commit.sha.as_str())) {
            return None;
        }
        let commits: Vec<Commit> = file.commits.into_iter().map(CommitDoc::commit).collect();
        let count = commits.len();
        let mut carried = file
            .pack
            .as_ref()
            .map(HistoryPack::carried_counts)
            .unwrap_or_default();
        let mut held_positions = vec![false; count];
        for position in &file.positions {
            if let Some(held) = held_positions.get_mut(*position) {
                *held = true;
            }
        }
        let documents: Vec<(BudgetDoc, &[u8])> = std::mem::take(&mut file.budgets)
            .into_iter()
            .zip(sections)
            .collect();
        let read = side_by_side(documents, |(doc, section)| {
            HeldBudget::read(doc, section, count, &held_positions)
        });
        let mut budgets: Vec<HeldBudget> = read.into_iter().collect::<Option<_>>()?;
        for budget in &mut budgets {
            budget.carried = carried.remove(&(budget.file.clone(), budget.id.clone()));
        }
        // Runs are held oldest first, so their positions, counted from the newest commit,
        // fall; budgets are held once each, by file then id.
        let budgets_ordered = budgets
            .windows(2)
            .all(|pair: &[HeldBudget]| (&pair[0].file, &pair[0].id) < (&pair[1].file, &pair[1].id));
        if !budgets_ordered || file.positions.iter().any(|position| *position >= count) {
            return None;
        }
        Some(Self {
            base: Base::new(file.repository, file.base_ref, commits),
            reach: match file.reach {
                ReachDoc::Full => Reach::Full,
                ReachDoc::Limited => Reach::Limited,
            },
            budgets,
            rejected: file
                .rejected
                .into_iter()
                .map(|[name, reason]| Rejected { name, reason })
                .collect(),
            dropped: file.pack.as_ref().and_then(HistoryPack::dropped),
            newest: file.newest,
            positions: file.positions,
            run_urls: file.run_urls,
            pack: file.pack,
        })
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

    /// Whether the run at base `position` is read.
    fn keeps(&self, position: usize) -> bool {
        Some(position) != self.own && self.landed.is_none_or(|landed| position > landed)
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

    /// The budget `doc` and its encoded readings `section` describe, of a history of
    /// `count` commits whose runs are at `held_positions`, when it holds together.
    fn read(doc: BudgetDoc, section: &[u8], count: usize, held_positions: &[bool]) -> Option<Self> {
        {
            let versions: Vec<(ListedBudget, BudgetExtras)> = doc
                .versions
                .into_iter()
                .map(|version| {
                    let (mut declared, extras) = version.listed.split();
                    declared.threshold = finite(version.threshold)?;
                    crate::comparison::validate_declarations([&declared]).ok()?;
                    Some((declared, extras))
                })
                .collect::<Option<_>>()?;
            // Each encoded reading is checked as it is decoded, then those the header holds.
            let encoded = doc.encoded.unwrap_or(0);
            let reads: Option<Vec<HeldRead>> = DerivedFile::decoded(encoded, section)
                .and_then(|decoded| {
                    let mut reads = Vec::with_capacity(encoded + doc.reads.len());
                    for read in decoded {
                        reads.push(read?.held(versions.len(), count)?);
                    }
                    Some(reads)
                })
                .and_then(|mut reads| {
                    for read in doc.reads {
                        reads.push(read.held(versions.len(), count)?);
                    }
                    Some(reads)
                });
            let own = versions
                .iter()
                .all(|(declared, _)| declared.file == doc.file && declared.id == doc.id);
            let reads = reads?;
            // Its reads are its own runs', oldest first, each at most once.
            let ordered = reads
                .windows(2)
                .all(|pair| pair[0].position > pair[1].position)
                && reads
                    .iter()
                    .all(|read| held_positions.get(read.position) == Some(&true));
            // It was built from its readings, so it has one at least, and a version is
            // added only where a read changes it: the first read takes the first, and
            // each next read keeps its version or takes the next, ending at the last.
            // An empty budget would otherwise pass every check above.
            let versioned = reads.first().is_some_and(|read| read.version == 0)
                && reads.windows(2).all(|pair| {
                    pair[1]
                        .version
                        .checked_sub(pair[0].version)
                        .is_some_and(|step| step <= 1)
                })
                && reads
                    .last()
                    .is_some_and(|read| read.version + 1 == versions.len());
            if !own || !ordered || !versioned {
                return None;
            }
            Some(HeldBudget {
                file: doc.file,
                id: doc.id,
                carried: None,
                versions,
                reads,
            })
        }
    }
}

#[derive(Serialize, Deserialize)]
struct DerivedFile {
    layout: u32,
    built_from: Vec<String>,
    repository: String,
    base_ref: String,
    commits: Vec<CommitDoc>,
    reach: ReachDoc,
    rejected: Vec<[String; 2]>,
    positions: Vec<usize>,
    run_urls: Vec<Option<String>>,
    newest: Option<NewestRun>,
    pack: Option<HistoryPack>,
    budgets: Vec<BudgetDoc>,
}

impl DerivedFile {
    /// Whether its runs are held oldest first, their positions, counted from the newest
    /// commit, falling, each with an address that is absent or not blank, as a run is
    /// refused with a blank one, and its newest run named by an id that is not blank exactly
    /// when it holds one.
    fn runs_hold_together(&self) -> bool {
        self.positions.windows(2).all(|pair| pair[0] > pair[1])
            && self.run_urls.len() == self.positions.len()
            && self
                .run_urls
                .iter()
                .flatten()
                .all(|url| !url.trim().is_empty())
            && self.newest.is_some() != self.positions.is_empty()
            && self
                .newest
                .as_ref()
                .is_none_or(|newest| !newest.run_id.trim().is_empty())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ReachDoc {
    Full,
    Limited,
}

#[derive(Serialize, Deserialize)]
struct CommitDoc {
    sha: String,
    summary: String,
    author: String,
    committed_at: DateTime<Utc>,
    url: Option<String>,
}

impl CommitDoc {
    fn new(commit: &Commit) -> Self {
        Self {
            sha: commit.sha.clone(),
            summary: commit.summary.clone(),
            author: commit.author.clone(),
            committed_at: commit.committed_at,
            url: commit.url.clone(),
        }
    }

    fn commit(self) -> Commit {
        Commit {
            sha: self.sha,
            summary: self.summary,
            author: self.author,
            committed_at: self.committed_at,
            url: self.url,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct BudgetDoc {
    file: String,
    id: String,
    versions: Vec<VersionDoc>,
    /// Its readings; in the file itself they follow the header, encoded, and here they
    /// are empty, `encoded` counting them.
    #[serde(default)]
    reads: Vec<ReadDoc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    encoded: Option<usize>,
    /// The bytes its encoded readings take.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    encoded_bytes: Option<usize>,
}

/// A declaration, its limit kept as its bits so it reads back exactly.
#[derive(Serialize, Deserialize)]
struct VersionDoc {
    threshold: u64,
    listed: ListedWire,
}

/// A reading, every figure kept as its bits so it reads back exactly.
#[derive(Serialize, Deserialize)]
struct ReadDoc {
    position: usize,
    version: usize,
    reading: ReadingDoc,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    measured_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ended_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    link: Option<Link>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    samples: Option<(u32, u64, u64)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sample_values: Vec<u64>,
}

impl ReadDoc {
    fn new(read: &HeldRead) -> Self {
        Self {
            position: read.position,
            version: read.version,
            reading: match &read.reading {
                Ok(value) => ReadingDoc::Value(value.to_bits()),
                Err(reason) => ReadingDoc::Reason(reason.clone()),
            },
            measured_at: read.measured_at,
            started_at: read.started_at,
            ended_at: read.ended_at,
            link: read.link().cloned(),
            samples: read
                .samples()
                .map(|range| (range.count, range.low.to_bits(), range.high.to_bits())),
            sample_values: read
                .sample_values()
                .iter()
                .map(|value| value.to_bits())
                .collect(),
        }
    }

    /// The reading, when it names a declaration and commit there are and every figure it
    /// holds is finite, a sample range's lowest no higher than its highest and every sample
    /// inside it.
    fn held(self, versions: usize, commits: usize) -> Option<HeldRead> {
        let backwards = matches!(
            (self.started_at, self.ended_at),
            (Some(start), Some(end)) if end < start
        );
        if self.version >= versions || self.position >= commits || backwards {
            return None;
        }
        let reading = match self.reading {
            ReadingDoc::Value(bits) => Ok(finite(bits)?),
            ReadingDoc::Reason(reason) => Err(reason),
        };
        let samples = match self.samples {
            Some((count, low, high)) => {
                let (low, high) = (finite(low)?, finite(high)?);
                if low > high || count == 0 {
                    return None;
                }
                Some(SampleRange { count, low, high })
            }
            None => None,
        };
        let sample_values: Vec<f64> = self
            .sample_values
            .into_iter()
            .map(finite)
            .collect::<Option<_>>()?;
        if sample_values.len() != samples.map_or(0, |range| range.count as usize) {
            return None;
        }
        if let Some(range) = samples
            && sample_values
                .iter()
                .any(|value| *value < range.low || *value > range.high)
        {
            return None;
        }
        Some(HeldRead {
            position: self.position,
            version: self.version,
            reading,
            measured_at: self.measured_at,
            started_at: self.started_at,
            ended_at: self.ended_at,
            stated: Stated::held(self.link, samples, sample_values),
        })
    }
}

// The file as written: an 8-byte little-endian length, that many bytes of JSON holding every
// part but the readings, then each budget's readings in its order, each as `ReadDoc::write`
// writes it. A query parses one compact section rather than a million JSON objects.
impl DerivedFile {
    fn encode(mut self) -> Vec<u8> {
        let mut readings = Vec::new();
        for budget in &mut self.budgets {
            let reads = std::mem::take(&mut budget.reads);
            let before = readings.len();
            for read in &reads {
                read.write(&mut readings);
            }
            budget.encoded = Some(reads.len());
            budget.encoded_bytes = Some(readings.len() - before);
        }
        let header = serde_json::to_vec(&self).unwrap_or_default();
        let mut bytes = Vec::with_capacity(8 + header.len() + readings.len());
        bytes.extend_from_slice(&(header.len() as u64).to_le_bytes());
        bytes.extend_from_slice(&header);
        bytes.extend_from_slice(&readings);
        bytes
    }

    /// The file `bytes` hold, every reading decoded but none yet checked; `None` for bytes
    /// that are not one, or hold anything after its last reading.
    #[cfg(any(test, feature = "testing"))]
    fn decode(bytes: &[u8]) -> Option<Self> {
        let (mut file, sections) = Self::split(bytes)?;
        for (budget, section) in file.budgets.iter_mut().zip(sections) {
            budget.reads = Self::readings(budget, section)?;
        }
        Some(file)
    }

    /// The header `bytes` hold, and each budget's section of encoded readings, in order;
    /// `None` for bytes that are not a derived file, or whose sections do not end where the
    /// file does.
    fn split(bytes: &[u8]) -> Option<(Self, Vec<&[u8]>)> {
        let (length, rest) = bytes.split_first_chunk::<8>()?;
        let length = usize::try_from(u64::from_le_bytes(*length)).ok()?;
        let header = rest.get(..length)?;
        let mut readings = Cursor(rest.get(length..)?);
        let file: Self = serde_json::from_slice(header).ok()?;
        let sections = file
            .budgets
            .iter()
            .map(|budget| readings.bytes(budget.encoded_bytes.unwrap_or(0)))
            .collect::<Option<Vec<&[u8]>>>()?;
        readings.0.is_empty().then_some((file, sections))
    }

    /// The `encoded` readings `section` holds of `budget`, and nothing else.
    #[cfg(any(test, feature = "testing"))]
    fn readings(budget: &BudgetDoc, section: &[u8]) -> Option<Vec<ReadDoc>> {
        let count = budget.encoded.unwrap_or(0);
        let mut reads = Vec::with_capacity(count + budget.reads.len());
        for read in Self::decoded(count, section)? {
            reads.push(read?);
        }
        Some(reads)
    }

    /// Each of the `count` readings `section` holds, decoded in turn, `None` for one that
    /// does not decode and, after the last, for bytes left over; `None` at once for a
    /// count the section cannot hold.
    fn decoded(count: usize, section: &[u8]) -> Option<impl Iterator<Item = Option<ReadDoc>>> {
        // Every reading takes at least 3 bytes, so no count claims more than are there.
        if count > section.len() / 3 {
            return None;
        }
        let mut cursor = Cursor(section);
        let mut left = count;
        Some(std::iter::from_fn(move || {
            if left == 0 {
                // Past the last reading: nothing more, or one `None` for bytes left over.
                return (!cursor.0.is_empty()).then(|| {
                    cursor.0 = &[];
                    None
                });
            }
            left -= 1;
            let read = ReadDoc::read(&mut cursor);
            if read.is_none() {
                left = 0;
                cursor.0 = &[];
            }
            Some(read)
        }))
    }
}

/// What is left of a derived file's readings.
struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn bytes(&mut self, count: usize) -> Option<&'a [u8]> {
        let all: &'a [u8] = self.0;
        let (taken, rest) = all.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    fn byte(&mut self) -> Option<u8> {
        self.bytes(1).map(|taken| taken[0])
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.bytes(8)?.try_into().ok()?))
    }

    fn number(&mut self) -> Option<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            let payload = u64::from(byte & 0x7f);
            let shifted = payload.checked_shl(shift)?;
            // A payload whose high bits a shift would drop overflows: the encoding is damaged.
            if shifted >> shift != payload {
                return None;
            }
            value |= shifted;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }

    fn index(&mut self) -> Option<usize> {
        usize::try_from(self.number()?).ok()
    }

    fn text(&mut self) -> Option<String> {
        let length = self.index()?;
        String::from_utf8(self.bytes(length)?.to_vec()).ok()
    }

    fn time(&mut self) -> Option<DateTime<Utc>> {
        let seconds = i64::from_le_bytes(self.bytes(8)?.try_into().ok()?);
        let nanos = u32::from_le_bytes(self.bytes(4)?.try_into().ok()?);
        DateTime::from_timestamp(seconds, nanos)
    }
}

fn write_number(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let low = u8::try_from(value & 0x7f).unwrap_or_default();
        value >>= 7;
        if value == 0 {
            out.push(low);
            return;
        }
        out.push(low | 0x80);
    }
}

fn write_text(out: &mut Vec<u8>, text: &str) {
    write_number(out, text.len() as u64);
    out.extend_from_slice(text.as_bytes());
}

fn write_time(out: &mut Vec<u8>, at: DateTime<Utc>) {
    out.extend_from_slice(&at.timestamp().to_le_bytes());
    out.extend_from_slice(&at.timestamp_subsec_nanos().to_le_bytes());
}

/// What a reading's first byte says it holds after its position and declaration.
mod holds {
    pub const VALUE: u8 = 1;
    pub const MEASURED_AT: u8 = 2;
    pub const STARTED_AT: u8 = 4;
    pub const ENDED_AT: u8 = 8;
    pub const LINK: u8 = 16;
    pub const SAMPLES: u8 = 32;
    pub const SAMPLE_VALUES: u8 = 64;
}

impl ReadDoc {
    /// Append this reading: its position and declaration as variable-length numbers, a byte
    /// saying which parts follow, then its value's bits or its reason, its times as seconds
    /// and nanoseconds, its link, its sample range and its samples' bits.
    fn write(&self, out: &mut Vec<u8>) {
        write_number(out, self.position as u64);
        write_number(out, self.version as u64);
        let mut flags = 0;
        for (present, flag) in [
            (matches!(self.reading, ReadingDoc::Value(_)), holds::VALUE),
            (self.measured_at.is_some(), holds::MEASURED_AT),
            (self.started_at.is_some(), holds::STARTED_AT),
            (self.ended_at.is_some(), holds::ENDED_AT),
            (self.link.is_some(), holds::LINK),
            (self.samples.is_some(), holds::SAMPLES),
            (!self.sample_values.is_empty(), holds::SAMPLE_VALUES),
        ] {
            if present {
                flags |= flag;
            }
        }
        out.push(flags);
        match &self.reading {
            ReadingDoc::Value(bits) => out.extend_from_slice(&bits.to_le_bytes()),
            ReadingDoc::Reason(reason) => write_text(out, reason),
        }
        for at in [self.measured_at, self.started_at, self.ended_at]
            .into_iter()
            .flatten()
        {
            write_time(out, at);
        }
        if let Some(link) = &self.link {
            write_text(out, link.url());
            write_text(out, link.label());
        }
        if let Some((count, low, high)) = self.samples {
            write_number(out, u64::from(count));
            out.extend_from_slice(&low.to_le_bytes());
            out.extend_from_slice(&high.to_le_bytes());
        }
        if !self.sample_values.is_empty() {
            write_number(out, self.sample_values.len() as u64);
            for bits in &self.sample_values {
                out.extend_from_slice(&bits.to_le_bytes());
            }
        }
    }

    /// The reading `cursor` starts with, as [`ReadDoc::write`] wrote it; `None` when it is
    /// cut short, names a time past the calendar, a link that is not one, or a flag no
    /// reading writes.
    fn read(cursor: &mut Cursor<'_>) -> Option<Self> {
        let position = cursor.index()?;
        let version = cursor.index()?;
        let flags = cursor.byte()?;
        if flags >= 128 {
            return None;
        }
        let has = |flag: u8| flags & flag != 0;
        let reading = if has(holds::VALUE) {
            ReadingDoc::Value(cursor.u64()?)
        } else {
            ReadingDoc::Reason(cursor.text()?)
        };
        let mut time = |flag: u8| -> Option<Option<DateTime<Utc>>> {
            if has(flag) {
                cursor.time().map(Some)
            } else {
                Some(None)
            }
        };
        let measured_at = time(holds::MEASURED_AT)?;
        let started_at = time(holds::STARTED_AT)?;
        let ended_at = time(holds::ENDED_AT)?;
        let link = if has(holds::LINK) {
            let url = cursor.text()?;
            let label = cursor.text()?;
            Some(Link::new(url, label).ok()?)
        } else {
            None
        };
        let samples = if has(holds::SAMPLES) {
            let count = u32::try_from(cursor.number()?).ok()?;
            Some((count, cursor.u64()?, cursor.u64()?))
        } else {
            None
        };
        let sample_values = if has(holds::SAMPLE_VALUES) {
            let count = cursor.index()?;
            if count > cursor.0.len() / 8 {
                return None;
            }
            (0..count).map(|_| cursor.u64()).collect::<Option<_>>()?
        } else {
            Vec::new()
        };
        Some(Self {
            position,
            version,
            reading,
            measured_at,
            started_at,
            ended_at,
            link,
            samples,
            sample_values,
        })
    }
}

/// A derived file as JSON, its readings among the rest, for a test to damage and write back
/// with [`derived_from_view`]; `None` for bytes that are not one.
#[cfg(any(test, feature = "testing"))]
#[must_use]
pub(crate) fn derived_view(bytes: &[u8]) -> Option<serde_json::Value> {
    serde_json::to_value(DerivedFile::decode(bytes)?).ok()
}

/// The bytes of the derived file `view` describes, written whatever it holds, for a test
/// to see a damaged one read as none; `None` for a view not of its shape.
#[cfg(any(test, feature = "testing"))]
#[must_use]
pub(crate) fn derived_from_view(view: &serde_json::Value) -> Option<Vec<u8>> {
    let file: DerivedFile = serde_json::from_value(view.clone()).ok()?;
    Some(file.encode())
}

/// A figure written as its bits, held to be finite as every saved figure is.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ReadingDoc {
    Value(u64),
    Reason(String),
}

/// The finite number `bits` are; `None` for one that is not.
fn finite(bits: u64) -> Option<f64> {
    Some(f64::from_bits(bits)).filter(|figure| figure.is_finite())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::Held;
    use crate::testing::{BudgetScenario, Scenario};

    /// One way to damage a derived file.
    type Damage = Box<dyn Fn(&mut Value)>;

    /// A held history of two budgets over 12 commits, one taking 3 samples a measurement.
    fn held() -> Held {
        let mut scenario = Scenario::new(29, 12);
        let mut sampled = BudgetScenario::new("a-build", 50.0, 2.0);
        sampled.samples = 3;
        scenario.budgets = vec![sampled, BudgetScenario::new("b-size", 10.0, 1.0)];
        let generated = scenario.generate();
        Held::from_runs(generated.base.clone(), &generated.saved())
    }

    #[test]
    fn a_derived_file_whose_parts_disagree_is_rebuilt_rather_than_read() {
        let held = held();
        let built_from = vec!["entry e".to_owned()];
        let written: Value = super::derived_view(&held.to_file(&built_from)).unwrap();
        let base_ref = held.base.base_ref.clone();
        let read = |file: &Value, from: &[String]| {
            Held::from_file(&super::derived_from_view(file).unwrap(), &base_ref, from)
        };
        assert_eq!(read(&written, &built_from), Some(held));
        assert_eq!(read(&written, &[]), None, "behind what is held");
        let nan = f64::NAN.to_bits();
        let far = 1.0e9_f64.to_bits();
        let damages: [(&str, Damage); 11] = [
            ("another layout", Box::new(|file| file["layout"] = json!(0))),
            (
                "runs out of order",
                Box::new(|file| {
                    file["positions"].as_array_mut().unwrap().reverse();
                }),
            ),
            (
                "a run past the branch",
                Box::new(|file| file["positions"][0] = json!(1000)),
            ),
            (
                "budgets out of order",
                Box::new(|file| {
                    file["budgets"].as_array_mut().unwrap().reverse();
                }),
            ),
            (
                "a declaration of another budget",
                Box::new(|file| {
                    file["budgets"][0]["versions"][0]["listed"]["id"] = json!("other");
                }),
            ),
            (
                "reads out of order",
                Box::new(|file| {
                    file["budgets"][0]["reads"]
                        .as_array_mut()
                        .unwrap()
                        .reverse();
                }),
            ),
            (
                "a measurement ending before it began",
                Box::new(|file| {
                    let read = &mut file["budgets"][0]["reads"][0];
                    let (start, end) = (read["started_at"].clone(), read["ended_at"].clone());
                    assert_ne!(start, end);
                    read["started_at"] = end;
                    read["ended_at"] = start;
                }),
            ),
            (
                "a reading of no declaration",
                Box::new(|file| {
                    file["budgets"][0]["reads"][0]["version"] = json!(9);
                }),
            ),
            (
                "a value that is not finite",
                Box::new(move |file| {
                    file["budgets"][0]["reads"][0]["reading"] = json!({"value": nan});
                }),
            ),
            (
                "samples lowest above highest",
                Box::new(|file| {
                    let samples = &mut file["budgets"][0]["reads"][0]["samples"];
                    let (low, high) = (samples[1].clone(), samples[2].clone());
                    samples[1] = high;
                    samples[2] = low;
                    samples[0] = json!(3);
                }),
            ),
            (
                "a sample outside its range",
                Box::new(move |file| {
                    let read = &mut file["budgets"][0]["reads"][0];
                    assert_eq!(read["sample_values"].as_array().map(Vec::len), Some(3));
                    read["sample_values"][0] = json!(far);
                }),
            ),
        ];
        for (damage, apply) in damages {
            let mut file = written.clone();
            apply(&mut file);
            assert_eq!(read(&file, &built_from), None, "{damage}");
        }
    }

    #[test]
    fn a_number_whose_high_bits_would_be_dropped_is_damaged() {
        let mut most = vec![0xff_u8; 9];
        most.push(0x01);
        assert_eq!(super::Cursor(&most).number(), Some(u64::MAX));
        let mut over = vec![0xff_u8; 9];
        over.push(0x02);
        assert_eq!(super::Cursor(&over).number(), None);
    }
}
