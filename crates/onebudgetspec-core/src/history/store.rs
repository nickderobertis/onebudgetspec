//! Reading what the cache holds, and fetching from the provider what it does not: each
//! thing once, also when several programs want it at the same moment.
//!
//! Every provider request whose answer the cache keeps (a listing, an entry, a list of
//! commits) is made under a claim on its key: a program reads the key, claims it when
//! something is missing, and once granted reads it again before asking. It stores the answer
//! and then releases the claim, renewing it every [`RENEW_EVERY`] while it fetches. A program
//! that finds a claim held waits, says so once, and uses what the other stored; if the other
//! stored nothing, the claim comes to it and it asks for itself. No program waits for one
//! claim while it holds another. A listing is stored with the time it was made, so a
//! program that had to wait uses the one that finished meanwhile, and one that starts after
//! it finished looks again; a stored listing only ever adds entries.
//!
//! The cache keys, under [`KEY_LAYOUT`], are a repository's listing of each artifact, each
//! entry fetched, the commits of a branch, the changes asked about that have no result yet,
//! the history folded from a checkpoint and the updates after it, and the derived file
//! ([`Held`]) a query reads.
//!
//! A CI unit's history is its newest rolling entry's update and the checkpoint that names
//! ([`super::rolling`]), read from one listing of the newest of them. Where that update is
//! missing, does not read or does not account for every entry listed, the history is read
//! whole: its newest checkpoint, from a rolling entry or the compact histories' artifact, and
//! the base pushes' results entries after it, chosen as [`super::updates_after`] chooses them
//! and folded as [`super::fold`] folds them while there are no more than the store's fold
//! limit. Only a listing of results the provider answered whole, or one holding an entry for
//! every base commit after the checkpoint, is folded from; otherwise, and past the limit, the
//! unit's history is unavailable and nothing is downloaded for it. A unit with no checkpoint
//! reads its newest 20-commit file as before, or with none folds every listed update.

use std::collections::{BTreeSet, HashSet};
use std::fmt::{self, Write as _};
use std::fs;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::cache::{
    CLAIM_SECONDS, Cache, CacheError, CachedValue, ClaimState, HostCache, Mark, ProgramCache,
};
use super::checkpoint::{
    FILLED_SCHEMA_VERSION, HistoryUpdate, ListingIncomplete, PastFoldLimit, UPDATE_FILE,
    Unavailable, Update, chosen_updates, fold_push, read_exactly,
};
use super::derived::{Held, Opened};
use super::provider::{
    CommitsQuery, Cost, EntriesQuery, ListedCommit, ListedEntry, ProgramProvider, Provider,
    ProviderError,
};
use super::setup::{CacheChoice, DEFAULT_FOLD_LIMIT, HistorySetup, Measurements, Unit};
use super::{Base, Commit, HistoryPack, PACK_FILE, SavedRuns};
use crate::measured::MeasuredRun;

mod roll;
mod rolled;

pub use roll::{Push, PushListings, RolledPush, read_run, roll, roll_listed};
use rolled::Standing;

/// The version of the keys this library stores under; a later one reads none of these.
pub const KEY_LAYOUT: &str = "v1";
/// A results entry's 20-commit file.
pub const ROLLING_FILE: &str = "rolling-history.json";
/// A results entry's own run.
pub const RUN_FILE: &str = "budget-run.json";
/// How often a holder renews its claim while it fetches.
pub const RENEW_EVERY: Duration = Duration::from_secs(5);
/// How often a program waiting for a claim looks again.
const POLL: Duration = Duration::from_millis(150);

/// Why history could not be read or fetched.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryError {
    /// What went wrong.
    pub reason: String,
}

impl HistoryError {
    pub(super) fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

impl fmt::Display for HistoryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.reason)
    }
}

impl std::error::Error for HistoryError {}

impl From<CacheError> for HistoryError {
    fn from(error: CacheError) -> Self {
        Self::new(error.reason)
    }
}

impl From<ProviderError> for HistoryError {
    fn from(error: ProviderError) -> Self {
        Self::new(error.reason)
    }
}

/// A provider and a cache, and what to say while waiting for another program.
pub struct Store {
    provider: Box<dyn Provider>,
    cache: Box<dyn Cache>,
    /// The host cache's files, read a part at a time, when `cache` is the host cache.
    host: Option<HostCache>,
    notice: Box<dyn Fn(&str) + Send + Sync>,
    working_directory: PathBuf,
    spent: Mutex<Cost>,
    /// The most updates after a checkpoint it folds, `checkpoints.fold_limit`.
    fold_limit: usize,
}

impl fmt::Debug for Store {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Store")
            .field("working_directory", &self.working_directory)
            .finish_non_exhaustive()
    }
}

impl Store {
    /// Ask `provider` and keep its answers in `cache`, saying on standard error when it
    /// waits for another program; a folder or checkout named relatively is found from the
    /// process's working directory.
    #[must_use]
    pub fn new(provider: impl Provider + 'static, cache: impl Cache + 'static) -> Self {
        let host = (&cache as &dyn std::any::Any)
            .downcast_ref::<HostCache>()
            .map(|host| HostCache::new(host.directory()));
        Self {
            provider: Box::new(provider),
            cache: Box::new(cache),
            host,
            notice: Box::new(|line| eprintln!("onebudgetspec: {line}")),
            working_directory: std::env::current_dir().unwrap_or_default(),
            spent: Mutex::new(Cost::default()),
            fold_limit: DEFAULT_FOLD_LIMIT as usize,
        }
    }

    /// This store, folding at most `fold_limit` updates after a checkpoint, as
    /// `checkpoints.fold_limit` states it; past it a unit's history is unavailable.
    #[must_use]
    pub fn with_fold_limit(mut self, fold_limit: NonZeroU32) -> Self {
        self.fold_limit = usize::try_from(fold_limit.get()).unwrap_or(usize::MAX);
        self
    }

    /// The provider program and the cache `setup` names, under `environment`, finding a
    /// relative folder from `working_directory`, folding at most the `fold_limit` its
    /// `checkpoints` state.
    ///
    /// # Errors
    /// When `setup` names no program, or names the host cache and the environment names no
    /// directory for it.
    pub fn open(
        setup: &HistorySetup,
        environment: &[(String, String)],
        working_directory: impl Into<PathBuf>,
    ) -> Result<Self, HistoryError> {
        let provider = ProgramProvider::new(setup.provider.clone());
        let mut store = match &setup.cache {
            CacheChoice::Host => {
                let directory = HostCache::default_directory(environment).ok_or_else(|| {
                    HistoryError::new(
                        "the host cache has no directory: set ONEBUDGETSPEC_CACHE_DIR, or HOME (LOCALAPPDATA on Windows)",
                    )
                })?;
                Self::new(provider, HostCache::new(directory))
            }
            CacheChoice::Program { command } => {
                Self::new(provider, ProgramCache::new(command.clone()))
            }
        };
        store.working_directory = working_directory.into();
        Ok(store.with_fold_limit(setup.checkpoints.fold_limit()))
    }

    /// This store, saying `notice` in place of a line on standard error when it waits.
    #[must_use]
    pub fn with_notice(mut self, notice: impl Fn(&str) + Send + Sync + 'static) -> Self {
        self.notice = Box::new(notice);
        self
    }

    /// What every provider request this store made has cost so far.
    #[must_use]
    pub fn spent(&self) -> Cost {
        *self.spent.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn spend(&self, cost: Cost) {
        let mut spent = self.spent.lock().unwrap_or_else(PoisonError::into_inner);
        *spent = *spent + cost;
    }

    /// The units `named` picks: each one `setup` lists by that repository, else a unit of
    /// that repository with every default. With none named, every unit `setup` lists, or
    /// when it lists none, the repository of the working directory, as the provider names
    /// it.
    ///
    /// # Errors
    /// When the provider must name the working directory's repository and cannot.
    pub fn units(&self, setup: &HistorySetup, named: &[String]) -> Result<Vec<Unit>, HistoryError> {
        if !named.is_empty() {
            return Ok(named
                .iter()
                .map(|name| {
                    setup
                        .repositories
                        .iter()
                        .find(|unit| unit.repository == *name)
                        .cloned()
                        .unwrap_or_else(|| Unit::new(name.clone()))
                })
                .collect());
        }
        if !setup.repositories.is_empty() {
            return Ok(setup.repositories.clone());
        }
        let workspace = self.provider.workspace(&self.working_directory)?;
        Ok(vec![Unit::new(workspace.repository)])
    }

    /// The checkout of the working directory, as the provider describes it.
    ///
    /// # Errors
    /// When the provider cannot say.
    pub fn workspace(&self) -> Result<super::provider::Workspace, HistoryError> {
        Ok(self.provider.workspace(&self.working_directory)?)
    }

    /// `path`, found from the working directory when it is relative.
    #[must_use]
    pub fn resolve(&self, path: &Path) -> PathBuf {
        self.working_directory.join(path)
    }
}

/// What [`refresh`] did for one unit.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refreshed {
    /// The unit's repository.
    pub repository: String,
    /// The base runs now held.
    pub runs: usize,
    /// What its provider requests cost.
    pub cost: Cost,
    /// The changes asked about whose results this refresh found.
    pub found: Vec<String>,
    /// The changes asked about that still have no result.
    pub waiting: Vec<String>,
}

/// Look for newer results of each of `units` and store them, then hold each one's derived
/// file current. A change asked about by [`change_result`] or [`held_change_result`] that has
/// no result yet, or whose result measured nothing, is looked for again here.
///
/// # Errors
/// When the provider or the cache fails; what was stored before stays.
pub fn refresh(store: &Store, units: &[Unit]) -> Result<Vec<Refreshed>, HistoryError> {
    units.iter().try_for_each(checked)?;
    units
        .iter()
        .map(|unit| {
            let before = store.spent();
            let started = Utc::now();
            let reader = Reader { store, unit };
            reader.look_all(started)?;
            let (found, waiting) = reader.look_for_changes(started)?;
            let held = reader.held_opened()?;
            let after = store.spent();
            Ok(Refreshed {
                repository: unit.repository.clone(),
                runs: held.commits().len(),
                cost: after.since(before),
                found,
                waiting,
            })
        })
        .collect()
}

/// What the cache holds of `unit`, from its derived file, rebuilt from the entries held
/// with no provider request when that is missing, unreadable, of another layout or behind.
/// A unit never held is fetched once first.
///
/// # Errors
/// When the provider or the cache fails.
pub fn held(store: &Store, unit: &Unit) -> Result<Held, HistoryError> {
    checked(unit)?;
    let reader = Reader { store, unit };
    if !reader.ever_held()? {
        reader.look_all(Utc::now())?;
    }
    reader.held_now()
}

