//! A base branch's history from one file per base push.
//!
//! Each base push, and nothing else, saves an entry of [`ROLLING_ARTIFACT`]: its run, its
//! [`UPDATE_FILE`](super::UPDATE_FILE), whose [`Rolled`] lists every base commit since the
//! newest checkpoint with the run each saved, and, once `checkpoints.every` commits follow
//! that checkpoint, a new checkpoint itself. A reader takes the newest entry and the
//! checkpoint it names, and [`fold_rolled`] gives the history [`fold`](super::fold) gives of
//! the same pushes' results entries. [`super::roll`] writes the next one.
//!
//! Two pushes may race, each written from the same one before, so an update states the entries
//! it accounts for, and [`HistoryUpdate::covers`] says whether a reader's listing holds any other. Where it
//! does, the history is read from the results entries as before, until the next push's update
//! takes the other in.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::checkpoint::{
    FILLED_SCHEMA_VERSION, HistoryUpdate, PastFoldLimit, UPDATE_SCHEMA_VERSION, Update, fold_push,
};
use super::pack::{PackError, refused};
use super::provider::ListedEntry;
use super::{Commit, Folded, HistoryPack};
use crate::measured::MeasuredRun;

/// The artifact each base push saves its rolling entry under, and no pull request does.
pub const ROLLING_ARTIFACT: &str = "budget-history-rolling";

/// How many of the newest rolling entries a reader or a writer first lists: one page of a
/// host's listing.
pub const ROLLING_LOOK: u32 = 100;

// llmlint: ignore-block[invalid_states_unrepresentable] Commits, entry keys and reasons are as the version control, the host and a refused run state them, opaque here; how the parts of one update fit together is `HistoryUpdate::problem`'s to say, which every reader asks before using one.
/// What a base push's update rolls forward.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rolled {
    /// The checkpoint `commits` follow; `null` where the branch has none yet.
    pub checkpoint: Option<RolledCheckpoint>,
    /// Every base commit after the checkpoint, oldest first, through the push's own.
    pub commits: Vec<RolledCommit>,
    /// How far the push's own listings reached.
    pub listed: RolledListed,
    /// The rolling entries this update accounts for: each one's run is in it, is in its
    /// checkpoint, or is of a commit no longer on the branch.
    pub accounted: Vec<String>,
    /// Base results entries of commits the push's checkout did not hold, for a later push to
    /// take in once its own does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unplaced: Vec<UnplacedEntry>,
}

/// A checkpoint as an update names it: where it is, and its newest commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "in", rename_all = "snake_case", deny_unknown_fields)]
pub enum RolledCheckpoint {
    /// In the rolling entry this update was read from, whose key the host gives only once it
    /// is uploaded.
    ThisBundle {
        /// Its newest commit, the push's own.
        sha: String,
        /// When that commit was committed.
        committed_at: DateTime<Utc>,
    },
    /// In another rolling entry.
    Entry {
        /// That entry's key.
        entry: String,
        /// The checkpoint's newest commit.
        sha: String,
        /// When that commit was committed.
        committed_at: DateTime<Utc>,
    },
}

/// A base commit after the checkpoint, and what its push saved.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RolledCommit {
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
    /// What its push saved; `null` where its job saved nothing.
    pub push: Option<BasePush>,
}

/// What one base push saved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "saved", rename_all = "snake_case", deny_unknown_fields)]
pub enum BasePush {
    /// A run.
    Run {
        /// Its run.
        run: Box<MeasuredRun>,
        /// The runs it filled in, oldest first; the newest push's are its update's `filled`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        filled: Vec<MeasuredRun>,
    },
    /// A result no history holds.
    Skipped {
        /// The entry it is in.
        entry: String,
        /// Why it is left out.
        reason: String,
    },
}

/// The newest entries a push's own listings held, the point a later push lists back to.
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RolledListed {
    /// The newest rolling entry such that the update accounts for it and every older one after
    /// the checkpoint; `null` where there was none.
    pub rolling: Option<String>,
    /// The newest results entry listed, of any branch; `null` where there was none.
    pub results: Option<String>,
}

/// A results entry whose commit a push's checkout did not hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UnplacedEntry {
    /// Its key.
    pub entry: String,
    /// The commit it measured.
    pub head_sha: String,
}
// llmlint: ignore-end[invalid_states_unrepresentable]

impl Rolled {
    /// Each entry key it states, and each commit it names outside [`Rolled::commits`]: what a
    /// reader downloads, looks up or lists back to.
    fn references(&self) -> impl Iterator<Item = &str> {
        let checkpoint = self.checkpoint.iter().flat_map(|checkpoint| {
            let entry = match checkpoint {
                RolledCheckpoint::ThisBundle { .. } => None,
                RolledCheckpoint::Entry { entry, .. } => Some(entry.as_str()),
            };
            entry.into_iter().chain([checkpoint.sha()])
        });
        let skipped = self.commits.iter().filter_map(|commit| match &commit.push {
            Some(BasePush::Skipped { entry, .. }) => Some(entry.as_str()),
            _ => None,
        });
        let unplaced = self
            .unplaced
            .iter()
            .flat_map(|entry| [entry.entry.as_str(), entry.head_sha.as_str()]);
        let listed = [&self.listed.rolling, &self.listed.results];
        checkpoint
            .chain(skipped)
            .chain(unplaced)
            .chain(listed.into_iter().flatten().map(String::as_str))
            .chain(self.accounted.iter().map(String::as_str))
    }
}

