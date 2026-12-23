//! The derived file as written, a budget to a record, so that a question reads only the
//! records of the budgets it works out, one at a time, and never the file whole.
//!
//! An 8-byte little-endian length, that many bytes of JSON holding every part but the
//! budgets ([`HeadDoc`]), then one record a budget by file then id: an 8-byte length, then
//! its kind, file and id, the positions of its readings, its declarations and carried
//! history as JSON, and its readings, each as [`ReadDoc::write`] writes it. A budget no run
//! held reads but whose carried history the compact history holds has a record of its own,
//! with no reading. A file of the layout before, which held every budget in its JSON, is
//! read whole once and written again in this one.

mod three;

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{Held, HeldBudget, HeldRead, NewestRun, Stated};
use crate::ListedBudget;
use crate::history::cache::CachedValue;
use crate::history::pack::CarriedPart;
use crate::history::{Base, Commit, HistoryPack, Reach, Rejected, SampleRange};
use crate::measured::{BudgetExtras, Link, ListedWire};

/// The version of the derived file's layout; a file of another is rebuilt, but for the one
/// before, which is read and written again in this one.
pub(in crate::history) const LAYOUT: u32 = 4;

/// The bytes a record's kind, file, id and positions are first looked for in; a record
/// whose prefix is longer, as a long file name makes it, is read again whole.
const PREFIX: u64 = 4096;

/// What [`Held::open`] found.
pub(in crate::history) enum Opened {
    /// A file of this layout, its budgets read one at a time as a question works them out.
    Lazily(Held),
    /// A file of the layout before, read whole, to be written again in this one.
    Migrated(Held),
}

/// The JSON at the head of the file: every part but the budgets.
#[derive(Serialize, Deserialize)]
struct HeadDoc {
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
    /// How many records follow.
    records: usize,
}

/// Only the layout of a file, read before anything else of it.
#[derive(Deserialize)]
struct LayoutOnly {
    layout: u32,
}

/// A record's declarations, carried history and how many readings follow it.
#[derive(Serialize, Deserialize)]
struct RecordDoc {
    versions: Vec<VersionDoc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    carried: Option<CarriedPart>,
    encoded: usize,
}

/// What a record's first byte says it is.
mod kind {
    /// A budget a run held reads.
    pub const BUDGET: u8 = 0;
    /// The carried history alone of a budget no run held reads.
    pub const CARRIED: u8 = 1;
}

/// Where a record's body lies in the file.
#[derive(Debug, Clone, Copy)]
pub(in crate::history) struct Location {
    offset: u64,
    length: u64,
}

/// A record as a scan of the file finds it, its readings and the rest unread.
pub(in crate::history) struct Scanned {
    pub kind: Kind,
    pub file: String,
    pub id: String,
    pub location: Location,
}

/// What a record is of, as its first byte says.
pub(in crate::history) enum Kind {
    /// A budget a run held reads, at the base position of each of its readings, oldest
    /// first: one at least.
    Budget(Vec<usize>),
    /// The carried history alone of a budget no run held reads, which has no readings.
    Carried,
}

/// A record read whole.
pub(in crate::history) enum Record {
    /// A budget a run held reads, carrying what its `part` holds of it when it has one.
    Budget(HeldBudget),
    /// The carried history alone of a budget no run held reads.
    Carried(CarriedPart),
}

impl Record {
    /// What the compact history carried of it.
    pub(in crate::history) fn part(&self) -> Option<&CarriedPart> {
        match self {
            Self::Budget(budget) => budget.part.as_ref(),
            Self::Carried(part) => Some(part),
        }
    }
}

/// What every record is checked against: the history's commits and which hold a run.
struct Frame {
    commits: usize,
    held_positions: Vec<bool>,
}

/// A derived file opened, its budgets read one at a time.
#[derive(Clone)]
pub(in crate::history) struct Lazy(Arc<Records>);

struct Records {
    value: Box<dyn CachedValue>,
    /// Where the first record begins.
    start: u64,
    /// How many records it holds.
    count: usize,
    frame: Frame,
    /// Whether a record read did not hold together.
    damaged: AtomicBool,
}

impl PartialEq for Lazy {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for Lazy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Lazy")
            .field("records", &self.0.count)
            .field("damaged", &self.is_damaged())
            .finish_non_exhaustive()
    }
}

impl Lazy {
    /// Each record in turn, handed to `each`; `false`, and the file said damaged, where the
    /// records do not hold together: out of order, cut short, or not ending the file.
    pub(in crate::history) fn scan(&self, each: impl FnMut(Scanned)) -> bool {
        let records = &self.0;
        let read = |offset: u64, buffer: &mut [u8]| records.value.read_at(offset, buffer).ok();
        let whole = scan(
            &read,
            records.value.size(),
            records.start,
            records.count,
            &records.frame,
            each,
        );
        if !whole {
            self.mark_damaged();
        }
        whole
    }

