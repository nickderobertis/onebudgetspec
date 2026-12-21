//! Asking history questions of the built binary over a program provider and a real cache.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use onebudgetspec_core::config::{self, Sources};
use onebudgetspec_core::history::{
    self, BudgetQuery, BudgetState, ChangeQuery, ChangeRowsQuery, ExportChange, ExportQuery,
    ListQuery, Reader, ShiftsQuery, Sort, Store, TreeQuery,
};
use onebudgetspec_e2e::history::{FixtureReader, conformance_history, steady, write_fixture_host};
use serde_json::{Value, json};

use crate::common::{Run, run_in, validate};

/// Every file under `directory`, by its path from it, with its bytes.
fn files(directory: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    let mut pending = vec![directory.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(&next).expect("a readable directory") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let bytes = fs::read(&path).expect("a readable file");
                found.push((
                    path.strip_prefix(directory).expect("under").to_path_buf(),
                    bytes,
                ));
            }
        }
    }
    found.sort();
    found
}

/// The committed fixture host every layer asks its questions of is what the generator
/// writes; `ONEBUDGETSPEC_WRITE_FIXTURES=1` writes it again.
#[test]
fn the_fixture_host_is_what_the_generator_writes() {
    let committed = conformance_history().join("host");
    let written = tempfile::tempdir().expect("a directory");
    write_fixture_host(written.path());
    if std::env::var_os("ONEBUDGETSPEC_WRITE_FIXTURES").is_some() {
        let _ = fs::remove_dir_all(&committed);
        for (path, bytes) in files(written.path()) {
            let target = committed.join(path);
            fs::create_dir_all(target.parent().expect("a directory")).expect("made");
            fs::write(target, bytes).expect("written");
        }
    }
    assert!(
        files(&committed) == files(written.path()),
        "conformance/history/host is not what the generator writes; run the journeys with ONEBUDGETSPEC_WRITE_FIXTURES=1"
    );
}

/// The questions every layer asks of the fixture host.
fn questions() -> Vec<Value> {
    let text = fs::read_to_string(conformance_history().join("questions.json")).expect("read");
    let document: Value = serde_json::from_str(&text).expect("JSON");
    document["questions"].as_array().expect("a list").clone()
}

