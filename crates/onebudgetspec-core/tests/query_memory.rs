//! What `history::tree`, `history::budget` and `history::query::change` hold on the heap
//! while they answer, over generated histories of 100 and of 2,000 budgets, counted by an
//! allocator that keeps the live total and its peak. What is live as a history's budgets
//! begin to be worked out (the cached history, what was read of it, what is said of it as
//! a whole) and the answer given may grow with the budgets; past those, each question holds
//! no more while it analyses than one budget's analysis on each thread it works on, beside
//! a few bytes a budget: it works out one budget at a time, as `history::list` does, never
//! every budget it covers or the history holds at once.
//!
//! This file is its own test program with one test, so that nothing else allocates beside
//! what it measures.

use std::alloc::{GlobalAlloc, Layout, System};
use std::fmt::Write as _;
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use onebudgetspec_core::config::Sources;
use onebudgetspec_core::history::{
    self, AnalysisSettings, BudgetQuery, ChangeQuery, ChangeRowsQuery, HistorySetup, Reader,
    TreeQuery,
};
use onebudgetspec_core::measured::MeasuredRun;
use onebudgetspec_core::testing::{BudgetScenario, Event, Generated, Scenario};

/// The system allocator, counting the bytes it holds live and the most it held.
struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
/// Whether a history's budgets began to be worked out since [`measured`] began, and what
/// was live then.
static BEGAN: AtomicBool = AtomicBool::new(false);
static LIVE_AS_BEGAN: AtomicUsize = AtomicUsize::new(0);

/// The first time a measured question begins to work out budgets, its peak starts again
/// from what is live: what came before was reading.
fn analysis_begins() {
    if !BEGAN.swap(true, Ordering::SeqCst) {
        let live = LIVE.load(Ordering::SeqCst);
        LIVE_AS_BEGAN.store(live, Ordering::SeqCst);
        PEAK.store(live, Ordering::SeqCst);
    }
}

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

/// What `work` held on the heap: the most above what was live as it began to work out
/// budgets, from then on, and what it still holds once what it freed elsewhere is freed,
/// above what was live before it: its answer.
struct Held {
    analysing: usize,
    kept: usize,
}

fn measured<T>(work: impl FnOnce() -> T) -> (T, Held) {
    let before = settled();
    BEGAN.store(false, Ordering::SeqCst);
    let answer = work();
    assert!(BEGAN.load(Ordering::SeqCst), "it worked out budgets");
    let analysing = PEAK
        .load(Ordering::SeqCst)
        .saturating_sub(LIVE_AS_BEGAN.load(Ordering::SeqCst));
    let kept = settled().saturating_sub(before);
    (answer, Held { analysing, kept })
}

const COMMITS: usize = 40;

fn real(count: usize) -> f64 {
    f64::from(u32::try_from(count).expect("a small count"))
}

/// Budget `index` of a generated history: in a folder by its index, every seventh stepping
/// up halfway.
fn budget(index: usize) -> BudgetScenario {
    let mut budget = BudgetScenario::new(
        format!("budget-{index:05}"),
        100.0 + real(index % 17),
        1.0 + real(index % 5),
    );
    budget.file = format!("area-{:02}/part-{:02}/budgets.yaml", index % 10, index % 3);
    if index.is_multiple_of(7) {
        budget.events.push(Event::Shift {
            at: COMMITS / 2,
            by: 8.0,
        });
    }
    budget
}

/// A history of `budgets` budgets over [`COMMITS`] commits.
fn history_of(budgets: usize) -> Generated {
    let mut scenario = Scenario::new(17, COMMITS);
    scenario.repository = format!("example.test/memory/budgets-{budgets}");
    scenario.budgets = (0..budgets).map(budget).collect();
    scenario.generate()
}

/// A change's result: the newest run measured again at another head.
fn pull_request(generated: &Generated) -> MeasuredRun {
    let mut pull = generated.runs.last().expect("a run").clone();
    pull.run.head_sha = "c".repeat(40);
    pull.run.run_id = "pull-run".into();
    pull
}

/// Boxed to `Any` so that the four questions, whose answers are each a different type, sit
/// in one list and are measured by one loop; the answer is kept only to be weighed, then
/// dropped.
type Question<'a> = Box<dyn Fn() -> Box<dyn std::any::Any> + 'a>;

