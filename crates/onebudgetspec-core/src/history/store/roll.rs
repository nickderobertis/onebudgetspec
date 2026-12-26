//! Writing a base push's rolling entry: everything since the newest checkpoint, rolled forward
//! from the entry of the push before.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::num::NonZeroU32;
use std::path::Path;

use chrono::{DateTime, Utc};

use super::{
    Bundle, Following, HistoryError, PACK_FILE, ROLLING_FILE, RUN_FILE, Reach, Reader, Store,
    StoredListing, base_entries, checked, chosen_updates, read_exactly,
};
use crate::history::checkpoint::{HistoryUpdate, UPDATE_FILE, Update, fold_push};
use crate::history::provider::{CommitsQuery, EntriesQuery, ListedEntry, Listing};
use crate::history::rolling::{
    BasePush, ROLLING_ARTIFACT, Rolled, RolledCheckpoint, RolledCommit, RolledListed, UnplacedEntry,
};
use crate::history::setup::{Measurements, Unit};
use crate::history::{Commit, HistoryPack, SavedRuns};
use crate::measured::MeasuredRun;

/// A base push about to save its rolling entry.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct Push {
    /// Its own run.
    pub run: MeasuredRun,
    /// The runs it measured or found for base commits missing from the history it read, oldest
    /// first.
    pub filled: Vec<MeasuredRun>,
    /// The base branch's commits as its own checkout lists them, oldest first; any after its
    /// own commit are left out.
    pub commits: Vec<Commit>,
    /// How far back `commits` go: see [`Push::shallow`].
    reach: Reach,
}

impl Push {
    /// The push that saved `run`, in a checkout whose base branch holds `commits`, oldest
    /// first, from the branch's start.
    #[must_use]
    pub fn new(run: MeasuredRun, commits: Vec<Commit>) -> Self {
        Self {
            run,
            filled: Vec::new(),
            commits,
            reach: Reach::Whole,
        }
    }

    /// The same push, in a checkout whose commits stop short of the branch's start: it is rolled
    /// forward only from a checkpoint they hold.
    #[must_use]
    pub fn shallow(self) -> Self {
        Self {
            reach: Reach::CutShort,
            ..self
        }
    }

    /// The push that saved `run`, its branch's commits those the checkout of `store`'s working
    /// directory holds, as the provider lists them.
    ///
    /// # Errors
    /// When the provider cannot list them.
    pub fn in_checkout(store: &Store, unit: &Unit, run: MeasuredRun) -> Result<Self, HistoryError> {
        let mut query = CommitsQuery::new(unit.repository.clone(), unit.base_ref.clone());
        query.directory = Some(store.working_directory.clone());
        let listing = store.provider.commits(&query)?;
        store.spend(listing.cost);
        let mut commits: Vec<Commit> = listing
            .commits
            .into_iter()
            .map(|listed| listed.commit)
            .collect();
        commits.reverse();
        Ok(Self {
            reach: Reach::from(listing.complete),
            ..Self::new(run, commits)
        })
    }

    /// This push, having filled in `filled`, oldest first.
    #[must_use]
    pub fn filling(mut self, filled: Vec<MeasuredRun>) -> Self {
        self.filled = filled;
        self
    }
}

/// The saved run `bytes` hold, as a [`RUN_FILE`], every figure read as it was written.
///
/// # Errors
/// When they do not parse, or are not a valid run.
pub fn read_run(bytes: &[u8]) -> Result<MeasuredRun, HistoryError> {
    let run: MeasuredRun = read_exactly(bytes)
        .map_err(|error| HistoryError::new(format!("it is not a saved run: {error}")))?;
    crate::comparison::validate_run(&run.run)
        .map_err(|reason| HistoryError::new(format!("it is not a valid run: {reason}")))?;
    Ok(run)
}

/// A push's own listings, each newest first: what [`roll_listed`] rolls forward over.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushListings {
    /// The entries of [`ROLLING_ARTIFACT`], back at least to the newest the update before
    /// states it listed.
    pub rolling: Listing,
    /// The results artifact's, back at least to the newest the update before states it listed;
    /// entries of other branches among them are passed over.
    pub results: Listing,
}

impl PushListings {
    /// `rolling` and `results`, each newest first.
    #[must_use]
    pub fn new(rolling: Listing, results: Listing) -> Self {
        Self { rolling, results }
    }
}

/// What a base push saves as its entry of [`ROLLING_ARTIFACT`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct RolledPush {
    /// Its own run, saved as [`RUN_FILE`].
    pub run: MeasuredRun,
    /// The history rolled forward to it, saved as [`UPDATE_FILE`].
    pub update: HistoryUpdate,
    /// The checkpoint it writes, saved as [`PACK_FILE`]; `None` where none is due.
    pub checkpoint: Option<HistoryPack>,
    /// One plain sentence for each thing left out or put off, for whoever saves it to print.
    pub notes: Vec<String>,
}

impl RolledPush {
    /// Each file of the entry, by name.
    ///
    /// # Errors
    /// When a document cannot be written as JSON.
    pub fn files(&self) -> Result<Vec<(&'static str, Vec<u8>)>, HistoryError> {
        let unwritten = |error: serde_json::Error| HistoryError::new(error.to_string());
        let mut files = vec![
            (RUN_FILE, serde_json::to_vec(&self.run).map_err(unwritten)?),
            (
                UPDATE_FILE,
                serde_json::to_vec(&self.update).map_err(unwritten)?,
            ),
        ];
        if let Some(checkpoint) = &self.checkpoint {
            files.push((
                PACK_FILE,
                serde_json::to_vec(checkpoint).map_err(unwritten)?,
            ));
        }
        Ok(files)
    }

