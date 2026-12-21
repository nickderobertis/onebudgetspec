//! A single quiet host with no CI keeps a history in a folder. `check --record` and
//! `record --record` append each finished run there, under the repository, commit and
//! branch the provider names, and the folder is then read as a history: each run a
//! measurement at its commit. A checkout with uncommitted changes is refused with 2 before
//! anything is measured, and nothing is recorded; so is a repository the settings give no
//! folder, a checkout the provider cannot name, and one in a directory whose name is not
//! UTF-8, which no request can carry. A recorded run keeps only the project
//! file's `analysis`, and its file stays inside the folder whatever its commit is named.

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

    // A file naming a blank commit or branch, as no recorded run does, is read as no run of
    // the branch: it asks for no commits and changes nothing held.
    let mut blank = saved.clone();
    blank["head_sha"] = json!(" ");
    fs::write(
        setup.path().join("results/zz-blank-commit.json"),
        blank.to_string(),
    )
    .expect("written");
    let mut blank = saved;
    blank["base_ref"] = json!("");
    fs::write(
        setup.path().join("results/zz-blank-branch.json"),
        blank.to_string(),
    )
    .expect("written");
    let asked = host.count("commits");
    for _ in 0..2 {
        let again = history::held(&store, &unit).expect("held");
        let budget = again.budget("budgets.yaml", "render-ms").expect("a budget");
        assert_eq!(again.measurements(budget).len(), 3);
    }
    assert_eq!(
        host.count("commits"),
        asked,
        "a blank name asks for no commits"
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

#[test]
fn a_record_whose_checkout_the_provider_cannot_name_is_refused_and_nothing_recorded() {
    let host = Host::new();
    let history = generated(95, 1);
    commits(&host, &history);
    let setup = quiet_host(&host);
    fs::write(
        setup.path().join("figures.json"),
        json!({"figures": [{"id": "render-ms", "value": 9}]}).to_string(),
    )
    .expect("figures");
    for args in [
        &["check", "--record"][..],
        &["record", "--figures", "figures.json", "--record"][..],
    ] {
        host.fail("workspace");
        let refused = run(&setup, args);
        refused.expect_status(2);
        assert!(
            refused
                .stderr
                .contains("--record needs this checkout's repository and commit"),
            "{}",
            refused.stderr
        );
        assert!(refused.stdout.is_empty(), "{}", refused.stdout);
    }
    assert_eq!(host.count("workspace"), 2);
    assert_eq!(measured(&setup), 0, "nothing was measured");
    assert!(recorded(&setup).is_empty(), "nothing was recorded");
}

#[test]
fn a_recorded_run_keeps_only_the_project_files_analysis_and_stays_inside_its_folder() {
    let host = Host::new();
    let history = generated(97, 1);
    commits(&host, &history);
    let setup = quiet_host(&host);
    let settings = setup.path().join("onebudgetspec.yaml");
    let mut text = fs::read_to_string(&settings).expect("the settings file");
    text.push_str("analysis:\n  min_noise_ratio: 4.5\n  min_measurements: 7\n");
    fs::write(&settings, text).expect("the settings file");
    let user = setup.path().join("user-config");
    fs::create_dir_all(user.join("onebudgetspec")).expect("the user directory");
    fs::write(
        user.join("onebudgetspec").join("config.yaml"),
        "analysis:\n  confidence: 0.99\n",
    )
    .expect("the user file");
    fs::write(
        setup.path().join("figures.json"),
        json!({"figures": [{"id": "render-ms", "value": 9}]}).to_string(),
    )
    .expect("figures");
    // A commit the provider names with path separators and leading dots.
    let unsafe_sha = format!("../../escape/{}", history.commit(0).sha);
    host.set_workspace(LOCAL, &unsafe_sha, "main", true);

    let mut environment = setup.environment();
    environment.push((
        "XDG_CONFIG_HOME".into(),
        user.to_string_lossy().into_owned(),
    ));
    environment.push((
        "ONEBUDGETSPEC_ANALYSIS__NOISE_FLOOR_PERCENT".into(),
        "4".into(),
    ));
    let environment: Vec<(&str, &str)> = environment
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let set = ["--set", "analysis.min_measurements=9"];
    for verb in [
        &["check", "--record"][..],
        &["record", "--figures", "figures.json", "--record"][..],
    ] {
        let args: Vec<&str> = verb.iter().chain(&set).copied().collect();
        run_in(setup.path(), &args, &environment).expect_status(0);
    }

    let files = recorded(&setup);
    assert_eq!(files.len(), 2, "{files:?}");
    let safe = format!("-escape{}.json", history.commit(0).sha);
    for file in &files {
        let name = file.file_name().expect("a name").to_string_lossy();
        assert!(name.ends_with(&safe), "{name}");
        assert!(!name.starts_with('.'), "{name}");
        let saved: Value = serde_json::from_slice(&fs::read(file).expect("a run")).expect("JSON");
        assert_eq!(saved["head_sha"], unsafe_sha, "the run keeps its commit");
        assert_eq!(
            saved["analysis"],
            json!({"min_noise_ratio": 4.5, "min_measurements": 7}),
            "only the project file's analysis, not the flag's, variable's or user file's"
        );
    }
    let around: Vec<String> = fs::read_dir(setup.path().parent().expect("a parent"))
        .expect("listed")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("escape"))
        .collect();
    assert!(around.is_empty(), "nothing written outside: {around:?}");
    assert!(!setup.path().join("escape").exists());
}

/// A checkout in a directory whose name is not UTF-8 cannot be put to the provider, whose
/// requests are JSON: `--record` is refused with 2 naming it, nothing asked, measured or
/// recorded.
// Linux only: its file names are bytes, while macOS's file systems and Windows refuse a
// name that is not UTF-8 or UTF-16.
#[cfg(target_os = "linux")]
#[test]
fn a_record_from_a_directory_named_in_no_utf_8_is_refused_and_nothing_recorded() {
    use std::os::unix::ffi::OsStrExt as _;

    let host = Host::new();
    let history = generated(97, 1);
    commits(&host, &history);
    host.set_workspace(LOCAL, &history.commit(0).sha, "main", true);
    let setup = quiet_host(&host);
    let checkout = setup
        .path()
        .join(std::ffi::OsStr::from_bytes(b"checkout-\xff"));
    fs::create_dir(&checkout).expect("a directory named in no UTF-8");
    fs::copy(
        setup.path().join("budgets.yaml"),
        checkout.join("budgets.yaml"),
    )
    .expect("the budgets file");
    fs::write(
        checkout.join("figures.json"),
        json!({"figures": [{"id": "render-ms", "value": 9}]}).to_string(),
    )
    .expect("figures");
    let environment = setup.environment();
    let environment: Vec<(&str, &str)> = environment
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    for args in [
        &["check", "--record"][..],
        &["record", "--figures", "figures.json", "--record"][..],
    ] {
        let refused = run_in(&checkout, args, &environment);
        refused.expect_status(2);
        assert!(refused.stderr.contains("not UTF-8"), "{}", refused.stderr);
        assert!(refused.stdout.is_empty(), "{}", refused.stdout);
    }
    assert_eq!(host.count("workspace"), 0, "the provider was asked nothing");
    assert_eq!(measured(&setup), 0, "nothing was measured");
    assert!(recorded(&setup).is_empty(), "nothing was recorded");
}
