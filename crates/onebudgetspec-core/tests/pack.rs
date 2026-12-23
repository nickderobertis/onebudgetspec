//! The compact saved history: `history::pack_append` writes it from the file before and new
//! runs, it reads back as the runs it holds, and `history::analyse` handed it alone, or
//! handed every run or a folder of them, judges each budget as a reader that saw every run
//! does, under any settings.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use onebudgetspec_core::history::{
    AnalysisSettings, Base, BudgetHistory, BudgetState, Commit, EarlierLeftOut, HistoryPack,
    PACK_FILE, PACK_LIMIT_BYTES, PACK_RUNS, Reading, Regression, RegressionState, SavedRuns,
    Window, analyse, pack_append, pack_append_shrinking_toward, row,
};
use onebudgetspec_core::measured::MeasuredRun;
use onebudgetspec_core::testing::{
    BudgetScenario, Event, Generated, ReplayTimes, Replays, Scenario, analyse_every_run,
};
use onebudgetspec_core::{Direction, Host, Verdict};

const UNIT: &str = "owner/repo";

fn real(index: usize) -> f64 {
    f64::from(u32::try_from(index).unwrap())
}

/// The branch's commits, oldest first, as `pack_append` takes them.
fn oldest_first(generated: &Generated) -> Vec<Commit> {
    generated.base.commits.iter().rev().cloned().collect()
}

/// A compact history built one file from the one before, `chunk` runs at a time.
fn packed(generated: &Generated, chunk: usize) -> HistoryPack {
    let commits = oldest_first(generated);
    let mut history: Option<HistoryPack> = None;
    for runs in generated.runs.chunks(chunk) {
        let packed = pack_append(history.as_ref(), runs, &commits).unwrap();
        assert!(packed.notes.is_empty(), "{:?}", packed.notes);
        history = Some(packed.history);
    }
    history.unwrap()
}

/// The file as it is saved and read again.
fn reread(history: &HistoryPack) -> HistoryPack {
    serde_json::from_slice(&serde_json::to_vec(history).unwrap()).unwrap()
}

fn from_file(history: &HistoryPack) -> SavedRuns {
    let mut saved = SavedRuns::new();
    saved.read(PACK_FILE, &serde_json::to_vec(history).unwrap());
    saved
}

/// Whether two figures are the same up to the rounding of summing them in another order.
fn same(left: f64, right: f64) -> bool {
    (left - right).abs() <= 1e-9 * left.abs().max(right.abs()).max(1.0)
}

fn shas(commits: &[Commit]) -> Vec<&str> {
    commits.iter().map(|commit| commit.sha.as_str()).collect()
}

/// What a regression's judgement is, figures to a rounding.
#[derive(Debug, Clone, PartialEq)]
struct Judged {
    state: RegressionState,
    gradual: bool,
    opened_at: DateTime<Utc>,
    suspects: Vec<String>,
    span: Option<(String, String)>,
    closed_at: Option<DateTime<Utc>>,
    closed_by: Vec<String>,
    limit: Option<(f64, f64)>,
}

fn judged(regression: &Regression) -> Judged {
    let names = |suspects: Option<&onebudgetspec_core::history::Suspects>| {
        suspects.map_or_else(Vec::new, |suspects| {
            shas(&suspects.commits)
                .iter()
                .map(|s| (*s).to_owned())
                .collect()
        })
    };
    Judged {
        state: regression.state,
        gradual: regression.gradual,
        opened_at: regression.opened_at,
        suspects: names(regression.suspects.as_ref()),
        span: regression
            .suspects
            .as_ref()
            .and_then(|suspects| suspects.span.as_ref())
            .map(|span| (span.first.sha.clone(), span.last.sha.clone())),
        closed_at: regression.closed_at,
        closed_by: names(regression.closed_by.as_ref()),
        limit: regression.limit.map(|limit| (limit.from, limit.to)),
    }
}

/// Every regression of a budget, oldest first over its stretches.
fn regressions(budget: &BudgetHistory) -> Vec<&Regression> {
    budget
        .stretches
        .iter()
        .flat_map(|stretch| &stretch.regressions)
        .collect()
}

/// That two readers give a budget the same regressions, normal levels and sizes.
fn assert_same_judgement(left: &BudgetHistory, right: &BudgetHistory) {
    let (ours, theirs) = (regressions(left), regressions(right));
    assert_eq!(
        ours.iter().map(|r| judged(r)).collect::<Vec<_>>(),
        theirs.iter().map(|r| judged(r)).collect::<Vec<_>>(),
        "{ours:#?}\n{theirs:#?}"
    );
    for (one, other) in ours.iter().zip(&theirs) {
        assert!(
            same(one.normal.mean, other.normal.mean),
            "{one:?} {other:?}"
        );
        assert!(
            same(one.normal.noise, other.normal.noise),
            "{one:?} {other:?}"
        );
        assert!(same(one.amount, other.amount), "{one:?} {other:?}");
        assert!(
            same(one.noise_ratio, other.noise_ratio),
            "{one:?} {other:?}"
        );
    }
    let baseline = |budget: &BudgetHistory| budget.newest().and_then(|s| s.level()).map(|s| s.mean);
    match (baseline(left), baseline(right)) {
        (Some(one), Some(other)) => assert!(same(one, other), "{one} {other}"),
        (one, other) => assert_eq!(one, other),
    }
}

/// A budget at about 100 whose noise is held to the floor: steady for 20 commits, a slow
/// improvement too small to move its normal level, a worsening still within reach of it, then
/// one that opens a regression and `later` more worsening steps, each step `long` commits,
/// then steady to commit `total`. Its opening is at commit 85 when `long` is 15.
fn staircase(later: usize, long: usize, total: usize) -> Vec<f64> {
    let mut levels: Vec<f64> = Vec::new();
    levels.extend(std::iter::repeat_n(100.0, 20));
    levels.extend((0..30).map(|at| 100.0 - 2.6 * real(at) / 30.0));
    levels.extend(std::iter::repeat_n(97.4, 20));
    levels.extend(std::iter::repeat_n(100.6, long));
    let mut level = 104.2;
    levels.extend(std::iter::repeat_n(level, long));
    for _ in 0..later {
        level *= 1.04;
        levels.extend(std::iter::repeat_n(level, long));
    }
    while levels.len() < total {
        levels.push(level);
    }
    levels
        .iter()
        .enumerate()
        .map(|(at, level)| level + if at % 2 == 0 { 0.3 } else { -0.3 })
        .collect()
}

fn stair_budget(id: &str, total: usize) -> BudgetScenario {
    let mut budget = BudgetScenario::new(id, 100.0, 1.0);
    budget.threshold = 1000.0;
    budget.figures = staircase(11, 15, total);
    budget
}

/// A run as a compact history keeps it: no result's detail, host readings or notes.
fn as_kept(run: &MeasuredRun) -> MeasuredRun {
    let mut run = run.clone();
    for result in &mut run.run.results.results {
        result.detail = None;
        result.host = Host {
            load1: None,
            cpus: 0,
            mem_available_mib: None,
            conditions: BTreeMap::new(),
        };
    }
    run.run.result_notes.clear();
    run.run.enforcement_exclude_labels.clear();
    run
}

#[test]
fn a_compact_file_of_a_few_budgets_reads_back_whole_beside_13_carried_steps_each() {
    let total = 465;
    let mut scenario = Scenario::new(21, total);
    let mut sampled = stair_budget("sampled", total);
    sampled.samples = 3;
    let mut timed = stair_budget("timed", total);
    timed.replays = Some(Replays::new(0.2, ReplayTimes::MeasuredAt));
    let mut linked = stair_budget("linked", total);
    linked.link = true;
    linked.failures = 0.05;
    linked.events.push(Event::Limit {
        at: 430,
        threshold: 900.0,
    });
    scenario.budgets.extend([sampled, timed, linked]);
    scenario.unmeasured.insert(300);
    let generated = scenario.generate();
    let commits = oldest_first(&generated);
    // Packed in pieces, the newer runs out of order, and one gap filled after the runs
    // around it.
    let (older, newer) = generated.runs.split_at(320);
    let gap = generated.run_at(310).unwrap().clone();
    let first = pack_append(None, older, &commits).unwrap();
    let mut shuffled: Vec<MeasuredRun> = newer.iter().rev().cloned().collect();
    shuffled.rotate_left(17);
    let without_gap: Vec<MeasuredRun> = generated.runs[..320]
        .iter()
        .filter(|run| run.run.head_sha != gap.run.head_sha)
        .cloned()
        .collect();
    let early = pack_append(None, &without_gap, &commits).unwrap();
    let filled = pack_append(Some(&early.history), &[gap], &commits).unwrap();
    // Filling the gap later holds the same runs as packing them together.
    assert_eq!(filled.history.runs(), first.history.runs());
    assert_eq!(filled.history.commits(), first.history.commits());
    let packed = pack_append(Some(&filled.history), &shuffled, &commits).unwrap();
    assert!(packed.notes.is_empty(), "{:?}", packed.notes);
    let file = reread(&packed.history);
    assert_eq!(file, packed.history);
    assert!(file.dropped().is_none());

    // The newest 200 measured commits' runs, in the branch's order, each as it was.
    let held: Vec<&MeasuredRun> = generated.runs[generated.runs.len() - 200..]
        .iter()
        .collect();
    let read = file.runs();
    assert_eq!(read.len(), 200);
    for (kept, run) in read.iter().zip(&held) {
        assert_eq!(*kept, as_kept(run));
    }
    let oldest = generated.measured[generated.runs.len() - 200];
    assert_eq!(file.commits(), commits[oldest..].to_vec());
    assert_eq!(file.commits().len(), total - oldest);
    assert!(
        read.iter()
            .any(|run| !run.run.results.results.iter().all(|r| r.error.is_none()))
    );
    assert!(read.iter().any(|run| {
        run.extras("budgets.yaml", "timed")
            .is_some_and(|e| e.measured_at.is_some())
    }));
    assert!(read.iter().all(|run| {
        run.extras("budgets.yaml", "sampled")
            .is_some_and(|e| e.samples.len() == 3)
    }));

    assert!(!file.is_empty());
    assert_eq!(file.len(), 200);
    assert_eq!(file.run(199).unwrap(), as_kept(held[199]));
    assert!(file.run(200).is_none());

    // Each budget carries 13 older steps and counts the rest; nothing went for size.
    for id in ["sampled", "timed", "linked"] {
        let counts = file.carried("budgets.yaml", id).unwrap();
        assert_eq!(counts.steps, 13, "{id} {counts:?}");
        assert!(counts.left_out.steps > 0, "{id} {counts:?}");
        assert_eq!(file.left_out("budgets.yaml", id), Some(counts.left_out));
    }
    assert!(file.left_out("budgets.yaml", "missing").is_none());
    // The commits the carried steps name, each older than the oldest run's, in the branch's
    // order.
    let earlier = file.earlier();
    assert!(!earlier.is_empty());
    let places: Vec<usize> = earlier
        .iter()
        .map(|commit| commits.iter().position(|c| c == commit).unwrap())
        .collect();
    assert!(
        places.windows(2).all(|pair| pair[0] < pair[1]),
        "{places:?}"
    );
    assert!(places.iter().all(|place| *place < oldest), "{places:?}");
    let history = analyse(
        &generated.base,
        &from_file(&file),
        None,
        &AnalysisSettings::default(),
    );
    let oracle = analyse_every_run(
        &generated.base,
        &generated.saved(),
        &AnalysisSettings::default(),
    );
    assert_eq!(history.commits.len(), 200);
    assert!(history.dropped.is_none());
    for (budget, truth) in history.budgets.iter().zip(&oracle.budgets) {
        assert_same_judgement(budget, truth);
        let open = regressions(budget);
        assert!(open.last().is_some_and(|r| r.is_open()), "{open:?}");
    }
}

/// A budget `id` at about 100, its noise held to the floor, its level `level(at)` at commit
/// `at` over `commits` commits.
fn shaped(id: &str, commits: usize, level: impl Fn(usize) -> f64) -> BudgetScenario {
    let mut budget = BudgetScenario::new(id, 100.0, 1.0);
    budget.threshold = 1000.0;
    budget.figures = (0..commits)
        .map(|at| level(at) + if at % 2 == 0 { 0.3 } else { -0.3 })
        .collect();
    budget
}

/// Budgets at about 100 over 120 commits, every result with a link of its own: two whose
/// regressions are still open, one larger than the other, and two whose regressions were each
/// fixed in turn. Every step is found as a shift, whose place a carried history keeps exactly
/// wherever the oldest run held falls.
fn stage_history() -> Generated {
    let mut scenario = Scenario::new(31, 120);
    let calm = |id: &str| {
        shaped(id, 120, |at| {
            if at < 90 && (at / 15) % 2 == 1 {
                106.0
            } else {
                100.0
            }
        })
    };
    let small = shaped("open-small", 120, |at| if at < 60 { 100.0 } else { 105.0 });
    let large = shaped("open-large", 120, |at| if at < 50 { 100.0 } else { 109.0 });
    scenario
        .budgets
        .extend([calm("calm-a"), calm("calm-b"), small, large]);
    for budget in &mut scenario.budgets {
        budget.link = true;
    }
    scenario.generate()
}

fn within(generated: &Generated, limit: usize) -> onebudgetspec_core::history::Packed {
    pack_append_shrinking_toward(None, &generated.runs, &oldest_first(generated), limit).unwrap()
}

fn size_of(history: &HistoryPack) -> usize {
    serde_json::to_vec(history).unwrap().len()
}

/// The largest limit under which packing `generated` leaves out what `reaches` holds of.
fn largest(
    generated: &Generated,
    reaches: impl Fn(&onebudgetspec_core::history::Dropped) -> bool,
) -> usize {
    let (mut low, mut high) = (1, size_of(&within(generated, usize::MAX).history));
    // `reaches` holds at `low` and not at `high`.
    while high - low > 1 {
        let middle = low + (high - low) / 2;
        if within(generated, middle)
            .history
            .dropped()
            .is_some_and(|dropped| reaches(&dropped))
        {
            low = middle;
        } else {
            high = middle;
        }
    }
    low
}

