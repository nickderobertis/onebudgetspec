//! Saved ordinary observations, reproduced offline through the real CLI and reporter.
use crate::common::{Fixture, run_in};
use onebudgetspec_core::comparison::{BudgetRun, ComparisonInput};
use onebudgetspec_core::config::Analysis;
use onebudgetspec_core::measured::{MeasuredInput, REGRESSIONS_NOT_SAVED, compare};
use serde_json::{Value, json};

/// Base run `index` of a constant baseline: each its own measurement, a day apart.
fn base_run(current: &BudgetRun, index: usize) -> BudgetRun {
    let mut run = current.clone();
    run.head_sha = format!("base-{index}");
    let day = format!("2026-10-{:02}", index + 1);
    run.completed_at = format!("{day}T00:00:02Z");
    let result = &mut run.results.results[0];
    result.started_at = format!("{day}T00:00:00Z").parse().unwrap();
    result.ended_at = format!("{day}T00:00:01Z").parse().unwrap();
    result.actual = Some(10.0);
    result.verdict = onebudgetspec_core::Verdict::Within;
    result.headroom = Some(2.0);
    result.headroom_percent = Some(2.0 / 12.0 * 100.0);
    run
}

fn saved() -> ComparisonInput {
    let mut current: BudgetRun = serde_json::from_str(include_str!(
        "../../../onebudgetspec-core/tests/fixtures/budget-run.json"
    ))
    .unwrap();
    current.enforcement_exclude_labels.clear();
    let baseline = (0..20).map(|i| base_run(&current, i)).collect();
    ComparisonInput {
        schema_version: 1,
        current,
        baseline,
    }
}

#[test]
fn offline_json_equals_the_sdk_and_does_not_execute_commands() {
    let fixture = Fixture::new();
    let input = saved();
    fixture.write("input.json", &serde_json::to_string(&input).unwrap());
    let run = fixture.run(["report", "--input", "input.json", "--output", "json"]);
    let run = run.expect_status(1);
    let report: Value = serde_json::from_str(&run.stdout).unwrap();
    let judged = compare(&MeasuredInput::new(input.clone()), &Analysis::default());
    assert_eq!(report, serde_json::to_value(&judged).unwrap());
    assert_eq!(report["rows"][0]["verdict"], "over");
    assert_eq!(report["rows"][0]["baseline_n"], 20);
    // Twenty distinct measurements of 10 hold an expected range near 10, and 15 is far
    // outside it.
    assert_eq!(report["rows"][0]["flag"], true);
    assert_eq!(
        report["analysis"]["budgets"][0]["baseline"]["measurements"],
        20
    );
    assert_eq!(report["analysis"]["regressions_saved"], false);
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .contains(&json!(REGRESSIONS_NOT_SAVED))
    );
    let markdown = fixture.run(["report", "--input", "input.json", "--output", "markdown"]);
    // A changed constant baseline has no SD change, so the row reads against its base.
    let markdown = &markdown.expect_status(1).stdout;
    assert!(
        markdown.contains(
            "| **latency** | 15.0 ms<br>base 10.0 ms vs last 20 commits<br>expected 9.65 to 10.3 ms, from 20 commits · +5 ms (+50%), 50.0σ | Over limit · outside expected range |"
        ),
        "{markdown}"
    );
    assert!(!fixture.path().join("measure.js").exists());
    let mut invalid = serde_json::to_value(input).unwrap();
    invalid["current"]["catalog"][0]["file"] = json!("../budgets.yaml");
    fixture.write("invalid.json", &invalid.to_string());
    fixture
        .run(["report", "--input", "invalid.json"])
        .expect_status(2);
}

