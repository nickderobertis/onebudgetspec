//! The built binary judges as the library does. The histories the library's own tests
//! judge are served as CI entries and read through `history list`, `tree`, `budget`,
//! `shifts` and `change`: a sudden and a gradual regression, one fixed, one accepted and one
//! open since before the newest 200 runs with 12 worsening steps after it; budgets that
//! changed their unit, command, limit and timeout; one removed, one renamed and one moved;
//! one that is not commit related; figures whose statistics are not finite; a regression
//! past any percentage; and unsound runs. Every command answers alike on a host holding
//! every entry, after the derived file is deleted, on a fresh host given only the newest
//! compact file, and from a folder; and as `history::analyse` judges the same runs, under the
//! repository's own settings and with each one changed by a reader. A change's row has the
//! `position` the list gives, positive when worse in either direction; a budget worse from
//! the commit a change landed as and then removed reads as removed, worse in no answer.

use std::fs;
use std::path::Path;

use chrono::{DateTime, Utc};
use onebudgetspec_core::Direction;
use onebudgetspec_core::history::{self, AnalysisSettings, BudgetState, RUN_FILE, Window};
use onebudgetspec_core::testing::{BudgetScenario, Event, Generated, Invalid, Scenario};
use onebudgetspec_e2e::history::{
    CacheKind, Host, JUDGED, JUDGED_COMMITS, RESULTS, Setup, judged_history, save_history, saved_at,
};
use serde_json::{Value, json};

use crate::common::{Run, run_in, validate};

const SINCE: &str = "2026-01-01T00:00:00Z";
const UNTIL: &str = "2026-02-01T00:00:00Z";

/// The ids of the budgets `judged_history` holds, each asked about in `budgets.yaml`.
const BUDGETS: [&str; 15] = [
    "sudden",
    "gradual",
    "fixed",
    "accepted",
    "unit-changed",
    "command-changed",
    "limit-changed",
    "timeout-changed",
    "removed",
    "renamed",
    "moved",
    "not-commit-related",
    "old",
    "unbounded",
    "tiny",
];

fn window() -> Window {
    let at = |text: &str| text.parse::<DateTime<Utc>>().expect("a time");
    Window::new(at(SINCE), at(UNTIL))
}

fn ask<S: AsRef<str>>(setup: &Setup, args: &[S]) -> Run {
    let args: Vec<&str> = args.iter().map(AsRef::as_ref).collect();
    let environment = setup.environment();
    let mut environment: Vec<(&str, &str)> = environment
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let xdg = setup.path().join("xdg");
    fs::create_dir_all(&xdg).expect("a directory");
    let xdg = xdg.to_string_lossy().into_owned();
    environment.push(("XDG_CONFIG_HOME", &xdg));
    environment.push(("APPDATA", &xdg));
    let run = run_in(setup.path(), &args, &environment);
    assert_eq!(run.status, 0, "{args:?}: {}", run.stderr);
    run
}

/// Every answer about the judged repository: the list, the tree's root, each budget, the
/// shifts and, where the host holds its result, the change that landed as commit 230.
fn answers(setup: &Setup, extra: &[&str], change: bool) -> Value {
    let with = |verb: &[&str]| -> Vec<String> {
        verb.iter()
            .chain(&["--since", SINCE, "--until", UNTIL, "--json"])
            .chain(extra)
            .map(|arg| (*arg).to_owned())
            .collect()
    };
    let mut answers = serde_json::Map::new();
    let list = ask(setup, &with(&["history", "list", "--limit", "100"])).json();
    validate("history-list", &list);
    answers.insert("list".into(), steady(list));
    let tree = ask(setup, &with(&["history", "tree", "--unit", JUDGED])).json();
    validate("history-tree", &tree);
    answers.insert("tree".into(), tree);
    let shifts = ask(setup, &with(&["history", "shifts"])).json();
    validate("history-shifts", &shifts);
    answers.insert("shifts".into(), shifts);
    for id in BUDGETS {
        let budget = ask(
            setup,
            &with(&[
                "history",
                "budget",
                id,
                "--unit",
                JUDGED,
                "--file",
                "budgets.yaml",
            ]),
        )
        .json();
        validate("history-budget", &budget);
        answers.insert(id.into(), budget);
    }
    if change {
        let history = judged_history();
        let landed = history.commit(230).sha.clone();
        let mut args = vec!["history", "change", "landed", "--unit", JUDGED, "--commit"];
        args.push(&landed);
        args.extend(["--limit", "100", "--json"]);
        args.extend(extra);
        let change = ask(setup, &args).json();
        validate("history-change", &change);
        answers.insert("change".into(), change);
    }
    Value::Object(answers)
}

