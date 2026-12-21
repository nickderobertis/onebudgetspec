//! Which saved results a history compares: only those that measure the same thing, of the
//! right commits, sound, and finite in every statistic they give.

use chrono::Duration;
use onebudgetspec_core::comparison::UnavailableBudget;
use onebudgetspec_core::history::{
    AnalysisSettings, Baseline, BudgetHistory, BudgetState, ChangeKind, History, LARGEST_RATIO,
    Reading, Regression, RegressionState, SavedRuns, Standing, Stretch, Window, analyse, overview,
};
use onebudgetspec_core::measured::MeasuredRun;
use onebudgetspec_core::testing::{BudgetScenario, Event, Generated, Invalid, Scenario};
use onebudgetspec_core::{CheckResult, Direction, Measure, Verdict, judge};

fn settings() -> AnalysisSettings {
    AnalysisSettings::default()
}

fn analysed(generated: &Generated) -> History {
    analyse(&generated.base, &generated.saved(), None, &settings())
}

/// The runs of commits `from..to` only.
fn only(generated: &Generated, from: usize, to: usize) -> SavedRuns {
    let mut saved = SavedRuns::new();
    for (run, at) in generated.runs.iter().zip(&generated.measured) {
        if (from..to).contains(at) {
            saved.add(format!("run {at}"), run.clone());
        }
    }
    saved
}

fn one(history: &History) -> &BudgetHistory {
    assert_eq!(history.budgets.len(), 1, "{:?}", history.budgets);
    &history.budgets[0]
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

/// Each point as its measurements give it: its commit, reading and step, without the limit
/// its catalog states.
type Measured<'a> = Vec<(
    &'a onebudgetspec_core::history::Commit,
    &'a Reading,
    Option<usize>,
)>;

/// The parts of a stretch that come of its own measurements: everything but where it began
/// and the limit each point's catalog states.
fn measured(
    stretch: &Stretch,
) -> (
    Measured<'_>,
    &[onebudgetspec_core::history::Step],
    &[onebudgetspec_core::history::Found],
    &Baseline,
) {
    (
        stretch
            .points
            .iter()
            .map(|point| (&point.commit, &point.reading, point.step))
            .collect(),
        &stretch.steps,
        &stretch.changes,
        &stretch.baseline,
    )
}

/// A budget whose way of measuring changes at commit 60 by `change` and back at 160 by
/// `undo`, with a 6-noise shift at 110 inside the changed stretch; `unmeasured` commits
/// save no run.
fn changed(change: Event, undo: Event, unmeasured: &[usize]) -> Generated {
    let mut scenario = Scenario::new(17, 200);
    let mut budget = BudgetScenario::new("measured", 100.0, 5.0);
    budget.events = vec![change, Event::Shift { at: 110, by: 6.0 }, undo];
    scenario.budgets.push(budget);
    scenario.unmeasured.extend(unmeasured);
    scenario.generate()
}

fn every_change_of_what_is_measured() -> Vec<(&'static str, Event, Event)> {
    vec![
        (
            "unit",
            Event::Unit {
                at: 60,
                unit: "ms".into(),
                factor: 1000.0,
            },
            Event::Unit {
                at: 160,
                unit: "s".into(),
                factor: 1.0,
            },
        ),
        (
            "direction",
            Event::Direction {
                at: 60,
                direction: Direction::Min,
            },
            Event::Direction {
                at: 160,
                direction: Direction::Max,
            },
        ),
        (
            "way of measuring",
            Event::Measure {
                at: 60,
                measure: Measure::Elapsed,
            },
            Event::Measure {
                at: 160,
                measure: Measure::Reported,
            },
        ),
        (
            "command",
            Event::Command {
                at: 60,
                command: vec!["node".into(), "measure-v2.js".into()],
            },
            Event::Command {
                at: 160,
                command: vec!["node".into(), "measure.js".into(), "measured".into()],
            },
        ),
    ]
}

#[test]
fn a_change_of_what_is_measured_begins_a_stretch_that_learns_on_its_own() {
    for (what, change, undo) in every_change_of_what_is_measured() {
        let generated = changed(change.clone(), undo.clone(), &[]);
        let history = analysed(&generated);
        let budget = one(&history);
        assert_eq!(
            budget.stretches.len(),
            3,
            "{what}: a stretch each side, and the undoing"
        );
        let [before, during, after] = &budget.stretches[..] else {
            unreachable!()
        };
        assert_eq!(before.began, None);
        let began = during.began.as_ref().unwrap();
        assert_eq!(
            (began.total, &began.commits[..]),
            (1, &[generated.commit(60).clone()][..]),
            "{what}"
        );
        let began = after.began.as_ref().unwrap();
        assert_eq!(began.commits, [generated.commit(160).clone()], "{what}");

        // Nothing comes of the change itself: no change is claimed across it.
        assert!(before.changes.is_empty(), "{what}: {:?}", before.changes);
        assert_eq!(before.points.len(), 60);
        assert_eq!(during.steps.len(), 2, "{what}: {:?}", during.steps);
        assert_eq!(during.changes.len(), 1, "{what}: {:?}", during.changes);
        // The shift inside the changed stretch, suspected of its own commit only.
        let found = &during.changes[0];
        assert_eq!(found.change.kind, ChangeKind::Shift);
        assert_eq!(
            found.suspects.commits,
            [generated.commit(110).clone()],
            "{what}"
        );

        // The changed stretch is what a history holding it alone gives.
        let alone = analyse(
            &generated.base,
            &only(&generated, 60, 160),
            None,
            &settings(),
        );
        let alone = one(&alone);
        assert_eq!(alone.stretches.len(), 1);
        assert_eq!(measured(&alone.stretches[0]), measured(during), "{what}");

        // Undoing it learns again, as a third stretch, never joined onto the first.
        assert!(after.changes.is_empty());
        assert_eq!(after.points.len(), 40);
        assert_eq!(after.points[0].commit, *generated.commit(160));
    }
}