#[test]
fn subprocess_delivery_preserves_real_failures_and_updates_one_standing_history() {
    let fixture = Fixture::new();
    let input = saved();
    fixture.write("input.json", &serde_json::to_string(&input).unwrap());
    let reporter = env!("CARGO_BIN_EXE_onebudgetspec-e2e-publish");
    for key in ["ok", "warning", "malformed", "exit", "denied"] {
        let run = run_in(
            fixture.path(),
            [
                "report",
                "--input",
                "input.json",
                "--json",
                "--reporter",
                reporter,
                "--destination",
                "https://example.test/comment",
                "--key",
                key,
            ],
            &[],
        );
        let run = run.expect_status(1);
        let report: Value = serde_json::from_str(&run.stdout).unwrap();
        assert_eq!(report["rows"][0]["verdict"], "over");
        if key != "ok" {
            assert!(report["diagnostics"].as_array().unwrap().iter().any(|d| {
                d.as_str().unwrap().contains(match key {
                    "exit" => "exited",
                    "denied" => "credential",
                    "warning" => "delivery accepted",
                    _ => "malformed",
                })
            }));
        }
        if key == "exit" {
            assert!(report["diagnostics"].as_array().unwrap().iter().any(|d| {
                d.as_str()
                    .unwrap()
                    .contains("posting server refused request")
            }));
        }
    }
    let request: Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.path().join("publish-request.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(request["head_sha"], input.current.head_sha);
    assert_eq!(request["attempt"], input.current.attempt);
    assert_eq!(request["flags"][0]["constant_baseline_change"], true);
    assert_numeric_delivery(&fixture, input.clone(), reporter);
    let mut improved = input;
    improved.current.attempt = 2;
    improved.current.results.results[0].actual = Some(1.0);
    improved.current.results.results[0].verdict = onebudgetspec_core::Verdict::Within;
    improved.current.results.results[0].headroom = Some(11.0);
    improved.current.results.results[0].headroom_percent = Some(11.0 / 12.0 * 100.0);
    fixture.write("input.json", &serde_json::to_string(&improved).unwrap());
    fixture
        .run(["report", "--input", "input.json", "--reporter", reporter])
        .expect_status(0);
    let body = std::fs::read_to_string(fixture.path().join("standing.md")).unwrap();
    // The later attempt replaced the head's entry, and its own head is never listed.
    let history = crate::standing_report::hidden_history(&body);
    assert_eq!(history.entries.len(), 1);
    assert_eq!(history.entries[0].attempt, 2);
    assert!(history.entries[0].flags.is_empty());
    assert!(!body.contains("Flags on earlier heads"));
}

fn assert_numeric_delivery(fixture: &Fixture, mut input: ComparisonInput, reporter: &str) {
    for (index, run) in input.baseline.iter_mut().enumerate() {
        let result = &mut run.results.results[0];
        // A spread small beside the current 15, so the shared definition flags it too.
        let actual = 10.0 + f64::from(u32::try_from(index % 5).unwrap()) / 10.0;
        let (verdict, headroom, percent) =
            onebudgetspec_core::judge(result.direction, result.threshold, actual);
        result.actual = Some(actual);
        result.verdict = verdict;
        result.headroom = Some(headroom);
        result.headroom_percent = percent;
    }
    fixture.write("numeric.json", &serde_json::to_string(&input).unwrap());
    let run = fixture.run([
        "report",
        "--input",
        "numeric.json",
        "--json",
        "--reporter",
        reporter,
    ]);
    let report: Value = serde_json::from_str(&run.expect_status(1).stdout).unwrap();
    let request: Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.path().join("publish-request.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(request["flags"][0]["constant_baseline_change"], false);
    assert_eq!(
        request["flags"][0]["sigma_change"],
        report["rows"][0]["sigma_change"]
    );
    assert!(
        request["flags"][0]["sigma_change"]
            .as_f64()
            .is_some_and(|sigma| sigma >= 1.0)
    );
}

#[test]
fn saved_enforcement_and_malformed_baselines_preserve_offline_outcomes() {
    let fixture = Fixture::new();
    let mut input = saved();
    input.current.enforcement_exclude_labels = vec!["report".into()];
    fixture.write("input.json", &serde_json::to_string(&input).unwrap());
    let run = fixture.run(["report", "--input", "input.json", "--json"]);
    let report: Value = serde_json::from_str(&run.expect_status(0).stdout).unwrap();
    assert_eq!(report["rows"][0]["verdict"], "over");
    assert_eq!(report["rows"][0]["flag"], true);
    // The default text decides the check as the exit status does: the excluded budget is
    // report-only, so the check passes.
    let text = fixture.run(["report", "--input", "input.json"]);
    assert!(
        text.expect_status(0)
            .stdout
            .starts_with("Budget check passed: none of the 0 enforced budgets fails it.\n"),
        "{}",
        text.stdout
    );
    input.current.enforcement_exclude_labels.clear();
    let mut json = serde_json::to_value(input).unwrap();
    json["baseline"][0] = json!({"invalid": true});
    fixture.write("input.json", &json.to_string());
    let run = fixture.run([
        "report",
        "--input",
        "input.json",
        "--json",
        "--reporter",
        "missing-reporter",
    ]);
    let report: Value = serde_json::from_str(&run.expect_status(1).stdout).unwrap();
    assert_eq!(report["rows"][0]["baseline_n"], 19);
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d.as_str().unwrap().contains("invalid saved run"))
    );
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d.as_str().unwrap().contains("cannot start reporter"))
    );
    json["current"]["results"]["results"][0]["verdict"] = json!("error");
    json["current"]["results"]["results"][0]["actual"] = Value::Null;
    json["current"]["results"]["results"][0]["error"] = json!("cancelled");
    json["current"]["results"]["results"][0]["headroom"] = Value::Null;
    json["current"]["results"]["results"][0]["headroom_percent"] = Value::Null;
    fixture.write("input.json", &json.to_string());
    fixture
        .run([
            "report",
            "--input",
            "input.json",
            "--json",
            "--reporter",
            "missing-reporter",
        ])
        .expect_status(3);
}

