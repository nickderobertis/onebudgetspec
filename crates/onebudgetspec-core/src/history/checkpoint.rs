//! A base branch's history as its newest *checkpoint* and the *updates* saved after it.
//!
//! A checkpoint is a compact history ([`HistoryPack`], saved as [`PACK_FILE`](super::PACK_FILE)
//! in the compact histories' artifact), however often it is written: every such file is one,
//! also those an earlier release wrote after every base push. An update is one base push's
//! results entry: its own run, [`RUN_FILE`](super::RUN_FILE), and, where that push measured
//! base commits missing from the history it read, [`UPDATE_FILE`] naming the runs it filled
//! in. [`updates_after`] chooses the updates that follow a checkpoint, and [`fold`] builds from
//! them the compact file the newest of those pushes would have saved had it written one: a
//! reader folds at most its `checkpoints.fold_limit` of them, and past it answers that the
//! history is unavailable ([`PastFoldLimit`]) rather than from part of them.
//!
//! A base push also saves its *rolling* update, everything since the newest checkpoint in one
//! file, as [`super::rolling`] says.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::pack::{PACK_LIMIT_BYTES, PackError, Packed, pack_append_shrinking_toward, refused};
use super::provider::ListedEntry;
use super::rolling::Rolled;
use super::{Commit, HistoryPack};
use crate::measured::MeasuredRun;

/// The file a base push saves beside its own run: in its results entry, the runs it filled
/// in; in its rolling entry, also every base push since the newest checkpoint.
pub const UPDATE_FILE: &str = "history-update.json";

/// The version of a [`HistoryUpdate`] that rolls the history forward from a checkpoint.
pub const UPDATE_SCHEMA_VERSION: u32 = 2;

/// The version of a [`HistoryUpdate`] naming only the runs its push filled in: what a results
/// entry holds, and all an earlier release wrote.
pub const FILLED_SCHEMA_VERSION: u32 = 1;

// llmlint: ignore-block[invalid_states_unrepresentable] `{schema_version, repository, base_ref, head_sha, filled}` is the `history-update` shape the checkpoint contract fixes for the plugin and the action, which import this type; the repository, branch and commit are as the push's own `budget-run.json` names them, and a reader holds `schema_version` and `head_sha` to the entry it came from, and all of it to `HistoryUpdate::problem`, before folding it.
/// The `history-update` document a base push saves beside its own run as [`UPDATE_FILE`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(title = "history-update")]
pub struct HistoryUpdate {
    /// `2` with `rolled`, `1` without.
    #[schemars(schema_with = "update_version_schema")]
    pub schema_version: u32,
    /// The repository, as the push's own run names it.
    pub repository: String,
    /// The base branch it was pushed to.
    pub base_ref: String,
    /// The commit the push measured, its own run's.
    pub head_sha: String,
    /// The runs it measured for base commits missing from the history it read, oldest
    /// first.
    pub filled: Vec<MeasuredRun>,
    /// Every base commit since the newest checkpoint, the push's own last; absent from a
    /// results entry's update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rolled: Option<Rolled>,
}
// llmlint: ignore-end[invalid_states_unrepresentable]

fn update_version_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": "integer",
        "enum": [FILLED_SCHEMA_VERSION, UPDATE_SCHEMA_VERSION]
    })
}

impl HistoryUpdate {
    /// The update of a push of `repository`'s `base_ref` at `head_sha` that filled in `filled`,
    /// oldest first.
    #[must_use]
    pub fn new(
        repository: impl Into<String>,
        base_ref: impl Into<String>,
        head_sha: impl Into<String>,
        filled: Vec<MeasuredRun>,
    ) -> Self {
        Self {
            schema_version: FILLED_SCHEMA_VERSION,
            repository: repository.into(),
            base_ref: base_ref.into(),
            head_sha: head_sha.into(),
            filled,
            rolled: None,
        }
    }

    /// This update, rolling the history forward as `rolled` says.
    #[must_use]
    pub fn rolling(mut self, rolled: Rolled) -> Self {
        self.schema_version = UPDATE_SCHEMA_VERSION;
        self.rolled = Some(rolled);
        self
    }
}

/// One base push as [`fold`] folds it: its own run, and the runs it filled in, oldest first.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    /// The push's own run.
    pub run: MeasuredRun,
    /// The runs it filled in for base commits missing from the history it read, oldest
    /// first; empty for an entry with no [`UPDATE_FILE`].
    pub filled: Vec<MeasuredRun>,
}