#[test]
fn the_new_stretch_has_no_baseline_until_it_has_its_own_measurements() {
    for (what, change, undo) in every_change_of_what_is_measured() {
        let generated = changed(change, undo, &[]);
        let least = settings().min_measurements as usize;
        for measured_since in 1..=least {
            let saved = only(&generated, 0, 60 + measured_since);
            let current = &generated.runs[60 + measured_since];
            let history = analyse(&generated.base, &saved, Some(current), &settings());
            let budget = one(&history);
            let newest = budget.newest().unwrap();
            assert_eq!(budget.stretches.len(), 2);
            let standing = &budget.current.as_ref().unwrap().standing;
            if measured_since < least {
                assert!(
                    matches!(newest.baseline, Baseline::Learning { .. }),
                    "{what}"
                );
                assert!(newest.steps.is_empty() && newest.changes.is_empty());
                assert!(
                    matches!(standing, Standing::Unjudged { .. }),
                    "{what}: {standing:?}"
                );
            } else {
                assert_eq!(newest.baseline, Baseline::Steady, "{what}");
                assert!(
                    matches!(standing, Standing::Judged { .. }),
                    "{what}: {standing:?}"
                );
            }
        }
    }
}

#[test]
fn a_change_of_what_is_measured_where_nothing_was_measured_names_the_unmeasured_range() {
    for (what, change, undo) in every_change_of_what_is_measured() {
        // Commits 58 to 60 saved no run, so 61 is the first run of the changed declaration.
        let generated = changed(change, undo, &[58, 59, 60]);
        let history = analysed(&generated);
        let budget = one(&history);
        let began = budget.stretches[1].began.as_ref().unwrap();
        let range: Vec<_> = (58..=61).map(|at| generated.commit(at).clone()).collect();
        assert_eq!((began.total, &began.commits), (4, &range), "{what}");
        assert!(budget.stretches[0].changes.is_empty(), "{what}");
        assert_eq!(budget.stretches[1].changes.len(), 1, "{what}");
    }
}

#[test]
fn a_current_result_that_measures_something_else_is_not_judged() {
    let generated = changed(
        Event::Unit {
            at: 190,
            unit: "ms".into(),
            factor: 1000.0,
        },
        Event::Limit {
            at: 199,
            threshold: 1e6,
        },
        &[],
    );
    let history = analyse(
        &generated.base,
        &only(&generated, 0, 190),
        Some(&generated.runs[195]),
        &settings(),
    );
    let standing = &one(&history).current.as_ref().unwrap().standing;
    assert!(
        matches!(standing, Standing::Unjudged { reason } if reason.contains("something else")),
        "{standing:?}"
    );
}

#[test]
fn a_limit_or_timeout_change_alone_separates_nothing() {
    let scenario = |event: Option<Event>| {
        let mut scenario = Scenario::new(23, 160);
        let mut budget = BudgetScenario::new("held", 100.0, 5.0);
        budget.events.push(Event::Shift { at: 70, by: 5.0 });
        budget.events.extend(event);
        scenario.budgets.push(budget);
        scenario.generate()
    };
    let unchanged = analysed(&scenario(None));
    let unchanged = one(&unchanged);
    assert_eq!(unchanged.stretches[0].changes.len(), 1);
    for event in [
        Event::Limit {
            at: 90,
            threshold: 101.0,
        },
        Event::Timeout {
            at: 90,
            seconds: Some(30),
        },
    ] {
        let history = analysed(&scenario(Some(event.clone())));
        let changed = one(&history);
        assert_eq!(changed.stretches.len(), 1, "{event:?}");
        assert_eq!(
            measured(&changed.stretches[0]),
            measured(&unchanged.stretches[0]),
            "{event:?}"
        );
    }
}

/// A known history: three budgets, one shifting, over 80 commits.
fn known() -> Generated {
    let mut scenario = Scenario::new(29, 80);
    for (index, events) in [vec![Event::Shift { at: 40, by: 6.0 }], vec![], vec![]]
        .into_iter()
        .enumerate()
    {
        let mut budget = BudgetScenario::new(format!("known-{index}"), 50.0, 2.0);
        budget.events = events;
        scenario.budgets.push(budget);
    }
    scenario.generate()
}

/// A file of many runs, the 20-commit file's shape: the sound run of commit `first`, then
/// `unsound`, as text, then the sound run of commit `last`.
fn file_of(generated: &Generated, first: usize, unsound: &[u8], last: usize) -> Vec<u8> {
    let sound = |at: usize| serde_json::to_vec(generated.run_at(at).unwrap()).unwrap();
    let mut text = format!(
        r#"{{"schema_version":1,"repository":{},"base_ref":{},"runs":["#,
        serde_json::to_string(&generated.base.repository).unwrap(),
        serde_json::to_string(&generated.base.base_ref).unwrap(),
    )
    .into_bytes();
    text.extend(sound(first));
    text.push(b',');
    text.extend(unsound);
    text.push(b',');
    text.extend(sound(last));
    text.extend(b"]}");
    text
}

/// The known history's runs, each read from its saved JSON, and then `more`.
fn saved_with(generated: &Generated, more: &[(&str, Vec<u8>)]) -> SavedRuns {
    let mut saved = SavedRuns::new();
    for (name, bytes) in generated.documents() {
        saved.read(name, &bytes);
    }
    for (name, bytes) in more {
        saved.read(*name, bytes);
    }
    saved
}

