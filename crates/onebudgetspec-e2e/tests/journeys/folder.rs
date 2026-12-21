//! A single quiet host with no CI keeps a history in a folder. `check --record` and
//! `record --record` append each finished run there, under the repository, commit and
//! branch the provider names, and the folder is then read as a history: each run a
//! measurement at its commit. A checkout with uncommitted changes is refused with 2 before
//! anything is measured, and nothing is recorded; so is a repository the settings give no
//! folder.

use std::fs;
use std::path::{Path, PathBuf};

use onebudgetspec_core::history::{self, Measurements, Reading, Unit};
use onebudgetspec_core::testing::Generated;
use onebudgetspec_e2e::history::{CacheKind, Host, Setup, generated};
use serde_json::{Value, json};

use crate::common::{Run, js, run_in};

/// The repository the quiet host measures.
const LOCAL: &str = "example.test/owner/quiet";

/// A working directory measuring `LOCAL` into `results/`, with a budget whose command
/// reports `value` and leaves a marker each time it runs.
fn quiet_host(host: &Host) -> Setup {
    let folder = json!(Path::new("results"));
    let setup = Setup::new(
        host,
        CacheKind::Host,
        &format!("  - repository: {LOCAL}\n    measurements: {{from: folder, path: {folder}}}\n"),
    );
    budgets(&setup, 10.0);
    setup
}

pub fn budgets(setup: &Setup, value: f64) {
    let marker = setup.path().join("measured.log");
    let command = json!([
        "node",
        "-e",
        format!(
            "const fs = require(\"fs\"); fs.appendFileSync({}, \"ran\\n\"); fs.writeFileSync(process.env.ONEBUDGETSPEC_RESULT, JSON.stringify({{value: {value}}}));",
            js(&marker.to_string_lossy())
        )
    ]);
    let text = format!(
        "schema_version: 1\nbudgets:\n  - id: render-ms\n    measure: reported\n    command: {command}\n    unit: ms\n    direction: max\n    threshold: 50\n"
    );
    fs::write(setup.path().join("budgets.yaml"), text).expect("the budgets file");
}

fn run(setup: &Setup, args: &[&str]) -> Run {
    let environment = setup.environment();
    let environment: Vec<(&str, &str)> = environment
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    run_in(setup.path(), args, &environment)
}

/// How many times the budget's command ran.
pub fn measured(setup: &Setup) -> usize {
    fs::read_to_string(setup.path().join("measured.log")).map_or(0, |text| text.lines().count())
}

/// The runs recorded in the folder.
pub fn recorded(setup: &Setup) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(setup.path().join("results"))
        .map(|listed| listed.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    files.sort();
    files
}

/// The branch the quiet host measures, its commits named by `history`'s.
fn commits(host: &Host, history: &Generated) {
    host.set_commits(&history.base.commits);
}

#[test]
fn check_and_record_fill_a_folder_that_is_read_as_a_history() {
    let host = Host::new();
    let history = generated(83, 3);
    commits(&host, &history);
    let setup = quiet_host(&host);

    for (at, value) in [(0, 10.0), (1, 12.0)] {
        host.set_workspace(LOCAL, &history.commit(at).sha, "main", true);
        budgets(&setup, value);
        let checked = run(&setup, &["check", "--record"]);
        checked.expect_status(0);
    }
    host.set_workspace(LOCAL, &history.commit(2).sha, "main", true);
    fs::write(
        setup.path().join("figures.json"),
        json!({"figures": [{"id": "render-ms", "value": 61}]}).to_string(),
    )
    .expect("figures");
    let figures = run(&setup, &["record", "--figures", "figures.json", "--record"]);
    figures.expect_status(1);
    assert_eq!(measured(&setup), 2, "record measures nothing");
    let files = recorded(&setup);
    assert_eq!(files.len(), 3, "{files:?}");
    let saved: Value = serde_json::from_slice(&fs::read(&files[0]).expect("a run")).expect("JSON");
    assert_eq!(saved["repository"], LOCAL);
    assert_eq!(saved["head_sha"], history.commit(0).sha);
    assert_eq!(saved["base_ref"], "main");

    let unit = Unit::new(LOCAL).measured(Measurements::Folder {
        path: setup.path().join("results"),
    });
    let store = setup.store(&host);
    let refreshed = history::refresh(&store, std::slice::from_ref(&unit)).expect("refreshed");
    assert_eq!(refreshed[0].runs, 3);
    let held = history::held(&store, &unit).expect("held");
    let budget = held.budget("budgets.yaml", "render-ms").expect("a budget");
    let values: Vec<(String, f64)> = held
        .measurements(budget)
        .into_iter()
        .map(|measurement| match measurement.reading {
            Reading::Value { value, .. } => (measurement.commit.sha, value),
            other => panic!("{other:?}"),
        })
        .collect();
    let expected: Vec<(String, f64)> = [(0, 10.0), (1, 12.0), (2, 61.0)]
        .into_iter()
        .map(|(at, value)| (history.commit(at).sha.clone(), value))
        .collect();
    assert_eq!(values, expected);
    assert_eq!(
        host.count("entries") + host.count("entry"),
        0,
        "a folder asks no CI"
    );
}