    /// The record at `location`, which a scan found to be of budget `id` of `file`; `None`,
    /// and the file said damaged, for one that does not hold together.
    pub(in crate::history) fn read(
        &self,
        location: &Location,
        file: &str,
        id: &str,
    ) -> Option<Record> {
        let records = &self.0;
        let read = |offset: u64, buffer: &mut [u8]| records.value.read_at(offset, buffer).ok();
        let record = read_record(&read, location, &records.frame)
            .filter(|(scanned, _)| scanned.file == file && scanned.id == id)
            .map(|(_, record)| record);
        if record.is_none() {
            self.mark_damaged();
        }
        record
    }

    pub(in crate::history) fn is_damaged(&self) -> bool {
        self.0.damaged.load(Ordering::Relaxed)
    }

    pub(in crate::history) fn mark_damaged(&self) {
        self.0.damaged.store(true, Ordering::Relaxed);
    }

    /// Its records as they are written, for a file holding the same budgets.
    fn bytes(&self) -> Option<Vec<u8>> {
        let records = &self.0;
        let length = usize::try_from(records.value.size().checked_sub(records.start)?).ok()?;
        let mut bytes = vec![0; length];
        records.value.read_at(records.start, &mut bytes).ok()?;
        Some(bytes)
    }
}

/// Reads `buffer.len()` bytes from an offset, `None` when it cannot.
type ReadAt<'r> = dyn Fn(u64, &mut [u8]) -> Option<()> + 'r;

fn read_u64(read: &ReadAt<'_>, offset: u64) -> Option<u64> {
    let mut bytes = [0; 8];
    read(offset, &mut bytes)?;
    Some(u64::from_le_bytes(bytes))
}

fn read_vec(read: &ReadAt<'_>, offset: u64, length: u64) -> Option<Vec<u8>> {
    let mut bytes = vec![0; usize::try_from(length).ok()?];
    read(offset, &mut bytes)?;
    Some(bytes)
}

/// A record's kind, file, id and positions, from the start of its body; `None` when they
/// are cut short.
fn prefix(cursor: &mut Cursor<'_>) -> Option<(Kind, String, String)> {
    let budget = match cursor.byte()? {
        kind::BUDGET => true,
        kind::CARRIED => false,
        _ => return None,
    };
    let file = cursor.text()?;
    let id = cursor.text()?;
    let count = cursor.index()?;
    // Every position takes a byte at least.
    if count > cursor.0.len() {
        return None;
    }
    let positions: Vec<usize> = (0..count).map(|_| cursor.index()).collect::<Option<_>>()?;
    let kind = if budget {
        Kind::Budget(positions)
    } else if positions.is_empty() {
        Kind::Carried
    } else {
        return None;
    };
    Some((kind, file, id))
}

/// `each` of the `records` records from `start` on, checked as [`Lazy::scan`] says.
fn scan(
    read: &ReadAt<'_>,
    size: u64,
    start: u64,
    records: usize,
    frame: &Frame,
    mut each: impl FnMut(Scanned),
) -> bool {
    let mut offset = start;
    let mut before: Option<(String, String)> = None;
    for _ in 0..records {
        let Some(scanned) = scan_one(read, size, offset, frame) else {
            return false;
        };
        let key = (scanned.file.clone(), scanned.id.clone());
        // Records are held once each, by file then id.
        if before.as_ref().is_some_and(|before| *before >= key) {
            return false;
        }
        before = Some(key);
        offset = scanned.location.offset + scanned.location.length;
        each(scanned);
    }
    offset == size
}

/// The record at `offset`, its kind, key and positions read and checked.
fn scan_one(read: &ReadAt<'_>, size: u64, offset: u64, frame: &Frame) -> Option<Scanned> {
    let length = read_u64(read, offset)?;
    let body = offset.checked_add(8)?;
    if body.checked_add(length)? > size {
        return None;
    }
    let location = Location {
        offset: body,
        length,
    };
    let first = read_vec(read, body, length.min(PREFIX))?;
    let found = prefix(&mut Cursor(&first)).or_else(|| {
        // Longer than its first bytes hold: read whole.
        (length > PREFIX)
            .then(|| read_vec(read, body, length))
            .flatten()
            .and_then(|whole| prefix(&mut Cursor(&whole)))
    });
    let (kind, file, id) = found?;
    positions_hold(&kind, frame).then_some(Scanned {
        kind,
        file,
        id,
        location,
    })
}

/// Whether a budget's readings are at held runs, each once, oldest first, and it has one
/// at least.
fn positions_hold(kind: &Kind, frame: &Frame) -> bool {
    let Kind::Budget(positions) = kind else {
        return true;
    };
    !positions.is_empty()
        && positions.windows(2).all(|pair| pair[0] > pair[1])
        && positions
            .iter()
            .all(|position| frame.held_positions.get(*position) == Some(&true))
}