#[test]
fn unsound_runs_and_runs_of_other_commits_leave_every_step_and_level_as_it_was() {
    let generated = known();
    let alone = analyse(
        &generated.base,
        &saved_with(&generated, &[]),
        None,
        &settings(),
    );
    assert!(alone.rejected.is_empty(), "{:?}", alone.rejected);
    assert_eq!(alone.budgets[0].newest().unwrap().changes.len(), 1);
    let named = [
        (
            "unparseable.json",
            generated.invalid(Invalid::Unparseable, 10),
        ),
        (
            "contradicted.json",
            file_of(
                &generated,
                11,
                &generated.invalid(Invalid::ContradictedVerdict, 12),
                13,
            ),
        ),
        (
            "too-large.json",
            file_of(
                &generated,
                14,
                &generated.invalid(Invalid::TooLarge, 15),
                16,
            ),
        ),
        (
            "not-a-run.json",
            file_of(&generated, 17, br#"{"schema_version": 1}"#, 18),
        ),
    ];
    let silent = [
        (
            "other-repository.json",
            generated.invalid(Invalid::OtherRepository, 20),
        ),
        ("other-base.json", generated.invalid(Invalid::OtherBase, 21)),
        (
            "pull-request.json",
            generated.invalid(Invalid::PullRequest, 22),
        ),
        (
            "earlier-attempt.json",
            generated.invalid(Invalid::EarlierAttempt, 23),
        ),
    ];
    for (name, bytes) in named.iter().chain(&silent) {
        let with = analyse(
            &generated.base,
            &saved_with(&generated, &[(name, bytes.clone())]),
            None,
            &settings(),
        );
        assert_eq!(with.budgets, alone.budgets, "{name} changed the history");
        assert_eq!(with.commits, alone.commits, "{name}");
    }
    let all: Vec<(&str, Vec<u8>)> = named
        .iter()
        .chain(&silent)
        .map(|(n, b)| (*n, b.clone()))
        .collect();
    let with = analyse(
        &generated.base,
        &saved_with(&generated, &all),
        None,
        &settings(),
    );
    assert_eq!(with.budgets, alone.budgets);
    let rejected: Vec<(&str, &str)> = with
        .rejected
        .iter()
        .map(|r| (r.name.as_str(), r.reason.as_str()))
        .collect();
    assert_eq!(rejected.len(), 4, "{rejected:?}");
    assert_eq!(rejected[0].0, "unparseable.json");
    assert!(
        rejected[0].1.starts_with("invalid saved run:"),
        "{rejected:?}"
    );
    assert_eq!(rejected[1].0, "contradicted.json, run 1");
    assert!(
        rejected[1].1.contains("contradicts the saved measurement"),
        "{rejected:?}"
    );
    assert_eq!(rejected[2].0, "too-large.json, run 1");
    assert!(rejected[2].1.contains("out of range"), "{rejected:?}");
    assert_eq!(rejected[3].0, "not-a-run.json, run 1");
}

#[test]
fn a_value_of_nan_or_either_infinity_makes_its_run_invalid_and_named() {
    let generated = known();
    let alone = analysed(&generated);
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut saved = generated.saved();
        let mut run = generated.run_at(30).unwrap().clone();
        run.run.attempt = 3;
        run.run.results.results[0].actual = Some(value);
        saved.add("not finite", run);
        let with = analyse(&generated.base, &saved, None, &settings());
        assert_eq!(with.budgets, alone.budgets, "{value}");
        assert_eq!(with.rejected.len(), 1, "{value}");
        assert_eq!(with.rejected[0].name, "not finite");
    }
}

/// Commit 30's run of the known history, as attempt `attempt`, completed at `completed`,
/// with run id `id`, every value `value`.
fn attempt(
    generated: &Generated,
    attempt: u32,
    completed: &str,
    id: &str,
    value: f64,
) -> MeasuredRun {
    let mut run = generated.run_at(30).unwrap().clone();
    run.run.attempt = attempt;
    run.run.completed_at = completed.into();
    run.run.run_id = id.into();
    for result in &mut run.run.results.results {
        set_value(result, value);
    }
    run
}

/// The value judged at commit 30 when the known history's other runs and `runs` are
/// handed over in that order.
fn judged_at_30(generated: &Generated, runs: &[MeasuredRun]) -> f64 {
    let mut saved = except(generated, 30);
    for (index, run) in runs.iter().enumerate() {
        saved.add(format!("attempt {index}"), run.clone());
    }
    let history = analyse(&generated.base, &saved, None, &settings());
    let stretch = history.budgets[0].newest().unwrap();
    let point = stretch
        .points
        .iter()
        .find(|point| point.commit == *generated.commit(30))
        .unwrap();
    match point.reading {
        Reading::Value { value, .. } => value,
        _ => panic!("no value at commit 30: {:?}", point.reading),
    }
}

/// Every order of `runs`.
fn orders(runs: &[MeasuredRun]) -> Vec<Vec<MeasuredRun>> {
    if runs.len() <= 1 {
        return vec![runs.to_vec()];
    }
    (0..runs.len())
        .flat_map(|first| {
            let mut rest = runs.to_vec();
            let head = rest.remove(first);
            orders(&rest).into_iter().map(move |mut order| {
                order.insert(0, head.clone());
                order
            })
        })
        .collect()
}

#[test]
fn of_several_runs_of_one_commit_the_highest_attempt_then_latest_completion_then_highest_id_counts()
{
    let generated = known();
    let cases = [
        (
            "the highest attempt, though a lower one completed later",
            vec![
                attempt(&generated, 1, "2026-06-01T00:00:00Z", "1000001", 41.0),
                attempt(&generated, 3, "2026-06-01T00:00:00Z", "1000002", 43.0),
                attempt(&generated, 2, "2026-07-01T00:00:00Z", "1000003", 42.0),
            ],
            43.0,
        ),
        (
            "the latest completion at equal attempts, though its run id is lower",
            vec![
                attempt(&generated, 2, "2026-06-01T00:00:00Z", "1000009", 41.0),
                attempt(&generated, 2, "2026-06-03T00:00:00Z", "1000001", 43.0),
                attempt(&generated, 2, "2026-06-02T00:00:00Z", "1000005", 42.0),
            ],
            43.0,
        ),
        (
            "the highest run id at equal attempts and completions",
            vec![
                attempt(&generated, 2, "2026-06-01T00:00:00Z", "1000001", 41.0),
                attempt(&generated, 2, "2026-06-01T00:00:00Z", "1000003", 43.0),
                attempt(&generated, 2, "2026-06-01T00:00:00Z", "1000002", 42.0),
            ],
            43.0,
        ),
    ];
    for (what, runs, expected) in cases {
        for order in orders(&runs) {
            let judged = judged_at_30(&generated, &order);
            assert!((judged - expected).abs() < 1e-12, "{what}: {judged}");
        }
        // Where the one that would win is invalid, the next one does.
        let mut broken = runs.clone();
        let winner = broken
            .iter()
            .position(|run| (run.run.results.results[0].actual.unwrap() - expected).abs() < 1e-12)
            .unwrap();
        broken[winner].run.results.results[0].verdict = Verdict::Error;
        for order in orders(&broken) {
            let judged = judged_at_30(&generated, &order);
            assert!(
                (judged - 42.0).abs() < 1e-12,
                "{what}, winner invalid: {judged}"
            );
        }
    }
}