/// What the cache holds of `unit`, as [`held`] gives it, but with its budgets read from its
/// derived file one at a time as a question works them out, never whole; where what is
/// read of it does not hold together ([`Held::is_damaged`]), [`held_rebuilt`] gives it
/// again.
///
/// # Errors
/// As [`held`].
pub(crate) fn held_opened(store: &Store, unit: &Unit) -> Result<Held, HistoryError> {
    checked(unit)?;
    let reader = Reader { store, unit };
    if !reader.ever_held()? {
        reader.look_all(Utc::now())?;
    }
    reader.held_opened()
}

/// What the cache holds of `unit`, rebuilt from the entries held whatever its derived file
/// holds, with no provider request, and stored.
///
/// # Errors
/// When the cache fails.
pub(crate) fn held_rebuilt(store: &Store, unit: &Unit) -> Result<Held, HistoryError> {
    checked(unit)?;
    Reader { store, unit }.held_rebuilt()
}

/// The result a change at `head_sha` saved, from the cache, else from the provider. When it
/// has none yet, the change is remembered, and every [`refresh`] of its repository looks
/// for it again; "no result" is never kept as an answer.
///
/// # Errors
/// When `head_sha` is blank, which no saved run names, before anything is asked or
/// remembered; when the provider or the cache fails, or the result saved does not parse.
pub fn change_result(
    store: &Store,
    unit: &Unit,
    head_sha: &str,
) -> Result<Option<MeasuredRun>, HistoryError> {
    checked(unit)?;
    if head_sha.trim().is_empty() {
        return Err(HistoryError::new(format!(
            "a change of {} is named by its commit, and none was given",
            unit.repository
        )));
    }
    let reader = Reader { store, unit };
    let Measurements::Ci { artifact, .. } = &unit.measurements else {
        return Err(HistoryError::new(format!(
            "{} keeps its measurements in a folder, which holds no change's result",
            unit.repository
        )));
    };
    let mut listing = reader.listing(artifact)?;
    if listing.is_none()
        || listing
            .as_ref()
            .and_then(|l| run_entry(l, head_sha))
            .is_none()
    {
        listing = Some(reader.look(artifact, Utc::now())?);
    }
    if let Some(entry) = listing
        .as_ref()
        .and_then(|listing| run_entry(listing, head_sha))
    {
        let bundle = reader.whole(&entry.key, reader.entry(&entry.key)?)?;
        return reader.run_of(&entry.key, head_sha, &bundle).map(Some);
    }
    reader.remember(head_sha)?;
    Ok(None)
}

/// The result a change at `head_sha` saved, as [`change_result`] gives it, but looking for
/// it only in the listing the cache holds: a change the cache has not seen listed is
/// remembered for the next [`refresh`] and answered `None` with no request. Only a
/// repository the cache has never listed, or whose results the last [`refresh`] did not need
/// to list, is listed first, and an entry listed but never fetched is fetched once.
///
/// # Errors
/// As [`change_result`].
pub fn held_change_result(
    store: &Store,
    unit: &Unit,
    head_sha: &str,
) -> Result<Option<MeasuredRun>, HistoryError> {
    checked(unit)?;
    let reader = Reader { store, unit };
    if let Measurements::Ci { artifact, .. } = &unit.measurements
        && !head_sha.trim().is_empty()
        && let Some(listing) = reader.results_as_refreshed(artifact)?
    {
        if let Some(entry) = run_entry(&listing, head_sha) {
            let bundle = reader.whole(&entry.key, reader.entry(&entry.key)?)?;
            let run = reader.run_of(&entry.key, head_sha, &bundle)?;
            return reader.awaiting_unmeasured(head_sha, run).map(Some);
        }
        reader.remember(head_sha)?;
        return Ok(None);
    }
    match change_result(store, unit, head_sha)? {
        Some(run) => reader.awaiting_unmeasured(head_sha, run).map(Some),
        None => Ok(None),
    }
}

/// The head of the newest result saved by a run of branch `reference`, which names a change
/// asked about with no head, as the listing the cache holds names it: a repository the
/// cache has never listed, or whose results the last [`refresh`] did not need to list, is
/// listed first; else nothing is asked, and a branch no listed
/// result names, or the base branch, is `None`, which the next [`refresh`] may change.
///
/// # Errors
/// As [`change_result`].
pub fn held_branch_head(
    store: &Store,
    unit: &Unit,
    reference: &str,
) -> Result<Option<String>, HistoryError> {
    checked(unit)?;
    let reader = Reader { store, unit };
    let Measurements::Ci { artifact, .. } = &unit.measurements else {
        return Ok(None);
    };
    if reference.trim().is_empty() || reference == unit.base_ref {
        return Ok(None);
    }
    let listing = match reader.results_as_refreshed(artifact)? {
        Some(listing) => listing,
        None => reader.look(artifact, Utc::now())?,
    };
    Ok(listing
        .entries
        .iter()
        .filter(|entry| entry.branch == reference && !entry.head_sha.trim().is_empty())
        .max_by_key(|entry| entry.created_at)
        .map(|entry| entry.head_sha.clone()))
}

/// When the cache last looked for `unit`'s newer results: when its stored listing of
/// rolling entries or compact histories, or for a folder its list of commits, was made; `None`
/// when it never looked. Reads the cache alone.
///
/// # Errors
/// When the cache fails.
pub fn refreshed_at(store: &Store, unit: &Unit) -> Result<Option<DateTime<Utc>>, HistoryError> {
    checked(unit)?;
    let reader = Reader { store, unit };
    Ok(match &unit.measurements {
        Measurements::Ci { history, .. } => reader
            .listing(history)?
            .and_then(|listing| listing.made_at)
            .max(reader.newest_rolling()?.and_then(|listing| listing.made_at)),
        Measurements::Folder { .. } => reader.commits()?.and_then(|c| c.made_at),
    })
}

fn measured_anything(run: &MeasuredRun) -> bool {
    run.run
        .results
        .results
        .iter()
        .any(|result| result.actual.is_some())
}

/// A unit that names something a provider can be asked about, or why not.
fn checked(unit: &Unit) -> Result<(), HistoryError> {
    unit.problem()
        .map_or(Ok(()), |reason| Err(HistoryError::new(reason)))
}

/// The newest entry saved by a run of `head_sha`.
fn run_entry<'a>(listing: &'a StoredListing, head_sha: &str) -> Option<&'a ListedEntry> {
    listing
        .entries
        .iter()
        .find(|entry| entry.head_sha == head_sha)
}

/// Whether every one of `names` says something and none is said twice: how a stored list of
/// keys or commit hashes is told from a damaged one.
pub(super) fn distinct_names<'a>(names: impl IntoIterator<Item = &'a str>) -> bool {
    let mut seen = HashSet::new();
    names
        .into_iter()
        .all(|name| !name.trim().is_empty() && seen.insert(name))
}

/// A listing as stored: every entry ever listed, newest key first, when it was made, the
/// newest key every older entry is known through, and the mark of the listing that reached
/// it. A listing the provider cut short adds what it listed and moves neither, so the next
/// look asks again from where the last whole one ended.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoredListing {
    made_at: Option<DateTime<Utc>>,
    revision: Option<String>,
    #[serde(default)]
    through: Option<String>,
    entries: Vec<ListedEntry>,
    /// Whether the provider's last answer was whole. One an earlier release stored, which
    /// says nothing of it, is read as whole, as that release read it.
    #[serde(default = "whole_by_default")]
    complete: Reach,
}

const fn whole_by_default() -> Reach {
    Reach::Whole
}

/// How far the provider's last listing answer reached, stored as the `complete` flag it
/// answered with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "bool", into = "bool")]
enum Reach {
    /// Every entry it holds.
    Whole,
    /// It stopped before its last entry; also what a listing never answered holds.
    #[default]
    CutShort,
}

impl Reach {
    const fn is_whole(self) -> bool {
        matches!(self, Self::Whole)
    }
}

impl From<bool> for Reach {
    fn from(complete: bool) -> Self {
        if complete {
            Self::Whole
        } else {
            Self::CutShort
        }
    }
}

impl From<Reach> for bool {
    fn from(reach: Reach) -> Self {
        reach.is_whole()
    }
}

/// A branch's commits as stored, newest first, when they were listed, and the newest commit
/// every older one is known through, which a listing cut short does not move.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoredCommits {
    made_at: Option<DateTime<Utc>>,
    #[serde(default)]
    through: Option<String>,
    commits: Vec<CommitDoc>,
    /// The commits of base pushes a listing was made for and did not hold.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sought: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CommitDoc {
    sha: String,
    summary: String,
    author: String,
    committed_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(default)]
    parents: Vec<String>,
}

impl CommitDoc {
    fn new(listed: ListedCommit) -> Self {
        Self {
            sha: listed.commit.sha,
            summary: listed.commit.summary,
            author: listed.commit.author,
            committed_at: listed.commit.committed_at,
            url: listed.commit.url,
            parents: listed.parents,
        }
    }

    fn commit(&self) -> Commit {
        Commit {
            sha: self.sha.clone(),
            summary: self.summary.clone(),
            author: self.author.clone(),
            committed_at: self.committed_at,
            url: self.url.clone(),
        }
    }
}

/// What a compact history entry covers, kept beside it so that choosing the entries a
/// history needs parses none: the commits of its runs, every commit it names, and when its
/// oldest run completed.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Summary {
    /// The SHA-256 of the compact history file it was worked out from and of what it says of
    /// it ([`Summary::sealed`]), so a summary beside another file, or one whose contents were
    /// damaged, is worked out again.
    #[serde(default)]
    seal: Option<String>,
    runs: Vec<String>,
    commits: Vec<String>,
    newest: Option<String>,
    oldest_completed: Option<DateTime<Utc>>,
    /// The base branch its compact history names, so that choosing entries parses no file.
    #[serde(default)]
    base_ref: Option<String>,
    /// When its newest commit was committed, which a history unavailable past it names.
    #[serde(default)]
    newest_committed_at: Option<DateTime<Utc>>,
}

impl StoredListing {
    /// The listing `bytes` hold; `None` when they do not parse, or name an entry with no
    /// key, branch or commit, as a provider's answer may not, or one key twice.
    fn read(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice::<Self>(bytes)
            .ok()
            .filter(|listing| {
                listing.entries.iter().all(|entry| {
                    !entry.branch.trim().is_empty() && !entry.head_sha.trim().is_empty()
                }) && distinct_names(listing.entries.iter().map(|entry| entry.key.as_str()))
            })
    }
}

impl StoredCommits {
    /// The commits `bytes` hold; `None` when they do not parse, or name a commit with no hash
    /// or one hash twice.
    fn read(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice::<Self>(bytes).ok().filter(|stored| {
            distinct_names(stored.commits.iter().map(|commit| commit.sha.as_str()))
        })
    }
}

impl Summary {
    /// The seal of this summary of the compact history file whose [`fingerprint`] is
    /// `pack_sha256`.
    fn sealed(&self, pack_sha256: &str) -> String {
        let said = serde_json::to_vec(&(
            pack_sha256,
            &self.runs,
            &self.commits,
            &self.newest,
            &self.oldest_completed,
            &self.base_ref,
            &self.newest_committed_at,
        ))
        .unwrap_or_default();
        sha256_hex(&said)
    }
}