impl Update {
    /// The push that saved `run` and filled in `filled`.
    #[must_use]
    pub fn new(run: MeasuredRun, filled: Vec<MeasuredRun>) -> Self {
        Self { run, filled }
    }
}

/// What [`fold`] built, and how many updates it folded.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct Folded {
    /// The compact file, and what it left out for size, as the newest folded push's
    /// [`pack_append`](super::pack_append) gives them.
    pub packed: Packed,
    /// The updates folded.
    pub folded: usize,
}

/// The updates among `entries` that follow `checkpoint`: each entry saved by a run of the
/// checkpoint's base branch whose head is one of `commits` (the branch's commits, oldest
/// first, as [`pack_append`](super::pack_append) takes them) newer than the checkpoint's newest commit, the newest
/// entry of a commit listed twice, oldest first in the branch's commit order. A checkpoint
/// whose newest commit `commits` does not list is taken to be older than every one it does.
///
/// `entries` are the listing of the results artifact of the checkpoint's own repository: a
/// fork's run saves none of them. A reader compares how many there are with its fold limit
/// before downloading any.
#[must_use]
pub fn updates_after(
    checkpoint: &HistoryPack,
    entries: &[ListedEntry],
    commits: &[Commit],
) -> Vec<ListedEntry> {
    let newest = checkpoint.commits().last().map(|commit| commit.sha.clone());
    chosen_updates(checkpoint.base_ref(), newest.as_deref(), entries, commits)
        .into_iter()
        .cloned()
        .collect()
}

/// [`updates_after`] of the checkpoint whose newest commit is `after` and whose branch is
/// `base_ref`, every commit counting as after it when there is none: how the store chooses
/// them from a checkpoint it has not parsed, or from none.
pub(super) fn chosen_updates<'e>(
    base_ref: &str,
    after: Option<&str>,
    entries: impl IntoIterator<Item = &'e ListedEntry>,
    commits: &[Commit],
) -> Vec<&'e ListedEntry> {
    let start = after
        .and_then(|sha| commits.iter().position(|commit| commit.sha == sha))
        .map_or(0, |at| at + 1);
    let mut newest: HashMap<&str, &ListedEntry> = HashMap::new();
    for entry in entries.into_iter().filter(|entry| entry.branch == base_ref) {
        let kept = newest.entry(entry.head_sha.as_str()).or_insert(entry);
        if (entry.created_at, &entry.key) > (kept.created_at, &kept.key) {
            *kept = entry;
        }
    }
    commits
        .get(start..)
        .unwrap_or_default()
        .iter()
        .filter_map(|commit| newest.get(commit.sha.as_str()).copied())
        .collect()
}

/// `updates`, oldest first, folded onto `checkpoint`: for each, the [`pack_append`](super::pack_append) its push
/// makes, of the runs it filled in and then its own, over `commits` (oldest first, as
/// [`pack_append`](super::pack_append) takes them) up to its own head, each onto the file the one before built.
/// The file is the one the newest push would have saved writing one per push. With no update
/// it is `checkpoint` itself.
///
/// # Errors
/// As [`pack_append`](super::pack_append); an update whose head `commits` does not list; and neither a checkpoint
/// nor an update, which leaves a file of no repository. Nothing is folded.
pub fn fold(
    checkpoint: Option<&HistoryPack>,
    updates: &[Update],
    commits: &[Commit],
) -> Result<Folded, PackError> {
    fold_shrinking_toward(checkpoint, updates, commits, PACK_LIMIT_BYTES)
}

