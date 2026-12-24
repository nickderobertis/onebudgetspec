//! What the README and AGENTS.md restate of the binary is what the binary has: each verb's
//! synopsis names every flag its `--help` lists, the history questions and calls they name
//! are the ones `history --help` lists, the schema roots they name are the bundle's,
//! a row's states and the paging defaults are the ones `--help` gives, the artifacts and
//! files a repository provides are the ones the library reads, the folder example is
//! settings `config show` accepts, and the defaults the settings section states are the
//! library's.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use onebudgetspec_core::config;
use onebudgetspec_core::history::{
    DEFAULT_HISTORY_ARTIFACT, DEFAULT_RESULTS_ARTIFACT, PACK_FILE, ROLLING_ARTIFACT, ROLLING_FILE,
    RUN_FILE, Sort,
};
use serde_json::Value;

use crate::common::{history_verbs, run_in, validate};

fn document(name: &str) -> String {
    let text = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(name),
    )
    .unwrap_or_else(|error| panic!("{name}: {error}"));
    // Read as checked out on any platform.
    text.replace("\r\n", "\n")
}

/// `text` from the line starting `heading` to the next heading of its level or above.
fn section<'a>(text: &'a str, heading: &str) -> &'a str {
    let start = text
        .find(&format!("\n{heading}\n"))
        .unwrap_or_else(|| panic!("no section {heading}"));
    let level = heading.split(' ').next().expect("hashes").len();
    let body = &text[start + heading.len() + 2..];
    let end = body
        .match_indices("\n#")
        .find(|(at, _)| {
            let hashes = body[at + 1..].chars().take_while(|c| *c == '#').count();
            hashes <= level
        })
        .map_or(body.len(), |(at, _)| at);
    &body[..end]
}

fn flags(text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let bytes = text.as_bytes();
    let mut at = 0;
    while let Some(offset) = text[at..].find("--") {
        let start = at + offset;
        let mut end = start + 2;
        while end < bytes.len() && (bytes[end].is_ascii_lowercase() || bytes[end] == b'-') {
            end += 1;
        }
        let before = start.checked_sub(1).map(|before| bytes[before]);
        if end > start + 2 && !before.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'-') {
            found.insert(text[start..end].trim_end_matches('-').to_owned());
        }
        at = end.max(start + 2);
    }
    found
}

/// Each backticked word of `text` shaped as a schema root: lowercase words joined by `-`.
fn roots_named(text: &str) -> BTreeSet<String> {
    text.split('`')
        .skip(1)
        .step_by(2)
        .filter(|word| {
            word.contains('-')
                && word
                    .split('-')
                    .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_lowercase()))
        })
        .map(str::to_owned)
        .collect()
}

fn help(verb: &[&str]) -> String {
    let run = run_in(
        Path::new(env!("CARGO_MANIFEST_DIR")),
        [verb, &["--help"]].concat(),
        &[],
    );
    assert_eq!(run.status, 0, "{verb:?}: {}", run.stderr);
    run.stdout
}

/// Each option `--help` lists for `verb`, by its long name, with the line describing it.
fn help_options(verb: &[&str]) -> BTreeMap<String, String> {
    let text = help(verb);
    let lines: Vec<&str> = text.lines().map(str::trim_start).collect();
    lines
        .iter()
        .enumerate()
        .filter(|(_, line)| {
            line.starts_with("--") || (line.starts_with('-') && line.get(2..4) == Some(", "))
        })
        .flat_map(|(at, line)| {
            let described = lines.get(at + 1).copied().unwrap_or_default().to_owned();
            flags(line.split("  ").next().unwrap_or(line))
                .into_iter()
                .map(move |flag| (flag, described.clone()))
        })
        .collect()
}