const IDS: [&str; 4] = ["calm-a", "calm-b", "open-large", "open-small"];

fn carried_steps(history: &HistoryPack, id: &str) -> usize {
    history
        .carried("budgets.yaml", id)
        .map_or(0, |counts| counts.steps)
}

fn emptied(history: &HistoryPack, id: &str) -> bool {
    history
        .carried("budgets.yaml", id)
        .is_some_and(|counts| counts.steps == 0 && counts.left_out.steps > 0)
}

/// What every stage must hold however far it reached: the file is under `limit` and reads
/// back, its newest run is whole, the links, runs and budgets `dropped` counts are really
/// missing and its notes say so, and the history is judged on the runs it holds.
fn assert_left_out_truly(
    generated: &Generated,
    packed: &onebudgetspec_core::history::Packed,
    limit: usize,
) {
    let file = &packed.history;
    assert!(size_of(file) <= limit, "{} > {limit}", size_of(file));
    assert_eq!(reread(file), *file);
    let dropped = file.dropped().unwrap();
    let newest = generated.runs.last().unwrap();
    assert_eq!(file.run(file.len() - 1).unwrap(), as_kept(newest));
    assert_eq!(dropped.runs as usize, generated.runs.len() - file.len());
    let held = &generated.runs[generated.runs.len() - file.len()..];
    let mut missing = 0;
    for (kept, run) in file.runs().iter().zip(held) {
        for result in &run.run.results.results {
            let had = run
                .extras(&result.file, &result.id)
                .and_then(|e| e.link.as_ref());
            let has = kept
                .extras(&result.file, &result.id)
                .and_then(|e| e.link.as_ref());
            if had.is_some() && has.is_none() {
                missing += 1;
            }
        }
    }
    assert_eq!(dropped.links, missing);
    let gone = IDS.iter().filter(|id| emptied(file, id)).count();
    assert_eq!(dropped.budgets as usize, gone);
    for (count, kind) in [
        (dropped.links, "the links of"),
        (dropped.runs, "whose results joined"),
        (dropped.steps, "older step"),
        (u32::try_from(gone).unwrap(), "the earlier history of"),
    ] {
        let said: Vec<&String> = packed
            .notes
            .iter()
            .filter(|note| note.contains(kind))
            .collect();
        if count == 0 {
            assert!(said.is_empty(), "{:?}", packed.notes);
        } else {
            let numbers: u32 = said
                .iter()
                .map(|note| {
                    note.split_whitespace()
                        .find_map(|word| word.parse::<u32>().ok())
                        .unwrap()
                })
                .sum();
            assert_eq!(numbers, count, "{:?}", packed.notes);
        }
    }
    let history = analyse(
        &generated.base,
        &from_file(file),
        None,
        &AnalysisSettings::default(),
    );
    assert_eq!(history.commits.len(), file.len());
    assert_eq!(history.dropped, Some(dropped));
}

/// The open regressions of the stage history, as `history` judges them.
fn open_judged(history: &onebudgetspec_core::history::History) -> [Regression; 2] {
    ["open-large", "open-small"].map(|id| {
        let budget = history.budget("budgets.yaml", id).unwrap();
        let regression = regressions(budget).last().copied().cloned().unwrap();
        assert!(regression.is_open(), "{regression:?}");
        regression
    })
}

/// The stage history, and its open regressions as the file holding all of it judges them.
fn stage_open() -> (Generated, [Regression; 2]) {
    let generated = stage_history();
    let whole = within(&generated, usize::MAX);
    assert!(whole.history.dropped().is_none() && whole.notes.is_empty());
    assert_eq!(whole.history.len(), 120);
    let full = analyse(
        &generated.base,
        &from_file(&whole.history),
        None,
        &AnalysisSettings::default(),
    );
    let open = open_judged(&full);
    (generated, open)
}

/// That `file` keeps each open regression's opening, date, size and suspects.
fn assert_open_kept(generated: &Generated, open: &[Regression; 2], file: &HistoryPack) {
    let history = analyse(
        &generated.base,
        &from_file(file),
        None,
        &AnalysisSettings::default(),
    );
    for (kept, before) in open_judged(&history).iter().zip(open) {
        assert_eq!(judged(kept), judged(before));
        assert!(
            same(kept.amount, before.amount) && same(kept.noise_ratio, before.noise_ratio),
            "{kept:?}\n{before:?}\n{}",
            file.len()
        );
        assert!(same(kept.normal.mean, before.normal.mean));
    }
}

#[test]
fn the_first_stage_leaves_out_only_links_of_results_oldest_runs_first() {
    let (generated, open) = stage_open();
    let whole = within(&generated, usize::MAX);
    // 1: only links of results, oldest runs first.
    let limit = size_of(&whole.history) - 1;
    let packed = within(&generated, limit);
    assert_left_out_truly(&generated, &packed, limit);
    let dropped = packed.history.dropped().unwrap();
    assert!(dropped.links > 0);
    assert_eq!((dropped.runs, dropped.steps, dropped.budgets), (0, 0, 0));
    let linked: Vec<bool> = packed
        .history
        .runs()
        .iter()
        .map(|run| {
            run.extras("budgets.yaml", "calm-a")
                .is_some_and(|e| e.link.is_some())
        })
        .collect();
    let first_linked = linked.iter().position(|has| *has).unwrap();
    assert!(first_linked > 0 && linked[first_linked..].iter().all(|has| *has));
    assert_open_kept(&generated, &open, &packed.history);
}

#[test]
fn the_second_stage_then_leaves_out_the_oldest_runs_whose_results_join_the_carried_history() {
    let (generated, open) = stage_open();
    // 2: then the oldest runs, whose results join the carried history.
    let limit = largest(&generated, |dropped| dropped.runs > 0);
    let packed = within(&generated, limit);
    assert_left_out_truly(&generated, &packed, limit);
    let dropped = packed.history.dropped().unwrap();
    assert!(dropped.runs > 0 && dropped.links > 0);
    assert_eq!((dropped.steps, dropped.budgets), (0, 0));
    assert!(
        packed.history.runs()[..packed.history.len() - 1]
            .iter()
            .all(|run| IDS.iter().all(|id| run
                .extras("budgets.yaml", id)
                .is_none_or(|e| e.link.is_none())))
    );
    assert_open_kept(&generated, &open, &packed.history);
}

#[test]
fn the_third_stage_then_leaves_out_older_steps_of_budgets_with_no_open_regression() {
    let (generated, open) = stage_open();
    // 3: then older steps of budgets with no open regression, oldest first.
    let limit = largest(&generated, |dropped| dropped.steps > 0);
    let packed = within(&generated, limit);
    let before = within(&generated, limit + 1);
    assert_eq!(before.history.dropped().unwrap().steps, 0);
    assert_left_out_truly(&generated, &packed, limit);
    let dropped = packed.history.dropped().unwrap();
    assert!(dropped.steps > 0);
    assert_eq!(dropped.budgets, 0);
    assert_eq!(packed.history.len(), 1);
    let lost: usize = IDS
        .iter()
        .map(|id| carried_steps(&before.history, id) - carried_steps(&packed.history, id))
        .sum();
    assert_eq!(lost, dropped.steps as usize);
    for id in ["open-large", "open-small"] {
        assert_eq!(
            carried_steps(&packed.history, id),
            carried_steps(&before.history, id)
        );
    }
    // The newest carried step of each calm budget stays: it is its baseline.
    for id in ["calm-a", "calm-b"] {
        assert!(carried_steps(&packed.history, id) >= 1);
    }
    assert_open_kept(&generated, &open, &packed.history);
}

#[test]
fn the_fourth_stage_then_leaves_out_whole_budgets_history_calm_ones_first_then_the_smallest_open() {
    let (generated, open) = stage_open();
    // 4: then whole budgets' earlier history, those with none open first, then the smallest
    // open one, and those left judge as before.
    let limit = largest(&generated, |dropped| dropped.budgets > 0);
    let packed = within(&generated, limit);
    assert_left_out_truly(&generated, &packed, limit);
    assert_eq!(packed.history.dropped().unwrap().budgets, 1);
    assert!(emptied(&packed.history, "calm-a"));
    assert!(
        packed
            .notes
            .iter()
            .any(|note| note.contains("1 budget that is not worse")),
        "{:?}",
        packed.notes
    );
    assert_open_kept(&generated, &open, &packed.history);
    let limit = largest(&generated, |dropped| dropped.budgets > 2);
    let packed = within(&generated, limit);
    assert_left_out_truly(&generated, &packed, limit);
    assert_eq!(packed.history.dropped().unwrap().budgets, 3);
    assert!(
        ["calm-a", "calm-b", "open-small"]
            .iter()
            .all(|id| emptied(&packed.history, id))
    );
    assert!(!emptied(&packed.history, "open-large"));
    assert!(
        packed
            .notes
            .iter()
            .any(|note| note.contains("1 budget that is still worse")),
        "{:?}",
        packed.notes
    );
    let history = analyse(
        &generated.base,
        &from_file(&packed.history),
        None,
        &AnalysisSettings::default(),
    );
    let kept = regressions(history.budget("budgets.yaml", "open-large").unwrap())
        .last()
        .copied()
        .cloned()
        .unwrap();
    assert_eq!(judged(&kept), judged(&open[0]));
    assert!(same(kept.amount, open[0].amount));
    // A budget that goes on from its one held run says why it is learning.
    let window = Window::ending(generated.base.commits[0].committed_at);
    let shown = row(&history, UNIT, "budgets.yaml", "open-small", &window).unwrap();
    assert_eq!(shown.state, BudgetState::Learning);
    assert_eq!(
        shown.reason.as_deref(),
        Some("earlier history left out for size")
    );
}

/// Each step of a budget's newest stretch: its first and last commit and its measurements.
fn step_places(budget: &BudgetHistory) -> Vec<(String, String, u32)> {
    budget
        .newest()
        .unwrap()
        .steps
        .iter()
        .map(|step| {
            (
                step.first.as_ref().unwrap().summary.clone(),
                step.last.as_ref().unwrap().summary.clone(),
                step.measurements,
            )
        })
        .collect()
}

#[test]
fn a_gradual_move_across_the_oldest_run_held_is_carried_alike_built_one_run_at_a_time_or_at_once() {
    // Steady, then a slow worsening over 40 commits that the window's edge passes through
    // one run at a time, then steady again.
    let mut scenario = Scenario::new(41, 330);
    scenario
        .budgets
        .push(shaped("creeping", 330, |at| match at {
            0..30 => 100.0,
            30..70 => 100.0 + 6.0 * real(at - 30) / 40.0,
            _ => 106.0,
        }));
    let generated = scenario.generate();
    let one_by_one = packed(&generated, 1);
    let at_once = pack_append(None, &generated.runs, &oldest_first(&generated))
        .unwrap()
        .history;
    let settings = AnalysisSettings::default();
    let oracle = analyse_every_run(&generated.base, &generated.saved(), &settings);
    let truth = step_places(&oracle.budgets[0]);
    assert!(
        oracle.budgets[0]
            .newest()
            .unwrap()
            .changes
            .iter()
            .any(|found| found.change.kind == onebudgetspec_core::history::ChangeKind::Gradual),
        "{truth:?}"
    );
    for file in [&one_by_one, &at_once] {
        let history = analyse(&generated.base, &from_file(file), None, &settings);
        assert_eq!(step_places(&history.budgets[0]), truth);
        assert_same_judgement(&history.budgets[0], &oracle.budgets[0]);
        for (step, other) in history.budgets[0]
            .newest()
            .unwrap()
            .steps
            .iter()
            .zip(&oracle.budgets[0].newest().unwrap().steps)
        {
            assert!(
                same(step.mean, other.mean) && same(step.sd, other.sd),
                "{step:?} {other:?}"
            );
        }
    }
}

/// The compact files built one from the one before, `chunk` runs at a time, as they stand
/// after each of the first `at` runs.
fn files_at(generated: &Generated, chunk: usize, at: &[usize]) -> Vec<HistoryPack> {
    let commits = oldest_first(generated);
    let mut history: Option<HistoryPack> = None;
    let mut files = Vec::new();
    let mut done = 0;
    for stop in at {
        while done < *stop {
            let end = (done + chunk).min(*stop);
            let packed =
                pack_append(history.as_ref(), &generated.runs[done..end], &commits).unwrap();
            assert!(packed.notes.is_empty(), "{:?}", packed.notes);
            history = Some(packed.history);
            done = end;
        }
        files.push(reread(history.as_ref().unwrap()));
    }
    files
}

/// The history after the first `runs` runs of `generated` from `file` alone, from those runs
/// handed over one by one, and from a folder of them, under `settings`; each judges every
/// budget alike, and the first is given.
fn alike(
    generated: &Generated,
    runs: usize,
    file: &HistoryPack,
    settings: &AnalysisSettings,
) -> onebudgetspec_core::history::History {
    let mut every = SavedRuns::new();
    for run in &generated.runs[..runs] {
        every.add(run.run.head_sha.clone(), run.clone());
    }
    let mut documents = SavedRuns::new();
    for (name, bytes) in &generated.documents()[..runs] {
        documents.read(name.clone(), bytes);
    }
    let [one, two, three] = [
        analyse(&generated.base, &from_file(file), None, settings),
        analyse(&generated.base, &every, None, settings),
        analyse(&generated.base, &documents, None, settings),
    ];
    for other in [&two, &three] {
        assert_eq!(one.commits, other.commits);
        for (budget, theirs) in one.budgets.iter().zip(&other.budgets) {
            assert_same_judgement(budget, theirs);
            assert_eq!(
                budget
                    .stretches
                    .iter()
                    .map(|s| s.steps.len())
                    .collect::<Vec<_>>(),
                theirs
                    .stretches
                    .iter()
                    .map(|s| s.steps.len())
                    .collect::<Vec<_>>()
            );
        }
    }
    one
}