fn strings(question: &Value, key: &str) -> Vec<String> {
    question[key]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn text(question: &Value, key: &str) -> Option<String> {
    question[key].as_str().map(str::to_owned)
}

fn time(question: &Value, key: &str) -> Option<DateTime<Utc>> {
    text(question, key).map(|at| at.parse().expect("an RFC 3339 time"))
}

/// The command line asking `question`, writing an export into `out`.
fn arguments(question: &Value, out: &Path) -> Vec<String> {
    let verb = question["verb"].as_str().expect("a verb");
    let mut args: Vec<String> = if verb == "config" {
        vec!["config".into(), "show".into()]
    } else {
        vec!["history".into(), verb.into()]
    };
    match verb {
        "budget" => args.push(text(question, "id").expect("an id")),
        "change" => args.push(text(question, "reference").expect("a reference")),
        _ => {}
    }
    let mut flag = |name: &str, value: String| {
        args.push(format!("--{name}"));
        args.push(value);
    };
    for key in [
        "unit", "path", "search", "file", "head", "commit", "sort", "cursor", "since", "until",
    ] {
        if let Some(value) = text(question, key) {
            flag(key, value);
        }
    }
    if let Some(limit) = question["limit"].as_u64() {
        flag("limit", limit.to_string());
    }
    for unit in strings(question, "units") {
        flag("unit", unit);
    }
    for label in strings(question, "labels") {
        flag("label", label);
    }
    for state in strings(question, "states") {
        flag("state", state);
    }
    if verb == "export" {
        flag("out", out.to_string_lossy().into_owned());
        for change in question["changes"].as_array().into_iter().flatten() {
            let parts: Vec<&str> = change
                .as_array()
                .expect("a change")
                .iter()
                .filter_map(Value::as_str)
                .collect();
            flag("change", parts.join(":"));
        }
    }
    args.push("--json".into());
    args
}

fn state(name: &str) -> BudgetState {
    serde_json::from_value(json!(name)).expect("a state")
}

fn sort(question: &Value) -> Sort {
    match question["sort"].as_str() {
        Some("name") => Sort::Name,
        _ => Sort::Change,
    }
}

/// Every file an export wrote, by its path, as JSON.
fn exported(out: &Path) -> Value {
    let mut files = BTreeMap::new();
    for (path, bytes) in self::files(out) {
        let document: Value = serde_json::from_slice(&bytes).expect("an exported file is JSON");
        files.insert(path.to_string_lossy().replace('\\', "/"), document);
    }
    json!(files)
}

/// What the Rust library answers `question` with, through a reader of `fixture`.
fn library(fixture: &FixtureReader, question: &Value, out: &Path) -> Value {
    let mut sources = Sources::new(fixture.path());
    sources.environment = fixture.environment();
    let configuration = config::resolve(&sources).expect("the settings resolve");
    let store = Store::open(
        configuration.history(),
        &sources.environment,
        fixture.path(),
    )
    .expect("the store opens");
    let reader = Reader::new(&store, &sources, configuration.history());
    let unit = || text(question, "unit").expect("a unit");
    let answer = match question["verb"].as_str().expect("a verb") {
        "list" => {
            let mut query = ListQuery::new();
            query.units = strings(question, "units");
            query.filter.path = text(question, "path");
            query.filter.labels = strings(question, "labels");
            query.filter.search = text(question, "search");
            query.states = strings(question, "states")
                .iter()
                .map(|name| state(name))
                .collect();
            query.sort = sort(question);
            query.since = time(question, "since");
            query.until = time(question, "until");
            query.limit = question["limit"]
                .as_u64()
                .map(|limit| u32::try_from(limit).expect("small"));
            query.cursor = text(question, "cursor");
            serde_json::to_value(history::list(&reader, &query).expect("answered"))
        }
        "tree" => {
            let mut query = TreeQuery::new(unit());
            query.filter.path = text(question, "path");
            query.filter.labels = strings(question, "labels");
            query.filter.search = text(question, "search");
            query.since = time(question, "since");
            query.until = time(question, "until");
            serde_json::to_value(history::tree(&reader, &query).expect("answered"))
        }
        "budget" => {
            let mut query = BudgetQuery::new(unit(), text(question, "id").expect("an id"));
            query.file = text(question, "file");
            query.since = time(question, "since");
            query.until = time(question, "until");
            serde_json::to_value(history::budget(&reader, &query).expect("answered"))
        }
        "shifts" => {
            let mut query = ShiftsQuery::new();
            query.units = strings(question, "units");
            query.since = time(question, "since");
            query.until = time(question, "until");
            serde_json::to_value(history::shifts(&reader, &query).expect("answered"))
        }
        "change" => {
            let mut change = ChangeQuery::new(text(question, "reference").expect("a reference"));
            change.head = text(question, "head");
            change.commit = text(question, "commit");
            let mut query = ChangeRowsQuery::new(unit(), change);
            query.search = text(question, "search");
            query.states = strings(question, "states")
                .iter()
                .map(|name| state(name))
                .collect();
            query.sort = sort(question);
            query.limit = question["limit"]
                .as_u64()
                .map(|limit| u32::try_from(limit).expect("small"));
            query.cursor = text(question, "cursor");
            serde_json::to_value(history::query::change(&reader, &query).expect("answered"))
        }
        "config" => {
            let shown = history::query::unit_configuration(&reader, &unit()).expect("answered");
            serde_json::to_value(shown).map(|shown| shown["analysis"].clone())
        }
        "export" => {
            let mut query = ExportQuery::new(out);
            for change in question["changes"].as_array().into_iter().flatten() {
                let parts: Vec<String> = change
                    .as_array()
                    .expect("a change")
                    .iter()
                    .filter_map(|part| part.as_str().map(str::to_owned))
                    .collect();
                query.changes.push(ExportChange::new(
                    parts[0].clone(),
                    parts[1].clone(),
                    parts.get(2).cloned(),
                ));
            }
            history::export(&reader, &query).expect("exported");
            Ok(exported(out))
        }
        other => panic!("no verb {other}"),
    };
    answer.expect("the answer is JSON")
}

/// The schema root an answer to `verb` validates against.
fn root(verb: &str) -> &'static str {
    match verb {
        "list" => "history-list",
        "tree" => "history-tree",
        "budget" => "history-budget",
        "shifts" => "history-shifts",
        "change" => "history-change",
        "config" => "config-show",
        _ => "history-index",
    }
}