/// Each verb's synopsis names exactly the flags its `--help` lists, less those every verb
/// takes, which the README states once beneath them.
#[test]
fn each_synopsis_names_every_flag_its_verb_takes() {
    let readme = document("README.md");
    let block = section(&readme, "## The command line");
    let synopses = block
        .split("```sh\n")
        .nth(1)
        .and_then(|rest| rest.split("```").next())
        .expect("the synopses");
    let mut by_verb: BTreeMap<Vec<String>, BTreeSet<String>> = BTreeMap::new();
    for line in synopses.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(words.first(), Some(&"onebudgetspec"), "{line}");
        let verb: Vec<String> = words[1..]
            .iter()
            .take_while(|word| word.chars().all(|c| c.is_ascii_lowercase()))
            .map(|word| (*word).to_owned())
            .collect();
        by_verb.entry(verb).or_default().extend(flags(line));
    }
    assert!(by_verb.len() >= 14, "{by_verb:?}");
    let options: BTreeMap<&Vec<String>, BTreeMap<String, String>> = by_verb
        .keys()
        .map(|verb| {
            let words: Vec<&str> = verb.iter().map(String::as_str).collect();
            (verb, help_options(&words))
        })
        .collect();
    // The flags every verb's `--help` lists, which the README states once beneath the
    // synopses rather than in each.
    let mut every = options
        .values()
        .map(|listed| listed.keys().cloned().collect());
    let first: BTreeSet<String> = every.next().expect("a verb");
    let stated_once = every.fold(first, |kept, listed: BTreeSet<String>| {
        kept.intersection(&listed).cloned().collect()
    });
    for (verb, stated) in &by_verb {
        let listed: BTreeSet<String> = options[verb]
            .keys()
            .filter(|flag| !stated_once.contains(*flag))
            .cloned()
            .collect();
        assert_eq!(stated, &listed, "onebudgetspec {}", verb.join(" "));
    }
    let prose = block.split("```").step_by(2).collect::<Vec<_>>().join("\n");
    let any_verb = options.values().next().expect("a verb");
    for flag in &stated_once {
        // clap adds `--help` to every verb itself, and says so by "Print help".
        if any_verb[flag].starts_with("Print help") {
            continue;
        }
        assert!(prose.contains(&format!("`{flag}")), "{flag} is stated once");
    }
}

/// The history roots the README and AGENTS.md name are the bundle's, and every history
/// answer is named in both.
#[test]
fn the_schema_roots_they_name_are_the_bundle_s() {
    let bundle = run_in(Path::new(env!("CARGO_MANIFEST_DIR")), ["schema"], &[]);
    assert_eq!(bundle.status, 0, "{}", bundle.stderr);
    let bundle: Value = serde_json::from_str(&bundle.stdout).expect("the bundle");
    let roots: BTreeSet<String> = bundle["roots"]
        .as_object()
        .expect("roots")
        .keys()
        .cloned()
        .collect();
    let history: BTreeSet<String> = roots
        .iter()
        .filter(|root| root.starts_with("history-"))
        .cloned()
        .collect();
    let readme = document("README.md");
    let printed = readme
        .split("`schema` prints the JSON Schema bundle")
        .nth(1)
        .and_then(|rest| rest.split("\n\n").next())
        .expect("what schema prints");
    let answers: BTreeSet<String> = history
        .iter()
        // The checkpoint CI saves, which no question answers with.
        .filter(|root| *root != "history-pack")
        .cloned()
        .collect();
    assert_eq!(roots_named(printed), answers, "the history's answers");
    let agents = document("AGENTS.md");
    let contract = section(&agents, "## The contract");
    let named = roots_named(contract);
    assert!(named.is_superset(&history), "{named:?}");
    for word in named.iter().filter(|word| word.starts_with("history-")) {
        assert!(
            roots.contains(word),
            "AGENTS.md names {word}, which is no root"
        );
    }
}