/// The record at `location`, read whole and checked, with its kind, key and positions.
fn read_record(read: &ReadAt<'_>, location: &Location, frame: &Frame) -> Option<(Scanned, Record)> {
    let body = read_vec(read, location.offset, location.length)?;
    let mut cursor = Cursor(&body);
    let (kind, file, id) = prefix(&mut cursor)?;
    if !positions_hold(&kind, frame) {
        return None;
    }
    let length = cursor.index()?;
    let doc: RecordDoc = serde_json::from_slice(cursor.bytes(length)?).ok()?;
    let part = doc.carried;
    // A carried history is of its own budget.
    if part
        .as_ref()
        .is_some_and(|part| part.key() != Some((file.as_str(), id.as_str())))
    {
        return None;
    }
    let record = if let Kind::Budget(positions) = &kind {
        let held = held_budget(
            file.clone(),
            id.clone(),
            doc.versions,
            decoded(doc.encoded, cursor.0)?,
            doc.encoded,
            frame,
        )?;
        let read_at: Vec<usize> = held.reads.iter().map(|read| read.position).collect();
        if read_at != *positions {
            return None;
        }
        Record::Budget(HeldBudget {
            carried: part.as_ref().map(CarriedPart::counts),
            part,
            ..held
        })
    } else {
        if !doc.versions.is_empty() || doc.encoded != 0 || !cursor.0.is_empty() {
            return None;
        }
        Record::Carried(part?)
    };
    let scanned = Scanned {
        kind,
        file,
        id,
        location: *location,
    };
    Some((scanned, record))
}

/// The budget `id` of `file` its `versions` and `count` decoded readings describe, of a
/// history `frame` gives, when it holds together.
fn held_budget(
    file: String,
    id: String,
    versions: Vec<VersionDoc>,
    decoded: impl Iterator<Item = Option<ReadDoc>>,
    count: usize,
    frame: &Frame,
) -> Option<HeldBudget> {
    let versions: Vec<(ListedBudget, BudgetExtras)> = versions
        .into_iter()
        .map(|version| {
            let (mut declared, extras) = version.listed.split();
            declared.threshold = finite(version.threshold)?;
            crate::comparison::validate_declarations([&declared]).ok()?;
            Some((declared, extras))
        })
        .collect::<Option<_>>()?;
    // Each encoded reading is checked as it is decoded.
    let mut reads = Vec::with_capacity(count);
    for read in decoded {
        reads.push(read?.held(versions.len(), frame.commits)?);
    }
    let own = versions
        .iter()
        .all(|(declared, _)| declared.file == file && declared.id == id);
    // Its reads are its own runs', oldest first, each at most once.
    let ordered = reads
        .windows(2)
        .all(|pair: &[HeldRead]| pair[0].position > pair[1].position)
        && reads
            .iter()
            .all(|read| frame.held_positions.get(read.position) == Some(&true));
    // It was built from its readings, so it has one at least, and a version is added only
    // where a read changes it: the first read takes the first, and each next read keeps
    // its version or takes the next, ending at the last. An empty budget would otherwise
    // pass every check above.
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
        file,
        id,
        carried: None,
        versions,
        reads,
        part: None,
    })
}

/// Each of the `count` readings `section` holds, decoded in turn, `None` for one that does
/// not decode and, after the last, for bytes left over; `None` at once for a count the
/// section cannot hold.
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

/// The head `bytes` start with, and where the records begin; `None` for bytes that are not
/// a derived file of this layout.
fn head(read: &ReadAt<'_>, size: u64) -> Option<(HeadDoc, u64)> {
    let length = read_u64(read, 0)?;
    let start = length.checked_add(8)?;
    if start > size {
        return None;
    }
    let bytes = read_vec(read, 8, length)?;
    let layout: LayoutOnly = serde_json::from_slice(&bytes).ok()?;
    if layout.layout != LAYOUT {
        return None;
    }
    Some((serde_json::from_slice(&bytes).ok()?, start))
}

/// The layout of the file `read` reads, when its head says one.
fn layout_of(read: &ReadAt<'_>, size: u64) -> Option<u32> {
    let length = read_u64(read, 0)?;
    if length.checked_add(8)? > size {
        return None;
    }
    let bytes = read_vec(read, 8, length)?;
    serde_json::from_slice::<LayoutOnly>(&bytes)
        .ok()
        .map(|layout| layout.layout)
}

