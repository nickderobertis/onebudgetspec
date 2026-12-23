//! The layout before: every budget's declarations in the JSON at the head of the file, then
//! each budget's readings in turn, and the compact history whole, every budget's carried
//! history among it. A file of it is read whole once, as it was before, and written again
//! in [`LAYOUT`](super::LAYOUT).

use serde::{Deserialize, Serialize};

use super::{CommitDoc, Cursor, HeadDoc, ReachDoc, ReadDoc, VersionDoc, decoded, held_budget};
use crate::history::derived::{Held, HeldBudget, NewestRun};
use crate::history::pack::CarriedPart;
use crate::history::{HistoryPack, side_by_side};

/// The layout before.
pub(super) const LAYOUT: u32 = 3;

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

/// The header `bytes` hold, and each budget's section of encoded readings, in order; `None`
/// for bytes that are not a derived file of this layout, or whose sections do not end where
/// the file does.
fn split(bytes: &[u8]) -> Option<(DerivedFile, Vec<&[u8]>)> {
    let (length, rest) = bytes.split_first_chunk::<8>()?;
    let length = usize::try_from(u64::from_le_bytes(*length)).ok()?;
    let header = rest.get(..length)?;
    let mut readings = Cursor(rest.get(length..)?);
    let file: DerivedFile = serde_json::from_slice(header).ok()?;
    let sections = file
        .budgets
        .iter()
        .map(|budget| readings.bytes(budget.encoded_bytes.unwrap_or(0)))
        .collect::<Option<Vec<&[u8]>>>()?;
    readings.0.is_empty().then_some((file, sections))
}

/// What a derived file of this layout holds, checked as it was before, each budget's
/// carried history set apart from the compact history as this layout's successor holds it.
pub(super) fn read(bytes: &[u8], base_ref: &str, built_from: &[String]) -> Option<Held> {
    let (mut file, sections) = split(bytes)?;
    if file.layout != LAYOUT {
        return None;
    }
    let mut parts = file
        .pack
        .as_ref()
        .map(HistoryPack::carried_parts)
        .unwrap_or_default();
    let documents: Vec<(BudgetDoc, &[u8])> = std::mem::take(&mut file.budgets)
        .into_iter()
        .zip(sections)
        .collect();
    let header = HeadDoc {
        layout: file.layout,
        built_from: file.built_from,
        repository: file.repository,
        base_ref: file.base_ref,
        commits: file.commits,
        reach: file.reach,
        rejected: file.rejected,
        positions: file.positions,
        run_urls: file.run_urls,
        newest: file.newest,
        pack: file.pack,
        records: 0,
    };
    let (mut held, frame) = super::held_of(header, base_ref, built_from)?;
    let read = side_by_side(documents, |(doc, section)| {
        let encoded = doc.encoded.unwrap_or(0);
        // `decoded` refuses a count its section cannot hold, and the sum is checked
        // first, so a damaged count is a file to rebuild, never an overflow.
        let count = encoded.checked_add(doc.reads.len())?;
        let decoded = decoded(encoded, section)?.chain(doc.reads.into_iter().map(Some));
        held_budget(doc.file, doc.id, doc.versions, decoded, count, &frame)
    });
    let mut budgets: Vec<HeldBudget> = read.into_iter().collect::<Option<_>>()?;
    // Budgets are held once each, by file then id.
    let ordered = budgets
        .windows(2)
        .all(|pair| (&pair[0].file, &pair[0].id) < (&pair[1].file, &pair[1].id));
    if !ordered {
        return None;
    }
    for budget in &mut budgets {
        budget.part = parts.remove(&(budget.file.clone(), budget.id.clone()));
        budget.carried = budget.part.as_ref().map(CarriedPart::counts);
    }
    held.budgets = budgets;
    held.carried_only = parts.into_values().collect();
    Some(held)
}

/// The file of this layout `held` would have been written as, its compact history `pack`
/// whole, without its runs: what a test migrates from.
#[cfg(any(test, feature = "testing"))]
pub(super) fn write(held: &Held, pack: Option<HistoryPack>, built_from: &[String]) -> Vec<u8> {
    let mut readings = Vec::new();
    let budgets = held
        .budgets
        .iter()
        .map(|budget| {
            let before = readings.len();
            for read in &budget.reads {
                ReadDoc::new(read).write(&mut readings);
            }
            BudgetDoc {
                file: budget.file.clone(),
                id: budget.id.clone(),
                versions: budget.versions.iter().map(VersionDoc::new).collect(),
                reads: Vec::new(),
                encoded: Some(budget.reads.len()),
                encoded_bytes: Some(readings.len() - before),
            }
        })
        .collect();
    let file = DerivedFile {
        layout: LAYOUT,
        built_from: built_from.to_vec(),
        repository: held.base.repository.clone(),
        base_ref: held.base.base_ref.clone(),
        commits: held.base.commits.iter().map(CommitDoc::new).collect(),
        reach: match held.reach {
            crate::history::Reach::Limited => ReachDoc::Limited,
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
        pack,
        budgets,
    };
    let header = serde_json::to_vec(&file).unwrap_or_default();
    let mut bytes = (header.len() as u64).to_le_bytes().to_vec();
    bytes.extend_from_slice(&header);
    bytes.extend_from_slice(&readings);
    bytes
}
