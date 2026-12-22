//! A measurement hands over its samples, when its figure was really taken and a link of its
//! own: Rust's `Report` run by the built binary's `check --save-results` leaves a saved
//! report, and a run made from it, holding the same samples in order, the same time and the
//! same link, with the reported value — on the other side of the limit from the samples'
//! mean and median — the one judged and saved. Today's `report`, and a result file without
//! the new members, write the report 0.3.0 wrote, byte for byte. An address that is not http
//! or https is refused by name from the budgets file, from the reporter and from a result
//! file; a budgets file without the new keys lists exactly as before. Saved as CI saves them,
//! `history budget` and `history list` read them back with the same value, time, link and
//! samples, from the export too; a result's link wins over its budget's, and two commits
//! stating the same measured time are one measurement and its replay.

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

/// The repository the read-back history is saved for.
const SAVED_FOR: &str = "example.test/owner/reported";
const RESULT_LINK: &str = "https://traces.example.test/run";
const BUDGET_LINK: &str = "https://dashboards.example.test/budget";

/// What two checks at two commits report, measured the second time at the same stated time
/// as the first: a replay.
fn reported_runs(fixture: &Fixture) -> Vec<MeasuredRun> {
    use onebudgetspec_e2e::history::{hourly_commits, run_of};
    let samples = SAMPLES.map(|sample| sample.to_string()).join(",");
    let mut linked = budget("linked", &reporter(&["9", "--link", RESULT_LINK, "Trace"]));
    linked["link"] = json!({"url": BUDGET_LINK, "label": "Budget"});
    let mut budget_linked = budget("budget-linked", &reporter(&["9"]));
    budget_linked["link"] = json!({"url": BUDGET_LINK, "label": "Budget"});
    let mut same_linked = budget(
        "same-linked",
        &reporter(&["9", "--link", BUDGET_LINK, "Budget"]),
    );
    same_linked["link"] = json!({"url": BUDGET_LINK, "label": "Budget"});
    fixture.budgets(
        "budgets.yaml",
        &file(&[
            budget(
                "p95",
                &reporter(&[
                    &VALUE.to_string(),
                    "--samples",
                    &samples,
                    "--measured-at",
                    MEASURED_AT,
                    "--link",
                    LINK,
                    "Dashboard",
                ]),
            ),
            budget("plain", &reporter(&["10"])),
            linked,
            budget_linked,
            same_linked,
        ]),
    );
    let list = fixture
        .run(["list", "--json"])
        .expect_status(0)
        .stdout
        .clone();
    hourly_commits(SAVED_FOR, 2)
        .iter()
        .map(|commit| {
            let check = fixture.run(["check", "--json"]);
            run_of(&check.expect_status(1).stdout, &list, SAVED_FOR, commit)
        })
        .collect()
}

fn points(budget: &Value) -> &Vec<Value> {
    budget["points"].as_array().expect("points")
}

/// What each reported point says of its value, time, samples, range and link.
fn reported(point: &Value) -> Value {
    json!({
        "value": point["value"], "measured_at": point["measured_at"], "samples": point.get("samples"),
        "low": point.get("low"), "high": point.get("high"), "link": point.get("link"),
    })
}

