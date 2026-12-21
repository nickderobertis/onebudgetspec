//! `measured::compare`, `MeasuredInput` and `MeasuredComparison` as a Rust caller uses them:
//! a judgement saved with an input, read back and written again as saved; the settings a
//! result is judged under; and the phrases a judged report gives regressions and changes
//! of measurement the shared journeys do not reach.

use onebudgetspec_core::config::{self, Analysis, Layer, Sources};
use onebudgetspec_core::history::{BaseHistory, ChangeQuery, ChangeState, SavedRuns, change};
use onebudgetspec_core::measured::{
    ComparisonAnalysis, Extras, Link, MeasuredComparison, MeasuredInput, MeasuredRun,
    SavedAnalysis, compare, read_input, render_markdown, render_text, result_name,
};
use onebudgetspec_core::testing::{BudgetScenario, Event, Generated, Scenario};
use onebudgetspec_core::{Verdict, judge};
use serde_json::{Value, json};

fn generated() -> Generated {
    let mut scenario = Scenario::new(61, 40);
    let mut budget = BudgetScenario::new("build", 100.0, 2.0);
    budget.threshold = 140.0;
    budget.events.push(Event::Shift { at: 15, by: 8.0 });
    scenario.budgets.push(budget);
    scenario.generate()
}

fn pull_request(generated: &Generated, value: f64) -> MeasuredRun {
    let mut run = generated.run_at(39).unwrap().clone();
    run.run.head_sha = "pr".into();
    run.run.run_id = "pr-run".into();
    let result = &mut run.run.results.results[0];
    let (verdict, headroom, percent) = judge(result.direction, result.threshold, value);
    result.actual = Some(value);
    result.verdict = verdict;
    result.headroom = Some(headroom);
    result.headroom_percent = percent;
    run
}

fn history(generated: &Generated) -> BaseHistory {
    BaseHistory::new(generated.base.clone(), generated.saved())
}

#[test]
fn a_saved_judgement_is_written_back_as_saved_until_it_is_changed() {
    let generated = generated();
    let input = MeasuredInput::from_history_with(
        pull_request(&generated, 150.0),
        &history(&generated),
        &Analysis::default(),
    );
    assert!(input.baseline.len() <= 20);
    let mut written = serde_json::to_value(&input).unwrap();
    // A saved file formatted by hand keeps its own spacing.
    let spaced = written["analysis"].to_string().replace(",\"", ", \"");
    written.as_object_mut().unwrap().remove("analysis");
    let text = written.to_string();
    let text = format!("{},\"analysis\": {spaced}}}", &text[..text.len() - 1]);
    let (read, diagnostics) = read_input(text.as_bytes()).unwrap();
    assert!(diagnostics.is_empty());
    assert_eq!(read.analysis, input.analysis);
    assert!(serde_json::to_string(&read).unwrap().contains(&spaced));
    let compared = compare(&read, &Analysis::default());
    assert!(serde_json::to_string(&compared).unwrap().contains(&spaced));
    // Changed, it is written as it now reads.
    let mut changed = read.clone();
    changed.analysis.as_mut().unwrap().regressions_saved = false;
    let rewritten = serde_json::to_value(&changed).unwrap();
    assert_eq!(rewritten["analysis"]["regressions_saved"], false);
    assert!(!serde_json::to_string(&changed).unwrap().contains(&spaced));
    // An analysis that is not one is refused, naming it.
    let broken = text.replace("\"regressions_saved\":true", "\"regressions_saved\":3");
    assert!(
        read_input(broken.as_bytes())
            .unwrap_err()
            .starts_with("analysis:")
    );
}

