//! A Rust program written against the published `onebudgetspec-core` 0.3.0 and kept as
//! written (`src/bin/onebudgetspec-e2e-compat/program.rs`) compiles against that release
//! and against this tree, so a change that breaks a 0.3.0 caller — a field added to
//! `CheckResult`, a variant to an enum, a call renamed or retyped — fails to build this
//! journey's program. Both builds answer the same over the same inputs: every public type
//! built, taken apart and matched; real saved comparisons compared and rendered; a saved
//! history validated; a check measured through 0.3.0's `report` and saved. Against this tree,
//! a budgets file, a saved report and a saved run carrying every addition load into 0.3.0's
//! types with the same values as the ones without, which 0.3.0 itself refuses, and a saved
//! comparison carrying its judgement compares through 0.3.0's calls as one without it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use crate::common::{Fixture, file, output};

/// The program, built against both the published 0.3.0 and this tree.
const PROGRAM: &str = env!("CARGO_BIN_EXE_onebudgetspec-e2e-compat");

/// Run the program's `build` (`released` or `tree`) with `args`: its status, stdout and
/// stderr.
fn program(build: &str, args: &[&str]) -> (i32, String, String) {
    let finished = output(Command::new(PROGRAM).arg(build).args(args));
    (
        finished
            .status
            .code()
            .expect("the program exits with a status"),
        String::from_utf8(finished.stdout).expect("stdout is UTF-8"),
        String::from_utf8_lossy(&finished.stderr).into_owned(),
    )
}