/// What a reader holding every one of the first `runs` runs one by one gives.
fn every_run(
    generated: &Generated,
    runs: usize,
    settings: &AnalysisSettings,
) -> onebudgetspec_core::history::History {
    let mut every = SavedRuns::new();
    for run in &generated.runs[..runs] {
        every.add(run.run.head_sha.clone(), run.clone());
    }
    analyse_every_run(&generated.base, &every, settings)
}

fn only(history: &onebudgetspec_core::history::History) -> &BudgetHistory {
    assert_eq!(history.budgets.len(), 1);
    &history.budgets[0]
}

fn sha(generated: &Generated, at: usize) -> String {
    generated.commit(at).sha.clone()
}

#[test]
fn a_regression_closed_by_a_change_of_unit_or_command_reads_alike_from_every_run_a_file_or_a_folder()
 {
    // Opened and changed inside the 200 runs; opened before them; both before them.
    for (opens, changes, total) in [(60, 140, 200), (30, 150, 330), (30, 90, 330)] {
        for unit in [true, false] {
            let mut budget = shaped(
                "remeasured",
                total,
                |at| if at < opens { 100.0 } else { 106.0 },
            );
            budget.events.push(if unit {
                Event::Unit {
                    at: changes,
                    unit: "ms".into(),
                    factor: 1000.0,
                }
            } else {
                Event::Command {
                    at: changes,
                    command: vec!["node".into(), "measure-again.js".into()],
                }
            });
            let mut scenario = Scenario::new(51, total);
            scenario.budgets.push(budget);
            let generated = scenario.generate();
            let [file] = files_at(&generated, 25, &[total]).try_into().unwrap();
            let history = alike(&generated, total, &file, &AnalysisSettings::default());
            let truth = every_run(&generated, total, &AnalysisSettings::default());
            let budget = only(&history);
            assert_same_judgement(budget, only(&truth));
            let [before, after] = &budget.stretches[..] else {
                panic!("{:?}", budget.stretches);
            };
            let [closed] = &before.regressions[..] else {
                panic!("{:?}", before.regressions);
            };
            assert_eq!(closed.state, RegressionState::MeasuredDifferently);
            assert_eq!(judged(closed).suspects, vec![sha(&generated, opens)]);
            assert_eq!(
                closed.closed_at,
                Some(generated.commit(changes).committed_at)
            );
            assert_eq!(judged(closed).closed_by, vec![sha(&generated, changes)]);
            let remeasured = after.remeasured.as_ref().unwrap();
            assert_eq!(remeasured.at, generated.commit(changes).committed_at);
            assert_eq!(remeasured.regression.as_ref(), Some(closed));
            assert!(after.regressions.is_empty(), "{:?}", after.regressions);
            assert_eq!(after.budget.unit, if unit { "ms" } else { "s" });
        }
    }
}

#[test]
fn a_regression_opened_more_than_200_runs_ago_stays_open_and_closes_when_a_fix_arrives() {
    let total = 320;
    let mut scenario = Scenario::new(53, total);
    scenario.budgets.push(shaped("old", total, |at| match at {
        40..300 => 106.0,
        _ => 100.0,
    }));
    let generated = scenario.generate();
    let files = files_at(&generated, 20, &[100, 290, total]);
    let settings = AnalysisSettings::default();
    // When it opened, inside the 200 runs.
    let young = alike(&generated, 100, &files[0], &settings);
    let opened = regressions(only(&young)).last().copied().cloned().unwrap();
    assert!(opened.is_open());
    assert_eq!(judged(&opened).suspects, vec![sha(&generated, 40)]);
    // Long after: the same opening, its size what every run gives.
    let old = alike(&generated, 290, &files[1], &settings);
    assert_eq!(old.commits[0], *generated.commit(90));
    assert_same_judgement(only(&old), only(&every_run(&generated, 290, &settings)));
    let still = regressions(only(&old)).last().copied().cloned().unwrap();
    assert!(still.is_open());
    assert_eq!(judged(&still).suspects, judged(&opened).suspects);
    assert_eq!(still.opened_at, opened.opened_at);
    assert!((still.amount - 6.0).abs() < 0.1, "{still:?}");
    // A fix closes it.
    let fixed = alike(&generated, total, &files[2], &settings);
    assert_same_judgement(only(&fixed), only(&every_run(&generated, total, &settings)));
    let closed = regressions(only(&fixed)).last().copied().cloned().unwrap();
    assert_eq!(closed.state, RegressionState::Fixed);
    assert_eq!(judged(&closed).closed_by, vec![sha(&generated, 300)]);
    assert_eq!(closed.opened_at, opened.opened_at);
}

#[test]
fn a_regression_opened_before_the_oldest_run_follows_the_readers_settings() {
    let total = 300;
    let mut scenario = Scenario::new(55, total);
    // Open since 30; accepted by a loosening at 60; open since 30 and fixed at 280.
    scenario.budgets.push(shaped(
        "open",
        total,
        |at| if at < 30 { 100.0 } else { 106.0 },
    ));
    let mut accepted = shaped("accepted", total, |at| if at < 30 { 100.0 } else { 106.0 });
    accepted.threshold = 104.0;
    accepted.events.push(Event::Limit {
        at: 60,
        threshold: 120.0,
    });
    scenario.budgets.push(accepted);
    scenario.budgets.push(shaped("fixed", total, |at| match at {
        30..280 => 106.0,
        _ => 100.0,
    }));
    let generated = scenario.generate();
    let [file] = files_at(&generated, 30, &[total]).try_into().unwrap();
    let defaults = AnalysisSettings::default();
    let first = alike(&generated, total, &file, &defaults);
    let truth = every_run(&generated, total, &defaults);
    for (budget, theirs) in first.budgets.iter().zip(&truth.budgets) {
        assert_same_judgement(budget, theirs);
    }
    let regression = |history: &onebudgetspec_core::history::History, id: &str| {
        regressions(history.budget("budgets.yaml", id).unwrap())
            .last()
            .copied()
            .cloned()
    };
    let open = regression(&first, "open").unwrap();
    assert!(open.is_open() && open.saved_steps.is_none(), "{open:?}");
    let taken = regression(&first, "accepted").unwrap();
    assert_eq!(taken.state, RegressionState::Accepted);
    assert_eq!(judged(&taken).closed_by, vec![sha(&generated, 60)]);
    assert_eq!(judged(&taken).limit, Some((104.0, 120.0)));
    let mended = regression(&first, "fixed").unwrap();
    assert_eq!(mended.state, RegressionState::Fixed);
    assert_eq!(judged(&mended).closed_by, vec![sha(&generated, 280)]);

    // Past its size it is no longer worse; a higher floor shrinks it; each taken back
    // restores the first answer.
    let mut strict = defaults;
    strict.min_noise_ratio = 7.0;
    let history = alike(&generated, total, &file, &strict);
    assert!(regression(&history, "open").is_none_or(|r| !r.is_open()));
    let shown = row(
        &history,
        UNIT,
        "budgets.yaml",
        "open",
        &Window::ending(generated.base.commits[0].committed_at),
    )
    .unwrap();
    assert_ne!(shown.state, BudgetState::Worse);
    let mut floored = defaults;
    floored.noise_floor_percent = 1.5;
    let history = alike(&generated, total, &file, &floored);
    let smaller = regression(&history, "open").unwrap();
    assert!(
        smaller.is_open() && smaller.noise_ratio < open.noise_ratio - 1.0,
        "{smaller:?} {open:?}"
    );
    assert_eq!(smaller.saved_steps, Some(true));
    assert_eq!(judged(&smaller).suspects, judged(&open).suspects);
    let again = alike(&generated, total, &file, &defaults);
    for (budget, before) in again.budgets.iter().zip(&first.budgets) {
        assert_same_judgement(budget, before);
    }
    // Under other settings the loosening still accepts it and the fix still closes it.
    let mut patient = defaults;
    patient.min_measurements_after = 4;
    let history = alike(&generated, total, &file, &patient);
    let taken_too = regression(&history, "accepted").unwrap();
    assert_eq!(judged(&taken_too).closed_by, judged(&taken).closed_by);
    assert_eq!(taken_too.saved_steps, Some(true));
    assert_eq!(
        judged(&regression(&history, "fixed").unwrap()).closed_by,
        judged(&mended).closed_by
    );
    // Only `confidence` finds no step, so it alone leaves the steps the reader's own.
    let mut sure = defaults;
    sure.confidence = 0.99;
    let history = alike(&generated, total, &file, &sure);
    assert_eq!(regression(&history, "open").unwrap().saved_steps, None);
}

/// Levels of `long` commits each from `start`, each `rise` times the one before, `count` of
/// them.
fn rising(start: f64, rise: f64, count: usize, long: usize) -> Vec<f64> {
    let mut levels = Vec::new();
    let mut level = start;
    for _ in 0..count {
        level *= rise;
        levels.extend(std::iter::repeat_n(level, long));
    }
    levels
}

/// Every setting changed in turn.
fn each_setting() -> Vec<AnalysisSettings> {
    let mut all = Vec::new();
    let defaults = AnalysisSettings::default();
    let mut one = defaults;
    one.min_noise_ratio = 4.0;
    all.push(one);
    let mut one = defaults;
    one.noise_floor_percent = 2.0;
    all.push(one);
    let mut one = defaults;
    one.min_measurements = 7;
    all.push(one);
    let mut one = defaults;
    one.min_measurements_after = 4;
    all.push(one);
    let mut one = defaults;
    one.confidence = 0.99;
    all.push(one);
    all
}

#[test]
fn a_regression_keeps_its_opening_however_many_later_steps_make_it_worse() {
    // Sudden: open at 40, 12 more worsening steps, a loosening at 150 that leaves it over,
    // fixed at 440. Small steps: two too small alone, open once together at 80, 12 more
    // worsening steps, fixed at 500.
    let sudden_levels: Vec<f64> = std::iter::repeat_n(100.0, 40)
        .chain(std::iter::repeat_n(106.0, 15))
        .chain(rising(106.0, 1.04, 12, 15))
        .collect();
    let small_levels: Vec<f64> = std::iter::repeat_n(100.0, 40)
        .chain(std::iter::repeat_n(103.6, 6))
        .chain(std::iter::repeat_n(101.9, 34))
        .chain(std::iter::repeat_n(105.6, 6))
        .chain(std::iter::repeat_n(103.9, 34))
        .chain(rising(103.9, 1.04, 12, 15))
        .collect();
    for (name, levels, fix, total, opens) in [
        ("sudden", sudden_levels, 440, 480, 40),
        ("small", small_levels, 500, 540, 80),
    ] {
        let mut budget = shaped(name, total, |at| {
            if at >= fix {
                100.0
            } else {
                levels.get(at).copied().unwrap_or(*levels.last().unwrap())
            }
        });
        budget.threshold = 104.0;
        budget.events.push(Event::Limit {
            at: 150,
            threshold: 110.0,
        });
        let mut scenario = Scenario::new(57, total);
        scenario.budgets.push(budget);
        let generated = scenario.generate();
        let before_fix = fix - 5;
        let files = files_at(&generated, 15, &[before_fix, total]);
        let defaults = AnalysisSettings::default();
        let history = alike(&generated, before_fix, &files[0], &defaults);
        // The opening and the first later step are older than the 200 runs.
        assert!(history.commits[0].committed_at > generated.commit(opens + 30).committed_at);
        let truth = every_run(&generated, before_fix, &defaults);
        assert_same_judgement(only(&history), only(&truth));
        let open = regressions(only(&history))
            .last()
            .copied()
            .cloned()
            .unwrap();
        assert!(open.is_open(), "{name} {open:?}");
        assert!((open.normal.mean - 100.0).abs() < 0.2, "{name} {open:?}");
        if name == "sudden" {
            assert!(!open.gradual);
            assert_eq!(judged(&open).suspects, vec![sha(&generated, 40)]);
        } else {
            assert!(open.gradual);
            let span = judged(&open).span.unwrap();
            assert_eq!(span.0, sha(&generated, 40));
        }
        assert!(files[0].carried("budgets.yaml", name).unwrap().steps <= 13);
        // Each setting gives one answer from the file, every run and a folder alike.
        for settings in each_setting() {
            let changed = alike(&generated, before_fix, &files[0], &settings);
            let theirs = regressions(only(&changed))
                .last()
                .copied()
                .cloned()
                .unwrap();
            assert!(theirs.is_open(), "{name} {settings:?} {theirs:?}");
        }
        let again = alike(&generated, before_fix, &files[0], &defaults);
        assert_same_judgement(only(&again), only(&history));
        // One fix closes it, the opening unchanged, also from a file built 40 runs later.
        let fixed = alike(&generated, total, &files[1], &defaults);
        assert_same_judgement(only(&fixed), only(&every_run(&generated, total, &defaults)));
        let closed = regressions(only(&fixed)).last().copied().cloned().unwrap();
        assert_eq!(closed.state, RegressionState::Fixed, "{name}");
        assert_eq!(judged(&closed).closed_by, vec![sha(&generated, fix)]);
        assert_eq!(closed.opened_at, open.opened_at);
        assert_eq!(judged(&closed).suspects, judged(&open).suspects);
    }
}

/// That two readers give a budget's newest stretch the same regressions and baseline: what a
/// history judges by when a compact one no longer holds its older steps and stretches whole.
fn assert_same_newest(left: &BudgetHistory, right: &BudgetHistory) {
    let newest = |budget: &BudgetHistory| {
        let mut only = budget.clone();
        only.stretches = only.stretches.split_off(only.stretches.len() - 1);
        only
    };
    assert_same_judgement(&newest(left), &newest(right));
}