#[test]
fn a_failed_unavailable_or_missing_measurement_adds_no_value_and_keeps_its_reason() {
    let generated = known();
    let mut gapped = generated.clone();
    let id = |run: &MeasuredRun| run.run.catalog[0].id.clone();
    // Commit 20 failed, 21 was named unavailable, 22's result is missing.
    let failed = &mut gapped.runs[20].run.results.results[0];
    failed.verdict = Verdict::Error;
    failed.actual = None;
    failed.headroom = None;
    failed.headroom_percent = None;
    failed.error = Some("the command exited with status 2".into());
    let unavailable = id(&gapped.runs[21]);
    gapped.runs[21].run.results.results.remove(0);
    gapped.runs[21].run.unavailable.push(UnavailableBudget {
        file: "budgets.yaml".into(),
        id: unavailable,
        reason: "its runner was offline".into(),
    });
    gapped.runs[22].run.results.results.remove(0);
    let history = analysed(&gapped);
    assert!(history.rejected.is_empty(), "{:?}", history.rejected);
    let stretch = history.budgets[0].newest().unwrap();
    let reasons: Vec<&str> = stretch.points[20..23]
        .iter()
        .map(|point| match &point.reading {
            Reading::Absent { reason } => reason.as_str(),
            other => panic!("a value filled in: {other:?}"),
        })
        .collect();
    assert_eq!(
        reasons,
        [
            "the command exited with status 2",
            "its runner was offline",
            "measurement absent or incomplete"
        ]
    );
    // Counted as it stands without them: as a history in which those commits saved no run.
    let mut without = generated.clone();
    for at in [22, 21, 20] {
        without.runs.remove(at);
        without.measured.remove(at);
    }
    let without = analysed(&without);
    assert_eq!(stretch.steps, without.budgets[0].newest().unwrap().steps);
    assert_eq!(
        stretch.changes,
        without.budgets[0].newest().unwrap().changes
    );
    // The other budgets of those runs are measured there as ever.
    assert_eq!(history.budgets[1], analysed(&generated).budgets[1]);
}

#[test]
fn a_result_whose_commit_is_already_in_the_history_is_judged_by_the_baseline_without_it() {
    let generated = known();
    let current = generated.run_at(70).unwrap();
    let with = analyse(
        &generated.base,
        &generated.saved(),
        Some(current),
        &settings(),
    );
    let without = analyse(
        &generated.base,
        &except(&generated, 70),
        Some(current),
        &settings(),
    );
    assert_eq!(with.budgets, without.budgets);
    assert!(!with.commits.contains(generated.commit(70)));
    for budget in &with.budgets {
        assert!(matches!(
            budget.current.as_ref().unwrap().standing,
            Standing::Judged { .. }
        ));
    }
}

/// Every run but that of commit `left_out`.
fn except(generated: &Generated, left_out: usize) -> SavedRuns {
    let mut saved = SavedRuns::new();
    for (run, at) in generated.runs.iter().zip(&generated.measured) {
        if *at != left_out {
            saved.add(format!("run {at}"), run.clone());
        }
    }
    saved
}

/// Two budgets beside a steady one: `spread` whose values alternate `low` and `high`, and
/// `steady`, constant at `level`, whose current result is `current`.
fn extremes(low: f64, high: f64, level: f64, current: f64) -> (Generated, MeasuredRun) {
    let mut scenario = Scenario::new(31, 12);
    scenario
        .budgets
        .push(BudgetScenario::new("ordinary", 50.0, 2.0));
    for id in ["spread", "steady"] {
        let mut budget = BudgetScenario::new(id, 1.0, 0.0);
        budget.threshold = 1e300;
        scenario.budgets.push(budget);
    }
    let mut generated = scenario.generate();
    for (index, run) in generated.runs.iter_mut().enumerate() {
        let results = &mut run.run.results.results;
        set_value(&mut results[1], if index % 2 == 0 { low } else { high });
        set_value(&mut results[2], if index < 11 { level } else { current });
    }
    let current = generated.runs.pop().unwrap();
    generated.measured.pop();
    (generated, current)
}

fn reason_of(standing: &Standing) -> &str {
    match standing {
        Standing::Unjudged { reason } => reason,
        _ => panic!("judged: {standing:?}"),
    }
}

