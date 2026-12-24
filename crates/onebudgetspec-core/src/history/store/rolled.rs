//! Reading a history from its newest rolling entry, and finding in the rolling entries the
//! checkpoints a history read whole starts from.

use std::collections::HashSet;
use std::num::NonZeroU32;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{
    Bundle, Framed, HistoryError, KeyKind, Reach, Reader, StoredListing, base_entries, fingerprint,
    fold_bytes, read_exactly, read_fold, sha256_hex,
};
use crate::history::checkpoint::{HistoryUpdate, PastFoldLimit, UPDATE_FILE, fold_push};
use crate::history::provider::{EntriesQuery, ListedEntry};
use crate::history::rolling::{ROLLING_ARTIFACT, ROLLING_LOOK, RolledCheckpoint, covers};
use crate::history::{HistoryPack, PACK_FILE};

/// How the newest rolling entry stands to the entries listed beside it.
pub(super) enum Standing {
    /// The history is read from this entry and the one holding the checkpoint it names.
    Served {
        entry: String,
        checkpoint: Option<String>,
    },
    /// It rolls forward more pushes than the fold limit.
    Past(PastFoldLimit),
    /// The history is read whole, as without rolling entries.
    Whole,
}

/// What a rolling entry's update says beside its runs, kept beside it so that a question
/// parses no run to find what its history is read from.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Outline {
    /// The SHA-256 of the update file it was worked out from and of the rest, as a compact
    /// history's [`Summary`](super::Summary) is sealed.
    seal: String,
    /// `None` for an entry holding no update that rolls forward and holds together.
    pub(super) update: Option<UpdateOutline>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct UpdateOutline {
    pub(super) base_ref: String,
    pub(super) checkpoint: Option<RolledCheckpoint>,
    pub(super) commits: Vec<String>,
    pushes: usize,
    pub(super) accounted: Vec<String>,
    reached: Option<String>,
}

impl Outline {
    fn sealed(&self, file: Option<&str>) -> String {
        sha256_hex(&serde_json::to_vec(&(file, &self.update)).unwrap_or_default())
    }

    fn of(update: Option<HistoryUpdate>, head_sha: &str) -> Self {
        let update = update
            .filter(|update| update.head_sha == head_sha && update.problem().is_none())
            .and_then(|update| {
                let pushes = update.pushes();
                let rolled = update.rolled?;
                Some(UpdateOutline {
                    base_ref: update.base_ref,
                    checkpoint: rolled.checkpoint,
                    commits: rolled
                        .commits
                        .into_iter()
                        .map(|commit| commit.sha)
                        .collect(),
                    pushes,
                    accounted: rolled.accounted,
                    reached: rolled.listed.rolling,
                })
            });
        Self {
            seal: String::new(),
            update,
        }
    }
}