/// What a budget's carried history in `file` holds, held to its bounds: at most 13 steps and
/// 10 limit changes beside the loosest and those its steps name, the rest counted, given the
/// limit changes and changes of what is measured there were before the oldest run held.
fn assert_bounded(file: &HistoryPack, id: &str, limits_before: usize, remeasured_before: usize) {
    let counts = file.carried("budgets.yaml", id).unwrap();
    assert!(counts.steps <= 13 && counts.limits <= 10, "{counts:?}");
    let kept = counts.limits + usize::from(counts.loosest) + counts.accepted;
    assert_eq!(
        counts.left_out.limits as usize,
        limits_before - kept,
        "{counts:?}"
    );
    assert_eq!(
        counts.left_out.remeasured as usize,
        remeasured_before - counts.remeasured,
        "{counts:?}"
    );
}

/// How many of `events` are at a commit before `before`.
fn before(events: &[Event], before: usize) -> usize {
    events
        .iter()
        .filter(|event| match event {
            Event::Limit { at, .. } | Event::Unit { at, .. } => *at < before,
            _ => false,
        })
        .count()
}

#[test]
fn thirty_loosenings_that_never_hold_an_open_regression_leave_it_open_until_one_does() {
    // Of a budget whose larger values are worse, and of one whose smaller are, each figure
    // and limit mirrored about 100.
    for direction in [Direction::Max, Direction::Min] {
        let at = |value: f64| match direction {
            Direction::Max => value,
            Direction::Min => 200.0 - value,
        };
        assert_loosenings(direction, &at);
    }
}

fn assert_loosenings(direction: Direction, at: &dyn Fn(f64) -> f64) {
    let defaults = AnalysisSettings::default();
    // 30 loosenings after it opened, the loosest the first, none holding its level, then one
    // that does.
    let mut loosened = shaped("loosened", 340, |commit| {
        at(if commit < 40 { 100.0 } else { 130.0 })
    });
    loosened.direction = direction;
    loosened.threshold = at(120.0);
    loosened.events.push(Event::Limit {
        at: 50,
        threshold: at(128.0),
    });
    for turn in 0..29 {
        loosened.events.push(Event::Limit {
            at: 53 + 6 * turn,
            threshold: at(110.0),
        });
        loosened.events.push(Event::Limit {
            at: 56 + 6 * turn,
            threshold: at(111.0 + 0.1 * real(turn)),
        });
    }
    loosened.events.push(Event::Limit {
        at: 320,
        threshold: at(110.0),
    });
    loosened.events.push(Event::Limit {
        at: 325,
        threshold: at(140.0),
    });
    let mut scenario = Scenario::new(61, 340);
    scenario.budgets.push(loosened.clone());
    let generated = scenario.generate();
    let files = files_at(&generated, 20, &[310, 340]);
    let history = alike(&generated, 310, &files[0], &defaults);
    assert_same_newest(only(&history), only(&every_run(&generated, 310, &defaults)));
    let open = regressions(only(&history))
        .last()
        .copied()
        .cloned()
        .unwrap();
    assert!(open.is_open(), "{direction:?} {open:?}");
    assert_eq!(judged(&open).suspects, vec![sha(&generated, 40)]);
    assert!(
        files[0]
            .carried("budgets.yaml", "loosened")
            .unwrap()
            .loosest
    );
    assert_bounded(&files[0], "loosened", before(&loosened.events, 110), 0);
    let history = alike(&generated, 340, &files[1], &defaults);
    assert_same_newest(only(&history), only(&every_run(&generated, 340, &defaults)));
    let taken = regressions(only(&history))
        .last()
        .copied()
        .cloned()
        .unwrap();
    assert_eq!(taken.state, RegressionState::Accepted, "{direction:?}");
    assert_eq!(judged(&taken).closed_by, vec![sha(&generated, 325)]);
    assert_eq!(judged(&taken).limit, Some((at(110.0), at(140.0))));
    assert_eq!(taken.opened_at, open.opened_at);
}

#[test]
fn thirty_limit_changes_after_the_loosening_that_accepted_a_regression_leave_it_accepted() {
    let defaults = AnalysisSettings::default();
    // Accepted by a loosening, then 30 limit changes inside the same step.
    let mut accepted = shaped("accepted", 330, |at| if at < 40 { 100.0 } else { 130.0 });
    accepted.threshold = 120.0;
    accepted.events.push(Event::Limit {
        at: 50,
        threshold: 140.0,
    });
    for turn in 0..30 {
        let threshold = if turn % 2 == 0 { 145.0 } else { 150.0 };
        accepted.events.push(Event::Limit {
            at: 53 + 3 * turn,
            threshold,
        });
    }
    let mut scenario = Scenario::new(63, 330);
    scenario.budgets.push(accepted.clone());
    let generated = scenario.generate();
    let [file] = files_at(&generated, 20, &[330]).try_into().unwrap();
    let history = alike(&generated, 330, &file, &defaults);
    assert_same_newest(only(&history), only(&every_run(&generated, 330, &defaults)));
    let taken = regressions(only(&history))
        .last()
        .copied()
        .cloned()
        .unwrap();
    assert_eq!(taken.state, RegressionState::Accepted);
    assert_eq!(judged(&taken).closed_by, vec![sha(&generated, 50)]);
    assert_eq!(judged(&taken).limit, Some((120.0, 140.0)));
    assert_bounded(&file, "accepted", before(&accepted.events, 130), 0);
}

#[test]
fn a_loosening_among_steps_no_longer_held_before_an_opening_accepts_nothing() {
    let defaults = AnalysisSettings::default();
    // Opened only after steps no longer held, with a loosening among them that came before
    // the opening and so accepts nothing.
    let gap_levels: Vec<f64> = std::iter::repeat_n(100.0, 20)
        .chain((0..30).map(|at| 100.0 - 2.6 * real(at) / 30.0))
        .chain(std::iter::repeat_n(97.4, 20))
        .chain(std::iter::repeat_n(100.6, 15))
        .chain(std::iter::repeat_n(97.4, 15))
        .chain(std::iter::repeat_n(100.6, 15))
        .chain(std::iter::repeat_n(104.2, 15))
        .chain(rising(104.2, 1.04, 11, 15))
        .collect();
    let mut gapped = shaped("gapped", 495, |at| {
        gap_levels
            .get(at)
            .copied()
            .unwrap_or(*gap_levels.last().unwrap())
    });
    gapped.threshold = 103.0;
    gapped.events.push(Event::Limit {
        at: 92,
        threshold: 105.0,
    });
    let mut scenario = Scenario::new(65, 495);
    scenario.budgets.push(gapped.clone());
    let generated = scenario.generate();
    let [file] = files_at(&generated, 20, &[495]).try_into().unwrap();
    let history = alike(&generated, 495, &file, &defaults);
    assert_same_newest(only(&history), only(&every_run(&generated, 495, &defaults)));
    let open = regressions(only(&history))
        .last()
        .copied()
        .cloned()
        .unwrap();
    assert!(open.is_open(), "{open:?}");
    assert_eq!(judged(&open).suspects, vec![sha(&generated, 115)]);
    let counts = file.carried("budgets.yaml", "gapped").unwrap();
    assert_eq!(counts.steps, 13);
    assert!(counts.left_out.steps >= 3, "{counts:?}");
    assert_bounded(&file, "gapped", before(&gapped.events, 295), 0);
}

#[test]
fn thirty_changes_of_unit_are_counted_and_the_newest_stretch_judged_alike() {
    let defaults = AnalysisSettings::default();
    // The unit changes 30 times.
    let mut changing = shaped("changing", 330, |at| if at < 20 { 100.0 } else { 106.0 });
    for turn in 0..30 {
        changing.events.push(if turn % 2 == 0 {
            Event::Unit {
                at: 40 + 8 * turn,
                unit: "ms".into(),
                factor: 1000.0,
            }
        } else {
            Event::Unit {
                at: 40 + 8 * turn,
                unit: "s".into(),
                factor: 1.0,
            }
        });
    }
    let mut scenario = Scenario::new(67, 330);
    scenario.budgets.push(changing.clone());
    let generated = scenario.generate();
    let [file] = files_at(&generated, 20, &[330]).try_into().unwrap();
    let history = alike(&generated, 330, &file, &defaults);
    let truth = every_run(&generated, 330, &defaults);
    assert_same_newest(only(&history), only(&truth));
    assert_eq!(
        only(&history)
            .newest()
            .unwrap()
            .remeasured
            .as_ref()
            .unwrap()
            .at,
        generated.commit(272).committed_at
    );
    assert_bounded(&file, "changing", 0, before(&changing.events, 130));
}

/// A history whose compact file states every member a file can: errors, samples, times of
/// measurement, links, an unavailable budget, accepted and loosest limits, a change of unit,
/// a gradual move and steps no longer held; and that file.
fn every_member() -> (Generated, HistoryPack) {
    let total = 465;
    let mut scenario = Scenario::new(71, total);
    let mut stairs = stair_budget("stairs", total);
    stairs.samples = 2;
    stairs.link = true;
    stairs.failures = 0.05;
    stairs.replays = Some(Replays::new(0.2, ReplayTimes::MeasuredAt));
    let mut taken = shaped("taken", total, |at| if at < 40 { 100.0 } else { 130.0 });
    taken.threshold = 120.0;
    taken.events.push(Event::Limit {
        at: 50,
        threshold: 128.0,
    });
    taken.events.push(Event::Limit {
        at: 80,
        threshold: 140.0,
    });
    let mut loose = shaped("loose", total, |at| if at < 40 { 100.0 } else { 130.0 });
    loose.threshold = 120.0;
    loose.events.push(Event::Limit {
        at: 50,
        threshold: 125.0,
    });
    let mut moved = shaped("moved", total, |at| if at < 20 { 100.0 } else { 106.0 });
    moved.events.push(Event::Unit {
        at: 60,
        unit: "ms".into(),
        factor: 1000.0,
    });
    let creeping = shaped("creeping", total, |at| match at {
        0..30 => 100.0,
        30..70 => 100.0 + 6.0 * real(at - 30) / 40.0,
        _ => 106.0,
    });
    scenario
        .budgets
        .extend([stairs, taken, loose, moved, creeping]);
    let mut generated = scenario.generate();
    // One run could not measure one budget.
    let last = generated.runs.len() - 3;
    let run = &mut generated.runs[last].run;
    run.results.results.retain(|result| result.id != "loose");
    run.unavailable
        .push(onebudgetspec_core::comparison::UnavailableBudget {
            file: "budgets.yaml".into(),
            id: "loose".into(),
            reason: "the runner was busy".into(),
        });
    let [file] = files_at(&generated, 40, &[generated.runs.len()])
        .try_into()
        .unwrap();
    (generated, file)
}

fn pack_schema() -> jsonschema::Validator {
    let bundle = onebudgetspec_core::schema_bundle();
    jsonschema::validator_for(&bundle["roots"]["history-pack"]).unwrap()
}

#[test]
fn every_file_written_matches_the_history_pack_schema() {
    let (generated, file) = every_member();
    let validator = pack_schema();
    let written = serde_json::to_value(&file).unwrap();
    let errors: Vec<String> = validator
        .iter_errors(&written)
        .map(|e| e.to_string())
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    // Every member a file can state is stated somewhere in this one.
    let text = written.to_string();
    for member in [
        "\"error\"",
        "\"samples\"",
        "\"measured_at\"",
        "\"link\"",
        "\"loosest\"",
        "\"left_out\"",
        "\"unavailable\":[[",
    ] {
        assert!(text.contains(member), "{member}");
    }
    let steps = |value: &serde_json::Value| -> Vec<serde_json::Value> {
        value["carried"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|item| item["steps"].as_array().unwrap().clone())
            .collect()
    };
    let all = steps(&written);
    assert!(all.iter().any(|step| step.as_array().unwrap().len() == 12));
    assert!(all.iter().any(|step| !step[9].is_null()));
    // A gradual move's span, and a move across a step no longer held.
    let into: Vec<&serde_json::Value> = all
        .iter()
        .filter_map(|step| step.get(10))
        .filter(|m| !m.is_null())
        .collect();
    assert!(
        into.iter()
            .any(|into| into.get(3).is_some_and(|span| !span.is_null()))
    );
    assert!(
        into.iter()
            .any(|into| into.get(5) == Some(&serde_json::Value::Bool(true)))
    );
    assert!(
        !written["carried"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["remeasured"].as_array().unwrap().is_empty())
    );
    let small = within(&generated, size_of(&file) / 3).history;
    let written_small = serde_json::to_value(&small).unwrap();
    assert!(written_small.get("dropped").is_some());
    assert!(validator.is_valid(&written_small));
}

#[test]
fn a_file_without_line_still_loads_and_a_malformed_one_is_refused_by_schema_and_reader() {
    let (generated, file) = every_member();
    let validator = pack_schema();
    let written = serde_json::to_value(&file).unwrap();
    // A file written before steps stated `line` loads and judges as it did without it.
    let mut older = written.clone();
    for item in older["carried"].as_array_mut().unwrap() {
        for step in item["steps"].as_array_mut().unwrap() {
            step.as_array_mut().unwrap().truncate(11);
        }
    }
    assert!(validator.is_valid(&older));
    let read: HistoryPack = serde_json::from_value(older).unwrap();
    assert_eq!(read.runs(), file.runs());
    // And is judged, a line through a step it carries fitted to the measurements it holds
    // one by one alone.
    let defaults = AnalysisSettings::default();
    let [without, with] =
        [&read, &file].map(|file| analyse(&generated.base, &from_file(file), None, &defaults));
    assert!(without.rejected.is_empty(), "{:?}", without.rejected);
    assert_eq!(without.commits, with.commits);
    let window = Window::ending(generated.base.commits[0].committed_at);
    for budget in &with.budgets {
        let (file, id) = (&budget.file, &budget.id);
        let state = |history| row(history, UNIT, file, id, &window).map(|row| row.state);
        assert!(state(&without).is_some(), "{id}");
        assert_eq!(state(&without), state(&with), "{id}");
    }

    // A result with a member too many is refused by the schema and by the reader alike.
    let mut wrong = written.clone();
    wrong["runs"][0]["results"][0]
        .as_array_mut()
        .unwrap()
        .extend([serde_json::json!({}), serde_json::json!(1)]);
    assert!(!validator.is_valid(&wrong));
    assert!(serde_json::from_value::<HistoryPack>(wrong).is_err());
    // So is an index past its table.
    let mut wrong = written;
    wrong["runs"][0]["catalog"] = serde_json::json!(99);
    assert!(serde_json::from_value::<HistoryPack>(wrong).is_err());
}

