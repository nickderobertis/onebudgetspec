//! A measurement hands over its samples, when its figure was really taken and a link of its
//! own: Rust's `Report` run by the built binary's `check --save-results` leaves a saved
//! report, and a run made from it, holding the same samples in order, the same time and the
//! same link, with the reported value — on the other side of the limit from the samples'
//! mean and median — the one judged and saved. Today's `report`, and a result file without
//! the new members, write the report 0.3.0 wrote, byte for byte. An address that is not http
//! or https is refused by name from the budgets file, from the reporter and from a result
//! file; a budgets file without the new keys lists exactly as before.

use std::fs;
use std::process::Command;

use onebudgetspec_core::comparison::BudgetRun;
use onebudgetspec_core::measured::{MeasuredList, MeasuredReport, MeasuredRun};
use serde_json::{Value, json};

use crate::common::{Fixture, file, node, output, result, write_result};

/// The program that reports through `onebudgetspec_core::report` or `Report`.
const REPORTER: &str = env!("CARGO_BIN_EXE_onebudgetspec-e2e-report");

/// The samples a measurement took: mean and median 12, all within a max limit of 15.
const SAMPLES: [f64; 5] = [14.0, 10.0, 12.0, 13.0, 11.0];
/// The value it reports: above the limit the samples are all within.
const VALUE: f64 = 16.0;
const MEASURED_AT: &str = "2026-03-04T05:06:07.250Z";
const LINK: &str = "https://dashboards.example.test/p95?run=7";

fn budget(id: &str, command: &Value) -> Value {
    json!({
        "id": id,
        "measure": "reported",
        "command": command,
        "unit": "ms",
        "direction": "max",
        "threshold": 15,
    })
}

fn reporter(args: &[&str]) -> Value {
    let mut command = vec![json!(REPORTER)];
    command.extend(args.iter().map(|arg| json!(arg)));
    Value::Array(command)
}