/// `value` without when it was asked or refreshed.
fn steady(value: Value) -> Value {
    onebudgetspec_e2e::history::steady(value, false)
}

/// The judged history on a CI host: a compact history at four commits, the newest one's,
/// and the landed change's own results entry.
fn ci_host(history: &Generated) -> Host {
    let host = Host::new();
    host.set_commits(&history.base.commits);
    for at in [99, 159, 219, JUDGED_COMMITS - 1] {
        save_history(&host, history, at);
    }
    let landed = history.run_at(230).expect("commit 230 was measured");
    host.save(
        RESULTS,
        "results-230",
        &history.base.base_ref,
        &history.commit(230).sha,
        saved_at(history, 230),
        &[(RUN_FILE, serde_json::to_vec(landed).expect("JSON"))],
    );
    host
}

fn repository() -> String {
    format!("  - repository: {JUDGED}\n")
}

/// What `history::analyse` gives of every run, as each row and budget's judgement.
fn library(history: &Generated, settings: &AnalysisSettings) -> Value {
    let judged = history::analyse(&history.base, &history.saved(), None, settings);
    let rows = history::overview(&judged, JUDGED, &window()).rows;
    json!(
        rows.iter()
            .map(|row| judgement(&serde_json::to_value(row).expect("JSON")))
            .collect::<Vec<_>>()
    )
}

/// What a row says of its budget's judgement: its state and reason, the change it shows,
/// and its regression's state, opening, size and suspects.
fn judgement(row: &Value) -> Value {
    let shas = |suspects: &Value| -> Value {
        json!(
            suspects["commits"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|commit| commit["sha"].clone())
                .collect::<Vec<_>>()
        )
    };
    let regression = &row["regression"];
    json!({
        "id": row["id"],
        "file": row["file"],
        "state": row["state"],
        "reason": row["reason"],
        "change": row["change"],
        "suspects": shas(&row["suspects"]),
        "regression": regression.is_object().then(|| json!({
            "state": regression["state"],
            "opened_at": regression["opened_at"],
            "gradual": regression["gradual"],
            "noise_ratio": regression["noise_ratio"],
            "amount": regression["amount"],
            "percent": regression["percent"],
            "suspects": shas(&regression["suspects"]),
            "closed_at": regression["closed_at"],
        })),
    })
}

fn judgements(list: &Value) -> Value {
    json!(
        list["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .map(judgement)
            .collect::<Vec<_>>()
    )
}

/// The repository's own settings: every run states `min_noise_ratio` 3.5.
fn own() -> AnalysisSettings {
    let mut settings = AnalysisSettings::default();
    settings.min_noise_ratio = 3.5;
    settings
}

fn row<'a>(list: &'a Value, id: &str) -> &'a Value {
    list["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|row| row["id"] == id)
        .unwrap_or_else(|| panic!("no row {id}"))
}