#[test]
fn finite_values_whose_statistics_are_not_finite_claim_nothing() {
    let (generated, current) = extremes(-1.7e308, 1.7e308, 1.7e308, -1.7e308);
    let history = analyse(
        &generated.base,
        &generated.saved(),
        Some(&current),
        &settings(),
    );
    assert!(history.rejected.is_empty(), "{:?}", history.rejected);

    // Their deviation passes the largest finite number: no baseline, and why.
    let spread = history.budget("budgets.yaml", "spread").unwrap();
    let stretch = spread.newest().unwrap();
    let Baseline::Learning { reason } = &stretch.baseline else {
        panic!("a baseline: {stretch:?}");
    };
    assert!(
        reason.contains("exceeds the largest finite number"),
        "{reason}"
    );
    assert!(stretch.steps.is_empty() && stretch.changes.is_empty());
    assert!(reason_of(&spread.current.as_ref().unwrap().standing).contains("exceeds"));

    // A steady baseline, and a newest result whose difference from it is not finite.
    let steady = history.budget("budgets.yaml", "steady").unwrap();
    assert_eq!(steady.newest().unwrap().baseline, Baseline::Steady);
    let reason = reason_of(&steady.current.as_ref().unwrap().standing);
    assert!(
        reason.contains("difference from its baseline exceeds"),
        "{reason}"
    );

    // The other budget is judged as without these.
    let mut alone = Scenario::new(31, 12);
    alone
        .budgets
        .push(BudgetScenario::new("ordinary", 50.0, 2.0));
    let mut alone = alone.generate();
    let alone_current = alone.runs.pop().unwrap();
    alone.measured.pop();
    let alone = analyse(
        &alone.base,
        &alone.saved(),
        Some(&alone_current),
        &settings(),
    );
    assert_eq!(
        history.budget("budgets.yaml", "ordinary"),
        alone.budgets.first()
    );
}

#[test]
fn where_only_the_percentage_passes_the_finite_range_the_change_stands_without_one() {
    let (generated, current) = extremes(1.0, 1.0, 1e-300, 1e10);
    let history = analyse(
        &generated.base,
        &generated.saved(),
        Some(&current),
        &settings(),
    );
    let steady = history.budget("budgets.yaml", "steady").unwrap();
    let Standing::Judged { position, change } = &steady.current.as_ref().unwrap().standing else {
        panic!("not judged");
    };
    assert_eq!(position.to_bits(), LARGEST_RATIO.to_bits());
    let change = change.as_ref().unwrap();
    assert_eq!(change.percent, None);
    assert!((change.amount - 1e10).abs() < 1.0);
    assert_eq!(change.kind, ChangeKind::Result);
}

/// Fail `result`'s measurement, saying why.
fn fail(result: &mut CheckResult, reason: &str) {
    result.verdict = Verdict::Error;
    result.actual = None;
    result.headroom = None;
    result.headroom_percent = None;
    result.error = Some(reason.into());
}

#[test]
fn an_invalid_current_run_judges_nothing_and_says_why() {
    let generated = known();
    let mut current = generated.run_at(79).unwrap().clone();
    current.run.head_sha = "pull-request-head".into();
    current.run.results.results[0].verdict = Verdict::Over;
    let history = analyse(
        &generated.base,
        &generated.saved(),
        Some(&current),
        &settings(),
    );
    assert_eq!(history.budgets.len(), 3);
    for budget in &history.budgets {
        let current = budget.current.as_ref().unwrap();
        let Standing::Unjudged { reason } = &current.standing else {
            panic!("judged: {current:?}");
        };
        assert!(
            reason.starts_with("the current run is not valid: known-0:"),
            "{reason}"
        );
        assert!(matches!(current.reading, Reading::Absent { .. }));
    }
    // Its stretches are the base history's, as without it.
    let without = analysed(&generated);
    for (with, alone) in history.budgets.iter().zip(&without.budgets) {
        assert_eq!(with.stretches, alone.stretches);
    }
}

#[test]
fn a_current_result_that_failed_was_unavailable_or_is_missing_keeps_its_reason_unjudged() {
    let generated = known();
    let mut current = generated.run_at(79).unwrap().clone();
    current.run.head_sha = "pull-request-head".into();
    fail(
        &mut current.run.results.results[0],
        "the command exited with status 3",
    );
    current.run.results.results.remove(1);
    current.run.unavailable.push(UnavailableBudget {
        file: "budgets.yaml".into(),
        id: "known-1".into(),
        reason: "its runner was offline".into(),
    });
    current.run.results.results.remove(1);
    let history = analyse(
        &generated.base,
        &generated.saved(),
        Some(&current),
        &settings(),
    );
    assert!(history.rejected.is_empty(), "{:?}", history.rejected);
    for (budget, expected) in history.budgets.iter().zip([
        "the command exited with status 3",
        "its runner was offline",
        "measurement absent or incomplete",
    ]) {
        let current = budget.current.as_ref().unwrap();
        assert_eq!(
            current.reading,
            Reading::Absent {
                reason: expected.into()
            }
        );
        assert!(
            matches!(&current.standing, Standing::Unjudged { reason } if reason == expected),
            "{current:?}"
        );
    }
}

#[test]
fn a_budget_only_the_current_run_catalogs_has_no_history_and_is_not_judged() {
    let generated = known();
    let mut scenario = Scenario::new(29, 80);
    scenario
        .budgets
        .push(BudgetScenario::new("known-0", 50.0, 2.0));
    scenario
        .budgets
        .push(BudgetScenario::new("brand-new", 5.0, 1.0));
    let mut current = scenario.generate().runs.pop().unwrap();
    current.run.head_sha = "pull-request-head".into();
    let history = analyse(
        &generated.base,
        &generated.saved(),
        Some(&current),
        &settings(),
    );
    let new = history.budget("budgets.yaml", "brand-new").unwrap();
    assert!(new.stretches.is_empty());
    assert!(new.newest().is_none());
    let standing = &new.current.as_ref().unwrap().standing;
    assert!(
        matches!(standing, Standing::Unjudged { reason } if reason == "no base run measures it"),
        "{standing:?}"
    );
    // A base budget the current run does not catalog has no current result.
    assert_eq!(
        history.budget("budgets.yaml", "known-1").unwrap().current,
        None
    );
}

