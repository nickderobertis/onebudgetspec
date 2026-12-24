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
use onebudgetspec_core::testing::{BudgetScenario, Scenario};
use onebudgetspec_e2e::biome_formatted;
use onebudgetspec_e2e::history::{
    CHECKPOINT_BACK, CacheKind, FixtureReader, GADGETS, Host, PULL_HEAD, Setup, WIDGETS,
    conformance_history, save_history, steady, write_fixture_host,
};
use serde_json::{Value, json};

use crate::common::{Run, history_verbs, run_in, validate};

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

/// Whether `path`, from the host's directory, is an entry's file: the bytes CI saved, which
/// the provider serves as they are, rather than the provider's own JSON state.
fn saved_entry(path: &Path) -> bool {
    path.components().any(|part| part.as_os_str() == "files")
}

/// The host's files as they are compared: an entry's file by its bytes, the provider's own
/// state by its JSON, which the committed copy holds as biome formats it.
fn compared(directory: &Path) -> Vec<(PathBuf, Value)> {
    files(directory)
        .into_iter()
        .map(|(path, bytes)| {
            let value = if saved_entry(&path) {
                json!(bytes)
            } else {
                serde_json::from_slice(&bytes)
                    .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
            };
            (path, value)
        })
        .collect()
}

/// The committed fixture host every layer asks its questions of is what the generator
/// writes; `ONEBUDGETSPEC_WRITE_FIXTURES=1` writes it again, the provider's own state as
/// biome formats it and each entry's file as CI saved it.
#[test]
fn the_fixture_host_is_what_the_generator_writes() {
    let committed = conformance_history().join("host");
    let written = tempfile::tempdir().expect("a directory");
    write_fixture_host(written.path());
    if std::env::var_os("ONEBUDGETSPEC_WRITE_FIXTURES").is_some() {
        let _ = fs::remove_dir_all(&committed);
        for (path, bytes) in files(written.path()) {
            let target = committed.join(&path);
            let bytes = if saved_entry(&path) {
                bytes
            } else {
                let named = Path::new("conformance/history/host").join(&path);
                biome_formatted(&named.to_string_lossy().replace('\\', "/"), &bytes)
            };
            fs::create_dir_all(target.parent().expect("a directory")).expect("made");
            fs::write(target, bytes).expect("written");
        }
    }
    assert!(
        compared(&committed) == compared(written.path()),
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

/// The keys of a question given as a flag of the same name; `QUESTION_KEYS` are the rest
/// it may hold, each read apart.
const QUESTION_FLAGS: [&str; 10] = [
    "unit", "path", "search", "file", "head", "commit", "sort", "cursor", "since", "until",
];
const QUESTION_KEYS: [&str; 11] = [
    "name",
    "verb",
    "id",
    "reference",
    "changes",
    "set",
    "user_file",
    "limit",
    "units",
    "labels",
    "states",
];

/// The command line asking `question`, writing an export into `out`. A key no reader reads
/// fails here rather than being dropped; one its verb does not take, the binary refuses.
fn arguments(question: &Value, out: &Path) -> Vec<String> {
    for key in question.as_object().expect("a question").keys() {
        assert!(
            QUESTION_FLAGS.contains(&key.as_str()) || QUESTION_KEYS.contains(&key.as_str()),
            "{}: no reader reads {key}",
            question["name"]
        );
    }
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
    for key in QUESTION_FLAGS {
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
    for set in sets(question) {
        flag("set", set);
    }
    args.push("--json".into());
    args
}

/// Each `--set` a question gives, as `PATH=VALUE` with its value written as JSON.
fn sets(question: &Value) -> Vec<String> {
    question["set"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(path, value)| format!("{path}={value}"))
        .collect()
}

/// Write the user file a question gives, else remove any; where the fixture reads it.
fn user_file(fixture: &FixtureReader, question: &Value) {
    let path = fixture
        .path()
        .join("xdg")
        .join("onebudgetspec")
        .join("config.yaml");
    match question["user_file"].as_str() {
        Some(text) => {
            fs::create_dir_all(path.parent().expect("a directory")).expect("made");
            fs::write(&path, text).expect("written");
        }
        None => {
            let _ = fs::remove_file(&path);
        }
    }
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

fn exported(out: &Path) -> Value {
    let mut files = BTreeMap::new();
    for (path, bytes) in self::files(out) {
        let document: Value = serde_json::from_slice(&bytes).expect("an exported file is JSON");
        files.insert(path.to_string_lossy().replace('\\', "/"), document);
    }
    json!(files)
}

fn limit(question: &Value) -> Option<std::num::NonZeroU32> {
    question["limit"].as_u64().map(|limit| {
        u32::try_from(limit)
            .ok()
            .and_then(std::num::NonZeroU32::new)
            .expect("a page of 1 or more rows")
    })
}

/// What the Rust library answers `question` with, through a reader of `fixture`.
fn library(fixture: &FixtureReader, question: &Value, out: &Path) -> Value {
    let mut sources = Sources::new(fixture.path());
    sources.environment = fixture.environment();
    sources.sets = sets(question);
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
            query.limit = limit(question);
            query.cursor = text(question, "cursor").map(|cursor| cursor.parse().expect("a cursor"));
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
            query.limit = limit(question);
            query.cursor = text(question, "cursor").map(|cursor| cursor.parse().expect("a cursor"));
            serde_json::to_value(history::query::change(&reader, &query).expect("answered"))
        }
        "config" => {
            let shown = history::query::unit_configuration(&reader, &unit()).expect("answered");
            serde_json::to_value(shown).map(|shown| shown["analysis"].clone())
        }
        "export" => {
            let mut query = ExportQuery::new(out);
            query.units = strings(question, "units");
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
/// against its schema root, and both as the committed answers every SDK suite is held to,
/// one file a question in `conformance/history/answers`;
/// `ONEBUDGETSPEC_WRITE_FIXTURES=1` writes those again. Once the cache is filled, no answer
/// sends a provider request, from the binary or from the library.
#[test]
fn the_binary_answers_every_shared_question_as_the_library_does() {
    let fixture = FixtureReader::new();
    let answers_path = conformance_history().join("answers");
    let committed = committed_answers(&answers_path);
    let mut answers = serde_json::Map::new();
    for question in questions() {
        let name = question["name"].as_str().expect("a name").to_owned();
        let verb = question["verb"].as_str().expect("a verb");
        let out = fixture.path().join(format!("export-{name}"));
        user_file(&fixture, &question);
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
        // One file an answer, as biome formats it, so each stays under biome's size limit
        // and a change shows as the answers it moved.
        let _ = fs::remove_dir_all(&answers_path);
        fs::create_dir_all(&answers_path).expect("made");
        for (name, answer) in answers.as_object().expect("answers") {
            let path = format!("conformance/history/answers/{name}.json");
            let bytes = serde_json::to_vec(answer).expect("JSON");
            fs::write(
                answers_path.join(format!("{name}.json")),
                biome_formatted(&path, &bytes),
            )
            .expect("written");
        }
    }
    assert!(
        committed == answers,
        "conformance/history/answers is not what the binary answers; run the journeys with ONEBUDGETSPEC_WRITE_FIXTURES=1 and read the difference"
    );
}

/// A checkpointed copy of the fixture host, its history saved as a checkpoint
/// [`CHECKPOINT_BACK`] commits before its newest and a results entry for each base push after
/// it, one carrying `history-update.json` with the run of a push that saved nothing, answers
/// every shared question as the per-push host's committed answers hold, from the binary and
/// the library alike, folding every update and no question asking anything once it is held.
#[test]
fn a_checkpointed_host_answers_every_shared_question_as_the_per_push_host_does() {
    let fixture = FixtureReader::checkpointed();
    let committed = committed_answers(&conformance_history().join("answers"));
    let mut answers = serde_json::Map::new();
    for question in questions() {
        let name = question["name"].as_str().expect("a name").to_owned();
        let verb = question["verb"].as_str().expect("a verb");
        let out = fixture.path().join(format!("export-{name}"));
        user_file(&fixture, &question);
        let run = ask(&fixture, &arguments(&question, &out));
        run.expect_status(0);
        let printed = run.json();
        validate(root(verb), &printed);
        let binary = match verb {
            "export" => exported(&out),
            "config" => printed["analysis"].clone(),
            _ => printed,
        };
        let before = fixture.requests();
        let library_out = fixture.path().join(format!("library-{name}"));
        let library = library(&fixture, &question, &library_out);
        assert_eq!(
            fixture.requests(),
            before,
            "{name}: asked over a filled cache"
        );
        let windows = verb == "export";
        assert_eq!(
            steady(binary.clone(), windows),
            steady(library, windows),
            "{name}: the binary and the library differ"
        );
        answers.insert(name, steady(binary, windows));
    }
    for (name, answer) in answers {
        assert!(
            committed[&name] == answer,
            "{name}: the checkpointed host answers otherwise than the per-push host"
        );
    }
    // Every base push after each checkpoint was downloaded and folded.
    let log = fs::read_to_string(fixture.host().join("requests.jsonl")).expect("the log");
    let downloaded: Vec<Value> = log
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|request| request["op"] == "entry")
        .collect();
    let updates = downloaded
        .iter()
        .filter(|request| {
            request["key"]
                .as_str()
                .is_some_and(|key| key.starts_with("results-base-"))
        })
        .count();
    assert_eq!(updates, 2 * (CHECKPOINT_BACK - 1), "{downloaded:#?}");
}

fn committed_answers(directory: &Path) -> Value {
    let mut answers = serde_json::Map::new();
    for (path, bytes) in fs::read_dir(directory)
        .into_iter()
        .flatten()
        .map(|entry| entry.expect("an entry").path())
        .filter_map(|path| fs::read(&path).ok().map(|bytes| (path, bytes)))
    {
        let name = path
            .file_stem()
            .expect("a name")
            .to_string_lossy()
            .into_owned();
        answers.insert(name, serde_json::from_slice(&bytes).expect("JSON"));
    }
    Value::Object(answers)
}

const SINCE: &str = "2026-01-01T00:00:00Z";
const UNTIL: &str = "2026-01-04T00:00:00Z";

fn json(fixture: &FixtureReader, args: &[&str]) -> Value {
    let mut all: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    all.push("--json".into());
    let run = ask(fixture, &all);
    run.expect_status(0);
    run.json()
}

fn filtered(base: &[&str], filter: &[&str]) -> Vec<String> {
    base.iter()
        .chain(filter)
        .chain(&["--since", SINCE, "--until", UNTIL])
        .map(|arg| (*arg).to_owned())
        .collect()
}

fn as_args(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

/// How many of `rows` are in each state, and their number, as `totals` counts them.
fn counted(rows: &[&Value]) -> Value {
    let mut totals = serde_json::Map::new();
    totals.insert("budgets".into(), json!(rows.len()));
    for state in BudgetState::ALL.map(BudgetState::name) {
        let count = rows.iter().filter(|row| row["state"] == state).count();
        totals.insert(state.into(), json!(count));
    }
    let over = rows.iter().filter(|row| row["over_limit"] == true).count();
    totals.insert("over_limit".into(), json!(over));
    Value::Object(totals)
}

/// Walk the tree of widgets under `path`, holding each level to the list's rows.
fn walk(fixture: &FixtureReader, filter: &[&str], path: &str, rows: &[&Value]) {
    let mut args = filtered(&["history", "tree", "--unit", WIDGETS], filter);
    if !path.is_empty() {
        args.extend(["--path".to_owned(), path.to_owned()]);
    }
    let tree = json(fixture, &as_args(&args));
    validate("history-tree", &tree);
    let under: Vec<&Value> = rows
        .iter()
        .copied()
        .filter(|row| {
            let file = row["file"].as_str().expect("a file");
            path.is_empty() || file.starts_with(&format!("{path}/"))
        })
        .collect();
    assert_eq!(tree["totals"], counted(&under), "{path:?} {filter:?}");
    let mut expected: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
    for row in &under {
        let file = row["file"].as_str().expect("a file");
        let rest = if path.is_empty() {
            file
        } else {
            &file[path.len() + 1..]
        };
        let name = rest.split('/').next().expect("a segment");
        expected.entry(name.to_owned()).or_default().push(row);
    }
    let children = tree["children"].as_array().expect("children");
    let names: Vec<&str> = children
        .iter()
        .filter_map(|child| child["name"].as_str())
        .collect();
    assert_eq!(
        names,
        expected.keys().map(String::as_str).collect::<Vec<_>>(),
        "{path:?} {filter:?}"
    );
    for child in children {
        let name = child["name"].as_str().expect("a name");
        assert_eq!(
            child["totals"],
            counted(&expected[name]),
            "{name} {filter:?}"
        );
        if child["kind"] == "folder" {
            walk(
                fixture,
                filter,
                child["path"].as_str().expect("a path"),
                rows,
            );
        } else {
            assert_eq!(child["path"], json!(expected[name][0]["file"]));
        }
    }
}

/// `history tree` takes the list's filters: at every level it gives exactly the folders and
/// files under which `history list` has a row, with its counts in every state, and the same
/// totals; a search in another case gives the same answer, and one matching nothing gives no
/// children and counts of 0.
#[test]
fn the_tree_gives_at_every_level_what_the_list_holds_under_it() {
    let fixture = FixtureReader::new();
    let filters: [&[&str]; 6] = [
        &[],
        &["--search", "seconds"],
        &["--label", "web"],
        &["--label", "web", "--label", "latency"],
        &["--search", "Seconds", "--label", "build"],
        &["--search", "matches nothing"],
    ];
    for filter in filters {
        let args = filtered(
            &["history", "list", "--unit", WIDGETS, "--limit", "100"],
            filter,
        );
        let list = json(&fixture, &as_args(&args));
        let rows: Vec<&Value> = list["rows"].as_array().expect("rows").iter().collect();
        assert_eq!(list["totals"], counted(&rows), "{filter:?}");
        walk(&fixture, filter, "", &rows);
        let root = json(
            &fixture,
            &as_args(&filtered(&["history", "tree", "--unit", WIDGETS], filter)),
        );
        assert_eq!(root["totals"], list["totals"], "{filter:?}");
        if filter.contains(&"matches nothing") {
            assert_eq!(root["children"], json!([]));
            assert_eq!(root["totals"]["budgets"], 0);
        }
    }
    let lower = json(
        &fixture,
        &as_args(&filtered(
            &["history", "tree", "--unit", WIDGETS],
            &["--search", "paint"],
        )),
    );
    let upper = json(
        &fixture,
        &as_args(&filtered(
            &["history", "tree", "--unit", WIDGETS],
            &["--search", "PAINT"],
        )),
    );
    assert_eq!(lower, upper);
    assert_eq!(lower["totals"]["budgets"], 1);
}

/// For one window the count of each state in the tree, in each repository and in the totals
/// is the number of rows `--state` gives of it.
#[test]
fn each_state_s_count_is_the_rows_listed_in_it() {
    let fixture = FixtureReader::new();
    let all = json(
        &fixture,
        &as_args(&filtered(&["history", "list", "--limit", "100"], &[])),
    );
    for state in BudgetState::ALL.map(BudgetState::name) {
        let listed = json(
            &fixture,
            &as_args(&filtered(
                &["history", "list", "--limit", "100", "--state", state],
                &[],
            )),
        );
        let rows = listed["rows"].as_array().expect("rows");
        assert!(rows.iter().all(|row| row["state"] == state));
        assert_eq!(all["totals"][state], json!(rows.len()), "{state}");
        assert_eq!(
            listed["totals"], all["totals"],
            "a state narrows the rows alone"
        );
        let units: u64 = all["units"]
            .as_array()
            .expect("units")
            .iter()
            .map(|unit| unit["totals"][state].as_u64().expect("a count"))
            .sum();
        assert_eq!(units, rows.len() as u64, "{state}");
        let trees: u64 = [WIDGETS, GADGETS]
            .iter()
            .map(|unit| {
                json(
                    &fixture,
                    &as_args(&filtered(&["history", "tree", "--unit", unit], &[])),
                )["totals"][state]
                    .as_u64()
                    .expect("a count")
            })
            .sum();
        assert_eq!(trees, rows.len() as u64, "{state}");
    }
}

/// Paging through a filtered list gives every match once, and `--sort name` gives them in
/// alphabetical order; `history change` searches, narrows, sorts and pages the same way, its
/// totals the whole change's.
#[test]
fn paging_gives_every_match_once_in_its_order() {
    let fixture = FixtureReader::new();
    let ids = |answer: &Value| -> Vec<String> {
        answer["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .map(|row| format!("{} {}", row["id"], row["file"]))
            .collect()
    };
    for base in [
        vec!["history", "list", "--label", "web"],
        vec!["history", "list", "--sort", "name"],
        vec!["history", "list", "--search", "s", "--sort", "name"],
    ] {
        let whole = json(
            &fixture,
            &as_args(&filtered(
                &[base.clone(), vec!["--limit", "100"]].concat(),
                &[],
            )),
        );
        let mut paged = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..50 {
            let mut args = filtered(&[base.clone(), vec!["--limit", "2"]].concat(), &[]);
            if let Some(cursor) = &cursor {
                args.extend(["--cursor".to_owned(), cursor.clone()]);
            }
            let page = json(&fixture, &as_args(&args));
            assert_eq!(page["totals"], whole["totals"]);
            paged.extend(ids(&page));
            cursor = page["next_cursor"].as_str().map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(paged, ids(&whole), "{base:?}");
        if base.contains(&"name") {
            let names: Vec<String> = whole["rows"]
                .as_array()
                .expect("rows")
                .iter()
                .map(|row| row["id"].as_str().expect("an id").to_lowercase())
                .collect();
            let mut sorted = names.clone();
            sorted.sort();
            assert_eq!(names, sorted, "alphabetical");
        }
    }
    let change = [
        "history", "change", "pull/7", "--unit", WIDGETS, "--head", PULL_HEAD,
    ];
    let whole = json(&fixture, &[&change[..], &["--limit", "100"]].concat());
    let narrowed = json(
        &fixture,
        &[
            &change[..],
            &[
                "--search", "E", "--state", "normal", "--sort", "name", "--limit", "100",
            ],
        ]
        .concat(),
    );
    assert_eq!(
        narrowed["totals"], whole["totals"],
        "the whole change's totals"
    );
    let mut paged = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut args: Vec<&str> = [
            &change[..],
            &[
                "--search", "E", "--state", "normal", "--sort", "name", "--limit", "2",
            ],
        ]
        .concat();
        if let Some(cursor) = &cursor {
            args.extend(["--cursor", cursor.as_str()]);
        }
        let page = json(&fixture, &args);
        paged.extend(ids(&page));
        cursor = page["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(paged, ids(&narrowed));
    assert!(
        narrowed["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .all(|row| {
                row["state"] == "normal"
                    && format!("{}{}{}", row["id"], row["file"], row["description"])
                        .to_lowercase()
                        .contains('e')
            })
    );
}

/// With the default 7 days, long after its last result, a budget shows its latest with its
/// date, and an open regression older than the window is listed and counted.
#[test]
fn the_default_window_shows_each_latest_and_every_open_regression() {
    let fixture = FixtureReader::new();
    let list = json(&fixture, &["history", "list", "--limit", "100"]);
    let since: DateTime<Utc> = list["window"]["since"]
        .as_str()
        .expect("a time")
        .parse()
        .expect("a time");
    let until: DateTime<Utc> = list["window"]["until"]
        .as_str()
        .expect("a time")
        .parse()
        .expect("a time");
    assert_eq!(until - since, chrono::Duration::days(7));
    assert!(Utc::now() - until < chrono::Duration::minutes(5));
    let worse = list["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|row| row["id"] == "build-seconds")
        .expect("its row");
    assert_eq!(worse["state"], "worse");
    assert!(worse["current"].is_number());
    let measured: DateTime<Utc> = worse["measured_at"]
        .as_str()
        .expect("its date")
        .parse()
        .expect("a time");
    assert!(measured < since, "its latest, from before the window");
    assert!(list["totals"]["worse"].as_u64() >= Some(1));
}

/// With no configuration file, a query in a checkout answers for that checkout's own
/// repository from its CI results.
#[test]
fn with_no_configuration_file_a_checkout_s_own_repository_is_answered() {
    let fixture = FixtureReader::new();
    let checkout = tempfile::tempdir().expect("a directory");
    let provider = json!([
        "node",
        onebudgetspec_e2e::history::fixture("provider.mjs"),
        fixture.host()
    ])
    .to_string();
    let mut environment = fixture.environment();
    environment.push(("ONEBUDGETSPEC_PROVIDER".into(), provider));
    let environment: Vec<(&str, &str)> = environment
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let run = run_in(
        checkout.path(),
        [
            "history", "list", "--since", SINCE, "--until", UNTIL, "--json",
        ],
        &environment,
    );
    run.expect_status(0);
    let list = run.json();
    let units: Vec<&Value> = list["units"]
        .as_array()
        .expect("units")
        .iter()
        .map(|unit| &unit["unit"])
        .collect();
    assert_eq!(
        units,
        [&json!(WIDGETS)],
        "the checkout's repository: {list}"
    );
    assert!(list["totals"]["budgets"].as_u64() > Some(0));
}

fn refused(run: &Run, reason: &str) {
    run.expect_status(2);
    assert!(run.stdout.is_empty(), "{}", run.stdout);
    assert!(run.stderr.contains(reason), "{reason}:\n{}", run.stderr);
}

/// A date that is not one, and an export's change that is not `UNIT:REF[:HEAD]`, are
/// refused with 2, the reason on stderr and nothing on stdout.
#[test]
fn a_date_or_a_change_the_command_line_cannot_read_is_refused_naming_why() {
    let fixture = FixtureReader::new();
    let asked = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        ask(&fixture, &args)
    };
    let undated = asked(&["history", "list", "--since", "yesterday"]);
    refused(
        &undated,
        "\"yesterday\" is not a date such as 2026-12-01 or 2026-12-01T09:00:00Z",
    );
    let out = fixture.path().join("refused-export");
    let out_text = out.to_string_lossy().into_owned();
    // A part missing, or one left blank, which no repository, reference or head can be.
    for change in ["pull-7", "o/r: ", ":pull/7", "o/r:pull/7: "] {
        let unnamed = asked(&["history", "export", "--out", &out_text, "--change", change]);
        refused(
            &unnamed,
            &format!("{change:?} is not UNIT:REF or UNIT:REF:HEAD"),
        );
        assert!(!out.exists(), "{change}");
    }
}

/// An id two budgets files both declare is refused with 2, naming both files and
/// `--file`, until `--file` names the one asked about.
#[test]
fn an_id_two_files_declare_is_refused_until_file_names_one() {
    const TWICE: &str = "example.test/owner/twice";
    let mut scenario = Scenario::new(5, 12);
    scenario.repository = TWICE.into();
    let mut first = BudgetScenario::new("build-seconds", 100.0, 1.0);
    first.file = "apps/one/budgets.yaml".into();
    let mut second = BudgetScenario::new("build-seconds", 300.0, 1.0);
    second.file = "apps/two/budgets.yaml".into();
    scenario.budgets = vec![first, second];
    let history = scenario.generate();
    let host = Host::new();
    let own = Host::new();
    own.set_commits(&history.base.commits);
    save_history(&own, &history, 11);
    host.serve(TWICE, &own);
    let setup = Setup::new(
        &host,
        CacheKind::Host,
        &format!("  - repository: {TWICE}\n"),
    );
    let environment = setup.environment();
    let environment: Vec<(&str, &str)> = environment
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let asked = |extra: &[&str]| {
        let args = [
            &[
                "history",
                "budget",
                "build-seconds",
                "--unit",
                TWICE,
                "--json",
            ][..],
            extra,
        ]
        .concat();
        run_in(setup.path(), &args, &environment)
    };
    let twice = asked(&[]);
    refused(
        &twice,
        "holds a budget build-seconds in apps/one/budgets.yaml, apps/two/budgets.yaml; name one with --file",
    );
    for file in ["apps/one/budgets.yaml", "apps/two/budgets.yaml"] {
        let named = asked(&["--file", file]);
        named.expect_status(0);
        assert_eq!(named.json()["row"]["file"], file);
    }
}

/// A blank repository, from every question that takes one, and a blank reference, head or
/// commit of a change, are questions refused with 2, the reason on stderr and nothing on
/// stdout, before anything is read.
#[test]
fn a_blank_repository_reference_or_commit_is_refused_naming_it() {
    let fixture = FixtureReader::new();
    let asked = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        ask(&fixture, &args)
    };
    let out = fixture.path().join("blank-export");
    let out_text = out.to_string_lossy().into_owned();
    let blank_units = [
        vec!["history", "list", "--unit", ""],
        vec!["history", "list", "--unit", WIDGETS, "--unit", " "],
        vec!["history", "tree", "--unit", ""],
        vec!["history", "budget", "build-seconds", "--unit", ""],
        vec!["history", "shifts", "--unit", ""],
        vec!["history", "change", "pull/7", "--unit", ""],
        vec!["history", "export", "--out", &out_text, "--unit", ""],
        vec![
            "history",
            "roll",
            "--run",
            "none.json",
            "--out",
            &out_text,
            "--unit",
            "",
        ],
    ];
    // Every question that takes a unit, which is every one but `refresh`, whose own refusal
    // is the text it prints.
    let mut asked_each: std::collections::BTreeSet<String> = blank_units
        .iter()
        .map(|question| question[1].to_owned())
        .collect();
    asked_each.insert("refresh".into());
    assert_eq!(asked_each, history_verbs());
    for question in blank_units {
        let run = asked(&[&question[..], &["--json"]].concat());
        refused(&run, "a unit names an empty repository");
    }
    for (question, reason) in [
        (
            vec![
                "history", "change", "pull/7", "--unit", WIDGETS, "--head", "",
            ],
            "a change of example.test/owner/widgets was named by a blank commit",
        ),
        (
            vec![
                "history", "change", "pull/7", "--unit", WIDGETS, "--commit", " ",
            ],
            "a change of example.test/owner/widgets was named by a blank commit",
        ),
        (
            vec!["history", "change", "", "--unit", WIDGETS],
            "a change of example.test/owner/widgets is named by its reference, and it was blank",
        ),
    ] {
        let run = asked(&[&question[..], &["--json"]].concat());
        refused(&run, reason);
    }
    assert!(!out.exists(), "nothing exported");
}

/// A change a program builds with a blank repository, reference or head is refused by
/// `export` as `--change` refuses it: before the cache or provider is read, even under
/// `refresh`, and with nothing written.
#[test]
fn an_export_refuses_a_change_a_program_built_with_a_blank_part_before_reading_anything() {
    let fixture = FixtureReader::new();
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
    let out = fixture.path().join("exported");
    for (change, reason) in [
        (ExportChange::new(" ", "pull/7", None), "empty repository"),
        (
            ExportChange::new(WIDGETS, " ", None),
            "is named by its reference, and it was blank",
        ),
        (
            ExportChange::new(WIDGETS, "pull/7", Some(String::new())),
            "was named by a blank commit",
        ),
    ] {
        let mut query = ExportQuery::new(&out);
        query.refresh = true;
        query.changes.push(change.clone());
        match history::export(&reader, &query) {
            Err(history::QueryError::Invalid(refused)) => {
                assert!(refused.contains(reason), "{change:?}: {refused}");
            }
            other => panic!("{change:?} was not refused as a question: {other:?}"),
        }
    }
    assert!(!out.exists(), "nothing was written");
    assert_eq!(fixture.requests(), 0, "nothing was asked");
    assert!(
        !fixture.path().join("cache").exists(),
        "the cache was not read"
    );
}