#[test]
fn a_rust_measurement_s_samples_time_and_link_reach_the_saved_report_and_run_with_its_value_judged()
{
    let fixture = Fixture::new();
    let samples = SAMPLES.map(|sample| sample.to_string()).join(",");
    fixture.budgets(
        "budgets.yaml",
        &file(&[budget(
            "p95",
            &reporter(&[
                &VALUE.to_string(),
                "p95 of 5 runs",
                "--samples",
                &samples,
                "--measured-at",
                MEASURED_AT,
                "--link",
                LINK,
                "Dashboard",
            ]),
        )]),
    );
    let run = fixture.run(["check", "--json", "--save-results", "out/check.json"]);
    let printed = run.expect_status(1).check_report();
    let saved_bytes = fs::read(fixture.path().join("out/check.json")).unwrap();
    let saved: Value = serde_json::from_slice(&saved_bytes).unwrap();
    assert_eq!(saved, printed);
    let p95 = result(&saved, "p95");
    assert_eq!(p95["actual"].as_f64(), Some(VALUE));
    assert_eq!(p95["verdict"], "over");
    assert_eq!(p95["headroom"].as_f64(), Some(-1.0));
    let samples: Vec<f64> = p95["samples"]
        .as_array()
        .unwrap()
        .iter()
        .map(|sample| sample.as_f64().unwrap())
        .collect();
    assert_eq!(samples, SAMPLES);
    let mean = SAMPLES.iter().sum::<f64>() / 5.0;
    assert!(mean <= 15.0 && VALUE > 15.0 && (VALUE - mean).abs() > 1.0);
    assert_eq!(p95["measured_at"], "2026-03-04T05:06:07.250Z");
    assert_eq!(p95["link"], json!({"url": LINK, "label": "Dashboard"}));
    assert_eq!(p95["detail"], "p95 of 5 runs");

    // A run made of the saved report and the listed catalog keeps them too, and loads.
    let report: MeasuredReport = serde_json::from_slice(&saved_bytes).unwrap();
    let listed = fixture.run(["list", "--json"]);
    let list: MeasuredList = serde_json::from_str(&listed.expect_status(0).stdout).unwrap();
    let today = BudgetRun {
        schema_version: 1,
        repository: "example/widgets".into(),
        head_sha: "cccc".into(),
        base_ref: "main".into(),
        run_id: "run-7".into(),
        run_url: "https://ci.example.test/run-7".into(),
        attempt: 1,
        completed_at: "2026-03-04T05:10:00Z".into(),
        catalog: Vec::new(),
        results: report.report.clone(),
        unavailable: Vec::new(),
        enforcement_exclude_labels: Vec::new(),
        result_notes: Vec::new(),
    };
    let run = MeasuredRun::from_parts(today, report, list);
    let text = serde_json::to_string_pretty(&run).unwrap();
    crate::common::validate("budget-run", &serde_json::from_str(&text).unwrap());
    let loaded: MeasuredRun = serde_json::from_str(&text).unwrap();
    let extras = loaded
        .extras("budgets.yaml", "p95")
        .expect("the run keeps the extras");
    assert_eq!(extras.samples, SAMPLES);
    assert_eq!(
        extras.measured_at.unwrap().to_rfc3339(),
        "2026-03-04T05:06:07.250+00:00"
    );
    assert_eq!(loaded.link("budgets.yaml", "p95").unwrap().url(), LINK);
    assert_eq!(loaded.run.results.results[0].actual, Some(VALUE));

    // The saved run, additions and all, is read by `report` as an ordinary run.
    let input = json!({
        "schema_version": 1,
        "current": serde_json::from_str::<Value>(&text).unwrap(),
        "baseline": [],
    });
    fixture.write("input.json", &input.to_string());
    let compared = fixture.run(["report", "--input", "input.json", "--json"]);
    let compared = compared.expect_status(1).json();
    assert_eq!(compared["rows"][0]["current"].as_f64(), Some(VALUE));
    assert_eq!(compared["rows"][0]["verdict"], "over");
}

#[test]
fn today_s_reporter_and_a_result_without_the_new_members_save_what_0_3_0_saved() {
    let fixture = Fixture::new();
    fixture.budgets(
        "budgets.yaml",
        &file(&[
            budget("rust", &reporter(&["12.5", "today's call"])),
            budget(
                "node",
                &node(&write_result("{\"value\": 3, \"detail\": \"d\"}"), &[]),
            ),
        ]),
    );
    let run = fixture.run(["check", "--json", "--save-results", "check.json"]);
    let report = run.expect_status(0).check_report();
    let today = [
        "id",
        "file",
        "labels",
        "unit",
        "direction",
        "threshold",
        "verdict",
        "actual",
        "headroom",
        "headroom_percent",
        "detail",
        "error",
        "started_at",
        "ended_at",
        "host",
    ];
    let mut today = today.to_vec();
    today.sort_unstable();
    for item in report["results"].as_array().unwrap() {
        let mut keys: Vec<&str> = item
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, today, "{item:#}");
    }
    // 0.3.0's own type reads the saved bytes and writes them back unchanged.
    let saved = fs::read_to_string(fixture.path().join("check.json")).unwrap();
    let released: onebudgetspec_core_released::CheckReport = serde_json::from_str(&saved).unwrap();
    assert_eq!(
        format!("{}\n", serde_json::to_string_pretty(&released).unwrap()),
        saved
    );
    // And a budgets file without the new keys lists byte for byte as 0.3.0 listed it.
    let listed = fixture.run(["list", "--json"]);
    let released: onebudgetspec_core_released::ListReport =
        serde_json::from_str(&listed.expect_status(0).stdout).unwrap();
    assert_eq!(
        format!("{}\n", serde_json::to_string_pretty(&released).unwrap()),
        listed.stdout
    );
}