/// Each budget answers what the library's own tests state of it.
fn states_what_the_library_s_tests_state(every: &Value, history: &Generated) {
    let list = &every["list"];
    for (id, state) in [
        ("sudden", "worse"),
        ("gradual", "worse"),
        ("fixed", "fixed"),
        ("accepted", "accepted"),
        ("old", "worse"),
        ("unbounded", "learning"),
        ("tiny", "worse"),
    ] {
        assert_eq!(row(list, id)["state"], state, "{id}: {}", row(list, id));
    }
    assert_eq!(row(list, "gradual")["regression"]["gradual"], true);
    assert!(
        row(list, "unbounded")["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("exceeds the largest finite number"))
    );
    assert!(row(list, "tiny")["regression"]["percent"].is_null());
    let old = &row(list, "old")["regression"];
    assert_eq!(
        old["suspects"]["commits"]
            .as_array()
            .and_then(|commits| commits.last())
            .map(|c| &c["sha"]),
        Some(&json!(history.commit(30).sha)),
        "older than 200 runs, still opened by commit 30: {old}"
    );
    let unrelated = row(list, "not-commit-related");
    assert!(unrelated["suspects"].is_null(), "{unrelated}");
    let unrelated = &every["not-commit-related"];
    assert!(
        unrelated["points"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|point| point.get("commit").is_none()),
        "no measurement names a commit"
    );
    assert!(
        unrelated["limits"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|limit| limit["from"].is_number()),
        "the commit that loosened its limit is still named: {}",
        unrelated["limits"]
    );
    for removed in ["removed", "renamed", "moved"] {
        assert!(
            every[removed]["row"]["removed"].is_object(),
            "{removed} is answered by its old file and id"
        );
        assert!(
            list["rows"]
                .as_array()
                .expect("rows")
                .iter()
                .all(|row| !(row["id"] == removed && row["file"] == "budgets.yaml")),
            "{removed} leaves every row"
        );
    }
    for changed in ["unit-changed", "command-changed"] {
        assert_eq!(
            every[changed]["stretches"].as_array().map(Vec::len),
            Some(2),
            "{changed} starts a new history"
        );
    }
    for kept in ["limit-changed", "timeout-changed"] {
        assert_eq!(
            every[kept]["stretches"].as_array().map(Vec::len),
            Some(1),
            "{kept} stays one history"
        );
    }
}

#[test]
fn every_way_of_holding_the_history_answers_as_the_library_judges() {
    let history = judged_history();
    let host = ci_host(&history);
    let setup = Setup::new(&host, CacheKind::Host, &repository());
    let every = answers(&setup, &[], true);
    judged_as_the_library_judges(&every, &library(&history, &own()), "its own settings");

    states_what_the_library_s_tests_state(&every, &history);

    let values = setup.host_cache().join("layout-1").join("values");
    for entry in fs::read_dir(&values).expect("values").flatten() {
        if entry.file_name().to_string_lossy().contains("derived") {
            fs::remove_file(entry.path()).expect("removed");
        }
    }
    let asked = host.requests().len();
    assert_eq!(
        answers(&setup, &[], true),
        every,
        "rebuilt from what is held"
    );
    assert_eq!(host.requests().len(), asked, "and asking nothing");

    // On a fresh host given only the newest compact file.
    let fresh = Host::new();
    fresh.set_commits(&history.base.commits);
    save_history(&fresh, &history, JUDGED_COMMITS - 1);
    let landed = history.run_at(230).expect("measured");
    fresh.save(
        RESULTS,
        "results-230",
        &history.base.base_ref,
        &history.commit(230).sha,
        saved_at(&history, 230),
        &[(RUN_FILE, serde_json::to_vec(landed).expect("JSON"))],
    );
    let fresh_setup = Setup::new(&fresh, CacheKind::Host, &repository());
    assert_eq!(
        answers(&fresh_setup, &[], true),
        every,
        "the newest compact file alone"
    );
}

#[test]
fn a_folder_of_the_same_runs_answers_alike_and_names_each_unsound_run() {
    let history = judged_history();
    let ci = ci_host(&history);
    let ci_setup = Setup::new(&ci, CacheKind::Host, &repository());
    let every = answers(&ci_setup, &[], false);

    let host = Host::new();
    host.set_commits(&history.base.commits);
    let folder_setup = Setup::new(
        &host,
        CacheKind::Host,
        &format!("  - repository: {JUDGED}\n    measurements: {{from: folder, path: runs}}\n"),
    );
    let folder = folder_setup.path().join("runs");
    write_runs(&folder, &history);
    let from_folder = answers(&folder_setup, &[], false);
    // A folder holds its runs one by one: its list says the same of every budget, but for
    // a last bit of a figure the binary reads from each run's JSON.
    assert_alike(
        &judgements(&from_folder["list"]),
        &judgements(&every["list"]),
        "a folder judges as CI entries do",
    );

    // Unsound runs are left out alone, each named with why.
    for (kind, at) in [
        (Invalid::ContradictedVerdict, 100),
        (Invalid::Unparseable, 101),
    ] {
        fs::write(
            folder.join(format!("unsound-{at}.json")),
            history.invalid(kind, at),
        )
        .expect("written");
    }
    let list = ask(
        &folder_setup,
        &[
            "history", "list", "--since", SINCE, "--until", UNTIL, "--limit", "100", "--json",
        ],
    )
    .json();
    let notes: Vec<&str> = list["notes"]
        .as_array()
        .expect("notes")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for name in ["unsound-100.json", "unsound-101.json"] {
        assert!(
            notes
                .iter()
                .any(|note| note.contains(name) && note.contains(": ")),
            "{name} is named with why: {notes:?}"
        );
    }
    assert_alike(
        &judgements(&list),
        &judgements(&every["list"]),
        "the sound runs judge as before",
    );
}

/// Whether `left` and `right` say the same, each figure to within a last bit of how a
/// decimal is read, everything else exactly.
fn alike(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(left), Value::Number(right)) => {
            let (left, right) = (
                left.as_f64().unwrap_or(f64::NAN),
                right.as_f64().unwrap_or(f64::NAN),
            );
            (left - right).abs() <= 1e-12 * left.abs().max(right.abs()).max(1.0)
        }
        (Value::Array(left), Value::Array(right)) => {
            left.len() == right.len() && left.iter().zip(right).all(|(l, r)| alike(l, r))
        }
        (Value::Object(left), Value::Object(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .all(|(key, l)| right.get(key).is_some_and(|r| alike(l, r)))
        }
        _ => left == right,
    }
}

