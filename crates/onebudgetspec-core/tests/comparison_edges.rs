//! Untrusted saved artifacts exercise the public parser, selection and rendering boundary.
use onebudgetspec_core::comparison::{
    BudgetRun, ComparisonInput, RollingHistory, compare, compare_json, render_markdown,
    validate_history, validate_run,
};
use onebudgetspec_core::{Direction, Verdict, judge};
use serde_json::{Value, json};

fn observation(actual: f64) -> BudgetRun {
    let mut run: BudgetRun =
        serde_json::from_str(include_str!("fixtures/budget-run.json")).unwrap();
    set_actual(&mut run, actual);
    run
}
fn set_actual(run: &mut BudgetRun, actual: f64) {
    let result = &mut run.results.results[0];
    let (verdict, headroom, percent) = judge(result.direction, result.threshold, actual);
    result.actual = Some(actual);
    result.verdict = verdict;
    result.headroom = Some(headroom);
    result.headroom_percent = percent;
    result.error = None;
}
fn saved(n: usize) -> ComparisonInput {
    ComparisonInput {
        schema_version: 1,
        current: observation(15.0),
        baseline: (0..n)
            .map(|i| {
                let mut run = observation(10.0);
                run.head_sha = format!("base-{i:02}");
                run
            })
            .collect(),
    }
}
fn encode(input: &ComparisonInput) -> Vec<u8> {
    serde_json::to_vec(input).unwrap()
}
fn errored(run: &mut BudgetRun) {
    let result = &mut run.results.results[0];
    result.actual = None;
    result.headroom = None;
    result.headroom_percent = None;
    result.verdict = Verdict::Error;
    result.error = Some("cancelled measurement".into());
}

#[test]
fn newest_twenty_heads_and_equal_attempt_ties_are_deterministic() {
    let mut input = saved(25);
    for (i, run) in input.baseline.iter_mut().enumerate() {
        run.completed_at = format!("2026-10-{:02}T00:00:00Z", i + 1);
        set_actual(run, f64::from(u32::try_from(i).unwrap()));
    }
    let mut attempt = input.baseline[24].clone();
    attempt.attempt = 2;
    attempt.completed_at = "2026-10-26T01:00:00+01:00".into();
    attempt.run_id = "a".into();
    set_actual(&mut attempt, 100.0);
    input.baseline.push(attempt.clone());
    attempt.run_id = "b".into();
    set_actual(&mut attempt, 200.0);
    input.baseline.push(attempt.clone());
    attempt.completed_at = "2026-10-25T00:00:00Z".into();
    attempt.run_id = "z".into();
    set_actual(&mut attempt, 999.0);
    input.baseline.push(attempt);
    let report = compare_json(&encode(&input)).unwrap();
    assert_eq!(report.rows[0].baseline_n, 20);
    assert!((report.rows[0].mean.unwrap() - 23.3).abs() < 1e-10);
    // One line names the selected range; the runs themselves stay in the saved input.
    assert_eq!(
        report.diagnostics,
        ["baseline: 20 base commits, base-05 … base-24"]
    );
}

#[test]
fn unavailable_and_rejected_samples_keep_their_precise_reasons() {
    let mut input = saved(5);
    input.current.results.results.clear();
    input
        .current
        .unavailable
        .push(onebudgetspec_core::comparison::UnavailableBudget {
            file: "budgets.yaml".into(),
            id: "latency".into(),
            reason: "command is not installed".into(),
        });
    input.baseline[0].catalog.clear();
    input.baseline[0].results.results.clear();
    input.baseline[1].results.results.clear();
    input.baseline[1].unavailable = input.current.unavailable.clone();
    input.baseline[2].results.results.clear();
    errored(&mut input.baseline[3]);
    input.baseline[4].catalog[0]
        .command
        .push("changed scope".into());
    let report = compare_json(&encode(&input)).unwrap();
    let row = &report.rows[0];
    assert_eq!(row.baseline_n, 0);
    assert_eq!(row.verdict, None);
    assert_eq!(row.current, None);
    for reason in [
        "command is not installed",
        "catalog entry absent",
        "measurement absent or incomplete",
        "cancelled measurement",
        "scope mismatch",
    ] {
        assert!(
            row.unavailable.as_ref().unwrap().contains(reason),
            "{reason}"
        );
    }
    for scope in ["unit", "direction", "measure", "timeout"] {
        let mut input = saved(5);
        let run = &mut input.baseline[0];
        match scope {
            "unit" => {
                run.catalog[0].unit = "bytes".into();
                run.results.results[0].unit = "bytes".into();
            }
            "direction" => {
                run.catalog[0].direction = Direction::Min;
                run.results.results[0].direction = Direction::Min;
                set_actual(run, 10.0);
            }
            "measure" => run.catalog[0].measure = onebudgetspec_core::Measure::Elapsed,
            _ => run.catalog[0].timeout_seconds = Some(7),
        }
        let row = &compare_json(&encode(&input)).unwrap().rows[0];
        assert_eq!(row.baseline_n, 4, "{scope}");
        assert!(row.unavailable.as_ref().unwrap().contains("scope mismatch"));
    }
    let mut changed_threshold = saved(5);
    for run in &mut changed_threshold.baseline {
        run.catalog[0].threshold = 5.0;
        run.results.results[0].threshold = 5.0;
        set_actual(run, 10.0);
        assert_eq!(run.results.results[0].verdict, Verdict::Over);
    }
    let row = &compare_json(&encode(&changed_threshold)).unwrap().rows[0];
    assert_eq!(row.baseline_n, 5);
    assert_eq!(row.mean, Some(10.0));
    assert!((row.threshold - 12.0).abs() < f64::EPSILON);
}

