//! What answers version control and CI questions: [`Provider`], and [`ProgramProvider`], a
//! program speaking the same thing, one JSON request on stdin and one JSON answer on stdout.
//!
//! ```text
//! {op:"workspace", directory}                             -> {repository, head_sha, head_ref, clean}
//! {op:"entries", repository, artifact, after?, revision?, newest?} -> {entries:[{key, ref, head_sha, created_at, expires_at?, expired}], complete, revision?, unchanged, cost}
//! {op:"entry", repository, key, output}                   -> {files:[name], cost}
//! {op:"commits", repository, base_ref, after?, since?, directory?} -> {commits:[{sha, summary, author, committed_at, url?, parents}], complete, cost}
//! ```
//!
//! Entries are immutable and come in the host's own listing order, newest key first; a look
//! for newer ones stops at the key it already holds (`after`). `revision` marks a listing:
//! handed back, it lets the provider answer `unchanged: true` with no entries, at no charge.
//! With `newest` the answer holds at most that many of the newest entries, reading no more of
//! the host's listing than that needs, and is `complete` only where it holds every one; its
//! `revision` marks those entries.
//! `entry` writes the saved files into the directory `output`. Commits come newest first.
//! The provider knows hosts and version control; this library knows the files' names and
//! their meaning.

use std::fmt;
use std::num::NonZeroU32;
use std::ops::Add;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::Commit;
use super::cache::{Program, run_program};

/// The program asked when the `provider` setting names none.
pub const DEFAULT_PROVIDER: &str = "onebudgetspec-provider";

/// What an answer cost against a host's allowance: the requests sent to the host, and of
/// those, the ones counted against it, never more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Cost {
    requests: u32,
    charged: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CostWire {
    requests: u32,
    charged: u32,
}

impl<'de> Deserialize<'de> for Cost {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = CostWire::deserialize(deserializer)?;
        Self::new(wire.requests, wire.charged).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "a cost charging {} of {} requests",
                wire.charged, wire.requests
            ))
        })
    }
}

impl Cost {
    /// `requests` sent, `charged` of them counted; `None` when more are charged than sent.
    #[must_use]
    pub fn new(requests: u32, charged: u32) -> Option<Self> {
        (charged <= requests).then_some(Self { requests, charged })
    }

    /// Requests sent to the host.
    #[must_use]
    pub fn requests(self) -> u32 {
        self.requests
    }

    /// Of those, the ones counted against its allowance.
    #[must_use]
    pub fn charged(self) -> u32 {
        self.charged
    }

    /// What was spent since `earlier`, a cost this one includes.
    #[must_use]
    pub fn since(self, earlier: Self) -> Self {
        let requests = self.requests.saturating_sub(earlier.requests);
        Self {
            requests,
            charged: self.charged.saturating_sub(earlier.charged).min(requests),
        }
    }
}

impl Add for Cost {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        // Each part saturates alone, so no more are charged than sent.
        Self {
            requests: self.requests.saturating_add(other.requests),
            charged: self.charged.saturating_add(other.charged),
        }
    }
}

// llmlint: ignore-block[invalid_states_unrepresentable] These are the provider protocol's own members as its JSON states them: `clean`, `expired`, `complete` and `unchanged` booleans with two valid states each, and repositories, branches, keys, commits and revisions as the strings a host and its version control name them, opaque to this library. A query is built only by this library, from a checked setting and a stored listing; `ProgramProvider` refuses the one invalid pairing a provider can answer, an unchanged listing holding entries, and an entry or commit with no name.
/// The checkout of a directory.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Workspace {
    /// Its repository, as the history names it.
    pub repository: String,
    /// The commit checked out.
    pub head_sha: String,
    /// The branch checked out.
    pub head_ref: String,
    /// Whether it has no uncommitted changes.
    pub clean: bool,
}

impl Workspace {
    /// A checkout of `repository` at `head_sha` on `head_ref`.
    #[must_use]
    pub fn new(
        repository: impl Into<String>,
        head_sha: impl Into<String>,
        head_ref: impl Into<String>,
        clean: bool,
    ) -> Self {
        Self {
            repository: repository.into(),
            head_sha: head_sha.into(),
            head_ref: head_ref.into(),
            clean,
        }
    }
}

