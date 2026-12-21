//! History questions answered as text for a person. A change reads as its amount and its
//! relative change, a change under 1% to one decimal, and its size in standard deviations
//! with σ, the sign following the value under `max` and under `min`, and never `× noise`; a
//! budget that was 0 reads "From 0 to"; every value printed carries its date and time. A
//! regression whose steps only the repository's own settings found says so; each run left
//! out is named with why; compact files that left out links, older steps, limits and a
//! budget's whole earlier history give each repository's numbers in `notes`, and each budget
//! its own in `left_out`, in the document and in words, while a repository whose file left
//! nothing out gives no budget that member. A shift that settled under the smallest size is
//! a step of its budget and no shift. A budget that is not commit related names no suspect
//! and links no measurement to a commit, while the commit that changed its limit is named.

use std::fmt::Write as _;
use std::fs;

use onebudgetspec_core::Direction;
use onebudgetspec_core::history::{PACK_FILE, pack_append_shrinking_toward};
use onebudgetspec_core::testing::{BudgetScenario, Event, Generated, Scenario};
use onebudgetspec_e2e::history::{
    CacheKind, HISTORY, Host, JUDGED, Setup, judged_history, save_history, saved_at,
};
use regex::Regex;
use serde_json::Value;

use crate::common::{Run, run_in};

const TEXT: &str = "example.test/owner/texts";
/// Repositories whose compact file left out, in turn, results' links, older steps, and
/// whole earlier histories, each with the share of its whole size, in 40ths, it was held to.
const SHRUNK: [(&str, usize); 3] = [
    ("example.test/owner/shrunk-links", 10),
    ("example.test/owner/shrunk-steps", 2),
    ("example.test/owner/shrunk-whole", 1),
];
const SINCE: &str = "2026-01-01T00:00:00Z";
const UNTIL: &str = "2026-02-01T00:00:00Z";

fn ask(setup: &Setup, args: &[&str]) -> Run {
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
    let run = run_in(setup.path(), args, &environment);
    assert_eq!(run.status, 0, "{args:?}: {}", run.stderr);
    run
}

fn budget(id: &str, unit: &str, mean: f64, noise: f64) -> BudgetScenario {
    let mut budget = BudgetScenario::new(id, mean, noise);
    budget.unit = unit.into();
    budget
}

/// A repository whose budgets read each way a change is written.
fn texts() -> Generated {
    let mut scenario = Scenario::new(83, 60);
    scenario.repository = TEXT.into();
    let mut slower = budget("latency-ms", "ms", 200.0, 2.0);
    slower.events.push(Event::Shift { at: 40, by: 12.0 });
    let mut fps = budget("frame-rate", "fps", 60.0, 0.5);
    fps.direction = Direction::Min;
    fps.threshold = 30.0;
    fps.events.push(Event::Shift { at: 40, by: -10.0 });
    let mut bytes = budget("install-bytes", "bytes", 100_000.0, 10.0);
    bytes.events.push(Event::Shift { at: 40, by: 12.0 });
    let mut zero = budget("requests", "requests", 0.0, 0.0);
    zero.threshold = 10.0;
    zero.figures = (0..60).map(|at| if at < 40 { 0.0 } else { 3.0 }).collect();
    // Steady at 100, 105 three times from commit 20, then back near 101: a step whose size
    // settles under the smallest.
    let mut settles = budget("settles", "ms", 100.0, 1.0);
    let pattern = [-1.0, 1.0, 0.0, -1.0, 1.0, 0.5, -0.5, 0.0, 1.0, -1.0];
    settles.figures = (0..60)
        .map(|at| match at {
            0..20 => 100.0 + pattern[at % 10],
            20..23 => 105.0,
            _ => 101.0 + pattern[at % 10] * 0.1,
        })
        .collect();
    let mut free = budget("free-space", "gib", 500.0, 3.0);
    free.commit_related = false;
    free.events.push(Event::Shift { at: 40, by: 10.0 });
    free.events.push(Event::Limit {
        at: 50,
        threshold: 2000.0,
    });
    scenario.budgets = vec![slower, fps, bytes, zero, settles, free];
    scenario.generate()
}