impl Reader<'_> {
    /// The stored listing of the newest rolling entries.
    pub(super) fn newest_rolling(&self) -> Result<Option<StoredListing>, HistoryError> {
        Ok(self
            .cache()
            .get(&self.key(KeyKind::Newest, ROLLING_ARTIFACT))?
            .and_then(|bytes| StoredListing::read(&bytes)))
    }

    /// The newest rolling entries, looked at once since `started`, as [`Reader::look`] looks
    /// at a whole listing. Unlike that one, what it holds is replaced, not added to: an entry
    /// past the newest ones is no part of it.
    pub(super) fn look_newest(
        &self,
        started: DateTime<Utc>,
    ) -> Result<StoredListing, HistoryError> {
        let key = self.key(KeyKind::Newest, ROLLING_ARTIFACT);
        let fresh = |stored: Option<&[u8]>| {
            stored
                .and_then(StoredListing::read)
                .filter(|listing| listing.made_at.is_some_and(|made| made >= started))
        };
        self.obtain(&key, &self.listing_of(ROLLING_ARTIFACT), fresh, |stored| {
            let held = stored.and_then(StoredListing::read).unwrap_or_default();
            let answer = self.provider().entries(&EntriesQuery {
                revision: held.revision.clone(),
                ..self.newest_query()
            })?;
            self.store.spend(answer.cost);
            let listing = if answer.unchanged {
                StoredListing {
                    made_at: Some(Utc::now()),
                    ..held
                }
            } else {
                let mut seen = HashSet::new();
                let mut entries = answer.entries;
                entries.retain(|entry| seen.insert(entry.key.clone()));
                StoredListing {
                    made_at: Some(Utc::now()),
                    revision: answer.revision,
                    through: None,
                    entries,
                    complete: Reach::from(answer.complete),
                }
            };
            let bytes = serde_json::to_vec(&listing)
                .map_err(|error| HistoryError::new(error.to_string()))?;
            Ok((bytes, listing))
        })
    }

    /// The query for the newest rolling entries.
    pub(super) fn newest_query(&self) -> EntriesQuery {
        EntriesQuery::new(self.unit.repository.clone(), ROLLING_ARTIFACT)
            .at_most(NonZeroU32::new(ROLLING_LOOK).unwrap_or(NonZeroU32::MIN))
    }

    /// The results listing as the last look left it. One that read the history from its
    /// rolling entry alone listed no results, so they are listed now, once, for a question
    /// about a change to find what was saved by then; `None` when nothing was ever listed.
    pub(super) fn results_as_refreshed(
        &self,
        artifact: &str,
    ) -> Result<Option<StoredListing>, HistoryError> {
        let refreshed = self.newest_rolling()?.and_then(|newest| newest.made_at);
        let held = self.listing(artifact)?;
        match refreshed {
            Some(refreshed)
                if held
                    .as_ref()
                    .is_none_or(|held| held.made_at < Some(refreshed)) =>
            {
                self.look(artifact, refreshed).map(Some)
            }
            _ => Ok(held),
        }
    }

    /// How the newest base entry of `newest` stands, downloading it and the checkpoint its
    /// update names where they are not held.
    pub(super) fn standing(&self, newest: &StoredListing) -> Result<Standing, HistoryError> {
        let Some(entry) = base_entries(newest, &self.unit.base_ref).next() else {
            return Ok(Standing::Whole);
        };
        if entry.expired && !self.holds(&entry.key) {
            return Ok(Standing::Whole);
        }
        let Some(update) = self.outline(&entry.key, &entry.head_sha)?.update else {
            return Ok(Standing::Whole);
        };
        let covered = update.base_ref == self.unit.base_ref
            && covers(
                &update.accounted,
                update.reached.as_deref(),
                &self.unit.base_ref,
                &entry.key,
                (&newest.entries, newest.complete.is_whole()),
            );
        if !covered {
            return Ok(Standing::Whole);
        }
        if update.pushes > self.store.fold_limit {
            return Ok(Standing::Past(PastFoldLimit::new(
                update.pushes,
                self.store.fold_limit,
                update.checkpoint.as_ref().map(RolledCheckpoint::commit),
            )));
        }
        let Some(checkpoint) = &update.checkpoint else {
            return Ok(Standing::Served {
                entry: entry.key.clone(),
                checkpoint: None,
            });
        };
        let key = checkpoint.entry(&entry.key);
        Ok(if self.is_checkpoint(key, checkpoint.sha(), newest)? {
            Standing::Served {
                entry: entry.key.clone(),
                checkpoint: Some(key.to_owned()),
            }
        } else {
            Standing::Whole
        })
    }

    /// What the update of rolling entry `key`, saved at `head_sha`, says beside its runs.
    pub(super) fn outline(&self, key: &str, head_sha: &str) -> Result<Outline, HistoryError> {
        let framed = self.entry_framed(key)?;
        let outline_key = self.key(KeyKind::Rolled, key);
        let file = framed.fingerprint(UPDATE_FILE);
        if let Some(outline) = self
            .cache()
            .get(&outline_key)?
            .and_then(|bytes| serde_json::from_slice::<Outline>(&bytes).ok())
            .filter(|outline| outline.seal == outline.sealed(file.as_deref()))
        {
            return Ok(outline);
        }
        let bundle = self.unframed(key, framed)?;
        let file = bundle.file(UPDATE_FILE);
        let mut outline = Outline::of(
            file.and_then(|bytes| serde_json::from_slice(bytes).ok()),
            head_sha,
        );
        outline.seal = outline.sealed(file.map(fingerprint).as_deref());
        self.put_json(&outline_key, &outline)?;
        Ok(outline)
    }

    /// Whether entry `key` can be read and holds this branch's checkpoint of commit `sha`,
    /// downloading it where it is not held. One that `newest` does not hold may lie past it:
    /// where it cannot be downloaded either, the whole listing says whether it is gone, which
    /// is no failure.
    ///
    /// # Errors
    /// When the cache fails, or an entry the host still lists cannot be downloaded.
    pub(super) fn is_checkpoint(
        &self,
        key: &str,
        sha: &str,
        newest: &StoredListing,
    ) -> Result<bool, HistoryError> {
        let gone = |listing: &StoredListing| {
            listing
                .entries
                .iter()
                .find(|entry| entry.key == key)
                .is_none_or(|entry| entry.expired)
        };
        let listed = newest.complete.is_whole() || newest.entries.iter().any(|e| e.key == key);
        let mut framed = if self.holds(key) {
            self.entry_framed(key)?
        } else if listed {
            if gone(newest) {
                return Ok(false);
            }
            self.entry_framed(key)?
        } else {
            // Written before the entries of `newest` were, so a whole listing that holds one
            // of them and not it will never hold it.
            let known_gone = self.listing(ROLLING_ARTIFACT)?.is_some_and(|whole| {
                whole.complete.is_whole()
                    && gone(&whole)
                    && newest
                        .entries
                        .first()
                        .is_none_or(|first| whole.entries.iter().any(|e| e.key == first.key))
            });
            if known_gone {
                return Ok(false);
            }
            match self.entry_framed(key) {
                Ok(framed) => framed,
                Err(error) => {
                    let whole = self.look(ROLLING_ARTIFACT, newest.made_at.unwrap_or_default())?;
                    if gone(&whole) {
                        return Ok(false);
                    }
                    return Err(error);
                }
            }
        };
        let summary = self.summary(key, &mut framed)?;
        Ok(summary.newest.as_deref() == Some(sha)
            && summary.base_ref.as_deref() == Some(self.unit.base_ref.as_str()))
    }

    /// `history`, the listing of compact histories, with the rolling entries that hold a
    /// checkpoint among them, newest first: what a history read whole chooses its checkpoints
    /// from. Only entries of `eligible` commits are searched.
    pub(super) fn with_rolling(
        &self,
        mut history: StoredListing,
        newest: &StoredListing,
        eligible: impl Fn(&str) -> bool,
    ) -> Result<StoredListing, HistoryError> {
        let rolling = self.rolling_checkpoints(newest, eligible)?;
        if rolling.is_empty() {
            return Ok(history);
        }
        // Each listing keeps its own order, the host's.
        let mut merged = Vec::with_capacity(history.entries.len() + rolling.len());
        let mut rolling = rolling.into_iter().peekable();
        for entry in std::mem::take(&mut history.entries) {
            while let Some(newer) = rolling.next_if(|next| next.created_at >= entry.created_at) {
                merged.push(newer);
            }
            merged.push(entry);
        }
        merged.extend(rolling);
        history.entries = merged;
        Ok(history)
    }

    /// The rolling entries holding a checkpoint a history read whole may need, newest first:
    /// the newest that reads, any newer one that does not, so that it is named, and each
    /// other among the entries no update accounts for. An entry of a commit not `eligible` is
    /// passed over, so that its update hides none it accounts for.
    fn rolling_checkpoints(
        &self,
        newest: &StoredListing,
        eligible: impl Fn(&str) -> bool,
    ) -> Result<Vec<ListedEntry>, HistoryError> {
        let mut search = CheckpointSearch::default();
        search.through(self, newest, &newest.entries, &eligible)?;
        let mut order: Vec<ListedEntry> = newest.entries.clone();
        if !search.read && !newest.complete.is_whole() {
            let whole = self.look(ROLLING_ARTIFACT, newest.made_at.unwrap_or_default())?;
            search.through(self, newest, &whole.entries, &eligible)?;
            order = whole.entries;
        }
        // One the listing does not hold lies past it.
        let mut found = search.found;
        found.sort_by_key(|entry| {
            order
                .iter()
                .position(|listed| listed.key == entry.key)
                .unwrap_or(order.len())
        });
        Ok(found)
    }

    /// What the rolling update of `entry` folds to onto `checkpoint`: from the fold the cache
    /// holds where it was of the same checkpoint and of the first of these pushes, folding only
    /// the ones after them, as [`Reader::folded`] does.
    pub(super) fn folded_rolled(
        &self,
        (key, framed): (String, Framed),
        checkpoint: Option<(String, Framed)>,
    ) -> Result<Option<HistoryPack>, HistoryError> {
        let bundle = self.unframed(&key, framed)?;
        let update: HistoryUpdate = bundle
            .file(UPDATE_FILE)
            .and_then(|bytes| read_exactly(bytes).ok())
            .ok_or_else(|| {
                HistoryError::new(format!(
                    "{UPDATE_FILE} of entry {key} of {} does not read",
                    self.unit.repository
                ))
            })?;
        let commits = update.commits();
        let updates = update.updates();
        // Each push by what it saved: the same commit measured again is another push.
        let names: Vec<String> = updates
            .iter()
            .map(|push| {
                let saved = serde_json::to_vec(&(&push.run, &push.filled)).unwrap_or_default();
                format!("{} {}", push.run.run.head_sha, sha256_hex(&saved))
            })
            .collect();
        let checkpoint_key = checkpoint.as_ref().map(|(key, _)| key.clone());
        let fold_key = self.key(KeyKind::Fold, &self.unit.base_ref);
        let stored = self.cache().get(&fold_key)?;
        let held = stored
            .as_deref()
            .and_then(read_fold)
            .filter(|(header, _)| {
                header.checkpoint == checkpoint_key && names.starts_with(&header.updates)
            })
            .and_then(|(header, bytes)| {
                let pack = serde_json::from_slice::<HistoryPack>(bytes).ok()?;
                Some((header.updates.len(), pack))
            });
        let (done, mut pack) = match (held, checkpoint) {
            (Some((done, pack)), _) => (done, Some(pack)),
            (None, Some((key, framed))) => (0, Some(self.checkpoint_pack(&key, framed)?)),
            (None, None) => (0, None),
        };
        if done == updates.len() {
            return Ok(pack);
        }
        for push in &updates[done..] {
            if let Some(packed) = fold_push(pack.as_ref(), push, &commits) {
                pack = Some(packed.history);
            }
        }
        if let Some(pack) = &pack {
            let bytes =
                serde_json::to_vec(pack).map_err(|error| HistoryError::new(error.to_string()))?;
            self.cache()
                .put(&fold_key, &fold_bytes(checkpoint_key, names, &bytes)?)?;
        }
        Ok(pack)
    }

    /// Entry `key`'s files, `framed` as the cache holds them, their contents checked whole.
    fn unframed(&self, key: &str, framed: Framed) -> Result<Bundle, HistoryError> {
        let bundle = framed.bundle().map_or_else(|| self.entry(key), Ok)?;
        self.whole(key, bundle)
    }

    /// The compact history entry `key` holds, its contents checked whole.
    pub(super) fn checkpoint_pack(
        &self,
        key: &str,
        framed: Framed,
    ) -> Result<HistoryPack, HistoryError> {
        let bundle = self.unframed(key, framed)?;
        serde_json::from_slice(bundle.file(PACK_FILE).unwrap_or_default()).map_err(|error| {
            HistoryError::new(format!(
                "{PACK_FILE} of entry {key} of {} does not read: {error}",
                self.unit.repository
            ))
        })
    }
}