/// A row's states, the sort and the page size the README gives are the ones `--help` gives.
#[test]
fn the_states_and_paging_defaults_are_the_binary_s() {
    let readme = document("README.md");
    let asking = section(&readme, "### Asking the history")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let written = asking
        .as_str()
        .split("A row's state is the first of ")
        .nth(1)
        .and_then(|rest| rest.split(" that holds").next())
        .expect("the states");
    let stated: BTreeSet<String> = written
        .split('`')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect();
    let list = help(&["history", "list"]);
    let possible: BTreeSet<String> = list
        .split("[possible values: ")
        .nth(1)
        .and_then(|rest| rest.split(']').next())
        .expect("the states --state takes")
        .split(", ")
        .map(str::to_owned)
        .collect();
    assert_eq!(stated, possible);
    let limit = list
        .split("--limit <N>")
        .nth(1)
        .and_then(|rest| rest.split("[default: ").nth(1))
        .and_then(|rest| rest.split(']').next())
        .expect("the default limit");
    assert!(
        asking.contains(&format!("`--limit` (default {limit})")),
        "{limit}"
    );
    let sort = list
        .split("--sort <SORT>")
        .nth(1)
        .and_then(|rest| rest.split("[default: ").nth(1))
        .and_then(|rest| rest.split(']').next())
        .expect("the default sort");
    assert_eq!(sort, Sort::default().name());
    assert!(asking.contains("Rows are ranked by their change in standard deviations, largest first (`--sort name` for alphabetical)"));
    // Each verb that sorts offers every order, and its synopsis names each.
    let orders = Sort::ALL.map(Sort::name);
    let synopsis = format!("[--sort {}]", orders.join("|"));
    let block = section(&readme, "## The command line");
    for verb in ["list", "change"] {
        let help = help(&["history", verb]);
        for order in orders {
            assert!(help.contains(&format!("- {order}: ")), "{verb}: {order}");
        }
        let line = block
            .lines()
            .find(|line| line.starts_with(&format!("onebudgetspec history {verb} ")))
            .expect("a synopsis");
        assert!(line.contains(&synopsis), "{verb}: {line}");
    }
}

/// The artifacts and files a repository provides are the names the library reads, and the
/// folder example is settings `config show` accepts as a folder.
#[test]
fn what_a_repository_provides_is_what_the_library_reads() {
    let readme = document("README.md");
    let provide = section(&readme, "### What a repository has to provide");
    let named: Vec<&str> = provide.split('`').skip(1).step_by(2).collect();
    for name in [
        ROLLING_ARTIFACT,
        PACK_FILE,
        DEFAULT_HISTORY_ARTIFACT,
        RUN_FILE,
        ROLLING_FILE,
        DEFAULT_RESULTS_ARTIFACT,
    ] {
        assert!(named.contains(&name), "{name}: {named:?}");
    }
    let artifacts = provide
        .split("**One CI job**")
        .nth(1)
        .and_then(|rest| rest.split("\n\n").next())
        .expect("the CI job");
    let stated: Vec<&str> = artifacts.split('`').skip(1).step_by(2).collect();
    assert_eq!(
        stated,
        [
            "history roll",
            ROLLING_ARTIFACT,
            PACK_FILE,
            DEFAULT_HISTORY_ARTIFACT,
            RUN_FILE,
            ROLLING_FILE,
            DEFAULT_RESULTS_ARTIFACT,
            "measurements"
        ]
    );

    let example = named
        .iter()
        .find(|word| word.starts_with("repositories: "))
        .expect("the folder example");
    let directory = tempfile::tempdir().expect("a directory");
    fs::write(
        directory.path().join("onebudgetspec.yaml"),
        format!("{example}\n"),
    )
    .expect("written");
    let xdg = directory.path().join("xdg");
    fs::create_dir_all(&xdg).expect("a directory");
    let xdg = xdg.to_string_lossy().into_owned();
    let shown = run_in(
        directory.path(),
        ["config", "show", "--json"],
        &[("XDG_CONFIG_HOME", &xdg), ("APPDATA", &xdg)],
    );
    assert_eq!(shown.status, 0, "{example}: {}", shown.stderr);
    let shown: Value = serde_json::from_str(&shown.stdout).expect("config-show");
    validate("config-show", &shown);
    let text = shown["repositories"].to_string();
    assert!(
        text.contains("\"folder\"") && text.contains("/srv/budget-results"),
        "{text}"
    );
}