    /// Write each file into `directory`, made where it is missing, removing the ones an
    /// earlier push left there first, so that no checkpoint of another push is saved as this
    /// one's.
    ///
    /// # Errors
    /// When a file cannot be removed or written.
    pub fn save(&self, directory: &Path) -> Result<(), HistoryError> {
        let failed = |path: &Path, error: &std::io::Error| {
            HistoryError::new(format!("cannot write {}: {error}", path.display()))
        };
        let files = self.files()?;
        fs::create_dir_all(directory).map_err(|error| failed(directory, &error))?;
        for name in [RUN_FILE, UPDATE_FILE, PACK_FILE] {
            let path = directory.join(name);
            match fs::remove_file(&path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(failed(&path, &error));
                }
                _ => {}
            }
        }
        for (name, bytes) in files {
            let path = directory.join(name);
            fs::write(&path, bytes).map_err(|error| failed(&path, &error))?;
        }
        Ok(())
    }
}

/// Roll `unit`'s history forward to `push`: list the newest rolling entries, take the newest
/// one of a commit `push`'s checkout holds as the push before, take in every base push it does
/// not account for, and write a new checkpoint once `every` base commits follow the newest.
/// It downloads the push before's entry, the entries it takes in and, for a new checkpoint,
/// the one before where that entry does not hold it. With no entry to roll forward, or none
/// that can be, the history is read whole once, as [`refresh`](super::refresh) reads it
/// without rolling entries but from no checkpoint of a commit `push`'s checkout does not list,
/// and saved as a checkpoint.
///
/// # Errors
/// When `unit` names nothing or keeps its measurements in a folder; `push`'s run is not a
/// valid run of a commit its checkout lists; the provider or the cache fails; or the history
/// has to be read whole and its listings, or `push`'s commits, are incomplete, so that no
/// checkpoint would be exact.
pub fn roll(
    store: &Store,
    unit: &Unit,
    push: &Push,
    every: NonZeroU32,
) -> Result<RolledPush, HistoryError> {
    let roller = Roller::new(store, unit, push, every)?;
    let mut rolling = roller.list(&roller.reader.newest_query())?;
    let Some(before) = roller.before(&rolling.entries)? else {
        return roller.afresh(&rolling);
    };
    let reached = before.rolled.listed.rolling.as_deref();
    let mut back = Reach::from(reaches(&rolling, reached));
    if !back.is_whole() {
        // The page of newest entries stops short of the last one accounted for.
        let mut query = EntriesQuery::new(unit.repository.clone(), ROLLING_ARTIFACT);
        query.after = reached.map(str::to_owned);
        rolling = roller.list(&query)?;
        back = Reach::from(rolling.complete);
        // Every entry since that one is not every entry: the checkpoint may be older.
        rolling.complete &= query.after.is_none();
    }
    let mut query = EntriesQuery::new(unit.repository.clone(), roller.results.clone());
    query.after.clone_from(&before.rolled.listed.results);
    let results = roller.list(&query)?;
    roller.forward(&before, &PushListings::new(rolling, results), back)
}

/// [`roll`] over `listed`, the push's own listings, asking for no other but where the history
/// has to be read whole. One that does not reach back to what the update before states it
/// listed is rolled over as far as it goes, and the update says so, for the next push to list
/// back to.
///
/// # Errors
/// As [`roll`], and when `listed` holds an entry with no key, branch or commit.
pub fn roll_listed(
    store: &Store,
    unit: &Unit,
    push: &Push,
    every: NonZeroU32,
    listed: &PushListings,
) -> Result<RolledPush, HistoryError> {
    let blank = |text: &str| text.trim().is_empty();
    let mut entries = listed.rolling.entries.iter().chain(&listed.results.entries);
    if entries.any(|entry| blank(&entry.key) || blank(&entry.branch) || blank(&entry.head_sha)) {
        return Err(HistoryError::new(
            "the push's listings hold an entry with no key, branch or commit",
        ));
    }
    let roller = Roller::new(store, unit, push, every)?;
    match roller.before(&listed.rolling.entries)? {
        Some(before) => {
            let reached = before.rolled.listed.rolling.as_deref();
            let back = Reach::from(reaches(&listed.rolling, reached));
            roller.forward(&before, listed, back)
        }
        None => roller.afresh(&listed.rolling),
    }
}

/// Whether `listing` holds every entry newer than `reached`.
fn reaches(listing: &Listing, reached: Option<&str>) -> bool {
    listing.complete
        || reached.is_some_and(|key| listing.entries.iter().any(|entry| entry.key == key))
}

/// How far a push's listings reached, and the results entries it could not place.
struct Listed {
    reached: RolledListed,
    unplaced: Vec<UnplacedEntry>,
}

/// The push before: its entry's key and its update.
struct Before {
    key: String,
    created_at: DateTime<Utc>,
    head_sha: String,
    filled: Vec<MeasuredRun>,
    rolled: Rolled,
}

/// What was found of the rolling entries a push lists.
#[derive(Default)]
struct Seen {
    /// The base pushes since the checkpoint, by commit.
    pushes: HashMap<String, BasePush>,
    accounted: Vec<String>,
    /// How many entries taken in are of each commit, and when the newest was saved.
    taken: HashMap<String, (usize, DateTime<Utc>)>,
    /// The oldest entry of a push later than this one, which its own update cannot take in.
    later: Option<String>,
}

/// Each commit's runs by its place on the branch: folding them all keeps the newest.
type Placed = BTreeMap<usize, Vec<MeasuredRun>>;