/// Both builds' answer to `args`, asserted successful and the same; returns it.
fn same_from_both(args: &[&str]) -> String {
    let (released_status, released, released_err) = program("released", args);
    let (tree_status, tree, tree_err) = program("tree", args);
    assert_eq!(
        released_status, 0,
        "0.3.0 failed on {args:?}: {released_err}"
    );
    assert_eq!(tree_status, 0, "this tree failed on {args:?}: {tree_err}");
    assert_eq!(released, tree, "the two builds answer {args:?} differently");
    tree
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

#[test]
fn every_public_type_builds_takes_apart_and_matches_the_same_against_both() {
    let answer = same_from_both(&["api"]);
    for expected in [
        "result gate-time budgets.yaml",
        "checked 1 exit 0",
        "output captured every 30s",
        "refused invalid:",
        "compared 1 cccc",
        "Budget check failed: 1 of 2 enforced budgets fails it.",
        "history 1 example/widgets main 5 Ok(())",
        "delivered true Some(\"https://reports.example.test/1\") false",
        "delivered false None true",
        "subjects 1 missing",
    ] {
        assert!(
            answer.contains(expected),
            "{expected:?} missing from:\n{answer}"
        );
    }
}

#[test]
fn saved_comparisons_compare_and_render_the_same_against_both() {
    for name in [
        "onepipeline-ui-676.json",
        "onepipeline-ui-686.json",
        "onepipeline-ui-686-flagged-error.json",
        "example-widgets-failed-check.json",
    ] {
        let input = fixtures().join(name);
        let answer = same_from_both(&["compare", input.to_str().unwrap()]);
        assert!(answer.starts_with("exit "), "{name}: {answer}");
        assert!(answer.contains("## Budget report"), "{name}: {answer}");
    }
}

#[test]
fn a_saved_judgement_compares_through_0_3_0s_calls_as_an_input_without_one() {
    let fixture = Fixture::new();
    let judged: Value =
        serde_json::from_slice(&fs::read(fixtures().join("history-comparison.json")).unwrap())
            .unwrap();
    let mut plain = judged.clone();
    plain.as_object_mut().unwrap().remove("analysis");
    let judged = fixture.write("judged.json", &judged.to_string());
    let plain = fixture.write("plain.json", &plain.to_string());
    // Its runs carry this release's additions too, which only this tree reads.
    let (status, answer, stderr) = program("tree", &["compare", plain.to_str().unwrap()]);
    assert_eq!(status, 0, "{stderr}");
    assert!(answer.contains("## Budget report"), "{answer}");
    let (status, from_judged, stderr) = program("tree", &["compare", judged.to_str().unwrap()]);
    assert_eq!(status, 0, "{stderr}");
    assert_eq!(from_judged, answer);
    let (status, _, stderr) = program("released", &["compare", judged.to_str().unwrap()]);
    assert_eq!(status, 1, "0.3.0 read a saved judgement");
    assert!(stderr.contains("unknown field"), "{stderr}");
}

#[test]
fn a_saved_history_validates_the_same_against_both() {
    let fixture = Fixture::new();
    let input: Value =
        serde_json::from_slice(&fs::read(fixtures().join("onepipeline-ui-686.json")).unwrap())
            .unwrap();
    let history = json!({
        "schema_version": 1,
        "repository": input["current"]["repository"],
        "base_ref": input["current"]["base_ref"],
        "runs": input["baseline"],
    });
    let path = fixture.write("history.json", &history.to_string());
    let answer = same_from_both(&["history", path.to_str().unwrap()]);
    assert!(answer.starts_with("history Ok(())"), "{answer}");
}

#[test]
fn a_check_through_0_3_0s_report_measures_and_saves_the_same_against_both() {
    let mut answers = Vec::new();
    for build in ["released", "tree"] {
        let fixture = Fixture::new();
        let budget = |id: &str, value: &str, threshold: f64| {
            json!({
                "id": id,
                "measure": "reported",
                "command": [PROGRAM, build, "report", value, format!("{id} detail")],
                "unit": "ms",
                "direction": "max",
                "threshold": threshold,
            })
        };
        let budgets = fixture.budgets(
            "budgets.yaml",
            &file(&[
                budget("p95", "1395.5", 1500.0),
                budget("p99", "1800", 1500.0),
            ]),
        );
        let saved = fixture.path().join("results/check.json");
        let (status, answer, stderr) = program(
            build,
            &["check", budgets.to_str().unwrap(), saved.to_str().unwrap()],
        );
        assert_eq!(status, 0, "{build}: {stderr}");
        assert!(saved.is_file(), "{build} saved nothing");
        answers.push(answer);
    }
    assert_eq!(answers[0], answers[1]);
    assert_eq!(
        answers[1],
        "exit 1 kept 2\n\
         p95 within Some(1395.5) Some(104.5) Some(\"p95 detail\") None\n\
         p99 over Some(1800.0) Some(-300.0) Some(\"p99 detail\") None\n"
    );
}

/// The budget both budgets files register, without additions.
fn gate_time() -> Value {
    json!({
        "id": "gate-time",
        "measure": "reported",
        "command": ["node", "measure.js"],
        "unit": "seconds",
        "direction": "max",
        "threshold": 1800,
    })
}

/// A budgets file, a saved check report and a saved run, without additions.
fn plain(fixture: &Fixture) -> [PathBuf; 3] {
    let budgets = fixture.budgets("plain/budgets.yaml", &file(&[gate_time()]));
    let input: Value =
        serde_json::from_slice(&fs::read(fixtures().join("onepipeline-ui-686.json")).unwrap())
            .unwrap();
    let run = input["current"].clone();
    let report = fixture.write("plain/report.json", &run["results"].to_string());
    let run = fixture.write("plain/run.json", &run.to_string());
    [budgets, report, run]
}

/// The same three, each carrying every addition this release makes.
fn with_additions(fixture: &Fixture, [_, report, run]: &[PathBuf; 3]) -> [PathBuf; 3] {
    let mut budget = gate_time();
    budget["commit_related"] = json!(false);
    budget["link"] = json!({"url": "https://dashboards.example.test/gate", "label": "Dashboard"});
    let budgets = fixture.budgets("additions/budgets.yaml", &file(&[budget]));
    let extras = json!({
        "samples": [1.0, 2.5, 3.0],
        "measured_at": "2026-01-02T03:04:05Z",
        "link": {"url": "https://reports.example.test/1", "label": "Report"},
    });
    let mut saved: Value = serde_json::from_slice(&fs::read(report).unwrap()).unwrap();
    for result in saved["results"].as_array_mut().unwrap() {
        result
            .as_object_mut()
            .unwrap()
            .extend(extras.as_object().unwrap().clone());
    }
    let report = fixture.write("additions/report.json", &saved.to_string());
    let mut saved: Value = serde_json::from_slice(&fs::read(run).unwrap()).unwrap();
    saved["analysis"] = json!({"min_noise_ratio": 4.0, "min_measurements": 6});
    for budget in saved["catalog"].as_array_mut().unwrap() {
        budget["commit_related"] = json!(false);
        budget["link"] = extras["link"].clone();
    }
    for result in saved["results"]["results"].as_array_mut().unwrap() {
        result
            .as_object_mut()
            .unwrap()
            .extend(extras.as_object().unwrap().clone());
    }
    let run = fixture.write("additions/run.json", &saved.to_string());
    [budgets, report, run]
}

#[test]
fn documents_with_additions_load_into_0_3_0s_types_with_the_same_values() {
    let fixture = Fixture::new();
    let plain = plain(&fixture);
    let added = with_additions(&fixture, &plain);
    let args = |paths: &[PathBuf; 3]| -> Vec<String> {
        let mut args = vec!["load".to_owned()];
        args.extend(paths.iter().map(|path| path.to_str().unwrap().to_owned()));
        args
    };
    let plain_args = args(&plain);
    let plain_args: Vec<&str> = plain_args.iter().map(String::as_str).collect();
    let answer = same_from_both(&plain_args);
    assert!(answer.contains("run Ok(())"), "{answer}");

    // The display path differs between the two directories, and nothing else may. It is
    // printed inside JSON, so it is matched as JSON writes it: escaped, which on Windows
    // doubles every backslash of the directory.
    let added_args = args(&added);
    let added_args: Vec<&str> = added_args.iter().map(String::as_str).collect();
    let (status, from_additions, stderr) = program("tree", &added_args);
    assert_eq!(status, 0, "{stderr}");
    let in_json = |path: &Path| {
        let quoted = serde_json::to_string(path.to_str().unwrap()).unwrap();
        quoted[1..quoted.len() - 1].to_owned()
    };
    let plain_dir = in_json(plain[0].parent().unwrap());
    let added_dir = in_json(added[0].parent().unwrap());
    assert!(from_additions.contains(&added_dir), "{from_additions}");
    assert_eq!(from_additions.replace(&added_dir, &plain_dir), answer);
    for addition in [
        "\"samples\":",
        "\"measured_at\":",
        "\"commit_related\":",
        "\"analysis\":",
        "dashboards.example.test",
    ] {
        assert!(
            !from_additions.contains(addition),
            "{addition} reached a 0.3.0 type"
        );
    }

    // 0.3.0 refuses each of them, so the additions are really there.
    for (index, refused) in added.iter().enumerate() {
        let mut paths = plain.clone();
        paths[index] = refused.clone();
        let args = args(&paths);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let (status, _, stderr) = program("released", &args);
        assert_eq!(status, 1, "0.3.0 read {}", refused.display());
        assert!(stderr.contains("unknown"), "{stderr}");
    }
}