#[test]
fn malformed_current_artifacts_are_refused_and_bad_baselines_are_diagnostic() {
    let valid = serde_json::to_value(saved(5)).unwrap();
    for (pointer, invalid) in [
        ("/schema_version", json!(2)),
        ("/current/schema_version", json!(2)),
        ("/current/results/schema_version", json!(2)),
        ("/current/repository", json!("")),
        ("/current/base_ref", json!("")),
        ("/current/head_sha", json!("")),
        ("/current/run_id", json!("")),
        ("/current/run_url", json!("")),
        ("/current/attempt", json!(0)),
        ("/current/completed_at", json!("yesterday")),
        ("/current/enforcement_exclude_labels", json!(["BAD"])),
        ("/current/catalog/0/id", json!("BAD")),
        ("/current/catalog/0/file", json!("../bad")),
        ("/current/catalog/0/unit", json!("BAD")),
        ("/current/catalog/0/threshold", json!(-1)),
        ("/current/catalog/0/timeout_seconds", json!(0)),
        ("/current/catalog/0/command", json!([])),
        ("/current/catalog/0/command/0", json!("")),
        ("/current/results/results/0/id", json!("unlisted")),
        (
            "/current/results/results/0/ended_at",
            json!("2020-01-01T00:00:00Z"),
        ),
        ("/current/catalog/0/labels", json!(["BAD"])),
        ("/current/results/results/0/unit", json!("bytes")),
        ("/current/results/results/0/threshold", json!(1)),
        ("/current/results/results/0/labels", json!([])),
        ("/current/results/results/0/verdict", json!("within")),
        ("/current/results/results/0/headroom", json!(0)),
        ("/current/results/results/0/headroom_percent", Value::Null),
        ("/current/results/results/0/error", json!("contradictory")),
        (
            "/current/unavailable",
            json!([{"file":"budgets.yaml","id":"latency","reason":"already measured"}]),
        ),
    ] {
        let mut invalid_input = valid.clone();
        *invalid_input.pointer_mut(pointer).unwrap() = invalid;
        assert!(
            compare_json(&serde_json::to_vec(&invalid_input).unwrap()).is_err(),
            "{pointer}"
        );
    }
    for pointer in ["/current/catalog", "/current/results/results"] {
        let mut input = valid.clone();
        let array = input.pointer_mut(pointer).unwrap().as_array_mut().unwrap();
        array.push(array[0].clone());
        assert!(compare_json(&serde_json::to_vec(&input).unwrap()).is_err());
    }
    let mut mismatched = saved(5);
    mismatched.current.results.results[0].direction = Direction::Min;
    set_actual(&mut mismatched.current, 15.0);
    let mismatch = compare_json(&encode(&mismatched)).unwrap_err();
    assert!(mismatch.contains("mismatched result"));
    let mut invalid = valid;
    invalid["baseline"][0]["results"]["results"][0]["verdict"] = json!("over");
    let report = compare_json(&serde_json::to_vec(&invalid).unwrap()).unwrap();
    assert_eq!(report.rows[0].baseline_n, 4);
    assert_eq!(report.current.results.exit_code(), 1);
    assert!(report.diagnostics.iter().any(|d| d.contains("contradicts")));
}