#[test]
fn standing_comments_bound_history_and_link_oversized_current_tables() {
    let fixture = Fixture::new();
    let reporter = env!("CARGO_BIN_EXE_onebudgetspec-e2e-publish");
    let mut input = saved();
    for head in 0..25 {
        input.current.head_sha = format!("current-{head}");
        fixture.write("input.json", &serde_json::to_string(&input).unwrap());
        fixture
            .run(["report", "--input", "input.json", "--reporter", reporter])
            .expect_status(1);
    }
    let body = std::fs::read_to_string(fixture.path().join("standing.md")).unwrap();
    assert!(body.len() <= 4096);
    assert!(body.contains("oldest history head(s) omitted"));
    assert!(body.contains("current-24"));
    let budget = input.current.catalog[0].clone();
    let result = input.current.results.results[0].clone();
    input.current.catalog = (0..100)
        .map(|i| {
            let mut b = budget.clone();
            b.id = format!("budget-{i}");
            b
        })
        .collect();
    input.current.results.results = (0..100)
        .map(|i| {
            let mut r = result.clone();
            r.id = format!("budget-{i}");
            r
        })
        .collect();
    fixture.write("input.json", &serde_json::to_string(&input).unwrap());
    fixture
        .run(["report", "--input", "input.json", "--reporter", reporter])
        .expect_status(1);
    let body = std::fs::read_to_string(fixture.path().join("standing.md")).unwrap();
    assert!(body.len() <= 4096);
    assert!(body.contains("Complete summary/artifact: https://example.test/run/current"));
    assert!(body.contains("may expire"));
}

