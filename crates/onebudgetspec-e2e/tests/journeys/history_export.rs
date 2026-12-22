//! `history export` writes the history as static files any reader can fetch with plain GET
//! requests, each equal to the query's own answer: `index.json` (a `history-index`),
//! `budgets/<key>.json`, `shifts.json`, and `changes/<key>.json` for each change it is told
//! to hold. From the files alone a reader answers a one day, a 7 day and a 60 day window as
//! `history list` does, and reads a budget removed, renamed or moved by its old file and id.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, Utc};
use onebudgetspec_core::history::RUN_FILE;
use onebudgetspec_core::testing::{BudgetScenario, Event, Generated, Scenario};
use onebudgetspec_e2e::history::{CacheKind, Host, RESULTS, Setup, save_history, saved_at};
use serde_json::{Value, json};

use crate::common::{Run, run_in, validate};

const MANY: &str = "example.test/owner/many";
/// The pull request whose result drops a budget worse on the base.
const DROPPING: &str = "7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a";
/// The branch of a pull request named without its head: its newest result is judged.
const ADDING: &str = "feature/adding";
/// The head of that branch's newest result, which no longer declares budget-10.
const ADDING_HEAD: &str = "8c8c8c8c8c8c8c8c8c8c8c8c8c8c8c8c8c8c8c8c";
/// The head of an older result of that branch, which declares every budget.
const ADDING_OLDER: &str = "8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d";
/// A pull request with no result yet.
const WAITING: &str = "9b9b9b9b9b9b9b9b9b9b9b9b9b9b9b9b9b9b9b9b";
/// A repository no export below is told to hold, whose changes it is told to.
const OTHER: &str = "example.test/owner/other";
/// The head of its pull request saved before the first export.
const OTHER_HEAD: &str = "5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e";
/// The head of its pull request whose result is saved only after it.
const OTHER_LATER: &str = "5f5f5f5f5f5f5f5f5f5f5f5f5f5f5f5f5f5f5f5f";

/// 60 budgets over 60 commits: every fifth worse from commit 45, every seventh fixed, every
/// eleventh accepted, one removed, one renamed and one moved.
fn many() -> Generated {
    let mut scenario = Scenario::new(97, 60);
    scenario.repository = MANY.into();
    scenario.budgets = (0..60)
        .map(|index| {
            let mut budget = BudgetScenario::new(format!("budget-{index:02}"), 100.0, 2.0);
            budget.file = format!("area-{}/budgets.yaml", index % 4);
            if index % 5 == 0 {
                budget.events.push(Event::Shift { at: 45, by: 10.0 });
            } else if index % 7 == 0 {
                budget.events.push(Event::Shift { at: 25, by: 10.0 });
                budget.events.push(Event::Fix { at: 50 });
            } else if index % 11 == 0 {
                budget.threshold = 110.0;
                budget.events.push(Event::Shift { at: 25, by: 10.0 });
                budget.events.push(Event::Limit {
                    at: 52,
                    threshold: 500.0,
                });
            }
            match index {
                1 => budget.events.push(Event::Remove { at: 40 }),
                2 => budget.events.push(Event::Rename {
                    at: 40,
                    id: "budget-renamed".into(),
                }),
                3 => budget.events.push(Event::Move {
                    at: 40,
                    file: "area-moved/budgets.yaml".into(),
                }),
                _ => {}
            }
            budget
        })
        .collect();
    scenario.generate()
}

fn setup(history: &Generated) -> (Host, Setup) {
    let host = Host::new();
    host.set_commits(&history.base.commits);
    save_history(&host, history, 59);
    // Pull requests' results, none on the base: one that no longer declares budget-00,
    // named by its head, with budget-04 worse; one named by its branch alone, whose newest
    // result no longer declares budget-10 and has budget-06 worse, and an older one that
    // declares every budget and has nothing worse.
    let pulls = [
        (
            "dropping",
            "feature/dropping",
            DROPPING,
            Some("budget-00"),
            Some("budget-04"),
            1,
        ),
        ("adding-older", ADDING, ADDING_OLDER, None, None, 2),
        (
            "adding",
            ADDING,
            ADDING_HEAD,
            Some("budget-10"),
            Some("budget-06"),
            3,
        ),
    ];
    for (name, branch, head, without, worse, hours) in pulls {
        let mut pull = history.runs.last().expect("a run").clone();
        pull.run.head_sha = head.into();
        pull.run.run_id = name.into();
        if let Some(without) = without {
            pull.run.catalog.retain(|budget| budget.id != without);
            pull.run
                .results
                .results
                .retain(|result| result.id != without);
            pull.run.unavailable.retain(|budget| budget.id != without);
        }
        if let Some(worse) = worse {
            let actual = pull
                .run
                .results
                .results
                .iter()
                .find(|result| result.id == worse)
                .and_then(|result| result.actual)
                .expect("a value");
            crate::comparison::set(&mut pull, worse, actual + 40.0);
        }
        host.save(
            RESULTS,
            &format!("results-{name}"),
            branch,
            head,
            saved_at(history, 59) + Duration::hours(hours),
            &[(RUN_FILE, serde_json::to_vec(&pull).expect("JSON"))],
        );
    }
    let setup = Setup::new(&host, CacheKind::Host, &format!("  - repository: {MANY}\n"));
    (host, setup)
}

fn ask(setup: &Setup, args: &[&str]) -> Run {
    let environment = setup.environment();
    let mut environment: Vec<(&str, &str)> = environment
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let xdg = setup.path().join("xdg");
    std::fs::create_dir_all(&xdg).expect("a directory");
    let xdg = xdg.to_string_lossy().into_owned();
    environment.push(("XDG_CONFIG_HOME", &xdg));
    environment.push(("APPDATA", &xdg));
    let run = run_in(setup.path(), args, &environment);
    assert_eq!(run.status, 0, "{args:?}: {}", run.stderr);
    run
}

fn json(setup: &Setup, args: &[&str]) -> Value {
    let mut all = args.to_vec();
    all.push("--json");
    ask(setup, &all).json()
}

/// A server answering each GET of a path with the file of that path under `root`, on a port
/// of its own. Its thread is never stopped: it listens until the test process exits.
fn serve(root: PathBuf) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let address = listener.local_addr().expect("an address");
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            answer(stream, &root);
        }
    });
    format!("{address}")
}