#[test]
fn typed_invalid_inputs_and_extreme_arithmetic_have_no_invented_statistics() {
    let mut input = saved(5);
    input.schema_version = 2;
    let report = compare(&input);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.contains("schema_version"))
    );
    assert_eq!(report.rows[0].mean, None);
    input.schema_version = 1;
    input.current.repository.clear();
    assert!(
        compare(&input)
            .diagnostics
            .iter()
            .any(|d| d.contains("current:"))
    );
    input = saved(5);
    input.baseline[0].results.results[0].actual = Some(f64::NAN);
    assert_eq!(compare(&input).rows[0].baseline_n, 4);
    for run in std::iter::once(&mut input.current).chain(input.baseline.iter_mut()) {
        run.catalog[0].threshold = 0.0;
        run.results.results[0].threshold = 0.0;
        set_actual(run, 0.0);
    }
    for (run, value) in
        input
            .baseline
            .iter_mut()
            .zip([-f64::MAX, -f64::MAX, -f64::MAX, f64::MAX, f64::MAX])
    {
        set_actual(run, value);
    }
    let report = compare_json(&encode(&input)).unwrap();
    assert_eq!(report.rows[0].sd, None);
    assert!(
        report.rows[0]
            .unavailable
            .as_ref()
            .unwrap()
            .contains("finite range")
    );
    for run in &mut input.baseline {
        set_actual(run, f64::MIN_POSITIVE);
    }
    set_actual(&mut input.current, 1.0);
    let report = compare_json(&encode(&input)).unwrap();
    assert_eq!(report.rows[0].percent_change, None);
    assert!(
        report.rows[0]
            .unavailable
            .as_ref()
            .unwrap()
            .contains("percent change exceeds")
    );
    for (run, value) in
        input
            .baseline
            .iter_mut()
            .zip([0.0, f64::MIN_POSITIVE, 0.0, f64::MIN_POSITIVE, 0.0])
    {
        set_actual(run, value);
    }
    set_actual(&mut input.current, f64::MAX);
    let report = compare_json(&encode(&input)).unwrap();
    assert_eq!(report.rows[0].sigma_change, None);
    assert!(
        report.rows[0]
            .unavailable
            .as_ref()
            .unwrap()
            .contains("sigma change exceeds")
    );
}

#[test]
fn rolling_history_rejects_invalid_headers_duplicates_and_nested_runs() {
    let input = saved(20);
    let valid = RollingHistory {
        schema_version: 1,
        repository: "owner/repo".into(),
        base_ref: "main".into(),
        runs: input.baseline,
    };
    validate_history(&valid).unwrap();
    for change in [
        "version",
        "excess",
        "duplicate",
        "ref",
        "repository",
        "nested",
    ] {
        let mut history = valid.clone();
        match change {
            "version" => history.schema_version = 2,
            "excess" => history.runs.push(history.runs[0].clone()),
            "duplicate" => history.runs[1] = history.runs[0].clone(),
            "ref" => history.base_ref = "other".into(),
            "repository" => history.repository.clear(),
            _ => history.runs[0].attempt = 0,
        }
        assert!(validate_history(&history).is_err(), "{change}");
    }
    let mut run = observation(1.0);
    run.results.results[0].host.load1 = Some(f64::INFINITY);
    assert!(validate_run(&run).is_err());
}

/// A run of `keys`' budgets in that order, each with a limit and unit of its own, whose
/// results are saved in the reverse order.
fn run_of(keys: &[(&str, &str)]) -> BudgetRun {
    let mut run = observation(15.0);
    let (budget, result) = (run.catalog.remove(0), run.results.results.remove(0));
    for (at, (file, id)) in (1_u32..).zip(keys) {
        let mut budget = budget.clone();
        budget.file = (*file).into();
        budget.id = (*id).into();
        budget.threshold = f64::from(at);
        budget.unit = format!("unit-{at}");
        let mut result = result.clone();
        result.file.clone_from(&budget.file);
        result.id.clone_from(&budget.id);
        result.threshold = budget.threshold;
        result.unit.clone_from(&budget.unit);
        run.catalog.push(budget);
        run.results.results.insert(0, result);
        set_actual(&mut run, 15.0);
    }
    run
}

const KEYS: [(&str, &str); 4] = [
    ("b/budgets.yaml", "latency"),
    ("a/budgets.yaml", "size"),
    ("a/budgets.yaml", "latency"),
    ("b/budgets.yaml", "size"),
];