/// Each name in `text` a call of each SDK, and the Rust library, gives a history question:
/// Python's `history_<verb>`, TypeScript's `history<Verb>`, and the Rust paths
/// `history::{...}`, `history::query::<verb>` and `history::<verb>`, each as its verb, a
/// crate's name before them or not.
fn history_calls(text: &str) -> [BTreeSet<String>; 3] {
    let named: Vec<&str> = text.split('`').skip(1).step_by(2).collect();
    let python = named
        .iter()
        .filter_map(|name| name.strip_prefix("history_"))
        .map(str::to_owned)
        .collect();
    let typescript = named
        .iter()
        .filter_map(|name| name.strip_prefix("history"))
        .filter(|verb| verb.chars().next().is_some_and(|c| c.is_ascii_uppercase()))
        .map(str::to_lowercase)
        .collect();
    let rust = named
        .iter()
        .filter_map(|name| name.split_once("history::").map(|(_, rest)| rest))
        .flat_map(|rest| {
            let rest = rest.strip_prefix("query::").unwrap_or(rest);
            rest.trim_start_matches('{')
                .trim_end_matches('}')
                .split(',')
                .map(|verb| verb.trim().to_owned())
                .collect::<Vec<_>>()
        })
        .collect();
    [python, typescript, rust]
}

/// The questions the README's table asks, and the calls it names for each SDK and for Rust,
/// are the ones the binary's `history --help` lists.
#[test]
fn the_questions_and_calls_the_readme_names_are_the_binary_s() {
    let readme = document("README.md");
    let verbs = history_verbs();
    let asking = section(&readme, "### Asking the history");
    let tabled: BTreeSet<String> = asking
        .lines()
        .filter_map(|line| line.strip_prefix("| `history "))
        .filter_map(|rest| rest.split([' ', '`']).next())
        .map(str::to_owned)
        .collect();
    assert_eq!(tabled, verbs, "the table of questions");
    let sdks = asking
        .split("The SDKs ask the same questions:")
        .nth(1)
        .and_then(|rest| rest.split("\n\n").next())
        .expect("the SDKs' questions");
    for (layer, named) in ["Python", "TypeScript", "Rust"]
        .into_iter()
        .zip(history_calls(sdks))
    {
        assert_eq!(named, verbs, "{layer}'s questions");
    }
    let calls = readme
        .lines()
        .find(|line| line.starts_with("| Calls |"))
        .expect("the calls row");
    let [python, typescript, rust] = history_calls(calls);
    for (layer, named) in [
        ("Python", python),
        ("TypeScript", typescript),
        ("Rust", rust),
    ] {
        assert_eq!(named, verbs, "{layer}'s calls");
    }
    let agents = document("AGENTS.md");
    for (bullet, layer) in [("- **Python** —", 0), ("- **TypeScript** —", 1)] {
        let listed = agents
            .split(bullet)
            .nth(1)
            .and_then(|rest| rest.split("\n- ").next())
            .expect("the SDK's bullet");
        assert_eq!(history_calls(listed)[layer], verbs, "AGENTS.md: {bullet}");
    }
}

/// Every default the README's `config show` example and its `checkpoints` table state is the
/// one resolving with nothing stated gives.
#[test]
fn the_defaults_the_settings_section_states_are_the_library_s() {
    let readme = document("README.md");
    let directory = tempfile::tempdir().expect("a directory");
    let mut sources = config::Sources::new(directory.path());
    let user = directory.path().to_string_lossy().into_owned();
    sources.environment = vec![("XDG_CONFIG_HOME".to_owned(), user)];
    let resolved = config::resolve(&sources).expect("nothing stated resolves");
    let shown = resolved.render_text();
    let shown: BTreeSet<&str> = shown.lines().collect();
    let example = readme
        .split("```text\nanalysis.")
        .nth(1)
        .and_then(|rest| rest.split("```").next())
        .map(|rest| format!("analysis.{rest}"))
        .expect("the config show example");
    let defaults: Vec<&str> = example
        .lines()
        .filter(|line| line.ends_with("(default)"))
        .collect();
    assert!(
        defaults
            .iter()
            .any(|line| line.starts_with("checkpoints.every = ")),
        "{example}"
    );
    for line in defaults {
        assert!(shown.contains(line), "the README shows {line:?}: {shown:?}");
    }
    let checkpoints = resolved.history().checkpoints;
    for (key, value) in [
        ("every", checkpoints.every()),
        ("fold_limit", checkpoints.fold_limit()),
    ] {
        let row = format!("| `{key}` | {value} |");
        assert!(readme.contains(&row), "the README's table states {row:?}");
    }
}