fn assert_alike(left: &Value, right: &Value, what: &str) {
    assert!(alike(left, right), "{what}:\n{left}\n{right}");
}

fn write_runs(folder: &Path, history: &Generated) {
    fs::create_dir_all(folder).expect("a folder");
    for (run, at) in history.runs.iter().zip(&history.measured) {
        fs::write(
            folder.join(format!("run-{at:04}.json")),
            serde_json::to_vec(run).expect("JSON"),
        )
        .expect("written");
    }
}

/// The list's rows are the library's `rows`, the tree's totals count them by state, and
/// each budget's own row is the library's row of it. Each is asked about by its id in
/// `budgets.yaml`, so the one removed, the one renamed and the one moved answer as what they
/// were, which is no row the library holds now.
fn judged_as_the_library_judges(answers: &Value, rows: &Value, what: &str) {
    assert_eq!(judgements(&answers["list"]), *rows, "{what}: the list");
    let rows = rows.as_array().expect("rows");
    let totals = &answers["tree"]["totals"];
    assert_eq!(totals["budgets"], json!(rows.len()), "{what}: the tree");
    for state in BudgetState::ALL.map(BudgetState::name) {
        let counted = rows.iter().filter(|row| row["state"] == state).count();
        assert_eq!(totals[state], json!(counted), "{what}: the tree's {state}");
    }
    let mut compared = Vec::new();
    for row in rows {
        let id = row["id"].as_str().expect("an id");
        let asked = answers.get(id).map(|budget| judgement(&budget["row"]));
        if let Some(asked) = asked.filter(|asked| asked["file"] == row["file"]) {
            assert_eq!(asked, *row, "{what}: budget {id}");
            compared.push(id);
        }
    }
    let unmatched: Vec<&str> = BUDGETS
        .into_iter()
        .filter(|id| !compared.contains(id))
        .collect();
    assert_eq!(unmatched, ["removed", "renamed", "moved"], "{what}");
}

/// A setting a reader gives, changing the settings the library judges with as it does.
type Setting = fn(&mut AnalysisSettings);

