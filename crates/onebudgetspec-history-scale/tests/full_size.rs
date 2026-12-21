//! A compact saved history of 5,000 budgets over 200 commits, each budget carrying 13 older
//! steps and a few stating samples, is written under the real 64 MB and read back whole;
//! with a different link on every result it stays under 64 MB by leaving out the links of
//! the oldest runs alone, and says how many.
//!
//! The histories come from `onebudgetspec_core::testing`'s generator one run at a time, and
//! are packed as a repository's would be, a few runs at a time, each file from the one
//! before.

use std::collections::BTreeMap;

use onebudgetspec_core::Host;
use onebudgetspec_core::history::{
    Commit, HistoryPack, PACK_LIMIT_BYTES, PACK_RUNS, pack_append_within,
};
use onebudgetspec_core::measured::MeasuredRun;
use onebudgetspec_core::testing::{BudgetScenario, Scenario};

const BUDGETS: usize = 5_000;
/// Commits before the newest 200: enough for each budget's 13 older steps.
const OLDER: usize = 265;
const COMMITS: usize = OLDER + PACK_RUNS;
/// Runs handed to each append.
const CHUNK: usize = 25;

fn real(index: usize) -> f64 {
    f64::from(u32::try_from(index).unwrap())
}

/// Figures at about `base` whose noise is held to the floor: steady, a slow improvement too
/// small to move the normal level, a worsening still within reach of it, then one that opens
/// a regression and 11 more worsening steps, then steady over the newest 200 commits. A
/// reader keeps the normal level, the first worsening step, the opening and the newest 10.
fn staircase(base: f64) -> Vec<f64> {
    let mut levels: Vec<f64> = Vec::new();
    levels.extend(std::iter::repeat_n(100.0, 20));
    levels.extend((0..30).map(|at| 100.0 - 2.6 * real(at) / 30.0));
    levels.extend(std::iter::repeat_n(97.4, 20));
    levels.extend(std::iter::repeat_n(100.6, 15));
    let mut level = 104.2;
    levels.extend(std::iter::repeat_n(level, 15));
    for _ in 0..11 {
        level *= 1.04;
        levels.extend(std::iter::repeat_n(level, 15));
    }
    levels.resize(COMMITS, level);
    levels
        .iter()
        .enumerate()
        .map(|(at, level)| base / 100.0 * (level + if at % 2 == 0 { 0.3 } else { -0.3 }))
        .collect()
}

/// 5,000 budgets across many folders, one in 500 stating three samples a measurement, and,
/// when `linked`, every result a link of its own.
fn scenario(linked: bool) -> Scenario {
    let mut scenario = Scenario::new(97, COMMITS);
    for index in 0..BUDGETS {
        let mut budget = BudgetScenario::new(format!("budget-{index}"), 100.0, 1.0);
        budget.file = format!(
            "apps/area-{}/team-{}/part-{}/budgets.yaml",
            index % 7,
            index % 41,
            index % 211
        );
        budget.threshold = 1_000.0;
        budget.figures = staircase(50.0 + real(index % 100));
        budget.samples = if index % 500 == 0 { 3 } else { 0 };
        budget.link = linked;
        scenario.budgets.push(budget);
    }
    scenario
}

/// The scenario's runs packed `CHUNK` at a time, every file kept under `limit` but the last,
/// kept under `last`.
fn packed(scenario: &Scenario, limit: usize, last: usize) -> (HistoryPack, Vec<String>) {
    let commits: Vec<Commit> = scenario.base().commits.into_iter().rev().collect();
    let mut runs = scenario.stream();
    let mut history: Option<HistoryPack> = None;
    let mut done = 0;
    loop {
        let chunk: Vec<MeasuredRun> = runs.by_ref().take(CHUNK).collect();
        done += chunk.len();
        let limit = if done == COMMITS { last } else { limit };
        let packed = pack_append_within(history.as_ref(), &chunk, &commits, limit).unwrap();
        if done == COMMITS {
            return (packed.history, packed.notes);
        }
        assert!(packed.notes.is_empty(), "{:?}", packed.notes);
        history = Some(packed.history);
    }
}

