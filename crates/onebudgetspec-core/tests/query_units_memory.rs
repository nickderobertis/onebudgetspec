//! What `history::shifts` and `history::list` asked across several repositories hold on the
//! heap while they answer, over generated histories that differ in how many repositories
//! they hold and how many budgets each holds, counted by an allocator that keeps the live
//! total and its peak.
//!
//! What a question holds beyond what was live before it and the answer it gives is held
//! to: the most reading one repository's cached history takes, one budget's analysis on
//! each thread, and a few bytes a budget, for each of the repositories read at once
//! ([`UNITS_AT_ONCE`]), and, for `list`, twice the rows its page and cursor need. None of it
//! grows with the repositories asked about, nor with the budgets of those not being read,
//! nor with the rows outside the page: `shifts` analyses one budget at a time, and `list`
//! reads a bounded number of repositories at once and keeps a bounded number of rows.
//!
//! This file is its own test program with one test, so that nothing else allocates beside
//! what it measures.

use std::alloc::{GlobalAlloc, Layout, System};
use std::fmt::Write as _;
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use onebudgetspec_core::config::Sources;
use onebudgetspec_core::history::{
    self, AnalysisSettings, HistorySetup, ListQuery, Reader, ShiftsQuery, Sort, Store,
};
use onebudgetspec_core::testing::{BudgetScenario, Event, Generated, Scenario, UNITS_AT_ONCE};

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

/// The live heap once it stops changing: a question may free what it read on a thread of
/// its own after it answers.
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

/// What `work` held on the heap above what was live before it: the most while it worked,
/// and what it still holds once what it freed elsewhere is freed.
struct Held {
    peak: usize,
    kept: usize,
}

/// The bytes `value` holds on the heap: what a copy of it takes, its own allocations made
/// to the size they hold.
fn weight<T: Clone>(value: &T) -> usize {
    let (copy, held) = measured(|| value.clone());
    drop(copy);
    held.kept
}

fn measured<T>(work: impl FnOnce() -> T) -> (T, Held) {
    let before = settled();
    PEAK.store(LIVE.load(Ordering::SeqCst), Ordering::SeqCst);
    let answer = work();
    let peak = PEAK.load(Ordering::SeqCst).saturating_sub(before);
    let kept = settled().saturating_sub(before);
    (answer, Held { peak, kept })
}

const COMMITS: usize = 40;

fn real(count: usize) -> f64 {
    f64::from(u32::try_from(count).expect("a small count"))
}

/// Budget `index` of a generated history: some step and some drift, so that `shifts` has
/// shifts and gradual moves to answer and rows are ranked by a change.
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
    if index % 11 == 3 {
        budget.events.push(Event::Gradual {
            from: COMMITS / 2,
            commits: COMMITS / 3,
            by: 8.0,
        });
    }
    budget
}

fn history_of(repository: String, budgets: usize, seed: u64) -> Generated {
    let mut scenario = Scenario::new(seed, COMMITS);
    scenario.repository = repository;
    scenario.budgets = (0..budgets).map(budget).collect();
    scenario.generate()
}

/// A history of `units` repositories, each of `budgets` budgets.
struct Repositories {
    name: String,
    budgets: usize,
    histories: Vec<Generated>,
}

impl Repositories {
    fn new(units: usize, budgets: usize) -> Self {
        let name = format!("{units} repositories of {budgets} budgets");
        let histories = (0..units)
            .map(|index| {
                history_of(
                    format!("example.test/units-{units}-{budgets}/repository-{index:02}"),
                    budgets,
                    17 + index as u64,
                )
            })
            .collect();
        Self {
            name,
            budgets,
            histories,
        }
    }

    fn named(&self) -> Vec<String> {
        self.histories
            .iter()
            .map(|history| history.base.repository.clone())
            .collect()
    }
}

/// A question asked of every repository at once: shifts, or a page of a list.
enum Question {
    Shifts,
    List {
        sort: Sort,
        limit: u32,
        cursor: Option<usize>,
    },
}

impl Question {
    fn name(&self) -> String {
        match self {
            Self::Shifts => "shifts".into(),
            Self::List {
                sort,
                limit,
                cursor,
            } => format!(
                "list by {} of {limit} from {}",
                sort.name(),
                cursor.unwrap_or(0)
            ),
        }
    }

    /// The rows the question's page and those before it hold: what `list` may keep.
    fn rows(&self) -> usize {
        match self {
            Self::Shifts => 0,
            Self::List { limit, cursor, .. } => cursor.unwrap_or(0) + *limit as usize,
        }
    }