#[test]
fn markdown_is_refused_for_ordinary_verbs_and_bad_reporter_requests_exit_cleanly() {
    use std::process::Command;
    let fixture = Fixture::new();
    for verb in ["check", "validate", "list", "schema"] {
        let run = fixture.run([verb, "--output", "markdown"]);
        assert!(
            run.expect_status(2)
                .stderr
                .contains("supported only by report")
        );
    }
    for input in [
        "not JSON",
        "{}",
        r#"{"schema_version":2,"destination":"","key":"","head_sha":"head","run_id":"run","run_url":"url","attempt":1,"markdown":"body","flags":[]}"#,
    ] {
        let output = crate::common::output_with_input(
            Command::new(env!("CARGO_BIN_EXE_onebudgetspec-e2e-publish"))
                .current_dir(fixture.path()),
            input.as_bytes(),
        );
        assert!(!output.status.success());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(!error.contains("panicked"), "{error}");
        assert!(!fixture.path().join("publish-request.json").exists());
    }
}

/// The bytes of a document the current release saved, with no `result_notes` field, and an
/// empty baseline, so its one row carries report-only and unavailable text.
fn released_document() -> String {
    let run = include_str!("../../../onebudgetspec-core/tests/fixtures/budget-run.json");
    assert!(!run.contains("result_notes"));
    format!(r#"{{"schema_version": 1, "current": {run}, "baseline": []}}"#)
}

/// What `report --output markdown` prints for [`released_document`]: no Notes block, no
/// reason for a baseline that is still filling, and once, as for every input an earlier
/// release saved, that its regression details were not saved.
const RELEASED_MARKDOWN: &str = "## Budget report

**⚠️ 1 need attention** · 0 within budget · head current · [run run-current](https://example.test/run/current) · measured 2026-11-01 00:00 UTC

<details open><summary><b>Needs attention (1)</b></summary>

| Budget | Now · vs base | Reason |
| --- | --- | --- |
| **latency** | 15.0 ms<br>baseline 0/5<br>No expected range | Over limit (report-only) |

</details>

<details><summary><b>Within budget (0)</b></summary>

No budget is within its limit.

</details>

<details><summary>Details</summary>

Repository: owner/repo · head: current · run: run-current · attempt: 1

- Regression details were not saved with this comparison, so what it shows of them may be incomplete.

</details>
";

#[test]
fn a_document_saved_without_notes_renders_without_them_and_stays_without_them() {
    let fixture = Fixture::new();
    fixture.write("input.json", &released_document());
    let run = fixture.run(["report", "--input", "input.json", "--output", "markdown"]);
    assert_eq!(run.expect_status(0).stdout, RELEASED_MARKDOWN);
    let mut empty: Value = serde_json::from_str(&released_document()).unwrap();
    empty["current"]["result_notes"] = json!([]);
    fixture.write("empty.json", &empty.to_string());
    let run = fixture.run(["report", "--input", "empty.json", "--output", "markdown"]);
    assert_eq!(run.expect_status(0).stdout, RELEASED_MARKDOWN);
    let json = fixture.run(["report", "--input", "input.json", "--json"]);
    let report = json.expect_status(0).json();
    crate::common::validate("comparison-report", &report);
    assert!(report["current"].get("result_notes").is_none());
    // An earlier release saved no regression details, and every output says so.
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .contains(&json!(REGRESSIONS_NOT_SAVED))
    );
    assert_eq!(report["analysis"]["regressions_saved"], false);
    let text = fixture.run(["report", "--input", "input.json"]);
    assert!(text.expect_status(0).stdout.contains(REGRESSIONS_NOT_SAVED));
}

#[test]
fn null_notes_read_as_no_notes() {
    let fixture = Fixture::new();
    let mut value: Value = serde_json::from_str(&released_document()).unwrap();
    value["current"]["result_notes"] = Value::Null;
    fixture.write("input.json", &value.to_string());
    let run = fixture.run(["report", "--input", "input.json", "--output", "markdown"]);
    assert_eq!(run.expect_status(0).stdout, RELEASED_MARKDOWN);
}

#[test]
fn a_rows_note_is_listed_in_details_after_the_reasons_and_never_in_a_table() {
    let fixture = Fixture::new();
    let mut input = saved();
    input.current.enforcement_exclude_labels = vec!["report".into()];
    let mut other = input.current.catalog[0].clone();
    other.id = "unnoted".into();
    input.current.catalog.push(other);
    let mut value = serde_json::to_value(&input).unwrap();
    value["current"]["result_notes"] = json!([{
        "file": "budgets.yaml",
        "id": "latency",
        "note": "measured at abc123 | <cached>",
    }]);
    value["baseline"].as_array_mut().unwrap().truncate(6);
    fixture.write("input.json", &value.to_string());
    let run = fixture.run(["report", "--input", "input.json", "--output", "markdown"]);
    let markdown = &run.expect_status(0).stdout;
    let details = markdown
        .split_once("<details><summary>Details</summary>")
        .unwrap()
        .1;
    let (reasons, notes) = details.split_once("**Notes on this run**").unwrap();
    assert!(
        reasons.contains("**Why some figures are missing**"),
        "{markdown}"
    );
    assert!(
        notes.starts_with("\n\n- latency: measured at abc123 &#124; &lt;cached&gt;\n"),
        "{markdown}"
    );
    assert_eq!(markdown.matches("abc123").count(), 1, "{markdown}");
    assert!(
        markdown
            .lines()
            .filter(|line| line.starts_with('|'))
            .all(|line| !line.contains("abc123")),
        "{markdown}"
    );
    assert!(!notes.contains("unnoted"), "{markdown}");

    let json = fixture.run(["report", "--input", "input.json", "--json"]);
    let report = json.expect_status(0).json();
    crate::common::validate("comparison-report", &report);
    assert_eq!(
        report["current"]["result_notes"],
        value["current"]["result_notes"]
    );
}

#[test]
fn a_note_without_a_row_a_second_note_or_a_blank_note_is_refused() {
    let fixture = Fixture::new();
    let note = |id: &str, note: &str| json!({"file": "budgets.yaml", "id": id, "note": note});
    for notes in [
        json!([note("unregistered", "text")]),
        json!([note("latency", "one"), note("latency", "two")]),
        json!([note("latency", "  ")]),
    ] {
        let mut value = serde_json::to_value(saved()).unwrap();
        value["current"]["result_notes"] = notes;
        fixture.write("input.json", &value.to_string());
        let run = fixture.run(["report", "--input", "input.json"]);
        assert!(run.expect_status(2).stderr.contains("invalid result note"));
    }
}

/// A saved input whose base runs differ from its current run in the timeout alone, of all
/// of them and of some, and in the unit, the direction, the way of measuring and the
/// command, one budget each, beside a budget that differs in nothing.
const SCOPE_DIFFERENCES: &str = include_str!("../fixtures/scope-differences.json");

#[test]
fn base_runs_of_another_timeout_or_measurement_give_the_report_0_3_0_gave() {
    let recorded: Value =
        serde_json::from_str(include_str!("../fixtures/scope-differences.v0.3.0.json")).unwrap();
    // The recording is the published 0.3.0 binary's `report --json` for this input
    // (fixtures/README.md). It is held against the binary rather than 0.3.0's library in
    // this process, whose build parses decimals with serde_json's float_roundtrip and so
    // reads some inputs a last bit apart from how either binary reads them.
    let fixture = Fixture::new();
    fixture.write("input.json", SCOPE_DIFFERENCES);
    let run = fixture.run(["report", "--input", "input.json", "--json"]);
    let exit = i32::try_from(recorded["exit"].as_i64().unwrap()).unwrap();
    let report: Value = serde_json::from_str(&run.expect_status(exit).stdout).unwrap();
    // Everything 0.3.0 gave but the flags, which follow the shared definition, and the one
    // sentence saying no regression details were saved.
    let mut without_flags = report.clone();
    without_flags.as_object_mut().unwrap().remove("analysis");
    let mut recorded_rows = recorded["report"].clone();
    for document in [&mut without_flags, &mut recorded_rows] {
        for row in document["rows"].as_array_mut().unwrap() {
            row.as_object_mut().unwrap().remove("flag");
        }
    }
    let diagnostics = without_flags["diagnostics"].as_array_mut().unwrap();
    assert_eq!(diagnostics.pop(), Some(json!(REGRESSIONS_NOT_SAVED)));
    assert_eq!(
        without_flags, recorded_rows,
        "the whole report but its flags, as 0.3.0 gave it"
    );
    // The expected range counts every base run of another timeout, all eight, where the
    // 20-commit figures leave them out; a change of measurement leaves no range at all.
    for (id, flag) in [
        ("same", true),
        ("timeout-all", true),
        ("timeout-some", false),
    ] {
        let judged = judged(&report, id);
        assert_eq!(judged["baseline"]["measurements"], 8, "{id}");
        assert_eq!(row_of(&report, id)["flag"], flag, "{id}");
    }
    for id in ["unit", "direction", "measure", "command"] {
        assert!(judged(&report, id)["remeasured"].is_object(), "{id}");
        assert_eq!(row_of(&report, id)["flag"], false, "{id}");
    }
    let markdown = fixture.run(["report", "--input", "input.json", "--output", "markdown"]);
    let markdown = &markdown.expect_status(exit).stdout;
    let timeout_all = markdown
        .lines()
        .find(|line| line.starts_with("| **timeout-all**"))
        .unwrap();
    assert!(
        timeout_all.contains("from 8 commits") && timeout_all.contains("baseline 0/5"),
        "{timeout_all}"
    );
    let timeout_some = markdown
        .lines()
        .find(|line| line.starts_with("| **timeout-some**"))
        .unwrap();
    assert!(timeout_some.contains("vs last 5 commits"), "{timeout_some}");
    let rows: Vec<(&str, u64)> = report["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["id"].as_str().unwrap(),
                row["baseline_n"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("same", 8),
            ("timeout-all", 0),
            ("timeout-some", 5),
            ("unit", 0),
            ("direction", 0),
            ("measure", 0),
            ("command", 0)
        ]
    );
}

fn row_of<'a>(report: &'a Value, id: &str) -> &'a Value {
    report["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap()
}