/// The bytes of each end of a compact history file a [`fingerprint`] reads.
const FINGERPRINT_ENDS: usize = 64 * 1024;

/// What tells a summary's compact history file from another, read on every query that
/// chooses entries: the SHA-256 of its length and of its first and last
/// [`FINGERPRINT_ENDS`] bytes, the whole file when it is no longer. It does not tell a file
/// damaged in its middle with its length kept, and need not: a query answered from a current
/// derived file parses no entry, and whatever parses an entry's contents (working out a
/// summary, rebuilding the derived file, reading a run or a 20-commit file) first checks each
/// file against the SHA-256 of its whole content stored beside it ([`Bundle::whole`]),
/// fetching the entry again where one differs.
fn fingerprint(bytes: &[u8]) -> String {
    let head = &bytes[..bytes.len().min(FINGERPRINT_ENDS)];
    let tail = &bytes[bytes.len().saturating_sub(FINGERPRINT_ENDS)..];
    fingerprinted(bytes.len() as u64, head, tail)
}

/// The [`fingerprint`] of a file of `length` bytes that begins with `head` and ends with
/// `tail`, each its first and last [`FINGERPRINT_ENDS`] bytes.
fn fingerprinted(length: u64, head: &[u8], tail: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(length.to_le_bytes());
    hasher.update(head);
    hasher.update(tail);
    hasher
        .finalize()
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// The SHA-256 of `bytes`, in lowercase hex.
fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// The changes asked about that have no result yet.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Pending {
    changes: Vec<String>,
}

impl Pending {
    /// The changes `bytes` hold; `None` when they do not parse, or name a change with no
    /// commit, as [`change_result`] refuses, or one commit twice: a damaged list, read as
    /// none rather than waited on forever or looked for twice.
    fn read(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice::<Self>(bytes)
            .ok()
            .filter(|pending| distinct_names(pending.changes.iter().map(String::as_str)))
    }
}

/// An entry's saved files, as one value: the files this library reads, by name, each with
/// the SHA-256 of its whole content as it was downloaded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Bundle {
    files: Vec<(String, Vec<u8>)>,
    digests: Vec<[u8; 32]>,
    /// Which magic it was stored under.
    generation: Generation,
}

/// Which release's form a stored entry is in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Generation {
    /// Stored under [`BUNDLE_MAGIC`], keeping every file the entry saved.
    #[default]
    Current,
    /// Stored under [`EARLIER_BUNDLE_MAGIC`], by a release that kept no [`UPDATE_FILE`]: what
    /// it holds is whole, but a results entry may lack that file.
    Earlier,
}

/// The files of an entry this library reads; a stored entry holding any other is damaged.
const ENTRY_FILES: [&str; 4] = [PACK_FILE, ROLLING_FILE, RUN_FILE, UPDATE_FILE];

/// The first bytes of a stored entry. An entry stored under a magic before
/// [`EARLIER_BUNDLE_MAGIC`] holds no digest of its files, so it reads as damaged and is
/// fetched again.
const BUNDLE_MAGIC: &[u8] = b"onebudgetspec-entry-3\n";
/// The first bytes of an entry stored by a release that kept no [`UPDATE_FILE`]: read as it
/// is, but fetched again once before it is folded as an update ([`Reader::update_entry`]).
const EARLIER_BUNDLE_MAGIC: &[u8] = b"onebudgetspec-entry-2\n";

/// What `bytes` hold after either magic, and which one it was.
fn after_magic(bytes: &[u8]) -> Option<(&[u8], Generation)> {
    bytes
        .strip_prefix(BUNDLE_MAGIC)
        .map(|rest| (rest, Generation::Current))
        .or_else(|| {
            bytes
                .strip_prefix(EARLIER_BUNDLE_MAGIC)
                .map(|rest| (rest, Generation::Earlier))
        })
}

impl Bundle {
    fn file(&self, name: &str) -> Option<&[u8]> {
        self.files
            .iter()
            .find(|(file, _)| file == name)
            .map(|(_, bytes)| bytes.as_slice())
    }

    fn push(&mut self, name: &str, content: Vec<u8>) {
        self.digests.push(Sha256::digest(&content).into());
        self.files.push((name.to_owned(), content));
    }

    /// Whether every file's content is what its digest says: what is checked before any of
    /// it is parsed, as a frame read whole says nothing of damage that keeps a length.
    fn whole(&self) -> bool {
        self.files.len() == self.digests.len()
            && self
                .files
                .iter()
                .zip(&self.digests)
                .all(|((_, content), digest)| <[u8; 32]>::from(Sha256::digest(content)) == *digest)
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = BUNDLE_MAGIC.to_vec();
        for ((name, content), digest) in self.files.iter().zip(&self.digests) {
            bytes.extend((name.len() as u64).to_le_bytes());
            bytes.extend(name.as_bytes());
            bytes.extend(digest);
            bytes.extend((content.len() as u64).to_le_bytes());
            bytes.extend(content);
        }
        bytes
    }

    /// The bundle `bytes` hold, read by its frame alone; `None` for one whose frame is
    /// damaged: a part cut short, or a file this library does not read or one named twice,
    /// as no bundle it writes holds. Its contents are checked by [`Bundle::whole`].
    fn read(bytes: &[u8]) -> Option<Self> {
        fn take<'b>(rest: &mut &'b [u8], count: usize) -> Option<&'b [u8]> {
            let (taken, after) = (rest.get(..count)?, rest.get(count..)?);
            *rest = after;
            Some(taken)
        }
        fn length(rest: &mut &[u8]) -> Option<usize> {
            usize::try_from(u64::from_le_bytes(take(rest, 8)?.try_into().ok()?)).ok()
        }
        let (mut rest, generation) = after_magic(bytes)?;
        let mut files = Vec::new();
        let mut digests = Vec::new();
        while !rest.is_empty() {
            let name = length(&mut rest)?;
            let name = String::from_utf8(take(&mut rest, name)?.to_vec()).ok()?;
            digests.push(take(&mut rest, 32)?.try_into().ok()?);
            let content = length(&mut rest)?;
            files.push((name, take(&mut rest, content)?.to_vec()));
        }
        let known = files
            .iter()
            .all(|(name, _)| ENTRY_FILES.contains(&name.as_str()));
        (known && distinct_names(files.iter().map(|(name, _)| name.as_str()))).then_some(Self {
            files,
            digests,
            generation,
        })
    }
}

/// An entry as the cache holds it, its frame read and its contents left where they are until
/// asked for: what choosing entries and answering from a current derived file read of it.
enum Framed {
    /// Opened in the cache: each file's name, and the offset and length its content lies at.
    Stored {
        value: Box<dyn CachedValue>,
        files: Vec<(String, u64, u64)>,
    },
    /// Held whole, as just fetched or read.
    Held(Bundle),
}

impl Framed {
    /// The entry `value` holds, by its frame alone, which is read as [`Bundle::read`] reads
    /// it; `None` for one whose frame is damaged.
    fn read(value: Box<dyn CachedValue>) -> Option<Self> {
        let size = value.size();
        let read = |offset: u64, length: u64| -> Option<Vec<u8>> {
            let mut bytes = vec![0; usize::try_from(length).ok()?];
            value.read_at(offset, &mut bytes).ok()?;
            Some(bytes)
        };
        // Both magics are of one length, so the frame lies at the same offsets after either.
        let magic = BUNDLE_MAGIC.len() as u64;
        if size < magic || after_magic(&read(0, magic)?).is_none() {
            return None;
        }
        let length = |offset: u64| -> Option<u64> {
            let bytes = read(offset, 8)?;
            Some(u64::from_le_bytes(bytes.try_into().ok()?))
        };
        let mut offset = magic;
        let mut files = Vec::new();
        while offset < size {
            let name = length(offset)?;
            offset = offset.checked_add(8)?;
            if offset.checked_add(name)? > size {
                return None;
            }
            let name = String::from_utf8(read(offset, name)?).ok()?;
            offset = offset.checked_add(name.len() as u64 + 32)?;
            let content = length(offset)?;
            offset = offset.checked_add(8)?;
            if offset.checked_add(content)? > size {
                return None;
            }
            files.push((name, offset, content));
            offset += content;
        }
        let known = files
            .iter()
            .all(|(name, _, _)| ENTRY_FILES.contains(&name.as_str()));
        (known && distinct_names(files.iter().map(|(name, _, _)| name.as_str())))
            .then_some(Self::Stored { value, files })
    }

    /// The [`fingerprint`] of its file `name`, when it holds one, read from its ends alone.
    fn fingerprint(&self, name: &str) -> Option<String> {
        match self {
            Self::Held(bundle) => bundle.file(name).map(fingerprint),
            Self::Stored { value, files } => {
                let (_, offset, length) = files.iter().find(|(file, _, _)| file == name)?;
                let ends = FINGERPRINT_ENDS as u64;
                let read = |from: u64, count: u64| -> Option<Vec<u8>> {
                    let mut bytes = vec![0; usize::try_from(count).ok()?];
                    value.read_at(offset + from, &mut bytes).ok()?;
                    Some(bytes)
                };
                let head = read(0, (*length).min(ends))?;
                let tail = read(length.saturating_sub(ends), (*length).min(ends))?;
                Some(fingerprinted(*length, &head, &tail))
            }
        }
    }

    /// Its files whole, their contents unchecked, as [`Reader::entry`] gives them.
    fn bundle(self) -> Option<Bundle> {
        match self {
            Self::Held(bundle) => Some(bundle),
            Self::Stored { value, .. } => {
                let mut bytes = vec![0; usize::try_from(value.size()).ok()?];
                value.read_at(0, &mut bytes).ok()?;
                Bundle::read(&bytes)
            }
        }
    }
}

/// The branch a compact history names, read without the rest of it.
#[derive(Deserialize)]
struct PackBranch {
    base_ref: String,
}

/// One unit read through a store.
struct Reader<'s> {
    store: &'s Store,
    unit: &'s Unit,
}

/// The kinds of thing a unit keeps in the cache, each under its own part of the key.
#[derive(Clone, Copy)]
enum KeyKind {
    /// A stored listing of one artifact.
    Listing,
    /// The commits listed of the base branch.
    Commits,
    /// The changes asked about that wait for their result.
    Pending,
    /// One fetched entry's files.
    Entry,
    /// What one fetched entry holds, read once.
    Summary,
    /// The newest entries of the rolling artifact.
    Newest,
    /// What one rolling entry's update says beside its runs.
    Rolled,
    /// The history folded from a checkpoint and the updates after it.
    Fold,
    /// The derived file.
    Derived,
}

impl KeyKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Listing => "listing",
            Self::Commits => "commits",
            Self::Pending => "pending",
            Self::Entry => "entry",
            Self::Summary => "summary",
            Self::Newest => "newest",
            Self::Rolled => "rolled",
            Self::Fold => "fold",
            Self::Derived => "derived",
        }
    }
}