/// Repository `repository`, whose compact file, saved at its newest commit, was held to
/// `fortieths` of its whole size.
fn shrunk(host: &Host, repository: &str, fortieths: usize) -> Generated {
    let mut scenario = Scenario::new(89, 260);
    scenario.repository = repository.into();
    scenario.budgets = (0..6)
        .map(|index| {
            let mut stepping = budget(&format!("stepping-{index}"), "ms", 400.0, 2.0);
            stepping.link = true;
            stepping.threshold = 1e9;
            for at in (10..250).step_by(10) {
                stepping.events.push(Event::Shift { at, by: 10.0 });
                stepping.events.push(Event::Limit {
                    at: at + 1,
                    threshold: 1e9 + f64::from(u32::try_from(at * 1000 + index).expect("small")),
                });
            }
            stepping
        })
        .collect();
    let history = scenario.generate();
    let mut oldest_first = history.base.commits.clone();
    oldest_first.reverse();
    let whole = pack_append_shrinking_toward(None, &history.runs, &oldest_first, usize::MAX)
        .expect("packed")
        .history;
    let size = serde_json::to_vec(&whole).expect("JSON").len();
    let shrunk =
        pack_append_shrinking_toward(None, &history.runs, &oldest_first, size * fortieths / 40)
            .expect("packed");
    let newest = history.commit(259).clone();
    host.save(
        HISTORY,
        "shrunk-259",
        &history.base.base_ref,
        &newest.sha,
        saved_at(&history, 259),
        &[(
            PACK_FILE,
            serde_json::to_vec(&shrunk.history).expect("JSON"),
        )],
    );
    history
}

/// A host serving the texts repository and each shrunk one, from hosts of their own kept
/// beside it, and a reader of all four.
fn setup() -> (Host, Vec<Host>, Setup) {
    let host = Host::new();
    let texts = texts();
    let text_host = Host::new();
    text_host.set_commits(&texts.base.commits);
    save_history(&text_host, &texts, 59);
    host.serve(TEXT, &text_host);
    let mut served = vec![text_host];
    let mut repositories = format!("  - repository: {TEXT}\n");
    for (repository, fortieths) in SHRUNK {
        let own = Host::new();
        let history = shrunk(&own, repository, fortieths);
        own.set_commits(&history.base.commits);
        host.serve(repository, &own);
        served.push(own);
        let _ = writeln!(repositories, "  - repository: {repository}");
    }
    let setup = Setup::new(&host, CacheKind::Host, &repositories);
    (host, served, setup)
}

/// Every line of `text` naming a figure with a unit names its date and time.
fn every_value_is_dated(text: &str) {
    let dated = Regex::new(r"\d{4}-\d{2}-\d{2} \d{2}:\d{2} UTC").expect("a pattern");
    for line in text.lines() {
        let names_value = line.trim_start().starts_with(char::is_numeric)
            || line.contains(" since ")
            || line.contains(" worse")
            || line.contains(" better");
        if names_value && !line.contains("expected") && !line.contains("max ") {
            assert!(dated.is_match(line), "undated: {line}");
        }
    }
    assert!(!text.contains("× noise"), "{text}");
}