fn judged<'a>(report: &'a Value, id: &str) -> &'a Value {
    report["analysis"]["budgets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|budget| budget["id"] == id)
        .unwrap()
}

#[test]
fn the_history_of_those_base_runs_holds_the_results_of_another_timeout_in_one_stretch() {
    use onebudgetspec_core::history::{AnalysisSettings, Base, Commit, SavedRuns, analyse};

    let saved: Value = serde_json::from_str(SCOPE_DIFFERENCES).unwrap();
    let mut runs = SavedRuns::new();
    let mut commits = Vec::new();
    for run in saved["baseline"].as_array().unwrap().iter().rev() {
        let sha = run["head_sha"].as_str().unwrap();
        let at = chrono::DateTime::parse_from_rfc3339(run["completed_at"].as_str().unwrap())
            .unwrap()
            .to_utc();
        commits.push(Commit::new(sha, "base commit", "Author", at));
        runs.read(sha, run.to_string().as_bytes());
    }
    let base = Base::new("owner/repo", "main", commits);
    let history = analyse(&base, &runs, None, &AnalysisSettings::default());
    assert!(history.rejected.is_empty(), "{:?}", history.rejected);
    for id in ["timeout-all", "timeout-some"] {
        let budget = history.budget("budgets.yaml", id).unwrap();
        assert_eq!(budget.stretches.len(), 1, "{id}");
        assert_eq!(budget.stretches[0].points.len(), 8, "{id}");
        assert_eq!(budget.stretches[0].steps[0].measurements, 8, "{id}");
    }
}

