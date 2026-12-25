//! One change's result judged by `history::change` over generated saved histories: before it
//! lands, against the base as it stood then; after, followed until the base confirms, fixes,
//! accepts, measures differently or does not bear it out.

use onebudgetspec_core::config::{Analysis, Sources};
use onebudgetspec_core::history::{
    self, AnalysisSettings, BudgetQuery, BudgetRow, BudgetState, ChangeKind, ChangeQuery,
    ChangeState, HistoryChange, HistorySetup, ListQuery, Reader, RegressionState, Remeasure,
    SavedRuns, ShiftsQuery, Window, analyse, change, overview,
};
use onebudgetspec_core::measured::MeasuredRun;
use onebudgetspec_core::testing::{BudgetScenario, Event, Generated, Scenario};
use onebudgetspec_core::{Direction, Verdict, judge};

const UNIT: &str = "owner/repo";

/// A budget at 100 with noise 2, its limit 140, and `events`.
fn budget(id: &str, events: Vec<Event>) -> BudgetScenario {
    let mut budget = BudgetScenario::new(id, 100.0, 2.0);
    budget.threshold = 140.0;
    budget.events = events;
    budget
}

fn generate(seed: u64, commits: usize, budgets: Vec<BudgetScenario>) -> Generated {
    let mut scenario = Scenario::new(seed, commits);
    scenario.budgets = budgets;
    scenario.generate()
}

/// The pull request run of `head`, made from base commit `at`'s run: each `(id, value)`
/// measured anew and each `(id, limit)` declared anew.
fn pull_request(
    generated: &Generated,
    at: usize,
    head: &str,
    values: &[(&str, f64)],
    limits: &[(&str, f64)],
) -> MeasuredRun {
    let mut run = generated.run_at(at).expect("measured").clone();
    head.clone_into(&mut run.run.head_sha);
    run.run.run_id = format!("{head}-run");
    for budget in &mut run.run.catalog {
        if let Some((_, limit)) = limits.iter().find(|(id, _)| *id == budget.id) {
            budget.threshold = *limit;
        }
    }
    for result in &mut run.run.results.results {
        if let Some((_, limit)) = limits.iter().find(|(id, _)| *id == result.id) {
            result.threshold = *limit;
        }
        let value = values
            .iter()
            .find(|(id, _)| *id == result.id)
            .map(|(_, value)| *value)
            .or(result.actual)
            .expect("a value");
        let (verdict, headroom, percent) = judge(result.direction, result.threshold, value);
        result.actual = Some(value);
        result.verdict = verdict;
        result.headroom = Some(headroom);
        result.headroom_percent = percent;
        result.error = None;
    }
    run
}

fn with(generated: &Generated, run: &MeasuredRun) -> SavedRuns {
    let mut saved = generated.saved();
    saved.add("pull request", run.clone());
    saved
}

fn asked(saved: &SavedRuns, generated: &Generated, query: &ChangeQuery) -> HistoryChange {
    change(&generated.base, saved, query, &Analysis::default(), UNIT)
}

fn row<'a>(document: &'a HistoryChange, id: &str) -> &'a BudgetRow {
    document
        .rows
        .iter()
        .find(|row| row.id == id)
        .unwrap_or_else(|| panic!("no row {id} in {:?}", document.rows))
}

#[test]
fn before_landing_an_adverse_result_outside_its_range_reads_worse_and_counts() {
    let generated = generate(
        5,
        60,
        vec![budget("build", vec![]), budget("steady", vec![])],
    );
    let run = pull_request(&generated, 59, "pr", &[("build", 130.0)], &[]);
    let saved = with(&generated, &run);
    let document = asked(&saved, &generated, &ChangeQuery::new("pr/1").head("pr"));
    assert_eq!(document.state, ChangeState::Measured);
    let build = row(&document, "build");
    assert_eq!(build.state, BudgetState::Worse);
    let change = build.change.as_ref().expect("a change");
    assert_eq!(change.kind, ChangeKind::Result);
    let step = build.baseline.as_ref().expect("a baseline");
    assert!(130.0 > step.high, "{step:?}");
    assert_eq!(build.current, Some(130.0));
    assert_eq!(row(&document, "steady").state, BudgetState::Normal);
    assert_eq!(document.totals.worse, 1);
    // The result's own commit is never in the base it is judged by.
    assert!(
        document
            .rows
            .iter()
            .all(|row| row.trend.len() <= 60 && row.measured_at.is_some())
    );
}