fn answer(mut stream: TcpStream, root: &Path) {
    let mut request = Vec::new();
    let mut byte = [0];
    while !request.ends_with(b"\r\n\r\n") && stream.read(&mut byte).is_ok_and(|read| read == 1) {
        request.push(byte[0]);
    }
    let request = String::from_utf8_lossy(&request);
    let path = request
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .trim_start_matches('/');
    // Only a file under the root is served: a path leaving it is not found. Each part must
    // be a plain name, so neither `..` nor a root nor a Windows drive prefix can lead out.
    let inside = !path.is_empty()
        && !path.contains('\\')
        && path.split('/').all(|part| !part.is_empty() && part != ".")
        && Path::new(path)
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)));
    let read = if inside {
        std::fs::read(root.join(path))
    } else {
        Err(std::io::ErrorKind::NotFound.into())
    };
    let reply = match read {
        Ok(body) => [
            format!(
                "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                body.len()
            )
            .into_bytes(),
            body,
        ]
        .concat(),
        Err(_) => b"HTTP/1.0 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec(),
    };
    let _ = stream.write_all(&reply);
}

/// A plain GET of `path` from `address`: its head and its body.
fn fetch(address: &str, path: &str) -> (String, String) {
    let mut stream = TcpStream::connect(address).expect("connected");
    write!(stream, "GET /{path} HTTP/1.0\r\nHost: {address}\r\n\r\n").expect("asked");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).expect("answered");
    let text = String::from_utf8(response).expect("UTF-8");
    let (head, body) = text.split_once("\r\n\r\n").expect("a head and a body");
    (head.to_owned(), body.to_owned())
}

/// A plain GET of `path` from `address`: its body, as JSON.
fn get(address: &str, path: &str) -> Value {
    let (head, body) = fetch(address, path);
    assert!(head.starts_with("HTTP/1.0 200"), "{path}: {head}");
    serde_json::from_str(&body).expect("JSON")
}

/// The files are read over the server only under the directory it serves, so a page the
/// export did not write is never answered from elsewhere on the host.
#[test]
fn the_server_answers_nothing_outside_the_export() {
    let dir = tempfile::tempdir().expect("a directory");
    let out = dir.path().join("out");
    std::fs::create_dir_all(&out).expect("a directory");
    std::fs::write(out.join("index.json"), "{}").expect("written");
    std::fs::write(dir.path().join("outside.json"), "{}").expect("written");
    let address = serve(out);
    assert_eq!(get(&address, "index.json"), json!({}));
    let outside = dir.path().join("outside.json");
    let outside = outside.to_string_lossy().replace('\\', "/");
    for path in [
        "../outside.json",
        "./index.json",
        "a//index.json",
        "..\\outside.json",
        "C:/Windows/win.ini",
        outside.trim_start_matches('/'),
    ] {
        let (head, _) = fetch(&address, path);
        assert!(head.starts_with("HTTP/1.0 404"), "{path}: {head}");
    }
}

fn steady(value: Value) -> Value {
    onebudgetspec_e2e::history::steady(value, false)
}

/// The row a reader of the files alone gives a budget over `since`..`until`, as `history
/// list` gives it: its state, its change's size and start, its latest value and its time.
fn read_row(row: &Value, budget: &Value, since: DateTime<Utc>, until: DateTime<Utc>) -> Value {
    let inside = |at: &Value| {
        let at: DateTime<Utc> = at.as_str().expect("a time").parse().expect("a time");
        since <= at && at <= until
    };
    let time = |at: &Value| {
        at.as_str()
            .expect("a time")
            .parse::<DateTime<Utc>>()
            .expect("a time")
    };
    let points: Vec<&Value> = budget["points"]
        .as_array()
        .expect("points")
        .iter()
        .collect();
    let newest_stretch = budget["stretches"].as_array().expect("stretches").len() - 1;
    let newest: Vec<&&Value> = points
        .iter()
        .filter(|point| point["stretch"] == json!(newest_stretch))
        .collect();
    let shown = newest
        .iter()
        .rev()
        .find(|point| inside(&point["measured_at"]))
        .or_else(|| {
            newest
                .iter()
                .rev()
                .find(|point| time(&point["measured_at"]) <= until)
        })
        .or_else(|| newest.last());
    let from = time(&budget["stretches"][newest_stretch]["from"]);
    let regressions: Vec<&Value> = budget["regressions"]
        .as_array()
        .expect("regressions")
        .iter()
        .filter(|regression| time(&regression["opened_at"]) >= from)
        .collect();
    let last = regressions.last();
    let open = last.filter(|regression| regression["state"] == "open");
    let closed = last.filter(|regression| {
        (regression["state"] == "fixed" || regression["state"] == "accepted")
            && inside(&regression["closed_at"])
    });
    let found = row["changes"]
        .as_array()
        .expect("changes")
        .iter()
        .filter(|change| inside(&change["began_at"]))
        .max_by(|left, right| {
            left["noise_ratio"]
                .as_f64()
                .expect("a ratio")
                .total_cmp(&right["noise_ratio"].as_f64().expect("a ratio"))
        });
    let change = match (open, found) {
        (Some(open), _) => {
            json!({"noise_ratio": open["noise_ratio"], "began_at": open["opened_at"]})
        }
        (None, Some(found)) => {
            json!({"noise_ratio": found["noise_ratio"], "began_at": found["began_at"]})
        }
        (None, None) => Value::Null,
    };
    let worse = |amount: f64| {
        if row["direction"] == "min" {
            -amount
        } else {
            amount
        }
    };
    let state = match row["state"].as_str().expect("a state") {
        settled @ ("learning" | "unmeasured") => settled.to_owned(),
        _ if open.is_some() => "worse".into(),
        _ if closed.is_some() => closed.expect("closed")["state"]
            .as_str()
            .expect("a state")
            .into(),
        _ if found
            .is_some_and(|found| worse(found["amount"].as_f64().expect("an amount")) < 0.0) =>
        {
            "better".into()
        }
        _ => "normal".into(),
    };
    json!({
        "id": row["id"], "file": row["file"], "state": state, "change": change,
        "current": shown.map(|point| point["value"].clone()),
        "measured_at": shown.map(|point| point["measured_at"].clone()),
    })
}

/// What `history list` itself says of a row, as `read_row` reads it.
fn said(row: &Value) -> Value {
    let change = &row["change"];
    json!({
        "id": row["id"], "file": row["file"], "state": row["state"],
        "change": if change.is_object() {
            json!({"noise_ratio": change["noise_ratio"], "began_at": change["began_at"]})
        } else { Value::Null },
        "current": row.get("current").cloned(),
        "measured_at": row.get("measured_at").cloned(),
    })
}

/// An export of `many` told to hold three changes, served over HTTP.
struct Exported {
    history: Generated,
    _host: Host,
    setup: Setup,
    address: String,
    index: Value,
    fetched: Value,
}