#[test]
fn a_reader_s_setting_judges_the_list_tree_and_each_budget_as_the_library_does_with_it() {
    let history = judged_history();
    let host = ci_host(&history);
    let setup = Setup::new(&host, CacheKind::Host, &repository());
    let own_answers = answers(&setup, &[], false);
    let cases: [(&str, Setting); 5] = [
        ("analysis.min_noise_ratio=6", |s| s.min_noise_ratio = 6.0),
        ("analysis.confidence=0.9", |s| s.confidence = 0.9),
        ("analysis.min_measurements=8", |s| s.min_measurements = 8),
        ("analysis.min_measurements_after=5", |s| {
            s.min_measurements_after = 5;
        }),
        ("analysis.noise_floor_percent=4", |s| {
            s.noise_floor_percent = 4.0;
        }),
    ];
    // Each key a repository's `analysis` holds is changed once.
    let keys: Vec<&str> = cases
        .iter()
        .map(|(set, _)| set.split('=').next().expect("a key"))
        .collect();
    let analysis = own_answers["list"]["units"][0]["analysis"]
        .as_object()
        .expect("analysis");
    let held: Vec<String> = analysis
        .keys()
        .map(|key| format!("analysis.{key}"))
        .collect();
    let mut sorted = keys.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, held, "a case for every key");
    for (set, change) in cases {
        let asked = host.requests().len();
        let changed = answers(&setup, &["--set", set], false);
        assert_eq!(
            host.requests().len(),
            asked,
            "{set}: recomputed, nothing fetched"
        );
        let mut settings = own();
        change(&mut settings);
        judged_as_the_library_judges(&changed, &library(&history, &settings), set);
        let key = set
            .split('=')
            .next()
            .and_then(|path| path.split('.').nth(1))
            .expect("a key");
        assert_eq!(
            changed["list"]["units"][0]["analysis"][key]["layer"], "flag",
            "{set}"
        );
        if set.starts_with("analysis.min_noise_ratio") {
            assert_ne!(
                changed["list"], own_answers["list"],
                "{set} moves an answer"
            );
        }
    }
    assert_eq!(
        own_answers["list"]["units"][0]["analysis"]["min_noise_ratio"],
        json!({"value": 3.5, "layer": "project", "name": format!("run {}", history.runs.last().expect("a run").run.run_id)}),
    );
}

/// `budgets` over 60 commits of `JUDGED`, saved as its compact history on a host that also
/// holds commit `at`'s results as those of the change `pull/1`, of head `HEAD`.
fn changed_at(at: usize, budgets: Vec<BudgetScenario>) -> (Generated, Host, Setup) {
    let mut scenario = Scenario::new(37, 60);
    scenario.repository = JUDGED.into();
    scenario.budgets = budgets;
    let history = scenario.generate();
    let host = Host::new();
    host.set_commits(&history.base.commits);
    save_history(&host, &history, 59);
    let mut run = history.run_at(at).expect("measured").clone();
    run.run.head_sha = HEAD.into();
    host.save(
        RESULTS,
        "results-pull-1",
        "pull/1",
        HEAD,
        saved_at(&history, at),
        &[(RUN_FILE, serde_json::to_vec(&run).expect("JSON"))],
    );
    let setup = Setup::new(&host, CacheKind::Host, &repository());
    (history, host, setup)
}

const HEAD: &str = "1111111111111111111111111111111111111111";

fn ask_json(setup: &Setup, root: &str, args: &[&str]) -> Value {
    let mut args = args.to_vec();
    args.push("--json");
    let answer = ask(setup, &args).json();
    validate(root, &answer);
    answer
}