#[test]
fn a_reader_rebuilds_exactly_what_a_carried_move_leaves_out() {
    // Shifts, a gradual move and a run of unmeasured commits before a shift, all carried.
    let total = 465;
    let mut scenario = Scenario::new(73, total);
    scenario.budgets.push(stair_budget("stairs", total));
    scenario
        .budgets
        .push(shaped("creeping", total, |at| match at {
            0..30 => 100.0,
            30..70 => 100.0 + 6.0 * real(at - 30) / 40.0,
            _ => 106.0,
        }));
    scenario.budgets.push(shaped("unmeasured", total, |at| {
        if at < 80 { 100.0 } else { 106.0 }
    }));
    scenario.unmeasured.extend(70..80);
    let generated = scenario.generate();
    let [file] = files_at(&generated, 25, &[generated.runs.len()])
        .try_into()
        .unwrap();
    let written = serde_json::to_value(&file).unwrap();
    let moves: Vec<serde_json::Value> = written["carried"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|item| item["steps"].as_array().unwrap().clone())
        .filter_map(|step| step.get(10).cloned())
        .collect();
    // A move leaves out when it began where the first commit it names says so.
    assert!(
        moves
            .iter()
            .any(|into| into.get(2).is_none_or(serde_json::Value::is_null))
    );
    let history = analyse(
        &generated.base,
        &from_file(&file),
        None,
        &AnalysisSettings::default(),
    );
    let truth = every_run(
        &generated,
        generated.runs.len(),
        &AnalysisSettings::default(),
    );
    let mut compared = 0;
    for (budget, theirs) in history.budgets.iter().zip(&truth.budgets) {
        let (ours, theirs) = (budget.newest().unwrap(), theirs.newest().unwrap());
        for change in &ours.changes {
            let first = ours.steps[change.step].first.clone();
            let same_step = theirs
                .changes
                .iter()
                .find(|other| theirs.steps[other.step].first == first);
            let other = same_step.unwrap_or_else(|| panic!("{change:?}"));
            assert_eq!(change.begins, other.begins, "{change:?} {other:?}");
            assert_eq!(change.suspects, other.suspects);
            assert_eq!(change.change.began_at, other.change.began_at);
            assert_eq!(change.change.kind, other.change.kind);
            compared += 1;
        }
    }
    assert!(compared >= 10, "{compared}");
}

/// Three budgets over 30 commits, packed whole.
fn thirty() -> Generated {
    let mut scenario = Scenario::new(5, 30);
    scenario.budgets.extend([
        stair_budget("a", 30),
        shaped("b", 30, |_| 100.0),
        shaped("c", 30, |at| if at < 15 { 100.0 } else { 110.0 }),
    ]);
    scenario.generate()
}

/// A change that makes a run one `pack_append` refuses.
type Spoil = fn(&mut MeasuredRun);

#[test]
fn a_run_not_valid_or_not_of_this_branch_is_refused_and_nothing_is_packed() {
    let generated = thirty();
    let commits = oldest_first(&generated);
    let first = pack_append(None, &generated.runs[..5], &commits).unwrap();
    let spoils: [(Spoil, &str); 7] = [
        (|run| run.run.attempt = 0, "is not valid: "),
        (
            |run| run.run.repository = "other/repo".into(),
            "states the repository other/repo, not owner/repo",
        ),
        (
            |run| run.run.base_ref = "release".into(),
            "states the base branch release, not main",
        ),
        (
            |run| run.run.head_sha = "f".repeat(40),
            "is of a commit the base branch's commits do not list",
        ),
        (
            |run| {
                let mut analysis = onebudgetspec_core::measured::SavedAnalysis::default();
                analysis.confidence = Some(2.0);
                run.analysis = Some(analysis);
            },
            "is not valid: analysis.confidence ",
        ),
        (
            |run| {
                let result = run.run.results.results[0].clone();
                let mut extras = onebudgetspec_core::measured::Extras::default();
                extras.samples = vec![1.0, f64::NAN];
                run.set_extras(&result.file, &result.id, extras);
            },
            "states a sample of a that is not finite",
        ),
        (
            |run| {
                let result = &mut run.run.results.results[0];
                result.started_at -= chrono::Duration::days(300 * 366);
            },
            "holds a time too far from its completion",
        ),
    ];
    for (spoil, said) in spoils {
        let mut runs = generated.runs[5..10].to_vec();
        spoil(&mut runs[3]);
        // Among new runs, and appended to a file before.
        let alone = pack_append(
            None,
            &[generated.runs[5].clone(), runs[3].clone()],
            &commits,
        );
        let appended = pack_append(Some(&first.history), &runs, &commits);
        for refused in [alone, appended] {
            let error = refused.err().unwrap_or_else(|| panic!("{said}"));
            assert!(error.reason.starts_with("the run of "), "{error}");
            assert!(error.to_string().contains(said), "{error}");
        }
    }
    // A branch listing a commit twice is refused.
    let mut twice = commits.clone();
    twice.insert(3, commits[2].clone());
    let error = pack_append(None, &generated.runs[..5], &twice).unwrap_err();
    assert_eq!(
        error.reason,
        format!("the base branch's commits list {} twice", commits[2].sha)
    );
    // No run and no file before would leave a file of no repository.
    let error = pack_append(None, &[], &commits).unwrap_err();
    assert_eq!(
        error.reason,
        "there is no run to pack and no file before it"
    );
    // No run with a file before leaves it as it was.
    let again = pack_append(Some(&first.history), &[], &commits).unwrap();
    assert_eq!(again.history, first.history);
    assert!(again.notes.is_empty());
}

#[test]
fn a_commit_keeps_its_highest_attempt_then_latest_completion_then_highest_run_id() {
    let generated = thirty();
    let commits = oldest_first(&generated);
    let run = generated.runs[10].clone();
    let sha = run.run.head_sha.clone();
    let variant = |tag: &str, attempt: u32, later: bool, run_id: &str| {
        let mut variant = run.clone();
        variant.run.attempt = attempt;
        variant.run.run_id = run_id.to_owned();
        variant.run.run_url = format!("{}/{tag}", run.run.run_url);
        if later {
            let done: DateTime<Utc> = run.run.completed_at.parse().unwrap();
            variant.run.completed_at = (done + chrono::Duration::minutes(1)).to_rfc3339();
        }
        variant
    };
    let retried = variant("retried", 2, false, "100");
    let later = variant("later", 1, true, "100");
    let higher = variant("higher", 1, false, "101");
    let first = variant("first", 1, false, "100");
    for (runs, kept) in [
        ([later.clone(), retried.clone()], "retried"),
        ([retried, later.clone()], "retried"),
        ([higher.clone(), later.clone()], "later"),
        ([later, higher.clone()], "later"),
        ([first.clone(), higher.clone()], "higher"),
        ([higher, first], "higher"),
    ] {
        // Handed together, and one appended to a file holding the other.
        let together = pack_append(None, &runs, &commits).unwrap().history;
        let held = pack_append(None, &runs[..1], &commits).unwrap().history;
        let appended = pack_append(Some(&held), &runs[1..], &commits)
            .unwrap()
            .history;
        for file in [together, appended] {
            let read = file.runs();
            assert_eq!(read.len(), 1);
            assert_eq!(read[0].run.head_sha, sha);
            assert!(
                read[0].run.run_url.ends_with(kept),
                "{}",
                read[0].run.run_url
            );
        }
    }
}

#[test]
fn a_limit_below_the_newest_run_alone_gives_the_smallest_file_whole_and_says_so() {
    let generated = stage_history();
    let packed = within(&generated, 1);
    let file = reread(&packed.history);
    assert_eq!(file, packed.history);
    // The newest run alone, whole; every older run, link and carried history counted.
    assert_eq!(file.len(), 1);
    let newest = generated.runs.last().unwrap();
    assert_eq!(file.run(0).unwrap(), as_kept(newest));
    let dropped = file.dropped().unwrap();
    assert_eq!(dropped.runs as usize, generated.runs.len() - 1);
    assert_eq!(dropped.budgets as usize, 4);
    for said in [
        "the earlier history of 2 budgets that are not worse",
        "the earlier history of 2 budgets that are still worse",
    ] {
        assert!(
            packed.notes.iter().any(|note| note.ends_with(said)),
            "{:?}",
            packed.notes
        );
    }
    for id in ["calm-a", "calm-b", "open-small", "open-large"] {
        assert!(emptied(&file, id), "{id}");
    }
    // Read alone, it judges the newest run.
    let history = analyse(
        &generated.base,
        &from_file(&file),
        None,
        &AnalysisSettings::default(),
    );
    assert!(history.rejected.is_empty(), "{:?}", history.rejected);
    assert_eq!(history.commits.len(), 1);
}

#[test]
fn a_compact_file_larger_than_a_reader_reads_is_left_out_whole_and_named() {
    let generated = stage_history();
    let file = packed(&generated, 25);
    let written = serde_json::to_vec(&file).unwrap();
    let read = |bytes: &[u8]| {
        let mut saved = SavedRuns::new();
        saved.read(PACK_FILE, bytes);
        analyse(&generated.base, &saved, None, &AnalysisSettings::default())
    };
    // At the limit it is read; one byte past it, though still valid JSON, it is not.
    let mut at = written.clone();
    at.resize(PACK_LIMIT_BYTES, b' ');
    let whole = read(&at);
    assert!(whole.rejected.is_empty(), "{:?}", whole.rejected);
    assert_eq!(whole.commits.len(), file.len());
    let mut past = at;
    past.push(b' ');
    let refused = read(&past);
    assert!(refused.commits.is_empty());
    assert_eq!(refused.rejected.len(), 1);
    assert_eq!(refused.rejected[0].name, PACK_FILE);
    assert_eq!(
        refused.rejected[0].reason,
        format!(
            "compact history of {} bytes is larger than the {PACK_LIMIT_BYTES} a reader reads",
            PACK_LIMIT_BYTES + 1
        )
    );
}

/// `file` written, changed by `spoil`, and read: refused by the reader, and named with its
/// reason when a folder holds it.
fn assert_refused(file: &HistoryPack, spoil: impl Fn(&mut serde_json::Value), what: &str) {
    let mut written = serde_json::to_value(file).unwrap();
    spoil(&mut written);
    assert!(
        serde_json::from_value::<HistoryPack>(written.clone()).is_err(),
        "{what} was read"
    );
    let mut saved = SavedRuns::new();
    saved.read(PACK_FILE, &serde_json::to_vec(&written).unwrap());
    let base = onebudgetspec_core::history::Base::new(UNIT, "main", Vec::new());
    let history = analyse(&base, &saved, None, &AnalysisSettings::default());
    assert_eq!(history.rejected.len(), 1, "{what}");
    assert_eq!(history.rejected[0].name, PACK_FILE);
    assert!(
        history.rejected[0]
            .reason
            .starts_with("invalid compact history: "),
        "{what}: {}",
        history.rejected[0].reason
    );
}