#[test]
fn a_change_reads_as_its_amount_relative_change_and_size_in_sigma() {
    let (_host, _served, setup) = setup();
    let list = ask(
        &setup,
        &[
            "history", "list", "--unit", TEXT, "--since", SINCE, "--until", UNTIL,
        ],
    )
    .stdout;
    let line = |id: &str| -> String {
        let at = list
            .find(&format!(" {id} ("))
            .unwrap_or_else(|| panic!("{id}: {list}"));
        list[at..].lines().nth(1).expect("its change").to_owned()
    };
    let sized = Regex::new(r"^\s+([+-][0-9.,]+) (\S+) \(([+-][0-9.]+)%\) (worse|better), (\d+(\.\d)?|[\d,]+)σ since \d{4}-")
        .expect("a pattern");
    let latency = line("latency-ms");
    let found = sized
        .captures(&latency)
        .unwrap_or_else(|| panic!("{latency}"));
    assert!(
        found[1].starts_with('+') && &found[4] == "worse",
        "{latency}"
    );
    let fps = line("frame-rate");
    let found = sized.captures(&fps).unwrap_or_else(|| panic!("{fps}"));
    assert!(
        found[1].starts_with('-') && found[3].starts_with('-') && &found[4] == "worse",
        "{fps}"
    );
    // A change under 1% is substantial only under a lower noise floor than the default.
    let fine = ask(
        &setup,
        &[
            "history",
            "list",
            "--unit",
            TEXT,
            "--since",
            SINCE,
            "--until",
            UNTIL,
            "--set",
            "analysis.noise_floor_percent=0.01",
        ],
    )
    .stdout;
    let at = fine
        .find(" install-bytes (")
        .unwrap_or_else(|| panic!("{fine}"));
    let bytes = fine[at..].lines().nth(1).expect("its change").to_owned();
    let found = sized.captures(&bytes).unwrap_or_else(|| panic!("{bytes}"));
    assert!(
        found[3].trim_start_matches(['+', '-']).starts_with("0.")
            && found[3].split('.').nth(1).map(str::len) == Some(1),
        "under 1% to one decimal: {bytes}"
    );
    let zero = line("requests");
    assert!(
        zero.trim_start().starts_with("From 0 to 3 requests worse"),
        "{zero}"
    );
    every_value_is_dated(&list);
}

#[test]
fn a_settled_shift_is_a_step_and_no_shift() {
    let (_host, _served, setup) = setup();
    // A settled shift is a step of its budget and no shift.
    let shifts = ask(
        &setup,
        &[
            "history", "shifts", "--unit", TEXT, "--since", SINCE, "--until", UNTIL, "--json",
        ],
    )
    .json();
    assert!(
        shifts["shifts"]
            .as_array()
            .expect("shifts")
            .iter()
            .all(|shift| shift["id"] != "settles"),
        "{shifts}"
    );
    let settles = ask(
        &setup,
        &[
            "history", "budget", "settles", "--unit", TEXT, "--since", SINCE, "--until", UNTIL,
            "--json",
        ],
    )
    .json();
    assert_eq!(
        settles["steps"].as_array().map(Vec::len),
        Some(2),
        "{}",
        settles["steps"]
    );
}

#[test]
fn a_budget_not_commit_related_names_no_suspect_and_still_names_who_changed_its_limit() {
    let (_host, _served, setup) = setup();
    // Not commit related: no suspect, no commit beside a measurement, its limit's commit named.
    let free = ask(
        &setup,
        &[
            "history",
            "budget",
            "free-space",
            "--unit",
            TEXT,
            "--since",
            SINCE,
            "--until",
            UNTIL,
            "--json",
        ],
    )
    .json();
    assert!(free["row"]["suspects"].is_null());
    assert!(
        free["points"]
            .as_array()
            .expect("points")
            .iter()
            .all(|point| point.get("commit").is_none())
    );
    assert!(
        free["regressions"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|regression| regression["suspects"].is_null())
    );
    let loosened = free["limits"]
        .as_array()
        .expect("limits")
        .iter()
        .find(|limit| limit["from"].is_number())
        .expect("a loosening");
    assert!(
        loosened["commits"]["total"].as_u64() >= Some(1),
        "{loosened}"
    );
    let words = ask(
        &setup,
        &[
            "history",
            "budget",
            "free-space",
            "--unit",
            TEXT,
            "--since",
            SINCE,
            "--until",
            UNTIL,
        ],
    )
    .stdout;
    every_value_is_dated(&words);
    let sha = |text: &str| {
        Regex::new(r"\b[0-9a-f]{7}\b")
            .expect("a pattern")
            .find_iter(text)
            .any(|found| found.as_str().contains(|c: char| c.is_ascii_alphabetic()))
    };
    let (row, rest) = words
        .split_once("\nregressions:\n")
        .expect("its regressions");
    let (regressions, rest) = rest.split_once("\nmeasurements").expect("its measurements");
    let (measurements, rest) = rest.split_once("\nbaseline steps:\n").expect("its steps");
    let limits = rest.split_once("\nlimits:\n").expect("its limits").1;
    assert!(
        !sha(row) && !sha(measurements),
        "no row or measurement names a commit: {words}"
    );
    assert!(!words.contains("suspected:"), "{words}");
    // Its regression was accepted by the loosening, which the closing names.
    assert!(
        regressions.contains("accepted") && regressions.contains("closed by"),
        "{regressions}"
    );
    assert!(sha(limits), "the loosening names its commit: {limits}");
}