/// What earlier files hold for a new checkpoint to start from.
#[derive(Default)]
struct Earlier {
    /// The compact history folded onto.
    pack: Option<HistoryPack>,
    /// Runs held one by one elsewhere.
    runs: Placed,
}

/// The checkpoint before a new one.
enum CheckpointBefore {
    /// Its compact history; `None` where the branch had none yet.
    Read(Option<Box<HistoryPack>>),
    /// No longer to be had.
    Gone,
}

struct Roller<'a> {
    reader: Reader<'a>,
    push: &'a Push,
    every: usize,
    /// The results artifact.
    results: String,
    /// The branch through the push's own commit, oldest first.
    commits: &'a [Commit],
    place: HashMap<&'a str, usize>,
}

impl<'a> Roller<'a> {
    fn new(
        store: &'a Store,
        unit: &'a Unit,
        push: &'a Push,
        every: NonZeroU32,
    ) -> Result<Self, HistoryError> {
        checked(unit)?;
        let Measurements::Ci { artifact, .. } = &unit.measurements else {
            return Err(HistoryError::new(format!(
                "{} keeps its measurements in a folder, which no base push rolls forward",
                unit.repository
            )));
        };
        let run = &push.run.run;
        let of_push = |what: String| HistoryError::new(format!("the push's run {what}"));
        crate::comparison::validate_run(run)
            .map_err(|reason| of_push(format!("is not valid: {reason}")))?;
        if run.base_ref != unit.base_ref {
            return Err(of_push(format!(
                "is of base branch {}, not {}",
                run.base_ref, unit.base_ref
            )));
        }
        let own = push
            .commits
            .iter()
            .position(|commit| commit.sha == run.head_sha)
            .ok_or_else(|| {
                of_push(format!(
                    "measured {}, which its checkout's commits do not list",
                    run.head_sha
                ))
            })?;
        let commits = &push.commits[..=own];
        let place: HashMap<&str, usize> = commits
            .iter()
            .enumerate()
            .map(|(at, commit)| (commit.sha.as_str(), at))
            .collect();
        if place.len() != commits.len() {
            return Err(HistoryError::new(
                "the push's checkout lists a base commit twice",
            ));
        }
        Ok(Self {
            reader: Reader { store, unit },
            push,
            every: usize::try_from(every.get()).unwrap_or(usize::MAX),
            results: artifact.clone(),
            commits,
            place,
        })
    }

    fn own(&self) -> &Commit {
        &self.commits[self.commits.len() - 1]
    }

    fn list(&self, query: &EntriesQuery) -> Result<Listing, HistoryError> {
        let listing = self.reader.provider().entries(query)?;
        self.reader.store.spend(listing.cost);
        Ok(listing)
    }