#[test]
fn a_comparison_reads_back_from_what_it_writes_and_from_todays_report() {
    let generated = generated();
    let input = MeasuredInput::from_history_with(
        pull_request(&generated, 150.0),
        &history(&generated),
        &Analysis::default(),
    );
    let compared = compare(&input, &Analysis::default());
    assert!(compared.report.rows[0].flag);
    assert!(compared.judged("budgets.yaml", "build").is_some());
    let read: MeasuredComparison =
        serde_json::from_str(&serde_json::to_string(&compared).unwrap()).unwrap();
    assert_eq!(read.report, compared.report);
    assert_eq!(read.analysis, compared.analysis);
    // Today's report reads as one judged by nothing under the defaults.
    let today = onebudgetspec_core::compare(&input.input());
    let read: MeasuredComparison =
        serde_json::from_str(&serde_json::to_string(&today).unwrap()).unwrap();
    assert_eq!(read.analysis, ComparisonAnalysis::new(Analysis::default()));
    let made = MeasuredComparison::new(today.clone());
    assert_eq!(made.exit_code(), today.exit_code());
    assert!(made.analysis.budgets.is_empty() && !made.analysis.regressions_saved);
    // Today's input carries no judgement, and judged here it says so.
    let plain = MeasuredInput::new(input.input());
    assert!(plain.analysis.is_none());
    let here = compare(&plain, &Analysis::default());
    assert!(!here.analysis.regressions_saved);
    assert_eq!(here.report.rows[0].flag, compared.report.rows[0].flag);
}

#[test]
fn a_result_is_judged_under_its_own_analysis_as_the_project_layer() {
    let generated = generated();
    let mut pr = pull_request(&generated, 150.0);
    let mut saved = SavedAnalysis::default();
    saved.min_noise_ratio = Some(4.0);
    pr.analysis = Some(saved);
    let directory = tempfile::tempdir().unwrap();
    let mut sources = Sources::new(directory.path());
    sources.sets = vec!["analysis.confidence=0.99".into()];
    let resolved =
        config::resolve_for_result(&sources, pr.analysis.as_ref(), &result_name(&pr)).unwrap();
    let analysis = &resolved.analysis;
    assert_eq!(analysis.min_noise_ratio.value.to_bits(), 4.0_f64.to_bits());
    assert_eq!(analysis.min_noise_ratio.layer, Layer::Project);
    assert_eq!(analysis.min_noise_ratio.name.as_deref(), Some("run pr-run"));
    assert_eq!(analysis.confidence.layer, Layer::Flag);
    assert_eq!(analysis.min_measurements.layer, Layer::Default);
    assert_eq!(resolved.saved_analysis(), pr.analysis);
    // A named file replaces both files and the result's analysis with them.
    std::fs::write(
        directory.path().join("named.yaml"),
        "analysis:\n  noise_floor_percent: 2\n",
    )
    .unwrap();
    sources.config_file = Some("named.yaml".into());
    let named =
        config::resolve_for_result(&sources, pr.analysis.as_ref(), &result_name(&pr)).unwrap();
    assert_eq!(named.analysis.min_noise_ratio.layer, Layer::Default);
    assert_eq!(named.analysis.noise_floor_percent.layer, Layer::Project);
    // In this process, as its settings are in force.
    let process = config::resolve_for_result(
        &Sources::from_process(Vec::new(), None).unwrap(),
        pr.analysis.as_ref(),
        &result_name(&pr),
    )
    .unwrap();
    assert_eq!(
        MeasuredInput::from_history(pr.clone(), &history(&generated)).unwrap(),
        MeasuredInput::from_history_with(pr, &history(&generated), &process.analysis)
    );
}