/// What the derived file of a unit is built from, and how.
enum Sources {
    /// Compact histories, the first the one whose commits the base branch comes from.
    Packs(Vec<(String, Framed)>),
    /// A 20-commit file, or one run, and the commits listed.
    Limited {
        key: String,
        bundle: Bundle,
        commits: StoredCommits,
    },
    /// The runs a folder holds, and the commits listed.
    Folder {
        files: Vec<(String, Vec<u8>)>,
        commits: StoredCommits,
    },
    /// The newest checkpoint, if any, the other compact histories a history needs, and the
    /// updates after the checkpoint, by key and head, oldest first, over the commits listed.
    Folded {
        checkpoint: Option<(String, Framed)>,
        others: Vec<(String, Framed)>,
        updates: Vec<(String, String)>,
        commits: StoredCommits,
    },
    /// The newest rolling entry, and the checkpoint its update names, that entry itself where
    /// it holds it.
    Rolled {
        entry: (String, Framed),
        checkpoint: Option<(String, Framed)>,
    },
    /// A history that cannot be given whole, and why.
    Unavailable(Unavailable),
    /// The compact file the updates after a checkpoint fold to, as folded, named by the
    /// newest update, beside the other compact histories a history needs.
    FoldedPack {
        name: String,
        pack: Option<HistoryPack>,
        others: Vec<(String, Framed)>,
    },
    /// Nothing saved yet.
    Nothing,
}

/// What a unit's history is read from after its checkpoint: the updates to fold, oldest
/// first, or why none can be.
enum Following<'l> {
    Fold(Vec<&'l ListedEntry>),
    Unavailable(Unavailable),
}

/// The history folded from a checkpoint and the updates after it, as the cache keeps it: the
/// checkpoint's key, every update's key in the order folded, and the SHA-256 of the compact
/// file they gave, which binds that file to them.
#[derive(Serialize, Deserialize)]
struct FoldHeader {
    checkpoint: Option<String>,
    updates: Vec<String>,
    pack_sha256: String,
}

/// The first bytes of a stored fold, then its [`FoldHeader`] on one line, then the file. A
/// fold an earlier build stored, under `onebudgetspec-fold-1`, held no digest and reads as
/// damaged, so it is folded again.
const FOLD_MAGIC: &[u8] = b"onebudgetspec-fold-2\n";

fn fold_bytes(
    checkpoint: Option<String>,
    updates: Vec<String>,
    pack: &[u8],
) -> Result<Vec<u8>, HistoryError> {
    let header = FoldHeader {
        checkpoint,
        updates,
        pack_sha256: sha256_hex(pack),
    };
    let mut bytes = FOLD_MAGIC.to_vec();
    bytes
        .extend(serde_json::to_vec(&header).map_err(|error| HistoryError::new(error.to_string()))?);
    bytes.push(b'\n');
    bytes.extend(pack);
    Ok(bytes)
}

/// The header and file a stored fold holds; `None` for one that is damaged, its file among
/// them when it is not the one its header's digest names.
fn read_fold(bytes: &[u8]) -> Option<(FoldHeader, &[u8])> {
    let rest = bytes.strip_prefix(FOLD_MAGIC)?;
    let end = rest.iter().position(|byte| *byte == b'\n')?;
    let header: FoldHeader = serde_json::from_slice(&rest[..end]).ok()?;
    let pack = &rest[end + 1..];
    (sha256_hex(pack) == header.pack_sha256).then_some((header, pack))
}