    fn on_base<'l>(&self, entries: &'l [ListedEntry]) -> impl Iterator<Item = &'l ListedEntry> {
        let base_ref = self.reader.unit.base_ref.clone();
        entries.iter().filter(move |entry| entry.branch == base_ref)
    }

    fn readable(&self, entry: &ListedEntry) -> bool {
        !entry.expired || self.reader.holds(&entry.key)
    }

    /// Entry `key`'s files, checked whole.
    fn bundle(&self, key: &str) -> Result<Bundle, HistoryError> {
        self.reader.whole(key, self.reader.entry(key)?)
    }

    /// The update `bundle`, entry `key`'s, rolls the history forward by.
    fn update_in(&self, bundle: &Bundle, head_sha: &str) -> Option<HistoryUpdate> {
        read_exactly::<HistoryUpdate>(bundle.file(UPDATE_FILE)?)
            .ok()
            .filter(|update| {
                update.head_sha == head_sha
                    && update.base_ref == self.reader.unit.base_ref
                    && update.problem().is_none()
                    && update.rolled.is_some()
            })
    }

    /// The newest of `entries` whose commit is this push's or one before it, when its update
    /// can be rolled forward: it reads, and its checkpoint is of a commit still on the branch.
    /// One with no checkpoint starts at the branch's start, which the push must then list.
    fn before(&self, entries: &[ListedEntry]) -> Result<Option<Before>, HistoryError> {
        let Some(entry) = self
            .on_base(entries)
            .find(|entry| self.place.contains_key(entry.head_sha.as_str()))
            .filter(|entry| self.readable(entry))
        else {
            return Ok(None);
        };
        let bundle = self.bundle(&entry.key)?;
        Ok(self.update_in(&bundle, &entry.head_sha).and_then(|update| {
            let rolled = update.rolled?;
            let on_branch = rolled
                .checkpoint
                .as_ref()
                .map_or(self.push.reach.is_whole(), |checkpoint| {
                    self.place.contains_key(checkpoint.sha())
                });
            on_branch.then(|| Before {
                key: entry.key.clone(),
                created_at: entry.created_at,
                head_sha: update.head_sha,
                filled: update.filled,
                rolled,
            })
        }))
    }

    /// What entry `key`, saved at `head_sha`, holds of its push.
    fn push_in(&self, key: &str, head_sha: &str, bundle: &Bundle) -> BasePush {
        if let Err(error) = self.reader.run_of(key, head_sha, bundle) {
            return BasePush::Skipped {
                entry: key.to_owned(),
                reason: error.reason,
            };
        }
        // A rolling entry's update names the runs its push filled in as a results entry's does.
        let rolled = self.update_in(bundle, head_sha).map(|update| update.filled);
        match self.reader.update_of(key, head_sha, bundle) {
            Some(update) => BasePush::Run {
                run: Box::new(update.run),
                filled: rolled.unwrap_or(update.filled),
            },
            None => BasePush::Skipped {
                entry: key.to_owned(),
                reason: format!("{RUN_FILE} of entry {key} does not read"),
            },
        }
    }

    /// Whether the push that saved rolling entry `entry` came after this one: it lists this
    /// push's commit, or its checkpoint holds it.
    fn is_later(&self, entry: &ListedEntry, rolling: &Listing) -> Result<bool, HistoryError> {
        let own = &self.own().sha;
        let Some(update) = self.reader.outline(&entry.key, &entry.head_sha)?.update else {
            return Ok(false);
        };
        if update.commits.contains(own) {
            return Ok(true);
        }
        let Some(checkpoint) = &update.checkpoint else {
            return Ok(false);
        };
        if checkpoint.sha() == own {
            return Ok(true);
        }
        if self.place.contains_key(checkpoint.sha()) {
            return Ok(false);
        }
        let key = checkpoint.entry(&entry.key);
        if !self
            .reader
            .is_checkpoint(key, checkpoint.sha(), &stored(rolling))?
        {
            return Ok(false);
        }
        let mut framed = self.reader.entry_framed(key)?;
        let summary = self.reader.summary(key, &mut framed)?;
        Ok(summary.commits.contains(own))
    }

    /// The update rolled forward from `before` over `listed`, whose rolling entries go `back` to
    /// the newest `before` listed or stop short of it, with a checkpoint when one is due.
    fn forward(
        &self,
        before: &Before,
        listed: &PushListings,
        back: Reach,
    ) -> Result<RolledPush, HistoryError> {
        // One the host no longer keeps leaves every reader with the whole read.
        if before.rolled.checkpoint.as_ref().is_some_and(|checkpoint| {
            let key = checkpoint.entry(&before.key);
            let held = listed.rolling.entries.iter().find(|entry| entry.key == key);
            held.map_or(listed.rolling.complete, |entry| entry.expired)
        }) {
            return self.afresh(&listed.rolling);
        }
        let start = before
            .rolled
            .checkpoint
            .as_ref()
            .and_then(|checkpoint| self.place.get(checkpoint.sha()))
            .map_or(0, |at| at + 1);
        let mut seen = Seen {
            accounted: before.rolled.accounted.clone(),
            ..Seen::default()
        };
        for commit in &before.rolled.commits {
            let Some(mut push) = commit.push.clone() else {
                continue;
            };
            if commit.sha == before.head_sha
                && let BasePush::Run { filled, .. } = &mut push
            {
                filled.clone_from(&before.filled);
            }
            seen.pushes.insert(commit.sha.clone(), push);
        }
        seen.accounted.push(before.key.clone());
        seen.taken
            .insert(before.head_sha.clone(), (1, before.created_at));
        if !self.take_rolling(&mut seen, start, &listed.rolling)? {
            return self.afresh(&listed.rolling);
        }
        let mut unplaced = Vec::new();
        self.take_results(
            &mut seen,
            start,
            &before.rolled.unplaced,
            &listed.results.entries,
            &mut unplaced,
        )?;
        let reached = RolledListed {
            rolling: if back.is_whole() {
                seen.reached(&listed.rolling.entries)
                    .or(before.rolled.listed.rolling.clone())
            } else {
                before.rolled.listed.rolling.clone()
            },
            results: if reaches(&listed.results, before.rolled.listed.results.as_deref()) {
                newest_key(&listed.results).or(before.rolled.listed.results.clone())
            } else {
                before.rolled.listed.results.clone()
            },
        };
        let checkpoint = before.rolled.checkpoint.as_ref().map(|checkpoint| {
            let (sha, committed_at) = (
                checkpoint.sha().to_owned(),
                checkpoint.commit().committed_at,
            );
            RolledCheckpoint::Entry {
                entry: checkpoint.entry(&before.key).to_owned(),
                sha,
                committed_at,
            }
        });
        let mut notes = Vec::new();
        let after = self.commits.len() - start;
        if after == 0 || after >= self.every {
            match self.checkpoint_before(checkpoint.as_ref(), &listed.rolling) {
                Ok(CheckpointBefore::Read(pack)) => {
                    // One an earlier push could not place either is of no commit to come.
                    let mut placeable = unplaced.clone();
                    placeable.retain(|entry| !before.rolled.unplaced.contains(entry));
                    let reach = Listed {
                        reached: reached.clone(),
                        unplaced: placeable,
                    };
                    let entries = &listed.rolling.entries;
                    let earlier = Earlier {
                        pack: pack.map(|pack| *pack),
                        ..Earlier::default()
                    };
                    match self.checkpointed(earlier, &seen, start, reach, entries) {
                        Err(error) if after > 0 => notes.push(put_off(after, &error)),
                        written => return written,
                    }
                }
                Ok(CheckpointBefore::Gone) => return self.afresh(&listed.rolling),
                // The update still holds every push, so the next one can write the checkpoint.
                Err(error) if after > 0 => notes.push(put_off(after, &error)),
                // Only a failing cache gets here, a push run again having its checkpoint in
                // `before`'s own entry: a test would need a cache double failing at this one
                // read, for a line that only passes on what `history_cache.rs` proves is named.
                Err(error) => return Err(error),
            }
        }
        let rolled = Rolled {
            checkpoint,
            commits: self.rolled_commits(&seen, start),
            accounted: self.listed_of(&seen, &listed.rolling.entries),
            listed: reached,
            unplaced,
        };
        Ok(self.saved(rolled, None, notes))
    }

    /// What the next checkpoint is folded onto, `checkpoint` being the one before it.
    fn checkpoint_before(
        &self,
        checkpoint: Option<&RolledCheckpoint>,
        rolling: &Listing,
    ) -> Result<CheckpointBefore, HistoryError> {
        let Some(RolledCheckpoint::Entry { entry, sha, .. }) = checkpoint else {
            return Ok(CheckpointBefore::Read(None));
        };
        if !self.reader.is_checkpoint(entry, sha, &stored(rolling))? {
            return Ok(CheckpointBefore::Gone);
        }
        let framed = self.reader.entry_framed(entry)?;
        self.reader
            .checkpoint_pack(entry, framed)
            .map(|pack| CheckpointBefore::Read(Some(Box::new(pack))))
    }

    /// Take in the rolling entries `seen` does not account for: of a commit after the
    /// checkpoint, its run; of one the checkpoint covers, or no longer on the branch, nothing.
    /// False where one holds a checkpoint other than the one this push follows, a newer one or
    /// one of a commit no longer on the branch: only a history read whole says which to follow.
    fn take_rolling(
        &self,
        seen: &mut Seen,
        start: usize,
        rolling: &Listing,
    ) -> Result<bool, HistoryError> {
        let known: HashSet<String> = seen.accounted.iter().cloned().collect();
        let entries: Vec<&ListedEntry> = self
            .on_base(&rolling.entries)
            .filter(|entry| !known.contains(&entry.key))
            .collect();
        for entry in entries.into_iter().rev() {
            let place = self.place.get(entry.head_sha.as_str()).copied();
            let own = entry.head_sha == self.own().sha;
            if !own && self.readable(entry) {
                let bundle = self.bundle(&entry.key)?;
                match place {
                    Some(at) if at >= start && bundle.file(PACK_FILE).is_none() => {
                        let push = self.push_in(&entry.key, &entry.head_sha, &bundle);
                        seen.take(&entry.head_sha, push);
                        let taken = seen.taken.entry(entry.head_sha.clone());
                        let taken = taken.or_insert((0, entry.created_at));
                        *taken = (taken.0 + 1, taken.1.max(entry.created_at));
                    }
                    None if self.is_later(entry, rolling)? => {
                        seen.later.get_or_insert_with(|| entry.key.clone());
                        continue;
                    }
                    _ if bundle.file(PACK_FILE).is_some() => return Ok(false),
                    _ => {}
                }
            }
            seen.accounted.push(entry.key.clone());
        }
        Ok(true)
    }

    /// Take in each base push's results entry that no rolling entry carries, `carried` those an
    /// earlier push could not place; the ones this push cannot place are added to `unplaced`.
    fn take_results(
        &self,
        seen: &mut Seen,
        start: usize,
        carried: &[UnplacedEntry],
        entries: &[ListedEntry],
        unplaced: &mut Vec<UnplacedEntry>,
    ) -> Result<(), HistoryError> {
        // The newest entry of each commit, when it was saved, and how many there are.
        let mut newest: Vec<(&str, &str, Option<DateTime<Utc>>, usize)> = Vec::new();
        let listed = self
            .on_base(entries)
            .filter(|entry| self.readable(entry))
            .map(|entry| {
                (
                    entry.key.as_str(),
                    entry.head_sha.as_str(),
                    Some(entry.created_at),
                )
            });
        let carried = carried
            .iter()
            .map(|entry| (entry.entry.as_str(), entry.head_sha.as_str(), None));
        for (key, head_sha, created_at) in listed.chain(carried) {
            match newest.iter_mut().find(|(_, head, ..)| *head == head_sha) {
                Some((.., count)) => *count += 1,
                None => newest.push((key, head_sha, created_at, 1)),
            }
        }
        for (key, head_sha, created_at, count) in newest {
            match self.place.get(head_sha) {
                None => unplaced.push(UnplacedEntry {
                    entry: key.to_owned(),
                    head_sha: head_sha.to_owned(),
                }),
                Some(at) if *at >= start && head_sha != self.own().sha => {
                    // A push saves its results, then the rolling entry that carries them: the
                    // ones saved after a commit's last rolling entry, or beyond as many, are in
                    // none.
                    let carried = seen
                        .taken
                        .get(head_sha)
                        .is_some_and(|(taken, last)| count <= *taken && created_at <= Some(*last));
                    if !carried {
                        let bundle = self.reader.update_entry(key)?;
                        let push = self.push_in(key, head_sha, &bundle);
                        seen.take(head_sha, push);
                    }
                }
                Some(_) => {}
            }
        }
        Ok(())
    }

    /// The entries of `entries` that `seen` accounts for: a reader's own newest ones hold no
    /// older entry than a push's do.
    fn listed_of(&self, seen: &Seen, entries: &[ListedEntry]) -> Vec<String> {
        let accounted: HashSet<&str> = seen.accounted.iter().map(String::as_str).collect();
        self.on_base(entries)
            .filter(|entry| accounted.contains(entry.key.as_str()))
            .map(|entry| entry.key.clone())
            .collect()
    }

    /// Each commit from place `start` through the push's own, with what its push saved.
    fn rolled_commits(&self, seen: &Seen, start: usize) -> Vec<RolledCommit> {
        self.commits[start..]
            .iter()
            .map(|commit| {
                let push = if commit.sha == self.own().sha {
                    Some(BasePush::Run {
                        run: Box::new(self.push.run.clone()),
                        filled: Vec::new(),
                    })
                } else {
                    seen.pushes.get(&commit.sha).cloned()
                };
                RolledCommit::new(commit.clone(), push)
            })
            .collect()
    }

    /// The push's entry holding `rolled` and `checkpoint`.
    fn saved(
        &self,
        rolled: Rolled,
        checkpoint: Option<HistoryPack>,
        notes: Vec<String>,
    ) -> RolledPush {
        let run = &self.push.run.run;
        RolledPush {
            run: self.push.run.clone(),
            update: HistoryUpdate::new(
                run.repository.clone(),
                run.base_ref.clone(),
                run.head_sha.clone(),
                self.push.filled.clone(),
            )
            .rolling(rolled),
            checkpoint,
            notes,
        }
    }

    /// The push's entry holding a new checkpoint: `earlier`, `seen`'s pushes from place `start`,
    /// then this one, folded oldest first.
    fn checkpointed(
        &self,
        earlier: Earlier,
        seen: &Seen,
        start: usize,
        listed: Listed,
        entries: &[ListedEntry],
    ) -> Result<RolledPush, HistoryError> {
        let mut notes = Vec::new();
        let (mut pack, mut runs) = self.filled_in(earlier);
        let own_place = self.commits.len() - 1;
        let mut pushes: BTreeMap<usize, Update> = self
            .commits
            .iter()
            .enumerate()
            .skip(start)
            .filter_map(|(at, commit)| match seen.pushes.get(&commit.sha)? {
                BasePush::Run { run, filled } => {
                    Some((at, Update::new(run.as_ref().clone(), filled.clone())))
                }
                BasePush::Skipped { .. } => None,
            })
            .collect();
        pushes.insert(
            own_place,
            Update::new(self.push.run.clone(), self.push.filled.clone()),
        );
        // A fold takes every commit after the one it folds to be older than the branch.
        for at in 0..=own_place {
            let push = pushes.remove(&at);
            let mut alone = runs.remove(&at).unwrap_or_default();
            alone.retain(|run| push.as_ref().is_none_or(|push| !same_run(&push.run, run)));
            let alone = alone.into_iter().map(|run| Update::new(run, Vec::new()));
            for update in alone.chain(push) {
                if let Some(packed) = fold_push(pack.as_ref(), &update, self.commits) {
                    pack = Some(packed.history);
                    notes = packed.notes;
                }
            }
        }
        let own = self.own();
        let pack = pack
            .filter(|pack| {
                pack.commits()
                    .last()
                    .is_some_and(|last| last.sha == own.sha)
            })
            .ok_or_else(|| {
                HistoryError::new(format!(
                    "the push's run of {} could not be folded into a checkpoint",
                    own.sha
                ))
            })?;
        let rolled = Rolled {
            checkpoint: Some(RolledCheckpoint::ThisBundle {
                sha: own.sha.clone(),
                committed_at: own.committed_at,
            }),
            commits: Vec::new(),
            accounted: self.listed_of(seen, entries),
            listed: listed.reached,
            unplaced: listed.unplaced,
        };
        Ok(self.saved(rolled, Some(pack), notes))
    }

    /// The push's entry with no update before it to roll forward: the history read whole, as a
    /// reader without rolling entries reads it, up to this push, from the newest checkpoint of a
    /// commit on its branch, and saved as a checkpoint; a branch with none and fewer than
    /// `every` commits is rolled forward from its start.
    fn afresh(&self, rolling: &Listing) -> Result<RolledPush, HistoryError> {
        let reader = &self.reader;
        let Measurements::Ci { history, .. } = &reader.unit.measurements else {
            return Err(HistoryError::new("no base push rolls a folder forward"));
        };
        if !self.push.reach.is_whole() {
            return Err(HistoryError::new(format!(
                "the push's checkout lists only the newest {} commits of {}, which do not reach a checkpoint to roll forward from: fetch the branch's whole history",
                self.commits.len(),
                reader.unit.base_ref
            )));
        }
        let started = Utc::now();
        let mut seen = self.not_later(rolling)?;
        // Listed for this push alone: a reader sharing the cache has yet to look for itself.
        let listed = |artifact: &str| {
            let query = EntriesQuery::new(reader.unit.repository.clone(), artifact);
            self.list(&query).map(|listing| stored(&listing))
        };
        // A checkpoint of any other commit, one a force push abandoned or a later push's, holds
        // runs that are no part of this push's history.
        let on_branch = |sha: &str| self.place.contains_key(sha);
        let listing = reader.with_rolling(listed(history)?, &stored(rolling), on_branch)?;
        let results = listed(&self.results)?;
        let mut packs = reader.packs(&listing, on_branch)?;
        // One that does not read is passed over, as a reader passes it over.
        packs.retain(|(_, _, summary)| summary.newest.is_some());
        let own_commits = self.stored_commits(started);
        let summary = packs.first().map(|(_, _, summary)| summary);
        // However many there are, all are folded: only a checkpoint ends their being too many.
        let updates: Vec<(String, String)> =
            if let Following::Unavailable(super::Unavailable::ListingIncomplete(incomplete)) =
                reader.following(summary, &results, &own_commits)
            {
                return Err(HistoryError::new(format!(
                    "no checkpoint of {} would be exact: {}",
                    reader.unit.repository,
                    incomplete.line(&reader.unit.repository)
                )));
            } else {
                super::keyed(&chosen_updates(
                    &reader.unit.base_ref,
                    summary.and_then(|summary| summary.newest.as_deref()),
                    reader.uncovered(summary, &results),
                    self.commits,
                ))
            };
        for (key, head_sha) in &updates {
            if *head_sha != self.own().sha {
                let bundle = reader.update_entry(key)?;
                let push = self.push_in(key, head_sha, &bundle);
                seen.take(head_sha, push);
            }
        }
        let start = summary
            .and_then(|summary| summary.newest.as_deref())
            .and_then(|sha| self.place.get(sha))
            .map_or(0, |at| at + 1);
        let listed = Listed {
            reached: RolledListed {
                rolling: seen.reached(&rolling.entries),
                results: results.entries.first().map(|entry| entry.key.clone()),
            },
            // One saved since this push's commit may be of a later push's; an older one is of a
            // commit no longer on the branch.
            unplaced: base_entries(&results, &reader.unit.base_ref)
                .filter(|entry| {
                    entry.created_at >= self.own().committed_at
                        && !self.place.contains_key(entry.head_sha.as_str())
                })
                .map(|entry| UnplacedEntry {
                    entry: entry.key.clone(),
                    head_sha: entry.head_sha.clone(),
                })
                .collect(),
        };
        let mut packs = packs.into_iter();
        let pack = packs
            .next()
            .map(|(key, framed, _)| reader.checkpoint_pack(&key, framed))
            .transpose()?;
        let earlier = if let Some(newest) = pack {
            let others = packs
                .map(|(key, framed, _)| reader.checkpoint_pack(&key, framed))
                .collect::<Result<Vec<_>, _>>()?;
            self.overlapping(newest, others)
        } else {
            let runs = self.placed(self.twenty_commits(&results)?);
            if runs.is_empty() && self.commits.len() < self.every {
                let rolled = Rolled {
                    checkpoint: None,
                    commits: self.rolled_commits(&seen, 0),
                    accounted: self.listed_of(&seen, &rolling.entries),
                    listed: listed.reached,
                    unplaced: listed.unplaced,
                };
                return Ok(self.saved(rolled, None, Vec::new()));
            }
            Earlier { pack: None, runs }
        };
        self.checkpointed(earlier, &seen, start, listed, &rolling.entries)
    }

    /// The entries of `rolling` as accounted for by a history read whole up to this push: each
    /// but a later push's.
    fn not_later(&self, rolling: &Listing) -> Result<Seen, HistoryError> {
        let mut seen = Seen::default();
        for entry in self
            .on_base(&rolling.entries)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            if !self.place.contains_key(entry.head_sha.as_str())
                && self.readable(entry)
                && self.is_later(entry, rolling)?
            {
                seen.later.get_or_insert_with(|| entry.key.clone());
            } else {
                seen.accounted.push(entry.key.clone());
            }
        }
        Ok(seen)
    }

    /// The branch's commits as a history read whole takes them, listed at `made_at`.
    fn stored_commits(&self, made_at: DateTime<Utc>) -> super::StoredCommits {
        let mut stored = super::StoredCommits {
            made_at: Some(made_at),
            ..super::StoredCommits::default()
        };
        stored.commits = self
            .commits
            .iter()
            .rev()
            .map(|commit| super::CommitDoc {
                sha: commit.sha.clone(),
                summary: commit.summary.clone(),
                author: commit.author.clone(),
                committed_at: commit.committed_at,
                url: commit.url.clone(),
                parents: Vec::new(),
            })
            .collect();
        stored
    }

    /// `runs` by their commit's place on the branch, each run once.
    fn placed(&self, runs: impl IntoIterator<Item = MeasuredRun>) -> Placed {
        let mut placed = Placed::new();
        for run in runs {
            if let Some(at) = self.place.get(run.run.head_sha.as_str()) {
                let held = placed.entry(*at).or_default();
                if !held.iter().any(|held| same_run(held, &run)) {
                    held.push(run);
                }
            }
        }
        placed
    }

    /// What `newest` and `others`, the checkpoints that overlap it, newest first, hold together.
    /// The oldest that counts all the ones after it dropped is folded onto, so that the runs
    /// they still hold follow it in order.
    fn overlapping(&self, newest: HistoryPack, mut others: Vec<HistoryPack>) -> Earlier {
        // No run of another repository or base branch folds onto the newest.
        others.retain(|other| {
            (other.repository(), other.base_ref()) == (newest.repository(), newest.base_ref())
        });
        let runs = self.placed(
            std::iter::once(&newest)
                .chain(&others)
                .flat_map(runs_with_settings),
        );
        let pack = others.into_iter().fold(newest, |newer, older| {
            if self.counts_dropped(&older, &newer) {
                older
            } else {
                newer
            }
        });
        Earlier {
            pack: Some(pack),
            runs,
        }
    }

    /// Whether `older` counts every measurement `newer` holds only as carried history. That
    /// history names no run, so the two are compared by how many each budget has.
    fn counts_dropped(&self, older: &HistoryPack, newer: &HistoryPack) -> bool {
        let dropped = carried_measurements(newer);
        if dropped.is_empty() {
            return true;
        }
        let place = |sha: Option<&str>| sha.and_then(|sha| self.place.get(sha)).copied();
        let (Some(oldest_held), Some(through)) =
            (place(newer.oldest_sha()), place(older.newest_sha()))
        else {
            return false;
        };
        // Steps left out of `newer` are in no count, so a gap between the two is looked for too.
        if through + 1 < oldest_held {
            return false;
        }
        let mut counted = carried_measurements(older);
        let held = self.placed(older.runs());
        for run in held.range(..oldest_held).flat_map(|(_, runs)| runs) {
            for result in &run.run.results.results {
                if result.actual.is_some() {
                    *counted
                        .entry((result.file.clone(), result.id.clone()))
                        .or_default() += 1;
                }
            }
        }
        dropped
            .iter()
            .all(|(budget, count)| counted.get(budget).is_some_and(|held| held >= count))
    }

    /// `earlier`'s compact history with those of its runs up to that history's newest commit it
    /// does not count yet filled in, and the runs after it. Where it carries history, that
    /// counts every commit before its oldest run.
    fn filled_in(&self, earlier: Earlier) -> (Option<HistoryPack>, Placed) {
        let Earlier { pack, mut runs } = earlier;
        let Some(mut pack) = pack else {
            return (None, runs);
        };
        let held = self.placed(runs_with_settings(&pack));
        let Some((newest, newest_run)) = held
            .last_key_value()
            .and_then(|(at, runs)| Some((at, runs.last()?)))
        else {
            return (Some(pack), runs);
        };
        let later = runs.split_off(&(newest + 1));
        let counted = if pack.carried_budgets().is_empty() {
            0
        } else {
            held.first_key_value().map_or(0, |(oldest, _)| *oldest)
        };
        let within = runs.split_off(&counted).into_iter();
        for (at, run) in within.flat_map(|(at, runs)| runs.into_iter().map(move |run| (at, run))) {
            let mut counted = held.get(&at).into_iter().flatten();
            if counted.any(|held| same_run(held, &run)) {
                continue;
            }
            // Folded as the newest push's, so that every commit keeps its place.
            let update = Update::new(newest_run.clone(), vec![run]);
            if let Some(packed) = fold_push(Some(&pack), &update, self.commits) {
                pack = packed.history;
            }
        }
        (Some(pack), later)
    }

    /// The runs of the newest results entry's 20-commit file, where it holds one: the history of
    /// a repository that saved no checkpoint. One that no history this push's run folds onto can
    /// hold, not valid or not of the branch, is passed over alone.
    fn twenty_commits(&self, results: &StoredListing) -> Result<Vec<MeasuredRun>, HistoryError> {
        let Some(entry) = base_entries(results, &self.reader.unit.base_ref)
            .find(|entry| self.readable(entry) && self.place.contains_key(entry.head_sha.as_str()))
        else {
            return Ok(Vec::new());
        };
        let bundle = self.bundle(&entry.key)?;
        let mut saved = SavedRuns::new();
        if let Some(bytes) = bundle.file(ROLLING_FILE) {
            saved.read(&*entry.key, bytes);
        }
        let own = &self.push.run.run;
        Ok(saved
            .entries
            .into_iter()
            .filter_map(|entry| entry.run.ok())
            .filter(|run| {
                (&run.run.repository, &run.run.base_ref) == (&own.repository, &own.base_ref)
            })
            .filter(|run| {
                let alone = Update::new(run.clone(), Vec::new());
                fold_push(None, &alone, self.commits).is_some()
            })
            .collect())
    }
}

