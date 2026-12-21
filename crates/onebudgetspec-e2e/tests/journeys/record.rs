//! A figure measured elsewhere becomes an ordinary result: `onebudgetspec record --figures`
//! and a Rust program calling `record_measured` give the same values, verdicts, headroom,
//! samples, times, links and details over the same budgets file, on both sides of a limit
//! and in both directions, and what each saves loads as the same report. No budget's command
//! starts: each would leave a marker file, and none is left. A figure for an unknown budget,
//! a repeated budget, a sample that is not a number, a malformed time and a link that is not
//! http or https are refused by name with 2, writing nothing; so is a non-finite value, which
//! only the Rust program can hold. A figure without the optional members records the result
//! 0.3.0 would have written. An unreadable figures document and a destination that names
//! no file are refused with 2, writing nothing; a report that cannot be saved exits 3,
//! naming the path, and is still printed; one that cannot be printed exits 3 and is still
//! saved. Recorded at two commits and saved as a CI result and as folder entries,
//! `history budget` reads each figure back with its value, time, link and samples in order,
//! a result's link winning over its budget's, and a figure stating the same time twice as
//! one measurement and its replay.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use onebudgetspec_core::measured::MeasuredReport;
use serde_json::{Value, json};

use crate::common::{Fixture, Run, file, js, output, output_with_input, result, validate};

/// The Rust program that records through the library.
const RECORDER: &str = env!("CARGO_BIN_EXE_onebudgetspec-e2e-record");

/// A budgets file of four budgets, one on each side of a limit in each direction, each of
/// whose commands would leave a marker file.
fn budgets(fixture: &Fixture) -> PathBuf {
    let budget = |id: &str, direction: &str, threshold: f64| {
        let marker = fixture.path().join(format!("{id}.ran"));
        json!({
            "id": id,
            "measure": "reported",
            "command": ["node", "-e", format!("require(\"fs\").writeFileSync({}, \"ran\")", js(&marker.to_string_lossy()))],
            "unit": "score",
            "direction": direction,
            "threshold": threshold,
            "link": {"url": "https://dashboards.example.test/budget", "label": "Budget"},
        })
    };
    fixture.budgets(
        "budgets.yaml",
        &file(&[
            budget("max-within", "max", 10.0),
            budget("max-over", "max", 10.0),
            budget("min-within", "min", 90.0),
            budget("min-over", "min", 90.0),
        ]),
    )
}

fn figures() -> Value {
    json!({"figures": [
        {"id": "min-over", "value": 88, "samples": [91, 87, 88], "measured_at": "2026-02-03T04:05:06Z",
         "link": {"url": "https://lighthouse.example.test/run/1", "label": "Lighthouse"}, "detail": "median of 3"},
        {"id": "max-within", "value": 9.5, "samples": [9, 10, 9.5]},
        {"id": "max-over", "value": 12, "measured_at": "2026-02-03T04:05:06+01:00"},
        {"id": "min-within", "value": 95, "detail": "one run"},
    ]})
}

fn assert_no_command_ran(fixture: &Fixture) {
    for id in ["max-within", "max-over", "min-within", "min-over"] {
        assert!(
            !fixture.path().join(format!("{id}.ran")).exists(),
            "{id}'s command ran"
        );
    }
}

/// Run the Rust program over `figures`: its status, stdout and stderr.
fn recorder(budgets: &Path, figures: &Path, save: &Path, extra: &[&str]) -> Run {
    // Run from the budgets file's directory and given its name, as the binary is, so both
    // report the same `file`.
    let mut command = Command::new(RECORDER);
    command
        .current_dir(budgets.parent().expect("a file has a directory"))
        .arg(budgets.file_name().expect("a file has a name"))
        .arg(figures)
        .arg(save)
        .args(extra);
    Run::from(output(&mut command))
}

