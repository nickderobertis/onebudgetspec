//! The seeded history generator behind the `testing` feature: what each part of a scenario
//! leaves in the saved runs it gives.

use onebudgetspec_core::history::{AnalysisSettings, Reading, SavedRuns, analyse};
use onebudgetspec_core::testing::{
    BudgetScenario, Event, Generated, ReplayTimes, Replays, Scenario, Shape,
};
use onebudgetspec_core::{Verdict, comparison::validate_run};

/// Budget `id`'s value in the run of commit `at`, when it has one.
fn value(generated: &Generated, at: usize, id: &str) -> Option<f64> {
    generated
        .run_at(at)?
        .run
        .results
        .results
        .iter()
        .find(|r| r.id == id)?
        .actual
}

#[test]
fn the_same_plan_gives_the_same_valid_history_and_another_seed_another() {
    let mut scenario = Scenario::new(3, 30);
    scenario.budgets.push(BudgetScenario::new("a", 10.0, 1.0));
    let first = scenario.generate();
    assert_eq!(first, scenario.generate());
    assert_eq!(first.base.commits.len(), 30);
    assert_eq!(first.base.commits[0], *first.commit(29), "newest first");
    for run in &first.runs {
        validate_run(&run.run).unwrap();
    }
    scenario.seed = 4;
    assert_ne!(value(&first, 5, "a"), value(&scenario.generate(), 5, "a"));
}

#[test]
fn a_removed_budget_leaves_the_catalog_and_a_renamed_one_takes_its_new_id() {
    let mut scenario = Scenario::new(5, 20);
    let mut removed = BudgetScenario::new("removed", 10.0, 1.0);
    removed.events.push(Event::Remove { at: 10 });
    let mut renamed = BudgetScenario::new("old-name", 10.0, 1.0);
    renamed.events.push(Event::Rename {
        at: 12,
        id: "new-name".into(),
    });
    scenario.budgets.extend([removed, renamed]);
    let generated = scenario.generate();
    let ids = |at: usize| -> Vec<String> {
        generated
            .run_at(at)
            .unwrap()
            .run
            .catalog
            .iter()
            .map(|b| b.id.clone())
            .collect()
    };
    assert_eq!(ids(9), ["removed", "old-name"]);
    assert_eq!(ids(11), ["old-name"]);
    assert_eq!(ids(12), ["new-name"]);
    assert_eq!(
        generated.run_at(12).unwrap().run.results.results[0].id,
        "new-name"
    );
    let history = analyse(
        &generated.base,
        &generated.saved(),
        None,
        &AnalysisSettings::default(),
    );
    let points = |id: &str| {
        history.budget("budgets.yaml", id).unwrap().stretches[0]
            .points
            .len()
    };
    assert_eq!(
        (points("removed"), points("old-name"), points("new-name")),
        (10, 12, 8)
    );
}

#[test]
fn a_fix_undoes_every_move_before_it_and_keeps_those_after() {
    let mut scenario = Scenario::new(7, 40);
    let mut budget = BudgetScenario::new("fixed", 100.0, 0.0);
    budget.events = vec![
        Event::Shift { at: 10, by: 5.0 },
        Event::Gradual {
            from: 12,
            commits: 4,
            by: 4.0,
        },
        Event::Fix { at: 20 },
        Event::Shift { at: 30, by: 2.0 },
    ];
    budget.noise_sd = 1.0;
    budget.noise = Shape::Bell;
    scenario.budgets.push(budget);
    let mut quiet = scenario.clone();
    quiet.budgets[0].events.clear();
    let (moved, still) = (scenario.generate(), quiet.generate());
    let offset =
        |at: usize| value(&moved, at, "fixed").unwrap() - value(&still, at, "fixed").unwrap();
    for (at, expected) in [
        (9, 0.0),
        (10, 5.0),
        (12, 6.0),
        (15, 9.0),
        (19, 9.0),
        (20, 0.0),
        (30, 2.0),
    ] {
        assert!(
            (offset(at) - expected).abs() < 1e-9,
            "commit {at}: {}",
            offset(at)
        );
    }
}

#[test]
fn random_gaps_never_fall_on_a_commit_an_event_names() {
    let mut scenario = Scenario::new(11, 200);
    scenario.gaps = 0.5;
    let mut budget = BudgetScenario::new("gapped", 10.0, 1.0);
    budget.events.push(Event::Shift { at: 77, by: 3.0 });
    budget.events.push(Event::Limit {
        at: 133,
        threshold: 30.0,
    });
    scenario.budgets.push(budget);
    let generated = scenario.generate();
    let measured = generated.measured.len();
    assert!((60..140).contains(&measured), "{measured} of 200 measured");
    assert!(generated.run_at(77).is_some() && generated.run_at(133).is_some());
}