impl Exported {
    fn new() -> Self {
        let history = many();
        let (host, setup) = setup(&history);
        let out = setup.path().join("export");
        let out_text = out.to_string_lossy().into_owned();
        let with_head = format!("{MANY}:pull/7:{DROPPING}");
        let without_head = format!("{MANY}:{ADDING}");
        let waiting = format!("{MANY}:pull/9:{WAITING}");
        let index = json(
            &setup,
            &[
                "history",
                "export",
                "--out",
                &out_text,
                "--change",
                &with_head,
                "--change",
                &without_head,
                "--change",
                &waiting,
            ],
        );
        let address = serve(out.clone());
        let fetched = get(&address, "index.json");
        validate("history-index", &fetched);
        assert_eq!(steady(fetched.clone()), steady(index.clone()));
        let _ = [
            "--since",
            index["window"]["since"].as_str().expect("a time"),
            "--until",
            index["window"]["until"].as_str().expect("a time"),
        ];

        Self {
            history,
            _host: host,
            setup,
            address,
            index,
            fetched,
        }
    }

    /// The whole analysed history, as the queries take it.
    fn window(&self) -> [&str; 4] {
        [
            "--since",
            self.index["window"]["since"].as_str().expect("a time"),
            "--until",
            self.index["window"]["until"].as_str().expect("a time"),
        ]
    }

    /// Every budget's file, by its key.
    fn budgets(&self) -> BTreeMap<String, Value> {
        self.fetched["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .map(|row| {
                let key = row["key"].as_str().expect("a key");
                (
                    key.to_owned(),
                    get(&self.address, &format!("budgets/{key}.json")),
                )
            })
            .collect()
    }
}

/// Every row, budget and shift read with plain GETs is the query's own answer, and every
/// change of a row carries its time and state.
#[test]
fn every_row_budget_and_shift_fetched_is_the_query_s_answer() {
    let exported = Exported::new();
    let (setup, address, fetched) = (&exported.setup, &exported.address, &exported.fetched);
    let window = exported.window();
    let list = json(
        setup,
        &[&["history", "list", "--limit", "1000"][..], &window].concat(),
    );
    let rows = fetched["rows"].as_array().expect("rows");
    assert!(rows.len() > 50);
    let stripped: Vec<Value> = rows
        .iter()
        .map(|row| {
            let mut row = row.clone();
            let object = row.as_object_mut().expect("a row");
            assert!(object.remove("key").is_some() && object.remove("changes").is_some());
            row
        })
        .collect();
    assert_eq!(json!(stripped), list["rows"]);
    for row in rows {
        let key = row["key"].as_str().expect("a key");
        let budget = get(address, &format!("budgets/{key}.json"));
        validate("history-budget", &budget);
        let asked = json(
            setup,
            &[
                &[
                    "history",
                    "budget",
                    row["id"].as_str().expect("an id"),
                    "--unit",
                    MANY,
                    "--file",
                ][..],
                &[row["file"].as_str().expect("a file")],
                &window,
            ]
            .concat(),
        );
        assert_eq!(budget, asked, "{key}");
        for change in row["changes"].as_array().expect("changes") {
            assert!(
                change["began_at"].is_string() && change["state"].is_string(),
                "{change}"
            );
        }
    }
    let shifts = get(address, "shifts.json");
    validate("history-shifts", &shifts);
    assert_eq!(
        shifts,
        json(setup, &[&["history", "shifts"][..], &window].concat())
    );
}