/// What a result's figure is, without when and where it was recorded.
fn recorded(report: &Value) -> Vec<Value> {
    report["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|result| {
            let mut result = result.clone();
            let fields = result.as_object_mut().unwrap();
            for key in ["started_at", "ended_at", "host"] {
                fields.remove(key);
            }
            result
        })
        .collect()
}

#[test]
fn the_binary_and_the_library_record_the_same_results_running_nothing() {
    let fixture = Fixture::new();
    let budgets = budgets(&fixture);
    let figures_path = fixture.write("figures.json", &figures().to_string());
    let run = fixture.run([
        "record",
        "--figures",
        "figures.json",
        "--json",
        "--save-results",
        "out/binary.json",
    ]);
    let binary = run.expect_status(1).check_report();
    let from_rust = recorder(
        &budgets,
        &figures_path,
        &fixture.path().join("out/rust.json"),
        &[],
    );
    let library = from_rust.expect_status(1).json();
    validate("check-report", &library);
    assert_no_command_ran(&fixture);
    assert_eq!(recorded(&binary), recorded(&library));

    // In file order, each judged as `check` judges: both sides, both directions.
    let ids: Vec<&str> = binary["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|result| result["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["max-within", "max-over", "min-within", "min-over"]);
    let verdict = |id: &str| result(&binary, id)["verdict"].as_str().unwrap().to_owned();
    assert_eq!(verdict("max-within"), "within");
    assert_eq!(verdict("max-over"), "over");
    assert_eq!(verdict("min-within"), "within");
    assert_eq!(verdict("min-over"), "over");
    let min_over = result(&binary, "min-over");
    assert_eq!(min_over["actual"].as_f64(), Some(88.0));
    assert_eq!(min_over["headroom"].as_f64(), Some(-2.0));
    assert_eq!(min_over["samples"], json!([91.0, 87.0, 88.0]));
    assert_eq!(min_over["measured_at"], "2026-02-03T04:05:06Z");
    assert_eq!(min_over["link"]["label"], "Lighthouse");
    assert_eq!(min_over["detail"], "median of 3");
    assert_eq!(min_over["error"], Value::Null);
    assert_eq!(
        result(&binary, "max-over")["measured_at"],
        "2026-02-03T03:05:06Z"
    );
    assert_eq!(
        result(&binary, "max-within")["headroom"].as_f64(),
        Some(0.5)
    );

    // What each saves loads as the same report.
    let load = |name: &str| -> MeasuredReport {
        serde_json::from_slice(&fs::read(fixture.path().join("out").join(name)).unwrap()).unwrap()
    };
    let (saved_binary, saved_rust) = (load("binary.json"), load("rust.json"));
    assert_eq!(
        recorded(&serde_json::to_value(&saved_binary).unwrap()),
        recorded(&serde_json::to_value(&saved_rust).unwrap())
    );
    assert_eq!(serde_json::to_value(&saved_binary).unwrap(), binary);
    for id in ["max-within", "max-over", "min-within", "min-over"] {
        assert_eq!(
            saved_binary.extras("budgets.yaml", id),
            saved_rust.extras("budgets.yaml", id),
            "{id}"
        );
    }
}

#[test]
fn figures_from_stdin_and_a_text_answer_and_a_figure_without_extras_is_today_s_result() {
    let fixture = Fixture::new();
    budgets(&fixture);
    let mut command = Command::new(crate::common::binary());
    command
        .args(["record", "--figures", "-"])
        .current_dir(fixture.path())
        .stdin(Stdio::piped());
    let text = Run::from(output_with_input(
        &mut command,
        br#"{"figures": [{"id": "max-within", "value": 3}]}"#,
    ));
    text.expect_status(0);
    assert!(text.stdout.starts_with("check passed"), "{}", text.stdout);
    let run = fixture.run(["record", "--figures", "-", "--json"]);
    run.expect_status(2);
    let fixture_figures = fixture.write(
        "figures.json",
        r#"{"figures": [{"id": "max-within", "value": 3}]}"#,
    );
    let json = fixture
        .run([
            "record",
            "--json",
            "--figures",
            fixture_figures.to_str().unwrap(),
        ])
        .expect_status(0)
        .check_report();
    let only = &json["results"][0];
    for key in ["samples", "measured_at", "link"] {
        assert!(only.get(key).is_none(), "{key} in {only:#}");
    }
    assert_eq!(only["detail"], Value::Null);
    assert_no_command_ran(&fixture);
}