/// A run as a compact history keeps it: no result's detail, host readings or notes.
fn as_kept(mut run: MeasuredRun) -> MeasuredRun {
    for result in &mut run.run.results.results {
        result.detail = None;
        result.host = Host {
            load1: None,
            cpus: 0,
            mem_available_mib: None,
            conditions: BTreeMap::new(),
        };
    }
    run
}

/// The file written and read again, and its size.
fn written(history: &HistoryPack) -> (HistoryPack, usize) {
    let bytes = serde_json::to_vec(history).unwrap();
    let read: HistoryPack = serde_json::from_slice(&bytes).unwrap();
    (read, bytes.len())
}

/// The file of each budget of `scenario`.
fn files(scenario: &Scenario) -> impl Iterator<Item = &BudgetScenario> {
    scenario.budgets.iter()
}

/// That every budget carries 13 older steps.
fn assert_thirteen_carried(read: &HistoryPack, scenario: &Scenario) {
    for budget in files(scenario) {
        let counts = read.carried(&budget.file, &budget.id).unwrap();
        assert_eq!(counts.steps, 13, "{} {counts:?}", budget.id);
    }
}

#[test]
fn five_thousand_budgets_over_200_commits_read_back_whole_under_64_mb() {
    let scenario = scenario(false);
    let (history, notes) = packed(&scenario, PACK_LIMIT_BYTES, PACK_LIMIT_BYTES);
    assert!(notes.is_empty(), "{notes:?}");
    let (read, size) = written(&history);
    assert!(size < PACK_LIMIT_BYTES, "{size}");
    assert!(read.dropped().is_none());
    assert_eq!(read.len(), PACK_RUNS);
    // Every one of the newest 200 runs reads back as it was, values, times and samples.
    for (index, run) in scenario.stream().skip(OLDER).enumerate() {
        assert_eq!(read.run(index).unwrap(), as_kept(run), "run {index}");
    }
    assert_eq!(
        read.commits(),
        scenario.base().commits[..PACK_RUNS]
            .iter()
            .rev()
            .cloned()
            .collect::<Vec<_>>()
    );
    // Every budget carries its 13 older steps; nothing went for size.
    assert_thirteen_carried(&read, &scenario);
}

#[test]
fn a_link_on_every_result_leaves_out_only_the_links_of_the_oldest_runs_and_says_how_many() {
    let scenario = scenario(true);
    let (history, notes) = packed(&scenario, usize::MAX, PACK_LIMIT_BYTES);
    let (read, size) = written(&history);
    assert!(size < PACK_LIMIT_BYTES, "{size}");
    let dropped = read.dropped().unwrap();
    assert!(dropped.links > 0);
    assert_eq!((dropped.runs, dropped.steps, dropped.budgets), (0, 0, 0));
    assert_eq!(read.len(), PACK_RUNS);
    // The links missing are exactly those of results of the oldest runs, and are counted;
    // everything else reads back as it was.
    let mut first = None;
    for (index, run) in scenario.stream().skip(OLDER).enumerate() {
        let kept = read.run(index).unwrap();
        let linked = kept
            .run
            .catalog
            .iter()
            .filter(|budget| {
                kept.extras(&budget.file, &budget.id)
                    .is_some_and(|e| e.link.is_some())
            })
            .count();
        match first {
            None if linked == 0 => {
                let mut unlinked = as_kept(run);
                for budget in unlinked.run.catalog.clone() {
                    let mut extras = unlinked
                        .extras(&budget.file, &budget.id)
                        .cloned()
                        .unwrap_or_default();
                    extras.link = None;
                    unlinked.set_extras(&budget.file, &budget.id, extras);
                }
                assert_eq!(kept, unlinked, "run {index}");
            }
            None => {
                first = Some(index);
                assert_eq!(kept, as_kept(run), "run {index}");
            }
            Some(_) => {
                assert_eq!(linked, BUDGETS, "run {index}");
                assert_eq!(kept, as_kept(run), "run {index}");
            }
        }
    }
    let first = first.unwrap();
    assert!(first > 0);
    assert_eq!(dropped.links as usize, first * BUDGETS);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains(&dropped.links.to_string()), "{notes:?}");
    assert_thirteen_carried(&read, &scenario);
}