impl Seen {
    /// The newest entry of `entries` such that it and every older one is accounted for.
    fn reached(&self, entries: &[ListedEntry]) -> Option<String> {
        let from = self.later.as_ref().map_or(0, |later| {
            entries
                .iter()
                .position(|entry| entry.key == *later)
                .map_or(0, |at| at + 1)
        });
        entries.get(from).map(|entry| entry.key.clone())
    }

    /// Hold `push` as what `head_sha`'s push saved, unless one that ended later is held: the
    /// last saved is the one a history read whole takes.
    fn take(&mut self, head_sha: &str, push: BasePush) {
        fn saved(push: &BasePush) -> Option<(Option<DateTime<Utc>>, u32, &str)> {
            match push {
                BasePush::Run { run, .. } => {
                    Some((completed(run), run.run.attempt, &run.run.run_id))
                }
                BasePush::Skipped { .. } => None,
            }
        }
        let newer = self
            .pushes
            .get(head_sha)
            .is_none_or(|held| saved(&push) > saved(held));
        if newer {
            self.pushes.insert(head_sha.to_owned(), push);
        }
    }
}

fn completed(run: &MeasuredRun) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(&run.run.completed_at)
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

fn same_run(one: &MeasuredRun, other: &MeasuredRun) -> bool {
    (&one.run.run_id, one.run.attempt) == (&other.run.run_id, other.run.attempt)
}