#[test]
fn a_change_asked_about_by_its_commit_alone_or_nothing_says_what_it_has() {
    let generated = generated();
    let saved = generated.saved();
    let analysis = Analysis::default();
    let nowhere = change(
        &generated.base,
        &saved,
        &ChangeQuery::new("pull/1").head("pr").landed("not-a-commit"),
        &analysis,
        "owner/repo",
    );
    assert_eq!(nowhere.state, ChangeState::Unavailable);
    assert!(nowhere.reason.as_deref().unwrap().contains("not on main"));
    let nothing = change(
        &generated.base,
        &saved,
        &ChangeQuery::new("pull/1"),
        &analysis,
        "owner/repo",
    );
    assert_eq!(nothing.state, ChangeState::Pending);
    assert_eq!(nothing.reason.as_deref(), Some("no head was given"));
    // Landed with no head, its result is the base run of its commit.
    let landed = change(
        &generated.base,
        &saved,
        &ChangeQuery::new("pull/1").landed(generated.commit(15).sha.clone()),
        &analysis,
        "owner/repo",
    );
    assert_eq!(landed.state, ChangeState::Measured);
    assert_eq!(
        landed.commit.as_ref().unwrap().sha,
        generated.commit(15).sha
    );
    assert_eq!(
        landed.rows[0].current,
        generated.run_at(15).unwrap().run.results.results[0].actual
    );
    let mut empty = SavedRuns::new();
    let mut unmeasured = generated.run_at(39).unwrap().clone();
    unmeasured.run.head_sha = "empty".into();
    for result in &mut unmeasured.run.results.results {
        result.actual = None;
        result.verdict = Verdict::Error;
        result.headroom = None;
        result.headroom_percent = None;
        result.error = Some("not measured".into());
    }
    empty.add("empty", unmeasured);
    let unmeasured = change(
        &generated.base,
        &empty,
        &ChangeQuery::new("pull/2").head("empty"),
        &analysis,
        "owner/repo",
    );
    assert_eq!(unmeasured.state, ChangeState::Unmeasured);
}

/// A comparison of `input` judged as `analysis` states.
fn judged_as(input: &MeasuredInput, analysis: Value) -> MeasuredComparison {
    let mut written = serde_json::to_value(input).unwrap();
    written["analysis"] = analysis;
    let (read, _) = read_input(written.to_string().as_bytes()).unwrap();
    compare(&read, &Analysis::default())
}

#[test]
fn a_judged_report_names_each_kind_of_regression_and_change_of_measurement() {
    let generated = generated();
    let mut pr = pull_request(&generated, 120.0);
    let mut budget = pr
        .budget_extras("budgets.yaml", "build")
        .cloned()
        .unwrap_or_default();
    budget.commit_related = false;
    pr.set_budget_extras("budgets.yaml", "build", budget);
    let input = MeasuredInput::new(onebudgetspec_core::comparison::ComparisonInput {
        schema_version: 1,
        current: pr.run.clone(),
        baseline: generated.runs[20..]
            .iter()
            .map(|run| run.run.clone())
            .collect(),
    });
    let commit = json!({"sha": "abcdef1234567", "summary": "", "author": "", "committed_at": "2026-01-01T00:00:00Z"});
    let later = json!({"sha": "1234567abcdef", "summary": "", "author": "", "committed_at": "2026-01-02T00:00:00Z"});
    let level = json!({"mean": 100.0, "noise": 2.0, "measurements": 10});
    let gradual = json!({
        "state": "open", "opened_at": "2026-01-01T00:00:00Z", "gradual": true, "normal": level,
        "noise_ratio": 4.0, "amount": 8.0, "percent": 8.0, "saved_steps": true,
        "suspects": {"commits": [], "total": 0, "span": {"first": commit, "last": later}},
    });
    let untimed = json!({
        "state": "open", "opened_at": "2026-01-03T04:05:00Z", "gradual": false, "normal": level,
        "noise_ratio": 4.0, "amount": -8.0,
    });
    let many = json!({
        "state": "open", "opened_at": "2026-01-01T00:00:00Z", "gradual": false, "normal": level,
        "noise_ratio": 4.0, "amount": 8.0, "percent": 8.0,
        "suspects": {"commits": [commit, later], "total": 2},
    });
    let remeasured = json!({
        "at": "2026-01-05T00:00:00Z", "changed": ["direction", "measure"],
        "from": {"measure_unit": "s", "direction": "min"}, "regression": many,
    });
    let settings = serde_json::to_value(Analysis::default()).unwrap();
    for (regression, shown) in [
        (
            gradual,
            "worse since abcdef1, gradually to 1234567, by +8 s (+8%), 4.0σ; opened at steps found under the repository's own settings",
        ),
        (untimed, "worse since 2026-01-03 04:05 UTC, by -8 s, 4.0σ"),
        (
            many.clone(),
            "worse since abcdef1, by +8 s (+8%), 4.0σ; suspects (2 commits): abcdef1, 1234567",
        ),
    ] {
        let compared = judged_as(
            &input,
            json!({
                "settings": settings, "regressions_saved": true, "removed": [],
                "budgets": [{"file": "budgets.yaml", "id": "build", "regression": regression}],
            }),
        );
        for rendered in [render_markdown(&compared), render_text(&compared)] {
            assert!(rendered.contains(shown), "{shown}\n{rendered}");
        }
        // A figure commits do not cause is never flagged, whatever its range.
        assert!(!compared.report.rows[0].flag);
    }
    let compared = judged_as(
        &input,
        json!({
            "settings": settings, "regressions_saved": true, "removed": [],
            "budgets": [{"file": "budgets.yaml", "id": "build", "remeasured": remeasured}],
        }),
    );
    for rendered in [render_markdown(&compared), render_text(&compared)] {
        assert!(
            rendered.contains("Measured differently (direction was min, way of measuring changed); it was worse when the measurement changed, since abcdef1"),
            "{rendered}"
        );
    }
}