impl Reader<'_> {
    fn key(&self, kind: KeyKind, rest: &str) -> String {
        format!(
            "{KEY_LAYOUT}/{}/{}/{rest}",
            kind.as_str(),
            self.unit.repository
        )
    }

    fn cache(&self) -> &dyn Cache {
        self.store.cache.as_ref()
    }

    /// The value held under `key`, opened to be read a part at a time: from its file in the
    /// host cache, else got whole from the cache.
    fn open_value(&self, key: &str) -> Result<Option<Box<dyn CachedValue>>, HistoryError> {
        Ok(match &self.store.host {
            Some(host) => host.open_value(key),
            None => self.cache().get(key)?.map(super::cache::in_memory),
        })
    }

    fn provider(&self) -> &dyn Provider {
        self.store.provider.as_ref()
    }

    /// Whether anything of this unit was ever fetched.
    fn ever_held(&self) -> Result<bool, HistoryError> {
        Ok(match &self.unit.measurements {
            Measurements::Ci { history, .. } => {
                self.listing(history)?.is_some()
                    || match self.newest_rolling()? {
                        Some(newest) => !matches!(self.standing(&newest)?, Standing::Whole),
                        None => false,
                    }
            }
            Measurements::Folder { .. } => self.commits()?.is_some(),
        })
    }

    /// The stored listing of `artifact`; one that cannot be read, or names an entry with no
    /// key, branch or commit or one key twice, is held as none and so listed again.
    fn listing(&self, artifact: &str) -> Result<Option<StoredListing>, HistoryError> {
        Ok(self
            .cache()
            .get(&self.key(KeyKind::Listing, artifact))?
            .and_then(|bytes| StoredListing::read(&bytes)))
    }

    /// The stored commits of the base branch; a list that cannot be read, or names a commit
    /// with no hash or one hash twice, is held as none and so listed again.
    fn commits(&self) -> Result<Option<StoredCommits>, HistoryError> {
        Ok(self
            .cache()
            .get(&self.key(KeyKind::Commits, &self.unit.base_ref))?
            .and_then(|bytes| StoredCommits::read(&bytes)))
    }

    /// Look for what is new: the newest rolling entry and the checkpoint it names, or where
    /// that update does not serve, the compact histories and the base pushes after the newest, or
    /// where there are none, the newest 20-commit file and the commits it needs, or every base
    /// push; for a folder, the commits its runs need.
    fn look_all(&self, started: DateTime<Utc>) -> Result<(), HistoryError> {
        match &self.unit.measurements {
            Measurements::Ci { .. } => {
                let newest = self.look_newest(started)?;
                if matches!(self.standing(&newest)?, Standing::Whole) {
                    self.look_whole(&newest, started)?;
                }
            }
            Measurements::Folder { path } => {
                let files = self.folder_files(path)?;
                let shas = self.base_commits_of(&files);
                self.commits_covering(&shas, Some(&self.store.working_directory), started)?;
            }
        }
        Ok(())
    }

    /// Look for what is new where the newest rolling entry, listed in `newest`, does not
    /// serve: the checkpoints and the results of the base pushes after the newest.
    fn look_whole(
        &self,
        newest: &StoredListing,
        started: DateTime<Utc>,
    ) -> Result<(), HistoryError> {
        match &self.unit.measurements {
            Measurements::Ci { history, artifact } => {
                let listing = self.with_rolling(self.look(history, started)?, newest, |_| true)?;
                let results = self.look(artifact, started)?;
                if base_entries(&listing, &self.unit.base_ref).next().is_some() {
                    let packs = self.packs(&listing, |_| true)?;
                    if let Some((_, _, checkpoint)) = packs.first() {
                        self.fetch_updates(Some(checkpoint), &results, started)?;
                    }
                } else if let Some(entry) = self.newest_base_run(&results) {
                    // From a listing cut short nothing is downloaded, not even to tell a
                    // 20-commit file: it is unavailable until one is whole.
                    if !results.complete.is_whole() && !self.holds(&entry.key) {
                        return Ok(());
                    }
                    let bundle = self.whole(&entry.key, self.entry(&entry.key)?)?;
                    if bundle.file(ROLLING_FILE).is_some() {
                        let shas = Self::runs_of(&entry.key, &bundle).into_iter().collect();
                        self.commits_covering(&shas, None, started)?;
                    } else {
                        self.fetch_updates(None, &results, started)?;
                    }
                }
            }
            Measurements::Folder { .. } => {}
        }
        Ok(())
    }

    /// Look again for the results of every change asked about that has none, in one
    /// listing; the ones found and the ones still waiting.
    fn look_for_changes(
        &self,
        started: DateTime<Utc>,
    ) -> Result<(Vec<String>, Vec<String>), HistoryError> {
        let Measurements::Ci { artifact, .. } = &self.unit.measurements else {
            return Ok((Vec::new(), Vec::new()));
        };
        let pending = self.pending()?;
        if pending.changes.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        let listing = self.look(artifact, started)?;
        let mut found = Vec::new();
        let mut waiting = Vec::new();
        for head_sha in pending.changes {
            // Found only once its result reads as a valid run of that commit that measured
            // something: one that measured nothing is looked for again, as a later attempt
            // may.
            let run = run_entry(&listing, &head_sha)
                .map(|entry| {
                    let bundle = self.whole(&entry.key, self.entry(&entry.key)?)?;
                    Ok::<_, HistoryError>(
                        self.run_of(&entry.key, &head_sha, &bundle)
                            .is_ok_and(|run| measured_anything(&run)),
                    )
                })
                .transpose()?;
            if run == Some(true) {
                found.push(head_sha);
            } else {
                waiting.push(head_sha);
            }
        }
        self.update_pending(|pending| pending.changes.retain(|change| !found.contains(change)))?;
        Ok((found, waiting))
    }

    fn pending(&self) -> Result<Pending, HistoryError> {
        Ok(self
            .cache()
            .get(&self.key(KeyKind::Pending, "changes"))?
            .and_then(|bytes| Pending::read(&bytes))
            .unwrap_or_default())
    }

    /// `run`, the result of the change at `head_sha`, remembering the change for the next
    /// [`refresh`] when it measured nothing, as a later attempt may.
    fn awaiting_unmeasured(
        &self,
        head_sha: &str,
        run: MeasuredRun,
    ) -> Result<MeasuredRun, HistoryError> {
        if !measured_anything(&run) {
            self.remember(head_sha)?;
        }
        Ok(run)
    }

    fn remember(&self, head_sha: &str) -> Result<(), HistoryError> {
        self.update_pending(|pending| {
            if !pending.changes.iter().any(|change| change == head_sha) {
                pending.changes.push(head_sha.to_owned());
            }
        })
    }

    /// Change the list of changes waiting for a result under a claim on it, so that two
    /// programs changing it at once each keep the other's change. A cache without claims
    /// changes it without one.
    fn update_pending(&self, change: impl FnOnce(&mut Pending)) -> Result<(), HistoryError> {
        let key = self.key(KeyKind::Pending, "changes");
        let claim = loop {
            match self.cache().claim(&key, CLAIM_SECONDS, None) {
                Ok(ClaimState::Granted { claim }) => break Some(claim),
                Ok(ClaimState::Held) => std::thread::sleep(POLL),
                Ok(ClaimState::Unsupported) | Err(_) => break None,
            }
        };
        let outcome = self.pending().and_then(|mut pending| {
            change(&mut pending);
            self.put_json(&key, &pending)
        });
        if let Some(claim) = claim {
            // A release that fails leaves the claim to run out.
            let _ = self.cache().release(&key, &claim);
        }
        outcome
    }

    fn put_json(&self, key: &str, value: &impl Serialize) -> Result<(), HistoryError> {
        let bytes =
            serde_json::to_vec(value).map_err(|error| HistoryError::new(error.to_string()))?;
        Ok(self.cache().put(key, &bytes)?)
    }

    /// The listing of `artifact`, looked at once since `started`: the one another program
    /// finished meanwhile, else one made now, asking only after the newest key held and
    /// handing back the newest mark.
    fn look(&self, artifact: &str, started: DateTime<Utc>) -> Result<StoredListing, HistoryError> {
        let key = self.key(KeyKind::Listing, artifact);
        let fresh = |stored: Option<&[u8]>| {
            stored
                .and_then(StoredListing::read)
                .filter(|listing| listing.made_at.is_some_and(|made| made >= started))
        };
        let what = self.listing_of(artifact);
        self.obtain(&key, &what, fresh, |stored| {
            let held: StoredListing = stored.and_then(StoredListing::read).unwrap_or_default();
            let answer = self.provider().entries(&EntriesQuery {
                repository: self.unit.repository.clone(),
                artifact: artifact.to_owned(),
                after: held.through.clone(),
                revision: held.revision.clone(),
                newest: None,
            })?;
            self.store.spend(answer.cost);
            // The answer runs from the newest key down; what it does not list stays after it.
            let mut seen = HashSet::new();
            let mut entries: Vec<ListedEntry> = answer.entries;
            entries.retain(|entry| seen.insert(entry.key.clone()));
            entries.extend(
                held.entries
                    .into_iter()
                    .filter(|entry| !seen.contains(&entry.key)),
            );
            let listing = if answer.complete {
                StoredListing {
                    made_at: Some(Utc::now()),
                    revision: answer.revision.or(if answer.unchanged {
                        held.revision
                    } else {
                        None
                    }),
                    through: entries.first().map(|entry| entry.key.clone()),
                    entries,
                    complete: Reach::Whole,
                }
            } else {
                StoredListing {
                    made_at: Some(Utc::now()),
                    revision: None,
                    through: held.through,
                    entries,
                    complete: Reach::CutShort,
                }
            };
            let bytes = serde_json::to_vec(&listing)
                .map_err(|error| HistoryError::new(error.to_string()))?;
            Ok((bytes, listing))
        })
    }

    /// What a program waiting for `artifact`'s listing says it waits for.
    fn listing_of(&self, artifact: &str) -> String {
        format!("the listing of {artifact} of {}", self.unit.repository)
    }

    /// Entry `key`'s files, from the cache, else downloaded once: its frame read, its
    /// contents unchecked, for choosing entries and answering from a current derived file.
    fn entry(&self, key: &str) -> Result<Bundle, HistoryError> {
        self.entry_where(key, |bundle| bundle)
    }

    /// `bundle`, entry `key`'s, when its contents are whole, else the entry fetched again:
    /// what is read before any of its contents is parsed.
    fn whole(&self, key: &str, bundle: Bundle) -> Result<Bundle, HistoryError> {
        if bundle.whole() {
            return Ok(bundle);
        }
        self.entry_where(key, |bundle| bundle.filter(Bundle::whole))
    }

    /// Entry `key`'s files, from the cache when `keep` keeps what it holds, else downloaded
    /// once.
    fn entry_where(
        &self,
        key: &str,
        keep: impl Fn(Option<Bundle>) -> Option<Bundle>,
    ) -> Result<Bundle, HistoryError> {
        let cache_key = self.key(KeyKind::Entry, key);
        let what = format!("entry {key} of {}", self.unit.repository);
        self.obtain(
            &cache_key,
            &what,
            |stored| keep(stored.and_then(Bundle::read)),
            |_| {
                let output = tempfile::tempdir().map_err(|error| {
                    HistoryError::new(format!("cannot make a directory to download into: {error}"))
                })?;
                let downloaded = self.provider().entry(&self.unit.repository, key, output.path())?;
                self.store.spend(downloaded.cost);
                let mut bundle = Bundle::default();
                for name in ENTRY_FILES {
                    if !downloaded.files.iter().any(|file| file == name) {
                        continue;
                    }
                    let bytes = fs::read(output.path().join(name)).map_err(|error| {
                        HistoryError::new(format!(
                            "the provider said it wrote {name} of entry {key} of {}, but it cannot be read: {error}",
                            self.unit.repository
                        ))
                    })?;
                    bundle.push(name, bytes);
                }
                Ok((bundle.to_bytes(), bundle))
            },
        )
    }

    /// What compact history entry `key` covers, from beside it, else worked out from it.
    fn summary(&self, key: &str, framed: &mut Framed) -> Result<Summary, HistoryError> {
        let summary_key = self.key(KeyKind::Summary, key);
        let pack_sha256 = framed.fingerprint(PACK_FILE);
        if let Some(summary) = self
            .cache()
            .get(&summary_key)?
            .and_then(|bytes| serde_json::from_slice::<Summary>(&bytes).ok())
            .filter(|summary| {
                pack_sha256
                    .as_deref()
                    .is_some_and(|pack| summary.seal.as_deref() == Some(&*summary.sealed(pack)))
                    // One an earlier release worked out names no time for its newest commit.
                    && (summary.newest.is_none() || summary.newest_committed_at.is_some())
            })
        {
            return Ok(summary);
        }
        let held = std::mem::replace(framed, Framed::Held(Bundle::default()));
        let bundle = match held.bundle() {
            Some(bundle) => self.whole(key, bundle)?,
            None => self.whole(key, self.entry(key)?)?,
        };
        let pack_sha256 = bundle.file(PACK_FILE).map(fingerprint);
        let summary = bundle
            .file(PACK_FILE)
            .and_then(|bytes| serde_json::from_slice::<HistoryPack>(bytes).ok())
            .map(|pack| {
                let commits = pack.commits();
                Summary {
                    seal: None,
                    runs: pack
                        .runs()
                        .iter()
                        .map(|run| run.run.head_sha.clone())
                        .collect(),
                    newest: commits.last().map(|commit| commit.sha.clone()),
                    newest_committed_at: commits.last().map(|commit| commit.committed_at),
                    commits: pack
                        .earlier()
                        .into_iter()
                        .chain(commits)
                        .map(|commit| commit.sha)
                        .collect(),
                    oldest_completed: pack.run(0).and_then(|run| {
                        DateTime::parse_from_rfc3339(&run.run.completed_at)
                            .ok()
                            .map(|time| time.with_timezone(&Utc))
                    }),
                    base_ref: Some(pack.base_ref().to_owned()),
                }
            })
            .unwrap_or_default();
        let summary = Summary {
            seal: pack_sha256.as_deref().map(|pack| summary.sealed(pack)),
            ..summary
        };
        *framed = Framed::Held(bundle);
        self.put_json(&summary_key, &summary)?;
        Ok(summary)
    }

    /// The compact histories a history needs, each fetched once: the newest, and each other
    /// saved since its oldest run whose result it lacks, as where two base pushes overlapped.
    /// The first is the one whose commits the base branch comes from. One whose newest commit
    /// is not `eligible` neither covers runs nor sets how far back to look.
    fn packs(
        &self,
        listing: &StoredListing,
        eligible: impl Fn(&str) -> bool,
    ) -> Result<Vec<(String, Framed, Summary)>, HistoryError> {
        let entries = base_entries(listing, &self.unit.base_ref)
            .filter(|entry| !entry.expired || self.holds(&entry.key));
        let mut covered: HashSet<String> = HashSet::new();
        let mut since = None;
        let mut chosen: Vec<(String, Framed, Summary)> = Vec::new();
        for entry in entries {
            if !chosen.is_empty()
                && (covered.contains(&entry.head_sha)
                    || since.is_some_and(|since| entry.created_at < since))
            {
                continue;
            }
            let mut bundle = self.entry_framed(&entry.key)?;
            let summary = self.summary(&entry.key, &mut bundle)?;
            // A host lists an entry under a branch, but one whose compact history names
            // another is not this unit's: it neither covers runs nor sets how far back to
            // look, so the base entries it would hide are still read.
            if summary
                .base_ref
                .as_ref()
                .is_some_and(|branch| *branch != self.unit.base_ref)
                || !summary.newest.as_deref().is_none_or(&eligible)
            {
                continue;
            }
            if chosen.is_empty() {
                since = summary.oldest_completed;
            }
            covered.extend(summary.runs.iter().cloned());
            chosen.push((entry.key.clone(), bundle, summary));
        }
        if chosen.is_empty() {
            return Ok(Vec::new());
        }
        // The base branch comes from the history whose newest commit no other one names.
        let descendant = chosen
            .iter()
            .position(|(key, _, summary)| {
                summary.newest.as_ref().is_some_and(|newest| {
                    chosen
                        .iter()
                        .all(|(other, _, theirs)| other == key || !theirs.commits.contains(newest))
                })
            })
            .unwrap_or(0);
        let first = chosen.remove(descendant);
        Ok(std::iter::once(first).chain(chosen).collect())
    }

    /// The results entries `results` lists of base pushes the checkpoint `checkpoint` does
    /// not cover (every one with none), each listed as not expired or held.
    fn uncovered<'l>(
        &self,
        checkpoint: Option<&Summary>,
        results: &'l StoredListing,
    ) -> Vec<&'l ListedEntry> {
        let covered: HashSet<&str> = checkpoint
            .map(|summary| summary.commits.iter().map(String::as_str).collect())
            .unwrap_or_default();
        base_entries(results, &self.unit.base_ref)
            .filter(|entry| !covered.contains(entry.head_sha.as_str()))
            .filter(|entry| !entry.expired || self.holds(&entry.key))
            .collect()
    }

    /// The updates after `checkpoint` (from no checkpoint, every base push's) to fold over
    /// `commits`, or why the history cannot be given whole: a listing of `results` neither
    /// whole nor holding an update for every base commit after the checkpoint, or more updates
    /// than the fold limit. Asks the provider nothing.
    fn following<'l>(
        &self,
        checkpoint: Option<&Summary>,
        results: &'l StoredListing,
        commits: &StoredCommits,
    ) -> Following<'l> {
        let oldest_first: Vec<Commit> = commits
            .commits
            .iter()
            .rev()
            .map(CommitDoc::commit)
            .collect();
        let after = checkpoint.and_then(|summary| summary.newest.as_deref());
        let updates = chosen_updates(
            &self.unit.base_ref,
            after,
            self.uncovered(checkpoint, results),
            &oldest_first,
        );
        let named = checkpoint.and_then(|summary| {
            Some(Commit::new(
                summary.newest.clone()?,
                "",
                "",
                summary.newest_committed_at?,
            ))
        });
        let every_commit_held = checkpoint.is_some() && commits.made_at.is_some() && {
            let start = after
                .and_then(|sha| oldest_first.iter().position(|commit| commit.sha == sha))
                .map_or(0, |at| at + 1);
            let held: HashSet<&str> = updates
                .iter()
                .map(|entry| entry.head_sha.as_str())
                .collect();
            oldest_first[start..]
                .iter()
                .all(|commit| held.contains(commit.sha.as_str()))
        };
        if !results.complete.is_whole() && !every_commit_held {
            return Following::Unavailable(Unavailable::ListingIncomplete(ListingIncomplete::new(
                named,
            )));
        }
        if updates.len() > self.store.fold_limit {
            return Following::Unavailable(Unavailable::PastFoldLimit(PastFoldLimit::new(
                updates.len(),
                self.store.fold_limit,
                named,
            )));
        }
        Following::Fold(updates)
    }

    /// Fetch what folding the updates after `checkpoint` needs: the branch's commits when
    /// they lack an update's, then, when the history can be given whole, each update once.
    /// Nothing is fetched past the fold limit or from a listing cut short.
    fn fetch_updates(
        &self,
        checkpoint: Option<&Summary>,
        results: &StoredListing,
        started: DateTime<Utc>,
    ) -> Result<(), HistoryError> {
        let uncovered = self.uncovered(checkpoint, results);
        if uncovered.is_empty() && results.complete.is_whole() {
            return Ok(());
        }
        // A commit a listing was made for and did not hold is no longer of the branch, and
        // listing again would not find it either.
        let held = self.commits()?.unwrap_or_default();
        let listed: HashSet<&str> = held
            .commits
            .iter()
            .map(|commit| commit.sha.as_str())
            .collect();
        let shas: BTreeSet<String> = uncovered
            .iter()
            .map(|entry| entry.head_sha.clone())
            .filter(|sha| !listed.contains(sha.as_str()) && !held.sought.contains(sha))
            .collect();
        let mut commits = self.commits_covering(&shas, None, started)?;
        let found: HashSet<&str> = commits
            .commits
            .iter()
            .map(|commit| commit.sha.as_str())
            .collect();
        let missing: Vec<String> = shas
            .iter()
            .filter(|sha| !found.contains(sha.as_str()))
            .cloned()
            .collect();
        if !missing.is_empty() {
            commits.sought.extend(missing);
            self.put_json(&self.key(KeyKind::Commits, &self.unit.base_ref), &commits)?;
        }
        if let Following::Fold(updates) = self.following(checkpoint, results, &commits) {
            for entry in updates {
                self.update_entry(&entry.key)?;
            }
        }
        Ok(())
    }

    /// Results entry `key` whole, as an update is folded from: one an earlier release stored,
    /// which kept no [`UPDATE_FILE`], is fetched again once, so that the runs its push filled
    /// in are not lost.
    fn update_entry(&self, key: &str) -> Result<Bundle, HistoryError> {
        let bundle = self.whole(key, self.entry(key)?)?;
        if bundle.generation == Generation::Current {
            return Ok(bundle);
        }
        self.entry_where(key, |bundle| {
            bundle.filter(|bundle| bundle.generation == Generation::Current && bundle.whole())
        })
    }

    /// The push entry `key`, at `head_sha`, saved, as [`fold`] folds it: its own run and the
    /// runs its [`UPDATE_FILE`] names, none where that file is absent or not this push's
    /// update: of another version or head, or naming another repository or base branch than
    /// its own run does. `None` where its own run is not a valid run of `head_sha`, which no history
    /// holds.
    fn update_of(&self, key: &str, head_sha: &str, bundle: &Bundle) -> Option<Update> {
        // Checked as a change's run is, then read again with every figure exact, as the
        // compact history it folds into reads its own.
        self.run_of(key, head_sha, bundle).ok()?;
        let run: MeasuredRun = read_exactly(bundle.file(RUN_FILE)?).ok()?;
        let filled = bundle
            .file(UPDATE_FILE)
            .and_then(|bytes| read_exactly::<HistoryUpdate>(bytes).ok())
            .filter(|update| {
                update.schema_version == FILLED_SCHEMA_VERSION
                    && update.head_sha == head_sha
                    && update.repository == run.run.repository
                    && update.base_ref == run.run.base_ref
            })
            .map(|update| update.filled)
            .unwrap_or_default();
        Some(Update::new(run, filled))
    }

    /// What `updates` (key and head, oldest first) fold to onto `checkpoint`, over
    /// `commits`: from the fold the cache holds when it was of this checkpoint and of the
    /// first of these updates, folding only the ones after it, else from the checkpoint. Every
    /// update is held whole before any is folded, and the fold is stored once it is done; a
    /// compact file reads back every figure as it was written, so a stored fold folds on as
    /// one held does. An update whose filled runs cannot be folded is folded without them, and
    /// one whose own run cannot be, not at all. A checkpoint that does not read is given as it
    /// stands, to be read as before.
    fn folded(
        &self,
        checkpoint: Option<(String, Framed)>,
        updates: &[(String, String)],
        commits: &StoredCommits,
    ) -> Result<Result<Option<HistoryPack>, Vec<u8>>, HistoryError> {
        let fold_key = self.key(KeyKind::Fold, &self.unit.base_ref);
        let checkpoint_key = checkpoint.as_ref().map(|(key, _)| key.clone());
        let keys: Vec<String> = updates.iter().map(|(key, _)| key.clone()).collect();
        let stored = self.cache().get(&fold_key)?;
        let held = stored
            .as_deref()
            .and_then(read_fold)
            .filter(|(header, _)| {
                header.checkpoint == checkpoint_key && keys.starts_with(&header.updates)
            })
            .and_then(|(header, bytes)| {
                let pack = serde_json::from_slice::<HistoryPack>(bytes).ok()?;
                Some((header.updates.len(), pack))
            });
        let (done, mut pack) = match held {
            Some((done, pack)) => (done, Some(pack)),
            None => match checkpoint {
                Some((key, framed)) => {
                    let bundle = match framed.bundle() {
                        Some(bundle) => bundle,
                        None => self.entry(&key)?,
                    };
                    let bundle = self.whole(&key, bundle)?;
                    let bytes = bundle.file(PACK_FILE).unwrap_or_default();
                    match serde_json::from_slice::<HistoryPack>(bytes) {
                        Ok(pack) => (0, Some(pack)),
                        Err(_) => return Ok(Err(bytes.to_vec())),
                    }
                }
                None => (0, None),
            },
        };
        if done == updates.len() {
            return Ok(Ok(pack));
        }
        let mut bundles = Vec::with_capacity(updates.len() - done);
        for (key, _) in &updates[done..] {
            bundles.push(self.update_entry(key)?);
        }
        let oldest_first: Vec<Commit> = commits
            .commits
            .iter()
            .rev()
            .map(CommitDoc::commit)
            .collect();
        for ((key, head_sha), bundle) in updates[done..].iter().zip(&bundles) {
            let Some(update) = self.update_of(key, head_sha, bundle) else {
                continue;
            };
            if let Some(packed) = fold_push(pack.as_ref(), &update, &oldest_first) {
                pack = Some(packed.history);
            }
        }
        if let Some(pack) = &pack {
            let bytes =
                serde_json::to_vec(pack).map_err(|error| HistoryError::new(error.to_string()))?;
            self.cache()
                .put(&fold_key, &fold_bytes(checkpoint_key, keys, &bytes)?)?;
        }
        Ok(Ok(pack))
    }

    /// Whether `bundle`'s compact history, when it holds one, names this unit's branch.
    fn names_own_branch(&self, bundle: &Bundle) -> bool {
        bundle.file(PACK_FILE).is_none_or(|bytes| {
            serde_json::from_slice::<PackBranch>(bytes)
                .map_or(true, |pack| pack.base_ref == self.unit.base_ref)
        })
    }

    fn holds(&self, key: &str) -> bool {
        self.open_value(&self.key(KeyKind::Entry, key))
            .ok()
            .flatten()
            .and_then(Framed::read)
            .is_some()
    }

    /// Entry `key` as the cache holds it, by its frame, else downloaded once as
    /// [`Reader::entry`] downloads it.
    fn entry_framed(&self, key: &str) -> Result<Framed, HistoryError> {
        if let Some(framed) = self
            .open_value(&self.key(KeyKind::Entry, key))?
            .and_then(Framed::read)
        {
            return Ok(framed);
        }
        Ok(Framed::Held(self.entry(key)?))
    }

    /// The newest results entry of a base run, which holds the 20-commit file or the run.
    fn newest_base_run<'l>(&self, listing: &'l StoredListing) -> Option<&'l ListedEntry> {
        base_entries(listing, &self.unit.base_ref)
            .find(|entry| !entry.expired || self.holds(&entry.key))
    }

    /// The document a results entry holds for a history: its 20-commit file, else its run.
    fn history_file(bundle: &Bundle) -> Option<(&'static str, &[u8])> {
        bundle
            .file(ROLLING_FILE)
            .map(|bytes| (ROLLING_FILE, bytes))
            .or_else(|| bundle.file(RUN_FILE).map(|bytes| (RUN_FILE, bytes)))
    }

    /// The commits of the runs a results entry holds for a history.
    fn runs_of(key: &str, bundle: &Bundle) -> Vec<String> {
        let Some((_, bytes)) = Self::history_file(bundle) else {
            return Vec::new();
        };
        let mut saved = SavedRuns::new();
        saved.read(key, bytes);
        saved
            .entries
            .iter()
            .filter_map(|entry| entry.run.as_ref().ok())
            .map(|run| run.run.head_sha.clone())
            .collect()
    }

    /// A change's own run, from entry `key`.
    fn run_of(
        &self,
        key: &str,
        head_sha: &str,
        bundle: &Bundle,
    ) -> Result<MeasuredRun, HistoryError> {
        let bytes = bundle.file(RUN_FILE).ok_or_else(|| {
            HistoryError::new(format!(
                "entry {key} of {} holds no {RUN_FILE}",
                self.unit.repository
            ))
        })?;
        let run: MeasuredRun = serde_json::from_slice(bytes).map_err(|error| {
            HistoryError::new(format!(
                "{RUN_FILE} of entry {key} of {} is not a saved run: {error}",
                self.unit.repository
            ))
        })?;
        crate::comparison::validate_run(&run.run).map_err(|reason| {
            HistoryError::new(format!(
                "{RUN_FILE} of entry {key} of {} is not a valid run: {reason}",
                self.unit.repository
            ))
        })?;
        // llmlint: ignore[boundary_inputs_validated] The run's repository is not held to the unit's name: the unit names a repository as its provider does, a saved run as its CI wrote it, and the two need not be spelled alike. The entry came from this unit's own results listing, so it is this repository's; its validity and its commit are checked here.
        if run.run.head_sha != head_sha {
            return Err(HistoryError::new(format!(
                "{RUN_FILE} of entry {key} of {} measured {}, not {head_sha}",
                self.unit.repository, run.run.head_sha
            )));
        }
        Ok(run)
    }

    /// The branch's commits, listed again only when they lack one of `shas`.
    fn commits_covering(
        &self,
        shas: &BTreeSet<String>,
        directory: Option<&Path>,
        started: DateTime<Utc>,
    ) -> Result<StoredCommits, HistoryError> {
        let held = self.commits()?.unwrap_or_default();
        let listed: HashSet<&str> = held
            .commits
            .iter()
            .map(|commit| commit.sha.as_str())
            .collect();
        if held.made_at.is_some() && shas.iter().all(|sha| listed.contains(sha.as_str())) {
            return Ok(held);
        }
        let key = self.key(KeyKind::Commits, &self.unit.base_ref);
        let what = format!("the commits of {}", self.unit.repository);
        let fresh = |stored: Option<&[u8]>| {
            stored
                .and_then(StoredCommits::read)
                .filter(|commits| commits.made_at.is_some_and(|made| made >= started))
        };
        self.obtain(&key, &what, fresh, |stored| {
            let held: StoredCommits = stored.and_then(StoredCommits::read).unwrap_or_default();
            let answer = self.provider().commits(&CommitsQuery {
                repository: self.unit.repository.clone(),
                base_ref: self.unit.base_ref.clone(),
                after: held.through.clone(),
                since: None,
                directory: directory.map(Path::to_path_buf),
            })?;
            self.store.spend(answer.cost);
            let mut seen = HashSet::new();
            let mut commits: Vec<CommitDoc> = answer
                .commits
                .into_iter()
                .filter(|listed| seen.insert(listed.commit.sha.clone()))
                .map(CommitDoc::new)
                .collect();
            commits.extend(
                held.commits
                    .into_iter()
                    .filter(|commit| !seen.contains(&commit.sha)),
            );
            let through = if answer.complete {
                commits.first().map(|commit| commit.sha.clone())
            } else {
                held.through
            };
            let stored = StoredCommits {
                made_at: Some(Utc::now()),
                through,
                commits,
                sought: held.sought,
            };
            let bytes = serde_json::to_vec(&stored)
                .map_err(|error| HistoryError::new(error.to_string()))?;
            Ok((bytes, stored))
        })
    }

    /// The commits of the base branch's runs among `files`.
    fn base_commits_of(&self, files: &[(String, Vec<u8>)]) -> BTreeSet<String> {
        files
            .iter()
            .filter_map(|(_, bytes)| head_of(bytes))
            .filter(|(_, base_ref)| *base_ref == self.unit.base_ref)
            .map(|(head_sha, _)| head_sha)
            .collect()
    }

    /// Every saved run in a folder, by file name, in name order.
    fn folder_files(&self, path: &Path) -> Result<Vec<(String, Vec<u8>)>, HistoryError> {
        let folder = self.store.resolve(path);
        let listed = match fs::read_dir(&folder) {
            Ok(listed) => listed,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(HistoryError::new(format!(
                    "the measurements folder {} cannot be read: {error}",
                    folder.display()
                )));
            }
        };
        let mut files = Vec::new();
        for entry in listed.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let json = Path::new(&name)
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("json"));
            if !json || name.starts_with('.') {
                continue;
            }
            let bytes = fs::read(entry.path()).map_err(|error| {
                HistoryError::new(format!(
                    "{} cannot be read: {error}",
                    entry.path().display()
                ))
            })?;
            files.push((name, bytes));
        }
        files.sort_by(|left, right| left.0.cmp(&right.0));
        Ok(files)
    }

    /// What the derived file is built from, fetching what a look stored but no program
    /// fetched yet.
    fn sources(&self) -> Result<Sources, HistoryError> {
        match &self.unit.measurements {
            Measurements::Ci { history, artifact } => {
                let newest = self.newest_rolling()?.unwrap_or_default();
                if let Some(rolled) = self.rolled_sources(&newest)? {
                    return Ok(rolled);
                }
                let mut listing = self.listing(history)?.unwrap_or_default();
                // A rolling entry served until now, so the rest was not looked at beside it.
                if let Some(made) = newest.made_at
                    && base_entries(&newest, &self.unit.base_ref).next().is_some()
                {
                    self.look_whole(&newest, made)?;
                    listing = self.with_rolling(self.look(history, made)?, &newest, |_| true)?;
                }
                let results = self.listing(artifact)?;
                if base_entries(&listing, &self.unit.base_ref).next().is_some() {
                    let mut packs = self.packs(&listing, |_| true)?;
                    // A results listing never looked at, as by an earlier release's look,
                    // holds no update: the checkpoint alone is read, as that release read it.
                    let (Some(results), false) = (results, packs.is_empty()) else {
                        return Ok(Sources::Packs(
                            packs
                                .into_iter()
                                .map(|(key, framed, _)| (key, framed))
                                .collect(),
                        ));
                    };
                    let commits = self.commits()?.unwrap_or_default();
                    let updates = match self.following(Some(&packs[0].2), &results, &commits) {
                        Following::Unavailable(why) => return Ok(Sources::Unavailable(why)),
                        Following::Fold(updates) => keyed(&updates),
                    };
                    if updates.is_empty() {
                        return Ok(Sources::Packs(
                            packs
                                .into_iter()
                                .map(|(key, framed, _)| (key, framed))
                                .collect(),
                        ));
                    }
                    let (key, framed, _) = packs.remove(0);
                    return Ok(Sources::Folded {
                        checkpoint: Some((key, framed)),
                        others: packs
                            .into_iter()
                            .map(|(key, framed, _)| (key, framed))
                            .collect(),
                        updates,
                        commits,
                    });
                }
                let Some(results) = results else {
                    return Ok(Sources::Nothing);
                };
                let Some(entry) = self.newest_base_run(&results) else {
                    // A whole listing with no base push is a history begun and empty.
                    return Ok(if results.complete.is_whole() {
                        Sources::Nothing
                    } else {
                        Sources::Unavailable(Unavailable::ListingIncomplete(
                            ListingIncomplete::new(None),
                        ))
                    });
                };
                if !results.complete.is_whole() && !self.holds(&entry.key) {
                    return Ok(Sources::Unavailable(Unavailable::ListingIncomplete(
                        ListingIncomplete::new(None),
                    )));
                }
                let bundle = self.whole(&entry.key, self.entry(&entry.key)?)?;
                if bundle.file(ROLLING_FILE).is_none() {
                    let commits = self.commits()?.unwrap_or_default();
                    let updates = match self.following(None, &results, &commits) {
                        Following::Unavailable(why) => return Ok(Sources::Unavailable(why)),
                        Following::Fold(updates) => keyed(&updates),
                    };
                    if updates.is_empty() {
                        return Ok(Sources::Nothing);
                    }
                    return Ok(Sources::Folded {
                        checkpoint: None,
                        others: Vec::new(),
                        updates,
                        commits,
                    });
                }
                let shas = Self::runs_of(&entry.key, &bundle).into_iter().collect();
                let commits = self.commits_covering(&shas, None, Utc::now())?;
                Ok(Sources::Limited {
                    key: entry.key.clone(),
                    bundle,
                    commits,
                })
            }
            Measurements::Folder { path } => {
                let files = self.folder_files(path)?;
                let shas = self.base_commits_of(&files);
                let commits =
                    self.commits_covering(&shas, Some(&self.store.working_directory), Utc::now())?;
                Ok(Sources::Folder { files, commits })
            }
        }
    }

    /// What the newest rolling entry of `newest` serves; `None` where the history is read whole.
    fn rolled_sources(&self, newest: &StoredListing) -> Result<Option<Sources>, HistoryError> {
        Ok(match self.standing(newest)? {
            Standing::Served { entry, checkpoint } => Some(Sources::Rolled {
                entry: (entry.clone(), self.entry_framed(&entry)?),
                checkpoint: checkpoint
                    .map(|key| Ok::<_, HistoryError>((key.clone(), self.entry_framed(&key)?)))
                    .transpose()?,
            }),
            Standing::Past(past) => Some(Sources::Unavailable(Unavailable::PastFoldLimit(past))),
            Standing::Whole => None,
        })
    }

    /// What the derived file is built from, the names it states of them, and its key.
    fn derived_sources(&self) -> Result<(Sources, Vec<String>, String), HistoryError> {
        let sources = self.sources()?;
        let built_from: Vec<String> = match &sources {
            Sources::Packs(packs) => packs
                .iter()
                .map(|(key, _)| format!("entry {key}"))
                .collect(),
            Sources::Limited { key, commits, .. } => {
                vec![format!("entry {key}"), commits_mark(commits)]
            }
            Sources::Folder { files, commits } => files
                .iter()
                .map(|(name, bytes)| format!("file {name} {}", sha256_hex(bytes)))
                .chain(std::iter::once(commits_mark(commits)))
                .collect(),
            Sources::Folded {
                checkpoint,
                others,
                updates,
                ..
            } => checkpoint
                .iter()
                .chain(others)
                .map(|(key, _)| format!("entry {key}"))
                .chain(updates.iter().map(|(key, _)| format!("update {key}")))
                .collect(),
            Sources::Rolled { entry, checkpoint } => std::iter::once(format!("rolled {}", entry.0))
                .chain(checkpoint.iter().map(|(key, _)| format!("entry {key}")))
                .collect(),
            Sources::FoldedPack { .. } | Sources::Unavailable(_) | Sources::Nothing => Vec::new(),
        };
        Ok((
            sources,
            built_from,
            self.key(KeyKind::Derived, &self.unit.base_ref),
        ))
    }

    /// What is held now, from the derived file when it is current, its budgets read one at
    /// a time as a question works them out; a file of the layout before is read whole and
    /// written again in this one, and one that is not current is rebuilt and stored.
    fn held_opened(&self) -> Result<Held, HistoryError> {
        let (sources, built_from, derived_key) = self.derived_sources()?;
        if let Sources::Unavailable(why) = sources {
            return Ok(self.unavailable(why));
        }
        match self
            .open_value(&derived_key)?
            .and_then(|value| Held::open(value, &self.unit.base_ref, &built_from))
        {
            Some(Opened::Lazily(held)) => Ok(held),
            Some(Opened::Migrated(held)) => {
                self.cache().put(&derived_key, &held.to_file(&built_from))?;
                Ok(held)
            }
            None => self.rebuild(sources, &built_from, &derived_key),
        }
    }

    /// What is held now, as [`Reader::held_opened`] gives it but read whole.
    fn held_now(&self) -> Result<Held, HistoryError> {
        let (sources, built_from, derived_key) = self.derived_sources()?;
        if let Sources::Unavailable(why) = sources {
            return Ok(self.unavailable(why));
        }
        let opened = self
            .open_value(&derived_key)?
            .and_then(|value| Held::open(value, &self.unit.base_ref, &built_from));
        match opened {
            Some(Opened::Lazily(held)) => match held.whole() {
                Some(held) => Ok(held),
                None => self.rebuild(sources, &built_from, &derived_key),
            },
            Some(Opened::Migrated(held)) => {
                self.cache().put(&derived_key, &held.to_file(&built_from))?;
                Ok(held)
            }
            None => self.rebuild(sources, &built_from, &derived_key),
        }
    }

    /// What is held, rebuilt from the entries held whatever the derived file holds, and
    /// stored.
    fn held_rebuilt(&self) -> Result<Held, HistoryError> {
        let (sources, built_from, derived_key) = self.derived_sources()?;
        if let Sources::Unavailable(why) = sources {
            return Ok(self.unavailable(why));
        }
        self.rebuild(sources, &built_from, &derived_key)
    }

    /// This unit's history, unavailable for `why`: it holds nothing, and no derived file is
    /// written of it.
    fn unavailable(&self, why: Unavailable) -> Held {
        Held::unavailable(&self.unit.repository, &self.unit.base_ref, why)
    }

    /// What `sources` hold, built and stored as the derived file under `derived_key`.
    fn rebuild(
        &self,
        sources: Sources,
        built_from: &[String],
        derived_key: &str,
    ) -> Result<Held, HistoryError> {
        // Rebuilt from the entries' contents, so each is checked whole first.
        let sources = match sources {
            Sources::Packs(packs) => Sources::Packs(
                packs
                    .into_iter()
                    .map(|(key, framed)| {
                        let bundle = match framed.bundle() {
                            Some(bundle) => bundle,
                            None => self.entry(&key)?,
                        };
                        Ok((key.clone(), Framed::Held(self.whole(&key, bundle)?)))
                    })
                    .collect::<Result<_, HistoryError>>()?,
            ),
            Sources::Folded {
                checkpoint,
                others,
                updates,
                commits,
            } => {
                let named = updates
                    .last()
                    .map(|(key, _)| key.clone())
                    .unwrap_or_default();
                let folded = self.folded(checkpoint, &updates, &commits)?;
                let mut held = Vec::with_capacity(others.len());
                for (key, framed) in others {
                    let bundle = match framed.bundle() {
                        Some(bundle) => bundle,
                        None => self.entry(&key)?,
                    };
                    held.push((key.clone(), Framed::Held(self.whole(&key, bundle)?)));
                }
                match folded {
                    Ok(pack) => Sources::FoldedPack {
                        name: named,
                        pack,
                        others: held,
                    },
                    Err(bytes) => {
                        let mut bundle = Bundle::default();
                        bundle.push(PACK_FILE, bytes);
                        let mut packs = vec![(named, Framed::Held(bundle))];
                        packs.extend(held);
                        Sources::Packs(packs)
                    }
                }
            }
            Sources::Rolled { entry, checkpoint } => Sources::FoldedPack {
                name: entry.0.clone(),
                pack: self.folded_rolled(entry, checkpoint)?,
                others: Vec::new(),
            },
            other => other,
        };
        let held = self.build(sources);
        self.cache().put(derived_key, &held.to_file(built_from))?;
        Ok(held)
    }

    fn build(&self, sources: Sources) -> Held {
        let mut saved = SavedRuns::new();
        let (repository, base_ref, commits) = match sources {
            Sources::Packs(packs) => {
                let mut packs: Vec<(String, Bundle)> = packs
                    .into_iter()
                    .filter_map(|(key, framed)| Some((key, framed.bundle()?)))
                    .collect();
                // A host lists an entry under a branch, but only a compact history that
                // itself names this unit's branch is read as it: one naming another is left
                // out, its branch, commits and runs alike.
                packs.retain(|(_, bundle)| self.names_own_branch(bundle));
                let base = packs
                    .first()
                    .and_then(|(_, bundle)| bundle.file(PACK_FILE))
                    .and_then(|bytes| serde_json::from_slice::<HistoryPack>(bytes).ok())
                    .map(|pack| {
                        let mut commits: Vec<Commit> = pack.earlier();
                        commits.extend(pack.commits());
                        commits.reverse();
                        (
                            pack.repository().to_owned(),
                            pack.base_ref().to_owned(),
                            commits,
                        )
                    });
                for (key, bundle) in &packs {
                    if let Some(bytes) = bundle.file(PACK_FILE) {
                        saved.read(format!("{key}/{PACK_FILE}"), bytes);
                    }
                }
                base.unwrap_or_else(|| self.nothing())
            }
            Sources::Limited {
                key,
                bundle,
                commits,
            } => {
                if let Some((name, bytes)) = Self::history_file(&bundle) {
                    saved.read(format!("{key}/{name}"), bytes);
                }
                let (repository, base_ref) = self.stated(&saved);
                (
                    repository,
                    base_ref,
                    commits.commits.iter().map(CommitDoc::commit).collect(),
                )
            }
            Sources::Folder { files, commits } => {
                for (name, bytes) in &files {
                    saved.read(name.clone(), bytes);
                }
                (
                    self.unit.repository.clone(),
                    self.unit.base_ref.clone(),
                    commits.commits.iter().map(CommitDoc::commit).collect(),
                )
            }
            Sources::FoldedPack { name, pack, others } => {
                let mut others: Vec<(String, Bundle)> = others
                    .into_iter()
                    .filter_map(|(key, framed)| Some((key, framed.bundle()?)))
                    .collect();
                others.retain(|(_, bundle)| self.names_own_branch(bundle));
                let base = pack.as_ref().map(|pack| {
                    let mut commits: Vec<Commit> = pack.earlier();
                    commits.extend(pack.commits());
                    commits.reverse();
                    (
                        pack.repository().to_owned(),
                        pack.base_ref().to_owned(),
                        commits,
                    )
                });
                if let Some(pack) = pack {
                    saved.add_pack(format!("{name}/{PACK_FILE}"), pack);
                }
                for (key, bundle) in &others {
                    if let Some(bytes) = bundle.file(PACK_FILE) {
                        saved.read(format!("{key}/{PACK_FILE}"), bytes);
                    }
                }
                base.unwrap_or_else(|| self.nothing())
            }
            // `rebuild` folds a `Folded` and a `Rolled` into a `FoldedPack` before building,
            // and an unavailable history is never built.
            Sources::Folded { .. }
            | Sources::Rolled { .. }
            | Sources::Unavailable(_)
            | Sources::Nothing => self.nothing(),
        };
        Held::from_runs(Base::new(repository, base_ref, commits), &saved)
    }

    fn nothing(&self) -> (String, String, Vec<Commit>) {
        (
            self.unit.repository.clone(),
            self.unit.base_ref.clone(),
            Vec::new(),
        )
    }

    /// The repository and base branch the runs of a 20-commit file state, which its own
    /// history is held to.
    fn stated(&self, saved: &SavedRuns) -> (String, String) {
        saved
            .entries
            .iter()
            .filter_map(|entry| entry.run.as_ref().ok())
            .find(|run| run.run.base_ref == self.unit.base_ref)
            .map_or_else(
                || (self.unit.repository.clone(), self.unit.base_ref.clone()),
                |run| (run.run.repository.clone(), run.run.base_ref.clone()),
            )
    }

    /// What `have` finds under `key`, else what `fetch` fetches and stores there, under a
    /// claim on `key`, renewed while it fetches.
    fn obtain<T>(
        &self,
        key: &str,
        what: &str,
        have: impl Fn(Option<&[u8]>) -> Option<T>,
        fetch: impl FnOnce(Option<&[u8]>) -> Result<(Vec<u8>, T), HistoryError>,
    ) -> Result<T, HistoryError> {
        let mut fetch = Some(fetch);
        let mut said = false;
        loop {
            let stored = self.cache().get(key)?;
            if let Some(found) = have(stored.as_deref()) {
                return Ok(found);
            }
            let claim = match self.cache().claim(key, CLAIM_SECONDS, None) {
                Ok(ClaimState::Granted { claim }) => Some(claim),
                Ok(ClaimState::Held) => {
                    if !said {
                        (self.store.notice)(&format!(
                            "waiting for another program fetching {what}"
                        ));
                        said = true;
                    }
                    std::thread::sleep(POLL);
                    continue;
                }
                // A cache that offers no claims, or fails when asked for one, is used
                // without: the answer stays right, and another program may fetch it too.
                Ok(ClaimState::Unsupported) | Err(_) => None,
            };
            let Some(fetch) = fetch.take() else {
                return Err(HistoryError::new(format!("{what} was fetched twice")));
            };
            let outcome = self.fetch_holding(key, claim.as_ref(), &have, fetch);
            if let Some(claim) = &claim {
                // A release that fails leaves the claim to run out.
                let _ = self.cache().release(key, claim);
            }
            return outcome;
        }
    }

    fn fetch_holding<T>(
        &self,
        key: &str,
        claim: Option<&Mark>,
        have: &impl Fn(Option<&[u8]>) -> Option<T>,
        fetch: impl FnOnce(Option<&[u8]>) -> Result<(Vec<u8>, T), HistoryError>,
    ) -> Result<T, HistoryError> {
        let stored = self.cache().get(key)?;
        if claim.is_some()
            && let Some(found) = have(stored.as_deref())
        {
            return Ok(found);
        }
        let (bytes, found) = match claim {
            Some(claim) => self.renewing(key, claim, || fetch(stored.as_deref()))?,
            None => fetch(stored.as_deref())?,
        };
        self.cache().put(key, &bytes)?;
        Ok(found)
    }

    /// Run `work`, renewing the claim `claim` on `key` every [`RENEW_EVERY`] until it ends.
    fn renewing<R>(&self, key: &str, claim: &Mark, work: impl FnOnce() -> R) -> R {
        let (stop, stopped) = mpsc::channel::<()>();
        let cache = self.cache();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                while let Err(RecvTimeoutError::Timeout) = stopped.recv_timeout(RENEW_EVERY) {
                    // A renewal that fails leaves the claim to run out; the fetch goes on.
                    let _ = cache.claim(key, CLAIM_SECONDS, Some(claim));
                }
            });
            let result = work();
            drop(stop);
            result
        })
    }
}