/// The first carried item for which `pick` gives something, and that.
fn carried_where<T>(
    written: &serde_json::Value,
    pick: impl Fn(&serde_json::Value) -> Option<T>,
) -> (usize, T) {
    written["carried"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .find_map(|(index, item)| pick(item).map(|found| (index, found)))
        .unwrap()
}

#[test]
fn a_compact_file_with_a_malformed_carried_history_is_refused_whole() {
    let (_, file) = every_member();
    let written = serde_json::to_value(&file).unwrap();
    // A step whose move names commits, and an item with two steps and one with a change
    // of measurement.
    let (moved, step) = carried_where(&written, |item| {
        item["steps"].as_array().unwrap().iter().position(|step| {
            step.get(10)
                .is_some_and(|into| into[1].as_array().is_some_and(|c| !c.is_empty()))
        })
    });
    let (stepped, ()) = carried_where(&written, |item| {
        (item["steps"].as_array().unwrap().len() >= 2).then_some(())
    });
    let (remeasured, ()) = carried_where(&written, |item| {
        (!item["remeasured"].as_array().unwrap().is_empty()).then_some(())
    });
    let other = written["carried"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["budget"].clone())
        .find(|budget| *budget != written["carried"][remeasured]["budget"])
        .unwrap();
    assert_refused(
        &file,
        |w| w["carried"][stepped]["steps"][0][8] = (-1.0).into(),
        "a negative limit",
    );
    assert_refused(
        &file,
        |w| w["carried"][stepped]["steps"][0][5] = (-1.0).into(),
        "a negative deviation",
    );
    assert_refused(
        &file,
        |w| {
            let steps = w["carried"][stepped]["steps"].as_array_mut().unwrap();
            steps.swap(0, 1);
        },
        "steps out of order",
    );
    assert_refused(
        &file,
        |w| {
            let into = &mut w["carried"][moved]["steps"][step][10];
            let first = into[1][0].clone();
            into[0] = 2.into();
            into[1] = serde_json::json!([first, first]);
        },
        "a commit suspected twice",
    );
    assert_refused(
        &file,
        |w| {
            let into = &mut w["carried"][moved]["steps"][step][10];
            into[0] = 0.into();
        },
        "fewer suspected than named",
    );
    assert_refused(
        &file,
        |w| {
            let into = w["carried"][moved]["steps"][step][10]
                .as_array_mut()
                .unwrap();
            into.resize(7, serde_json::Value::Null);
            into[5] = serde_json::Value::Null;
            into[6] = 1.5.into();
        },
        "a claimed shift with no gap",
    );
    assert_refused(
        &file,
        |w| w["carried"][remeasured]["remeasured"][0][0] = other.clone(),
        "a change of measurement from another budget",
    );
    assert_refused(
        &file,
        |w| w["budgets"][0]["threshold"] = (-5.0).into(),
        "a listed budget with a negative limit",
    );
}

/// A change to a written compact file that the reader must refuse.
type FileSpoil = Box<dyn Fn(&mut serde_json::Value)>;

/// Changes to a written compact file outside its carried histories that the reader must
/// refuse.
fn outside_carried() -> Vec<(&'static str, FileSpoil)> {
    vec![
        (
            "another schema version",
            Box::new(|w| w["schema_version"] = 2.into()),
        ),
        ("no repository", Box::new(|w| w["repository"] = " ".into())),
        (
            "runs out of order",
            Box::new(|w| w["runs"].as_array_mut().unwrap().swap(0, 1)),
        ),
        (
            "a commit listed twice",
            Box::new(|w| w["commits"][1] = w["commits"][0].clone()),
        ),
        (
            "a result of no budget",
            Box::new(|w| w["runs"][0]["results"][0][0] = 99_999.into()),
        ),
        (
            "a result of a negative length",
            Box::new(|w| w["runs"][0]["results"][0][3] = (-1).into()),
        ),
        (
            "a result naming no reason",
            Box::new(|w| {
                let result = w["runs"][0]["results"][0].as_array_mut().unwrap();
                result[1] = serde_json::Value::Null;
                result.resize(5, serde_json::Value::Null);
                result[4] = serde_json::json!({"error": 99_999});
            }),
        ),
        (
            "a result with both a value and a reason",
            Box::new(|w| {
                let result = w["runs"][0]["results"][0].as_array_mut().unwrap();
                result[1] = 1.5.into();
                result.resize(5, serde_json::Value::Null);
                result[4] = serde_json::json!({"error": 0});
            }),
        ),
        (
            "more runs than a file holds",
            Box::new(|w| {
                let runs = w["runs"].as_array_mut().unwrap();
                let first = runs[0].clone();
                runs.resize(201, first);
            }),
        ),
        (
            "a catalog naming no budget",
            Box::new(|w| w["catalogs"][0][0] = 99_999.into()),
        ),
        (
            "a budget unavailable for no reason listed",
            Box::new(|w| w["runs"][0]["unavailable"] = serde_json::json!([[0, 99_999]])),
        ),
        (
            "a result naming no link",
            Box::new(|w| {
                let result = w["runs"][0]["results"][0].as_array_mut().unwrap();
                result.resize(5, serde_json::Value::Null);
                result[4] = serde_json::json!({"link": 99_999});
            }),
        ),
        (
            "a figure written as text",
            Box::new(|w| w["runs"][0]["results"][0][1] = "100.5".into()),
        ),
        (
            "a result missing a member",
            Box::new(|w| {
                w["runs"][0]["results"][0]
                    .as_array_mut()
                    .unwrap()
                    .truncate(3);
            }),
        ),
    ]
}

#[test]
fn a_compact_file_malformed_in_any_other_way_is_refused_whole() {
    let (_, file) = every_member();
    let written = serde_json::to_value(&file).unwrap();
    let (stepped, ()) = carried_where(&written, |item| {
        (item["steps"].as_array().unwrap().len() >= 2).then_some(())
    });
    let (remeasured, ()) = carried_where(&written, |item| {
        (!item["remeasured"].as_array().unwrap().is_empty()).then_some(())
    });
    let earlier = written["earlier"].as_array().unwrap().len();
    let (spanned, span_step) = carried_where(&written, |item| {
        item["steps"].as_array().unwrap().iter().position(|step| {
            step.get(10)
                .is_some_and(|into| into.get(3).is_some_and(|span| !span.is_null()))
        })
    });
    let spoils: Vec<(&str, FileSpoil)> = vec![
        (
            "a carried history of no budget",
            Box::new(|w| w["carried"][0]["budget"] = 99_999.into()),
        ),
        (
            "a budget carried twice",
            Box::new(|w| {
                let first = w["carried"][0].clone();
                w["carried"].as_array_mut().unwrap().push(first);
            }),
        ),
        (
            "a change of measurement at no commit",
            Box::new(move |w| w["carried"][remeasured]["remeasured"][0][2] = earlier.into()),
        ),
        (
            "a change of measurement that changes nothing measured",
            Box::new(move |w| {
                let change = &mut w["carried"][remeasured]["remeasured"][0];
                change[1] = change[0].clone();
            }),
        ),
        (
            "a step of no measurement",
            Box::new(move |w| w["carried"][stepped]["steps"][0][6] = 0.into()),
        ),
        (
            "a step whose line has a negative deviation",
            Box::new(move |w| {
                w["carried"][stepped]["steps"][0][7] = serde_json::json!([1.0, -1.0]);
            }),
        ),
        (
            "a gradual move ending past the held commits",
            Box::new(move |w| {
                w["carried"][spanned]["steps"][span_step][10][3][1] = 1_000_000.into();
            }),
        ),
    ];
    for (what, spoil) in outside_carried()
        .into_iter()
        .chain(spoils)
        .chain(in_carried(&written))
    {
        assert_refused(&file, spoil, what);
    }
    // A figure past the largest finite number is refused, which only its text can state.
    let mut text = serde_json::to_value(&file).unwrap();
    text["runs"][0]["results"][0][1] = 123_456.789.into();
    let text = serde_json::to_string(&text)
        .unwrap()
        .replacen("123456.789", "1e400", 1);
    assert!(serde_json::from_str::<HistoryPack>(&text).is_err());
    let mut saved = SavedRuns::new();
    saved.read(PACK_FILE, text.as_bytes());
    let base = Base::new(UNIT, "main", Vec::new());
    let history = analyse(&base, &saved, None, &AnalysisSettings::default());
    assert!(
        history.rejected[0]
            .reason
            .contains("expected a finite number"),
        "{:?}",
        history.rejected
    );
}

/// Changes to a written compact file's carried histories, at the places `written` has what
/// each needs, that the reader must refuse.
fn in_carried(written: &serde_json::Value) -> Vec<(&'static str, FileSpoil)> {
    let (limited, ()) = carried_where(written, |item| {
        (item["limits"].as_array().unwrap().len() >= 2).then_some(())
    });
    let (moved, step) = carried_where(written, |item| {
        item["steps"].as_array().unwrap().iter().position(|step| {
            step.get(10)
                .is_some_and(|into| into[1].as_array().is_some_and(|c| !c.is_empty()))
        })
    });
    let (stepped, ()) = carried_where(written, |item| {
        (item["steps"].as_array().unwrap().len() >= 2).then_some(())
    });
    let earlier = written["earlier"].as_array().unwrap().len();
    vec![
        (
            "limit changes out of order",
            Box::new(move |w| {
                w["carried"][limited]["limits"]
                    .as_array_mut()
                    .unwrap()
                    .swap(0, 1);
            }),
        ),
        (
            "a change to a negative limit",
            Box::new(move |w| w["carried"][limited]["limits"][0][1] = (-1.0).into()),
        ),
        (
            "more than 20 commits suspected",
            Box::new(move |w| {
                let commits: Vec<usize> = (0..21.min(earlier)).collect();
                let into = &mut w["carried"][moved]["steps"][step][10];
                into[0] = 1000.into();
                into[1] = serde_json::json!(commits);
                if earlier < 21 {
                    into[1] = serde_json::json!(vec![0; 21]);
                }
            }),
        ),
        (
            "a step that ends before it begins",
            Box::new(move |w| {
                let step = &mut w["carried"][stepped]["steps"][1];
                let first = step[0].clone();
                step[0] = step[1].clone();
                step[1] = first;
                if step[0] == step[1] {
                    step[1] = serde_json::Value::from(step[0].as_u64().unwrap() - 1);
                }
            }),
        ),
        (
            "a move with nothing to say when it began",
            Box::new(move |w| {
                let into = w["carried"][moved]["steps"][step][10]
                    .as_array_mut()
                    .unwrap();
                into[1] = serde_json::json!([]);
                into.truncate(2);
            }),
        ),
    ]
}

#[test]
fn a_folder_reads_its_newest_compact_file_of_this_branch_and_the_runs_it_does_not_hold() {
    // A regression that opened long before the newest file's oldest run, and 20 runs newer
    // than that file, so the runs read pass 200 and the oldest of its own fold.
    let total = 320;
    let mut scenario = Scenario::new(53, total);
    scenario.budgets.push(shaped("old", total, |at| match at {
        40..310 => 106.0,
        _ => 100.0,
    }));
    let generated = scenario.generate();
    let [older, newest] = files_at(&generated, 20, &[250, 300]).try_into().unwrap();
    assert_eq!(newest.len(), 200);
    let settings = AnalysisSettings::default();
    let truth = every_run(&generated, total, &settings);
    // Another branch's file is not this branch's history.
    let mut elsewhere = serde_json::to_value(&newest).unwrap();
    elsewhere["base_ref"] = "release".into();
    let elsewhere = serde_json::to_vec(&elsewhere).unwrap();
    let mut other = SavedRuns::new();
    other.read("release.json", &elsewhere);
    let none = analyse(&generated.base, &other, None, &settings);
    assert!(
        none.commits.is_empty() && none.rejected.is_empty(),
        "{none:?}"
    );
    // Beside the older file, the other branch's file and every run, those it already
    // carries among them, the newest file and the runs after it read as every run.
    let mut folder = SavedRuns::new();
    folder.read("older.json", &serde_json::to_vec(&older).unwrap());
    folder.read("release.json", &elsewhere);
    for run in &generated.runs {
        folder.add(run.run.head_sha.clone(), run.clone());
    }
    folder.read(PACK_FILE, &serde_json::to_vec(&newest).unwrap());
    let read = analyse(&generated.base, &folder, None, &settings);
    assert!(read.rejected.is_empty(), "{:?}", read.rejected);
    // Judged on the newest 200, the older carried, as a reader of every run judges them.
    assert_eq!(read.commits, truth.commits[truth.commits.len() - 200..]);
    assert_same_judgement(only(&read), only(&truth));
    let fixed = regressions(only(&read)).last().copied().cloned().unwrap();
    assert_eq!(fixed.state, RegressionState::Fixed, "{fixed:?}");
    assert_eq!(judged(&fixed).closed_by, vec![sha(&generated, 310)]);
}

#[test]
fn a_current_run_is_judged_against_what_a_compact_file_carries_as_against_every_run() {
    let total = 320;
    let mut scenario = Scenario::new(53, total);
    scenario.budgets.push(shaped("old", total, |at| match at {
        40..300 => 106.0,
        _ => 100.0,
    }));
    let generated = scenario.generate();
    let [file] = files_at(&generated, 20, &[290]).try_into().unwrap();
    let settings = AnalysisSettings::default();
    // The run of a pull request, measured as the regression's fix would be.
    let current = generated.run_at(305).unwrap().clone();
    let mut every = SavedRuns::new();
    for run in &generated.runs[..290] {
        every.add(run.run.head_sha.clone(), run.clone());
    }
    let base = Base::new(
        UNIT,
        "main",
        generated.base.commits[generated.base.commits.len() - 290..].to_vec(),
    );
    let [from_file, from_every] =
        [from_file(&file), every].map(|saved| analyse(&base, &saved, Some(&current), &settings));
    let judged_now = only(&from_file).current.clone().unwrap();
    assert_eq!(Some(judged_now), only(&from_every).current.clone());
    assert_same_judgement(only(&from_file), only(&from_every));
}

#[test]
fn files_built_one_from_another_under_a_limit_that_leaves_out_runs_keep_every_opening() {
    let (generated, open) = stage_open();
    let limit = largest(&generated, |dropped| dropped.runs > 0);
    let commits = oldest_first(&generated);
    let mut history: Option<HistoryPack> = None;
    for runs in generated.runs.chunks(20) {
        let packed = pack_append_shrinking_toward(history.as_ref(), runs, &commits, limit).unwrap();
        let file = &packed.history;
        assert!(size_of(file) <= limit, "{} > {limit}", size_of(file));
        assert_eq!(reread(file), *file);
        let newest = runs.last().unwrap();
        assert_eq!(file.run(file.len() - 1).unwrap(), as_kept(newest));
        // What this file left out it says, and only that.
        let dropped = file.dropped().unwrap_or_default();
        assert_eq!(
            packed.notes.is_empty(),
            dropped.is_empty(),
            "{:?}",
            packed.notes
        );
        history = Some(packed.history);
    }
    let file = history.unwrap();
    assert!(file.len() < generated.runs.len());
    // Read alone, it judges the runs it holds and keeps each opening as the whole history.
    let read = analyse(
        &generated.base,
        &from_file(&file),
        None,
        &AnalysisSettings::default(),
    );
    assert!(read.rejected.is_empty(), "{:?}", read.rejected);
    assert_eq!(read.commits.len(), file.len());
    assert_open_kept(&generated, &open, &file);
}

#[test]
fn a_commit_of_the_file_before_that_the_branch_no_longer_lists_is_taken_as_older() {
    let generated = stage_history();
    let commits = oldest_first(&generated);
    let first = pack_append(None, &generated.runs[..60], &commits).unwrap();
    // The branch's commits handed over from the 56th on: the 55 before it are the file's.
    let listed = pack_append(Some(&first.history), &generated.runs[60..], &commits).unwrap();
    let recent = pack_append(Some(&first.history), &generated.runs[60..], &commits[55..]).unwrap();
    assert_eq!(recent.history.commits(), listed.history.commits());
    assert_eq!(recent.history.runs(), listed.history.runs());
    assert_eq!(recent.history, listed.history);
}

#[test]
fn the_newest_runs_settings_are_kept_and_fold_the_runs_that_leave() {
    let total = 465;
    let mut scenario = Scenario::new(21, total);
    scenario.budgets.push(stair_budget("stairs", total));
    let generated = scenario.generate();
    let commits = oldest_first(&generated);
    let mut strict = onebudgetspec_core::measured::SavedAnalysis::default();
    strict.min_noise_ratio = Some(1000.0);
    let stated: Vec<MeasuredRun> = generated
        .runs
        .iter()
        .cloned()
        .map(|mut run| {
            run.analysis = Some(strict.clone());
            run
        })
        .collect();
    let mut history: Option<HistoryPack> = None;
    for runs in stated.chunks(25) {
        history = Some(
            pack_append(history.as_ref(), runs, &commits)
                .unwrap()
                .history,
        );
    }
    let file = reread(&history.unwrap());
    assert_eq!(file.analysis(), Some(&strict));
    assert!((file.settings().min_noise_ratio - 1000.0).abs() < f64::EPSILON);
    // Only the newest run read back states them.
    let read = file.runs();
    assert_eq!(read.last().unwrap().analysis.as_ref(), Some(&strict));
    assert!(
        read[..read.len() - 1]
            .iter()
            .all(|run| run.analysis.is_none())
    );
    // Under them no older step stands apart, where the default settings find 13.
    let defaults = packed(&generated, 25);
    assert_eq!(
        defaults.carried("budgets.yaml", "stairs").unwrap().steps,
        13
    );
    let strictly = file.carried("budgets.yaml", "stairs").unwrap();
    assert!(strictly.steps < 13, "{strictly:?}");
    // A reader with the same settings judges the file as every run.
    let settings = file.settings();
    let history = alike(
        &generated_with(&generated, &stated),
        stated.len(),
        &file,
        &settings,
    );
    assert!(history.rejected.is_empty(), "{:?}", history.rejected);
}

/// A setting's name, how a run states it, and the settings a reader restores from it.
type Stated<'a> = (
    &'a str,
    &'a dyn Fn(&mut onebudgetspec_core::measured::SavedAnalysis),
    AnalysisSettings,
);