#[test]
fn a_head_with_no_result_is_pending_and_an_invalid_one_unavailable() {
    let generated = generate(5, 30, vec![budget("build", vec![])]);
    let saved = generated.saved();
    let pending = asked(
        &saved,
        &generated,
        &ChangeQuery::new("pr/2").head("nothing"),
    );
    assert_eq!(pending.state, ChangeState::Pending);
    assert!(pending.rows.is_empty());
    let mut run = pull_request(&generated, 29, "bad", &[], &[]);
    run.run.results.results[0].verdict = Verdict::Over;
    let saved = with(&generated, &run);
    let unavailable = asked(&saved, &generated, &ChangeQuery::new("pr/3").head("bad"));
    assert_eq!(unavailable.state, ChangeState::Unavailable);
    assert!(
        unavailable.reason.as_deref().unwrap().contains("not valid"),
        "{unavailable:?}"
    );
}

#[test]
fn a_change_loosening_its_limit_enough_is_accepted_and_over_it_still_worse() {
    let generated = generate(7, 60, vec![budget("build", vec![])]);
    let loosened = pull_request(
        &generated,
        59,
        "pr",
        &[("build", 150.0)],
        &[("build", 160.0)],
    );
    let saved = with(&generated, &loosened);
    let document = asked(&saved, &generated, &ChangeQuery::new("pr/4").head("pr"));
    let accepted = row(&document, "build");
    assert_eq!(accepted.state, BudgetState::Accepted);
    let regression = accepted.regression.as_ref().unwrap();
    assert_eq!(regression.state, RegressionState::Accepted);
    let limit = regression.limit.unwrap();
    assert_eq!((limit.from, limit.to), (140.0, 160.0));
    assert_eq!(regression.closed_by.as_ref().unwrap().commits[0].sha, "pr");
    assert_eq!(document.totals.worse, 0);

    let short = pull_request(
        &generated,
        59,
        "pr",
        &[("build", 150.0)],
        &[("build", 145.0)],
    );
    let saved = with(&generated, &short);
    let document = asked(&saved, &generated, &ChangeQuery::new("pr/4").head("pr"));
    assert_eq!(row(&document, "build").state, BudgetState::Worse);
}

#[test]
fn a_change_lowering_a_minimums_limit_enough_is_accepted_and_under_it_still_worse() {
    let mut floor = budget("build", vec![]);
    floor.direction = onebudgetspec_core::Direction::Min;
    floor.threshold = 60.0;
    let generated = generate(7, 60, vec![floor]);
    let loosened = pull_request(&generated, 59, "pr", &[("build", 50.0)], &[("build", 40.0)]);
    let saved = with(&generated, &loosened);
    let document = asked(&saved, &generated, &ChangeQuery::new("pr/4").head("pr"));
    let accepted = row(&document, "build");
    assert_eq!(accepted.state, BudgetState::Accepted);
    let regression = accepted.regression.as_ref().unwrap();
    assert_eq!(regression.state, RegressionState::Accepted);
    let limit = regression.limit.unwrap();
    assert_eq!((limit.from, limit.to), (60.0, 40.0));
    assert_eq!(document.totals.worse, 0);

    let short = pull_request(&generated, 59, "pr", &[("build", 50.0)], &[("build", 55.0)]);
    let saved = with(&generated, &short);
    let document = asked(&saved, &generated, &ChangeQuery::new("pr/4").head("pr"));
    assert_eq!(row(&document, "build").state, BudgetState::Worse);
    assert_eq!(document.totals.worse, 1);
}