/// From the files alone a reader answers a one day, a 7 day and a 60 day window as
/// `history list` does.
#[test]
fn the_files_answer_any_window_inside_the_history_as_the_list_does() {
    let exported = Exported::new();
    let (history, setup) = (&exported.history, &exported.setup);
    let rows = exported.fetched["rows"].as_array().expect("rows");
    let budgets = exported.budgets();
    let end: DateTime<Utc> = history.commit(59).committed_at + Duration::hours(2);
    for days in [1, 7, 60] {
        let since = end - Duration::days(days);
        let (since_text, until_text) = (since.to_rfc3339(), end.to_rfc3339());
        let listed = json(
            setup,
            &[
                "history",
                "list",
                "--limit",
                "1000",
                "--since",
                &since_text,
                "--until",
                &until_text,
            ],
        );
        let expected: BTreeMap<String, Value> = listed["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .map(|row| (format!("{} {}", row["file"], row["id"]), said(row)))
            .collect();
        let read: BTreeMap<String, Value> = rows
            .iter()
            .map(|row| {
                let budget = &budgets[row["key"].as_str().expect("a key")];
                (
                    format!("{} {}", row["file"], row["id"]),
                    read_row(row, budget, since, end),
                )
            })
            .collect();
        assert_eq!(read, expected, "{days} days");
    }
}

/// A budget removed, renamed or moved is read from the export by its old file and id.
#[test]
fn a_budget_removed_renamed_or_moved_is_read_by_its_old_file_and_id() {
    let exported = Exported::new();
    let (setup, address, fetched) = (&exported.setup, &exported.address, &exported.fetched);
    let window = exported.window();
    let removed = fetched["removed"].as_array().expect("removed");
    let old: Vec<(String, String)> = removed
        .iter()
        .map(|removed| {
            (
                removed["file"].as_str().expect("a file").to_owned(),
                removed["id"].as_str().expect("an id").to_owned(),
            )
        })
        .collect();
    for (file, id) in [
        ("area-1/budgets.yaml", "budget-01"),
        ("area-2/budgets.yaml", "budget-02"),
        ("area-3/budgets.yaml", "budget-03"),
    ] {
        assert!(
            old.contains(&(file.to_owned(), id.to_owned())),
            "{file} {id}: {old:?}"
        );
    }
    for removed in removed {
        let budget = get(
            address,
            &format!("budgets/{}.json", removed["key"].as_str().expect("a key")),
        );
        assert!(budget["row"]["removed"].is_object(), "{budget}");
        let asked = json(
            setup,
            &[
                &[
                    "history",
                    "budget",
                    removed["id"].as_str().expect("an id"),
                    "--unit",
                    MANY,
                    "--file",
                ][..],
                &[removed["file"].as_str().expect("a file")],
                &window,
            ]
            .concat(),
        );
        assert_eq!(budget, asked);
    }
}

/// Each change the export was told to hold is the change's own answer with every row, the
/// one named without its head its branch's newest result; one with no result yet is written
/// pending; without the option there is none.
#[test]
fn each_change_it_holds_is_the_change_s_own_answer_with_every_row() {
    let exported = Exported::new();
    let (setup, address, fetched) = (&exported.setup, &exported.address, &exported.fetched);
    let exported = fetched["exported_changes"].as_array().expect("changes");
    assert_eq!(exported.len(), 3);
    for (entry, (reference, head)) in exported.iter().zip([
        ("pull/7", Some(DROPPING)),
        (ADDING, None),
        ("pull/9", Some(WAITING)),
    ]) {
        assert_eq!(entry["ref"], reference);
        assert_eq!(entry["head"].as_str(), head);
        let file = get(
            address,
            &format!("changes/{}.json", entry["key"].as_str().expect("a key")),
        );
        validate("history-change", &file);
        let mut args = vec![
            "history", "change", reference, "--unit", MANY, "--limit", "1000",
        ];
        if let Some(head) = head {
            args.extend(["--head", head]);
        }
        assert_eq!(file, json(setup, &args), "{reference}");
        let (judged, removed) = match reference {
            "pull/7" => (DROPPING, "budget-00"),
            ADDING => (ADDING_HEAD, "budget-10"),
            _ => {
                assert_eq!(file["state"], "pending", "{file}");
                assert_eq!(file["rows"], json!([]), "{file}");
                continue;
            }
        };
        assert_eq!(file["state"], "measured", "{reference}");
        assert_eq!(
            file["head"], judged,
            "{reference}: its newest result is judged"
        );
        assert!(
            file["rows"].as_array().map(Vec::len) > Some(50),
            "{reference}: rows past the first 50"
        );
        assert_eq!(
            file["totals"]["budgets"],
            file["rows"].as_array().map(Vec::len).expect("rows"),
            "{reference}: totals are the whole change's"
        );
        assert_eq!(
            file["totals"]["worse"], 1,
            "{reference}: {}",
            file["totals"]
        );
        assert_eq!(file["removed"][0]["id"], removed, "{}", file["removed"]);
        assert!(
            file["analysis"].is_object(),
            "{reference}: its judgement's settings"
        );
    }

    // A branch no saved result names is pending, and says so.
    let none = json(
        setup,
        &["history", "change", "feature/none", "--unit", MANY],
    );
    assert_eq!(none["state"], "pending", "{none}");
    assert_eq!(none["reason"], "no result of branch feature/none yet");

    // Without the option there is no such file, and the list is empty.
    let plain = setup.path().join("plain");
    let plain_text = plain.to_string_lossy().into_owned();
    let index = json(setup, &["history", "export", "--out", &plain_text]);
    assert_eq!(index["exported_changes"], json!([]));
    assert_eq!(
        std::fs::read_dir(plain.join("changes"))
            .expect("a folder")
            .count(),
        0
    );
}

/// Run `args` in the export's directory, whatever its status.
fn attempt(setup: &Setup, args: &[&str]) -> Run {
    let environment = setup.environment();
    let environment: Vec<(&str, &str)> = environment
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    run_in(setup.path(), args, &environment)
}

/// Asserts `text` holds a date and time as history text writes one.
fn dated(text: &str) {
    let at = regex::Regex::new(r"\b\d{4}-\d{2}-\d{2} \d{2}:\d{2} UTC\b").expect("a pattern");
    assert!(at.is_match(text), "{text}");
}

/// The text of `tree` and `shifts` leads with its totals and window and names each folder
/// and shift, its size in σ and its date.
#[test]
fn the_tree_and_shifts_read_as_text() {
    let exported = Exported::new();
    let setup = &exported.setup;
    let window = exported.window();

    let tree = ask(
        setup,
        &[&["history", "tree", "--unit", MANY][..], &window].concat(),
    )
    .stdout;
    let first = tree.lines().next().expect("a line");
    assert!(first.starts_with(&format!("{MANY} /: ")), "{tree}");
    assert!(
        first.contains(" worse") && first.contains(" budgets"),
        "{tree}"
    );
    dated(first);
    for folder in ["area-0/", "area-1/", "area-2/", "area-3/", "area-moved/"] {
        assert!(
            tree.lines()
                .any(|line| line.trim_start().starts_with(folder)),
            "{folder}: {tree}"
        );
    }

    let shifts = ask(
        setup,
        &[&["history", "shifts", "--unit", MANY][..], &window].concat(),
    )
    .stdout;
    let first = shifts.lines().next().expect("a line");
    assert!(first.starts_with("shifts: "), "{shifts}");
    dated(first);
    let budget = shifts
        .lines()
        .find(|line| line.contains("budget-05 ("))
        .unwrap_or_else(|| panic!("budget-05 shifted: {shifts}"));
    assert!(
        budget.contains(&format!("({MANY}, area-1/budgets.yaml)")),
        "{budget}"
    );
    assert!(
        budget.contains("σ shift at ") && budget.contains(" UTC"),
        "{budget}"
    );
    assert!(!shifts.contains("× noise"), "{shifts}");
}

/// The text of `change` and `export` leads with its result and names each row, removed
/// budget, next page and file count it answers with, every time dated.
#[test]
fn a_change_and_an_export_read_as_text() {
    let exported = Exported::new();
    let setup = &exported.setup;

    let change = ask(
        setup,
        &[
            "history", "change", "pull/7", "--unit", MANY, "--head", DROPPING, "--limit", "2",
        ],
    )
    .stdout;
    let first = change.lines().next().expect("a line");
    assert!(
        first.starts_with(&format!("change pull/7 of {MANY}: measured; 1 worse")),
        "{change}"
    );
    assert!(
        change.contains("budget-04"),
        "the worse row first: {change}"
    );
    assert!(
        change.contains("\nremoved  budget-00 (area-0/budgets.yaml): "),
        "{change}"
    );
    assert!(
        change.trim_end().ends_with("more rows: --cursor 2"),
        "{change}"
    );
    let pending = ask(
        setup,
        &["history", "change", "feature/none", "--unit", MANY],
    )
    .stdout;
    assert!(
        pending.starts_with(&format!("change feature/none of {MANY}: pending"))
            && pending.contains("  no result of branch feature/none yet"),
        "{pending}"
    );

    let out = setup.path().join("text-export");
    let out_text = out.to_string_lossy().into_owned();
    let change_text = format!("{MANY}:pull/7:{DROPPING}");
    let written = ask(
        setup,
        &[
            "history",
            "export",
            "--out",
            &out_text,
            "--change",
            &change_text,
        ],
    )
    .stdout;
    let files = exported.fetched["rows"].as_array().expect("rows").len()
        + exported.fetched["removed"]
            .as_array()
            .expect("removed")
            .len();
    let first = written.lines().next().expect("a line");
    assert!(
        first.starts_with("exported ") && first.contains(" worse"),
        "{written}"
    );
    assert!(
        first.contains(&format!(
            " to {out_text}: {files} budget files, 1 changes, written "
        )),
        "{written}"
    );
    dated(first);
}

/// A later export removes the `.json` files an earlier one left in `budgets` and `changes`,
/// and keeps what else is there; one that cannot write its directory says so, exits 3 and
/// writes nothing.
#[test]
fn an_export_replaces_what_an_earlier_one_left_and_names_a_directory_it_cannot_write() {
    let history = many();
    let (_host, setup) = setup(&history);
    let out = setup.path().join("again");
    let out_text = out.to_string_lossy().into_owned();
    let change = format!("{MANY}:pull/7:{DROPPING}");
    json(
        &setup,
        &["history", "export", "--out", &out_text, "--change", &change],
    );
    for stale in ["budgets/stale.json", "changes/stale.json"] {
        std::fs::write(out.join(stale), "{}").expect("written");
    }
    std::fs::write(out.join("changes/kept.txt"), "kept").expect("written");
    let index = json(&setup, &["history", "export", "--out", &out_text]);
    assert!(!out.join("budgets/stale.json").exists());
    assert!(!out.join("changes/stale.json").exists());
    assert_eq!(
        std::fs::read_to_string(out.join("changes/kept.txt")).expect("kept"),
        "kept"
    );
    assert_eq!(index["exported_changes"], json!([]));
    let left: Vec<_> = std::fs::read_dir(out.join("changes"))
        .expect("a folder")
        .map(|entry| entry.expect("an entry").file_name())
        .collect();
    assert_eq!(left, ["kept.txt"], "no earlier change's file stays");
    let budgets = std::fs::read_dir(out.join("budgets"))
        .expect("a folder")
        .count();
    assert_eq!(
        budgets,
        index["rows"].as_array().expect("rows").len()
            + index["removed"].as_array().expect("removed").len()
    );

    // A directory that is a file cannot be written.
    let blocked = setup.path().join("blocked");
    std::fs::write(&blocked, "a file").expect("written");
    let blocked_text = blocked.to_string_lossy().into_owned();
    let refused = attempt(
        &setup,
        &["history", "export", "--out", &blocked_text, "--json"],
    );
    assert_eq!(refused.status, 3, "{}", refused.stderr);
    assert!(refused.stdout.is_empty(), "{}", refused.stdout);
    assert!(refused.stderr.contains("blocked"), "{}", refused.stderr);
    assert_eq!(
        std::fs::read_to_string(&blocked).expect("untouched"),
        "a file"
    );
}

/// A limit of 0, a cursor that is no number and one past every row are refused with 2,
/// naming what to give instead, from `history list` and `history change` alike; so is a
/// window that would start after it ends, from every question over a window.
#[test]
fn a_page_no_question_gives_is_refused() {
    let history = many();
    let (_host, setup) = setup(&history);
    for verb in [
        vec!["history", "list"],
        vec![
            "history", "change", "pull/7", "--unit", MANY, "--head", DROPPING,
        ],
    ] {
        for (extra, says) in [
            (["--limit", "0"], "invalid value '0' for '--limit"),
            (
                ["--cursor", "next"],
                "\"next\" is not a cursor this question gave",
            ),
            (
                ["--cursor", "100000"],
                "\"100000\" is not a cursor this question gave",
            ),
        ] {
            let refused = attempt(&setup, &[&verb[..], &extra[..], &["--json"]].concat());
            assert_eq!(refused.status, 2, "{verb:?} {extra:?}: {}", refused.stderr);
            assert!(refused.stdout.is_empty(), "{}", refused.stdout);
            assert!(
                refused.stderr.contains(says),
                "{verb:?} {extra:?}: {}",
                refused.stderr
            );
        }
    }
    for verb in [
        vec!["history", "list"],
        vec!["history", "tree", "--unit", MANY],
        vec!["history", "budget", "budget-04", "--unit", MANY],
        vec!["history", "shifts"],
    ] {
        let window = ["--since", "2026-02-01", "--until", "2026-01-01", "--json"];
        let refused = attempt(&setup, &[&verb[..], &window[..]].concat());
        assert_eq!(refused.status, 2, "{verb:?}: {}", refused.stderr);
        assert!(refused.stdout.is_empty(), "{}", refused.stdout);
        assert!(
            refused
                .stderr
                .contains("give a start no later than its end"),
            "{verb:?}: {}",
            refused.stderr
        );
    }
}

/// The files the README says an export writes are the files it writes, by name or, for one
/// a key names, by folder.
#[test]
fn the_files_the_readme_names_are_the_files_written() {
    let readme =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../README.md"))
            .expect("the README")
            .replace("\r\n", "\n");
    let paragraph = readme
        .split("`history export --out DIR` writes ")
        .nth(1)
        .and_then(|rest| rest.split("\n\n").next())
        .expect("what an export writes");
    let named: std::collections::BTreeSet<String> = paragraph
        .split('`')
        .skip(1)
        .step_by(2)
        // A file's name, not the bare `.json` the paragraph also says.
        .filter(|word| word.len() > ".json".len() && word.to_ascii_lowercase().ends_with(".json"))
        .map(str::to_owned)
        .collect();
    let exported = Exported::new();
    let out = exported.setup.path().join("export");
    let mut written = std::collections::BTreeSet::new();
    for entry in std::fs::read_dir(&out).expect("the export") {
        let entry = entry.expect("an entry");
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().expect("a type").is_dir() {
            assert!(
                std::fs::read_dir(entry.path()).expect("a folder").count() > 0,
                "{name}"
            );
            written.insert(format!("{name}/<key>.json"));
        } else {
            written.insert(name);
        }
    }
    assert_eq!(named, written);
}

/// A change of a repository the export does not hold is written as `history change` gives
/// it: that repository's history fetched once, then read from the cache asking nothing, and
/// a result saved after it was first asked about found under `--refresh` alone.
#[test]
fn a_change_of_a_repository_not_exported_is_fetched_once_and_followed_under_refresh() {
    let history = many();
    let (host, setup) = setup(&history);
    let mut scenario = Scenario::new(41, 12);
    scenario.repository = OTHER.into();
    scenario.budgets = vec![BudgetScenario::new("other-seconds", 100.0, 2.0)];
    let other = scenario.generate();
    let own = Host::new();
    own.set_commits(&other.base.commits);
    save_history(&own, &other, 11);
    let save_pull = |head: &str, hours: i64| {
        let mut pull = other.runs.last().expect("a run").clone();
        pull.run.head_sha = head.into();
        pull.run.run_id = format!("pull-{hours}");
        own.save(
            RESULTS,
            &format!("results-other-{hours}"),
            "feature/other",
            head,
            saved_at(&other, 11) + Duration::hours(hours),
            &[(RUN_FILE, serde_json::to_vec(&pull).expect("JSON"))],
        );
    };
    save_pull(OTHER_HEAD, 1);
    host.serve(OTHER, &own);

    let out = setup.path().join("export");
    let out_text = out.to_string_lossy().into_owned();
    let saved = format!("{OTHER}:pull/3:{OTHER_HEAD}");
    let later = format!("{OTHER}:pull/4:{OTHER_LATER}");
    let export = |extra: &[&str]| {
        json(
            &setup,
            &[
                &[
                    "history", "export", "--out", &out_text, "--unit", MANY, "--change", &saved,
                    "--change", &later,
                ][..],
                extra,
            ]
            .concat(),
        )
    };
    let asked_of_other = || {
        host.requests()
            .iter()
            .filter(|request| request["repository"] == OTHER)
            .count()
    };
    let written = |index: &Value| -> Vec<(String, Value)> {
        index["exported_changes"]
            .as_array()
            .expect("changes")
            .iter()
            .map(|entry| {
                let key = entry["key"].as_str().expect("a key");
                let bytes = std::fs::read(out.join("changes").join(format!("{key}.json")))
                    .expect("its file");
                (
                    entry["ref"].as_str().expect("a reference").to_owned(),
                    serde_json::from_slice(&bytes).expect("JSON"),
                )
            })
            .collect()
    };

    let index = export(&[]);
    assert_eq!(
        index["units"].as_array().map(Vec::len),
        Some(1),
        "only {MANY}"
    );
    assert!(asked_of_other() > 0, "its history was fetched");
    let files = written(&index);
    assert_eq!(files.len(), 2);
    for ((reference, file), head) in files.iter().zip([OTHER_HEAD, OTHER_LATER]) {
        validate("history-change", file);
        let asked = json(
            &setup,
            &[
                "history", "change", reference, "--unit", OTHER, "--head", head, "--limit", "1000",
            ],
        );
        assert_eq!(*file, asked, "{reference}");
    }
    assert_eq!(files[0].1["state"], "measured", "{}", files[0].1);
    assert_eq!(files[0].1["unit"], OTHER);
    assert_eq!(files[1].1["state"], "pending", "{}", files[1].1);

    // Asked again, everything is read from the cache.
    let before = host.requests().len();
    export(&[]);
    assert_eq!(host.requests().len(), before, "{:?}", host.requests());

    // A result saved since is not looked for without `--refresh`, and is found with it.
    save_pull(OTHER_LATER, 2);
    let index = export(&[]);
    assert_eq!(host.requests().len(), before, "{:?}", host.requests());
    assert_eq!(written(&index)[1].1["state"], "pending");
    let index = export(&["--refresh"]);
    assert!(
        host.requests().len() > before,
        "its repository was looked at"
    );
    let files = written(&index);
    assert_eq!(files[1].1["state"], "measured", "{}", files[1].1);
    assert_eq!(files[1].1["head"], OTHER_LATER);
}

/// A change asked about by its branch alone is that branch's newest result, never a result
/// of the base branch, which `history change` answers pending; a blank reference, and any
/// change of a repository whose measurements are kept in a folder, are refused with 2.
#[test]
fn the_base_branch_names_no_change_and_a_folder_holds_none() {
    let history = many();
    let (host, setup) = setup(&history);
    let base = history.base.commits[0].sha.clone();
    let mut run = history.runs.last().expect("a run").clone();
    run.run.run_id = "on-base".into();
    host.save(
        RESULTS,
        "results-on-base",
        "main",
        &base,
        saved_at(&history, 59) + Duration::hours(5),
        &[(RUN_FILE, serde_json::to_vec(&run).expect("JSON"))],
    );
    let on_base = json(&setup, &["history", "change", "main", "--unit", MANY]);
    assert_eq!(on_base["state"], "pending", "{on_base}");
    assert_eq!(on_base["reason"], "no result of branch main yet");
    // The same result named by its head is found: only the branch lookup leaves it out.
    let by_head = json(
        &setup,
        &["history", "change", "main", "--unit", MANY, "--head", &base],
    );
    assert_eq!(by_head["state"], "measured", "{by_head}");

    let blank = attempt(
        &setup,
        &["history", "change", " ", "--unit", MANY, "--json"],
    );
    assert_eq!(blank.status, 2, "{}", blank.stderr);
    assert!(blank.stdout.is_empty(), "{}", blank.stdout);
    assert!(
        blank
            .stderr
            .contains("is named by its reference, and it was blank"),
        "{}",
        blank.stderr
    );

    let folder = Setup::new(
        &host,
        CacheKind::Host,
        &format!("  - repository: {MANY}\n    measurements: {{from: folder, path: runs}}\n"),
    );
    for question in [
        vec!["history", "change", "pull/7", "--unit", MANY, "--json"],
        vec![
            "history", "change", "pull/7", "--unit", MANY, "--head", DROPPING, "--json",
        ],
    ] {
        let refused = attempt(&folder, &question);
        assert_eq!(refused.status, 2, "{question:?}: {}", refused.stderr);
        assert!(refused.stdout.is_empty(), "{}", refused.stdout);
        assert!(
            refused.stderr.contains(&format!(
                "{MANY} keeps its measurements in a folder, which holds no change's result"
            )),
            "{}",
            refused.stderr
        );
    }
}

/// A repository whose budgets give an export every kind of change: one worse and later fixed
/// across three commits measured by nothing, with a link of each result's own; a slow
/// drift; one that is not commit related; and one steady.
const SUSPECTED: &str = "example.test/owner/suspected";

fn suspected() -> Generated {
    let mut scenario = Scenario::new(23, 60);
    scenario.repository = SUSPECTED.into();
    scenario.unmeasured = [33, 34, 35].into();
    let mut fixed = BudgetScenario::new("fixed-unmeasured", 100.0, 2.0);
    fixed.events.push(Event::Shift { at: 20, by: 10.0 });
    fixed.events.push(Event::Fix { at: 35 });
    fixed.link = true;
    let mut drifting = BudgetScenario::new("drifting", 100.0, 1.0);
    drifting.events.push(Event::Gradual {
        from: 10,
        commits: 30,
        by: 12.0,
    });
    let mut host_bound = BudgetScenario::new("host-bound", 100.0, 2.0);
    host_bound.commit_related = false;
    host_bound.events.push(Event::Shift { at: 40, by: 10.0 });
    let steady = BudgetScenario::new("steady", 50.0, 1.0);
    scenario.budgets = vec![fixed, drifting, host_bound, steady];
    scenario.generate()
}

/// Where the binary is asked: a working directory reading a host's history, and the
/// environment it runs with.
struct Asked {
    path: PathBuf,
    environment: Vec<(String, String)>,
}

impl Asked {
    fn of(setup: &Setup) -> Self {
        let xdg = setup.path().join("xdg");
        std::fs::create_dir_all(&xdg).expect("a directory");
        let xdg = xdg.to_string_lossy().into_owned();
        let mut environment = setup.environment();
        environment.push(("XDG_CONFIG_HOME".into(), xdg.clone()));
        environment.push(("APPDATA".into(), xdg));
        Self {
            path: setup.path().to_path_buf(),
            environment,
        }
    }

    fn json(&self, args: &[&str]) -> Value {
        let environment: Vec<(&str, &str)> = self
            .environment
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let mut all = args.to_vec();
        all.push("--json");
        let run = run_in(&self.path, &all, &environment);
        assert_eq!(run.status, 0, "{args:?}: {}", run.stderr);
        run.json()
    }

    /// The row `history list` gives budget `id` of `file` of `unit` over `since`..`until`.
    fn row(&self, unit: &str, file: &str, id: &str, since: &str, until: &str) -> Value {
        let listed = self.json(&[
            "history", "list", "--unit", unit, "--limit", "1000", "--since", since, "--until",
            until,
        ]);
        listed["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .find(|row| row["file"] == file && row["id"] == id)
            .unwrap_or_else(|| panic!("{unit} {file} {id}: no row"))
            .clone()
    }
}

/// What an export's checks met, so that each kind of change and point is seen checked.
#[derive(Debug, Default)]
struct Met {
    /// Changes whose suspects a row of `history list` showed.
    shown: usize,
    /// Changes behind an open regression, which every row shows instead.
    behind: usize,
    /// Of those, the ones no regression opened at, whose suspects no view states but for
    /// the commit `history shifts` gives a shift, each named as `unit file id began`.
    unstated: Vec<String>,
    older: usize,
    gradual: usize,
    unmeasured: usize,
    none_named: usize,
    placed: usize,
    unplaced: usize,
    own_links: usize,
}

/// Export the history `asked` reads, and hold each change's suspects to what the binary
/// says of that change, and each point's position and own link to what `history list` says
/// of it shown as the latest, `every_point` or one a budget.
fn exported_as_the_cli_says(asked: &Asked, every_point: bool) -> Met {
    let out = asked.path.join("held-export");
    let out_text = out.to_string_lossy().into_owned();
    let index = asked.json(&["history", "export", "--out", &out_text]);
    validate("history-index", &index);
    let (since, until) = (
        index["window"]["since"].as_str().expect("a time"),
        index["window"]["until"].as_str().expect("a time"),
    );
    let shifts = asked.json(&["history", "shifts", "--since", since, "--until", until]);
    let shifts = shifts["shifts"].as_array().expect("shifts");
    let mut met = Met::default();
    for row in index["rows"].as_array().expect("rows") {
        let (unit, file, id) = (
            row["unit"].as_str().expect("a unit"),
            row["file"].as_str().expect("a file"),
            row["id"].as_str().expect("an id"),
        );
        let key = row["key"].as_str().expect("a key");
        let budget: Value = serde_json::from_slice(
            &std::fs::read(out.join("budgets").join(format!("{key}.json"))).expect("its file"),
        )
        .expect("JSON");
        let changes = row["changes"].as_array().expect("changes");
        for (at, change) in changes.iter().enumerate() {
            let suspects = change
                .get("suspects")
                .unwrap_or_else(|| panic!("{id}: a change states its suspects: {change}"));
            met.older += usize::from(at + 1 < changes.len());
            // `history shifts` names when each change began, and its commit.
            let shift = shifts
                .iter()
                .find(|shift| {
                    shift["unit"] == unit
                        && shift["file"] == file
                        && shift["id"] == id
                        && shift["noise_ratio"] == change["noise_ratio"]
                        && shift["gradual"] == json!(change["kind"] == "gradual")
                })
                .unwrap_or_else(|| panic!("{id}: no shift for {change}"));
            let begins = shift["at"].as_str().expect("a time");
            let shown = asked.row(unit, file, id, begins, begins);
            let named = suspects["commits"].as_array().map(Vec::as_slice);
            assert_eq!(
                shift.get("commit"),
                named
                    .filter(|_| change["kind"] == "shift")
                    .and_then(<[Value]>::last),
                "{id}: the shift's commit is the change's last suspect"
            );
            let spanned = if change["kind"] == "gradual" {
                met.gradual += 1;
                gradual_as_the_cli_says(&budget, id, begins, suspects)
            } else {
                String::new()
            };
            let same = ["amount", "noise_ratio", "kind", "began_at"]
                .iter()
                .all(|member| shown["change"][member] == change[member]);
            if same {
                met.shown += 1;
                assert_eq!(
                    shown.get("suspects").unwrap_or(&Value::Null),
                    suspects,
                    "{id}: the change beginning {begins}"
                );
            } else {
                // A row shows its open regression whatever the window; the regression
                // `history budget` gives opening there names the same commits.
                met.behind += 1;
                assert_eq!(shown["regression"]["state"], "open", "{id}: {shown}");
                if let Some(opened) = budget["regressions"]
                    .as_array()
                    .expect("regressions")
                    .iter()
                    .find(|regression| regression["opened_at"] == begins)
                {
                    assert_eq!(&opened["suspects"], suspects, "{id}: opened {begins}");
                } else {
                    // No view states it: the row over its instant shows the regression that
                    // opened before it, and no regression opened at it. Only the shift's
                    // commit above is the binary's; the test names each such change.
                    let opened = shown["change"]["began_at"].as_str().expect("a time");
                    assert!(
                        opened < begins,
                        "{id}: the regression shown opened at {opened}"
                    );
                    // A gradual move's span is named too, so that a change of it fails.
                    met.unstated
                        .push(format!("{unit} {file} {id} {begins}{spanned}"));
                }
            }
            match named {
                None => met.none_named += 1,
                Some([]) => assert_eq!(change["kind"], "gradual", "{id}: {change}"),
                Some(commits) => {
                    assert_eq!(suspects["total"], json!(commits.len()), "{id}");
                    met.unmeasured += usize::from(commits.len() > 1);
                }
            }
        }
        points_as_the_cli_says(asked, &budget, (unit, file, id), every_point, &mut met);
    }
    met
}

/// A gradual move names no commit, whatever view states it: its suspects are none of
/// `total` 0 and a span from the commit at which `history shifts` says it began to a later
/// commit `history budget` measured it at. Gives the span as a no-view name ends.
fn gradual_as_the_cli_says(budget: &Value, id: &str, begins: &str, suspects: &Value) -> String {
    assert_eq!(
        suspects["commits"],
        json!([]),
        "{id} at {begins}: {suspects}"
    );
    assert_eq!(suspects["total"], json!(0), "{id} at {begins}: {suspects}");
    let span = &suspects["span"];
    assert_eq!(span["first"]["committed_at"], begins, "{id}: {span}");
    let measured = |end: &str| {
        budget["points"]
            .as_array()
            .expect("points")
            .iter()
            .any(|point| point["commit"] == span[end])
    };
    assert!(measured("first") && measured("last"), "{id}: {span}");
    let (first, last) = (
        span["first"]["committed_at"].as_str().expect("a time"),
        span["last"]["committed_at"].as_str().expect("a time"),
    );
    assert!(first < last, "{id}: {span}");
    format!(
        " from {} to {}",
        span["first"]["summary"].as_str().expect("a summary"),
        span["last"]["summary"].as_str().expect("a summary"),
    )
}

/// Each point of the newest stretch states the position `history list` gives it shown as a
/// row's latest, and its own link exactly when its result carried one; a point of an earlier
/// stretch states no position.
fn points_as_the_cli_says(
    asked: &Asked,
    budget: &Value,
    (unit, file, id): (&str, &str, &str),
    every_point: bool,
    met: &mut Met,
) {
    let newest = budget["stretches"].as_array().expect("stretches").len() - 1;
    let points = budget["points"].as_array().expect("points");
    let mut times: BTreeMap<&str, usize> = BTreeMap::new();
    for point in points {
        *times
            .entry(point["measured_at"].as_str().expect("a time"))
            .or_default() += 1;
    }
    let mut asked_one = false;
    for point in points {
        match point.get("result_link") {
            Some(own) => {
                assert_eq!(own, &point["link"], "{id}: the link shown is its own");
                met.own_links += 1;
            }
            None => assert_eq!(point.get("link"), budget["row"].get("link"), "{id}"),
        }
        if point["stretch"] != json!(newest) {
            assert!(point.get("position").is_none(), "{id}: {point}");
            continue;
        }
        let at = point["measured_at"].as_str().expect("a time");
        if times[at] > 1 || (asked_one && !every_point) {
            continue;
        }
        asked_one = true;
        let shown = asked.row(unit, file, id, at, at);
        assert_eq!(
            (&shown["current"], &shown["measured_at"]),
            (&point["value"], &point["measured_at"]),
            "{id}: the row shows the point"
        );
        assert_eq!(shown.get("position"), point.get("position"), "{id} at {at}");
        assert_eq!(shown.get("result_link"), point.get("result_link"), "{id}");
        if point.get("position").is_some() {
            met.placed += 1;
        } else {
            met.unplaced += 1;
        }
    }
}

/// Over the fixture host every layer asks, the library's own hard cases and a history of
/// every kind of change, each exported change's suspects are what the binary says of that
/// change: the row of `history list` over the instant it began, the commit of `history
/// shifts`, and behind an open regression the commits `history budget` gives it; older
/// changes, gradual moves naming none, commits measured by nothing and a budget that is not
/// commit related among them. Each point's position and own link is the row's showing it.
#[test]
fn every_exported_change_names_the_suspects_the_cli_gives_it() {
    let fixture = onebudgetspec_e2e::history::FixtureReader::new();
    let met = exported_as_the_cli_says(
        &Asked {
            path: fixture.path().to_path_buf(),
            environment: fixture.environment(),
        },
        true,
    );
    assert_eq!(met.unstated, Vec::<String>::new());
    assert!(
        met.shown >= 4 && met.behind >= 5 && met.older >= 1 && met.gradual >= 1 && met.placed > 300,
        "{met:?}"
    );

    let judged = onebudgetspec_e2e::history::judged_history();
    let host = Host::new();
    host.set_commits(&judged.base.commits);
    save_history(
        &host,
        &judged,
        onebudgetspec_e2e::history::JUDGED_COMMITS - 1,
    );
    let setup = Setup::new(
        &host,
        CacheKind::Host,
        &format!("  - repository: {}\n", onebudgetspec_e2e::history::JUDGED),
    );
    let met = exported_as_the_cli_says(&Asked::of(&setup), false);
    // The changes no view states, each behind a regression of its budget opened earlier:
    // the steps after `old`'s opened at commit 30, and a gradual move of `gradual`.
    let judged = |id: &str, began: &str| {
        let unit = onebudgetspec_e2e::history::JUDGED;
        format!("{unit} budgets.yaml {id} 2026-01-{began}")
    };
    assert_eq!(
        met.unstated,
        [
            ["03T12", "04T03", "04T18", "05T09", "06T00", "06T15"].as_slice(),
            &["07T06", "07T21", "08T12", "09T03", "09T18"],
        ]
        .concat()
        .iter()
        .map(|began| judged("old", &format!("{began}:00:00Z")))
        .chain([judged(
            "gradual",
            "08T23:00:00Z from commit 191 to commit 235"
        )])
        .collect::<Vec<_>>()
    );
    assert!(
        met.behind >= 1
            && met.older >= 10
            && met.gradual >= 1
            && met.none_named >= 1
            && met.unplaced >= 1,
        "{met:?}"
    );

    let history = suspected();
    let host = Host::new();
    host.set_commits(&history.base.commits);
    save_history(&host, &history, 59);
    let setup = Setup::new(
        &host,
        CacheKind::Host,
        &format!("  - repository: {SUSPECTED}\n"),
    );
    let met = exported_as_the_cli_says(&Asked::of(&setup), true);
    // The changes no view states: two steps of the drift behind a regression it opened earlier.
    assert_eq!(
        met.unstated,
        ["2026-01-01T22:00:00Z", "2026-01-02T08:00:00Z"]
            .map(|began| format!("{SUSPECTED} budgets.yaml drifting {began}"))
    );
    assert!(
        met.shown >= 3
            && met.unmeasured >= 1
            && met.older >= 1
            && met.none_named >= 1
            && met.own_links > 40
            && met.placed > 100,
        "{met:?}"
    );
}