#[test]
fn fresh_time_replays_copy_the_value_with_new_times_and_go_unnoticed() {
    let mut scenario = Scenario::new(13, 60);
    let mut budget = BudgetScenario::new("cached", 10.0, 1.0);
    budget.replays = Some(Replays::new(0.5, ReplayTimes::Fresh));
    scenario.budgets.push(budget);
    let generated = scenario.generate();
    let repeats: Vec<usize> = (1..60)
        .filter(|at| value(&generated, *at, "cached") == value(&generated, at - 1, "cached"))
        .collect();
    assert!(repeats.len() > 15, "{repeats:?}");
    for at in &repeats {
        let [before, after] =
            [at - 1, *at].map(|at| &generated.run_at(at).unwrap().run.results.results[0]);
        assert_ne!(before.started_at, after.started_at);
        assert!(
            generated
                .run_at(*at)
                .unwrap()
                .extras("budgets.yaml", "cached")
                .is_none()
        );
    }
    let history = analyse(
        &generated.base,
        &generated.saved(),
        None,
        &AnalysisSettings::default(),
    );
    let stretch = &history.budgets[0].stretches[0];
    assert!(stretch.points.iter().all(|point| matches!(
        point.reading,
        Reading::Value {
            replayed: false,
            ..
        }
    )));
}

#[test]
fn failures_save_an_error_and_a_replay_after_one_copies_the_last_success() {
    let mut scenario = Scenario::new(17, 120);
    let mut budget = BudgetScenario::new("flaky", 10.0, 1.0);
    budget.failures = 0.3;
    budget.replays = Some(Replays::new(0.3, ReplayTimes::Same));
    budget.events.push(Event::Shift { at: 60, by: 4.0 });
    scenario.budgets.push(budget);
    let generated = scenario.generate();
    let results: Vec<_> = (0..120)
        .map(|at| generated.run_at(at).unwrap().run.results.results[0].clone())
        .collect();
    let failed: Vec<usize> = (0..120)
        .filter(|at| results[*at].verdict == Verdict::Error)
        .collect();
    assert!((15..55).contains(&failed.len()), "{} failed", failed.len());
    assert!(!failed.contains(&60), "an event's commit never fails");
    for at in &failed {
        assert!(results[*at].actual.is_none() && results[*at].error.is_some());
    }
    // A replay just after a failure holds the last value that was measured.
    let mut last = None;
    for result in &results {
        if result.verdict == Verdict::Error {
            continue;
        }
        if let Some(before) = &last {
            let before: &onebudgetspec_core::CheckResult = before;
            if before.started_at == result.started_at {
                assert_eq!(before.actual, result.actual);
            }
        }
        last = Some(result.clone());
    }
}

#[test]
fn samples_and_links_are_saved_as_each_result_s_extras() {
    let mut scenario = Scenario::new(19, 10);
    let mut budget = BudgetScenario::new("sampled", 10.0, 1.0);
    budget.samples = 5;
    budget.link = true;
    scenario.budgets.push(budget);
    scenario
        .budgets
        .push(BudgetScenario::new("plain", 10.0, 1.0));
    let generated = scenario.generate();
    let mut saved = SavedRuns::new();
    for (name, bytes) in generated.documents() {
        saved.read(name, &bytes);
    }
    let history = analyse(&generated.base, &saved, None, &AnalysisSettings::default());
    assert!(history.rejected.is_empty(), "{:?}", history.rejected);
    for at in 0..10 {
        let run = generated.run_at(at).unwrap();
        let extras = run.extras("budgets.yaml", "sampled").unwrap();
        let value = run.run.results.results[0].actual.unwrap();
        assert_eq!(extras.samples.len(), 5);
        assert!(
            extras
                .samples
                .iter()
                .all(|sample| (sample - value).abs() < 1.0)
        );
        let link = extras.link.as_ref().unwrap();
        assert_eq!(link.label(), "trace");
        assert!(
            link.url()
                .ends_with(&format!("/trace/{}/sampled", run.run.head_sha))
        );
        assert!(run.extras("budgets.yaml", "plain").is_none());
    }
}

#[test]
fn given_figures_are_saved_as_given_and_the_last_one_stands_past_their_end() {
    let mut scenario = Scenario::new(17, 8);
    let mut budget = BudgetScenario::new("given", 10.0, 1.0);
    budget.figures = vec![3.0, 4.5, 6.25];
    scenario.budgets.push(budget);
    let generated = scenario.generate();
    let saved: Vec<Option<f64>> = (0..8).map(|at| value(&generated, at, "given")).collect();
    assert_eq!(
        saved,
        [3.0, 4.5, 6.25, 6.25, 6.25, 6.25, 6.25, 6.25].map(Some)
    );
}
