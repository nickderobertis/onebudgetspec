//! A regression followed to its end, and the one row, state, rank and count each budget
//! gets from it over a window, through `history::analyse`, `overview` and `row` over
//! generated saved histories.

use chrono::{DateTime, Duration, Utc};
use onebudgetspec_core::history::{
    AnalysisSettings, BudgetHistory, BudgetRow, BudgetState, ChangeKind, Commit, History, Noise,
    Point, Regression, RegressionState, Remeasure, SavedRuns, Standing, Window, analyse,
    open_regression, overview, rank, row,
};
use onebudgetspec_core::testing::{BudgetScenario, Event, Generated, Scenario};
use onebudgetspec_core::{CheckResult, Direction, judge};

const UNIT: &str = "owner/repo";

fn analysed(generated: &Generated) -> History {
    analyse(
        &generated.base,
        &generated.saved(),
        None,
        &AnalysisSettings::default(),
    )
}

/// One budget, `budget`, over `commits` commits.
fn one(seed: u64, commits: usize, budget: BudgetScenario) -> Generated {
    let mut scenario = Scenario::new(seed, commits);
    scenario.budgets.push(budget);
    scenario.generate()
}

/// A budget at 100 with noise 5, its limit 120, and `events`.
fn budget(id: &str, events: Vec<Event>) -> BudgetScenario {
    let mut budget = BudgetScenario::new(id, 100.0, 5.0);
    budget.threshold = 120.0;
    budget.events = events;
    budget
}

fn only(history: &History) -> &BudgetHistory {
    assert_eq!(history.budgets.len(), 1, "{:?}", history.budgets);
    &history.budgets[0]
}

fn regressions(history: &History) -> &[Regression] {
    &only(history).newest().unwrap().regressions
}

fn shas(commits: &[Commit]) -> Vec<&str> {
    commits.iter().map(|commit| commit.sha.as_str()).collect()
}

/// Whether `commit` is among the commits a regression's `suspects` or `closed_by` names.
fn names(suspects: Option<&onebudgetspec_core::history::Suspects>, commit: &Commit) -> bool {
    suspects.is_some_and(|suspects| shas(&suspects.commits).contains(&commit.sha.as_str()))
}

fn newest_time(generated: &Generated) -> DateTime<Utc> {
    generated.base.commits[0].committed_at
}

/// The default window, ending an hour after the newest commit was measured.
fn week(generated: &Generated) -> Window {
    Window::ending(newest_time(generated) + Duration::hours(1))
}

#[test]
fn a_full_fix_closes_it_as_fixed() {
    let generated = one(
        3,
        200,
        budget(
            "fixed",
            vec![Event::Shift { at: 60, by: 6.0 }, Event::Fix { at: 140 }],
        ),
    );
    let history = analysed(&generated);
    let [regression] = regressions(&history) else {
        panic!("{:?}", regressions(&history));
    };
    assert_eq!(regression.state, RegressionState::Fixed);
    assert!(!regression.gradual);
    assert!(names(regression.suspects.as_ref(), generated.commit(60)));
    assert!(names(regression.closed_by.as_ref(), generated.commit(140)));
    assert_eq!(
        regression.closed_at,
        Some(generated.commit(140).committed_at)
    );
    assert!(
        (regression.normal.mean - 100.0).abs() < 3.0,
        "{regression:?}"
    );
    assert!((regression.amount - 30.0).abs() < 6.0, "{regression:?}");
    assert!(open_regression(only(&history)).is_none());

    // Fixed inside the window; outside it the row is normal, and no count asks for it.
    let shown = row(&history, UNIT, "budgets.yaml", "fixed", &week(&generated)).unwrap();
    assert_eq!(shown.state, BudgetState::Fixed);
    assert_eq!(shown.regression.as_ref(), Some(regression));
    let later = Window::ending(newest_time(&generated) + Duration::days(30));
    let shown = row(&history, UNIT, "budgets.yaml", "fixed", &later).unwrap();
    assert_eq!(shown.state, BudgetState::Normal);
    assert_eq!(overview(&history, UNIT, &later).totals.worse, 0);
}

#[test]
fn a_partial_fix_leaves_it_open_though_its_latest_shift_improved() {
    let generated = one(
        5,
        200,
        budget(
            "partial",
            vec![
                Event::Shift { at: 60, by: 9.0 },
                Event::Shift { at: 140, by: -4.0 },
            ],
        ),
    );
    let history = analysed(&generated);
    let stretch = only(&history).newest().unwrap();
    let latest = stretch.changes.last().unwrap();
    assert!(latest.change.amount < 0.0, "{latest:?}");
    let [regression] = regressions(&history) else {
        panic!("{:?}", regressions(&history));
    };
    assert_eq!(regression.state, RegressionState::Open);
    assert!(names(regression.suspects.as_ref(), generated.commit(60)));
    // Its size is now from the normal level to the current baseline: about 5 times noise.
    assert!((regression.amount - 25.0).abs() < 6.0, "{regression:?}");
    let shown = row(&history, UNIT, "budgets.yaml", "partial", &week(&generated)).unwrap();
    assert_eq!(shown.state, BudgetState::Worse);
}

#[test]
fn two_worsening_steps_and_a_fix_of_only_the_second_stay_one_regression_from_before_the_first() {
    let generated = one(
        7,
        220,
        budget(
            "twice",
            vec![
                Event::Shift { at: 50, by: 6.0 },
                Event::Shift { at: 100, by: 6.0 },
                Event::Shift { at: 160, by: -6.0 },
            ],
        ),
    );
    let history = analysed(&generated);
    let stretch = only(&history).newest().unwrap();
    assert_eq!(stretch.steps.len(), 4, "{:?}", stretch.steps);
    let [regression] = regressions(&history) else {
        panic!("{:?}", regressions(&history));
    };
    assert_eq!(regression.state, RegressionState::Open);
    assert!(names(regression.suspects.as_ref(), generated.commit(50)));
    // Held against the level before the first step.
    assert!(
        (regression.normal.mean - 100.0).abs() < 3.0,
        "{regression:?}"
    );
    assert!((regression.amount - 30.0).abs() < 6.0, "{regression:?}");
}

#[test]
fn a_fix_with_fewer_measurements_than_a_shift_needs_leaves_it_open_until_the_next_arrive() {
    let events = vec![Event::Shift { at: 60, by: 6.0 }, Event::Fix { at: 198 }];
    let early = one(11, 200, budget("waiting", events.clone()));
    let history = analysed(&early);
    let [regression] = regressions(&history) else {
        panic!("{:?}", regressions(&history));
    };
    assert_eq!(regression.state, RegressionState::Open);

    // The same history with the measurements after the fix that a shift needs.
    let later = one(11, 206, budget("waiting", events));
    let history = analysed(&later);
    let [regression] = regressions(&history) else {
        panic!("{:?}", regressions(&history));
    };
    assert_eq!(regression.state, RegressionState::Fixed);
    assert!(names(regression.closed_by.as_ref(), later.commit(198)));
}

