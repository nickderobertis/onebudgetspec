//! What `history::budget`, a question of one budget, holds on the heap while it answers
//! from a host cache whose derived file is current, over generated histories whose derived
//! files differ in size by more than twentyfold, counted by an allocator that keeps the
//! live total and its peak. Everything it holds is counted, from opening the derived file
//! to the answer: it reads the file's head and that one budget's record, and steps past
//! every other record, so what it holds does not grow with the file.
//!
//! This file is its own test program with one test, so that nothing else allocates beside
//! what it measures.

use std::alloc::{GlobalAlloc, Layout, System};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use onebudgetspec_core::config::Sources;
use onebudgetspec_core::history::cache::HostCache;
use onebudgetspec_core::history::provider::{
    CommitListing, CommitsQuery, Downloaded, EntriesQuery, Listing, Provider, ProviderError,
    Workspace,
};
use onebudgetspec_core::history::{self, BudgetQuery, HistorySetup, Reader, Store};
use onebudgetspec_core::testing::{BudgetScenario, Generated, Scenario};

/// The system allocator, counting the bytes it holds live and the most it held.
struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn grew(bytes: usize) {
    let live = LIVE.fetch_add(bytes, Ordering::SeqCst) + bytes;
    PEAK.fetch_max(live, Ordering::SeqCst);
}

fn shrank(bytes: usize) {
    LIVE.fetch_sub(bytes, Ordering::SeqCst);
}

// SAFETY: every call is passed to the system allocator unchanged, and its answer returned;
// the counting beside it allocates nothing.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's guarantees for `layout` are the system allocator's.
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            grew(layout.size());
        }
        pointer
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as `alloc`.
        let pointer = unsafe { System.alloc_zeroed(layout) };
        if !pointer.is_null() {
            grew(layout.size());
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: `pointer` was allocated by this allocator, so by the system's, with `layout`.
        unsafe { System.dealloc(pointer, layout) };
        shrank(layout.size());
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: as `dealloc`, and the caller's guarantees for `new_size` are the system's.
        let moved = unsafe { System.realloc(pointer, layout, new_size) };
        if !moved.is_null() {
            if new_size >= layout.size() {
                grew(new_size - layout.size());
            } else {
                shrank(layout.size() - new_size);
            }
        }
        moved
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The live heap once it stops changing: a question frees what it read on a thread of its
/// own after it answers.
fn settled() -> usize {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut before = LIVE.load(Ordering::SeqCst);
    loop {
        std::thread::sleep(Duration::from_millis(50));
        let now = LIVE.load(Ordering::SeqCst);
        if now == before || Instant::now() > deadline {
            return now;
        }
        before = now;
    }
}

/// The most `work` held on the heap above what was live before it, all it read included.
fn peak_of<T>(work: impl FnOnce() -> T) -> usize {
    let before = settled();
    PEAK.store(LIVE.load(Ordering::SeqCst), Ordering::SeqCst);
    let answer = work();
    let peak = PEAK.load(Ordering::SeqCst).saturating_sub(before);
    drop(answer);
    peak
}

/// A provider asked nothing: every question here is answered from the filled cache alone,
/// and one that asked would fail and say so.
struct Refusing;

impl Refusing {
    fn refused<T>() -> Result<T, ProviderError> {
        Err(ProviderError::new(
            "a filled cache asks the provider nothing",
        ))
    }
}

impl Provider for Refusing {
    fn workspace(&self, _: &Path) -> Result<Workspace, ProviderError> {
        Self::refused()
    }

    fn entries(&self, _: &EntriesQuery) -> Result<Listing, ProviderError> {
        Self::refused()
    }

    fn entry(&self, _: &str, _: &str, _: &Path) -> Result<Downloaded, ProviderError> {
        Self::refused()
    }

    fn commits(&self, _: &CommitsQuery) -> Result<CommitListing, ProviderError> {
        Self::refused()
    }
}

const COMMITS: usize = 40;

/// Budget `index` of a generated history, in a folder by its index.
fn budget(index: usize) -> BudgetScenario {
    let mut budget = BudgetScenario::new(format!("budget-{index:05}"), 100.0, 1.0);
    budget.file = format!("area-{:02}/budgets.yaml", index % 10);
    budget
}

fn history_of(budgets: usize) -> Generated {
    let mut scenario = Scenario::new(23, COMMITS);
    scenario.repository = format!("example.test/derived/budgets-{budgets}");
    scenario.budgets = (0..budgets).map(budget).collect();
    scenario.generate()
}

/// The size of the largest file under `directory`: the derived file, which holds every
/// budget's readings.
fn largest_file(directory: &Path) -> u64 {
    std::fs::read_dir(directory)
        .expect("a readable cache directory")
        .flatten()
        .map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                largest_file(&path)
            } else {
                entry.metadata().map_or(0, |metadata| metadata.len())
            }
        })
        .max()
        .unwrap_or(0)
}