fn ask(fixture: &FixtureReader, args: &[String]) -> Run {
    let environment = fixture.environment();
    let environment: Vec<(&str, &str)> = environment
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    run_in(fixture.path(), args, &environment)
}

/// The binary answers every shared question as the Rust library does, each answer valid
/// against its schema root, and both as the committed answers every SDK suite is held to;
/// `ONEBUDGETSPEC_WRITE_FIXTURES=1` writes those again. Once the cache is filled, no answer
/// sends a provider request, from the binary or from the library.
#[test]
fn the_binary_answers_every_shared_question_as_the_library_does() {
    let fixture = FixtureReader::new();
    let answers_path = conformance_history().join("answers.json");
    let committed: Value = fs::read(&answers_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let mut answers = serde_json::Map::new();
    for question in questions() {
        let name = question["name"].as_str().expect("a name").to_owned();
        let verb = question["verb"].as_str().expect("a verb");
        let out = fixture.path().join(format!("export-{name}"));
        let run = ask(&fixture, &arguments(&question, &out));
        run.expect_status(0);
        let printed = run.json();
        validate(root(verb), &printed);
        let binary = match verb {
            "export" => {
                for (path, document) in exported(&out).as_object().expect("files") {
                    let file_root = if path == "index.json" {
                        "history-index"
                    } else if path == "shifts.json" {
                        "history-shifts"
                    } else if path.starts_with("budgets/") {
                        "history-budget"
                    } else {
                        "history-change"
                    };
                    validate(file_root, document);
                }
                assert_eq!(
                    steady(printed, true),
                    steady(exported(&out)["index.json"].clone(), true)
                );
                exported(&out)
            }
            "config" => printed["analysis"].clone(),
            _ => printed,
        };
        let before = fixture.requests();
        let library_out = fixture.path().join(format!("library-{name}"));
        let library = library(&fixture, &question, &library_out);
        assert_eq!(
            fixture.requests(),
            before,
            "{name}: the library asked the provider over a filled cache"
        );
        let windows = verb == "export";
        assert_eq!(
            steady(binary.clone(), windows),
            steady(library, windows),
            "{name}: the binary and the library differ"
        );
        answers.insert(name, steady(binary, windows));
    }
    let answers = Value::Object(answers);
    if std::env::var_os("ONEBUDGETSPEC_WRITE_FIXTURES").is_some() {
        // One answer a line, so a change shows as the answers it moved.
        let lines: Vec<String> = answers
            .as_object()
            .expect("answers")
            .iter()
            .map(|(name, answer)| format!("  {}: {}", json!(name), answer))
            .collect();
        let text = format!("{{\n{}\n}}\n", lines.join(",\n"));
        fs::write(&answers_path, text).expect("written");
    }
    assert!(
        committed == answers,
        "conformance/history/answers.json is not what the binary answers; run the journeys with ONEBUDGETSPEC_WRITE_FIXTURES=1 and read the difference"
    );
}