#[test]
fn several_worsening_steps_each_too_small_alone_open_one_once_together_they_pass() {
    let generated = one(
        13,
        200,
        budget(
            "creeping",
            vec![
                Event::Shift { at: 40, by: 2.0 },
                Event::Shift { at: 80, by: 2.0 },
                Event::Shift { at: 120, by: 2.0 },
                Event::Shift { at: 160, by: 2.0 },
            ],
        ),
    );
    let history = analysed(&generated);
    let stretch = only(&history).newest().unwrap();
    // No single step counts as a change of the worse.
    assert!(
        stretch
            .changes
            .iter()
            .all(|found| found.change.kind != ChangeKind::Shift
                || found.change.noise_ratio < 3.0
                || found.change.amount < 0.0),
        "{:?}",
        stretch.changes
    );
    let [regression] = regressions(&history) else {
        panic!("{:?}", regressions(&history));
    };
    assert_eq!(regression.state, RegressionState::Open);
    assert!(regression.gradual, "{regression:?}");
    assert!(regression.noise_ratio >= 3.0, "{regression:?}");
    let span = regression.suspects.as_ref().unwrap().span.as_ref().unwrap();
    assert!(
        span.first.committed_at < generated.commit(120).committed_at,
        "{span:?}"
    );
    let shown = row(
        &history,
        UNIT,
        "budgets.yaml",
        "creeping",
        &week(&generated),
    )
    .unwrap();
    assert_eq!(shown.state, BudgetState::Worse);
    assert_eq!(shown.change.as_ref().unwrap().kind, ChangeKind::Gradual);
}

/// A budget at 100, limit 120, worse by 6 times noise from commit 60, and `events`.
fn limited(events: Vec<Event>) -> (Generated, History) {
    let mut all = vec![Event::Shift { at: 60, by: 6.0 }];
    all.extend(events);
    let generated = one(17, 200, budget("limited", all));
    let history = analysed(&generated);
    (generated, history)
}

#[test]
fn a_loosened_limit_with_the_baseline_within_it_accepts_the_regression() {
    for at in [60, 90] {
        let (generated, history) = limited(vec![Event::Limit {
            at,
            threshold: 145.0,
        }]);
        let [regression] = regressions(&history) else {
            panic!("{at}: {:?}", regressions(&history));
        };
        assert_eq!(regression.state, RegressionState::Accepted, "{at}");
        assert!(
            names(regression.closed_by.as_ref(), generated.commit(at)),
            "{at}"
        );
        let limit = regression.limit.unwrap();
        assert_eq!((limit.from, limit.to), (120.0, 145.0), "{at}");
        assert!(only(&history).limit_known_from.is_none());
    }
}

#[test]
fn a_limit_loosened_too_little_tightened_or_loosened_before_it_opened_leaves_it_open() {
    for (what, at, threshold) in [
        ("still over", 90, 125.0),
        ("tightened", 90, 110.0),
        ("before it opened", 30, 145.0),
    ] {
        let (_, history) = limited(vec![Event::Limit { at, threshold }]);
        let [regression] = regressions(&history) else {
            panic!("{what}: {:?}", regressions(&history));
        };
        assert_eq!(regression.state, RegressionState::Open, "{what}");
        assert!(regression.limit.is_none(), "{what}");
    }
}

#[test]
fn worse_again_after_being_accepted_opens_a_new_one_from_the_accepted_level() {
    let (generated, history) = limited(vec![
        Event::Limit {
            at: 90,
            threshold: 145.0,
        },
        Event::Shift { at: 130, by: 6.0 },
    ]);
    let [accepted, again] = regressions(&history) else {
        panic!("{:?}", regressions(&history));
    };
    assert_eq!(accepted.state, RegressionState::Accepted);
    assert_eq!(again.state, RegressionState::Open);
    assert!(names(again.suspects.as_ref(), generated.commit(130)));
    assert!((again.normal.mean - 130.0).abs() < 3.0, "{again:?}");
    assert!((again.amount - 30.0).abs() < 6.0, "{again:?}");
}

#[test]
fn history_with_no_earlier_limit_recorded_leaves_it_open_and_says_where_the_limit_is_known_from() {
    // The figure creeps up from commit 20 and its limit is loosened at 30, but only the runs
    // from 40 on are handed over: nothing records the limit before.
    let mut creeping = budget(
        "unknown-limit",
        vec![
            Event::Gradual {
                from: 20,
                commits: 180,
                by: 12.0,
            },
            Event::Limit {
                at: 30,
                threshold: 400.0,
            },
        ],
    );
    creeping.threshold = 120.0;
    let generated = one(19, 200, creeping);
    let mut saved = SavedRuns::new();
    for (run, at) in generated.runs.iter().zip(&generated.measured) {
        if *at >= 40 {
            saved.add(format!("run {at}"), run.clone());
        }
    }
    let history = analyse(&generated.base, &saved, None, &AnalysisSettings::default());
    let budget = only(&history);
    let regression = open_regression(budget).expect("an open regression");
    assert!(regression.gradual, "{regression:?}");
    assert!(regression.limit.is_none());
    assert_eq!(budget.limit_known_from.as_ref(), Some(generated.commit(40)));
}

#[test]
fn a_regression_open_when_what_is_measured_changes_closes_as_measured_differently() {
    for (what, change) in [
        (
            Remeasure::Unit,
            Event::Unit {
                at: 130,
                unit: "ms".into(),
                factor: 1000.0,
            },
        ),
        (
            Remeasure::Command,
            Event::Command {
                at: 130,
                command: vec!["node".into(), "measure-v2.js".into()],
            },
        ),
    ] {
        let generated = one(
            23,
            200,
            budget("remeasured", vec![Event::Shift { at: 60, by: 6.0 }, change]),
        );
        let history = analysed(&generated);
        let budget = only(&history);
        let [before, after] = &budget.stretches[..] else {
            panic!("{what:?}: {:?}", budget.stretches);
        };
        let [regression] = &before.regressions[..] else {
            panic!("{what:?}: {:?}", before.regressions);
        };
        assert_eq!(regression.state, RegressionState::MeasuredDifferently);
        assert!(names(regression.suspects.as_ref(), generated.commit(60)));
        assert!((regression.amount - 30.0).abs() < 6.0, "{regression:?}");
        assert!(names(regression.closed_by.as_ref(), generated.commit(130)));
        // Both stretches, each with its own unit and points.
        assert_eq!(before.points.len(), 130);
        assert_eq!(after.points.len(), 70);
        let remeasured = after.remeasured.as_ref().unwrap();
        assert_eq!(remeasured.changed, vec![what]);
        assert_eq!(remeasured.from.measure_unit, "s");
        assert_eq!(remeasured.regression.as_ref(), Some(regression));
        if what == Remeasure::Unit {
            assert_eq!(after.budget.unit, "ms");
        }
        assert!(after.regressions.is_empty(), "{:?}", after.regressions);
        // No longer counted as worse; the row holds the change and the regression it closed.
        let shown = overview(&history, UNIT, &week(&generated));
        assert_eq!(shown.totals.worse, 0);
        assert_eq!(shown.rows[0].remeasured.as_ref(), Some(remeasured));
    }

    // A limit-only and a timeout-only change in its place leave it open.
    for change in [
        Event::Limit {
            at: 130,
            threshold: 125.0,
        },
        Event::Timeout {
            at: 130,
            seconds: Some(30),
        },
    ] {
        let generated = one(
            23,
            200,
            budget(
                "remeasured",
                vec![Event::Shift { at: 60, by: 6.0 }, change.clone()],
            ),
        );
        let history = analysed(&generated);
        assert_eq!(only(&history).stretches.len(), 1, "{change:?}");
        let [regression] = regressions(&history) else {
            panic!("{change:?}: {:?}", regressions(&history));
        };
        assert_eq!(regression.state, RegressionState::Open, "{change:?}");
    }
}

/// Make the result of budget `id` in the run of commit `at` missing.
fn drop_result(generated: &mut Generated, at: usize, id: &str) {
    let index = generated.measured.iter().position(|m| *m == at).unwrap();
    generated.runs[index]
        .run
        .results
        .results
        .retain(|result| result.id != id);
}