#[test]
fn only_20_commit_files_are_analysed_over_the_newest_one_and_say_so() {
    let generated = known();
    let rolling = |from: usize, to: usize| {
        let runs: Vec<serde_json::Value> = (from..to)
            .map(|at| serde_json::to_value(generated.run_at(at).unwrap()).unwrap())
            .collect();
        serde_json::to_vec(&serde_json::json!({
            "schema_version": 1,
            "repository": generated.base.repository,
            "base_ref": generated.base.base_ref,
            "runs": runs,
        }))
        .unwrap()
    };
    let commits = |history: &History| -> Vec<_> {
        history
            .commits
            .iter()
            .map(|commit| commit.sha.clone())
            .collect()
    };
    let expected = |from: usize, to: usize| -> Vec<_> {
        (from..to)
            .map(|at| generated.commit(at).sha.clone())
            .collect()
    };
    let mut saved = SavedRuns::new();
    saved.read("older.json", &rolling(40, 60));
    saved.read("newer.json", &rolling(50, 70));
    let history = analyse(&generated.base, &saved, None, &settings());
    assert_eq!(history.reach, onebudgetspec_core::history::Reach::Limited);
    assert_eq!(commits(&history), expected(50, 70));

    // Two files whose newest commit is the same: the one handed over later.
    let mut saved = SavedRuns::new();
    saved.read("first.json", &rolling(45, 65));
    saved.read("second.json", &rolling(50, 65));
    let history = analyse(&generated.base, &saved, None, &settings());
    assert_eq!(commits(&history), expected(50, 65));

    // One run of its own beside them, and every run is analysed.
    saved.add("one run", generated.run_at(10).unwrap().clone());
    let history = analyse(&generated.base, &saved, None, &settings());
    assert_eq!(history.reach, onebudgetspec_core::history::Reach::Full);
    assert_eq!(history.commits.len(), 21);
}

#[test]
fn a_replay_is_known_by_start_and_end_where_only_one_result_states_measured_at() {
    use onebudgetspec_core::measured::Extras;
    let generated = known();
    let mut runs = generated.clone();
    let stated = runs.runs[30].run.results.results[0].ended_at;
    let mut extras = Extras::default();
    extras.measured_at = Some(stated);
    runs.runs[30].set_extras("budgets.yaml", "known-0", extras);
    // Commit 31 states none, with commit 30's start and end: a replay.
    let earlier = runs.runs[30].run.results.results[0].clone();
    let later = &mut runs.runs[31].run.results.results[0];
    later.started_at = earlier.started_at;
    later.ended_at = earlier.ended_at;
    // Commit 33 states none, after commit 32 stated one; its own times: not a replay.
    let mut extras = Extras::default();
    extras.measured_at = Some(runs.runs[32].run.results.results[0].started_at);
    runs.runs[32].set_extras("budgets.yaml", "known-0", extras);
    let stretch = analysed(&runs).budgets[0].newest().unwrap().clone();
    let replayed = |at: usize| match stretch.points[at].reading {
        Reading::Value { replayed, .. } => replayed,
        _ => panic!("no value at {at}"),
    };
    assert!(!replayed(30));
    assert!(replayed(31));
    assert!(!replayed(32));
    assert!(!replayed(33));
}

#[test]
fn more_than_20_suspects_list_the_newest_20_oldest_first_and_count_them_all() {
    let mut scenario = Scenario::new(37, 90);
    let mut budget = BudgetScenario::new("long-gap", 100.0, 1.0);
    budget.events.push(Event::Shift { at: 50, by: 10.0 });
    scenario.budgets.push(budget);
    // Commits 20 to 50 saved no run, so 51 is the first to show the new level.
    scenario.unmeasured.extend(20..=50);
    let generated = scenario.generate();
    let history = analysed(&generated);
    let found = &history.budgets[0].newest().unwrap().changes[0];
    assert_eq!(found.suspects.total, 32);
    let newest: Vec<_> = (32..=51).map(|at| generated.commit(at).clone()).collect();
    assert_eq!(found.suspects.commits, newest);
}

#[test]
fn a_changed_catalog_begins_a_stretch_even_where_that_run_measured_nothing() {
    let mut generated = changed(
        Event::Unit {
            at: 60,
            unit: "ms".into(),
            factor: 1000.0,
        },
        Event::Limit {
            at: 199,
            threshold: 1e6,
        },
        &[],
    );
    fail(
        &mut generated.runs[60].run.results.results[0],
        "the command exited with status 1",
    );
    let history = analysed(&generated);
    let budget = one(&history);
    assert_eq!(budget.stretches.len(), 2);
    let began = budget.stretches[1].began.as_ref().unwrap();
    assert_eq!(began.commits, [generated.commit(60).clone()]);
    assert!(matches!(
        budget.stretches[1].points[0].reading,
        Reading::Absent { .. }
    ));
}

#[test]
fn a_rolling_history_as_this_crate_writes_it_is_read_as_a_file_of_many() {
    use onebudgetspec_core::comparison::{RollingHistory, validate_history};
    let generated = known();
    let history = RollingHistory {
        schema_version: 1,
        repository: generated.base.repository.clone(),
        base_ref: generated.base.base_ref.clone(),
        runs: (60..80)
            .map(|at| generated.run_at(at).unwrap().run.clone())
            .collect(),
    };
    validate_history(&history).unwrap();
    let mut saved = SavedRuns::new();
    saved.read("history.json", &serde_json::to_vec(&history).unwrap());
    let analysed = analyse(&generated.base, &saved, None, &settings());
    assert!(analysed.rejected.is_empty(), "{:?}", analysed.rejected);
    assert_eq!(analysed.reach, onebudgetspec_core::history::Reach::Limited);
    let expected: Vec<_> = (60..80).map(|at| generated.commit(at).clone()).collect();
    assert_eq!(analysed.commits, expected);
}