/// When `run` completed.
fn completed(run: &onebudgetspec_core::measured::MeasuredRun) -> chrono::DateTime<chrono::Utc> {
    run.run.completed_at.parse().unwrap()
}

#[test]
fn a_saved_comparison_replays_with_nothing_but_its_own_file() {
    use crate::comparison::{Alone, judgement, shared};
    use onebudgetspec_core::history::RegressionState;
    use onebudgetspec_core::measured::{render_markdown, render_text};

    let judged = shared();
    // Its open, fixed and accepted regressions, and the removed budget's, all opened before
    // every run the input keeps.
    let oldest = judged.input.baseline.iter().map(completed).min().unwrap();
    let regressions = [
        ("open-old", RegressionState::Open),
        ("fixed-old", RegressionState::Fixed),
        ("accepted-old", RegressionState::Accepted),
    ];
    for (id, state) in regressions {
        let regression = judged.row(id).regression.as_ref().unwrap();
        assert_eq!(regression.state, state, "{id}");
        assert!(regression.opened_at < oldest, "{id}: {regression:?}");
    }
    let [removed] = judged.change.removed.as_slice() else {
        panic!("{:?}", judged.change.removed);
    };
    assert!(removed.regression.opened_at < oldest);

    // What the library gives before saving.
    let before = compare(&judged.input, &judged.settings);
    // Written out, and read again by the binary in a directory holding nothing else.
    let alone = Alone::new();
    alone.input(&judged.input);
    let entries: Vec<_> = std::fs::read_dir(alone.path()).unwrap().collect();
    assert_eq!(entries.len(), 2, "only the input and an empty home");
    let json = alone.report("json", &[], &[]).expect_status(1).json();
    assert_eq!(json, serde_json::to_value(&before).unwrap());
    for (id, _) in regressions {
        assert_eq!(
            judgement(&json, id)["regression"],
            serde_json::to_value(judged.row(id).regression.as_ref().unwrap()).unwrap(),
            "{id}"
        );
    }
    assert_eq!(
        json["analysis"]["removed"][0]["regression"],
        serde_json::to_value(&removed.regression).unwrap()
    );
    assert_eq!(json["analysis"]["regressions_saved"], true);
    assert_eq!(
        alone.report("markdown", &[], &[]).stdout,
        render_markdown(&before)
    );
    assert_eq!(alone.report("text", &[], &[]).stdout, render_text(&before));
}