#[test]
fn rows_cover_what_the_newest_base_run_declares() {
    let mut scenario = Scenario::new(29, 200);
    let worse = |id: &str, more: Vec<Event>| {
        let mut events = vec![Event::Shift { at: 60, by: 6.0 }];
        events.extend(more);
        budget(id, events)
    };
    scenario.budgets.push(worse("unmeasured-now", Vec::new()));
    scenario
        .budgets
        .push(worse("removed", vec![Event::Remove { at: 196 }]));
    scenario.budgets.push(worse(
        "renamed",
        vec![Event::Rename {
            at: 196,
            id: "new-name".into(),
        }],
    ));
    scenario.budgets.push(worse(
        "moved",
        vec![Event::Move {
            at: 196,
            file: "web/budgets.yaml".into(),
        }],
    ));
    let mut generated = scenario.generate();
    drop_result(&mut generated, 199, "unmeasured-now");
    let history = analysed(&generated);
    let window = week(&generated);
    let shown = overview(&history, UNIT, &window);
    let ids: Vec<(&str, &str)> = shown
        .rows
        .iter()
        .map(|row| (row.file.as_str(), row.id.as_str()))
        .collect();
    // The worse one first, then the learning ones, by id.
    assert_eq!(
        ids,
        vec![
            ("budgets.yaml", "unmeasured-now"),
            ("web/budgets.yaml", "moved"),
            ("budgets.yaml", "new-name"),
        ]
    );
    let kept = &shown.rows[0];
    assert_eq!(kept.state, BudgetState::Worse);
    assert_eq!(
        kept.measured_at,
        Some(
            generated
                .run_at(198)
                .map(|run| run.run.results.results[0].ended_at)
                .unwrap()
        )
    );
    assert_eq!(shown.totals.budgets, 3);
    assert_eq!(shown.totals.worse, 1);
    assert_eq!(shown.totals.learning, 2);
    for row in &shown.rows[1..] {
        assert_eq!(row.state, BudgetState::Learning, "{row:?}");
        assert!(row.change.is_none() && row.regression.is_none(), "{row:?}");
    }
    assert_eq!(shown.rows[1].path, vec!["web".to_owned()]);

    // The old file and id still answer, naming the commit that removed each, its state as
    // it stood before.
    for (file, id) in [
        ("budgets.yaml", "removed"),
        ("budgets.yaml", "renamed"),
        ("budgets.yaml", "moved"),
    ] {
        let gone = row(&history, UNIT, file, id, &window).unwrap();
        assert_eq!(gone.state, BudgetState::Worse, "{id}");
        let removed = gone.removed.as_ref().unwrap();
        assert_eq!(removed.at, generated.commit(196).committed_at, "{id}");
        assert_eq!(
            shas(&removed.commits.commits),
            vec![generated.commit(196).sha.as_str()]
        );
        assert!(!history.budget(file, id).unwrap().declared());
    }
}

/// A budget worse from commit 20, one better by 10 times noise at 50 and by 6 at 185, and
/// one steady, over 200 hourly commits.
fn windows() -> Generated {
    let mut scenario = Scenario::new(31, 200);
    scenario.budgets.push(budget(
        "old-regression",
        vec![Event::Shift { at: 20, by: 6.0 }],
    ));
    scenario.budgets.push(budget(
        "improving",
        vec![
            Event::Shift { at: 50, by: -10.0 },
            Event::Shift { at: 185, by: -6.0 },
        ],
    ));
    scenario.budgets.push(budget("steady", Vec::new()));
    scenario.generate()
}

fn states(rows: &[BudgetRow]) -> Vec<(String, BudgetState)> {
    let mut states: Vec<(String, BudgetState)> =
        rows.iter().map(|row| (row.id.clone(), row.state)).collect();
    states.sort();
    states
}

#[test]
fn the_states_of_the_rows_add_up_to_the_totals_and_the_window_changes_no_judgement() {
    let generated = windows();
    let history = analysed(&generated);
    let end = newest_time(&generated) + Duration::hours(1);
    for days in [1, 7, 60] {
        let shown = overview(&history, UNIT, &Window::days(end, days));
        let totals = shown.totals;
        assert_eq!(totals.budgets as usize, shown.rows.len(), "{days}");
        for state in BudgetState::ALL {
            let listed = shown.rows.iter().filter(|row| row.state == state).count();
            assert_eq!(totals.of(state) as usize, listed, "{days} {state:?}");
        }
        let sum: u32 = BudgetState::ALL.iter().map(|state| totals.of(*state)).sum();
        assert_eq!(sum, totals.budgets, "{days}");
        // An open regression older than the window is counted.
        assert_eq!(totals.worse, 1, "{days}");
        assert_eq!(
            states(&shown.rows),
            vec![
                ("improving".into(), BudgetState::Better),
                ("old-regression".into(), BudgetState::Worse),
                ("steady".into(), BudgetState::Normal),
            ],
            "{days}"
        );
    }
    // No open regression: the largest change inside the window.
    let improving = |days| {
        row(
            &history,
            UNIT,
            "budgets.yaml",
            "improving",
            &Window::days(end, days),
        )
        .unwrap()
        .change
        .unwrap()
    };
    let (recent, largest) = (improving(1), improving(60));
    assert!((recent.amount + 30.0).abs() < 8.0, "{recent:?}");
    assert!((largest.amount + 50.0).abs() < 8.0, "{largest:?}");

    // A window with no result inside shows the latest, with its time.
    let empty = Window::new(end + Duration::days(3), end + Duration::days(4));
    let steady = row(&history, UNIT, "budgets.yaml", "steady", &empty).unwrap();
    let last = only_budget(&history, "steady")
        .newest()
        .unwrap()
        .points
        .last()
        .unwrap();
    assert_eq!(steady.measured_at, Some(last.at()));
    assert_eq!(steady.current, last.value());
    assert!(steady.trend.is_empty());
    assert_eq!(overview(&history, UNIT, &empty).totals.worse, 1);
}

fn only_budget<'a>(history: &'a History, id: &str) -> &'a BudgetHistory {
    history.budget("budgets.yaml", id).unwrap()
}

#[test]
fn rows_of_repositories_with_other_settings_rank_by_their_own_noise_ratio() {
    let mut first = Scenario::new(37, 200);
    first
        .budgets
        .push(budget("seven", vec![Event::Shift { at: 100, by: 7.0 }]));
    first.budgets.push(budget("steady", Vec::new()));
    // Its noise is under the floor, so its shift is measured by the floor.
    let mut floor = BudgetScenario::new("at-floor", 100.0, 0.01);
    floor.events.push(Event::Shift { at: 100, by: 500.0 });
    first.budgets.push(floor);
    let first = first.generate();
    let mut second = Scenario::new(41, 200);
    second.repository = "owner/other".into();
    second
        .budgets
        .push(budget("nine", vec![Event::Shift { at: 100, by: 9.0 }]));
    let second = second.generate();
    let mut strict = AnalysisSettings::default();
    // These settings are this repository's own, beside the other's defaults.
    strict.min_noise_ratio = 4.0;
    strict.noise_floor_percent = 2.0;
    let first_history = analysed(&first);
    let second_history = analyse(&second.base, &second.saved(), None, &strict);
    let window = Window::ending(newest_time(&first) + Duration::days(10));
    let alone = overview(&second_history, "owner/other", &window);
    let mut rows = overview(&first_history, UNIT, &window).rows;
    rows.extend(alone.rows.clone());
    rank(&mut rows);
    let order: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(order, vec!["nine", "seven", "at-floor", "steady"]);
    // Each keeps the ratio its own settings gave.
    assert_eq!(rows[0].noise_ratio(), alone.rows[0].noise_ratio());
    let floored = &rows[2];
    assert_eq!(floored.baseline.as_ref().unwrap().noise, Noise::Floor);
    assert!(
        (floored.noise_ratio().unwrap() - 5.0).abs() < 0.5,
        "{floored:?}"
    );
    assert!(rows[3].noise_ratio().is_none());
}