/// A saved baseline step of `mean` with the expected range `low` to `high`.
fn step(mean: f64, low: f64, high: f64, sd: f64, measurements: u32) -> Value {
    json!({
        "from": "2026-01-01T00:00:00Z", "to": "2026-01-02T00:00:00Z", "mean": mean,
        "low": low, "high": high, "sd": sd, "noise": if sd > 0.0 { "measured" } else { "zero" },
        "measurements": measurements,
    })
}

/// A saved judgement under the defaults of `budgets`, with `removed`.
fn saved_analysis(budgets: Value, removed: Value) -> Value {
    let mut analysis = json!({
        "settings": serde_json::to_value(Analysis::default()).unwrap(),
        "regressions_saved": true,
    });
    analysis["budgets"] = budgets;
    analysis["removed"] = removed;
    analysis
}

/// What reading the change's 120 under a limit of 140, saved with `analysis`, gives.
fn read_saved(analysis: Value) -> Result<(), String> {
    let generated = generated();
    let input = MeasuredInput::new(onebudgetspec_core::comparison::ComparisonInput {
        schema_version: 1,
        current: pull_request(&generated, 120.0).run,
        baseline: Vec::new(),
    });
    let mut written = serde_json::to_value(&input).unwrap();
    written["analysis"] = analysis;
    read_input(written.to_string().as_bytes()).map(|_| ())
}

fn refused_as(cases: Vec<(Value, &str)>) {
    for (analysis, refused) in cases {
        let error = read_saved(analysis).unwrap_err();
        assert!(
            error.starts_with("analysis: ") && error.contains(refused),
            "{refused}: {error}"
        );
    }
}

/// A removed budget's open regression.
fn open_regression() -> Value {
    json!({
        "state": "open", "opened_at": "2026-01-01T00:00:00Z", "gradual": false,
        "normal": {"mean": 100.0, "noise": 2.0, "measurements": 10},
        "noise_ratio": 4.0, "amount": 8.0,
    })
}

fn removed(id: &str, regression: &Value) -> Value {
    json!({"file": "budgets.yaml", "id": id, "measure_unit": "s", "direction": "max", "regression": regression})
}