/// Results saved from Rust's `Report`, as CI saves them, are read back by `history budget`
/// with the same value, time, link and samples in order, also from an export; `history
/// list` gives the sample range and count; a result with no samples or link gives neither;
/// a result's link wins over its budget's; and two commits whose programs state the same
/// measured time are one measurement and its replay.
#[test]
fn reported_samples_time_and_link_are_read_back_from_history() {
    use onebudgetspec_e2e::history::{CacheKind, Host, Setup, serve_as_ci};
    let fixture = Fixture::new();
    let runs = reported_runs(&fixture);
    let host = Host::new();
    serve_as_ci(
        &host,
        &runs,
        &onebudgetspec_e2e::history::hourly_commits(SAVED_FOR, 2),
    );
    let setup = Setup::new(
        &host,
        CacheKind::Host,
        &format!("  - repository: {SAVED_FOR}\n"),
    );
    let environment = setup.environment();
    let ask = |args: &[&str]| -> Value {
        let mut command = Command::new(crate::common::binary());
        command.args(args);
        if args[1] != "export" {
            command.args(["--since", "2026-01-01", "--until", "2027-01-01"]);
        }
        command
            .arg("--json")
            .current_dir(setup.path())
            .env("XDG_CONFIG_HOME", setup.path().join("xdg"));
        for (name, value) in &environment {
            command.env(name, value);
        }
        let run = crate::common::Run::from(output(&mut command));
        assert_eq!(run.status, 0, "{args:?}: {}", run.stderr);
        run.json()
    };
    let p95 = ask(&["history", "budget", "p95", "--unit", SAVED_FOR]);
    let first = &points(&p95)[0];
    assert_eq!(first["value"].as_f64(), Some(VALUE));
    assert_eq!(first["samples"], json!(SAMPLES));
    assert_eq!(
        (first["low"].as_f64(), first["high"].as_f64()),
        (Some(10.0), Some(14.0))
    );
    assert_eq!(first["measured_at"], "2026-03-04T05:06:07.250Z");
    assert_eq!(first["link"], json!({"url": LINK, "label": "Dashboard"}));
    assert_eq!(first["replayed"], false);
    let second = &points(&p95)[1];
    assert_eq!(
        second["replayed"], true,
        "the same stated time is a replay: {second}"
    );
    assert_eq!(reported(second), reported(first));
    let plain = ask(&["history", "budget", "plain", "--unit", SAVED_FOR]);
    for point in points(&plain) {
        for absent in ["samples", "low", "high", "link"] {
            assert!(point.get(absent).is_none(), "{absent}: {point}");
        }
    }
    let linked = ask(&["history", "budget", "linked", "--unit", SAVED_FOR]);
    assert_eq!(
        points(&linked)[0]["link"]["url"],
        RESULT_LINK,
        "the result's link wins"
    );
    let budget_linked = ask(&["history", "budget", "budget-linked", "--unit", SAVED_FOR]);
    assert_eq!(points(&budget_linked)[0]["link"]["url"], BUDGET_LINK);

    let list = ask(&["history", "list", "--unit", SAVED_FOR]);
    let row = |id: &str| {
        list["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .find(|row| row["id"] == id)
            .unwrap_or_else(|| panic!("{id}"))
            .clone()
    };
    assert_eq!(
        row("p95")["samples"],
        json!({"count": 5, "low": 10.0, "high": 14.0})
    );
    assert!(row("plain").get("samples").is_none() && row("plain").get("result_link").is_none());
    assert_eq!(row("linked")["result_link"]["url"], RESULT_LINK);
    assert!(row("budget-linked").get("result_link").is_none());
    assert_eq!(row("budget-linked")["link"]["url"], BUDGET_LINK);
    assert_eq!(row("same-linked")["result_link"]["url"], BUDGET_LINK);

    exported_points_are_the_budgets_own(&ask, &setup.path().join("export"));
}

/// The points of each budget's exported file are those `history budget` gives, each stating
/// its result's own link exactly where its result carried one: beside the budget's link,
/// equal to it, or with none of the budget's.
fn exported_points_are_the_budgets_own(ask: &dyn Fn(&[&str]) -> Value, out: &std::path::Path) {
    let index = ask(&["history", "export", "--out", &out.to_string_lossy()]);
    for (id, own) in [
        ("p95", Some(LINK)),
        ("plain", None),
        ("linked", Some(RESULT_LINK)),
        ("budget-linked", None),
        ("same-linked", Some(BUDGET_LINK)),
    ] {
        let key = index["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .find(|row| row["id"] == id)
            .expect("its row")["key"]
            .as_str()
            .expect("a key")
            .to_owned();
        let exported: Value = serde_json::from_slice(
            &fs::read(out.join("budgets").join(format!("{key}.json"))).expect("read"),
        )
        .expect("JSON");
        let asked = ask(&["history", "budget", id, "--unit", SAVED_FOR]);
        let shown: Vec<Value> = points(&asked).iter().map(reported).collect();
        let written: Vec<Value> = points(&exported).iter().map(reported).collect();
        assert_eq!(written, shown, "{id}");
        for point in points(&exported) {
            assert_eq!(
                point.get("result_link").map(|link| &link["url"]),
                own.map(|url| json!(url)).as_ref(),
                "{id}: {point}"
            );
        }
    }
}