#[test]
fn a_change_of_unit_reads_learning_and_closes_the_open_regression() {
    let generated = generate(
        9,
        60,
        vec![budget("build", vec![Event::Shift { at: 30, by: 10.0 }])],
    );
    let mut run = pull_request(&generated, 59, "pr", &[("build", 0.12)], &[]);
    run.run.catalog[0].unit = "ks".into();
    run.run.results.results[0].unit = "ks".into();
    let saved = with(&generated, &run);
    let document = asked(&saved, &generated, &ChangeQuery::new("pr/5").head("pr"));
    let build = row(&document, "build");
    assert_eq!(build.state, BudgetState::Learning);
    assert!(build.baseline.is_none() && build.change.is_none());
    let remeasured = build.remeasured.as_ref().unwrap();
    assert_eq!(remeasured.changed, vec![Remeasure::Unit]);
    assert_eq!(remeasured.from.measure_unit, "s");
    let closed = remeasured.regression.as_ref().unwrap();
    assert_eq!(closed.state, RegressionState::MeasuredDifferently);
    assert_eq!(
        closed
            .suspects
            .as_ref()
            .unwrap()
            .commits
            .last()
            .unwrap()
            .sha,
        generated.commit(30).sha
    );
    assert!(build.regression.is_none());
}

#[test]
fn a_change_removing_a_worse_budget_lists_it_in_no_row() {
    let generated = generate(
        11,
        60,
        vec![
            budget("build", vec![Event::Shift { at: 30, by: 10.0 }]),
            budget("steady", vec![]),
        ],
    );
    let mut run = pull_request(&generated, 59, "pr", &[], &[]);
    run.run.catalog.retain(|budget| budget.id != "build");
    run.run
        .results
        .results
        .retain(|result| result.id != "build");
    let saved = with(&generated, &run);
    let document = asked(&saved, &generated, &ChangeQuery::new("pr/6").head("pr"));
    assert_eq!(document.rows.len(), 1);
    let [removed] = document.removed.as_slice() else {
        panic!("{:?}", document.removed);
    };
    assert_eq!(removed.id, "build");
    assert_eq!(removed.measure_unit, "s");
    assert!(removed.regression.is_open());
    assert_eq!(document.totals.budgets, 1);
}

#[test]
fn after_landing_a_confirmed_regression_stays_worse_and_a_fixed_one_reads_fixed() {
    let generated = generate(
        13,
        80,
        vec![
            budget("kept", vec![Event::Shift { at: 40, by: 10.0 }]),
            budget(
                "fixed",
                vec![Event::Shift { at: 40, by: 10.0 }, Event::Fix { at: 60 }],
            ),
        ],
    );
    let run = pull_request(&generated, 40, "pr", &[], &[]);
    let saved = with(&generated, &run);
    let landed = ChangeQuery::new("pr/7")
        .head("pr")
        .landed(generated.commit(40).sha.clone());
    let document = asked(&saved, &generated, &landed);
    assert_eq!(
        document.commit.as_ref().unwrap().sha,
        generated.commit(40).sha
    );
    let kept = row(&document, "kept");
    assert_eq!(kept.state, BudgetState::Worse);
    assert!(kept.regression.as_ref().unwrap().is_open());
    // The reading taken before landing stays.
    assert_eq!(kept.change.as_ref().unwrap().kind, ChangeKind::Result);
    let fixed = row(&document, "fixed");
    assert_eq!(fixed.state, BudgetState::Fixed);
    assert_eq!(
        fixed.regression.as_ref().unwrap().state,
        RegressionState::Fixed
    );
    assert_eq!(document.totals.worse, 1);
}

#[test]
fn after_landing_a_result_the_base_does_not_bear_out_reads_normal_and_unconfirmed() {
    let generated = generate(17, 44, vec![budget("build", vec![])]);
    let run = pull_request(&generated, 40, "pr", &[("build", 125.0)], &[]);
    let saved = with(&generated, &run);
    let landed = ChangeQuery::new("pr/8")
        .head("pr")
        .landed(generated.commit(40).sha.clone());
    let document = asked(&saved, &generated, &landed);
    let build = row(&document, "build");
    assert_eq!(build.state, BudgetState::Normal);
    let unconfirmed = build.unconfirmed.as_ref().unwrap();
    assert_eq!(unconfirmed.value.to_bits(), 125.0_f64.to_bits());
    assert!(
        (unconfirmed.later.mean - 100.0).abs() < 5.0,
        "{unconfirmed:?}"
    );

    // With only two later commits, it is not yet taken back.
    let generated = generate(17, 43, vec![budget("build", vec![])]);
    let run = pull_request(&generated, 40, "pr", &[("build", 125.0)], &[]);
    let saved = with(&generated, &run);
    let landed = ChangeQuery::new("pr/8")
        .head("pr")
        .landed(generated.commit(40).sha.clone());
    let document = asked(&saved, &generated, &landed);
    assert_eq!(row(&document, "build").state, BudgetState::Worse);
}