#[test]
fn a_saved_budget_judgement_no_judging_could_write_is_refused_naming_what_is_wrong() {
    let judged = |baseline: Value| {
        saved_analysis(
            json!([{"file": "budgets.yaml", "id": "build", "baseline": baseline}]),
            json!([]),
        )
    };
    // The result is 120 under a limit of 140: one loosened from 110 to it takes it in.
    let accepted = |from: f64, to: f64| {
        saved_analysis(
            json!([{"file": "budgets.yaml", "id": "build", "accepted": [from, to]}]),
            json!([]),
        )
    };
    assert_eq!(
        read_saved(judged(step(100.0, 95.0, 105.0, 2.0, 10))),
        Ok(())
    );
    assert_eq!(read_saved(accepted(110.0, 140.0)), Ok(()));
    let range = "budgets.yaml#build's expected range must be finite and hold its mean";
    let loosen = "budgets.yaml#build's accepted limits must loosen";
    refused_as(vec![
        (judged(step(110.0, 95.0, 105.0, 2.0, 10)), range),
        (judged(step(100.0, 105.0, 95.0, 2.0, 10)), range),
        (judged(step(100.0, 95.0, 105.0, -2.0, 10)), range),
        (judged(step(100.0, 95.0, 105.0, 2.0, 0)), range),
        (accepted(150.0, 140.0), loosen),
        (accepted(110.0, 160.0), loosen),
        (accepted(100.0, 110.0), loosen),
        (
            saved_analysis(
                json!([{"file": "budgets.yaml", "id": "build"}, {"file": "budgets.yaml", "id": "build"}]),
                json!([]),
            ),
            "budgets.yaml#build is judged more than once",
        ),
        (
            saved_analysis(json!([{"file": "budgets.yaml", "id": "gone"}]), json!([])),
            "budgets.yaml#gone is judged but the change's run does not declare it",
        ),
    ]);
}

#[test]
fn a_saved_removed_budget_no_judging_could_write_is_refused_naming_what_is_wrong() {
    let open = open_regression();
    let mut closed = open.clone();
    closed["state"] = json!("fixed");
    closed["closed_at"] = json!("2026-01-02T00:00:00Z");
    assert_eq!(
        read_saved(saved_analysis(json!([]), json!([removed("gone", &open)]))),
        Ok(())
    );
    refused_as(vec![
        (
            saved_analysis(json!([]), json!([removed("gone", &closed)])),
            "budgets.yaml#gone is removed with a regression that is not open",
        ),
        (
            saved_analysis(json!([]), json!([removed("build", &open)])),
            "budgets.yaml#build is removed but the change's run declares it",
        ),
        (
            saved_analysis(
                json!([]),
                json!([removed("gone", &open), removed("gone", &open)]),
            ),
            "budgets.yaml#gone is removed more than once",
        ),
    ]);
}

#[test]
fn a_saved_regression_no_history_could_find_is_refused_wherever_it_is_held() {
    let open = open_regression();
    let mut closed_early = open.clone();
    closed_early["state"] = json!("fixed");
    closed_early["closed_at"] = json!("2025-12-31T00:00:00Z");
    let mut open_closed = open.clone();
    open_closed["closed_at"] = json!("2026-01-02T00:00:00Z");
    let mut negative_noise = open.clone();
    negative_noise["normal"]["noise"] = json!(-1.0);
    let mut negative_ratio = open.clone();
    negative_ratio["noise_ratio"] = json!(-4.0);
    let mut no_measurements = open.clone();
    no_measurements["normal"]["measurements"] = json!(0);
    let held = |regression: &Value| {
        let remeasured = json!({
            "at": "2026-01-05T00:00:00Z", "changed": ["unit"],
            "from": {"measure_unit": "ms", "direction": "max"}, "regression": regression,
        });
        [
            saved_analysis(
                json!([{"file": "budgets.yaml", "id": "build", "regression": regression}]),
                json!([]),
            ),
            saved_analysis(
                json!([{"file": "budgets.yaml", "id": "build", "remeasured": remeasured}]),
                json!([]),
            ),
            saved_analysis(json!([]), json!([removed("gone", regression)])),
        ]
    };
    for analysis in held(&open) {
        assert_eq!(read_saved(analysis), Ok(()));
    }
    let figures = "'s regression must have finite figures";
    let closing = "regression must be open with no closing, or closed no earlier";
    for (regression, refused) in [
        (&negative_noise, figures),
        (&negative_ratio, figures),
        (&no_measurements, figures),
        (&open_closed, closing),
        (&closed_early, closing),
    ] {
        for analysis in held(regression) {
            let error = read_saved(analysis).unwrap_err();
            assert!(error.contains(refused), "{refused}: {error}");
        }
    }
    let nothing_changed = json!({
        "at": "2026-01-05T00:00:00Z", "changed": [],
        "from": {"measure_unit": "ms", "direction": "max"},
    });
    refused_as(vec![(
        saved_analysis(
            json!([{"file": "budgets.yaml", "id": "build", "remeasured": nothing_changed}]),
            json!([]),
        ),
        "budgets.yaml#build is measured differently with nothing changed",
    )]);
}