#[test]
fn every_refused_figure_is_named_and_nothing_is_recorded() {
    let refusals: [(Value, &str); 6] = [
        (
            json!({"id": "no-such-budget", "value": 1}),
            "no selected budget has this id",
        ),
        (
            json!({"id": "max-over", "value": 1, "samples": [1, "two"]}),
            "samples[1] is a string",
        ),
        (
            json!({"id": "max-over", "value": "1"}),
            "\"value\" is a string",
        ),
        (
            json!({"id": "max-over", "value": 1, "measured_at": "soon"}),
            "not an RFC 3339 time",
        ),
        (
            json!({"id": "max-over", "value": 1, "link": {"url": "ftp://x.test/r", "label": "R"}}),
            "scheme ftp",
        ),
        (
            json!({"id": "max-over", "value": 1, "unit": "ms"}),
            "unknown key \"unit\"",
        ),
    ];
    for (refused, reason) in refusals {
        let fixture = Fixture::new();
        let budgets = budgets(&fixture);
        let document = json!({"figures": [{"id": "max-within", "value": 1}, refused]});
        let figures = fixture.write("figures.json", &document.to_string());
        let save = fixture.path().join("saved.json");
        for run in [
            fixture.run([
                "record",
                "--figures",
                "figures.json",
                "--save-results",
                "saved.json",
            ]),
            recorder(&budgets, &figures, &save, &[]),
        ] {
            run.expect_status(2);
            assert!(run.stdout.is_empty(), "{}", run.stdout);
            assert!(
                run.stderr.contains("figures[1]"),
                "{reason}: {}",
                run.stderr
            );
            assert!(run.stderr.contains(reason), "{reason}: {}", run.stderr);
            assert!(!save.exists(), "{reason}: something was saved");
        }
        assert_no_command_ran(&fixture);
    }

    // Two figures for one budget, and a non-finite value only Rust can hold.
    let fixture = Fixture::new();
    let budgets = budgets(&fixture);
    let twice = fixture.write(
        "twice.json",
        r#"{"figures": [{"id": "max-over", "value": 1}, {"id": "max-over", "value": 2}]}"#,
    );
    let save = fixture.path().join("saved.json");
    for run in [
        fixture.run(["record", "--figures", "twice.json"]),
        recorder(&budgets, &twice, &save, &[]),
    ] {
        run.expect_status(2);
        assert!(
            run.stderr.contains(
                "figures[1] (\"max-over\"): an earlier figure is already for this budget"
            ),
            "{}",
            run.stderr
        );
    }
    let one = fixture.write(
        "one.json",
        r#"{"figures": [{"id": "min-over", "value": 1}]}"#,
    );
    let save = fixture.path().join("saved.json");
    let run = recorder(&budgets, &one, &save, &["--not-finite", "min-over"]);
    run.expect_status(2);
    assert!(
        run.stderr.contains("figures[0] (\"min-over\")"),
        "{}",
        run.stderr
    );
    assert!(run.stderr.contains("not a finite number"), "{}", run.stderr);
    assert!(!save.exists());
    assert_no_command_ran(&fixture);
}

#[test]
fn a_report_that_cannot_be_saved_exits_3_naming_the_path_and_still_prints_it() {
    let fixture = Fixture::new();
    budgets(&fixture);
    fixture.write("figures.json", &figures().to_string());
    fixture.write("blocker", "a file where a directory is needed");
    let run = fixture.run([
        "record",
        "--json",
        "--figures",
        "figures.json",
        "--save-results",
        "blocker/results.json",
    ]);
    run.expect_status(3);
    assert!(
        run.stderr.contains("cannot save the results to") && run.stderr.contains("blocker"),
        "{}",
        run.stderr
    );
    let printed = run.check_report();
    assert_eq!(printed["results"].as_array().unwrap().len(), 4);
    assert_eq!(printed["results"][0]["verdict"], "within");
    assert_eq!(
        fs::read_to_string(fixture.path().join("blocker")).unwrap(),
        "a file where a directory is needed"
    );
    assert_no_command_ran(&fixture);
}