/// One saved entry of an artifact, as the host lists it.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct ListedEntry {
    /// Its key, which names it to the provider.
    pub key: String,
    /// The branch of the run that saved it.
    #[serde(rename = "ref")]
    pub branch: String,
    /// The commit that run measured.
    pub head_sha: String,
    /// When it was saved.
    pub created_at: DateTime<Utc>,
    /// When the host deletes it, when it says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    /// Whether the host has deleted it already.
    #[serde(default)]
    pub expired: bool,
}

impl ListedEntry {
    /// The entry `key` saved by a run of `branch` at `head_sha`.
    #[must_use]
    pub fn new(
        key: impl Into<String>,
        branch: impl Into<String>,
        head_sha: impl Into<String>,
        created_at: DateTime<Utc>,
    ) -> Self {
        Self {
            key: key.into(),
            branch: branch.into(),
            head_sha: head_sha.into(),
            created_at,
            expires_at: None,
            expired: false,
        }
    }
}

/// What asking for an artifact's entries is answered.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    /// The entries newer than the one asked after, newest key first.
    pub entries: Vec<ListedEntry>,
    /// Whether it reached the key asked after, or the end.
    pub complete: bool,
    /// The mark of this listing, to hand back next time.
    pub revision: Option<String>,
    /// Whether nothing changed since the revision handed over; then it holds no entries.
    pub unchanged: bool,
    /// What it cost.
    pub cost: Cost,
}

impl Listing {
    /// A listing of `entries`, newest key first.
    #[must_use]
    pub fn new(
        entries: Vec<ListedEntry>,
        complete: bool,
        revision: Option<String>,
        cost: Cost,
    ) -> Self {
        Self {
            entries,
            complete,
            revision,
            unchanged: false,
            cost,
        }
    }

    /// Nothing changed since `revision`.
    #[must_use]
    pub fn unchanged(revision: Option<String>, cost: Cost) -> Self {
        Self {
            entries: Vec::new(),
            complete: true,
            revision,
            unchanged: true,
            cost,
        }
    }
}

/// What downloading an entry is answered: the files it wrote.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Downloaded {
    /// The names of the files written into the output directory.
    pub files: Vec<String>,
    /// What it cost.
    pub cost: Cost,
}

impl Downloaded {
    /// `files` written, at `cost`.
    #[must_use]
    pub fn new(files: Vec<String>, cost: Cost) -> Self {
        Self { files, cost }
    }
}

/// A commit of the base branch and its parents.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedCommit {
    /// The commit.
    pub commit: Commit,
    /// Its parents' hashes.
    pub parents: Vec<String>,
}

impl ListedCommit {
    /// `commit`, whose parents are `parents`.
    #[must_use]
    pub fn new(commit: Commit, parents: Vec<String>) -> Self {
        Self { commit, parents }
    }
}

/// What asking for a branch's commits is answered.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitListing {
    /// The commits newer than the one asked after, newest first.
    pub commits: Vec<ListedCommit>,
    /// Whether it reached the commit asked after, or the branch's start.
    pub complete: bool,
    /// What it cost.
    pub cost: Cost,
}

impl CommitListing {
    /// `commits`, newest first.
    #[must_use]
    pub fn new(commits: Vec<ListedCommit>, complete: bool, cost: Cost) -> Self {
        Self {
            commits,
            complete,
            cost,
        }
    }
}

/// Which entries of an artifact to list.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntriesQuery {
    /// The repository.
    pub repository: String,
    /// The artifact's name.
    pub artifact: String,
    /// The newest key already held: only newer ones are listed.
    pub after: Option<String>,
    /// The mark of the listing held, so an unchanged one costs nothing.
    pub revision: Option<String>,
    /// At most this many of the newest entries; every one when absent.
    pub newest: Option<NonZeroU32>,
}

impl EntriesQuery {
    /// Every entry of `repository`'s `artifact`.
    #[must_use]
    pub fn new(repository: impl Into<String>, artifact: impl Into<String>) -> Self {
        Self {
            repository: repository.into(),
            artifact: artifact.into(),
            after: None,
            revision: None,
            newest: None,
        }
    }

    /// This query for at most the `newest` newest entries.
    #[must_use]
    pub fn at_most(mut self, newest: NonZeroU32) -> Self {
        self.newest = Some(newest);
        self
    }
}