/// What `head` says, when it holds together and is of the branch `base_ref` and built from
/// exactly `built_from`: every part of the history but its budgets, and what each record is
/// checked against.
fn held_of(header: HeadDoc, base_ref: &str, built_from: &[String]) -> Option<(Held, Frame)> {
    if header.built_from != built_from || !runs_hold_together(&header) {
        return None;
    }
    // It names a repository and the branch it is kept under: a blank repository or another
    // branch is no history this cache built.
    if header.repository.trim().is_empty() || header.base_ref != base_ref {
        return None;
    }
    // The compact history it carries is of its own repository and base branch.
    if header.pack.as_ref().is_some_and(|pack| {
        pack.repository() != header.repository || pack.base_ref() != header.base_ref
    }) {
        return None;
    }
    // Each commit it names has a hash, and no hash is named twice.
    if !crate::history::store::distinct_names(
        header.commits.iter().map(|commit| commit.sha.as_str()),
    ) {
        return None;
    }
    let commits: Vec<Commit> = header.commits.into_iter().map(CommitDoc::commit).collect();
    let count = commits.len();
    if header.positions.iter().any(|position| *position >= count) {
        return None;
    }
    let mut held_positions = vec![false; count];
    for position in &header.positions {
        held_positions[*position] = true;
    }
    let held = Held {
        base: Base::new(header.repository, header.base_ref, commits),
        reach: match header.reach {
            ReachDoc::Full => Reach::Full,
            ReachDoc::Limited => Reach::Limited,
        },
        budgets: Vec::new(),
        rejected: header
            .rejected
            .into_iter()
            .map(|[name, reason]| Rejected { name, reason })
            .collect(),
        dropped: header.pack.as_ref().and_then(HistoryPack::dropped),
        newest: header.newest,
        positions: header.positions,
        run_urls: header.run_urls,
        // Only what the head of a file this layout writes: no run, nor any budget's
        // carried history, which each record holds.
        pack: header.pack.as_ref().map(HistoryPack::shell),
        carried_only: Vec::new(),
        records: None,
        unavailable: None,
    };
    Some((
        held,
        Frame {
            commits: count,
            held_positions,
        },
    ))
}

/// Whether its runs are held oldest first, their positions, counted from the newest commit,
/// falling, each with an address that is absent or not blank, as a run is refused with a
/// blank one, and its newest run named by an id that is not blank exactly when it holds
/// one.
fn runs_hold_together(head: &HeadDoc) -> bool {
    head.positions.windows(2).all(|pair| pair[0] > pair[1])
        && head.run_urls.len() == head.positions.len()
        && head
            .run_urls
            .iter()
            .flatten()
            .all(|url| !url.trim().is_empty())
        && head.newest.is_some() != head.positions.is_empty()
        && head
            .newest
            .as_ref()
            .is_none_or(|newest| !newest.run_id.trim().is_empty())
}

/// What derived file `value` holds, its budgets read as a question works them out; a file
/// of the layout before read whole.
pub(super) fn open(
    value: Box<dyn CachedValue>,
    base_ref: &str,
    built_from: &[String],
) -> Option<Opened> {
    let size = value.size();
    let read = |offset: u64, buffer: &mut [u8]| value.read_at(offset, buffer).ok();
    match layout_of(&read, size)? {
        LAYOUT => {}
        three::LAYOUT => {
            let bytes = read_vec(&read, 0, size)?;
            return three::read(&bytes, base_ref, built_from).map(Opened::Migrated);
        }
        _ => return None,
    }
    let (header, start) = head(&read, size)?;
    let count = header.records;
    let (mut held, frame) = held_of(header, base_ref, built_from)?;
    held.records = Some(Lazy(Arc::new(Records {
        value,
        start,
        count,
        frame,
        damaged: AtomicBool::new(false),
    })));
    Some(Opened::Lazily(held))
}

/// What derived file `bytes` holds, read whole and every part checked; a file of the layout
/// before read as it was written.
#[cfg(any(test, feature = "testing"))]
pub(super) fn read_whole(bytes: &[u8], base_ref: &str, built_from: &[String]) -> Option<Held> {
    match open(
        crate::history::cache::in_memory(bytes.to_vec()),
        base_ref,
        built_from,
    )? {
        Opened::Lazily(held) => whole(held),
        Opened::Migrated(held) => Some(held),
    }
}

/// `held` with every budget its derived file holds read into it, every part checked; `None`
/// where they do not hold together.
pub(super) fn whole(mut held: Held) -> Option<Held> {
    let Some(lazy) = held.records.take() else {
        return Some(held);
    };
    let records = &lazy.0;
    let read = |offset: u64, buffer: &mut [u8]| records.value.read_at(offset, buffer).ok();
    // Grown as records are found rather than by the count the head states, which a damaged
    // file may state as anything.
    let mut locations = Vec::new();
    if !scan(
        &read,
        records.value.size(),
        records.start,
        records.count,
        &records.frame,
        |scanned| locations.push(scanned.location),
    ) {
        return None;
    }
    for location in &locations {
        let (_, record) = read_record(&read, location, &records.frame)?;
        // Every carried history read whole is checked against the file's commits.
        if let Some(part) = record.part() {
            held.pack.as_ref()?.carried_part(part)?;
        }
        match record {
            Record::Budget(budget) => held.budgets.push(budget),
            Record::Carried(part) => held.carried_only.push(part),
        }
    }
    Some(held)
}