/// [`fold`], each push's file shrunk toward `limit` bytes as
/// [`pack_append_shrinking_toward`] shrinks it, as a push writing toward `limit` would have.
///
/// # Errors
/// As [`fold`].
pub(crate) fn fold_shrinking_toward(
    checkpoint: Option<&HistoryPack>,
    updates: &[Update],
    commits: &[Commit],
    limit: usize,
) -> Result<Folded, PackError> {
    let mut packed: Option<Packed> = None;
    for update in updates {
        let head = &update.run.run.head_sha;
        let at = commits
            .iter()
            .position(|commit| commit.sha == *head)
            .ok_or_else(|| {
                refused(format!(
                    "the base branch's commits do not list {head}, an update's head"
                ))
            })?;
        let mut runs = update.filled.clone();
        runs.push(update.run.clone());
        let previous = packed.as_ref().map(|packed| &packed.history).or(checkpoint);
        packed = Some(pack_append_shrinking_toward(
            previous,
            &runs,
            &commits[..=at],
            limit,
        )?);
    }
    let packed = match (packed, checkpoint) {
        (Some(packed), _) => packed,
        (None, Some(checkpoint)) => Packed {
            history: checkpoint.clone(),
            notes: Vec::new(),
        },
        (None, None) => return Err(refused("there is no checkpoint and no update to fold")),
    };
    Ok(Folded {
        packed,
        folded: updates.len(),
    })
}

/// `update` folded onto `pack` over `commits`, oldest first: without its filled runs when
/// they cannot be folded, and `None` when its own cannot be either.
pub(super) fn fold_push(
    pack: Option<&HistoryPack>,
    update: &Update,
    commits: &[Commit],
) -> Option<Packed> {
    let alone = Update::new(update.run.clone(), Vec::new());
    fold(pack, std::slice::from_ref(update), commits)
        .or_else(|_| fold(pack, std::slice::from_ref(&alone), commits))
        .ok()
        .map(|folded| folded.packed)
}

/// A checkpoint as a history document names it: its newest commit's hash and time.
#[derive(Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "CheckpointCommit")]
#[serde(deny_unknown_fields)]
struct CheckpointWire {
    /// The checkpoint's newest commit.
    sha: String,
    /// When that commit was committed.
    committed_at: DateTime<Utc>,
}

#[allow(clippy::ref_option)] // serde's `serialize_with` hands the field over by reference.
fn serialize_checkpoint<S: Serializer>(
    checkpoint: &Option<Commit>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    checkpoint
        .as_ref()
        .map(|commit| CheckpointWire {
            sha: commit.sha.clone(),
            committed_at: commit.committed_at,
        })
        .serialize(serializer)
}

fn deserialize_checkpoint<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Commit>, D::Error> {
    Ok(Option::<CheckpointWire>::deserialize(deserializer)?
        .map(|wire| Commit::new(wire.sha, "", "", wire.committed_at)))
}

// llmlint: ignore-block[invalid_states_unrepresentable] `{after_checkpoint, fold_limit, checkpoint}` and `{checkpoint}` are the `past_fold_limit` and `listing_incomplete` shapes the checkpoint contract fixes, public fields and constructor alike, for the plugin, which reports them with its own counts, and every history document carries them as written; this library builds a `PastFoldLimit` only where the store's `following` finds more updates than the resolved `checkpoints.fold_limit`, which `CheckpointSetup` keeps at least 1.
/// Why a unit's history is unavailable: more updates follow its newest checkpoint than its
/// reader's `checkpoints.fold_limit` folds. None is folded and it holds no rows until the next
/// base push writes a checkpoint.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PastFoldLimit {
    /// The updates after the newest checkpoint; with no checkpoint, every update listed.
    pub after_checkpoint: usize,
    /// The reader's `checkpoints.fold_limit`.
    pub fold_limit: usize,
    /// The newest checkpoint's newest commit, by its hash and time; `null` with none.
    #[serde(
        serialize_with = "serialize_checkpoint",
        deserialize_with = "deserialize_checkpoint"
    )]
    #[schemars(with = "Option<CheckpointWire>")]
    pub checkpoint: Option<Commit>,
}

impl PastFoldLimit {
    /// `after_checkpoint` updates after `checkpoint`, past `fold_limit`.
    #[must_use]
    pub fn new(after_checkpoint: usize, fold_limit: usize, checkpoint: Option<Commit>) -> Self {
        Self {
            after_checkpoint,
            fold_limit,
            checkpoint,
        }
    }
}

/// Why a unit's history is unavailable: the provider's listing of its base pushes stopped
/// before it reached every one after the checkpoint, so updates may be missing. None is
/// folded until a listing is complete.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListingIncomplete {
    /// The newest checkpoint's newest commit, by its hash and time; `null` with none.
    #[serde(
        serialize_with = "serialize_checkpoint",
        deserialize_with = "deserialize_checkpoint"
    )]
    #[schemars(with = "Option<CheckpointWire>")]
    pub checkpoint: Option<Commit>,
}
// llmlint: ignore-end[invalid_states_unrepresentable]