#[test]
fn a_budget_commits_do_not_cause_has_its_shifts_by_time_and_names_only_its_limit_change() {
    let mut free = budget(
        "free-cache",
        vec![
            Event::Shift { at: 60, by: 6.0 },
            Event::Limit {
                at: 120,
                threshold: 145.0,
            },
        ],
    );
    free.commit_related = false;
    let mut generated = one(43, 200, free);
    // Commit 150's figure was taken before commit 149's: it is read in that order.
    let early = generated.commit(149).committed_at - Duration::minutes(1);
    let index = generated.measured.iter().position(|at| *at == 150).unwrap();
    let mut extras = generated.runs[index]
        .extras("budgets.yaml", "free-cache")
        .cloned()
        .unwrap_or_default();
    extras.measured_at = Some(early);
    generated.runs[index].set_extras("budgets.yaml", "free-cache", extras);
    let mut current = generated.runs.pop().unwrap();
    generated.measured.pop();
    set_value(&mut current.run.results.results[0], 10_000.0);
    let history = analyse(
        &generated.base,
        &generated.saved(),
        Some(&current),
        &AnalysisSettings::default(),
    );
    let budget = only(&history);
    let stretch = budget.newest().unwrap();
    assert!(!stretch.commit_related);
    let times: Vec<DateTime<Utc>> = stretch.points.iter().map(Point::at).collect();
    let mut sorted = times.clone();
    sorted.sort();
    assert_eq!(times, sorted);
    assert_eq!(stretch.points[149].commit, *generated.commit(150));
    assert!(
        stretch
            .steps
            .iter()
            .all(|step| step.first.is_none() && step.last.is_none())
    );
    assert!(
        stretch
            .changes
            .iter()
            .all(|found| found.suspects.commits.is_empty() && found.suspects.span.is_none())
    );
    // Its changes begin at the time of measurement.
    let shift = &stretch.changes[0];
    assert_eq!(shift.begins, shift.change.began_at);
    let [regression] = &stretch.regressions[..] else {
        panic!("{:?}", stretch.regressions);
    };
    assert_eq!(regression.state, RegressionState::Accepted);
    assert!(regression.suspects.is_none());
    assert!(names(regression.closed_by.as_ref(), generated.commit(120)));
    let shown = row(
        &history,
        UNIT,
        "budgets.yaml",
        "free-cache",
        &week(&generated),
    )
    .unwrap();
    assert!(!shown.commit_related);
    assert!(shown.suspects.is_none());
    // One new result of it is never called worse, better or flagged.
    let Standing::Judged { position, change } = &budget.current.as_ref().unwrap().standing else {
        panic!("{:?}", budget.current);
    };
    assert!(*position > 100.0);
    assert!(change.is_none());
}

/// Give `result` the value `value`, judged against its own limit.
fn set_value(result: &mut CheckResult, value: f64) {
    let (verdict, headroom, percent) = judge(result.direction, result.threshold, value);
    result.actual = Some(value);
    result.verdict = verdict;
    result.headroom = Some(headroom);
    result.headroom_percent = percent;
    result.error = None;
}

#[test]
fn figures_with_no_finite_statistics_learn_and_a_regression_past_any_percentage_is_worse() {
    let mut scenario = Scenario::new(47, 40);
    for id in ["unbounded", "tiny"] {
        let mut budget = BudgetScenario::new(id, 1.0, 0.1);
        budget.threshold = 1e300;
        scenario.budgets.push(budget);
    }
    let mut generated = scenario.generate();
    for (index, run) in generated.runs.iter_mut().enumerate() {
        let results = &mut run.run.results.results;
        set_value(
            &mut results[0],
            if index % 2 == 0 { -1.7e308 } else { 1.7e308 },
        );
        let tiny = 1e-300 * (1.0 + 0.01 * f64::from(u8::try_from(index % 3).unwrap()));
        set_value(&mut results[1], if index < 20 { tiny } else { 1e10 });
    }
    let history = analysed(&generated);
    let window = Window::ending(newest_time(&generated) + Duration::days(30));
    let shown = overview(&history, UNIT, &window);
    let unbounded = shown.rows.iter().find(|row| row.id == "unbounded").unwrap();
    assert_eq!(unbounded.state, BudgetState::Learning);
    assert!(
        unbounded
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("exceeds the largest finite number")),
        "{unbounded:?}"
    );
    assert!(unbounded.noise_ratio().is_none());
    let tiny = shown.rows.iter().find(|row| row.id == "tiny").unwrap();
    assert_eq!(tiny.state, BudgetState::Worse, "{tiny:?}");
    let regression = tiny.regression.as_ref().unwrap();
    assert!(regression.percent.is_none(), "{regression:?}");
    assert!(regression.noise_ratio.is_finite());
    // The worse one ranks first; the learning one after every row with a change.
    assert_eq!(shown.rows[0].id, "tiny");
    assert_eq!(shown.totals.worse, 1);
    assert_eq!(shown.totals.learning, 1);
}

#[test]
fn every_state_is_counted_once_and_a_lower_figure_is_worse_under_min() {
    let mut scenario = Scenario::new(59, 200);
    let mut lower = budget("lower-is-worse", vec![Event::Shift { at: 60, by: -6.0 }]);
    lower.direction = Direction::Min;
    lower.threshold = 80.0;
    scenario.budgets.push(lower);
    // Fixed past its normal level, which then moves to the better one.
    scenario.budgets.push(budget(
        "overshoot",
        vec![
            Event::Shift { at: 60, by: 6.0 },
            Event::Shift { at: 180, by: -12.0 },
        ],
    ));
    scenario.budgets.push(budget(
        "accepted",
        vec![
            Event::Shift { at: 60, by: 6.0 },
            Event::Limit {
                at: 180,
                threshold: 145.0,
            },
        ],
    ));
    scenario
        .budgets
        .push(budget("better", vec![Event::Shift { at: 180, by: -6.0 }]));
    scenario.budgets.push(budget("normal", Vec::new()));
    scenario.budgets.push(budget(
        "learning",
        vec![Event::Rename {
            at: 197,
            id: "learning-now".into(),
        }],
    ));
    let mut failing = budget("never-measured", Vec::new());
    failing.failures = 1.0;
    scenario.budgets.push(failing);
    let generated = scenario.generate();
    let history = analysed(&generated);
    let shown = overview(&history, UNIT, &week(&generated));
    assert_eq!(
        states(&shown.rows),
        vec![
            ("accepted".into(), BudgetState::Accepted),
            ("better".into(), BudgetState::Better),
            ("learning-now".into(), BudgetState::Learning),
            ("lower-is-worse".into(), BudgetState::Worse),
            ("never-measured".into(), BudgetState::Unmeasured),
            ("normal".into(), BudgetState::Normal),
            ("overshoot".into(), BudgetState::Fixed),
        ]
    );
    for state in BudgetState::ALL {
        assert_eq!(shown.totals.of(state), 1, "{state:?}");
    }
    assert_eq!(shown.totals.budgets, 7);
    let lower = shown
        .rows
        .iter()
        .find(|row| row.id == "lower-is-worse")
        .unwrap();
    assert!(lower.change.as_ref().unwrap().amount < 0.0);
    // Positive means worse: under `min`, below the baseline.
    let below = lower.baseline.as_ref().unwrap().mean - lower.current.unwrap();
    assert_eq!(lower.position.unwrap() > 0.0, below > 0.0, "{lower:?}");
    assert_eq!(lower.over_limit, Some(true));
    assert_eq!(shown.totals.over_limit, 1);
    let never = shown
        .rows
        .iter()
        .find(|row| row.id == "never-measured")
        .unwrap();
    assert!(
        never.current.is_none() && never.reason.is_some(),
        "{never:?}"
    );
    // Its regression fixed, the overshoot's normal level moved to the better step: a fix is
    // no new regression.
    let overshoot = history.budget("budgets.yaml", "overshoot").unwrap();
    assert_eq!(overshoot.newest().unwrap().regressions.len(), 1);
}