#[test]
fn an_address_that_is_not_http_or_https_is_refused_by_name_from_every_way_in() {
    let fixture = Fixture::new();
    // From the budgets file, naming the budget and the scheme; nothing runs.
    let mut linked = budget("linked", &reporter(&["1"]));
    linked["link"] = json!({"url": "ftp://files.example.test/report", "label": "Report"});
    fixture.budgets("budgets.yaml", &file(&[linked]));
    let refused = fixture.run(["check"]);
    refused.expect_status(2);
    assert!(
        refused.stderr.contains("budgets[0].link"),
        "{}",
        refused.stderr
    );
    assert!(refused.stderr.contains("\"linked\""), "{}", refused.stderr);
    assert!(refused.stderr.contains("scheme ftp"), "{}", refused.stderr);

    // From the reporter, writing nothing.
    let path = fixture.write("result.json", "untouched");
    let mut command = Command::new(REPORTER);
    command
        .args(["1", "--link", "file:///etc/passwd", "Local"])
        .env("ONEBUDGETSPEC_RESULT", &path);
    let finished = output(&mut command);
    assert_eq!(finished.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&finished.stderr).contains("scheme file"));
    assert_eq!(fs::read_to_string(&path).unwrap(), "untouched");
    // A sample that is not finite is refused the same way.
    let mut command = Command::new(REPORTER);
    command
        .args(["1", "--samples", "1,nan"])
        .env("ONEBUDGETSPEC_RESULT", &path);
    assert_eq!(output(&mut command).status.code(), Some(2));
    assert_eq!(fs::read_to_string(&path).unwrap(), "untouched");

    // From a result file, as that budget's error.
    let fixture = Fixture::new();
    fixture.budgets(
        "budgets.yaml",
        &file(&[
            budget("scheme", &node(
                    &write_result(
                        "{\"value\": 1, \"link\": {\"url\": \"javascript:alert(1)\", \"label\": \"x\"}}",
                    ),
                    &[],
                ),
            ),
            budget("sample", &node(&write_result("{\"value\": 1, \"samples\": [1, \"two\"]}"), &[]),
            ),
            budget("time", &node(&write_result("{\"value\": 1, \"measured_at\": \"yesterday\"}"), &[]),
            ),
        ]),
    );
    let report = fixture
        .run(["check", "--json"])
        .expect_status(3)
        .check_report();
    let error = |id: &str| result(&report, id)["error"].as_str().unwrap().to_owned();
    assert!(
        error("scheme").contains("has no scheme"),
        "{}",
        error("scheme")
    );
    assert!(
        error("sample").contains("samples[1] is a string"),
        "{}",
        error("sample")
    );
    assert!(
        error("time").contains("not an RFC 3339 time"),
        "{}",
        error("time")
    );
}

#[test]
fn a_budget_s_own_link_and_commit_related_reach_the_list_and_validate() {
    let fixture = Fixture::new();
    let mut cache = budget("free-cache-gib", &reporter(&["40"]));
    cache["commit_related"] = json!(false);
    cache["link"] = json!({"url": "https://dashboards.example.test/cache", "label": "Cache"});
    fixture.budgets(
        "budgets.yaml",
        &file(&[cache, budget("plain", &reporter(&["1"]))]),
    );
    let listed = fixture
        .run(["list", "--json"])
        .expect_status(0)
        .list_report();
    let validated = fixture
        .run(["validate", "--json"])
        .expect_status(0)
        .list_report();
    assert_eq!(listed, validated);
    let budgets = listed["budgets"].as_array().unwrap();
    assert_eq!(budgets[0]["commit_related"], false);
    assert_eq!(budgets[0]["link"]["label"], "Cache");
    assert!(
        budgets[1].get("commit_related").is_none(),
        "{:#}",
        budgets[1]
    );
    assert!(budgets[1].get("link").is_none(), "{:#}", budgets[1]);
}