#[test]
fn an_unreadable_figures_document_and_an_unusable_destination_are_refused_writing_nothing() {
    let fixture = Fixture::new();
    budgets(&fixture);
    fixture.write("figures.json", &figures().to_string());
    fs::create_dir(fixture.path().join("a-directory")).unwrap();
    let refusals: [(&[&str], &str); 4] = [
        (
            &["--figures", "missing.json", "--save-results", "saved.json"],
            "cannot read the figures document: missing.json",
        ),
        (
            &["--figures", "a-directory", "--save-results", "saved.json"],
            "cannot read the figures document: a-directory",
        ),
        (
            &["--figures", "figures.json", "--save-results", "."],
            "does not name a file",
        ),
        (
            &["--figures", "figures.json", "--save-results", "a-directory"],
            "does not name a file",
        ),
    ];
    for (args, reason) in refusals {
        let run = fixture.run(["record"].iter().chain(args));
        run.expect_status(2);
        assert!(run.stdout.is_empty(), "{args:?}: {}", run.stdout);
        assert!(run.stderr.contains(reason), "{args:?}: {}", run.stderr);
        assert!(!fixture.path().join("saved.json").exists(), "{args:?}");
        assert!(
            fs::read_dir(fixture.path().join("a-directory"))
                .unwrap()
                .next()
                .is_none()
        );
    }
    assert_no_command_ran(&fixture);
}

/// A report nobody received never reads as a pass, though it is still saved.
// Linux only: /dev/full, a device that refuses every write, exists only there.
#[cfg(target_os = "linux")]
#[test]
fn a_report_that_cannot_be_printed_exits_3_and_is_still_saved() {
    let fixture = Fixture::new();
    budgets(&fixture);
    fixture.write("figures.json", &figures().to_string());
    for args in [&["--json"][..], &[][..]] {
        let full = fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .expect("/dev/full opens for writing");
        let save = fixture.path().join("saved.json");
        let _ = fs::remove_file(&save);
        let output = crate::common::spawn(
            Command::new(crate::common::binary())
                .args([
                    "record",
                    "--figures",
                    "figures.json",
                    "--save-results",
                    "saved.json",
                ])
                .args(args)
                .current_dir(fixture.path())
                .stdin(Stdio::null())
                .stdout(full)
                .stderr(Stdio::piped()),
        )
        .wait_with_output()
        .expect("onebudgetspec's output is read");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(3), "{args:?}: {stderr}");
        assert!(
            stderr.contains("onebudgetspec: cannot write the report: No space left on device"),
            "{args:?}: {stderr}"
        );
        let saved: Value = serde_json::from_str(&fs::read_to_string(&save).unwrap()).unwrap();
        assert_eq!(saved["results"].as_array().unwrap().len(), 4, "{args:?}");
    }
    assert_no_command_ran(&fixture);
}