#[test]
fn states_and_changes_are_named_as_documents_name_them() {
    let names: Vec<&str> = BudgetState::ALL.iter().map(|state| state.name()).collect();
    assert_eq!(
        names,
        [
            "unmeasured",
            "learning",
            "worse",
            "fixed",
            "accepted",
            "better",
            "normal"
        ]
    );
    let names: Vec<&str> = [
        RegressionState::Open,
        RegressionState::Fixed,
        RegressionState::Accepted,
        RegressionState::MeasuredDifferently,
    ]
    .iter()
    .map(|state| state.name())
    .collect();
    assert_eq!(names, ["open", "fixed", "accepted", "measured_differently"]);
    let names: Vec<&str> = [
        Remeasure::Unit,
        Remeasure::Direction,
        Remeasure::Measure,
        Remeasure::Command,
    ]
    .iter()
    .map(|what| what.name())
    .collect();
    assert_eq!(names, ["unit", "direction", "measure", "command"]);
}

/// One budget `id` over `values.len()` hourly commits, each commit's figure the value given,
/// its limit `threshold` under `direction`.
fn exact(id: &str, values: &[f64], direction: Direction, threshold: f64) -> Generated {
    let mut scenario = Scenario::new(61, values.len());
    let mut budget = BudgetScenario::new(id, values[0], 0.0);
    budget.direction = direction;
    budget.threshold = threshold;
    scenario.budgets.push(budget);
    let mut generated = scenario.generate();
    for (run, value) in generated.runs.iter_mut().zip(values) {
        set_value(&mut run.run.results.results[0], *value);
    }
    generated
}

fn real(index: usize) -> f64 {
    f64::from(u32::try_from(index).unwrap())
}

/// At 100 with noise held to the floor (1), creeping up by 2.4 over commits 60 to 89, held
/// there, up to 106 at 130 and down to `last` at 160.
fn small_creep(last: f64) -> Generated {
    let values: Vec<f64> = (0..200)
        .map(|at| {
            let jitter = if at % 2 == 0 { 0.3 } else { -0.3 };
            let level = match at {
                0..60 => 100.0,
                60..90 => 100.0 + 2.4 * real(at - 60) / 30.0,
                90..130 => 102.4,
                130..160 => 106.0,
                _ => last,
            };
            level + jitter
        })
        .collect();
    exact("small-creep", &values, Direction::Max, 1000.0)
}

#[test]
fn one_opened_by_a_gradual_move_under_min_noise_ratio_is_fixed_only_within_half_of_it() {
    // 1.8 times noise above normal: within min_noise_ratio, but not within half of it.
    let history = analysed(&small_creep(101.8));
    let stretch = only(&history).newest().unwrap();
    let opening = &stretch.changes[0];
    assert_eq!(opening.change.kind, ChangeKind::Gradual);
    assert!(opening.change.noise_ratio < 3.0, "{opening:?}");
    let [regression] = &stretch.regressions[..] else {
        panic!("{:?}", stretch.regressions);
    };
    assert_eq!(regression.state, RegressionState::Open);
    assert!(regression.gradual);
    // Its size is the gradual move's own, larger than from the normal level to now.
    let baseline = stretch.steps.last().unwrap().mean - regression.normal.mean;
    assert!(baseline < opening.change.amount, "{stretch:?}");
    // The very same figure, carried over.
    assert_eq!(regression.amount.to_bits(), opening.change.amount.to_bits());
    assert_eq!(regression.percent, opening.change.percent);

    // Within half of it, it is fixed.
    let generated = small_creep(101.2);
    let history = analysed(&generated);
    let [regression] = regressions(&history) else {
        panic!("{:?}", regressions(&history));
    };
    assert_eq!(regression.state, RegressionState::Fixed);
    assert!(names(regression.closed_by.as_ref(), generated.commit(160)));
}

#[test]
fn under_min_a_lowered_limit_accepts_only_with_the_baseline_at_or_above_it() {
    for (threshold, accepted) in [(65.0, true), (75.0, false), (90.0, false)] {
        let mut lower = budget(
            "lower",
            vec![
                Event::Shift { at: 60, by: -6.0 },
                Event::Limit { at: 120, threshold },
            ],
        );
        lower.direction = Direction::Min;
        lower.threshold = 80.0;
        let generated = one(67, 200, lower);
        let history = analysed(&generated);
        let [regression] = regressions(&history) else {
            panic!("{threshold}: {:?}", regressions(&history));
        };
        if accepted {
            assert_eq!(regression.state, RegressionState::Accepted, "{threshold}");
            assert!(names(regression.closed_by.as_ref(), generated.commit(120)));
        } else {
            assert_eq!(regression.state, RegressionState::Open, "{threshold}");
        }
    }
}

#[test]
fn a_change_of_what_is_measured_names_everything_it_changed() {
    for (events, changed) in [
        (
            vec![Event::Direction {
                at: 130,
                direction: Direction::Min,
            }],
            vec![Remeasure::Direction],
        ),
        (
            vec![Event::Measure {
                at: 130,
                measure: onebudgetspec_core::Measure::Elapsed,
            }],
            vec![Remeasure::Measure],
        ),
        (
            vec![
                Event::Unit {
                    at: 130,
                    unit: "ms".into(),
                    factor: 1000.0,
                },
                Event::Command {
                    at: 130,
                    command: vec!["node".into(), "measure-v2.js".into()],
                },
            ],
            vec![Remeasure::Unit, Remeasure::Command],
        ),
    ] {
        let generated = one(71, 200, budget("changed", events));
        let history = analysed(&generated);
        let after = only(&history).newest().unwrap();
        let remeasured = after.remeasured.as_ref().unwrap();
        assert_eq!(remeasured.changed, changed);
        assert_eq!(remeasured.from.measure_unit, "s");
        assert_eq!(remeasured.from.direction, Direction::Max);
        assert_eq!(remeasured.at, generated.commit(130).committed_at);
        assert!(remeasured.regression.is_none());
    }
}

#[test]
fn rows_with_the_same_ratio_rank_by_unit_then_id_then_file() {
    let mut scenario = Scenario::new(73, 60);
    let mut moved = budget("steady", Vec::new());
    moved.file = "web/budgets.yaml".into();
    scenario.budgets.push(moved);
    scenario.budgets.push(budget("steady", Vec::new()));
    scenario.budgets.push(budget("another", Vec::new()));
    let generated = scenario.generate();
    let history = analysed(&generated);
    let window = week(&generated);
    let mut rows = overview(&history, "b-repo", &window).rows;
    rows.extend(overview(&history, "a-repo", &window).rows);
    rank(&mut rows);
    let order: Vec<(&str, &str, &str)> = rows
        .iter()
        .map(|row| (row.unit.as_str(), row.id.as_str(), row.file.as_str()))
        .collect();
    assert_eq!(
        order,
        vec![
            ("a-repo", "another", "budgets.yaml"),
            ("a-repo", "steady", "budgets.yaml"),
            ("a-repo", "steady", "web/budgets.yaml"),
            ("b-repo", "another", "budgets.yaml"),
            ("b-repo", "steady", "budgets.yaml"),
            ("b-repo", "steady", "web/budgets.yaml"),
        ]
    );
}