#[test]
fn a_checkout_with_uncommitted_changes_is_refused_and_nothing_recorded() {
    let host = Host::new();
    let history = generated(89, 2);
    commits(&host, &history);
    let setup = quiet_host(&host);
    host.set_workspace(LOCAL, &history.commit(1).sha, "main", false);
    fs::write(
        setup.path().join("figures.json"),
        json!({"figures": [{"id": "render-ms", "value": 9}]}).to_string(),
    )
    .expect("figures");
    for args in [
        &["check", "--record"][..],
        &["record", "--figures", "figures.json", "--record"][..],
    ] {
        let refused = run(&setup, args);
        refused.expect_status(2);
        assert!(
            refused.stderr.contains("uncommitted changes"),
            "{}",
            refused.stderr
        );
        assert!(refused.stdout.is_empty());
    }
    assert_eq!(measured(&setup), 0, "nothing was measured");
    assert!(recorded(&setup).is_empty(), "nothing was recorded");

    host.set_workspace(
        "example.test/owner/elsewhere",
        &history.commit(1).sha,
        "main",
        true,
    );
    let unconfigured = run(&setup, &["check", "--record"]);
    unconfigured.expect_status(2);
    assert!(
        unconfigured.stderr.contains("`repositories` setting"),
        "{}",
        unconfigured.stderr
    );
    assert_eq!(measured(&setup), 0);
}

#[test]
fn a_run_that_cannot_be_recorded_exits_3_and_is_still_printed() {
    let host = Host::new();
    let history = generated(91, 1);
    commits(&host, &history);
    let setup = quiet_host(&host);
    host.set_workspace(LOCAL, &history.commit(0).sha, "main", true);
    fs::write(
        setup.path().join("results"),
        "a file where the folder should be",
    )
    .expect("blocked");
    let failed = run(&setup, &["check", "--record", "--json"]);
    failed.expect_status(3);
    assert!(
        failed.stderr.contains("cannot record the run"),
        "{}",
        failed.stderr
    );
    assert_eq!(failed.json()["results"][0]["id"], "render-ms");
    assert_eq!(measured(&setup), 1);

    fs::write(
        setup.path().join("figures.json"),
        json!({"figures": [{"id": "render-ms", "value": 9}]}).to_string(),
    )
    .expect("figures");
    let failed = run(
        &setup,
        &["record", "--figures", "figures.json", "--record", "--json"],
    );
    failed.expect_status(3);
    assert!(
        failed.stderr.contains("cannot record the run"),
        "{}",
        failed.stderr
    );
    assert_eq!(failed.json()["results"][0]["actual"], 9.0);
}

#[test]
fn several_subjects_are_neither_recorded_nor_held_for_a_quiet_host() {
    let host = Host::new();
    let history = generated(93, 1);
    commits(&host, &history);
    let setup = quiet_host(&host);
    host.set_workspace(LOCAL, &history.commit(0).sha, "main", true);
    let directory = json!(setup.path());
    fs::write(
        setup.path().join("subjects.json"),
        format!(
            r#"{{"schema_version": 1, "subjects": [{{"id": "only", "directory": {directory}}}]}}"#
        ),
    )
    .expect("subjects");
    for flag in [&["--record"][..], &["--when-load-below", "2"][..]] {
        let mut args = vec!["check", "--subjects", "subjects.json"];
        args.extend(flag);
        let refused = run(&setup, &args);
        refused.expect_status(2);
        assert!(
            refused.stderr.contains("--subjects checks several"),
            "{}",
            refused.stderr
        );
        assert!(refused.stdout.is_empty());
    }
    assert_eq!(measured(&setup), 0, "nothing was measured");
    assert!(recorded(&setup).is_empty(), "nothing was recorded");
    let checked = run(&setup, &["check", "--subjects", "subjects.json"]);
    checked.expect_status(0);
    assert_eq!(
        measured(&setup),
        1,
        "the same subjects measure without either flag"
    );
}