impl RolledCheckpoint {
    /// Its newest commit's hash.
    #[must_use]
    pub fn sha(&self) -> &str {
        match self {
            Self::ThisBundle { sha, .. } | Self::Entry { sha, .. } => sha,
        }
    }

    /// Its newest commit, by its hash and time.
    #[must_use]
    pub fn commit(&self) -> Commit {
        match self {
            Self::ThisBundle { sha, committed_at }
            | Self::Entry {
                sha, committed_at, ..
            } => Commit::new(sha.clone(), "", "", *committed_at),
        }
    }

    /// The key of the rolling entry holding it, named by an update read from `entry`.
    #[must_use]
    pub fn entry<'a>(&'a self, entry: &'a str) -> &'a str {
        match self {
            Self::ThisBundle { .. } => entry,
            Self::Entry { entry, .. } => entry,
        }
    }
}

impl RolledCommit {
    /// `commit`, whose push saved `push`.
    #[must_use]
    pub fn new(commit: Commit, push: Option<BasePush>) -> Self {
        Self {
            sha: commit.sha,
            summary: commit.summary,
            author: commit.author,
            committed_at: commit.committed_at,
            url: commit.url,
            push,
        }
    }

    /// The commit itself.
    #[must_use]
    pub fn commit(&self) -> Commit {
        Commit {
            sha: self.sha.clone(),
            summary: self.summary.clone(),
            author: self.author.clone(),
            committed_at: self.committed_at,
            url: self.url.clone(),
        }
    }
}

impl HistoryUpdate {
    /// Why this update does not hold together, so that no reader folds it; `None` when it does.
    #[must_use]
    pub fn problem(&self) -> Option<String> {
        let Some(rolled) = &self.rolled else {
            return (self.schema_version != FILLED_SCHEMA_VERSION).then(|| {
                format!(
                    "it rolls nothing forward under schema_version {}, not {FILLED_SCHEMA_VERSION}",
                    self.schema_version
                )
            });
        };
        if self.schema_version != UPDATE_SCHEMA_VERSION {
            return Some(format!(
                "it rolls forward under schema_version {}, not {UPDATE_SCHEMA_VERSION}",
                self.schema_version
            ));
        }
        if rolled.references().any(|named| named.trim().is_empty()) {
            return Some("it names an entry or a commit by a blank reference".into());
        }
        let mut seen: HashSet<&str> = rolled
            .checkpoint
            .iter()
            .map(RolledCheckpoint::sha)
            .collect();
        if let Some(twice) = rolled
            .commits
            .iter()
            .find(|commit| commit.sha.trim().is_empty() || !seen.insert(&commit.sha))
        {
            return Some(format!("it lists commit {:?} twice or blank", twice.sha));
        }
        if matches!(rolled.checkpoint, Some(RolledCheckpoint::ThisBundle { .. }))
            && !rolled.commits.is_empty()
        {
            return Some("it lists commits after the checkpoint of its own push".into());
        }
        let last = rolled
            .commits
            .last()
            .map(|commit| commit.sha.as_str())
            .or(rolled.checkpoint.as_ref().map(RolledCheckpoint::sha));
        if last != Some(self.head_sha.as_str()) {
            return Some(format!(
                "it does not end at its own commit, {}",
                self.head_sha
            ));
        }
        let own = rolled
            .commits
            .last()
            .and_then(|commit| commit.push.as_ref());
        match own {
            Some(BasePush::Run { run, .. })
                if run.run.repository != self.repository || run.run.base_ref != self.base_ref =>
            {
                Some(format!(
                    "it is of {} {}, and its own run of {} {}",
                    self.repository, self.base_ref, run.run.repository, run.run.base_ref
                ))
            }
            _ => None,
        }
    }

    /// The base pushes it rolls forward that saved a result: what a reader's
    /// `checkpoints.fold_limit` is held against.
    #[must_use]
    pub fn pushes(&self) -> usize {
        self.rolled.as_ref().map_or(0, |rolled| {
            rolled
                .commits
                .iter()
                .filter(|commit| commit.push.is_some())
                .count()
        })
    }

    /// Whether this update, read from rolling entry `entry`, rolls the history forward over
    /// every entry a reader listed: `listed`, newest first, `whole` when it holds every one.
    /// It does not where another push's entry is unaccounted for, or where the listing does
    /// not reach back to the newest entry the push itself listed, as one that cannot be ruled
    /// out may lie between.
    #[must_use]
    pub fn covers(&self, entry: &str, listed: &[ListedEntry], whole: bool) -> bool {
        self.rolled.as_ref().is_some_and(|rolled| {
            covers(
                &rolled.accounted,
                rolled.listed.rolling.as_deref(),
                &self.base_ref,
                entry,
                (listed, whole),
            )
        })
    }