#[test]
fn a_loosened_limit_taking_in_a_regression_open_on_the_base_accepts_it() {
    let generated = generate(
        19,
        60,
        vec![budget("build", vec![Event::Shift { at: 30, by: 10.0 }])],
    );
    let level = generated.run_at(59).unwrap().run.results.results[0]
        .actual
        .unwrap();
    let run = pull_request(
        &generated,
        59,
        "pr",
        &[("build", level)],
        &[("build", 200.0)],
    );
    let saved = with(&generated, &run);
    let document = asked(&saved, &generated, &ChangeQuery::new("pr/10").head("pr"));
    let build = row(&document, "build");
    assert_eq!(build.state, BudgetState::Accepted);
    assert!(build.change.is_none(), "within its range: {build:?}");
    let regression = build.regression.as_ref().unwrap();
    assert_eq!(regression.state, RegressionState::Accepted);
    let opened = &regression.suspects.as_ref().unwrap().commits;
    assert!(
        opened
            .iter()
            .any(|commit| commit.sha == generated.commit(30).sha)
    );
    let limit = regression.limit.unwrap();
    assert_eq!((limit.from, limit.to), (140.0, 200.0));
    assert_eq!(document.totals.worse, 0);
}

#[test]
fn after_landing_a_regression_opened_there_and_then_measured_differently_reads_normal() {
    let generated = generate(
        23,
        60,
        vec![budget(
            "build",
            vec![
                Event::Shift { at: 30, by: 10.0 },
                Event::Unit {
                    at: 45,
                    unit: "ms".into(),
                    factor: 1000.0,
                },
            ],
        )],
    );
    let run = pull_request(&generated, 30, "pr", &[], &[]);
    let saved = with(&generated, &run);
    let landed = ChangeQuery::new("pr/11")
        .head("pr")
        .landed(generated.commit(30).sha.clone());
    let document = asked(&saved, &generated, &landed);
    let build = row(&document, "build");
    assert_eq!(build.state, BudgetState::Normal);
    let regression = build.regression.as_ref().unwrap();
    assert_eq!(regression.state, RegressionState::MeasuredDifferently);
    let remeasured = build.remeasured.as_ref().unwrap();
    assert_eq!(remeasured.changed, vec![Remeasure::Unit]);
    assert!(
        remeasured
            .commits
            .as_ref()
            .unwrap()
            .commits
            .iter()
            .any(|commit| commit.sha == generated.commit(45).sha)
    );
    // The reading taken before landing stays.
    assert_eq!(build.change.as_ref().unwrap().kind, ChangeKind::Result);
}

/// A budget steady around 100, its newest figure `newest`.
fn ending(id: &str, direction: Direction, newest: f64) -> BudgetScenario {
    let mut budget = budget(id, vec![]);
    budget.direction = direction;
    budget.threshold = match direction {
        Direction::Max => 140.0,
        Direction::Min => 60.0,
    };
    budget.figures = [99.0, 101.0, 100.0].repeat(20);
    budget.figures[59] = newest;
    budget
}