#[test]
fn the_sound_runs_of_a_file_holding_an_unsound_one_count_where_nothing_else_holds_them() {
    let generated = known();
    let without = |left_out: &[usize]| {
        let mut saved = SavedRuns::new();
        for (run, at) in generated.runs.iter().zip(&generated.measured) {
            if !left_out.contains(at) {
                saved.add(format!("run {at}"), run.clone());
            }
        }
        saved
    };
    let alone = analyse(&generated.base, &without(&[12]), None, &settings());
    let mut saved = without(&[11, 12, 13]);
    saved.read(
        "mixed.json",
        &file_of(
            &generated,
            11,
            &generated.invalid(Invalid::ContradictedVerdict, 12),
            13,
        ),
    );
    let with = analyse(&generated.base, &saved, None, &settings());
    let shas: Vec<&str> = with.commits.iter().map(|c| c.sha.as_str()).collect();
    assert!(
        shas.contains(&generated.commit(11).sha.as_str()),
        "{shas:?}"
    );
    assert!(
        shas.contains(&generated.commit(13).sha.as_str()),
        "{shas:?}"
    );
    assert!(
        !shas.contains(&generated.commit(12).sha.as_str()),
        "{shas:?}"
    );
    assert_eq!(with.commits, alone.commits);
    assert_eq!(with.budgets, alone.budgets);
    let rejected: Vec<&str> = with.rejected.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(rejected, ["mixed.json, run 1"]);
}

#[test]
fn a_20_commit_file_holding_no_run_it_may_count_gives_an_empty_limited_history_and_says_why() {
    let generated = known();
    let mut text = format!(
        r#"{{"schema_version":1,"repository":{},"base_ref":{},"runs":["#,
        serde_json::to_string(&generated.base.repository).unwrap(),
        serde_json::to_string(&generated.base.base_ref).unwrap(),
    )
    .into_bytes();
    for (index, member) in [
        generated.invalid(Invalid::ContradictedVerdict, 10),
        generated.invalid(Invalid::OtherRepository, 11),
        br#"{"schema_version": 1}"#.to_vec(),
    ]
    .iter()
    .enumerate()
    {
        if index > 0 {
            text.push(b',');
        }
        text.extend(member);
    }
    text.extend(b"]}");
    let mut saved = SavedRuns::new();
    saved.read("rolling.json", &text);
    let history = analyse(&generated.base, &saved, None, &settings());
    assert_eq!(history.reach, onebudgetspec_core::history::Reach::Limited);
    assert!(history.commits.is_empty(), "{:?}", history.commits);
    assert!(
        history
            .budgets
            .iter()
            .all(|budget| budget.stretches.iter().all(|s| s.points.is_empty())),
        "{:?}",
        history.budgets
    );
    let rejected: Vec<(&str, &str)> = history
        .rejected
        .iter()
        .map(|r| (r.name.as_str(), r.reason.as_str()))
        .collect();
    assert_eq!(rejected.len(), 2, "{rejected:?}");
    assert_eq!(rejected[0].0, "rolling.json, run 0");
    assert!(
        rejected[0].1.contains("contradicts the saved measurement"),
        "{rejected:?}"
    );
    assert_eq!(rejected[1].0, "rolling.json, run 2");
    assert!(
        rejected[1].1.starts_with("invalid saved run:"),
        "{rejected:?}"
    );
}

#[test]
fn a_shift_between_two_finite_levels_whose_difference_is_not_finite_claims_nothing() {
    let mut scenario = Scenario::new(37, 40);
    scenario
        .budgets
        .push(BudgetScenario::new("ordinary", 50.0, 2.0));
    let mut budget = BudgetScenario::new("leaping", 1.0, 0.0);
    budget.threshold = 1e300;
    scenario.budgets.push(budget);
    let mut generated = scenario.generate();
    for (run, at) in generated.runs.iter_mut().zip(&generated.measured) {
        let level = if *at < 20 { -1e308 } else { 1e308 };
        set_value(&mut run.run.results.results[1], level);
    }
    let history = analysed(&generated);
    assert!(history.rejected.is_empty(), "{:?}", history.rejected);
    let leaping = history.budget("budgets.yaml", "leaping").unwrap();
    let stretch = leaping.newest().unwrap();
    let Baseline::Learning { reason } = &stretch.baseline else {
        panic!("a baseline: {stretch:?}");
    };
    assert!(
        reason.contains("exceeds the largest finite number"),
        "{reason}"
    );
    assert!(stretch.steps.is_empty() && stretch.changes.is_empty());

    // Either level alone is a steady baseline: only their difference is not finite.
    for (from, to) in [(0, 20), (20, 40)] {
        let part = analyse(
            &generated.base,
            &only(&generated, from, to),
            None,
            &settings(),
        );
        let level = part.budget("budgets.yaml", "leaping").unwrap();
        assert_eq!(
            level.newest().unwrap().baseline,
            Baseline::Steady,
            "{from}..{to}"
        );
    }
}

#[test]
fn a_20_commit_file_holding_no_runs_at_all_gives_an_empty_limited_history() {
    let generated = known();
    let empty = serde_json::to_vec(&serde_json::json!({
        "schema_version": 1,
        "repository": generated.base.repository,
        "base_ref": generated.base.base_ref,
        "runs": [],
    }))
    .unwrap();
    let mut saved = SavedRuns::new();
    saved.read("empty.json", &empty);
    let history = analyse(&generated.base, &saved, None, &settings());
    assert_eq!(history.reach, onebudgetspec_core::history::Reach::Limited);
    assert!(history.commits.is_empty(), "{:?}", history.commits);
    assert!(history.budgets.is_empty(), "{:?}", history.budgets);
    assert!(history.rejected.is_empty(), "{:?}", history.rejected);

    // Beside one run of its own, every run is analysed.
    saved.add("one run", generated.run_at(10).unwrap().clone());
    let history = analyse(&generated.base, &saved, None, &settings());
    assert_eq!(history.reach, onebudgetspec_core::history::Reach::Full);
    assert_eq!(history.commits.len(), 1);
}

/// A change that takes a setting out of its range.
type Breaks = fn(&mut AnalysisSettings);