#[test]
fn a_row_shows_the_latest_result_its_window_holds_else_the_latest_before_else_the_latest() {
    let generated = one(
        79,
        200,
        budget("timed", vec![Event::Shift { at: 100, by: 8.0 }]),
    );
    let history = analysed(&generated);
    let points = &only(&history).newest().unwrap().points;
    let at = |commit: usize| points[commit].at();
    let shown = |window: Window| row(&history, UNIT, "budgets.yaml", "timed", &window).unwrap();

    // A window in the past shows the latest result inside it, and the step it belongs to.
    let past = shown(Window::new(at(40), at(80)));
    assert_eq!(past.measured_at, Some(at(80)));
    assert_eq!(past.current, points[80].value());
    // Between two results, the latest before its end.
    let between = shown(Window::new(
        at(80) + Duration::minutes(1),
        at(81) - Duration::minutes(1),
    ));
    assert_eq!(between.measured_at, Some(at(80)));
    assert!(between.trend.is_empty());
    // The window never hides the regression open since commit 100.
    assert_eq!(between.state, BudgetState::Worse);
    assert_eq!(
        between.change.unwrap().began_at,
        generated.commit(100).committed_at
    );
    // Before every result, the latest of all.
    let before = shown(Window::new(
        at(0) - Duration::days(3),
        at(0) - Duration::days(2),
    ));
    assert_eq!(before.measured_at, Some(at(199)));

    // The newest step is the baseline and the one before it is given; one step has none.
    let now = shown(week(&generated));
    let stretch = only(&history).newest().unwrap();
    assert_eq!(now.baseline.as_ref(), stretch.steps.last());
    assert_eq!(now.previous.as_ref(), stretch.steps.first());
    let steady = one(79, 200, budget("timed", Vec::new()));
    let steady_history = analysed(&steady);
    let steady_row = row(
        &steady_history,
        UNIT,
        "budgets.yaml",
        "timed",
        &week(&steady),
    )
    .unwrap();
    assert!(steady_row.baseline.is_some() && steady_row.previous.is_none());
}

#[test]
fn a_row_carries_its_links_samples_and_a_trend_of_at_most_60_points_inside_its_window() {
    let mut linked = budget("linked", vec![Event::Shift { at: 100, by: 8.0 }]);
    linked.link = true;
    linked.samples = 3;
    let mut generated = one(83, 200, linked);
    let dashboard =
        onebudgetspec_core::measured::Link::new("https://example.test/dashboard", "dashboard")
            .unwrap();
    for run in &mut generated.runs {
        let mut extras = onebudgetspec_core::measured::BudgetExtras::default();
        extras.link = Some(dashboard.clone());
        run.set_budget_extras("budgets.yaml", "linked", extras);
    }
    let history = analysed(&generated);
    let stretch = only(&history).newest().unwrap();
    let newest = stretch.points.last().unwrap();
    let window = week(&generated);
    let shown = row(&history, UNIT, "budgets.yaml", "linked", &window).unwrap();
    assert_eq!(shown.link.as_ref(), Some(&dashboard));
    assert_eq!(shown.result_link.as_ref(), newest.link.as_ref());
    assert!(
        shown
            .result_link
            .as_ref()
            .unwrap()
            .url()
            .contains(&newest.commit.sha)
    );
    let samples = shown.samples.unwrap();
    assert_eq!(samples.count, 3);
    assert!(samples.low <= samples.high);
    assert_eq!(Some(samples), newest.samples);

    // 168 results inside the week, spread over 60 points, its first and newest kept.
    let inside: Vec<_> = stretch
        .points
        .iter()
        .filter(|point| window.contains(point.at()))
        .collect();
    assert!(inside.len() > 60);
    assert_eq!(shown.trend.len(), 60);
    assert_eq!(shown.trend[0].at, inside[0].at());
    assert_eq!(shown.trend[59].at, newest.at());
    for point in &shown.trend {
        let held = stretch
            .points
            .iter()
            .find(|held| held.at() == point.at)
            .unwrap();
        assert_eq!(Some(point.value), held.value());
        assert_eq!(point.step, held.step);
    }
    assert!(shown.trend.windows(2).all(|pair| pair[0].at < pair[1].at));
    assert_eq!(shown.trend[59].step, Some(1));
    // A day holds fewer than 60: all of them.
    let day = row(
        &history,
        UNIT,
        "budgets.yaml",
        "linked",
        &Window::days(window.until, 1),
    )
    .unwrap();
    assert_eq!(day.trend.len(), 24);
}

#[test]
fn a_result_whose_difference_from_its_baseline_is_not_finite_has_no_position() {
    // Two finite levels a finite distance apart, the newer the baseline; a window over the
    // older one shows its result at commit 20, further from the baseline than the largest
    // finite number.
    let values: Vec<f64> = (0..80)
        .map(|at| {
            let jitter = if at % 2 == 0 { 1e305 } else { -1e305 };
            match at {
                20 => -0.95e308,
                0..40 => -0.85e308 + jitter,
                _ => 0.85e308 + jitter,
            }
        })
        .collect();
    let generated = exact("far", &values, Direction::Max, 1e300);
    let history = analysed(&generated);
    let at = only(&history).newest().unwrap().points[20].at();
    let window = Window::new(at - Duration::minutes(1), at + Duration::minutes(1));
    let shown = row(&history, UNIT, "budgets.yaml", "far", &window).unwrap();
    assert_eq!(
        shown.baseline.as_ref().map(|step| step.mean > 0.0),
        Some(true),
        "{shown:?}"
    );
    assert_eq!(shown.current, Some(-0.95e308));
    assert!(shown.position.is_none(), "{shown:?}");
    // The other results of the older level have a position.
    let other = only(&history).newest().unwrap().points[21].at();
    let window = Window::new(other - Duration::minutes(1), other + Duration::minutes(1));
    let shown = row(&history, UNIT, "budgets.yaml", "far", &window).unwrap();
    assert!(
        shown.position.is_some_and(|position| position < 0.0),
        "{shown:?}"
    );
}

#[test]
fn of_two_changes_of_equal_size_inside_the_window_the_newest_is_shown() {
    // Under `min` each doubling is better; both are 100 times the floor of the level left.
    let values: Vec<f64> = (0..120)
        .map(|at| match at {
            0..40 => 128.0,
            40..80 => 256.0,
            _ => 512.0,
        })
        .collect();
    let generated = exact("doubling", &values, Direction::Min, 1.0);
    let history = analysed(&generated);
    let stretch = only(&history).newest().unwrap();
    let [first, second] = &stretch.changes[..] else {
        panic!("{:?}", stretch.changes);
    };
    assert_eq!(
        first.change.noise_ratio.to_bits(),
        second.change.noise_ratio.to_bits()
    );
    let window = Window::ending(newest_time(&generated) + Duration::hours(1));
    let shown = row(&history, UNIT, "budgets.yaml", "doubling", &window).unwrap();
    assert_eq!(shown.state, BudgetState::Better);
    assert_eq!(shown.change.as_ref(), Some(&second.change));
    assert!(names(shown.suspects.as_ref(), generated.commit(80)));
}

#[test]
fn a_window_reaching_past_the_earliest_time_starts_there() {
    let until = DateTime::<Utc>::MIN_UTC + Duration::days(1);
    let window = Window::days(until, u32::MAX);
    assert_eq!(window.since, DateTime::<Utc>::MIN_UTC);
    assert_eq!(window.until, until);
}

