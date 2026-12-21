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
use super::{
    AnalysisSettings, Base, CarriedCounts, Commit, HISTORY_COMMITS, History, HistoryPack, Judged,
    Reach, Read, Reading, Rejected, SampleRange, SavedRuns, Taken, judge_held, readings, replays,
    same_measurement, window,
};
use crate::ListedBudget;
use crate::measured::SavedAnalysis;
use crate::measured::{BudgetExtras, Link, ListedWire, MeasuredRun};

/// The version of the derived file's layout; a file of another is rebuilt.
pub(super) const LAYOUT: u32 = 2;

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

/// The newest run a repository's history holds, which states its own settings.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewestRun {
    /// Its id.
    pub run_id: String,
    /// What its project file stated of `analysis`; `None` when it stated none.
    pub analysis: Option<SavedAnalysis>,
}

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
    link: Option<Link>,
    samples: Option<SampleRange>,
    sample_values: Vec<f64>,
}

impl HeldRead {
    fn taken(&self, run_url: Option<&String>) -> Taken {
        Taken {
            reading: self.reading.clone(),
            measured_at: self.measured_at,
            started_at: self.started_at,
            ended_at: self.ended_at,
            link: self.link.clone(),
            samples: self.samples,
            sample_values: self.sample_values.clone(),
            run_url: run_url.cloned(),
        }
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
                            budget == read.budget && *extras == read.extras
                        });
                        if !same {
                            versions.push((read.budget.clone(), read.extras.clone()));
                        }
                        HeldRead {
                            position: read.position,
                            version: versions.len() - 1,
                            reading: read.taken.reading,
                            measured_at: read.taken.measured_at,
                            started_at: read.taken.started_at,
                            ended_at: read.taken.ended_at,
                            link: read.taken.link,
                            samples: read.taken.samples,
                            sample_values: read.taken.sample_values,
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

    /// Where the run held at base position `position` shows its results.
    fn run_url(&self, position: usize) -> Option<&String> {
        // Positions fall, oldest run first.
        self.positions
            .binary_search_by(|held| position.cmp(held))
            .ok()
            .and_then(|index| self.run_urls.get(index))
            .and_then(Option::as_ref)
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
            let taken = read.taken(self.run_url(read.position));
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
                    samples: read.samples,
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
        let own = current.and_then(|current| {
            self.base
                .commits
                .iter()
                .position(|commit| commit.sha == current.run.head_sha)
        });
        let positions: Vec<usize> = self
            .positions
            .iter()
            .copied()
            .filter(|position| Some(*position) != own)
            .filter(|position| landed.is_none_or(|landed| *position > landed))
            .collect();
        let mut reads: BTreeMap<(&str, &str), Vec<Read<'_>>> = BTreeMap::new();
        let mut newest_catalog: HashSet<(&str, &str)> = HashSet::new();
        let newest = positions.last().copied();
        for budget in &self.budgets {
            let kept: Vec<Read<'_>> = budget
                .reads
                .iter()
                .filter(|read| Some(read.position) != own)
                .filter(|read| landed.is_none_or(|landed| read.position > landed))
                .map(|read| {
                    let (declared, extras) = &budget.versions[read.version];
                    Read {
                        position: read.position,
                        budget: declared,
                        extras: extras.clone(),
                        taken: read.taken(self.run_url(read.position)),
                    }
                })
                .collect();
            if kept.is_empty() {
                continue;
            }
            if kept.last().map(|read| read.position) == newest {
                newest_catalog.insert((&budget.file, &budget.id));
            }
            reads.insert((&budget.file, &budget.id), kept);
        }
        judge_held(
            &Judged {
                base: &self.base,
                settings,
                reach: self.reach,
                positions: &positions,
                newest_catalog: newest.map(|_| newest_catalog),
                pack: self.pack.as_ref(),
            },
            reads,
            self.rejected.clone(),
            current,
        )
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
                })
                .collect(),
        };
        serde_json::to_vec(&file).unwrap_or_default()
    }

    /// What a derived file holds, when it is of this layout, names a repository and the
    /// branch `base_ref` it is kept under, was built from exactly `built_from` and holds
    /// together; `None` for one that is missing, unreadable, of another layout or branch,
    /// names no repository, or is behind, or whose parts disagree, its compact history among
    /// them.
    pub(super) fn from_file(bytes: &[u8], base_ref: &str, built_from: &[String]) -> Option<Self> {
        let file: DerivedFile = serde_json::from_slice(bytes).ok()?;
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
        let budgets: Vec<HeldBudget> = file
            .budgets
            .into_iter()
            .map(|doc| {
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
                let reads: Option<Vec<HeldRead>> = doc
                    .reads
                    .into_iter()
                    .map(|read| read.held(versions.len(), count))
                    .collect();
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
                        .all(|read| file.positions.contains(&read.position));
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
                let carried = carried.remove(&(doc.file.clone(), doc.id.clone()));
                Some(HeldBudget {
                    file: doc.file,
                    id: doc.id,
                    carried,
                    versions,
                    reads,
                })
            })
            .collect::<Option<_>>()?;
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
    /// commit, falling, each with its address, and its newest run named exactly when it
    /// holds one.
    fn runs_hold_together(&self) -> bool {
        self.positions.windows(2).all(|pair| pair[0] > pair[1])
            && self.run_urls.len() == self.positions.len()
            && self.newest.is_some() != self.positions.is_empty()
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
    reads: Vec<ReadDoc>,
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
            link: read.link.clone(),
            samples: read
                .samples
                .map(|range| (range.count, range.low.to_bits(), range.high.to_bits())),
            sample_values: read
                .sample_values
                .iter()
                .map(|value| value.to_bits())
                .collect(),
        }
    }

    /// The reading, when it names a declaration and commit there are and every figure it
    /// holds is finite, a sample range's lowest no higher than its highest.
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
        Some(HeldRead {
            position: self.position,
            version: self.version,
            reading,
            measured_at: self.measured_at,
            started_at: self.started_at,
            ended_at: self.ended_at,
            link: self.link,
            samples,
            sample_values,
        })
    }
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
        let written: Value = serde_json::from_slice(&held.to_file(&built_from)).unwrap();
        let base_ref = held.base.base_ref.clone();
        let read = |file: &Value, from: &[String]| {
            Held::from_file(&serde_json::to_vec(file).unwrap(), &base_ref, from)
        };
        assert_eq!(read(&written, &built_from), Some(held));
        assert_eq!(read(&written, &[]), None, "behind what is held");
        let nan = f64::NAN.to_bits();
        let damages: [(&str, Damage); 10] = [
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
        ];
        for (damage, apply) in damages {
            let mut file = written.clone();
            apply(&mut file);
            assert_eq!(read(&file, &built_from), None, "{damage}");
        }
    }
}