fn keyed(updates: &[&ListedEntry]) -> Vec<(String, String)> {
    updates
        .iter()
        .map(|entry| (entry.key.clone(), entry.head_sha.clone()))
        .collect()
}

/// The entries saved by runs of `base_ref`, newest key first.
fn base_entries<'l>(
    listing: &'l StoredListing,
    base_ref: &str,
) -> std::vec::IntoIter<&'l ListedEntry> {
    listing
        .entries
        .iter()
        .filter(|entry| entry.branch == base_ref)
        .collect::<Vec<_>>()
        .into_iter()
}

/// The newest commit listed and how many, which names the commits a derived file was built
/// from.
fn commits_mark(commits: &StoredCommits) -> String {
    format!(
        "commits {} {}",
        commits
            .commits
            .first()
            .map_or("", |commit| commit.sha.as_str()),
        commits.commits.len()
    )
}

/// The commit and branch a saved run states, read without the rest of it; `None` when either
/// is blank, which no recorded run states, so a damaged file steers no request for commits.
fn head_of(bytes: &[u8]) -> Option<(String, String)> {
    #[derive(Deserialize)]
    struct Head {
        head_sha: String,
        base_ref: String,
    }
    serde_json::from_slice::<Head>(bytes)
        .ok()
        .filter(|head| !head.head_sha.trim().is_empty() && !head.base_ref.trim().is_empty())
        .map(|head| (head.head_sha, head.base_ref))
}