struct Asked {
    derived_bytes: u64,
    peak: usize,
}

/// One budget asked about over a history of `budgets`, from a host cache filled as a
/// provider would fill it, its derived file already current.
fn ask(budgets: usize) -> Asked {
    let generated = history_of(budgets);
    let directory = tempfile::tempdir().expect("a directory");
    generated.write_cache(directory.path()).expect("written");
    let store = Store::new(Refusing, HostCache::new(directory.path()));
    let sources = Sources::new(env!("CARGO_MANIFEST_DIR"));
    let setup = HistorySetup::default();
    let reader = Reader::new(&store, &sources, &setup);
    let unit = generated.unit();
    let mut one = BudgetQuery::new(&unit.repository, "budget-00007");
    one.file = Some("area-07/budgets.yaml".into());
    // Every commit of the history, which ends long before today.
    let times = || {
        generated
            .base
            .commits
            .iter()
            .map(|commit| commit.committed_at)
    };
    one.since = times()
        .min()
        .map(|oldest| oldest - chrono::Duration::days(1));
    one.until = times()
        .max()
        .map(|newest| newest + chrono::Duration::days(1));
    let question = || history::budget(&reader, &one).expect("a budget");
    // Once, so that what is read only the first time a program asks is read before the
    // measured question.
    let first = question();
    assert_eq!(first.row.id, "budget-00007");
    assert_eq!(
        first.points.len(),
        generated.measured.len(),
        "every measured commit read"
    );
    drop(first);
    let peak = peak_of(question);
    Asked {
        derived_bytes: largest_file(directory.path()),
        peak,
    }
}

/// What a question of one budget may hold above what it holds over the smallest history
/// here: a little for stepping past more records, never their contents. Reading the
/// largest derived file here whole holds several megabytes.
const ROOM: usize = 256 * 1024;

#[test]
fn a_question_of_one_budget_holds_no_more_as_the_derived_file_grows() {
    let mut report = String::new();
    let asked: Vec<(usize, Asked)> = [100, 500, 2_500]
        .into_iter()
        .map(|budgets| (budgets, ask(budgets)))
        .collect();
    for (budgets, asked) in &asked {
        let _ = writeln!(
            report,
            "{budgets} budgets, a derived file of {} bytes: {} bytes held",
            asked.derived_bytes, asked.peak
        );
    }
    let (_, smallest) = &asked[0];
    let (_, largest) = &asked[asked.len() - 1];
    assert!(
        largest.derived_bytes >= 20 * smallest.derived_bytes,
        "the derived files differ more than twentyfold\n{report}"
    );
    for (budgets, asked) in &asked {
        assert!(
            asked.peak <= smallest.peak + ROOM,
            "{budgets} budgets: {} bytes held, more than {} over the smallest history and \
             {ROOM} beside\n{report}",
            asked.peak,
            smallest.peak
        );
        // Far less than the derived file itself, which it never holds whole.
        assert!(
            (asked.peak as u64) < asked.derived_bytes / 4 || *budgets == 100,
            "{budgets} budgets: {} bytes held of a derived file of {}\n{report}",
            asked.peak,
            asked.derived_bytes
        );
    }
    eprintln!("{report}");
}