/// What one question held while it analysed, past its answer, and its answer.
struct Asked {
    name: &'static str,
    analysing: usize,
    answer: usize,
}

/// Each question's heap over a history of `budgets` budgets.
fn ask(budgets: usize) -> Vec<Asked> {
    let generated = history_of(budgets);
    let pull = pull_request(&generated);
    let store = generated
        .store(std::slice::from_ref(&pull))
        .expect("a store");
    let sources = Sources::new(env!("CARGO_MANIFEST_DIR"));
    let setup = HistorySetup::default();
    let reader = Reader::new(&store, &sources, &setup);
    let unit = generated.unit();
    let repository = unit.repository.clone();

    let tree_root = TreeQuery::new(&repository);
    let mut tree_level = TreeQuery::new(&repository);
    tree_level.filter.path = Some("area-03".into());
    let mut one = BudgetQuery::new(&repository, "budget-00007");
    one.file = Some("area-07/part-01/budgets.yaml".into());
    let mut change = ChangeRowsQuery::new(
        &repository,
        ChangeQuery::new("pull/1").head(pull.run.head_sha.clone()),
    );
    change.limit = NonZeroU32::new(u32::MAX);
    let questions: Vec<(&'static str, Question<'_>)> = vec![
        (
            "tree at the root",
            Box::new(|| Box::new(history::tree(&reader, &tree_root).expect("a tree"))),
        ),
        (
            "tree of one folder",
            Box::new(|| Box::new(history::tree(&reader, &tree_level).expect("a tree"))),
        ),
        (
            "one budget",
            Box::new(|| Box::new(history::budget(&reader, &one).expect("a budget"))),
        ),
        (
            "a change of every budget",
            Box::new(|| Box::new(history::query::change(&reader, &change).expect("a change"))),
        ),
    ];
    // Fill the cache, so that every question measured reads it alone.
    for (_, question) in &questions {
        drop(question());
    }
    assert_eq!(
        history::held(&store, &unit).expect("held").budgets.len(),
        budgets
    );
    questions
        .iter()
        .map(|(name, question)| {
            let (answer, held) = measured(question);
            // A change's rows are built once as each was judged and copied once into its
            // answer.
            let answers = if name.starts_with("a change") { 2 } else { 1 };
            drop(answer);
            Asked {
                name,
                analysing: held.analysing.saturating_sub(answers * held.kept),
                answer: held.kept,
            }
        })
        .collect()
}

/// The most analysing one budget of the histories here holds: a whole history of that one
/// budget, read and analysed.
fn one_budget_s_analysis() -> usize {
    let mut scenario = Scenario::new(17, COMMITS);
    scenario.repository = "example.test/memory/one".into();
    let mut one = budget(0);
    one.samples = 0;
    scenario.budgets = vec![one];
    let generated = scenario.generate();
    let store = generated.store(&[]).expect("a store");
    let read = history::held(&store, &generated.unit()).expect("held");
    let (history, held) = measured(|| read.analyse(None, &AnalysisSettings::default()));
    assert_eq!(history.budgets.len(), 1);
    held.analysing
}

/// The bytes a question may hold for each budget it covers beside one budget's analysis:
/// its key among those worked out, the little a tree keeps of each row until all are
/// counted, and how a change judged each row beside the row. Analysing every budget at once
/// holds tens of thousands a budget.
const A_BUDGET: usize = 1024;

#[test]
fn tree_budget_and_change_analyse_one_budget_at_a_time_whatever_the_history_holds() {
    onebudgetspec_core::testing::when_analysis_begins(analysis_begins);
    let one = one_budget_s_analysis();
    let threads = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let mut report = String::new();
    for budgets in [100, 2_000] {
        for asked in ask(budgets) {
            let _ = writeln!(
                report,
                "{budgets} budgets, {}: {} bytes analysing beside an answer of {}",
                asked.name, asked.analysing, asked.answer
            );
            // Each thread analysing one budget at a time, twice over for a landed change's
            // base before and after it, beside a few bytes a budget.
            let bound = threads * 2 * one + budgets * A_BUDGET;
            assert!(
                asked.analysing <= bound,
                "{budgets} budgets, {}: {} bytes analysing, more than {bound}: {threads} \
                 threads of {one} bytes and {A_BUDGET} a budget\n{report}",
                asked.name,
                asked.analysing
            );
        }
    }
    eprintln!("one budget's analysis {one} bytes, {threads} threads\n{report}");
}