/// How a replay is run: named, with its arguments and its environment.
type Replayed<'a> = (&'a str, &'a [&'a str], &'a [(&'a str, &'a str)]);

/// What a replay says when other settings are in force than its judgement was made with.
const SAVED_JUDGEMENT: &str = "This shows the judgement saved with this comparison, made with";

#[test]
fn other_settings_change_nothing_in_a_replay_and_the_report_says_so() {
    use crate::comparison::{Alone, Judged, shared};
    use onebudgetspec_core::history::BaseHistory;

    // A change whose project file states nothing, so a user file can state a setting too.
    let shared = shared();
    let mut pr = shared.pr.clone();
    pr.analysis = None;
    let judged = Judged::new(shared.generated.clone(), shared.saved.clone(), pr);
    let alone = Alone::new();
    alone.input(&judged.input);
    let same = alone.report("json", &[], &[]).expect_status(1).json();
    for output in ["markdown", "text", "json"] {
        let shown = alone.report(output, &[], &[]).stdout.clone();
        assert!(!shown.contains(SAVED_JUDGEMENT), "{output}: {shown}");
    }

    let user = alone
        .path()
        .join("home")
        .join(".config")
        .join("onebudgetspec");
    let otherwise: [Replayed<'_>; 3] = [
        ("a flag", &["--set", "analysis.min_noise_ratio=9"], &[]),
        (
            "a variable",
            &[],
            &[("ONEBUDGETSPEC_ANALYSIS__CONFIDENCE", "0.9")],
        ),
        ("a user file", &[], &[]),
    ];
    for (how, args, env) in otherwise {
        if how == "a user file" {
            std::fs::create_dir_all(&user).unwrap();
            std::fs::write(
                user.join("config.yaml"),
                "analysis:\n  noise_floor_percent: 5\n",
            )
            .unwrap();
        }
        let mut shown = vec!["config", "show", "--json"];
        shown.extend_from_slice(args);
        let settings: onebudgetspec_core::config::Configuration =
            serde_json::from_str(&alone.run(&shown, env).expect_status(0).stdout).unwrap();
        // These settings would judge it otherwise.
        let rejudged = MeasuredInput::from_history_with(
            judged.pr.clone(),
            &BaseHistory::new(judged.generated.base.clone(), judged.saved.clone()),
            &settings.analysis,
        );
        assert_ne!(rejudged.analysis, judged.input.analysis, "{how}");

        let json = alone.report("json", args, env).expect_status(1).json();
        assert_eq!(json["analysis"], same["analysis"], "{how}");
        assert_eq!(json["rows"], same["rows"], "{how}");
        let said: Vec<&str> = json["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .filter(|note| note.starts_with(SAVED_JUDGEMENT))
            .collect();
        assert_eq!(said.len(), 1, "{how}: {json}");
        assert!(
            said[0].contains("analysis.min_noise_ratio = 3 (default)")
                && said[0].contains("analysis.noise_floor_percent = 1 (default)"),
            "{how}: {}",
            said[0]
        );
        for output in ["markdown", "text"] {
            let shown = alone.report(output, args, env).stdout.clone();
            assert!(shown.contains(said[0]), "{how}, {output}: {shown}");
        }
    }
}

#[test]
fn an_input_without_regression_details_shows_its_saved_flags_and_says_so_once() {
    use crate::comparison::{Alone, Judged, budget, pull_request, quarters, set, shared};
    use onebudgetspec_core::testing::Scenario;

    let judged = shared();
    let alone = Alone::new();
    alone.input(&judged.input);
    let whole = alone.report("json", &[], &[]).expect_status(1).json();
    let mut saved = serde_json::to_value(&judged.input).unwrap();
    for budget in saved["analysis"]["budgets"].as_array_mut().unwrap() {
        budget.as_object_mut().unwrap().remove("regression");
    }
    for regressions_saved in [Some(false), None] {
        let analysis = saved["analysis"].as_object_mut().unwrap();
        match regressions_saved {
            Some(value) => analysis.insert("regressions_saved".into(), json!(value)),
            None => analysis.remove("regressions_saved"),
        };
        alone.fixture.write("input.json", &saved.to_string());
        let json = alone.report("json", &[], &[]).expect_status(1).json();
        // The saved flags and ranges, as they are; no regression worked out.
        assert_eq!(json["rows"], whole["rows"]);
        for (shown, kept) in json["analysis"]["budgets"]
            .as_array()
            .unwrap()
            .iter()
            .zip(saved["analysis"]["budgets"].as_array().unwrap())
        {
            assert_eq!(shown, kept);
            assert!(shown.get("regression").is_none());
        }
        let said = json["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|note| **note == json!(REGRESSIONS_NOT_SAVED))
            .count();
        assert_eq!(said, 1, "{json}");
        for output in ["markdown", "text"] {
            let shown = alone.report(output, &[], &[]).stdout.clone();
            assert_eq!(shown.matches(REGRESSIONS_NOT_SAVED).count(), 1, "{shown}");
        }
    }

    // One saved with them, for budgets that never had a regression, does not say it.
    let mut scenario = Scenario::new(59, 30);
    scenario.budgets = vec![budget("steady", 100.0, 2.0, Vec::new())];
    let mut generated = scenario.generate();
    quarters(&mut generated);
    let mut pr = pull_request(&generated, 29, "steady-head");
    set(&mut pr, "steady", 100.0);
    let saved = generated.saved();
    let steady = Judged::new(generated, saved, pr);
    assert!(steady.input.analysis.as_ref().unwrap().regressions_saved);
    alone.input(&steady.input);
    for output in ["json", "markdown", "text"] {
        let shown = alone
            .report(output, &[], &[])
            .expect_status(0)
            .stdout
            .clone();
        assert!(!shown.contains(REGRESSIONS_NOT_SAVED), "{output}: {shown}");
    }
}