#[test]
fn what_a_compact_file_left_out_is_given_by_repository_and_by_budget() {
    let (_host, _served, setup) = setup();
    let window = ["--since", SINCE, "--until", UNTIL];
    let mut asked = vec!["history", "list", "--limit", "100"];
    asked.extend(window);
    let text = ask(&setup, &asked).stdout;
    every_value_is_dated(&text);
    asked.push("--json");
    let list = ask(&setup, &asked).json();
    let notes: Vec<&str> = list["notes"]
        .as_array()
        .expect("notes")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        !notes.iter().any(|note| note.starts_with(TEXT)),
        "{notes:?}"
    );
    let counted = Regex::new(r"\b[1-9][0-9]* ").expect("a pattern");
    let mut kinds = [false; 4];
    let left_out_kinds = ["the links of", "older step", "the whole earlier history of"];
    for ((repository, _), kind) in SHRUNK.iter().zip(left_out_kinds) {
        let note = notes
            .iter()
            .find(|note| note.starts_with(repository))
            .unwrap_or_else(|| panic!("{repository}: {notes:?}"));
        assert!(
            note.contains(kind) && counted.is_match(note),
            "{kind}: {note}"
        );
        assert!(text.contains(note), "the notes are printed: {note}");
        for index in 0..6 {
            let id = format!("stepping-{index}");
            let mut question = vec!["history", "budget", &id, "--unit", repository];
            question.extend(window);
            let words = ask(&setup, &question).stdout;
            question.push("--json");
            let budget = ask(&setup, &question).json();
            let left = &budget["left_out"];
            assert!(left.is_object(), "{repository} {id}: {budget}");
            kinds[0] |= left["links"].as_u64() > Some(0);
            kinds[1] |= left["steps"].as_u64() > Some(0);
            kinds[2] |= left["limits"].as_u64() > Some(0);
            kinds[3] |= left["history"] == true;
            let said = format!(
                "left out for size by its compact history: {} older steps, {} changes of limit",
                left["steps"], left["limits"]
            );
            assert!(words.contains(&said), "{said}: {words}");
            let links = format!("the links of {} results of its repository", left["links"]);
            assert!(words.contains(&links), "{links}: {words}");
        }
    }
    assert_eq!(
        kinds, [true; 4],
        "links, older steps, limits and whole histories"
    );
    let mut question = vec!["history", "budget", "latency-ms", "--unit", TEXT, "--json"];
    question.extend(window);
    let untouched = ask(&setup, &question).json();
    assert!(
        untouched.get("left_out").is_none(),
        "nothing left out, no member: {untouched}"
    );
}

#[test]
fn a_regression_whose_steps_only_its_own_settings_found_says_so() {
    let history = judged_history();
    let host = Host::new();
    host.set_commits(&history.base.commits);
    save_history(&host, &history, history.base.commits.len() - 1);
    let setup = Setup::new(
        &host,
        CacheKind::Host,
        &format!("  - repository: {JUDGED}\n"),
    );
    let args = [
        "history",
        "list",
        "--since",
        SINCE,
        "--until",
        UNTIL,
        "--limit",
        "100",
        "--set",
        "analysis.min_noise_ratio=4",
    ];
    let mut json_args = args.to_vec();
    json_args.push("--json");
    let list = ask(&setup, &json_args).json();
    let marked: Vec<&Value> = list["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .filter(|row| row["regression"]["saved_steps"] == true)
        .collect();
    assert!(
        !marked.is_empty(),
        "a regression opened before the oldest run held: {list}"
    );
    let text = ask(&setup, &args).stdout;
    for row in marked {
        let id = row["id"].as_str().expect("an id");
        let at = text.find(&format!(" {id} (")).expect("its row");
        let block: String = text[at..].lines().take(5).collect::<Vec<_>>().join("\n");
        assert!(
            block.contains("its steps were found under the repository's own settings"),
            "{block}"
        );
    }
    every_value_is_dated(&text);
}