#[test]
fn an_input_or_report_read_through_serde_is_refused_as_read_input_refuses_it() {
    let generated = generated();
    let input = MeasuredInput::from_history_with(
        pull_request(&generated, 150.0),
        &history(&generated),
        &Analysis::default(),
    );
    let compared = compare(&input, &Analysis::default());
    let written = serde_json::to_value(&input).unwrap();
    let report = serde_json::to_value(&compared).unwrap();
    assert!(serde_json::from_value::<MeasuredInput>(written.clone()).is_ok());
    assert!(serde_json::from_value::<MeasuredComparison>(report.clone()).is_ok());
    let twice =
        json!([{"file": "budgets.yaml", "id": "build"}, {"file": "budgets.yaml", "id": "build"}]);
    let refusals = |document: &Value, version: &str| {
        let mut judged_twice = document.clone();
        judged_twice["analysis"]["budgets"] = twice.clone();
        let mut other_version = document.clone();
        other_version["schema_version"] = json!(2);
        let mut invalid_run = document.clone();
        invalid_run["current"]["head_sha"] = json!(" ");
        vec![
            (
                judged_twice,
                "analysis: budgets.yaml#build is judged more than once".to_owned(),
            ),
            (
                other_version,
                format!("unsupported {version} schema_version"),
            ),
            (invalid_run, "head_sha".to_owned()),
        ]
    };
    for (broken, refused) in refusals(&written, "comparison input") {
        let error = serde_json::from_value::<MeasuredInput>(broken)
            .unwrap_err()
            .to_string();
        assert!(error.contains(&refused), "{refused}: {error}");
    }
    for (broken, refused) in refusals(&report, "comparison report") {
        let error = serde_json::from_value::<MeasuredComparison>(broken)
            .unwrap_err()
            .to_string();
        assert!(error.contains(&refused), "{refused}: {error}");
    }
}

/// `pr` with its one budget a minimum, limited at `limit`.
fn minimum(mut pr: MeasuredRun, limit: f64) -> MeasuredRun {
    pr.run.catalog[0].direction = onebudgetspec_core::Direction::Min;
    pr.run.catalog[0].threshold = limit;
    let result = &mut pr.run.results.results[0];
    result.direction = onebudgetspec_core::Direction::Min;
    result.threshold = limit;
    let value = result.actual.unwrap();
    let (verdict, headroom, percent) = judge(result.direction, limit, value);
    result.verdict = verdict;
    result.headroom = Some(headroom);
    result.headroom_percent = percent;
    pr
}

#[test]
fn a_minimum_is_flagged_below_its_range_and_its_changes_round_to_an_unsigned_zero() {
    let generated = generated();
    let input = |value: f64| {
        MeasuredInput::new(onebudgetspec_core::comparison::ComparisonInput {
            schema_version: 1,
            current: minimum(pull_request(&generated, value), 50.0).run,
            baseline: Vec::new(),
        })
    };
    let budget = |baseline: Value| {
        saved_analysis(
            json!([{"file": "budgets.yaml", "id": "build", "baseline": baseline}]),
            json!([]),
        )
    };
    // Below the range of a minimum is worse: flagged, its fall stated.
    let fell = judged_as(&input(80.0), budget(step(100.0, 95.0, 105.0, 2.0, 10)));
    assert!(fell.report.rows[0].flag);
    for rendered in [render_markdown(&fell), render_text(&fell)] {
        assert!(
            rendered.contains("expected 95 to 105 s, from 10 commits · -20 s (-20%), 10.0σ"),
            "{rendered}"
        );
    }
    // Above it is better: never flagged.
    let rose = judged_as(&input(120.0), budget(step(100.0, 95.0, 105.0, 2.0, 10)));
    assert!(!rose.report.rows[0].flag);
    // A fall and a rise too small to show a percent read as an unsigned 0.0%.
    let tiny_fall = judged_as(
        &input(99.96),
        budget(step(100.0, 99.999, 100.001, 0.001, 10)),
    );
    assert!(tiny_fall.report.rows[0].flag);
    let tiny_rise = MeasuredInput::new(onebudgetspec_core::comparison::ComparisonInput {
        schema_version: 1,
        current: pull_request(&generated, 100.04).run,
        baseline: Vec::new(),
    });
    let tiny_rise = judged_as(&tiny_rise, budget(step(100.0, 99.999, 100.001, 0.001, 10)));
    assert!(tiny_rise.report.rows[0].flag);
    for compared in [&tiny_fall, &tiny_rise] {
        for rendered in [render_markdown(compared), render_text(compared)] {
            assert!(rendered.contains("(0.0%), 40.0σ"), "{rendered}");
            assert!(
                !rendered.contains("-0.0%") && !rendered.contains("+0.0%"),
                "{rendered}"
            );
        }
    }
}