#[test]
fn a_row_s_position_is_positive_when_worse_in_either_direction_as_the_list_gives_it() {
    let generated = generate(
        29,
        60,
        vec![
            ending("lower-worse", Direction::Max, 130.0),
            ending("lower-better", Direction::Max, 70.0),
            ending("higher-worse", Direction::Min, 70.0),
            ending("higher-better", Direction::Min, 130.0),
        ],
    );
    // The change measures what the newest base run did, against the same step.
    let saved = with(&generated, &pull_request(&generated, 59, "pr", &[], &[]));
    let document = asked(&saved, &generated, &ChangeQuery::new("pr/12").head("pr"));
    let settings = AnalysisSettings::default();
    let base = analyse(&generated.base, &generated.saved(), None, &settings);
    let window = Window::ending(generated.commit(59).committed_at + chrono::Duration::hours(1));
    let listed = overview(&base, UNIT, &window).rows;
    for (id, state) in [
        ("lower-worse", BudgetState::Worse),
        ("lower-better", BudgetState::Better),
        ("higher-worse", BudgetState::Worse),
        ("higher-better", BudgetState::Better),
    ] {
        let changed = row(&document, id);
        assert_eq!(changed.state, state, "{id}");
        let position = changed.position.expect("a position");
        assert_eq!(
            position > 0.0,
            state == BudgetState::Worse,
            "{id}: {position}"
        );
        let listed = listed
            .iter()
            .find(|row| row.id == id)
            .expect("a listed row");
        assert_eq!(changed.current, listed.current, "{id}");
        assert_eq!(changed.baseline, listed.baseline, "{id}");
        assert_eq!(changed.position, listed.position, "{id}");
    }
}

#[test]
fn a_regression_opened_at_the_landed_commit_ends_when_its_budget_is_removed() {
    let shift = Event::Shift { at: 30, by: 10.0 };
    let generated = generate(
        31,
        60,
        vec![
            budget("gone", vec![shift.clone(), Event::Remove { at: 50 }]),
            budget("kept", vec![shift]),
        ],
    );
    let run = pull_request(&generated, 30, "pr", &[], &[]);
    let landed = ChangeQuery::new("pr/13")
        .head("pr")
        .landed(generated.commit(30).sha.clone());
    let document = asked(&with(&generated, &run), &generated, &landed);
    let removed_at = generated.commit(50).committed_at;
    let gone = row(&document, "gone");
    assert_eq!(gone.state, BudgetState::Normal);
    assert_eq!(gone.removed.as_ref().expect("removed").at, removed_at);
    assert!(gone.regression.is_none(), "{gone:?}");
    // The reading taken before landing stays.
    assert_eq!(gone.change.as_ref().unwrap().kind, ChangeKind::Result);
    let kept = row(&document, "kept");
    assert_eq!(kept.state, BudgetState::Worse);
    assert!(kept.regression.as_ref().unwrap().is_open());
    assert_eq!((document.totals.worse, document.totals.normal), (1, 1));

    // Every question asked of the same saved runs agrees.
    let store = generated.store(&[]).expect("a store");
    let sources = Sources::new(env!("CARGO_MANIFEST_DIR"));
    let setup = HistorySetup::default();
    let reader = Reader::new(&store, &sources, &setup);
    let unit = generated.base.repository.clone();
    let (since, until) = (
        Some(generated.commit(0).committed_at),
        Some(generated.commit(59).committed_at + chrono::Duration::hours(1)),
    );
    let ask = |id: &str| {
        let mut query = BudgetQuery::new(unit.clone(), id);
        (query.since, query.until) = (since, until);
        history::budget(&reader, &query).expect("an answer")
    };
    let gone = ask("gone");
    assert_eq!(gone.row.state, BudgetState::Normal);
    assert_eq!(gone.row.removed.as_ref().expect("removed").at, removed_at);
    assert!(gone.row.regression.is_none(), "{:?}", gone.row);
    assert!(gone.regressions.is_empty(), "{:?}", gone.regressions);
    let kept = ask("kept");
    assert_eq!(kept.row.state, BudgetState::Worse);
    assert!(kept.regressions[0].is_open());

    let mut query = ListQuery::default();
    query.units = vec![unit.clone()];
    (query.since, query.until) = (since, until);
    let list = history::list(&reader, &query).expect("an answer");
    let ids: Vec<&str> = list.rows.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(ids, ["kept"]);
    assert_eq!((list.totals.budgets, list.totals.worse), (1, 1));

    let mut query = ShiftsQuery::default();
    query.units = vec![unit.clone()];
    (query.since, query.until) = (since, until);
    let shifts = history::shifts(&reader, &query).expect("an answer").shifts;
    let state = |id: &str| shifts.iter().find(|shift| shift.id == id).unwrap().state;
    assert_eq!(state("gone"), BudgetState::Normal);
    assert_eq!(state("kept"), BudgetState::Worse);
}