    /// Ask it, giving what was held while it was answered, the bytes its answer holds and
    /// how many shifts or rows that is.
    fn ask(&self, reader: &Reader<'_>, named: &[String]) -> (Held, usize, usize) {
        let since = Utc.with_ymd_and_hms(2020, 1, 1, 0, 0, 0).single();
        let until = Utc.with_ymd_and_hms(2030, 1, 1, 0, 0, 0).single();
        match self {
            Self::Shifts => {
                let mut query = ShiftsQuery::new();
                query.units = named.to_vec();
                query.since = since;
                query.until = until;
                let (answer, held) = measured(|| history::shifts(reader, &query).expect("shifts"));
                (held, weight(&answer), answer.shifts.len())
            }
            Self::List {
                sort,
                limit,
                cursor,
            } => {
                let mut query = ListQuery::new();
                query.units = named.to_vec();
                query.since = since;
                query.until = until;
                query.sort = *sort;
                query.limit = NonZeroU32::new(*limit);
                query.cursor = cursor.map(|cursor| cursor.to_string().parse().expect("a cursor"));
                let (answer, held) = measured(|| history::list(reader, &query).expect("a list"));
                (held, weight(&answer), answer.rows.len())
            }
        }
    }
}

/// What a question asked of `repositories` held, beside the bound it is held to.
struct Asked {
    name: String,
    working: usize,
    bound: usize,
    answer: usize,
}

/// The most reading one repository's cached history takes, of those `store` holds.
fn reading(store: &Store, repositories: &Repositories) -> usize {
    repositories
        .histories
        .iter()
        .map(|generated| {
            let (held, reading) = measured(|| history::held(store, &generated.unit()));
            drop(held.expect("held"));
            reading.peak
        })
        .max()
        .unwrap_or(0)
}

/// The most analysing one budget of the histories here holds: a whole history of that one
/// budget, read and analysed.
fn one_budget_s_analysis() -> usize {
    let generated = history_of("example.test/units/one".into(), 1, 17);
    let store = generated.store(&[]).expect("a store");
    let read = history::held(&store, &generated.unit()).expect("held");
    let (history, held) = measured(|| read.analyse(None, &AnalysisSettings::default()));
    assert_eq!(history.budgets.len(), 1);
    held.peak
}

/// The bytes a question may hold for each budget of a repository being read beside one
/// budget's analysis: its key among those worked out and what it counts for. Analysing every
/// budget at once holds tens of thousands a budget.
const A_BUDGET: usize = 1024;

fn ask(repositories: &Repositories, one: usize, threads: usize) -> Vec<Asked> {
    let store = onebudgetspec_core::testing::store_of(&repositories.histories).expect("a store");
    let sources = Sources::new(env!("CARGO_MANIFEST_DIR"));
    let setup = HistorySetup::default();
    let reader = Reader::new(&store, &sources, &setup);
    let named = repositories.named();
    let questions = [
        Question::Shifts,
        Question::List {
            sort: Sort::Change,
            limit: 50,
            cursor: None,
        },
        Question::List {
            sort: Sort::Name,
            limit: 20,
            cursor: Some(60),
        },
    ];
    // Fill the cache, so that every question measured reads it alone.
    for question in &questions {
        question.ask(&reader, &named);
    }
    let read = reading(&store, repositories);
    // What a row takes, over the first page of every row.
    let mut every = ListQuery::new();
    every.units.clone_from(&named);
    every.limit = NonZeroU32::new(200);
    let rows = history::list(&reader, &every).expect("a list").rows;
    let row = weight(&rows) / rows.len();
    // Each repository read at once: its cached history read, each thread analysing one
    // budget at a time, twice over for good measure, and a few bytes a budget.
    let per_unit = read + threads * 2 * one + repositories.budgets * A_BUDGET;
    questions
        .iter()
        .map(|question| {
            let (held, answer, answered) = question.ask(&reader, &named);
            assert!(
                answered > 0,
                "{}: {} answers",
                repositories.name,
                question.name()
            );
            Asked {
                name: format!("{}, {}", repositories.name, question.name()),
                working: held.peak.saturating_sub(answer),
                bound: UNITS_AT_ONCE * per_unit + 2 * question.rows() * row,
                answer,
            }
        })
        .collect()
}

#[test]
fn shifts_and_lists_across_repositories_hold_what_a_few_repositories_and_a_page_need() {
    let one = one_budget_s_analysis();
    let threads = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let mut report = String::new();
    let mut failed = Vec::new();
    // Three times the repositories read at once must hold no more than as many, and five
    // times the budgets only what reading them takes: the old cross-repository list and
    // shifts held every repository, every row and every budget's analysis together.
    for (units, budgets) in [
        (UNITS_AT_ONCE, 120),
        (3 * UNITS_AT_ONCE, 120),
        (UNITS_AT_ONCE, 600),
    ] {
        let repositories = Repositories::new(units, budgets);
        for asked in ask(&repositories, one, threads) {
            let _ = writeln!(
                report,
                "{}: {} bytes working beside an answer of {}, bound {}",
                asked.name, asked.working, asked.answer, asked.bound
            );
            if asked.working > asked.bound {
                failed.push(asked.name);
            }
        }
    }
    eprintln!("one budget's analysis {one} bytes, {threads} threads\n{report}");
    assert!(
        failed.is_empty(),
        "held more than {UNITS_AT_ONCE} repositories read, {threads} threads of {one} bytes, \
         {A_BUDGET} a budget and twice the page's rows: {failed:?}\n{report}"
    );
}