#[test]
fn each_setting_the_newest_run_states_is_restored_from_the_file_alone() {
    let total = 300;
    let mut scenario = Scenario::new(55, total);
    scenario.budgets.push(shaped(
        "open",
        total,
        |at| if at < 30 { 100.0 } else { 106.0 },
    ));
    let generated = scenario.generate();
    let commits = oldest_first(&generated);
    let defaults = AnalysisSettings::default();
    let stating = |state: &dyn Fn(&mut onebudgetspec_core::measured::SavedAnalysis)| {
        let mut analysis = onebudgetspec_core::measured::SavedAnalysis::default();
        state(&mut analysis);
        let runs: Vec<MeasuredRun> = generated
            .runs
            .iter()
            .cloned()
            .map(|mut run| {
                run.analysis = Some(analysis.clone());
                run
            })
            .collect();
        let mut history: Option<HistoryPack> = None;
        for chunk in runs.chunks(30) {
            history = Some(
                pack_append(history.as_ref(), chunk, &commits)
                    .unwrap()
                    .history,
            );
        }
        (runs, reread(&history.unwrap()))
    };
    let setting = |change: &dyn Fn(&mut AnalysisSettings)| {
        let mut settings = defaults;
        change(&mut settings);
        settings
    };
    let cases: [Stated<'_>; 4] = [
        (
            "confidence",
            &|a| a.confidence = Some(0.99),
            setting(&|s| s.confidence = 0.99),
        ),
        (
            "min_measurements",
            &|a| a.min_measurements = Some(7),
            setting(&|s| s.min_measurements = 7),
        ),
        (
            "min_measurements_after",
            &|a| a.min_measurements_after = Some(4),
            setting(&|s| s.min_measurements_after = 4),
        ),
        (
            "noise_floor_percent",
            &|a| a.noise_floor_percent = Some(1.5),
            setting(&|s| s.noise_floor_percent = 1.5),
        ),
    ];
    for (key, state, expected) in cases {
        let (runs, file) = stating(state);
        // That one setting is read back from the file, every other its default.
        assert_eq!(file.settings(), expected, "{key}");
        let restored = file.settings();
        let history = alike(
            &generated_with(&generated, &runs),
            runs.len(),
            &file,
            &restored,
        );
        let open = regressions(only(&history))
            .last()
            .copied()
            .cloned()
            .unwrap();
        assert!(open.is_open(), "{key} {open:?}");
        // Under the settings it was packed with, its steps are the reader's own; under the
        // defaults they are the saved ones, but where only `confidence` differs.
        assert_eq!(open.saved_steps, None, "{key}");
        let under_defaults = analyse(&generated.base, &from_file(&file), None, &defaults);
        let other = regressions(only(&under_defaults))
            .last()
            .copied()
            .cloned()
            .unwrap();
        let expected_saved = (key != "confidence").then_some(true);
        assert_eq!(other.saved_steps, expected_saved, "{key}");
    }
}

/// `generated` with its runs replaced by `runs`.
fn generated_with(generated: &Generated, runs: &[MeasuredRun]) -> Generated {
    let mut replaced = generated.clone();
    replaced.runs = runs.to_vec();
    replaced
}

#[test]
fn a_budget_no_commit_causes_reads_alike_long_after_its_regression_opened() {
    let total = 320;
    let mut scenario = Scenario::new(53, total);
    let mut unrelated = shaped("unrelated", total, |at| match at {
        40..300 => 106.0,
        _ => 100.0,
    });
    unrelated.commit_related = false;
    scenario.budgets.push(unrelated);
    let generated = scenario.generate();
    let files = files_at(&generated, 20, &[100, 290, total]);
    let settings = AnalysisSettings::default();
    let young = alike(&generated, 100, &files[0], &settings);
    let opened = regressions(only(&young)).last().copied().cloned().unwrap();
    assert!(opened.is_open(), "{opened:?}");
    let old = alike(&generated, 290, &files[1], &settings);
    let still = regressions(only(&old)).last().copied().cloned().unwrap();
    assert!(still.is_open(), "{still:?}");
    assert_eq!(still.opened_at, opened.opened_at);
    assert!((still.amount - 6.0).abs() < 0.1, "{still:?}");
    let fixed = alike(&generated, total, &files[2], &settings);
    let closed = regressions(only(&fixed)).last().copied().cloned().unwrap();
    assert!(!closed.is_open(), "{closed:?}");
    assert_eq!(closed.opened_at, opened.opened_at);
}

#[test]
fn a_budget_whose_held_runs_all_failed_is_judged_from_what_it_carries() {
    let total = 290;
    let mut scenario = Scenario::new(53, total);
    scenario.budgets.push(shaped(
        "old",
        total,
        |at| {
            if at < 40 { 100.0 } else { 106.0 }
        },
    ));
    let generated = scenario.generate();
    let [file] = files_at(&generated, 20, &[total]).try_into().unwrap();
    // Every run the file holds one by one failed to measure it.
    let mut written = serde_json::to_value(&file).unwrap();
    written["reasons"] = serde_json::json!(["exit status 1"]);
    for run in written["runs"].as_array_mut().unwrap() {
        for result in run["results"].as_array_mut().unwrap() {
            let result = result.as_array_mut().unwrap();
            result[1] = serde_json::Value::Null;
            result.resize(5, serde_json::Value::Null);
            result[4] = serde_json::json!({"error": 0});
        }
    }
    let failed: HistoryPack = serde_json::from_value(written).unwrap();
    let history = analyse(
        &generated.base,
        &from_file(&failed),
        None,
        &AnalysisSettings::default(),
    );
    assert!(history.rejected.is_empty(), "{:?}", history.rejected);
    let window = Window::ending(generated.base.commits[0].committed_at);
    let shown = row(&history, UNIT, "budgets.yaml", "old", &window).unwrap();
    assert_ne!(shown.state, BudgetState::Unmeasured, "{shown:?}");
    assert_eq!(shown.state, BudgetState::Worse, "{shown:?}");
}

#[test]
fn a_folder_says_when_its_older_runs_cannot_be_carried_and_judges_the_newest_200() {
    let total = 230;
    let mut scenario = Scenario::new(5, total);
    scenario.budgets.push(shaped("a", total, |_| 100.0));
    let generated = scenario.generate();
    let mut folder = SavedRuns::new();
    for (index, run) in generated.runs.iter().enumerate() {
        let mut run = run.clone();
        if index == 3 {
            // A time a compact history cannot hold: 300 years before its run completed.
            run.run.results.results[0].started_at -= chrono::Duration::days(300 * 366);
        }
        folder.add(run.run.head_sha.clone(), run);
    }
    let history = analyse(&generated.base, &folder, None, &AnalysisSettings::default());
    assert_eq!(history.rejected.len(), 1, "{:?}", history.rejected);
    let rejected = &history.rejected[0];
    assert_eq!(rejected.name, "the saved runs older than the newest 200");
    assert!(
        rejected
            .reason
            .ends_with("holds a time too far from its completion"),
        "{}",
        rejected.reason
    );
    assert_eq!(history.commits.len(), 200);
    assert!(only(&history).newest().is_some());
}

#[test]
fn figures_near_the_largest_finite_number_are_carried_and_judged_alike() {
    let total = 320;
    let mut scenario = Scenario::new(53, total);
    let mut huge = shaped("huge", total, |at| match at {
        40..300 => 106.0,
        _ => 100.0,
    });
    for figure in &mut huge.figures {
        *figure *= 1e306;
    }
    huge.threshold = 1e308;
    scenario.budgets.push(huge);
    let generated = scenario.generate();
    let files = files_at(&generated, 20, &[290, total]);
    let settings = AnalysisSettings::default();
    let old = alike(&generated, 290, &files[0], &settings);
    assert_same_judgement(only(&old), only(&every_run(&generated, 290, &settings)));
    let still = regressions(only(&old)).last().copied().cloned().unwrap();
    assert!(still.is_open(), "{still:?}");
    assert!((still.amount / 6e306 - 1.0).abs() < 0.01, "{still:?}");
    let fixed = alike(&generated, total, &files[1], &settings);
    let closed = regressions(only(&fixed)).last().copied().cloned().unwrap();
    assert_eq!(closed.state, RegressionState::Fixed, "{closed:?}");
    assert_eq!(closed.opened_at, still.opened_at);
}

#[test]
fn a_failed_result_a_file_states_no_reason_for_reads_back_as_a_measurement_error() {
    let mut scenario = Scenario::new(41, 4);
    scenario
        .budgets
        .push(BudgetScenario::new("quiet-failure", 10.0, 1.0));
    let generated = scenario.generate();
    // Another writer of the file states the third run's result with no value and, as the
    // file allows, no `extra` and so no reason.
    let mut written: serde_json::Value = serde_json::to_value(packed(&generated, 4)).unwrap();
    let result = written["runs"][2]["results"][0].as_array_mut().unwrap();
    result[1] = serde_json::Value::Null;
    result.truncate(4);
    assert_eq!(written["reasons"], serde_json::json!([]));
    let file: HistoryPack = serde_json::from_value(written).unwrap();
    let read = file.run(2).unwrap();
    let result = &read.run.results.results[0];
    assert_eq!(
        (result.verdict, result.actual, result.error.as_deref()),
        (Verdict::Error, None, Some("measurement error"))
    );
    assert_eq!(reread(&file), file);
    let history = analyse(
        &generated.base,
        &from_file(&file),
        None,
        &AnalysisSettings::default(),
    );
    let budget = history.budget("budgets.yaml", "quiet-failure").unwrap();
    let absent: Vec<&Reading> = budget
        .stretches
        .iter()
        .flat_map(|stretch| &stretch.points)
        .map(|point| &point.reading)
        .filter(|reading| matches!(reading, Reading::Absent { .. }))
        .collect();
    assert_eq!(
        absent,
        [&Reading::Absent {
            reason: "measurement error".into()
        }]
    );
}

#[test]
fn a_file_built_on_one_that_left_out_steps_or_whole_histories_keeps_their_counts_and_judgement() {
    let (generated, open) = stage_open();
    let commits = oldest_first(&generated);
    let mut before_newest = generated.clone();
    let newest = before_newest.runs.pop().unwrap();
    // The third stage, older steps of calm budgets, and the fourth, a calm budget's whole
    // earlier history, each reached by the file before the newest run.
    for (stage, reaches) in [
        (
            3,
            (|dropped: &onebudgetspec_core::history::Dropped| dropped.steps > 0)
                as fn(&onebudgetspec_core::history::Dropped) -> bool,
        ),
        (4, |dropped| dropped.budgets > 0),
    ] {
        let limit = largest(&before_newest, reaches);
        let left = within(&before_newest, limit).history;
        let continued = pack_append(
            Some(&reread(&left)),
            std::slice::from_ref(&newest),
            &commits,
        )
        .unwrap();
        assert!(continued.notes.is_empty(), "{:?}", continued.notes);
        let file = reread(&continued.history);
        assert_eq!(file.len(), left.len() + 1);
        assert_eq!(file.run(file.len() - 1).unwrap(), as_kept(&newest));
        let history = analyse(
            &generated.base,
            &from_file(&file),
            None,
            &AnalysisSettings::default(),
        );
        let mut partly = 0;
        let mut whole = 0;
        for id in IDS {
            let kept = file.left_out("budgets.yaml", id);
            assert_eq!(
                kept,
                left.left_out("budgets.yaml", id),
                "stage {stage} {id}"
            );
            let said = history.budget("budgets.yaml", id).unwrap().left_out;
            match said {
                Some(EarlierLeftOut::Partly(counts)) => {
                    partly += 1;
                    assert!(!emptied(&file, id), "stage {stage} {id}");
                    assert_eq!(Some(counts), kept, "stage {stage} {id}");
                    assert_eq!(said.unwrap().counts(), counts);
                }
                Some(EarlierLeftOut::Whole(counts)) => {
                    whole += 1;
                    assert!(emptied(&file, id), "stage {stage} {id}");
                    assert_eq!(Some(counts), kept, "stage {stage} {id}");
                    assert_eq!(said.unwrap().counts(), counts);
                }
                None => assert_eq!(kept, None, "stage {stage} {id}"),
                Some(other) => panic!("stage {stage} {id}: {other:?}"),
            }
        }
        match stage {
            3 => assert!(partly > 0 && whole == 0, "{partly} {whole}"),
            _ => assert_eq!(whole, 1, "{partly} {whole}"),
        }
        assert_open_kept(&generated, &open, &file);
    }
}