/// The rolling entries found so far to hold a checkpoint, newest first, and which entries need
/// no look.
#[derive(Default)]
struct CheckpointSearch {
    found: Vec<ListedEntry>,
    /// Whether one found reads, so that no older one is needed.
    read: bool,
    seen: HashSet<String>,
    /// The commits updates list after a checkpoint that cannot be read: their entries hold
    /// none.
    after: HashSet<String>,
}

impl CheckpointSearch {
    fn through(
        &mut self,
        reader: &Reader<'_>,
        newest: &StoredListing,
        entries: &[ListedEntry],
        eligible: impl Fn(&str) -> bool,
    ) -> Result<(), HistoryError> {
        for entry in entries
            .iter()
            .filter(|entry| entry.branch == reader.unit.base_ref && eligible(&entry.head_sha))
        {
            // Past the newest entries, only a checkpoint that reads is still wanted.
            let past = !newest.entries.iter().any(|held| held.key == entry.key);
            if self.read && past {
                break;
            }
            if self.after.contains(&entry.head_sha)
                || self.seen.contains(&entry.key)
                || (entry.expired && !reader.holds(&entry.key))
            {
                continue;
            }
            self.seen.insert(entry.key.clone());
            let mut framed = reader.entry_framed(&entry.key)?;
            if framed.fingerprint(PACK_FILE).is_some() {
                self.read |= reader.summary(&entry.key, &mut framed)?.newest.is_some();
                self.found.push(entry.clone());
            }
            let Some(update) = reader.outline(&entry.key, &entry.head_sha)?.update else {
                continue;
            };
            let named = match &update.checkpoint {
                Some(RolledCheckpoint::Entry {
                    entry: key,
                    sha,
                    committed_at,
                }) => {
                    let reads = reader.is_checkpoint(key, sha, newest)?;
                    if (reads || reader.holds(key)) && self.seen.insert(key.clone()) {
                        self.found.push(
                            entries
                                .iter()
                                .find(|listed| listed.key == *key)
                                .cloned()
                                .unwrap_or_else(|| {
                                    ListedEntry::new(
                                        key.clone(),
                                        reader.unit.base_ref.clone(),
                                        sha.clone(),
                                        *committed_at,
                                    )
                                }),
                        );
                    }
                    reads
                }
                Some(RolledCheckpoint::ThisBundle { .. }) => self.read,
                None => true,
            };
            if named {
                self.read |= update.checkpoint.is_some();
                self.seen.extend(update.accounted);
            } else {
                self.after.extend(update.commits);
            }
        }
        Ok(())
    }
}