/// `pack`'s runs, each stating the settings `pack` was packed under: it keeps only its newest
/// run's, and folding an earlier one without any would find its steps under the defaults.
fn runs_with_settings(pack: &HistoryPack) -> Vec<MeasuredRun> {
    let mut runs = pack.runs();
    for run in &mut runs {
        run.analysis = pack.analysis().cloned();
    }
    runs
}

/// How many measurements the steps `pack` carries of each budget, by file and id, count.
fn carried_measurements(pack: &HistoryPack) -> HashMap<(String, String), u64> {
    pack.carried_budgets()
        .into_iter()
        .map(|(budget, carried)| {
            let steps = carried.stretches.iter().flat_map(|stretch| &stretch.steps);
            let count = steps.map(|step| u64::from(step.measurements)).sum();
            (budget, count)
        })
        .collect()
}

/// What is said of a checkpoint due after `after` commits that `error` kept from being written.
fn put_off(after: usize, error: &HistoryError) -> String {
    format!("No checkpoint was written, though {after} base commits follow the last one: {error}")
}

fn newest_key(listing: &Listing) -> Option<String> {
    listing.entries.first().map(|entry| entry.key.clone())
}

/// `listing` as the reader holds one, made now.
fn stored(listing: &Listing) -> StoredListing {
    StoredListing {
        made_at: Some(Utc::now()),
        revision: None,
        through: None,
        entries: listing.entries.clone(),
        complete: Reach::from(listing.complete),
    }
}