#[test]
fn a_budget_no_base_run_holds_has_no_row() {
    let generated = one(89, 60, budget("held", Vec::new()));
    let history = analysed(&generated);
    let window = week(&generated);
    assert!(row(&history, UNIT, "budgets.yaml", "held", &window).is_some());
    assert!(row(&history, UNIT, "budgets.yaml", "unknown", &window).is_none());
    assert!(row(&history, UNIT, "other/budgets.yaml", "held", &window).is_none());
}

#[test]
fn a_fix_of_a_budget_commits_do_not_cause_is_dated_by_measurement_and_names_no_commit() {
    let mut free = budget(
        "free-fixed",
        vec![Event::Shift { at: 60, by: 6.0 }, Event::Fix { at: 140 }],
    );
    free.commit_related = false;
    let generated = one(97, 200, free);
    let history = analysed(&generated);
    let stretch = only(&history).newest().unwrap();
    let [regression] = &stretch.regressions[..] else {
        panic!("{:?}", stretch.regressions);
    };
    assert_eq!(regression.state, RegressionState::Fixed);
    assert!(regression.closed_by.is_none() && regression.suspects.is_none());
    // Its fix began at the time of measurement, not at its commit's time.
    assert_eq!(regression.closed_at, Some(stretch.points[140].at()));
    assert_ne!(
        regression.closed_at,
        Some(generated.commit(140).committed_at)
    );
    assert_eq!(regression.opened_at, stretch.points[60].at());
}

#[test]
fn a_substantial_improvement_becomes_the_normal_level_a_later_regression_is_held_against() {
    for (what, events, normal) in [
        (
            "after a fix past it",
            vec![
                Event::Shift { at: 40, by: 6.0 },
                Event::Shift { at: 100, by: -12.0 },
                Event::Shift { at: 160, by: 7.0 },
            ],
            70.0,
        ),
        (
            "with nothing open",
            vec![
                Event::Shift { at: 60, by: -8.0 },
                Event::Shift { at: 130, by: 6.0 },
            ],
            60.0,
        ),
    ] {
        let generated = one(101, 220, budget("improved", events));
        let history = analysed(&generated);
        // Held against the old level, the last step would be no regression at all.
        let latest = regressions(&history).last().unwrap();
        assert_eq!(latest.state, RegressionState::Open, "{what}");
        assert!(
            (latest.normal.mean - normal).abs() < 3.0,
            "{what}: {latest:?}"
        );
    }
}

#[test]
fn a_stretch_spans_its_commits_times_or_for_a_budget_commits_do_not_cause_its_measurements() {
    for commit_related in [true, false] {
        let mut held = budget(
            "spanned",
            vec![Event::Unit {
                at: 100,
                unit: "ms".into(),
                factor: 1000.0,
            }],
        );
        held.commit_related = commit_related;
        let generated = one(103, 160, held);
        let history = analysed(&generated);
        let [before, after] = &only(&history).stretches[..] else {
            panic!("{:?}", only(&history).stretches);
        };
        let spans = [(before, 0, 99), (after, 100, 159)];
        for (stretch, first, last) in spans {
            let expected = if commit_related {
                (
                    generated.commit(first).committed_at,
                    generated.commit(last).committed_at,
                )
            } else {
                (
                    stretch.points.first().unwrap().at(),
                    stretch.points.last().unwrap().at(),
                )
            };
            assert_eq!((stretch.from, stretch.to), expected, "{commit_related}");
        }
        if !commit_related {
            assert_ne!(before.from, generated.commit(0).committed_at);
        }
    }
}

#[test]
fn a_budget_only_the_current_run_holds_is_unjudged_and_has_no_row() {
    let mut scenario = Scenario::new(101, 120);
    scenario.budgets.push(budget("held", Vec::new()));
    scenario.budgets.push(budget("added", Vec::new()));
    let mut generated = scenario.generate();
    let current = generated.runs.pop().unwrap();
    generated.measured.pop();
    for run in &mut generated.runs {
        run.run.catalog.retain(|listed| listed.id != "added");
        run.run
            .results
            .results
            .retain(|result| result.id != "added");
    }
    let history = analyse(
        &generated.base,
        &generated.saved(),
        Some(&current),
        &AnalysisSettings::default(),
    );
    let added = history.budget("budgets.yaml", "added").unwrap();
    assert!(added.stretches.is_empty() && added.newest().is_none());
    assert!(!added.declared());
    let Standing::Unjudged { reason } = &added.current.as_ref().unwrap().standing else {
        panic!("{:?}", added.current);
    };
    assert!(!reason.is_empty());
    let window = week(&generated);
    assert!(row(&history, UNIT, "budgets.yaml", "added", &window).is_none());
    let shown = overview(&history, UNIT, &window);
    let ids: Vec<&str> = shown.rows.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(ids, vec!["held"]);
    assert_eq!(shown.totals.budgets, 1);
    assert!(row(&history, UNIT, "budgets.yaml", "held", &window).is_some());
}

#[test]
fn a_limit_loosened_after_a_gradual_regression_began_and_before_the_step_showing_it_accepts_it() {
    let generated = one(
        13,
        200,
        budget(
            "gradual",
            vec![
                Event::Gradual {
                    from: 60,
                    commits: 40,
                    by: 5.0,
                },
                Event::Limit {
                    at: 50,
                    threshold: 145.0,
                },
            ],
        ),
    );
    let history = analysed(&generated);
    let stretch = only(&history).newest().unwrap();
    let loosened = generated.commit(50).committed_at;
    // The step that shows it begins after the loosening.
    assert!(stretch.steps[1].from > loosened, "{:?}", stretch.steps);
    let [accepted, again] = &stretch.regressions[..] else {
        panic!("{:?}", stretch.regressions);
    };
    assert_eq!(accepted.state, RegressionState::Accepted, "{accepted:?}");
    assert!(accepted.gradual, "{accepted:?}");
    assert!(accepted.opened_at <= loosened, "{accepted:?}");
    assert!(names(accepted.closed_by.as_ref(), generated.commit(50)));
    assert_eq!(accepted.closed_at, Some(loosened));
    let limit = accepted.limit.unwrap();
    assert_eq!((limit.from, limit.to), (120.0, 145.0));
    // The move goes on past the accepted level, so that one loosening accepts no more.
    assert_eq!(again.state, RegressionState::Open, "{again:?}");
    assert!(again.normal.mean > accepted.normal.mean, "{again:?}");
    assert!(
        again.limit.is_none() && again.closed_by.is_none(),
        "{again:?}"
    );
}

#[test]
fn one_loosening_accepts_one_regression_and_not_the_next_from_the_accepted_level() {
    let generated = one(
        13,
        200,
        budget(
            "twice",
            vec![
                Event::Shift { at: 60, by: 2.0 },
                Event::Limit {
                    at: 90,
                    threshold: 145.0,
                },
                Event::Shift { at: 120, by: 2.0 },
            ],
        ),
    );
    let history = analysed(&generated);
    let [accepted, again] = regressions(&history) else {
        panic!("{:?}", regressions(&history));
    };
    assert_eq!(accepted.state, RegressionState::Accepted, "{accepted:?}");
    assert!(names(accepted.closed_by.as_ref(), generated.commit(90)));
    // Its span reaches back before the loosening, which it has already spent.
    let span = again.suspects.as_ref().unwrap().span.as_ref().unwrap();
    assert!(span.first.committed_at < generated.commit(90).committed_at);
    assert_eq!(again.state, RegressionState::Open, "{again:?}");
    assert!(
        again.limit.is_none() && again.closed_by.is_none(),
        "{again:?}"
    );
    assert!(again.normal.mean > accepted.normal.mean, "{again:?}");
}