/// Each result is held to the budget of its own file and id, wherever in the catalog that is.
#[test]
fn results_naming_known_budgets_are_each_held_to_their_own() {
    let run = run_of(&KEYS);
    assert_eq!(validate_run(&run), Ok(()));
    // `latency` in one file declared as `latency` in the other is.
    let mut swapped = run;
    let (first, third) = (swapped.catalog[0].clone(), swapped.catalog[2].clone());
    swapped.catalog[0].file = third.file;
    swapped.catalog[2].file = first.file;
    assert_eq!(
        validate_run(&swapped),
        Err("latency: invalid or mismatched result".into())
    );
}

#[test]
fn a_result_naming_an_unknown_budget_is_refused() {
    let absent = Err("result absent from catalog".into());
    let mut unknown_id = run_of(&KEYS);
    unknown_id.results.results[2].id = "unlisted".into();
    assert_eq!(validate_run(&unknown_id), absent);
    // Its id and its file are each in the catalog, but not together.
    let mut unknown_file = run_of(&KEYS[..3]);
    unknown_file.results.results[1].file = "b/budgets.yaml".into();
    assert_eq!(validate_run(&unknown_file), absent);
    // Absence is told before anything else wrong with that result, and after anything wrong
    // with an earlier one.
    unknown_id.results.results[2].verdict = Verdict::Within;
    assert_eq!(validate_run(&unknown_id), absent);
    unknown_id.results.results[0].unit = "bytes".into();
    assert_eq!(
        validate_run(&unknown_id),
        Err("size: invalid or mismatched result".into())
    );
}

#[test]
fn a_budget_appearing_twice_is_refused() {
    let twice = Err("nonfinite threshold or duplicate catalog entry".into());
    let mut run = run_of(&KEYS);
    run.catalog.push(run.catalog[1].clone());
    assert_eq!(validate_run(&run), twice);
    // Neither another declaration under the same name nor an unknown result changes that.
    run.catalog[4].threshold = 99.0;
    run.results.results[0].id = "unlisted".into();
    assert_eq!(validate_run(&run), twice);
    let mut measured_twice = run_of(&KEYS);
    let again = measured_twice.results.results[2].clone();
    measured_twice.results.results.push(again);
    assert_eq!(
        validate_run(&measured_twice),
        Err("size: invalid or mismatched result".into())
    );
}

#[test]
fn markdown_escapes_saved_paths_error_reasons_and_provenance() {
    let mut input = saved(0);
    input.current.catalog[0].file = "a<>&|/budgets.yaml".into();
    input.current.results.results[0].file = input.current.catalog[0].file.clone();
    errored(&mut input.current);
    input.current.results.results[0].error = Some("line1\n<script>|x".into());
    input.current.head_sha = "head<>&".into();
    // The same id in a second file, so each row names its file.
    let mut twin = input.current.catalog[0].clone();
    twin.file = "budgets.yaml".into();
    input.current.catalog.push(twin);
    let markdown = render_markdown(&compare_json(&encode(&input)).unwrap());
    assert!(markdown.contains("latency (a&lt;&gt;&amp;&#124;/budgets.yaml)"));
    assert!(markdown.contains("latency (budgets.yaml)"));
    assert!(markdown.contains("line1 &lt;script&gt;&#124;x"));
    assert!(!markdown.contains("<script>"));
    assert!(markdown.contains("head&lt;&gt;&amp;"));
}

/// A saved result whose figure and limit are near the largest double is held to the
/// percentage they give: the one they give is accepted, and any other refused, rather than a
/// tolerance as wide as the figures letting every percentage through.
#[test]
fn a_percentage_beside_the_largest_figures_is_held_to_them() {
    let near = |percent: Option<f64>| {
        let mut input = saved(5);
        input.current.catalog[0].threshold = 1e308;
        input.current.results.results[0].threshold = 1e308;
        set_actual(&mut input.current, 1e308);
        if percent.is_some() {
            input.current.results.results[0].headroom_percent = percent;
        }
        input
    };
    let given = near(None);
    assert_eq!(validate_run(&given.current), Ok(()));
    assert!(compare_json(&encode(&given)).is_ok());
    let contradicted = near(Some(50.0));
    assert!(validate_run(&contradicted.current).is_err());
    assert!(compare_json(&encode(&contradicted)).is_err());
}