/// The derived file of `held`, and the names of what it was built from.
pub(super) fn write(held: &Held, built_from: &[String]) -> Vec<u8> {
    let (records, written) = if let Some(lazy) = &held.records {
        (lazy.0.count, lazy.bytes().unwrap_or_default())
    } else {
        {
            let mut written = Vec::new();
            let mut budgets = held.budgets.iter().peekable();
            let mut carried = held.carried_only.iter().peekable();
            let key = |part: &CarriedPart| {
                part.key()
                    .map(|(file, id)| (file.to_owned(), id.to_owned()))
            };
            loop {
                let budget_first = match (budgets.peek(), carried.peek()) {
                    (None, None) => break,
                    (Some(_), None) => true,
                    (None, Some(_)) => false,
                    (Some(budget), Some(part)) => {
                        Some((budget.file.clone(), budget.id.clone())) < key(part)
                    }
                };
                if budget_first {
                    if let Some(budget) = budgets.next() {
                        let reads: Vec<ReadDoc> = budget.reads.iter().map(ReadDoc::new).collect();
                        write_record(
                            &mut written,
                            kind::BUDGET,
                            &budget.file,
                            &budget.id,
                            &RecordDoc {
                                versions: budget.versions.iter().map(VersionDoc::new).collect(),
                                carried: budget.part.clone(),
                                encoded: reads.len(),
                            },
                            &reads,
                        );
                    }
                } else if let Some(part) = carried.next() {
                    write_carried(&mut written, part);
                }
            }
            (held.budgets.len() + held.carried_only.len(), written)
        }
    };
    let header = HeadDoc {
        layout: LAYOUT,
        built_from: built_from.to_vec(),
        repository: held.base.repository.clone(),
        base_ref: held.base.base_ref.clone(),
        commits: held.base.commits.iter().map(CommitDoc::new).collect(),
        reach: match held.reach {
            Reach::Limited => ReachDoc::Limited,
            _ => ReachDoc::Full,
        },
        rejected: held
            .rejected
            .iter()
            .map(|rejected| [rejected.name.clone(), rejected.reason.clone()])
            .collect(),
        positions: held.positions.clone(),
        run_urls: held.run_urls.clone(),
        newest: held.newest.clone(),
        pack: held.pack.clone(),
        records,
    };
    with_head(&header, &written)
}

fn with_head(head: &HeadDoc, records: &[u8]) -> Vec<u8> {
    let head = serde_json::to_vec(head).unwrap_or_default();
    let mut bytes = Vec::with_capacity(8 + head.len() + records.len());
    bytes.extend_from_slice(&(head.len() as u64).to_le_bytes());
    bytes.extend_from_slice(&head);
    bytes.extend_from_slice(records);
    bytes
}

fn write_carried(out: &mut Vec<u8>, part: &CarriedPart) {
    let (file, id) = part.key().unwrap_or_default();
    write_record(
        out,
        kind::CARRIED,
        file,
        id,
        &RecordDoc {
            versions: Vec::new(),
            carried: Some(part.clone()),
            encoded: 0,
        },
        &[],
    );
}

/// Append a record of `kind`, budget `id` of `file`, holding `doc` and `reads`.
fn write_record(
    out: &mut Vec<u8>,
    kind: u8,
    file: &str,
    id: &str,
    doc: &RecordDoc,
    reads: &[ReadDoc],
) {
    let mut body = vec![kind];
    write_text(&mut body, file);
    write_text(&mut body, id);
    write_number(&mut body, reads.len() as u64);
    for read in reads {
        write_number(&mut body, read.position as u64);
    }
    let doc = serde_json::to_vec(doc).unwrap_or_default();
    write_number(&mut body, doc.len() as u64);
    body.extend_from_slice(&doc);
    for read in reads {
        read.write(&mut body);
    }
    out.extend_from_slice(&(body.len() as u64).to_le_bytes());
    out.extend_from_slice(&body);
}

impl VersionDoc {
    fn new((declared, extras): &(ListedBudget, BudgetExtras)) -> Self {
        Self {
            threshold: declared.threshold.to_bits(),
            listed: ListedWire::new(declared, Some(extras)),
        }
    }
}

/// A derived file as a test sees it: every part, its budgets' readings among them, as JSON.
#[cfg(any(test, feature = "testing"))]
#[derive(Serialize, Deserialize)]
struct View {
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
    budgets: Vec<BudgetView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    carried_only: Vec<CarriedPart>,
}

/// A budget's record as a test sees it.
#[cfg(any(test, feature = "testing"))]
#[derive(Serialize, Deserialize)]
struct BudgetView {
    file: String,
    id: String,
    versions: Vec<VersionDoc>,
    reads: Vec<ReadDoc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    carried: Option<CarriedPart>,
}