#[test]
fn a_file_holding_no_run_reads_judges_nothing_and_takes_runs_as_a_first_file_does() {
    let mut scenario = Scenario::new(43, 6);
    scenario
        .budgets
        .push(BudgetScenario::new("first", 10.0, 1.0));
    let generated = scenario.generate();
    let commits = oldest_first(&generated);
    let empty: HistoryPack = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "repository": "owner/repo",
        "base_ref": "main",
        "commits": [],
        "budgets": [],
        "catalogs": [],
        "reasons": [],
        "links": [],
        "carried": [],
        "earlier": [],
        "runs": [],
    }))
    .unwrap();
    assert!(empty.is_empty() && empty.runs().is_empty());
    let history = analyse(
        &generated.base,
        &from_file(&empty),
        None,
        &AnalysisSettings::default(),
    );
    assert!(history.commits.is_empty() && history.budgets.is_empty());
    let unchanged = pack_append(Some(&empty), &[], &commits).unwrap();
    assert!(unchanged.notes.is_empty());
    assert_eq!(reread(&unchanged.history), empty);
    // A file of no run is the smallest there is, so a limit it passes leaves it as it is.
    let tight = pack_append_shrinking_toward(Some(&empty), &[], &commits, 1).unwrap();
    assert!(tight.notes.is_empty() && tight.history.dropped().is_none());
    assert_eq!(tight.history, empty);
    let filled = pack_append(Some(&empty), &generated.runs, &commits).unwrap();
    assert_eq!(
        filled,
        pack_append(None, &generated.runs, &commits).unwrap()
    );
    assert_eq!(filled.history.len(), 6);
}

#[test]
fn a_carried_step_whose_line_passes_the_largest_finite_number_is_saved_without_it() {
    // 40 measurements alternating between 0 and 2e307 before the 200 the file holds, in the
    // step the held runs go on with: their mean and deviation are finite, but how they lie
    // along their order, about 40 / 4 times 2e307, is not.
    let commits = PACK_RUNS + 40;
    let mut scenario = Scenario::new(47, commits);
    let mut budget = BudgetScenario::new("huge", 1.0, 1.0);
    budget.threshold = f64::MAX;
    budget.figures = (0..commits)
        .map(|at| if at % 2 == 0 { 0.0 } else { 2e307 })
        .collect();
    scenario.budgets.push(budget);
    let generated = scenario.generate();
    let built = packed(&generated, commits);
    assert_eq!(built.len(), PACK_RUNS);
    let file = reread(&built);
    assert_eq!(file, built);
    let written: serde_json::Value = serde_json::to_value(&built).unwrap();
    let steps = written["carried"][0]["steps"].as_array().unwrap();
    assert!(!steps.is_empty(), "{written:#}");
    for step in steps {
        let step = step.as_array().unwrap();
        assert!(step.len() < 12, "a line is written: {step:?}");
        assert!(step[4].as_f64().unwrap().is_finite() && step[5].as_f64().unwrap().is_finite());
    }
    let read = analyse(
        &generated.base,
        &from_file(&file),
        None,
        &AnalysisSettings::default(),
    );
    let every = analyse_every_run(
        &generated.base,
        &generated.saved(),
        &AnalysisSettings::default(),
    );
    let (one, other) = (
        read.budget("budgets.yaml", "huge").unwrap(),
        every.budget("budgets.yaml", "huge").unwrap(),
    );
    assert_eq!(
        one.newest().map(|stretch| &stretch.baseline),
        other.newest().map(|stretch| &stretch.baseline)
    );
}

/// One base push of a history written a file per push: the runs it filled in for earlier
/// commits whose own push saved none, and its own run.
fn pushes(generated: &Generated, every: usize) -> Vec<onebudgetspec_core::history::Update> {
    // Every `every`th run's own push saved nothing, and the next push filled it in.
    let mut pushes = Vec::new();
    let mut waiting = Vec::new();
    for (at, run) in generated.runs.iter().enumerate() {
        if at % every == every - 1 && at + 1 < generated.runs.len() {
            waiting.push(run.clone());
            continue;
        }
        pushes.push(onebudgetspec_core::history::Update::new(
            run.clone(),
            std::mem::take(&mut waiting),
        ));
    }
    pushes
}

/// Each file a push saved writing one per push, shrunk toward `limit`: the push's filled runs
/// and then its own, over the branch's commits up to its head, onto the file before.
fn per_push(
    generated: &Generated,
    pushes: &[onebudgetspec_core::history::Update],
    limit: usize,
) -> Vec<onebudgetspec_core::history::Packed> {
    let commits = oldest_first(generated);
    let mut files: Vec<onebudgetspec_core::history::Packed> = Vec::new();
    for push in pushes {
        let at = commits
            .iter()
            .position(|commit| commit.sha == push.run.run.head_sha)
            .unwrap();
        let mut runs = push.filled.clone();
        runs.push(push.run.clone());
        let previous = files.last().map(|packed| &packed.history);
        files.push(pack_append_shrinking_toward(previous, &runs, &commits[..=at], limit).unwrap());
    }
    files
}

/// `fold` over the file saved at push `checkpoint` (none before the first) and the pushes after
/// it up to `newest`, filled runs included, against the file per-push writing saved there.
fn assert_folds_to_per_push(
    generated: &Generated,
    pushes: &[onebudgetspec_core::history::Update],
    files: &[onebudgetspec_core::history::Packed],
    checkpoint: Option<usize>,
    newest: usize,
    limit: usize,
) {
    let commits = oldest_first(generated);
    let from = checkpoint.map_or(0, |at| at + 1);
    // The checkpoint as it is saved and read again, as a reader holds it.
    let held = checkpoint.map(|at| reread(&files[at].history));
    let folded = if limit == PACK_LIMIT_BYTES {
        onebudgetspec_core::history::fold(held.as_ref(), &pushes[from..=newest], &commits)
    } else {
        onebudgetspec_core::testing::fold_shrinking_toward(
            held.as_ref(),
            &pushes[from..=newest],
            &commits,
            limit,
        )
    }
    .unwrap();
    assert_eq!(folded.folded, newest + 1 - from);
    assert_eq!(
        serde_json::to_vec(&folded.packed.history).unwrap(),
        serde_json::to_vec(&files[newest].history).unwrap(),
        "from {checkpoint:?} to {newest}"
    );
    assert_eq!(folded.packed.notes, files[newest].notes);
}

#[test]
fn folding_the_updates_after_any_checkpoint_gives_the_file_per_push_writing_saved_at_the_newest() {
    let (generated, _) = every_member();
    assert!(generated.runs.len() > 2 * PACK_RUNS);
    let pushes = pushes(&generated, 37);
    assert!(pushes.iter().any(|push| !push.filled.is_empty()));
    let files = per_push(&generated, &pushes, PACK_LIMIT_BYTES);
    let last = pushes.len() - 1;
    // The newest file carries earlier history, saved steps, samples, links and limit changes.
    let text = serde_json::to_string(&files[last].history).unwrap();
    for member in ["\"samples\"", "\"link\"", "\"loosest\"", "\"left_out\""] {
        assert!(text.contains(member), "{member}");
    }
    assert!(
        files[last]
            .history
            .carried("budgets.yaml", "stairs")
            .unwrap()
            .steps
            > 0
    );
    // From no checkpoint, and from checkpoints before, at and past the newest 200 runs held,
    // to a push just after each and to the newest.
    for (checkpoint, newest) in [
        (None, 3),
        (Some(150), 151),
        (Some(PACK_RUNS + 10), last),
        (Some(last - 25), last - 24),
        (Some(last - 25), last),
    ] {
        assert_folds_to_per_push(
            &generated,
            &pushes,
            &files,
            checkpoint,
            newest,
            PACK_LIMIT_BYTES,
        );
    }
    // A checkpoint saved at the newest push folds nothing and is that file.
    let held = reread(&files[last].history);
    let folded =
        onebudgetspec_core::history::fold(Some(&held), &[], &oldest_first(&generated)).unwrap();
    assert_eq!(folded.folded, 0);
    assert_eq!(folded.packed.history, files[last].history);
}

#[test]
fn folding_matches_per_push_writing_where_every_file_was_shrunk_toward_its_limit() {
    let generated = stage_history();
    let pushes = pushes(&generated, 11);
    let whole = per_push(&generated, &pushes, PACK_LIMIT_BYTES);
    let limit = size_of(&whole.last().unwrap().history) / 3;
    let files = per_push(&generated, &pushes, limit);
    let last = pushes.len() - 1;
    assert!(files[last].history.dropped().is_some());
    assert!(!files[last].notes.is_empty());
    for checkpoint in [None, Some(40), Some(last - 9)] {
        assert_folds_to_per_push(&generated, &pushes, &files, checkpoint, last, limit);
    }
}

#[test]
fn updates_after_a_checkpoint_are_its_branch_s_newer_commits_newest_entry_each_in_commit_order() {
    use onebudgetspec_core::history::provider::ListedEntry;
    let generated = thirty();
    let commits = oldest_first(&generated);
    let checkpoint = pack_append(None, &generated.runs[..10], &commits[..10])
        .unwrap()
        .history;
    let at = |index: usize| commits[index].committed_at + chrono::Duration::minutes(30);
    let entry = |key: &str, branch: &str, index: usize, minutes: i64| {
        ListedEntry::new(
            key,
            branch,
            commits[index].sha.clone(),
            at(index) + chrono::Duration::minutes(minutes),
        )
    };
    // Listed in key order, not by when each was saved: older than the checkpoint, of another
    // branch, a commit pushed twice, and one no commit of the branch names.
    let mut stray = entry("z-stray", "main", 12, 0);
    stray.head_sha = "f".repeat(40);
    let entries = vec![
        entry("a-old", "main", 5, 0),
        entry("b-14", "main", 14, 0),
        entry("c-feature", "feature/x", 13, 0),
        entry("d-12-first", "main", 12, 0),
        entry("e-12-again", "main", 12, 9),
        entry("f-10", "main", 9, 0),
        entry("g-11", "main", 11, 0),
        stray,
    ];
    let chosen: Vec<String> =
        onebudgetspec_core::history::updates_after(&checkpoint, &entries, &commits)
            .into_iter()
            .map(|entry| entry.key)
            .collect();
    assert_eq!(chosen, ["g-11", "e-12-again", "b-14"]);
    // A checkpoint whose newest commit the branch does not list is older than every commit.
    let none = onebudgetspec_core::history::updates_after(&checkpoint, &entries, &commits[10..]);
    assert_eq!(
        none.iter()
            .map(|entry| entry.key.as_str())
            .collect::<Vec<_>>(),
        ["g-11", "e-12-again", "b-14"]
    );
    let all = onebudgetspec_core::history::updates_after(&checkpoint, &entries, &commits[..9]);
    assert_eq!(
        all.iter()
            .map(|entry| entry.key.as_str())
            .collect::<Vec<_>>(),
        ["a-old"]
    );
}

#[test]
fn a_fold_is_refused_whole_for_an_update_off_the_branch_or_with_nothing_to_fold() {
    use onebudgetspec_core::history::{Update, fold};
    let generated = thirty();
    let commits = oldest_first(&generated);
    let checkpoint = pack_append(None, &generated.runs[..10], &commits[..10])
        .unwrap()
        .history;
    let mut off = generated.runs[12].clone();
    off.run.head_sha = "f".repeat(40);
    let updates = [
        Update::new(generated.runs[11].clone(), Vec::new()),
        Update::new(off, Vec::new()),
    ];
    let error = fold(Some(&checkpoint), &updates, &commits).unwrap_err();
    assert!(error.reason.contains(&"f".repeat(40)), "{error}");
    let error = fold(None, &[], &commits).unwrap_err();
    assert!(
        error.reason.contains("no checkpoint and no update"),
        "{error}"
    );
    // A filled run of another repository refuses the fold as `pack_append` refuses it.
    let mut other = generated.runs[11].clone();
    other.run.repository = "elsewhere/repo".into();
    let error = fold(
        Some(&checkpoint),
        &[Update::new(generated.runs[12].clone(), vec![other])],
        &commits,
    )
    .unwrap_err();
    assert!(!error.reason.is_empty());
}

#[test]
fn a_history_update_round_trips_and_matches_its_schema_root() {
    use onebudgetspec_core::history::{HistoryUpdate, UPDATE_FILE};
    assert_eq!(UPDATE_FILE, "history-update.json");
    let generated = thirty();
    let update = HistoryUpdate::new(
        UNIT,
        "main",
        generated.runs[5].run.head_sha.clone(),
        vec![generated.runs[3].clone(), generated.runs[4].clone()],
    );
    assert_eq!(update.schema_version, 1);
    let written = serde_json::to_value(&update).unwrap();
    let bundle = onebudgetspec_core::schema_bundle();
    let validator = jsonschema::validator_for(&bundle["roots"]["history-update"]).unwrap();
    let errors: Vec<String> = validator
        .iter_errors(&written)
        .map(|e| e.to_string())
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    let read: HistoryUpdate = serde_json::from_value(written).unwrap();
    assert_eq!(read, update);
}