#[test]
fn a_change_s_position_is_the_list_s_positive_when_worse_in_either_direction() {
    let ending = |id: &str, direction: Direction, newest: f64| {
        let mut budget = BudgetScenario::new(id, 100.0, 1.0);
        budget.direction = direction;
        budget.threshold = match direction {
            Direction::Max => 140.0,
            Direction::Min => 60.0,
        };
        budget.figures = [99.0, 101.0, 100.0].repeat(20);
        budget.figures[59] = newest;
        budget
    };
    let (_, _host, setup) = changed_at(
        59,
        vec![
            ending("lower-worse", Direction::Max, 130.0),
            ending("lower-better", Direction::Max, 70.0),
            ending("higher-worse", Direction::Min, 70.0),
            ending("higher-better", Direction::Min, 130.0),
        ],
    );
    let list = ask_json(
        &setup,
        "history-list",
        &["history", "list", "--since", SINCE, "--until", UNTIL],
    );
    let change = ask_json(
        &setup,
        "history-change",
        &[
            "history", "change", "pull/1", "--unit", JUDGED, "--head", HEAD,
        ],
    );
    for (id, state) in [
        ("lower-worse", "worse"),
        ("lower-better", "better"),
        ("higher-worse", "worse"),
        ("higher-better", "better"),
    ] {
        let (changed, listed) = (row(&change, id), row(&list, id));
        assert_eq!(changed["state"], state, "{changed}");
        let position = changed["position"].as_f64().expect("a position");
        assert_eq!(position > 0.0, state == "worse", "{id}: {position}");
        assert_eq!(changed["current"], listed["current"], "{id}");
        assert_eq!(changed["position"], listed["position"], "{id}");
    }
}

#[test]
fn a_budget_worse_from_a_landed_commit_and_then_removed_reads_removed_in_every_answer() {
    let worse = |id: &str| {
        let mut budget = BudgetScenario::new(id, 100.0, 2.0);
        budget.events.push(Event::Shift { at: 30, by: 10.0 });
        budget
    };
    let mut gone = worse("gone");
    gone.events.push(Event::Remove { at: 50 });
    let (history, _host, setup) = changed_at(30, vec![gone, worse("kept")]);
    let removed_at = json!(history.commit(50).committed_at);
    let open = |row: &Value| row["regression"]["state"] == "open";

    let landed = &history.commit(30).sha;
    let change = ask_json(
        &setup,
        "history-change",
        &[
            "history", "change", "pull/1", "--unit", JUDGED, "--head", HEAD, "--commit", landed,
        ],
    );
    let gone = row(&change, "gone");
    assert_eq!(gone["state"], "normal", "{gone}");
    assert_eq!(gone["removed"]["at"], removed_at);
    assert!(!open(gone), "{gone}");
    assert_eq!(row(&change, "kept")["state"], "worse");
    assert!(open(row(&change, "kept")));
    assert_eq!(change["totals"]["worse"], 1);

    let window = ["--since", SINCE, "--until", UNTIL];
    let budget = |id: &str| {
        let mut args = vec!["history", "budget", id, "--unit", JUDGED];
        args.extend(window);
        ask_json(&setup, "history-budget", &args)
    };
    let gone = budget("gone");
    assert_eq!(gone["row"]["state"], "normal", "{}", gone["row"]);
    assert_eq!(gone["row"]["removed"]["at"], removed_at);
    assert!(!open(&gone["row"]), "{}", gone["row"]);
    assert_eq!(gone["regressions"], json!([]));
    let kept = budget("kept");
    assert_eq!(kept["row"]["state"], "worse");
    assert_eq!(kept["regressions"][0]["state"], "open");

    let mut args = vec!["history", "list"];
    args.extend(window);
    let list = ask_json(&setup, "history-list", &args);
    assert_eq!(list["totals"]["budgets"], 1, "{list}");
    assert_eq!(list["totals"]["worse"], 1);
    assert_eq!(row(&list, "kept")["state"], "worse");
    let mut args = vec!["history", "tree", "--unit", JUDGED];
    args.extend(window);
    assert_eq!(
        ask_json(&setup, "history-tree", &args)["totals"]["worse"],
        1
    );

    let mut args = vec!["history", "shifts"];
    args.extend(window);
    let shifts = ask_json(&setup, "history-shifts", &args);
    let states: Vec<(&Value, &Value)> = shifts["shifts"]
        .as_array()
        .expect("shifts")
        .iter()
        .map(|shift| (&shift["id"], &shift["state"]))
        .collect();
    assert!(
        states.contains(&(&json!("gone"), &json!("normal"))),
        "{states:?}"
    );
    assert!(
        states.contains(&(&json!("kept"), &json!("worse"))),
        "{states:?}"
    );
}