/// Derived file `bytes`, of this layout, written in the layout before, its compact history
/// `pack` whole, as an earlier release wrote it: what a test migrates from; `None` for
/// bytes that are not a derived file of this layout or a `pack` that is no compact history.
#[cfg(any(test, feature = "testing"))]
pub(crate) fn derived_in_layout_before(bytes: &[u8], pack: &[u8]) -> Option<Vec<u8>> {
    let read = |offset: u64, buffer: &mut [u8]| {
        let start = usize::try_from(offset).ok()?;
        buffer.copy_from_slice(bytes.get(start..start.checked_add(buffer.len())?)?);
        Some(())
    };
    (layout_of(&read, bytes.len() as u64)? == LAYOUT).then_some(())?;
    let (header, _) = head(&read, bytes.len() as u64)?;
    let held = read_whole(bytes, &header.base_ref, &header.built_from)?;
    let pack: HistoryPack = serde_json::from_slice(pack).ok()?;
    Some(three::write(
        &held,
        Some(pack.without_runs()),
        &header.built_from,
    ))
}

/// A derived file as JSON, its readings among the rest, for a test to damage and write back
/// with [`derived_from_view`]; `None` for bytes that are not one of this layout.
#[cfg(any(test, feature = "testing"))]
pub(crate) fn derived_view(bytes: &[u8]) -> Option<serde_json::Value> {
    let size = bytes.len() as u64;
    let read = |offset: u64, buffer: &mut [u8]| {
        let start = usize::try_from(offset).ok()?;
        buffer.copy_from_slice(bytes.get(start..start.checked_add(buffer.len())?)?);
        Some(())
    };
    let (head, start) = head(&read, size)?;
    let mut view = View {
        layout: head.layout,
        built_from: head.built_from,
        repository: head.repository,
        base_ref: head.base_ref,
        commits: head.commits,
        reach: head.reach,
        rejected: head.rejected,
        positions: head.positions,
        run_urls: head.run_urls,
        newest: head.newest,
        pack: head.pack,
        budgets: Vec::new(),
        carried_only: Vec::new(),
    };
    let mut offset = start;
    for _ in 0..head.records {
        let length = read_u64(&read, offset)?;
        let end = offset.checked_add(8)?.checked_add(length)?;
        (end <= size).then_some(())?;
        let body = read_vec(&read, offset + 8, length)?;
        offset = end;
        let mut cursor = Cursor(&body);
        let (kind, file, id) = prefix(&mut cursor)?;
        let doc_length = cursor.index()?;
        let doc: RecordDoc = serde_json::from_slice(cursor.bytes(doc_length)?).ok()?;
        if let Kind::Budget(_) = kind {
            let reads = decoded(doc.encoded, cursor.0)?.collect::<Option<_>>()?;
            view.budgets.push(BudgetView {
                file,
                id,
                versions: doc.versions,
                reads,
                carried: doc.carried,
            });
        } else {
            view.carried_only.push(doc.carried?);
        }
    }
    (offset == size).then_some(())?;
    serde_json::to_value(view).ok()
}