impl ListingIncomplete {
    /// A listing that stopped short after `checkpoint`.
    #[must_use]
    pub fn new(checkpoint: Option<Commit>) -> Self {
        Self { checkpoint }
    }
}
/// Why a unit's history is unavailable, as a reader of the cache found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Unavailable {
    /// More updates than the fold limit follow the newest checkpoint.
    PastFoldLimit(PastFoldLimit),
    /// The listing of base pushes is incomplete.
    ListingIncomplete(ListingIncomplete),
}

impl Unavailable {
    /// One line saying why `unit`'s history is unavailable, as text prints it.
    pub(crate) fn line(&self, unit: &str) -> String {
        match self {
            Self::PastFoldLimit(past) => past.line(unit),
            Self::ListingIncomplete(incomplete) => incomplete.line(unit),
        }
    }
}

impl PastFoldLimit {
    /// One line saying `unit`'s history is unavailable, how many base commits follow its
    /// newest checkpoint, and that the next base push writes one.
    #[must_use]
    pub fn line(&self, unit: &str) -> String {
        let count = self.after_checkpoint;
        let commits = if count == 1 { "commit" } else { "commits" };
        let follow = match &self.checkpoint {
            Some(commit) => format!(
                "{count} base {commits} {} its newest checkpoint, {},",
                if count == 1 { "follows" } else { "follow" },
                short(&commit.sha)
            ),
            None => format!("{count} base {commits} and no checkpoint,"),
        };
        format!(
            "{unit}: history unavailable: {follow} more than the {} a reader folds; the next base push writes a checkpoint",
            self.fold_limit
        )
    }
}

impl ListingIncomplete {
    /// One line saying `unit`'s history is unavailable because its listing of base pushes is
    /// incomplete.
    #[must_use]
    pub fn line(&self, unit: &str) -> String {
        match &self.checkpoint {
            Some(commit) => format!(
                "{unit}: history unavailable: its listing of base pushes after its newest checkpoint, {}, is incomplete",
                short(&commit.sha)
            ),
            None => format!(
                "{unit}: history unavailable: its listing of base pushes is incomplete, and it has no checkpoint"
            ),
        }
    }
}

/// A commit's hash as text names it: its first 12 digits.
fn short(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

/// A JSON document read with every number from its text with correct rounding, as the
/// compact history reads its own figures: what an update's runs are read as before they are
/// folded into one, so that each figure folds as its push wrote it.
enum ExactJson {
    Value(serde_json::Value),
    Array(Vec<ExactJson>),
    Object(Vec<(String, ExactJson)>),
}

impl<'de> Deserialize<'de> for ExactJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        let raw = Box::<serde_json::value::RawValue>::deserialize(deserializer)?;
        let text = raw.get().trim();
        let parsed = match text.as_bytes().first() {
            Some(b'{') => {
                serde_json::from_str::<std::collections::BTreeMap<String, ExactJson>>(text)
                    .map(|fields| Self::Object(fields.into_iter().collect()))
            }
            Some(b'[') => serde_json::from_str::<Vec<ExactJson>>(text).map(Self::Array),
            Some(b'-' | b'0'..=b'9') if text.contains(['.', 'e', 'E']) => text
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(|number| Self::Value(serde_json::Value::Number(number)))
                .ok_or_else(|| serde_json::Error::custom(format!("{text} is not a finite number"))),
            _ => serde_json::from_str::<serde_json::Value>(text).map(Self::Value),
        };
        parsed.map_err(D::Error::custom)
    }
}

impl ExactJson {
    fn into_value(self) -> serde_json::Value {
        match self {
            Self::Value(value) => value,
            Self::Array(items) => {
                serde_json::Value::Array(items.into_iter().map(Self::into_value).collect())
            }
            Self::Object(fields) => serde_json::Value::Object(
                fields
                    .into_iter()
                    .map(|(key, value)| (key, value.into_value()))
                    .collect(),
            ),
        }
    }
}

/// `bytes` read as a `T`, every figure from its text with correct rounding.
///
/// # Errors
/// When `bytes` are not JSON, or not a `T`.
pub(crate) fn read_exactly<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
) -> Result<T, serde_json::Error> {
    serde_json::from_value(serde_json::from_slice::<ExactJson>(bytes)?.into_value())
}