#[test]
fn a_change_after_unmeasured_commits_begins_at_the_first_commit_after_the_measurement_before() {
    let mut scenario = Scenario::new(107, 160);
    scenario
        .budgets
        .push(budget("gapped", vec![Event::Shift { at: 80, by: 6.0 }]));
    scenario.unmeasured.extend([77, 78, 79]);
    let generated = scenario.generate();
    let history = analysed(&generated);
    let stretch = only(&history).newest().unwrap();
    let [change] = &stretch.changes[..] else {
        panic!("{:?}", stretch.changes);
    };
    let [regression] = &stretch.regressions[..] else {
        panic!("{:?}", stretch.regressions);
    };
    // Commit 76 is the measurement before; the change may have begun at any commit since.
    let first = generated.commit(77).committed_at;
    assert_eq!(change.begins, first);
    assert_eq!(regression.opened_at, first);
    assert_ne!(regression.opened_at, generated.commit(80).committed_at);
    let suspects: Vec<&Commit> = (77..=80).map(|at| generated.commit(at)).collect();
    assert_eq!(change.suspects.commits.iter().collect::<Vec<_>>(), suspects);
}

#[test]
fn a_missing_result_of_a_budget_commits_do_not_cause_is_placed_by_its_commits_time() {
    let mut free = budget("free-missing", Vec::new());
    free.commit_related = false;
    let mut generated = one(109, 120, free);
    for at in [30, 31, 90] {
        drop_result(&mut generated, at, "free-missing");
    }
    let history = analysed(&generated);
    let stretch = only(&history).newest().unwrap();
    let absent: Vec<&Point> = stretch
        .points
        .iter()
        .filter(|point| point.value().is_none())
        .collect();
    let commits: Vec<&Commit> = absent.iter().map(|point| &point.commit).collect();
    assert_eq!(
        commits,
        vec![
            generated.commit(30),
            generated.commit(31),
            generated.commit(90)
        ]
    );
    for point in &absent {
        assert_eq!(point.at(), point.commit.committed_at, "{point:?}");
    }
    // Every point, with a value or without, is in the order of its time.
    let times: Vec<DateTime<Utc>> = stretch.points.iter().map(Point::at).collect();
    assert!(times.is_sorted(), "{times:?}");
    let measured = stretch
        .points
        .iter()
        .find(|point| point.value().is_some())
        .unwrap();
    assert_ne!(measured.at(), measured.commit.committed_at);
}

#[test]
fn a_gradual_move_of_a_budget_commits_do_not_cause_is_dated_by_measurement_and_names_no_commit() {
    let mut free = budget(
        "free-creeping",
        vec![Event::Gradual {
            from: 60,
            commits: 100,
            by: 5.0,
        }],
    );
    free.commit_related = false;
    let generated = one(13, 200, free);
    let history = analysed(&generated);
    let stretch = only(&history).newest().unwrap();
    let gradual = stretch
        .changes
        .iter()
        .find(|found| found.change.kind == ChangeKind::Gradual)
        .unwrap_or_else(|| panic!("{:?}", stretch.changes));
    assert!(gradual.change.amount > 0.0, "{gradual:?}");
    // It begins at the time its first point was measured, not at that point's commit time.
    let first = stretch
        .points
        .iter()
        .find(|point| point.at() == gradual.begins)
        .unwrap_or_else(|| panic!("{gradual:?}"));
    assert_eq!(gradual.begins, gradual.change.began_at);
    assert_ne!(gradual.begins, first.commit.committed_at, "{first:?}");
    assert!(
        gradual.suspects.commits.is_empty() && gradual.suspects.span.is_none(),
        "{gradual:?}"
    );
    let [regression] = &stretch.regressions[..] else {
        panic!("{:?}", stretch.regressions);
    };
    assert_eq!(regression.state, RegressionState::Open);
    assert!(regression.gradual, "{regression:?}");
    assert!(regression.suspects.is_none(), "{regression:?}");
    let shown = row(
        &history,
        UNIT,
        "budgets.yaml",
        "free-creeping",
        &week(&generated),
    )
    .unwrap();
    assert_eq!(shown.state, BudgetState::Worse);
    assert!(!shown.commit_related && shown.suspects.is_none());
    assert_eq!(shown.change.as_ref().unwrap().kind, ChangeKind::Gradual);
}

#[test]
fn a_regression_already_fixed_or_accepted_is_kept_as_it_closed_when_what_is_measured_changes() {
    for (what, closing, closed_at) in [
        (RegressionState::Fixed, Event::Fix { at: 100 }, 100),
        (
            RegressionState::Accepted,
            Event::Limit {
                at: 90,
                threshold: 145.0,
            },
            90,
        ),
    ] {
        let generated = one(
            23,
            200,
            budget(
                "closed-then-remeasured",
                vec![
                    Event::Shift { at: 60, by: 6.0 },
                    closing,
                    Event::Unit {
                        at: 130,
                        unit: "ms".into(),
                        factor: 1000.0,
                    },
                ],
            ),
        );
        let history = analysed(&generated);
        let budget = only(&history);
        let [before, after] = &budget.stretches[..] else {
            panic!("{what:?}: {:?}", budget.stretches);
        };
        let [regression] = &before.regressions[..] else {
            panic!("{what:?}: {:?}", before.regressions);
        };
        // It keeps the state, time and commit it closed with, not the remeasurement's.
        assert_eq!(regression.state, what);
        assert_eq!(
            regression.closed_at,
            Some(generated.commit(closed_at).committed_at),
            "{what:?}"
        );
        assert!(
            names(regression.closed_by.as_ref(), generated.commit(closed_at)),
            "{what:?}"
        );
        assert!(
            !names(regression.closed_by.as_ref(), generated.commit(130)),
            "{what:?}"
        );
        // The change of measurement closed nothing.
        let remeasured = after.remeasured.as_ref().unwrap();
        assert_eq!(remeasured.changed, vec![Remeasure::Unit]);
        assert!(remeasured.regression.is_none(), "{what:?}: {remeasured:?}");
        let shown = row(
            &history,
            UNIT,
            "budgets.yaml",
            "closed-then-remeasured",
            &week(&generated),
        )
        .unwrap();
        assert!(
            shown.remeasured.as_ref().unwrap().regression.is_none(),
            "{what:?}"
        );
        assert_eq!(overview(&history, UNIT, &week(&generated)).totals.worse, 0);
    }
}

#[test]
fn a_row_of_a_regression_from_exactly_zero_shows_its_change_from_zero_with_no_percentage() {
    for (start, from_zero) in [(0.0, true), (100.0, false)] {
        let values: Vec<f64> = (0..100)
            .map(|at| if at < 60 { start } else { start + 3.0 })
            .collect();
        let generated = exact("errors", &values, Direction::Max, 1000.0);
        let history = analysed(&generated);
        let regression = open_regression(only(&history))
            .unwrap_or_else(|| panic!("{start}: {:?}", regressions(&history)));
        assert!(names(regression.suspects.as_ref(), generated.commit(60)));
        let shown = overview(&history, UNIT, &week(&generated));
        assert_eq!(shown.totals.worse, 1, "{start}");
        let [row] = &shown.rows[..] else {
            panic!("{start}: {:?}", shown.rows);
        };
        assert_eq!(row.state, BudgetState::Worse, "{start}");
        let change = row.change.as_ref().unwrap();
        assert_eq!(change.from_zero, from_zero, "{start}: {change:?}");
        assert_eq!(change.began_at, regression.opened_at);
        assert!((change.amount - 3.0).abs() < 1e-9, "{change:?}");
        assert_eq!(change.percent.is_none(), from_zero, "{change:?}");
    }
}