#[test]
fn a_flag_from_a_level_that_never_varied_says_so_and_states_no_percent_of_zero() {
    let generated = generated();
    let input = MeasuredInput::new(onebudgetspec_core::comparison::ComparisonInput {
        schema_version: 1,
        current: pull_request(&generated, 120.0).run,
        baseline: Vec::new(),
    });
    let compared = judged_as(
        &input,
        saved_analysis(
            json!([{"file": "budgets.yaml", "id": "build", "baseline": step(0.0, 0.0, 0.0, 0.0, 5)}]),
            json!([]),
        ),
    );
    assert!(compared.report.rows[0].flag);
    for rendered in [render_markdown(&compared), render_text(&compared)] {
        assert!(
            rendered.contains(
                "expected 0 to 0 s, from 5 commits · +120 s, from a level that never varied"
            ),
            "{rendered}"
        );
        assert!(
            !rendered.contains('σ') && !rendered.contains("+120 s ("),
            "{rendered}"
        );
    }
}

#[test]
fn regressions_of_one_id_in_two_files_are_told_apart_and_a_link_keeps_its_brackets() {
    let generated = generated();
    let mut pr = pull_request(&generated, 120.0);
    let mut other = pr.run.catalog[0].clone();
    "nested/budgets.yaml".clone_into(&mut other.file);
    pr.run.catalog.push(other);
    let mut result = pr.run.results.results[0].clone();
    "nested/budgets.yaml".clone_into(&mut result.file);
    pr.run.results.results.push(result);
    let mut extras = Extras::default();
    extras.link = Some(Link::new("https://traces.example.test/run_(1)", "Trace [main]").unwrap());
    pr.set_extras("budgets.yaml", "build", extras);
    let mut input = MeasuredInput::new(onebudgetspec_core::comparison::ComparisonInput {
        schema_version: 1,
        current: pr.run.clone(),
        baseline: Vec::new(),
    });
    // The result's own link is an addition today's input does not carry.
    input.current = pr;
    let open = json!({
        "state": "open", "opened_at": "2026-01-01T00:00:00Z", "gradual": false,
        "normal": {"mean": 100.0, "noise": 2.0, "measurements": 10},
        "noise_ratio": 4.0, "amount": 8.0, "percent": 8.0,
    });
    let compared = judged_as(
        &input,
        saved_analysis(
            json!([
                {"file": "budgets.yaml", "id": "build", "regression": open},
                {"file": "nested/budgets.yaml", "id": "build", "regression": open},
            ]),
            json!([]),
        ),
    );
    let markdown = render_markdown(&compared);
    assert!(
        markdown.contains("- **build** (budgets.yaml): worse since"),
        "{markdown}"
    );
    assert!(
        markdown.contains("- **build** (nested/budgets.yaml): worse since"),
        "{markdown}"
    );
    assert!(
        markdown.contains("[Trace \\[main\\]](https://traces.example.test/run_%281%29)"),
        "{markdown}"
    );
    let text = render_text(&compared);
    assert!(
        text.contains("Trace [main] <https://traces.example.test/run_(1)>"),
        "{text}"
    );
}