/// The bytes of the derived file `view` describes, written whatever it holds, for a test
/// to see a damaged one read as none: its budgets in the order it gives, each carried
/// history alone after the budgets before it by file and id; `None` for a view not of its
/// shape.
#[cfg(any(test, feature = "testing"))]
pub(crate) fn derived_from_view(view: &serde_json::Value) -> Option<Vec<u8>> {
    let view: View = serde_json::from_value(view.clone()).ok()?;
    let mut written = Vec::new();
    let mut carried = view.carried_only.iter().peekable();
    for budget in &view.budgets {
        while let Some(part) = carried.next_if(|part| {
            part.key()
                .is_some_and(|key| key < (budget.file.as_str(), budget.id.as_str()))
        }) {
            write_carried(&mut written, part);
        }
        write_record(
            &mut written,
            kind::BUDGET,
            &budget.file,
            &budget.id,
            &RecordDoc {
                versions: budget
                    .versions
                    .iter()
                    .map(|version| VersionDoc {
                        threshold: version.threshold,
                        listed: version.listed.clone(),
                    })
                    .collect(),
                carried: budget.carried.clone(),
                encoded: budget.reads.len(),
            },
            &budget.reads,
        );
    }
    for part in carried {
        write_carried(&mut written, part);
    }
    let header = HeadDoc {
        layout: view.layout,
        built_from: view.built_from,
        repository: view.repository,
        base_ref: view.base_ref,
        commits: view.commits,
        reach: view.reach,
        rejected: view.rejected,
        positions: view.positions,
        run_urls: view.run_urls,
        newest: view.newest,
        pack: view.pack,
        records: view.budgets.len() + view.carried_only.len(),
    };
    Some(with_head(&header, &written))
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ReachDoc {
    Full,
    Limited,
}

#[derive(Serialize, Deserialize)]
pub(super) struct CommitDoc {
    sha: String,
    summary: String,
    author: String,
    committed_at: DateTime<Utc>,
    url: Option<String>,
}

impl CommitDoc {
    pub(super) fn new(commit: &Commit) -> Self {
        Self {
            sha: commit.sha.clone(),
            summary: commit.summary.clone(),
            author: commit.author.clone(),
            committed_at: commit.committed_at,
            url: commit.url.clone(),
        }
    }

    pub(super) fn commit(self) -> Commit {
        Commit {
            sha: self.sha,
            summary: self.summary,
            author: self.author,
            committed_at: self.committed_at,
            url: self.url,
        }
    }
}

/// A declaration, its limit kept as its bits so it reads back exactly.
#[derive(Serialize, Deserialize)]
pub(super) struct VersionDoc {
    threshold: u64,
    listed: ListedWire,
}

/// A reading, every figure kept as its bits so it reads back exactly.
#[derive(Serialize, Deserialize)]
pub(super) struct ReadDoc {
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
    pub(super) fn new(read: &HeldRead) -> Self {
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
    pub(super) fn held(self, versions: usize, commits: usize) -> Option<HeldRead> {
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

/// The bytes of a record or reading, read from the front.
pub(super) struct Cursor<'a>(pub(super) &'a [u8]);

impl<'a> Cursor<'a> {
    pub(super) fn bytes(&mut self, count: usize) -> Option<&'a [u8]> {
        let all: &'a [u8] = self.0;
        let (taken, rest) = all.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    pub(super) fn byte(&mut self) -> Option<u8> {
        self.bytes(1).map(|taken| taken[0])
    }

    pub(super) fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.bytes(8)?.try_into().ok()?))
    }

    pub(super) fn number(&mut self) -> Option<u64> {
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

    pub(super) fn index(&mut self) -> Option<usize> {
        usize::try_from(self.number()?).ok()
    }

    pub(super) fn text(&mut self) -> Option<String> {
        let length = self.index()?;
        String::from_utf8(self.bytes(length)?.to_vec()).ok()
    }

    pub(super) fn time(&mut self) -> Option<DateTime<Utc>> {
        let seconds = i64::from_le_bytes(self.bytes(8)?.try_into().ok()?);
        let nanos = u32::from_le_bytes(self.bytes(4)?.try_into().ok()?);
        DateTime::from_timestamp(seconds, nanos)
    }
}

pub(super) fn write_number(out: &mut Vec<u8>, mut value: u64) {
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

pub(super) fn write_text(out: &mut Vec<u8>, text: &str) {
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
    pub(super) fn write(&self, out: &mut Vec<u8>) {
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
    pub(super) fn read(cursor: &mut Cursor<'_>) -> Option<Self> {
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

/// A figure written as its bits, held to be finite as every saved figure is.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ReadingDoc {
    Value(u64),
    Reason(String),
}

/// The finite number `bits` are; `None` for one that is not.
pub(super) fn finite(bits: u64) -> Option<f64> {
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

    /// A history of 260 commits as a cache holds it from its compact history, which carries
    /// each budget's 60 oldest runs as older steps, one budget removed before its newest 200,
    /// and that compact history without runs.
    fn carried() -> (Held, crate::history::HistoryPack) {
        let mut scenario = Scenario::new(41, 260);
        let mut shifted = BudgetScenario::new("a-shifted", 100.0, 2.0);
        shifted
            .events
            .push(crate::testing::Event::Shift { at: 30, by: 10.0 });
        let mut removed = BudgetScenario::new("b-removed", 10.0, 1.0);
        removed
            .events
            .push(crate::testing::Event::Shift { at: 20, by: 4.0 });
        removed
            .events
            .push(crate::testing::Event::Remove { at: 40 });
        scenario.budgets = vec![shifted, removed, BudgetScenario::new("c-steady", 5.0, 0.5)];
        let generated = scenario.generate();
        let pack: crate::history::HistoryPack =
            serde_json::from_slice(&generated.pack().unwrap()).unwrap();
        let mut saved = crate::history::SavedRuns::new();
        saved.add_pack("entry", pack.clone());
        let held = Held::from_runs(generated.base.clone(), &saved);
        (held, pack.without_runs())
    }

    #[test]
    fn a_file_of_the_layout_before_reads_as_it_did_and_is_written_again_in_this_one() {
        let (held, pack) = carried();
        assert!(
            held.budgets.iter().any(|budget| budget.part.is_some()),
            "a budget's older steps are carried"
        );
        let built_from = vec!["entry e".to_owned()];
        let base_ref = held.base.base_ref.clone();
        let before = super::three::write(&held, Some(pack), &built_from);
        assert_eq!(
            super::layout_of(
                &|offset, buffer| {
                    let start = usize::try_from(offset).ok()?;
                    buffer.copy_from_slice(before.get(start..start + buffer.len())?);
                    Some(())
                },
                before.len() as u64
            ),
            Some(super::three::LAYOUT)
        );
        let opened = super::open(
            crate::history::cache::in_memory(before.clone()),
            &base_ref,
            &built_from,
        );
        let Some(super::Opened::Migrated(migrated)) = opened else {
            panic!("a file of the layout before is read whole");
        };
        assert_eq!(migrated, held);
        let written = migrated.to_file(&built_from);
        assert_eq!(
            Held::from_file(&written, &base_ref, &built_from),
            Some(held.clone())
        );
        assert_eq!(written, held.to_file(&built_from));
        assert_eq!(
            Held::from_file(&before, &base_ref, &[]),
            None,
            "behind what is held"
        );
    }

    /// The derived file 0.3.5 wrote, of the layout before, kept byte for byte with the rest
    /// of the cache it left (`tests/fixtures/layout-3-cache`): what this layout reads as the
    /// layout before is held to what that release wrote, not only to [`super::three::write`].
    #[test]
    fn a_file_the_release_before_wrote_is_read_as_it_was_and_written_again_in_this_one() {
        let before: &[u8] =
            include_bytes!("../../../tests/fixtures/layout-3-cache/v1/derived/owner/repo/main");
        let (length, header) = before.split_first_chunk::<8>().unwrap();
        let length = usize::try_from(u64::from_le_bytes(*length)).unwrap();
        let header: Value = serde_json::from_slice(&header[..length]).unwrap();
        assert_eq!(header["layout"], json!(super::three::LAYOUT));
        let built_from: Vec<String> = serde_json::from_value(header["built_from"].clone()).unwrap();
        let opened = super::open(
            crate::history::cache::in_memory(before.to_vec()),
            "main",
            &built_from,
        );
        let Some(super::Opened::Migrated(migrated)) = opened else {
            panic!("the file the release before wrote is read whole");
        };
        let ids: Vec<&str> = migrated
            .budgets
            .iter()
            .map(|budget| budget.id.as_str())
            .collect();
        assert_eq!(ids, ["a-shifted", "c-steady"]);
        assert!(
            migrated.budgets[0].part.is_some(),
            "its older steps carried apart"
        );
        let written = migrated.to_file(&built_from);
        let Some(super::Opened::Lazily(lazily)) = super::open(
            crate::history::cache::in_memory(written),
            "main",
            &built_from,
        ) else {
            panic!("written again in this layout");
        };
        assert_eq!(lazily.whole(), Some(migrated));
    }

    #[test]
    fn a_file_read_a_budget_at_a_time_answers_as_one_read_whole() {
        let (held, _) = carried();
        let built_from = vec!["entry e".to_owned()];
        let base_ref = held.base.base_ref.clone();
        let written = held.to_file(&built_from);
        let open = || match super::open(
            crate::history::cache::in_memory(written.clone()),
            &base_ref,
            &built_from,
        ) {
            Some(super::Opened::Lazily(held)) => held,
            _ => panic!("a file of this layout is read a budget at a time"),
        };
        let lazily = open();
        assert!(lazily.budgets.is_empty(), "no budget is read as it opens");
        let settings = crate::history::AnalysisSettings::default();
        assert_eq!(
            lazily.analyse(None, &settings),
            held.analyse(None, &settings)
        );
        assert!(!lazily.is_damaged());
        // A current result declaring the budget no run held reads, and one no history holds,
        // is judged with what is carried of the first.
        let generated = {
            let mut scenario = Scenario::new(41, 260);
            scenario.budgets = vec![
                BudgetScenario::new("b-removed", 10.0, 1.0),
                BudgetScenario::new("d-new", 1.0, 0.1),
            ];
            scenario.generate()
        };
        let current = generated.runs.last().unwrap();
        assert_eq!(
            lazily.analyse(Some(current), &settings),
            held.analyse(Some(current), &settings)
        );
        for landed in [Some(10), Some(100)] {
            assert_eq!(
                lazily.analyse_before(landed, Some(current), &settings),
                held.analyse_before(landed, Some(current), &settings),
                "landed at {landed:?}"
            );
        }
        assert_eq!(open().whole(), Some(held));
    }

    #[test]
    fn a_record_that_does_not_hold_together_says_so_as_it_is_read() {
        let (held, _) = carried();
        let built_from = vec!["entry e".to_owned()];
        let base_ref = held.base.base_ref.clone();
        let mut view: Value = super::derived_view(&held.to_file(&built_from)).unwrap();
        view["budgets"][0]["reads"][0]["version"] = json!(9);
        let damaged = super::derived_from_view(&view).unwrap();
        let Some(super::Opened::Lazily(lazily)) = super::open(
            crate::history::cache::in_memory(damaged.clone()),
            &base_ref,
            &built_from,
        ) else {
            panic!("its head holds together");
        };
        let settings = crate::history::AnalysisSettings::default();
        // A question that reads only the other budgets reads nothing damaged.
        let others = lazily.analyse_each(
            None,
            None,
            &settings,
            false,
            |_, id, _| id != "a-shifted",
            |budget| budget.id,
        );
        assert_eq!(others, vec!["c-steady".to_owned()]);
        assert!(!lazily.is_damaged());
        assert_eq!(lazily.analyse(None, &settings).budgets, Vec::new());
        assert!(lazily.is_damaged(), "the damaged record is said to be");
        assert_eq!(Held::from_file(&damaged, &base_ref, &built_from), None);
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