/// Which commits of a branch to list.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitsQuery {
    /// The repository.
    pub repository: String,
    /// The branch.
    pub base_ref: String,
    /// The newest commit already held: only newer ones are listed.
    pub after: Option<String>,
    /// Only commits from this time on.
    pub since: Option<DateTime<Utc>>,
    /// A checkout of the repository to read them from, when there is one.
    pub directory: Option<PathBuf>,
}

impl CommitsQuery {
    /// Every commit of `repository`'s `base_ref`.
    #[must_use]
    pub fn new(repository: impl Into<String>, base_ref: impl Into<String>) -> Self {
        Self {
            repository: repository.into(),
            base_ref: base_ref.into(),
            after: None,
            since: None,
            directory: None,
        }
    }
}

/// Why a provider could not answer.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderError {
    /// What went wrong, naming the provider.
    pub reason: String,
}

impl ProviderError {
    /// An error saying `reason`.
    #[must_use]
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

impl fmt::Display for ProviderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.reason)
    }
}

impl std::error::Error for ProviderError {}

/// What answers version control and CI questions.
pub trait Provider: Send + Sync {
    /// The checkout of `directory`.
    ///
    /// # Errors
    /// When it cannot be answered.
    fn workspace(&self, directory: &Path) -> Result<Workspace, ProviderError>;

    /// The entries `query` asks for, newest key first.
    ///
    /// # Errors
    /// When it cannot be answered.
    fn entries(&self, query: &EntriesQuery) -> Result<Listing, ProviderError>;

    /// Write the saved files of entry `key` of `repository` into the directory `output`.
    ///
    /// # Errors
    /// When it cannot be answered, such as for an entry the host has deleted.
    fn entry(
        &self,
        repository: &str,
        key: &str,
        output: &Path,
    ) -> Result<Downloaded, ProviderError>;

    /// The commits `query` asks for, newest first.
    ///
    /// # Errors
    /// When it cannot be answered.
    fn commits(&self, query: &CommitsQuery) -> Result<CommitListing, ProviderError>;
}

/// A provider that is a program, run once per request.
#[derive(Debug, Clone)]
pub struct ProgramProvider {
    command: Program,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListingWire {
    entries: Vec<ListedEntry>,
    complete: bool,
    #[serde(default)]
    revision: Option<String>,
    #[serde(default)]
    unchanged: bool,
    cost: Cost,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DownloadedWire {
    files: Vec<String>,
    cost: Cost,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommitWire {
    sha: String,
    summary: String,
    author: String,
    committed_at: DateTime<Utc>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    parents: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommitListingWire {
    commits: Vec<CommitWire>,
    complete: bool,
    cost: Cost,
}

// llmlint: ignore-end[invalid_states_unrepresentable]

/// One request of the provider protocol, as a provider program reads it on stdin: each
/// operation with exactly its own members, an optional one sent only when it is set.
#[derive(Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum ProviderRequest<'a> {
    Workspace {
        directory: &'a str,
    },
    Entries {
        repository: &'a str,
        artifact: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        after: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        revision: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        newest: Option<NonZeroU32>,
    },
    Entry {
        repository: &'a str,
        key: &'a str,
        output: &'a str,
    },
    Commits {
        repository: &'a str,
        base_ref: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        after: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        since: Option<&'a DateTime<Utc>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        directory: Option<&'a str>,
    },
}

impl ProviderRequest<'_> {
    fn op(&self) -> &'static str {
        match self {
            Self::Workspace { .. } => "workspace",
            Self::Entries { .. } => "entries",
            Self::Entry { .. } => "entry",
            Self::Commits { .. } => "commits",
        }
    }
}

impl ProgramProvider {
    /// The provider that is `command`.
    #[must_use]
    pub fn new(command: Program) -> Self {
        Self { command }
    }

    /// The program and its arguments.
    #[must_use]
    pub fn command(&self) -> &Program {
        &self.command
    }

    fn ask<T: for<'de> Deserialize<'de>>(
        &self,
        request: &ProviderRequest<'_>,
    ) -> Result<T, ProviderError> {
        let program = self.command.program();
        let op = request.op();
        let answer = run_program(&self.command, request).map_err(|reason| {
            ProviderError::new(format!(
                "the provider program {program} {reason}; install it or set `provider` in onebudgetspec.yaml to the program that answers version control and CI questions"
            ))
        })?;
        serde_json::from_value(answer).map_err(|error| {
            ProviderError::new(format!(
                "the provider program {program} answered {op} with {error}"
            ))
        })
    }