#[test]
fn settings_outside_what_the_analysis_keys_accept_give_no_baseline_and_say_which() {
    let generated = known();
    let current = generated.run_at(79).unwrap().clone();
    let base = analyse(
        &generated.base,
        &except(&generated, 79),
        Some(&current),
        &settings(),
    );
    assert!(
        base.budgets
            .iter()
            .all(|budget| budget.newest().unwrap().baseline == Baseline::Steady)
    );
    let cases: [(&str, Breaks); 9] = [
        ("analysis.min_noise_ratio", |s| s.min_noise_ratio = 0.0),
        ("analysis.min_noise_ratio", |s| s.min_noise_ratio = f64::NAN),
        ("analysis.confidence", |s| s.confidence = 1.0),
        ("analysis.confidence", |s| s.confidence = f64::NAN),
        ("analysis.min_measurements", |s| s.min_measurements = 1),
        ("analysis.min_measurements_after", |s| {
            s.min_measurements_after = 0;
        }),
        ("analysis.noise_floor_percent", |s| {
            s.noise_floor_percent = f64::INFINITY;
        }),
        ("analysis.noise_floor_percent", |s| {
            s.noise_floor_percent = -1.0;
        }),
        ("analysis.noise_floor_percent", |s| {
            s.noise_floor_percent = 0.0;
        }),
    ];
    for (key, break_it) in cases {
        let mut wrong = settings();
        break_it(&mut wrong);
        let problem = wrong.problem().expect(key);
        assert!(problem.contains(key), "{problem}");
        let history = analyse(
            &generated.base,
            &except(&generated, 79),
            Some(&current),
            &wrong,
        );
        assert_eq!(history.commits, base.commits, "{key}");
        for budget in &history.budgets {
            for stretch in &budget.stretches {
                assert_eq!(
                    stretch.baseline,
                    Baseline::Learning {
                        reason: problem.clone()
                    },
                    "{key}"
                );
                assert!(
                    stretch.steps.is_empty() && stretch.changes.is_empty(),
                    "{key}"
                );
            }
            assert_eq!(
                reason_of(&budget.current.as_ref().unwrap().standing),
                problem,
                "{key}"
            );
        }
    }
    assert_eq!(settings().problem(), None);
}

/// A budget at 100 with noise 5 and limit 120, worse by 6 times noise from commit 60, then
/// `events`, over `commits` commits.
fn regressed(commits: usize, events: Vec<Event>) -> Generated {
    let mut scenario = Scenario::new(53, commits);
    let mut budget = BudgetScenario::new("regressed", 100.0, 5.0);
    budget.threshold = 120.0;
    budget.events = vec![Event::Shift { at: 60, by: 6.0 }];
    budget.events.extend(events);
    scenario.budgets.push(budget);
    scenario.generate()
}

fn newest_regression(history: &History) -> Option<&Regression> {
    one(history).newest().unwrap().regressions.last()
}

#[test]
fn a_regression_open_across_a_limit_or_timeout_change_stays_open_until_a_loosening_accepts_it() {
    for change in [
        Event::Limit {
            at: 100,
            threshold: 125.0,
        },
        Event::Timeout {
            at: 100,
            seconds: Some(30),
        },
    ] {
        let history = analysed(&regressed(200, vec![change.clone()]));
        assert_eq!(one(&history).stretches.len(), 1, "{change:?}");
        let regression = newest_regression(&history).unwrap();
        assert_eq!(regression.state, RegressionState::Open, "{change:?}");

        // Loosened enough later, it is accepted.
        let generated = regressed(
            200,
            vec![
                change.clone(),
                Event::Limit {
                    at: 150,
                    threshold: 140.0,
                },
            ],
        );
        let history = analysed(&generated);
        let regression = newest_regression(&history).unwrap();
        assert_eq!(regression.state, RegressionState::Accepted, "{change:?}");
        let limit = regression.limit.unwrap();
        // From the limit in force then: the limit-only change's, else the first.
        let before = if matches!(change, Event::Limit { .. }) {
            125.0
        } else {
            120.0
        };
        assert_eq!((limit.from, limit.to), (before, 140.0), "{change:?}");
        let closed_by = regression.closed_by.as_ref().unwrap();
        assert_eq!(closed_by.commits, vec![generated.commit(150).clone()]);
    }
}

#[test]
fn a_change_of_unit_with_figures_1000_times_larger_loosens_nothing_and_learns() {
    let to_ms = |commits: usize| {
        regressed(
            commits,
            vec![
                Event::Unit {
                    at: 197,
                    unit: "ms".into(),
                    factor: 1000.0,
                },
                Event::Limit {
                    at: 197,
                    threshold: 120_000.0,
                },
            ],
        )
    };
    let generated = to_ms(200);
    let history = analysed(&generated);
    let budget = one(&history);
    let [before, after] = &budget.stretches[..] else {
        panic!("{:?}", budget.stretches);
    };
    // The limit a thousand times larger is in another stretch: nothing was loosened.
    let closed = before.regressions.last().unwrap();
    assert_eq!(closed.state, RegressionState::MeasuredDifferently);
    assert!(closed.limit.is_none());
    assert!(after.regressions.is_empty() && after.changes.is_empty());
    let window = Window::ending(generated.base.commits[0].committed_at + Duration::hours(1));
    let shown = overview(&history, "owner/repo", &window);
    let row = &shown.rows[0];
    assert_eq!(row.state, BudgetState::Learning, "{row:?}");
    assert_eq!(row.measure_unit, "ms");
    assert!(
        row.noise_ratio().is_none() && row.change.is_none(),
        "{row:?}"
    );
    assert_eq!(shown.totals.worse, 0);

    // Once the new stretch has its own measurements, it is judged on its own.
    let generated = to_ms(215);
    let history = analysed(&generated);
    let window = Window::ending(generated.base.commits[0].committed_at + Duration::hours(1));
    let row = &overview(&history, "owner/repo", &window).rows[0];
    assert_eq!(row.state, BudgetState::Normal, "{row:?}");
    let baseline = row.baseline.as_ref().unwrap();
    assert!((baseline.mean - 130_000.0).abs() < 10_000.0, "{baseline:?}");
}