    /// Why a reader folding at most `fold_limit` pushes does not fold it; `None` when it does.
    #[must_use]
    pub fn past_fold_limit(&self, fold_limit: usize) -> Option<PastFoldLimit> {
        let checkpoint = self.rolled.as_ref()?.checkpoint.as_ref();
        (self.pushes() > fold_limit).then(|| {
            PastFoldLimit::new(
                self.pushes(),
                fold_limit,
                checkpoint.map(RolledCheckpoint::commit),
            )
        })
    }

    /// The pushes it rolls forward, oldest first, each as [`fold`](super::fold) folds it, but
    /// one whose run is not a valid run of its commit, which no history holds. A run of
    /// another repository or branch than the checkpoint's is left out by the fold itself.
    pub(super) fn updates(&self) -> Vec<Update> {
        let commits = self
            .rolled
            .as_ref()
            .map_or(&[][..], |rolled| &rolled.commits);
        commits
            .iter()
            .filter_map(|commit| {
                let Some(BasePush::Run { run, filled }) = &commit.push else {
                    return None;
                };
                // llmlint: ignore[boundary_inputs_validated] An earlier push's run is not held to this update's repository name, which is the newest push's own: a repository renamed between two pushes saved both, and a history read whole folds the first and leaves out what does not follow it, which this gives alike. The push's own run is held to it by `problem`.
                let valid = run.run.head_sha == commit.sha
                    && crate::comparison::validate_run(&run.run).is_ok();
                let filled = if commit.sha == self.head_sha {
                    &self.filled
                } else {
                    filled
                };
                valid.then(|| Update::new(run.as_ref().clone(), filled.clone()))
            })
            .collect()
    }

    /// The commits it rolls forward, oldest first.
    pub(super) fn commits(&self) -> Vec<Commit> {
        self.rolled.as_ref().map_or_else(Vec::new, |rolled| {
            rolled.commits.iter().map(RolledCommit::commit).collect()
        })
    }
}

/// [`HistoryUpdate::covers`] of an update that accounts for `accounted`, and for every entry
/// up to `reached`.
pub(super) fn covers(
    accounted: &[String],
    reached: Option<&str>,
    base_ref: &str,
    entry: &str,
    (listed, whole): (&[ListedEntry], bool),
) -> bool {
    let all_seen = whole || reached.is_some_and(|key| listed.iter().any(|entry| entry.key == key));
    let accounted: HashSet<&str> = accounted.iter().map(String::as_str).collect();
    all_seen
        && listed
            .iter()
            .filter(|other| other.branch == base_ref && other.key != entry)
            .all(|other| accounted.contains(other.key.as_str()))
}

/// `update`, a rolling one, folded onto `checkpoint`, the one it names, oldest push first: the
/// history [`fold`](super::fold) gives of the same pushes. A push whose filled runs cannot be
/// folded is folded without them, and one whose own run cannot be, not at all.
///
/// # Errors
/// When `update` does not hold together ([`HistoryUpdate::problem`]), rolls nothing forward,
/// or names a checkpoint `checkpoint` is not; or nothing could be folded and there is no
/// checkpoint.
pub fn fold_rolled(
    checkpoint: Option<&HistoryPack>,
    update: &HistoryUpdate,
) -> Result<Folded, PackError> {
    if let Some(problem) = update.problem() {
        return Err(refused(problem));
    }
    let Some(rolled) = &update.rolled else {
        return Err(refused("it rolls nothing forward"));
    };
    let named = rolled.checkpoint.as_ref().map(RolledCheckpoint::sha);
    let given = checkpoint.map(HistoryPack::commits);
    let given = given.as_ref().and_then(|commits| commits.last());
    if given.map(|commit| commit.sha.as_str()) != named {
        return Err(refused(format!(
            "it follows {}, not {}",
            named.map_or("no checkpoint".into(), |sha| format!(
                "the checkpoint of {sha}"
            )),
            given.map_or("none".into(), |commit| format!("that of {}", commit.sha)),
        )));
    }
    let commits = update.commits();
    let mut packed = None;
    let mut folded = 0;
    for push in update.updates() {
        let onto = packed
            .as_ref()
            .map(|packed: &super::Packed| &packed.history)
            .or(checkpoint);
        if let Some(next) = fold_push(onto, &push, &commits) {
            packed = Some(next);
            folded += 1;
        }
    }
    match (packed, checkpoint) {
        (Some(packed), _) => Ok(Folded { packed, folded }),
        (None, Some(checkpoint)) => super::fold(Some(checkpoint), &[], &commits),
        (None, None) => Err(refused("it holds no run and names no checkpoint")),
    }
}