    /// `path` as the text a request carries; JSON holds only UTF-8, so a path that is not
    /// is refused naming it, before the provider is asked.
    fn path_text<'a>(&self, op: &str, path: &'a Path) -> Result<&'a str, ProviderError> {
        path.to_str().ok_or_else(|| {
            ProviderError::new(format!(
                "the provider program {} cannot be asked {op} about {}, a path that is not UTF-8",
                self.command.program(),
                path.display()
            ))
        })
    }
}

impl Provider for ProgramProvider {
    fn workspace(&self, directory: &Path) -> Result<Workspace, ProviderError> {
        let workspace: Workspace = self.ask(&ProviderRequest::Workspace {
            directory: self.path_text("workspace", directory)?,
        })?;
        if [
            &workspace.repository,
            &workspace.head_sha,
            &workspace.head_ref,
        ]
        .iter()
        .any(|part| part.trim().is_empty())
        {
            return Err(ProviderError::new(format!(
                "the provider program {} answered workspace without a repository, commit or branch",
                self.command.program()
            )));
        }
        Ok(workspace)
    }

    fn entries(&self, query: &EntriesQuery) -> Result<Listing, ProviderError> {
        let ask = |newest| {
            self.ask::<ListingWire>(&ProviderRequest::Entries {
                repository: &query.repository,
                artifact: &query.artifact,
                after: query.after.as_deref(),
                revision: query.revision.as_deref(),
                newest,
            })
        };
        // A provider program written before `newest` may refuse a member it does not know;
        // asked without it, it lists every entry, which holds the newest ones.
        let wire = match ask(query.newest) {
            Err(error)
                if query.newest.is_some() && error.reason.contains("unknown field `newest`") =>
            {
                ask(None)?
            }
            answer => answer?,
        };
        if wire.unchanged && !wire.entries.is_empty() {
            return Err(ProviderError::new(format!(
                "the provider program {} answered entries unchanged yet listed entries",
                self.command.program()
            )));
        }
        let blank = |text: &str| text.trim().is_empty();
        if wire
            .entries
            .iter()
            .any(|entry| blank(&entry.key) || blank(&entry.branch) || blank(&entry.head_sha))
        {
            return Err(ProviderError::new(format!(
                "the provider program {} listed an entry with no key, branch or commit",
                self.command.program()
            )));
        }
        Ok(Listing {
            entries: wire.entries,
            complete: wire.complete,
            revision: wire.revision,
            unchanged: wire.unchanged,
            cost: wire.cost,
        })
    }

    fn entry(
        &self,
        repository: &str,
        key: &str,
        output: &Path,
    ) -> Result<Downloaded, ProviderError> {
        let wire: DownloadedWire = self.ask(&ProviderRequest::Entry {
            repository,
            key,
            output: self.path_text("entry", output)?,
        })?;
        Ok(Downloaded {
            files: wire.files,
            cost: wire.cost,
        })
    }

    fn commits(&self, query: &CommitsQuery) -> Result<CommitListing, ProviderError> {
        let directory = query
            .directory
            .as_deref()
            .map(|directory| self.path_text("commits", directory))
            .transpose()?;
        let wire: CommitListingWire = self.ask(&ProviderRequest::Commits {
            repository: &query.repository,
            base_ref: &query.base_ref,
            after: query.after.as_deref(),
            since: query.since.as_ref(),
            directory,
        })?;
        if wire
            .commits
            .iter()
            .any(|commit| commit.sha.trim().is_empty())
        {
            return Err(ProviderError::new(format!(
                "the provider program {} listed a commit with no hash",
                self.command.program()
            )));
        }
        Ok(CommitListing {
            commits: wire
                .commits
                .into_iter()
                .map(|wire| ListedCommit {
                    commit: Commit {
                        sha: wire.sha,
                        summary: wire.summary,
                        author: wire.author,
                        committed_at: wire.committed_at,
                        url: wire.url,
                    },
                    parents: wire.parents,
                })
                .collect(),
            complete: wire.complete,
            cost: wire.cost,
        })
    }
}