/// Figures recorded at two commits, saved as CI saves them and as a folder's entries, are
/// read back by `history budget` alike, with the value, time, link and samples given.
#[test]
fn recorded_figures_are_read_back_from_a_ci_result_and_from_a_folder() {
    use onebudgetspec_e2e::history::{CacheKind, Host, Setup, hourly_commits, run_of, serve_as_ci};
    const REPOSITORY: &str = "example.test/owner/recorded";
    let fixture = Fixture::new();
    budgets(&fixture);
    fixture.write("figures.json", &figures().to_string());
    let list = fixture
        .run(["list", "--json"])
        .expect_status(0)
        .stdout
        .clone();
    let commits = hourly_commits(REPOSITORY, 2);
    let runs: Vec<_> = commits
        .iter()
        .map(|commit| {
            let recorded = fixture.run(["record", "--figures", "figures.json", "--json"]);
            run_of(&recorded.expect_status(1).stdout, &list, REPOSITORY, commit)
        })
        .collect();
    assert_no_command_ran(&fixture);
    let ci = Host::new();
    serve_as_ci(&ci, &runs, &commits);
    let from_ci = Setup::new(
        &ci,
        CacheKind::Host,
        &format!("  - repository: {REPOSITORY}\n"),
    );
    let folder_host = Host::new();
    let mut newest_first = commits.clone();
    newest_first.reverse();
    folder_host.set_commits(&newest_first);
    let from_folder = Setup::new(
        &folder_host,
        CacheKind::Host,
        &format!("  - repository: {REPOSITORY}\n    measurements: {{from: folder, path: runs}}\n"),
    );
    write_folder(&from_folder.path().join("runs"), &runs, &commits);
    let ask = |setup: &Setup, id: &str| -> Vec<Value> {
        let mut command = Command::new(crate::common::binary());
        command
            .args(["history", "budget", id, "--unit", REPOSITORY])
            .args(["--since", "2026-01-01", "--until", "2027-01-01", "--json"])
            .current_dir(setup.path())
            .env("XDG_CONFIG_HOME", setup.path().join("xdg"));
        for (name, value) in setup.environment() {
            command.env(name, value);
        }
        let run = Run::from(output(&mut command));
        assert_eq!(run.status, 0, "{id}: {}", run.stderr);
        let budget = run.json();
        validate("history-budget", &budget);
        budget["points"].as_array().expect("points").clone()
    };
    for id in ["min-over", "max-within", "max-over", "min-within"] {
        let points = ask(&from_ci, id);
        assert_eq!(points.len(), 2, "{id}");
        assert_eq!(
            points,
            ask(&from_folder, id),
            "{id}: a folder reads as CI does"
        );
    }
    let min_over = ask(&from_ci, "min-over");
    assert_eq!(min_over[0]["value"].as_f64(), Some(88.0));
    assert_eq!(min_over[0]["samples"], json!([91.0, 87.0, 88.0]));
    assert_eq!(
        (min_over[0]["low"].as_f64(), min_over[0]["high"].as_f64()),
        (Some(87.0), Some(91.0))
    );
    assert_eq!(min_over[0]["measured_at"], "2026-02-03T04:05:06Z");
    assert_eq!(
        min_over[0]["link"]["url"], "https://lighthouse.example.test/run/1",
        "its own link wins"
    );
    assert_eq!(
        min_over[1]["replayed"], true,
        "the same stated time twice is a replay"
    );
    let max_within = ask(&from_ci, "max-within");
    assert_eq!(max_within[0]["samples"], json!([9.0, 10.0, 9.5]));
    assert_eq!(
        max_within[0]["link"]["url"],
        "https://dashboards.example.test/budget"
    );
    let max_over = ask(&from_ci, "max-over");
    assert_eq!(max_over[0]["measured_at"], "2026-02-03T03:05:06Z");
    let min_within = ask(&from_ci, "min-within");
    for absent in ["samples", "low", "high"] {
        assert!(
            min_within[0].get(absent).is_none(),
            "{absent}: {}",
            min_within[0]
        );
    }
}

/// Each of `runs` written into `folder` as the entry of its commit, as `--record` writes it.
fn write_folder(
    folder: &Path,
    runs: &[onebudgetspec_core::measured::MeasuredRun],
    commits: &[onebudgetspec_core::history::Commit],
) {
    fs::create_dir_all(folder).expect("a folder");
    for (run, commit) in runs.iter().zip(commits) {
        fs::write(
            folder.join(format!("{}.json", commit.sha)),
            serde_json::to_vec(run).expect("JSON"),
        )
        .expect("written");
    }
}
