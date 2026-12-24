//! Where history comes from, in process: the `repositories`, `provider` and `cache` keys at
//! every layer and each malformed one; a provider or cache program's every malformed
//! answer, refused by name; a Rust cache that offers no claims, used without them; what a
//! held history shows of each budget (distinct measurements and replays, where each stretch
//! begins); a change's result in a folder, refused; and waiting for a quiet host.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use chrono::Utc;
use onebudgetspec_core::config::{self, Sources};
use onebudgetspec_core::history::cache::{
    Cache, CacheError, ClaimState, HostCache, Mark, Program, ProgramCache,
};
use onebudgetspec_core::history::provider::{
    CommitListing, CommitsQuery, Cost, Downloaded, EntriesQuery, ListedEntry, Listing,
    ProgramProvider, Provider, ProviderError, Workspace,
};
use onebudgetspec_core::history::{
    self, CacheChoice, Held, HistorySetup, Measurements, PACK_FILE, Quiet, Reading, Store, Unit,
    pack_append,
};
use onebudgetspec_core::testing::{BudgetScenario, Event, ReplayTimes, Replays, Scenario};

fn sources(dir: &Path, environment: &[(&str, &str)], sets: &[&str]) -> Sources {
    let mut sources = Sources::new(dir);
    sources.environment = environment
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    sources.sets = sets.iter().map(|set| (*set).to_owned()).collect();
    sources
}

#[test]
fn the_history_keys_resolve_from_a_project_file_a_variable_and_a_flag_and_default_to_ci_and_the_host_cache()
 {
    let dir = tempfile::tempdir().unwrap();
    let resolved = config::resolve(&sources(dir.path(), &[], &[])).unwrap();
    assert_eq!(*resolved.history(), HistorySetup::default());
    assert_eq!(
        resolved.history().provider.program(),
        "onebudgetspec-provider"
    );
    assert_eq!(resolved.history().cache, CacheChoice::Host);

    fs::write(
        dir.path().join("onebudgetspec.yaml"),
        "repositories:\n  - repository: github.com/owner/name\n  - repository: quiet/host\n    base_ref: trunk\n    measurements: {from: folder, path: /srv/results}\n  - repository: other/ci\n    measurements: {from: ci, history: h, artifact: r}\nprovider: [my-provider, --flag]\ncache: {command: [my-cache]}\n",
    )
    .unwrap();
    let resolved = config::resolve(&sources(dir.path(), &[], &[])).unwrap();
    let setup = resolved.history();
    assert_eq!(setup.provider.program(), "my-provider");
    assert_eq!(setup.provider.arguments(), ["--flag"]);
    assert_eq!(
        setup.cache,
        CacheChoice::Program {
            command: Program::new(vec!["my-cache".into()]).unwrap()
        }
    );
    assert_eq!(
        setup.repositories,
        [
            Unit::new("github.com/owner/name"),
            Unit::new("quiet/host")
                .on("trunk")
                .measured(Measurements::Folder {
                    path: "/srv/results".into()
                }),
            Unit::new("other/ci").measured(Measurements::Ci {
                history: "h".into(),
                artifact: "r".into()
            }),
        ]
    );
    assert_eq!(
        resolved.saved_analysis(),
        None,
        "no history key is saved with a run"
    );

    // A variable and a flag each replace a key whole, the flag winning.
    let resolved = config::resolve(&sources(
        dir.path(),
        &[
            ("ONEBUDGETSPEC_PROVIDER", "[from-environment]"),
            ("ONEBUDGETSPEC_CACHE", "{from: host}"),
        ],
        &["provider=[from-flag]"],
    ))
    .unwrap();
    assert_eq!(resolved.history().provider.program(), "from-flag");
    assert_eq!(resolved.history().cache, CacheChoice::Host);
    assert_eq!(resolved.history().repositories.len(), 3);
}

#[test]
fn a_variable_or_a_flag_replaces_the_whole_list_of_repositories_and_a_flag_the_cache() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("onebudgetspec.yaml"),
        "repositories:\n  - repository: from/file-one\n  - repository: from/file-two\ncache: {from: host}\n",
    )
    .unwrap();
    let environment = [(
        "ONEBUDGETSPEC_REPOSITORIES",
        "[{repository: from/environment, base_ref: trunk}]",
    )];

    // The variable replaces the file's two, none of them kept beside it.
    let resolved = config::resolve(&sources(dir.path(), &environment, &[])).unwrap();
    assert_eq!(
        resolved.history().repositories,
        [Unit::new("from/environment").on("trunk")]
    );
    assert_eq!(resolved.history().cache, CacheChoice::Host);

    // A flag replaces both, and a flag names the cache in place of the file's.
    let resolved = config::resolve(&sources(
        dir.path(),
        &environment,
        &[
            "repositories=[{repository: from/flag-one}, {repository: from/flag-two, measurements: {from: folder, path: runs}}]",
            "cache={command: [flag-cache, --fast]}",
        ],
    ))
    .unwrap();
    assert_eq!(
        resolved.history().repositories,
        [
            Unit::new("from/flag-one"),
            Unit::new("from/flag-two").measured(Measurements::Folder {
                path: "runs".into()
            }),
        ]
    );
    assert_eq!(
        resolved.history().cache,
        CacheChoice::Program {
            command: Program::new(vec!["flag-cache".into(), "--fast".into()]).unwrap()
        }
    );
}

#[test]
fn every_malformed_history_key_is_refused_naming_it_and_its_layer() {
    let dir = tempfile::tempdir().unwrap();
    for (set, reason) in [
        ("repositories=3", "is not a list"),
        ("repositories=[{repository: ''}]", "empty"),
        (
            "repositories=[{repository: a}, {repository: a}]",
            "names a twice",
        ),
        (
            "repositories=[{repository: a, base_ref: ' '}]",
            "empty base_ref",
        ),
        (
            "repositories=[{repository: a, measurements: {from: ci, history: ''}}]",
            "empty artifact",
        ),
        (
            "repositories=[{repository: a, measurements: {from: folder, path: ''}}]",
            "empty folder",
        ),
        (
            "repositories=[{repository: a, measurements: {from: tape}}]",
            "is not a list",
        ),
        ("repositories=[{repository: a, other: 1}]", "is not a list"),
        ("provider=[]", "names no program"),
        ("provider=[' ']", "names no program"),
        ("provider=program", "is not a list"),
        ("cache={from: elsewhere}", "is neither"),
        ("cache={command: []}", "names no program"),
        ("cache=3", "is neither"),
        ("cache={from: host, command: [c]}", "is neither"),
        ("cache={from: host, other: 1}", "is neither"),
    ] {
        let error = config::resolve(&sources(dir.path(), &[], &[set])).expect_err(set);
        assert!(error.reason.contains(reason), "{set}: {error}");
        assert!(error.stated_by.contains("--set"), "{set}: {error}");
        let key = set.split('=').next().unwrap();
        assert_eq!(error.key, key, "{set}");
    }
    let error = config::resolve(&sources(dir.path(), &[], &["unknown=1"])).unwrap_err();
    assert!(
        error.reason.contains("repositories, provider, cache"),
        "{error}"
    );
}

/// A program answering every request with `answer` as its stdout and `status` as its exit.
fn program(dir: &Path, name: &str, answer: &str, status: i32) -> Vec<String> {
    let path = dir.join(format!("{name}.mjs"));
    fs::write(
        &path,
        format!(
            "process.stdin.resume(); process.stdin.on('end', () => {{ process.stdout.write({answer:?}); process.stderr.write('said no'); process.exit({status}); }});"
        ),
    )
    .unwrap();
    vec!["node".into(), path.to_string_lossy().into_owned()]
}

#[test]
fn costs_add_up_and_stop_at_the_largest_count_never_charging_more_than_was_sent() {
    let cost = |requests, charged| Cost::new(requests, charged).unwrap();
    let sum = cost(2, 1) + cost(3, 3);
    assert_eq!((sum.requests(), sum.charged()), (5, 4));
    // Requests stop at the largest count while what was charged still grows.
    let sum = cost(u32::MAX, 0) + cost(1, 1);
    assert_eq!((sum.requests(), sum.charged()), (u32::MAX, 1));
    // Both stop there, and no more are charged than sent.
    let sum = cost(u32::MAX, u32::MAX - 1) + cost(5, 5);
    assert_eq!((sum.requests(), sum.charged()), (u32::MAX, u32::MAX));
    for (first, second) in [
        (cost(u32::MAX, u32::MAX), cost(u32::MAX, 7)),
        (cost(u32::MAX - 3, 2), cost(9, 9)),
    ] {
        let sum = first + second;
        assert!(sum.charged() <= sum.requests(), "{sum:?}");
        assert_eq!(Cost::new(sum.requests(), sum.charged()), Some(sum));
    }
}

#[test]
fn a_provider_program_s_every_malformed_answer_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let missing =
        ProgramProvider::new(Program::new(vec!["onebudgetspec-no-such-provider".into()]).unwrap());
    let error = missing.workspace(dir.path()).unwrap_err();
    assert!(
        error.reason.contains("onebudgetspec-no-such-provider"),
        "{error}"
    );
    assert!(error.reason.contains("`provider`"), "{error}");
    assert!(Program::new(Vec::new()).is_none());
    assert!(Cost::new(1, 2).is_none(), "no more charged than sent");
    assert!(Program::new(vec![" ".into()]).is_none());

    let query = Recorder::query();
    for (answer, status, expected) in [
        ("{}", 1, "said no"),
        ("not json", 0, "not JSON"),
        ("[1]", 0, "other than a JSON object"),
        (
            r#"{"entries":[{"key":"k","ref":"main","head_sha":"a","created_at":"2026-01-01T00:00:00Z"}],"complete":true,"unchanged":true,"cost":{"requests":1,"charged":0}}"#,
            0,
            "unchanged yet listed",
        ),
        (
            r#"{"entries":[{"key":"","ref":"main","head_sha":"a","created_at":"2026-01-01T00:00:00Z"}],"complete":true,"cost":{"requests":1,"charged":1}}"#,
            0,
            "no key, branch or commit",
        ),
        (
            r#"{"entries":[],"complete":true}"#,
            0,
            "answered entries with",
        ),
        (
            r#"{"entries":[{"key":"k","ref":" ","head_sha":"a","created_at":"2026-01-01T00:00:00Z"}],"complete":true,"cost":{"requests":1,"charged":1}}"#,
            0,
            "no key, branch or commit",
        ),
        (
            r#"{"entries":[],"complete":true,"cost":{"requests":1,"charged":2}}"#,
            0,
            "charging 2 of 1 requests",
        ),
    ] {
        let provider = ProgramProvider::new(
            Program::new(program(dir.path(), "provider", answer, status)).unwrap(),
        );
        let error = provider.entries(&query).unwrap_err();
        assert!(error.reason.contains(expected), "{answer}: {error}");
    }
    let provider = ProgramProvider::new(
        Program::new(program(
            dir.path(),
            "workspace",
            r#"{"repository":"","head_sha":"a","head_ref":"main","clean":true}"#,
            0,
        ))
        .unwrap(),
    );
    assert!(
        provider
            .workspace(dir.path())
            .unwrap_err()
            .reason
            .contains("without a repository")
    );
    let provider = ProgramProvider::new(Program::new(program(
        dir.path(),
        "commits",
        r#"{"commits":[{"sha":"","summary":"s","author":"a","committed_at":"2026-01-01T00:00:00Z"}],"complete":true,"cost":{"requests":1,"charged":1}}"#,
        0,
    )).unwrap());
    let mut query = CommitsQuery::new("r", "main");
    query.after = Some("a".into());
    query.since = Some(Utc::now());
    query.directory = Some(dir.path().into());
    assert!(
        provider
            .commits(&query)
            .unwrap_err()
            .reason
            .contains("no hash")
    );
    let provider = ProgramProvider::new(
        Program::new(program(
            dir.path(),
            "entry",
            r#"{"files":["budget-history.json"],"cost":{"requests":1,"charged":1}}"#,
            0,
        ))
        .unwrap(),
    );
    let downloaded = provider.entry("r", "k", dir.path()).unwrap();
    assert_eq!(
        downloaded,
        Downloaded::new(vec![PACK_FILE.into()], Cost::new(1, 1).unwrap())
    );
    assert_eq!(provider.command().program(), "node");
}

#[test]
fn a_cache_program_s_every_malformed_answer_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    for (answer, expected, ask) in [
        (r#"{"value":"***"}"#, "not base64", "get"),
        (r#"{"value":3}"#, "answered get with", "get"),
        (
            r#"{"state":"granted","claim":""}"#,
            "mark is never empty",
            "claim",
        ),
        (r#"{"state":"lost"}"#, "answered claim with", "claim"),
        ("{}", "said no", "fail"),
    ] {
        let status = i32::from(ask == "fail");
        let cache =
            ProgramCache::new(Program::new(program(dir.path(), "cache", answer, status)).unwrap());
        let error = match ask {
            "claim" => cache.claim("k", 15, None).unwrap_err(),
            "fail" => cache.put("k", b"v").unwrap_err(),
            _ => cache.get("k").unwrap_err(),
        };
        assert!(error.reason.contains(expected), "{answer}: {error}");
    }
    let cache = ProgramCache::new(
        Program::new(program(
            dir.path(),
            "unsupported",
            r#"{"state":"unsupported"}"#,
            0,
        ))
        .unwrap(),
    );
    assert_eq!(
        cache.claim("k", 15, Some(&mark("mine"))).unwrap(),
        ClaimState::Unsupported
    );
    assert_eq!(cache.release("k", &mark("mine")), Ok(()));
    assert_eq!(cache.command().arguments().len(), 1);
}

#[test]
fn a_cache_program_s_value_is_read_as_base64_with_or_without_its_padding() {
    let dir = tempfile::tempdir().unwrap();
    let get = |name: &str, value: &str| {
        let answer = format!(r#"{{"value":"{value}"}}"#);
        ProgramCache::new(Program::new(program(dir.path(), name, &answer, 0)).unwrap()).get("k")
    };
    assert_eq!(get("padded", "TWE=").unwrap(), Some(b"Ma".to_vec()));
    assert_eq!(get("unpadded", "TWE").unwrap(), Some(b"Ma".to_vec()));
    assert_eq!(get("one", "TQ==").unwrap(), Some(b"M".to_vec()));
    assert_eq!(get("empty", "").unwrap(), Some(Vec::new()));
    for (name, value) in [
        ("short-padding", "TQ="),
        ("long-padding", "TWE=="),
        ("only-padding", "===="),
        ("one-digit", "TWFuA"),
        ("one-digit-padded", "TWFuA==="),
        ("left-over-bits", "TWF="),
        ("left-over-bit", "TR=="),
    ] {
        let error = get(name, value).unwrap_err();
        assert!(error.reason.contains("not base64"), "{value}: {error}");
    }
}

#[test]
fn the_host_cache_s_directory_follows_the_environment() {
    let owned = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    };
    assert_eq!(
        HostCache::default_directory(&owned(&[("ONEBUDGETSPEC_CACHE_DIR", "/c"), ("HOME", "/h")])),
        Some("/c".into())
    );
    // `XDG_CACHE_HOME` counts only when absolute, and a path with no drive is not
    // absolute on Windows, so each platform names one of its own.
    let xdg = if cfg!(windows) { r"C:\x" } else { "/x" };
    assert_eq!(
        HostCache::default_directory(&owned(&[("XDG_CACHE_HOME", xdg), ("HOME", "/h")])),
        Some(Path::new(xdg).join("onebudgetspec"))
    );
    assert_eq!(HostCache::default_directory(&[]), None);
    if cfg!(target_os = "linux") {
        assert_eq!(
            HostCache::default_directory(&owned(&[("XDG_CACHE_HOME", "relative"), ("HOME", "/h")])),
            Some(Path::new("/h/.cache").join("onebudgetspec"))
        );
    }
    // Each platform's own fallback, run on that platform's gate lane.
    if cfg!(windows) {
        assert_eq!(
            HostCache::default_directory(&owned(&[
                ("XDG_CACHE_HOME", "relative"),
                ("LOCALAPPDATA", r"C:\local"),
                ("HOME", "/h"),
            ])),
            Some(Path::new(r"C:\local").join("onebudgetspec"))
        );
        assert_eq!(
            HostCache::default_directory(&owned(&[("HOME", "/h")])),
            None,
            "Windows reads no HOME"
        );
    }
    if cfg!(target_os = "macos") {
        assert_eq!(
            HostCache::default_directory(&owned(&[("XDG_CACHE_HOME", "relative"), ("HOME", "/h")])),
            Some(Path::new("/h/Library/Caches").join("onebudgetspec"))
        );
    }
    let dir = tempfile::tempdir().unwrap();
    let cache = HostCache::new(dir.path());
    assert_eq!(cache.directory(), dir.path());
    // A renewal of a claim the asker does not hold is not granted.
    assert_eq!(
        cache.claim("k", 15, Some(&mark("not-mine"))).unwrap(),
        ClaimState::Held
    );
    let ClaimState::Granted { claim } = cache.claim("k", 15, None).unwrap() else {
        panic!("granted")
    };
    assert_eq!(cache.claim("k", 15, None).unwrap(), ClaimState::Held);
    cache.release("k", &claim).unwrap();
    assert!(matches!(
        cache.claim("k", 0, None).unwrap(),
        ClaimState::Granted { .. }
    ));
}

/// A cache in memory that offers no claims; its clones share it.
#[derive(Default, Clone)]
struct Memory(std::sync::Arc<Mutex<HashMap<String, Vec<u8>>>>);

impl Memory {
    /// Replace the value under `key` with text no reader understands.
    fn damage(&self, key: &str) {
        let mut values = self.0.lock().unwrap();
        assert!(
            values.contains_key(key),
            "{key} is held: {:?}",
            values.keys()
        );
        values.insert(key.to_owned(), b"{ damaged".to_vec());
    }

    /// Change the JSON under `key` with `change`, so it still reads as JSON of its shape.
    fn alter(&self, key: &str, change: impl FnOnce(&mut serde_json::Value)) {
        let mut values = self.0.lock().unwrap();
        let held = values
            .get_mut(key)
            .unwrap_or_else(|| panic!("{key} is held"));
        let mut value: serde_json::Value = serde_json::from_slice(held).unwrap();
        change(&mut value);
        *held = serde_json::to_vec(&value).unwrap();
    }

    /// Change the derived file under `key` through its JSON view, writing it back whole.
    fn alter_derived(&self, key: &str, change: impl FnOnce(&mut serde_json::Value)) {
        let mut values = self.0.lock().unwrap();
        let held = values
            .get_mut(key)
            .unwrap_or_else(|| panic!("{key} is held"));
        let mut view = onebudgetspec_core::testing::derived_view(held).unwrap();
        change(&mut view);
        *held = onebudgetspec_core::testing::derived_from_view(&view).unwrap();
    }

    fn value(&self, key: &str) -> Option<Vec<u8>> {
        self.0.lock().unwrap().get(key).cloned()
    }
}

impl Cache for Memory {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, CacheError> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }

    fn put(&self, key: &str, value: &[u8]) -> Result<(), CacheError> {
        self.0
            .lock()
            .unwrap()
            .insert(key.to_owned(), value.to_vec());
        Ok(())
    }
}

/// What a provider in process was asked.
#[derive(Default)]
struct Recorder {
    asked: Mutex<Vec<String>>,
}

impl Recorder {
    fn query() -> EntriesQuery {
        let mut query = EntriesQuery::new("r", "a");
        query.after = Some("k".into());
        query.revision = Some("mark".into());
        query
    }
}

/// A provider in process with nothing saved, which only records what it is asked.
struct Asking(Recorder);

impl Provider for Asking {
    fn workspace(&self, _: &Path) -> Result<Workspace, ProviderError> {
        self.0.asked.lock().unwrap().push("workspace".into());
        Ok(Workspace::new("from/workspace", "abc", "main", true))
    }

    fn entries(&self, query: &EntriesQuery) -> Result<Listing, ProviderError> {
        self.0
            .asked
            .lock()
            .unwrap()
            .push(format!("entries {}", query.artifact));
        Ok(Listing::unchanged(None, Cost::default()))
    }

    fn entry(&self, _: &str, key: &str, _: &Path) -> Result<Downloaded, ProviderError> {
        Err(ProviderError::new(format!("no entry {key}")))
    }

    fn commits(&self, _: &CommitsQuery) -> Result<CommitListing, ProviderError> {
        Ok(CommitListing::new(Vec::new(), true, Cost::default()))
    }
}

/// A provider in process serving one compact history entry.
struct Serving {
    entry: ListedEntry,
    pack: Vec<u8>,
    downloads: Mutex<usize>,
}

impl Serving {
    /// The newest commit of `generated`, its whole history packed as one entry.
    fn newest(generated: &onebudgetspec_core::testing::Generated) -> Self {
        let mut oldest_first = generated.base.commits.clone();
        oldest_first.reverse();
        let pack = pack_append(None, &generated.runs, &oldest_first).unwrap();
        let newest = &generated.base.commits[0];
        Self {
            entry: ListedEntry::new("only", "main", &newest.sha, newest.committed_at),
            pack: serde_json::to_vec(&pack.history).unwrap(),
            downloads: Mutex::new(0),
        }
    }
}

impl Provider for Serving {
    fn workspace(&self, _: &Path) -> Result<Workspace, ProviderError> {
        Err(ProviderError::new("no checkout"))
    }

    fn entries(&self, query: &EntriesQuery) -> Result<Listing, ProviderError> {
        let entries = if query.artifact == "budget-history" {
            vec![self.entry.clone()]
        } else {
            Vec::new()
        };
        Ok(Listing::new(
            entries,
            true,
            Some("one".into()),
            Cost::new(1, 1).unwrap(),
        ))
    }

    fn entry(&self, _: &str, _: &str, output: &Path) -> Result<Downloaded, ProviderError> {
        *self.downloads.lock().unwrap() += 1;
        fs::write(output.join(PACK_FILE), &self.pack).unwrap();
        Ok(Downloaded::new(
            vec![PACK_FILE.into(), "unknown.txt".into()],
            Cost::new(1, 1).unwrap(),
        ))
    }

    fn commits(&self, _: &CommitsQuery) -> Result<CommitListing, ProviderError> {
        Ok(CommitListing::new(Vec::new(), true, Cost::default()))
    }
}

#[test]
fn a_cache_without_claims_is_used_without_them_and_units_come_from_the_setup() {
    let store = Store::new(Asking(Recorder::default()), Memory::default()).with_notice(|_| {});
    let setup = HistorySetup::default();
    assert_eq!(
        store.units(&setup, &[]).unwrap(),
        [Unit::new("from/workspace")]
    );
    assert_eq!(
        store.units(&setup, &["named".into()]).unwrap(),
        [Unit::new("named")]
    );
    let mut listed = setup.clone();
    listed.repositories = vec![Unit::new("named").on("trunk")];
    assert_eq!(store.units(&listed, &[]).unwrap(), listed.repositories);
    assert_eq!(
        store.units(&listed, &["named".into()]).unwrap(),
        listed.repositories
    );

    // Nothing saved: an empty history, looked for once, and then held.
    let held = history::held(&store, &Unit::new("named")).unwrap();
    assert!(held.budgets.is_empty() && held.commits().is_empty());
    let refreshed = history::refresh(&store, &[Unit::new("named")]).unwrap();
    assert_eq!(refreshed[0].runs, 0);
    assert_eq!(store.spent(), Cost::default());
    assert_eq!(store.workspace().unwrap().head_ref, "main");

    let folder = Unit::new("named").measured(Measurements::Folder {
        path: "results".into(),
    });
    let error = history::change_result(&store, &folder, "abc").unwrap_err();
    assert!(error.reason.contains("folder"), "{error}");
    assert_eq!(store.resolve(Path::new("a")).file_name().unwrap(), "a");
}

#[test]
fn a_held_history_shows_each_budget_s_distinct_measurements_replays_and_stretches() {
    let mut scenario = Scenario::new(3, 40);
    let mut replayed = BudgetScenario::new("cached-build", 50.0, 2.0);
    replayed.replays = Some(Replays::new(0.4, ReplayTimes::Same));
    replayed.failures = 0.1;
    replayed.samples = 2;
    replayed.events.push(Event::Unit {
        at: 25,
        unit: "ms".into(),
        factor: 1000.0,
    });
    scenario.budgets.push(replayed);
    let generated = scenario.generate();
    let mut oldest_first = generated.base.commits.clone();
    oldest_first.reverse();
    let pack = pack_append(None, &generated.runs, &oldest_first).unwrap();
    let newest = generated.commit(39);
    let serving = Serving {
        entry: ListedEntry::new("only", "main", &newest.sha, newest.committed_at),
        pack: serde_json::to_vec(&pack.history).unwrap(),
        downloads: Mutex::new(0),
    };
    let store = Store::new(serving, Memory::default());
    let unit = Unit::new("owner/repo");
    let held = history::held(&store, &unit).unwrap();
    let budget = held.budget("budgets.yaml", "cached-build").unwrap();
    let measurements = held.measurements(budget);
    let replays: u32 = measurements.iter().map(|m| m.replays).sum();
    assert!(replays > 0, "some commits replayed");
    assert_eq!(measurements.len() + replays as usize, 40);
    assert!(
        measurements
            .iter()
            .any(|m| matches!(m.reading, Reading::Absent { .. }))
    );
    let starts = held.stretch_starts(budget);
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[1].sha, generated.commit(25).sha);
    assert_eq!(budget.declarations().len(), 2);
    assert_eq!(measurements.last().unwrap().measured_as.unit, "ms");
    assert!(held.budget("budgets.yaml", "none").is_none());
    let refreshed = history::refresh(&store, &[unit]).unwrap();
    // The rolling, compact histories' and results' listings, none of which holds an update.
    assert_eq!(refreshed[0].cost, Cost::new(3, 3).unwrap());
    assert_eq!(refreshed[0].runs, 40);
}

#[test]
fn waiting_for_a_quiet_host_ends_below_the_limit_when_it_passes_or_with_no_load() {
    let mut loads = vec![Some(5.0), Some(3.0), Some(1.0)].into_iter();
    let mut heard = Vec::new();
    let two = history::LoadLimit::new(2.0).unwrap();
    let quiet = history::wait_until_quiet(
        two,
        Duration::from_secs(10),
        || loads.next().flatten(),
        |load| heard.push(load),
    );
    assert_eq!(quiet, Quiet::Below { load: 1.0 });
    assert_eq!(heard, [5.0, 3.0]);
    assert!((two.value() - 2.0).abs() < f64::EPSILON);
    for limit in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert!(history::LoadLimit::new(limit).is_none(), "{limit}");
    }
    for reading in [f64::NAN, -0.5] {
        let quiet = history::wait_until_quiet(two, Duration::ZERO, || Some(reading), |_| {});
        assert_eq!(quiet, Quiet::Unknown, "{reading}");
    }
    let busy = history::wait_until_quiet(two, Duration::ZERO, || Some(4.0), |_| {});
    assert_eq!(busy, Quiet::StillBusy { load: 4.0 });
    assert_eq!(
        history::wait_until_quiet(two, Duration::ZERO, || None, |_| {}),
        Quiet::Unknown
    );

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("load");
    let from = |text: &str| {
        fs::write(&file, text).unwrap();
        history::one_minute_load(&[(
            history::LOAD_FROM_ENV.into(),
            file.to_string_lossy().into_owned(),
        )])
    };
    assert_eq!(from("0.52 0.58 0.59 1/300 4242"), Some(0.52));
    assert_eq!(from("busy"), None);
    assert_eq!(from("-1"), None);
    assert_eq!(from(""), None);
    if cfg!(unix) {
        assert!(
            history::one_minute_load(&[]).is_some(),
            "Unix reports its load"
        );
    }
}

/// A provider in process serving entries of the results artifact, each with its files.
struct Results {
    entries: Vec<(ListedEntry, Files)>,
}

/// An entry's files, by name.
type Files = Vec<(&'static str, Vec<u8>)>;

impl Provider for Results {
    fn workspace(&self, _: &Path) -> Result<Workspace, ProviderError> {
        Err(ProviderError::new("no checkout"))
    }

    fn entries(&self, query: &EntriesQuery) -> Result<Listing, ProviderError> {
        let entries = if query.artifact == "budget-results" {
            self.entries
                .iter()
                .map(|(entry, _)| entry.clone())
                .collect()
        } else {
            Vec::new()
        };
        Ok(Listing::new(entries, true, None, Cost::new(1, 1).unwrap()))
    }

    fn entry(&self, _: &str, key: &str, output: &Path) -> Result<Downloaded, ProviderError> {
        let (_, files) = self
            .entries
            .iter()
            .find(|(entry, _)| entry.key == key)
            .ok_or_else(|| ProviderError::new("no such entry"))?;
        for (name, bytes) in files {
            fs::write(output.join(name), bytes).unwrap();
        }
        Ok(Downloaded::new(
            files.iter().map(|(name, _)| (*name).to_owned()).collect(),
            Cost::new(1, 1).unwrap(),
        ))
    }

    fn commits(&self, _: &CommitsQuery) -> Result<CommitListing, ProviderError> {
        Ok(CommitListing::new(Vec::new(), true, Cost::default()))
    }
}

#[test]
fn a_change_s_result_that_is_missing_invalid_or_of_another_commit_is_refused_by_name() {
    let generated = Scenario::new(9, 3).generate();
    let run = serde_json::to_vec(&generated.runs[2]).unwrap();
    let mut invalid = generated.runs[2].clone();
    invalid.run.attempt = 0;
    let at = generated.commit(2).committed_at;
    let entry = |key: &str, head: &str| ListedEntry::new(key, "feature", head, at);
    let provider = Results {
        entries: vec![
            (
                entry("no-run", "a1"),
                vec![("rolling-history.json", b"{}".to_vec())],
            ),
            (
                entry("not-json", "a2"),
                vec![("budget-run.json", b"{".to_vec())],
            ),
            (
                entry("invalid", "a3"),
                vec![("budget-run.json", serde_json::to_vec(&invalid).unwrap())],
            ),
            (entry("other", "a4"), vec![("budget-run.json", run.clone())]),
            (
                entry("good", &generated.commit(2).sha),
                vec![("budget-run.json", run)],
            ),
        ],
    };
    let store = Store::new(provider, Memory::default());
    let unit = Unit::new("owner/repo");
    // A blank commit names no saved run: refused before anything is asked or remembered.
    for head in ["", " \t"] {
        let error = history::change_result(&store, &unit, head).unwrap_err();
        assert!(error.reason.contains("none was given"), "{head:?}: {error}");
    }
    assert_eq!(store.spent().requests(), 0, "nothing was asked");
    let refreshed = history::refresh(&store, std::slice::from_ref(&unit)).unwrap();
    assert!(refreshed[0].waiting.is_empty(), "{refreshed:?}");
    for (head, expected) in [
        ("a1", "holds no budget-run.json"),
        ("a2", "is not a saved run"),
        ("a3", "is not a valid run"),
        ("a4", "not a4"),
    ] {
        let error = history::change_result(&store, &unit, head).unwrap_err();
        assert!(error.reason.contains(expected), "{head}: {error}");
    }
    let found = history::change_result(&store, &unit, &generated.commit(2).sha).unwrap();
    assert_eq!(found.as_ref(), Some(&generated.runs[2]));
}

/// A change named by its branch alone is the newest result that branch saved, with a head;
/// the base branch, a blank reference and a repository whose measurements are kept in a
/// folder name none, a folder asking nothing.
#[test]
fn a_branch_names_its_newest_result_but_never_the_base_a_blank_or_a_folder() {
    let generated = Scenario::new(9, 3).generate();
    let run = serde_json::to_vec(&generated.runs[2]).unwrap();
    let at = generated.commit(2).committed_at;
    let saved = |key: &str, branch: &str, head: &str, hours: i64| {
        (
            ListedEntry::new(key, branch, head, at + chrono::Duration::hours(hours)),
            vec![("budget-run.json", run.clone())],
        )
    };
    let provider = Results {
        entries: vec![
            saved("older", "feature", "b1", 1),
            saved("newer", "feature", "b2", 2),
            saved("headless", "feature", " ", 3),
            saved("on-base", "main", "b3", 4),
        ],
    };
    let store = Store::new(provider, Memory::default());
    let unit = Unit::new("owner/repo");
    let head = |reference: &str| history::held_branch_head(&store, &unit, reference).unwrap();
    assert_eq!(
        head("feature").as_deref(),
        Some("b2"),
        "the newest with a head"
    );
    assert_eq!(head("main"), None, "the base branch names no change");
    assert_eq!(head(""), None);
    assert_eq!(head(" \t"), None);
    assert_eq!(head("feature/none"), None);
    let asked = store.spent().requests();
    let folder = Unit::new("owner/repo").measured(Measurements::Folder {
        path: "results".into(),
    });
    assert_eq!(
        history::held_branch_head(&store, &folder, "feature").unwrap(),
        None
    );
    assert_eq!(store.spent().requests(), asked, "a folder asks nothing");
}

/// A cache in memory that grants claims and fails every renewal, counting them.
#[derive(Default)]
struct Unrenewable {
    values: Memory,
    renewals: std::sync::Arc<Mutex<usize>>,
}

impl Cache for Unrenewable {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, CacheError> {
        self.values.get(key)
    }

    fn put(&self, key: &str, value: &[u8]) -> Result<(), CacheError> {
        self.values.put(key, value)
    }

    fn claim(&self, _: &str, _: u64, claim: Option<&Mark>) -> Result<ClaimState, CacheError> {
        if claim.is_some() {
            *self.renewals.lock().unwrap() += 1;
            return Err(CacheError::new("the cache is gone"));
        }
        Ok(ClaimState::Granted {
            claim: Mark::new("mine").unwrap(),
        })
    }
}

/// A provider whose history listing takes longer than a renewal's interval, serving
/// nothing.
struct Slow;

impl Provider for Slow {
    fn workspace(&self, _: &Path) -> Result<Workspace, ProviderError> {
        Err(ProviderError::new("no checkout"))
    }

    fn entries(&self, query: &EntriesQuery) -> Result<Listing, ProviderError> {
        if query.artifact == "budget-history" {
            std::thread::sleep(history::RENEW_EVERY + Duration::from_millis(500));
        }
        Ok(Listing::new(
            Vec::new(),
            true,
            None,
            Cost::new(1, 1).unwrap(),
        ))
    }

    fn entry(&self, _: &str, _: &str, _: &Path) -> Result<Downloaded, ProviderError> {
        Err(ProviderError::new("no entry"))
    }

    fn commits(&self, _: &CommitsQuery) -> Result<CommitListing, ProviderError> {
        Ok(CommitListing::new(Vec::new(), true, Cost::default()))
    }
}

// A renewal that fails leaves the claim to run out and the fetch goes on: the listing is
// still stored. The listing is made to outlast one renewal interval, five seconds, which is
// what this test costs.
#[test]
fn a_renewal_that_fails_leaves_the_fetch_to_finish_and_store_its_answer() {
    let cache = Unrenewable::default();
    let renewals = std::sync::Arc::clone(&cache.renewals);
    let store = Store::new(Slow, cache);
    let refreshed = history::refresh(&store, &[Unit::new("owner/repo")]).unwrap();
    assert_eq!(
        refreshed[0].cost,
        Cost::new(3, 3).unwrap(),
        "the rolling, history and results listings"
    );
    assert!(*renewals.lock().unwrap() >= 1, "a renewal was tried");
    let asked = store.spent();
    history::held(&store, &Unit::new("owner/repo")).unwrap();
    assert_eq!(store.spent(), asked, "the listing was stored");
}

#[test]
fn a_held_history_judges_a_current_run_as_analyse_does() {
    // 30 commits, all held; then 230, more than the 200 runs a compact history keeps, so
    // the older ones are folded.
    for (commits, shift, judged) in [(30, 18, &[29, 12][..]), (230, 150, &[229, 120, 5][..])] {
        let mut scenario = Scenario::new(13, commits);
        let mut budget = BudgetScenario::new("build-seconds", 100.0, 3.0);
        budget.events.push(Event::Shift { at: shift, by: 8.0 });
        scenario.budgets.push(budget);
        let generated = scenario.generate();
        let mut oldest_first = generated.base.commits.clone();
        oldest_first.reverse();
        let packed = pack_append(None, &generated.runs, &oldest_first).unwrap();
        let bytes = serde_json::to_vec(&packed.history).unwrap();
        let newest = generated.commit(commits - 1);
        let store = Store::new(
            Serving {
                entry: ListedEntry::new("only", "main", &newest.sha, newest.committed_at),
                pack: bytes.clone(),
                downloads: Mutex::new(0),
            },
            Memory::default(),
        );
        let held = history::held(&store, &Unit::new("owner/repo")).unwrap();
        assert_eq!(held.commits().len(), commits.min(200), "{commits} commits");
        let mut base_commits = packed.history.earlier();
        base_commits.extend(packed.history.commits());
        base_commits.reverse();
        let base = history::Base::new("owner/repo", "main", base_commits);
        let mut saved = history::SavedRuns::new();
        saved.read(format!("only/{PACK_FILE}"), &bytes);
        let settings = history::AnalysisSettings::default();

        // A change's run, and base commits already held or folded, each judged as analyse
        // judges it.
        let mut change = generated.runs[commits - 1].clone();
        change.run.head_sha = "change".into();
        let mut currents = vec![&change];
        currents.extend(judged.iter().map(|at| &generated.runs[*at]));
        for current in currents {
            let answer = held.analyse(Some(current), &settings);
            assert!(
                answer.budgets.iter().any(|budget| budget.current.is_some()),
                "{commits}: a result is judged"
            );
            assert_eq!(
                answer,
                history::analyse(&base, &saved, Some(current), &settings),
                "{commits} commits, current {}",
                current.run.head_sha
            );
        }
    }
}

#[test]
fn a_host_claim_whose_live_holder_stopped_renewing_is_taken_once_it_runs_out() {
    let dir = tempfile::tempdir().unwrap();
    // Two handles on one directory stand for two programs: the first holds the lock and
    // never renews its claim, which lasts no time at all.
    let hung = HostCache::new(dir.path());
    let ClaimState::Granted { claim: lost } = hung.claim("k", 0, None).unwrap() else {
        panic!("granted")
    };
    std::thread::sleep(Duration::from_millis(20));
    let waiting = HostCache::new(dir.path());
    let ClaimState::Granted { claim: taken } = waiting.claim("k", 15, None).unwrap() else {
        panic!("a claim that ran out is taken")
    };
    assert_ne!(taken, lost);
    assert_eq!(
        hung.claim("k", 15, Some(&lost)).unwrap(),
        ClaimState::Held,
        "its renewal is refused"
    );
    assert_eq!(
        HostCache::new(dir.path()).claim("k", 15, None).unwrap(),
        ClaimState::Held
    );
    waiting.release("k", &taken).unwrap();
    hung.release("k", &lost).unwrap();
    assert!(Mark::new("").is_none());
    assert!(freed_soon(&waiting, "k"), "released, the key is free again");
}

#[test]
fn a_lapsed_host_claim_taken_by_another_stays_its_when_the_first_holder_lets_go() {
    let dir = tempfile::tempdir().unwrap();
    let hung = HostCache::new(dir.path());
    let ClaimState::Granted { claim: lost } = hung.claim("k", 0, None).unwrap() else {
        panic!("granted")
    };
    std::thread::sleep(Duration::from_millis(20));
    let waiting = HostCache::new(dir.path());
    let ClaimState::Granted { claim: taken } = waiting.claim("k", 15, None).unwrap() else {
        panic!("a claim that ran out is taken")
    };
    // The first holder lets its lock go, by a release or by ending, while the one that
    // took its claim still fetches: a third program finds the claim held all the same.
    hung.release("k", &lost).unwrap();
    drop(hung);
    let third = HostCache::new(dir.path());
    assert_eq!(third.claim("k", 15, None).unwrap(), ClaimState::Held);
    assert_eq!(
        waiting.claim("k", 15, Some(&taken)).unwrap(),
        ClaimState::Granted {
            claim: taken.clone()
        },
        "its holder renews it"
    );
    assert_eq!(third.claim("k", 15, None).unwrap(), ClaimState::Held);
    waiting.release("k", &taken).unwrap();
    assert!(freed_soon(&third, "k"), "released, the key is free again");
}

#[test]
fn a_lapsed_host_claim_taken_by_another_runs_out_when_that_one_stops_renewing() {
    let dir = tempfile::tempdir().unwrap();
    let hung = HostCache::new(dir.path());
    let ClaimState::Granted { claim: lost } = hung.claim("k", 0, None).unwrap() else {
        panic!("granted")
    };
    std::thread::sleep(Duration::from_millis(20));
    let ClaimState::Granted { .. } = HostCache::new(dir.path()).claim("k", 0, None).unwrap() else {
        panic!("a claim that ran out is taken")
    };
    hung.release("k", &lost).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    assert!(
        freed_soon(&HostCache::new(dir.path()), "k"),
        "a taken claim its holder stopped renewing runs out"
    );
}

/// Whether `key` can be claimed again within a second of its holder releasing it. The
/// release ends the lock at once, but a child another test of this process is starting
/// shares the lock's open file until it runs its own program, a moment later.
fn freed_soon(cache: &HostCache, key: &str) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(1);
    loop {
        if let ClaimState::Granted { claim } = cache.claim(key, 15, None).unwrap() {
            cache.release(key, &claim).unwrap();
            return true;
        }
        if std::time::Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A provider in process that says it wrote a file it did not write.
struct Unwritten;

impl Provider for Unwritten {
    fn workspace(&self, _: &Path) -> Result<Workspace, ProviderError> {
        Err(ProviderError::new("no checkout"))
    }

    fn entries(&self, query: &EntriesQuery) -> Result<Listing, ProviderError> {
        let at = Utc::now();
        let entries = if query.artifact == "budget-history" {
            vec![ListedEntry::new("e", "main", "abc", at)]
        } else {
            Vec::new()
        };
        Ok(Listing::new(entries, true, None, Cost::new(1, 1).unwrap()))
    }

    fn entry(&self, _: &str, _: &str, _: &Path) -> Result<Downloaded, ProviderError> {
        Ok(Downloaded::new(
            vec![PACK_FILE.into()],
            Cost::new(1, 1).unwrap(),
        ))
    }

    fn commits(&self, _: &CommitsQuery) -> Result<CommitListing, ProviderError> {
        Ok(CommitListing::new(Vec::new(), true, Cost::default()))
    }
}

#[test]
fn a_download_whose_file_cannot_be_read_and_a_unit_naming_nothing_are_refused() {
    let store = Store::new(Unwritten, Memory::default());
    let error = history::held(&store, &Unit::new("owner/repo")).unwrap_err();
    assert!(error.reason.contains("cannot be read"), "{error}");
    for (unit, expected) in [
        (Unit::new(" "), "empty repository"),
        (Unit::new("r").on(""), "empty base branch"),
        (
            Unit::new("r").measured(Measurements::Ci {
                history: String::new(),
                artifact: "a".into(),
            }),
            "empty artifact",
        ),
        (
            Unit::new("r").measured(Measurements::Folder {
                path: std::path::PathBuf::new(),
            }),
            "empty folder",
        ),
    ] {
        let error = history::refresh(&store, std::slice::from_ref(&unit)).unwrap_err();
        assert!(error.reason.contains(expected), "{error}");
        assert!(history::held(&store, &unit).is_err());
        assert!(history::change_result(&store, &unit, "abc").is_err());
    }
}

/// A provider in process for a repository that saves only each run's results.
struct OnlyRuns {
    results: Results,
    commits: Vec<history::Commit>,
}

impl Provider for OnlyRuns {
    fn workspace(&self, directory: &Path) -> Result<Workspace, ProviderError> {
        self.results.workspace(directory)
    }

    fn entries(&self, query: &EntriesQuery) -> Result<Listing, ProviderError> {
        self.results.entries(query)
    }

    fn entry(
        &self,
        repository: &str,
        key: &str,
        output: &Path,
    ) -> Result<Downloaded, ProviderError> {
        self.results.entry(repository, key, output)
    }

    fn commits(&self, _: &CommitsQuery) -> Result<CommitListing, ProviderError> {
        let listed = self
            .commits
            .iter()
            .map(|commit| history::provider::ListedCommit::new(commit.clone(), Vec::new()))
            .collect();
        Ok(CommitListing::new(listed, true, Cost::new(1, 1).unwrap()))
    }
}

#[test]
fn a_results_entry_without_a_twenty_commit_file_is_read_for_its_own_run() {
    let generated = Scenario::new(17, 4).generate();
    let newest = generated.commit(3);
    let provider = OnlyRuns {
        results: Results {
            entries: vec![(
                ListedEntry::new("run-3", "main", &newest.sha, newest.committed_at),
                vec![(
                    "budget-run.json",
                    serde_json::to_vec(&generated.runs[3]).unwrap(),
                )],
            )],
        },
        commits: generated.base.commits.clone(),
    };
    let store = Store::new(provider, Memory::default());
    let held = history::held(&store, &Unit::new("owner/repo")).unwrap();
    let shas: Vec<&str> = held
        .commits()
        .iter()
        .map(|commit| commit.sha.as_str())
        .collect();
    assert_eq!(shas, [newest.sha.as_str()]);
    assert_eq!(
        held.reach,
        history::Reach::Full,
        "one run is no 20-commit file"
    );
}

#[test]
fn a_measurements_folder_that_cannot_be_read_is_refused_naming_it() {
    let dir = tempfile::tempdir().unwrap();
    let generated = Scenario::new(19, 2).generate();
    let provider = OnlyRuns {
        results: Results {
            entries: Vec::new(),
        },
        commits: generated.base.commits.clone(),
    };
    let store = Store::new(provider, Memory::default());
    let blocked = dir.path().join("a-file");
    fs::write(&blocked, "not a folder").unwrap();
    let unit = Unit::new("owner/repo").measured(Measurements::Folder {
        path: blocked.clone(),
    });
    let error = history::held(&store, &unit).unwrap_err();
    assert!(error.reason.contains("cannot be read"), "{error}");
    assert!(error.reason.contains("a-file"), "{error}");

    let folder = dir.path().join("runs");
    fs::create_dir_all(folder.join("unreadable.json")).unwrap();
    let unit = Unit::new("owner/repo").measured(Measurements::Folder { path: folder });
    let error = history::held(&store, &unit).unwrap_err();
    assert!(error.reason.contains("unreadable.json"), "{error}");
}

/// A provider in process whose first listing it cuts short, recording each query.
struct CutShort {
    queries: std::sync::Arc<Mutex<Vec<Asked>>>,
    at: chrono::DateTime<Utc>,
}

/// The key a listing was asked after and the revision it was handed.
type Asked = (Option<String>, Option<String>);

impl Provider for CutShort {
    fn workspace(&self, _: &Path) -> Result<Workspace, ProviderError> {
        Err(ProviderError::new("no checkout"))
    }

    fn entries(&self, query: &EntriesQuery) -> Result<Listing, ProviderError> {
        if query.artifact != "budget-results" {
            return Ok(Listing::new(
                Vec::new(),
                true,
                Some("none".into()),
                Cost::new(1, 0).unwrap(),
            ));
        }
        let mut queries = self.queries.lock().unwrap();
        queries.push((query.after.clone(), query.revision.clone()));
        let entry = |key: &str| ListedEntry::new(key, "feature", key, self.at);
        Ok(if queries.len() == 1 {
            Listing::new(
                vec![entry("e3")],
                false,
                Some("partial".into()),
                Cost::new(1, 1).unwrap(),
            )
        } else {
            Listing::new(
                vec![entry("e3"), entry("e2"), entry("e1")],
                true,
                Some("whole".into()),
                Cost::new(1, 1).unwrap(),
            )
        })
    }

    fn entry(&self, _: &str, _: &str, _: &Path) -> Result<Downloaded, ProviderError> {
        Err(ProviderError::new("no entry"))
    }

    fn commits(&self, _: &CommitsQuery) -> Result<CommitListing, ProviderError> {
        Ok(CommitListing::new(Vec::new(), true, Cost::default()))
    }
}

#[test]
fn a_listing_cut_short_is_asked_again_from_where_the_last_whole_one_ended() {
    let queries = std::sync::Arc::new(Mutex::new(Vec::new()));
    let provider = CutShort {
        queries: std::sync::Arc::clone(&queries),
        at: Utc::now(),
    };
    let store = Store::new(provider, Memory::default());
    let unit = Unit::new("owner/repo");
    // Each look for a change's result lists the results; the first answer is cut short.
    for _ in 0..3 {
        assert!(
            history::change_result(&store, &unit, "e9")
                .unwrap()
                .is_none()
        );
    }
    assert_eq!(
        *queries.lock().unwrap(),
        [
            (None, None),
            (None, None),
            (Some("e3".to_owned()), Some("whole".to_owned())),
        ],
        "a cut-short listing moves neither the key asked after nor the revision"
    );
}

#[test]
fn takers_of_a_lapsed_host_claim_at_once_are_granted_it_one_at_most() {
    let dir = tempfile::tempdir().unwrap();
    let hung = HostCache::new(dir.path());
    assert!(matches!(
        hung.claim("k", 0, None).unwrap(),
        ClaimState::Granted { .. }
    ));
    std::thread::sleep(Duration::from_millis(20));
    let start = std::sync::Barrier::new(8);
    let granted: usize = std::thread::scope(|scope| {
        let takers: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    let cache = HostCache::new(dir.path());
                    start.wait();
                    matches!(
                        cache.claim("k", 15, None).unwrap(),
                        ClaimState::Granted { .. }
                    )
                })
            })
            .collect();
        takers
            .into_iter()
            .map(|taker| usize::from(taker.join().unwrap()))
            .sum()
    });
    assert_eq!(granted, 1);
}

#[test]
fn changes_remembered_at_once_by_several_programs_are_all_kept() {
    let dir = tempfile::tempdir().unwrap();
    let changes: Vec<String> = (0..8).map(|at| format!("change-{at}")).collect();
    std::thread::scope(|scope| {
        for change in &changes {
            let dir = dir.path();
            scope.spawn(move || {
                let store = Store::new(Asking(Recorder::default()), HostCache::new(dir));
                let found = history::change_result(&store, &Unit::new("owner/repo"), change);
                assert!(found.unwrap().is_none());
            });
        }
    });
    let store = Store::new(Asking(Recorder::default()), HostCache::new(dir.path()));
    let refreshed = history::refresh(&store, &[Unit::new("owner/repo")]).unwrap();
    let mut waiting = refreshed[0].waiting.clone();
    waiting.sort();
    assert_eq!(waiting, changes);
}

/// A provider in process for a quiet host whose first listing of commits it cuts short.
struct CommitsCutShort {
    commits: Vec<history::Commit>,
    queries: std::sync::Arc<Mutex<Vec<Option<String>>>>,
}

impl Provider for CommitsCutShort {
    fn workspace(&self, _: &Path) -> Result<Workspace, ProviderError> {
        Err(ProviderError::new("no checkout"))
    }

    fn entries(&self, _: &EntriesQuery) -> Result<Listing, ProviderError> {
        Ok(Listing::new(Vec::new(), true, None, Cost::default()))
    }

    fn entry(&self, _: &str, _: &str, _: &Path) -> Result<Downloaded, ProviderError> {
        Err(ProviderError::new("no entry"))
    }

    fn commits(&self, query: &CommitsQuery) -> Result<CommitListing, ProviderError> {
        let mut queries = self.queries.lock().unwrap();
        queries.push(query.after.clone());
        let listed = |count: usize| {
            self.commits
                .iter()
                .take(count)
                .map(|commit| history::provider::ListedCommit::new(commit.clone(), Vec::new()))
                .collect()
        };
        Ok(if queries.len() == 1 {
            CommitListing::new(listed(1), false, Cost::new(1, 1).unwrap())
        } else {
            CommitListing::new(listed(self.commits.len()), true, Cost::new(1, 1).unwrap())
        })
    }
}

#[test]
fn a_commit_listing_cut_short_is_asked_again_from_where_the_last_whole_one_ended() {
    let dir = tempfile::tempdir().unwrap();
    let generated = Scenario::new(23, 3).generate();
    let folder = dir.path().join("runs");
    for (at, run) in generated.runs.iter().enumerate() {
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join(format!("{at}.json")),
            serde_json::to_vec(run).unwrap(),
        )
        .unwrap();
    }
    let queries = std::sync::Arc::new(Mutex::new(Vec::new()));
    let provider = CommitsCutShort {
        commits: generated.base.commits.clone(),
        queries: std::sync::Arc::clone(&queries),
    };
    let store = Store::new(provider, Memory::default());
    let unit = Unit::new("owner/repo").measured(Measurements::Folder { path: folder });
    // The first listing holds only the newest commit; the older runs' commits are missing,
    // so the read lists again, from the start, and holds all three.
    let held = history::held(&store, &unit).unwrap();
    assert_eq!(held.commits().len(), 3);
    assert_eq!(*queries.lock().unwrap(), [None, None]);
    history::held(&store, &unit).unwrap();
    assert_eq!(
        queries.lock().unwrap().len(),
        2,
        "a whole listing covers every run"
    );
}

#[test]
fn a_damaged_listing_summary_or_list_of_changes_is_recovered_without_downloading() {
    let mut scenario = Scenario::new(31, 6);
    scenario.budgets.push(BudgetScenario::new("b", 5.0, 1.0));
    let generated = scenario.generate();
    let memory = Memory::default();
    let store = Store::new(Serving::newest(&generated), memory.clone());
    let unit = Unit::new("owner/repo");
    let held = history::held(&store, &unit).unwrap();
    let spent = store.spent();
    assert_eq!(
        spent,
        Cost::new(4, 4).unwrap(),
        "the three listings and one download"
    );

    // A damaged summary is worked out again from the entry held, asking nothing.
    memory.damage("v1/summary/owner/repo/only");
    assert_eq!(history::held(&store, &unit).unwrap(), held);
    assert_eq!(store.spent(), spent);

    // A damaged listing is listed again, whole, with the results' as a first look lists
    // them; the entry held is not downloaded again.
    memory.damage("v1/listing/owner/repo/budget-history");
    assert_eq!(history::held(&store, &unit).unwrap(), held);
    let relisted = store.spent().since(spent);
    assert_eq!((relisted.requests(), relisted.charged()), (3, 3));

    // A damaged list of changes waiting for a result is forgotten, as a cache that lost it
    // would: the change is remembered again the next time it is asked about.
    assert!(
        history::change_result(&store, &unit, "waiting")
            .unwrap()
            .is_none()
    );
    memory.damage("v1/pending/owner/repo/changes");
    let refreshed = history::refresh(&store, std::slice::from_ref(&unit)).unwrap();
    assert!(refreshed[0].waiting.is_empty());
    assert!(
        history::change_result(&store, &unit, "waiting")
            .unwrap()
            .is_none()
    );
    let refreshed = history::refresh(&store, std::slice::from_ref(&unit)).unwrap();
    assert_eq!(refreshed[0].waiting, ["waiting"]);
}

#[test]
fn a_stored_listing_summary_or_derived_file_that_reads_but_does_not_hold_together_is_recovered() {
    let mut scenario = Scenario::new(31, 6);
    scenario.budgets.push(BudgetScenario::new("b", 5.0, 1.0));
    let generated = scenario.generate();
    let memory = Memory::default();
    let store = Store::new(Serving::newest(&generated), memory.clone());
    let unit = Unit::new("owner/repo");
    let held = history::held(&store, &unit).unwrap();
    let spent = store.spent();

    // A summary whose contents were damaged, its seal kept, here to cover nothing, is
    // worked out again from the entry held, asking nothing.
    let summary_key = "v1/summary/owner/repo/only";
    let summary = memory.value(summary_key);
    memory.alter(summary_key, |summary| {
        summary["runs"] = serde_json::json!([]);
        summary["commits"] = serde_json::json!([]);
    });
    history::refresh(&store, std::slice::from_ref(&unit)).unwrap();
    assert_eq!(memory.value(summary_key), summary, "worked out again");
    assert_eq!(history::held(&store, &unit).unwrap(), held);

    // A derived file naming one commit twice is rebuilt, asking nothing.
    let derived_key = "v1/derived/owner/repo/main";
    let derived = memory.value(derived_key);
    memory.alter_derived(derived_key, |derived| {
        let first = derived["commits"][0].clone();
        derived["commits"].as_array_mut().unwrap().push(first);
    });
    assert_eq!(history::held(&store, &unit).unwrap(), held);
    assert_eq!(memory.value(derived_key), derived, "rebuilt");

    // So is one holding a blank address for a run, or a blank id for its newest run, which
    // no run saved could have given.
    memory.alter_derived(derived_key, |derived| {
        derived["run_urls"][0] = serde_json::json!(" ");
    });
    assert_eq!(history::held(&store, &unit).unwrap(), held);
    assert_eq!(
        memory.value(derived_key),
        derived,
        "a blank address rebuilt"
    );
    memory.alter_derived(derived_key, |derived| {
        derived["newest"]["run_id"] = serde_json::json!("");
    });
    assert_eq!(history::held(&store, &unit).unwrap(), held);
    assert_eq!(
        memory.value(derived_key),
        derived,
        "a blank newest id rebuilt"
    );
    assert_eq!(
        store.spent().since(spent).requests(),
        3,
        "the refresh's three listings alone"
    );

    // A listing naming an entry with no key is listed again, whole, and the entry held is not
    // downloaded again.
    let before = store.spent();
    let listing_key = "v1/listing/owner/repo/budget-history";
    memory.alter(listing_key, |listing| {
        listing["entries"][0]["key"] = serde_json::json!("");
    });
    assert_eq!(history::held(&store, &unit).unwrap(), held);
    let relisted: serde_json::Value =
        serde_json::from_slice(&memory.value(listing_key).unwrap()).unwrap();
    assert_eq!(relisted["entries"][0]["key"], "only", "listed again");
    let relisted = store.spent().since(before);
    assert_eq!((relisted.requests(), relisted.charged()), (3, 3));
    assert_eq!(
        store.spent().since(spent).requests(),
        6,
        "the refresh's three listings and these three alone"
    );
}

#[test]
fn a_folder_run_replaced_under_its_own_name_is_read_anew() {
    let dir = tempfile::tempdir().unwrap();
    let mut scenario = Scenario::new(41, 3);
    scenario.budgets.push(BudgetScenario::new("b", 5.0, 1.0));
    let generated = scenario.generate();
    let folder = dir.path().join("runs");
    fs::create_dir_all(&folder).unwrap();
    for (at, run) in generated.runs.iter().enumerate() {
        fs::write(
            folder.join(format!("{at}.json")),
            serde_json::to_vec(run).unwrap(),
        )
        .unwrap();
    }
    let provider = || OnlyRuns {
        results: Results {
            entries: Vec::new(),
        },
        commits: generated.base.commits.clone(),
    };
    let store = Store::new(provider(), Memory::default());
    let unit = Unit::new("owner/repo").measured(Measurements::Folder {
        path: folder.clone(),
    });
    let before = history::held(&store, &unit).unwrap();

    // The run of 0.json is saved again with another reading, under the same name.
    let mut run = serde_json::to_value(&generated.runs[0]).unwrap();
    let actual = run["results"]["results"][0]["actual"].as_f64().unwrap();
    run["results"]["results"][0]["actual"] = serde_json::json!(actual + 100.0);
    fs::write(folder.join("0.json"), serde_json::to_vec(&run).unwrap()).unwrap();

    let after = history::held(&store, &unit).unwrap();
    assert_ne!(after, before, "the replaced run is read");
    let fresh = Store::new(provider(), Memory::default());
    assert_eq!(after, history::held(&fresh, &unit).unwrap());
}

#[test]
fn a_damaged_list_of_commits_is_listed_again() {
    let dir = tempfile::tempdir().unwrap();
    let generated = Scenario::new(37, 3).generate();
    let folder = dir.path().join("runs");
    fs::create_dir_all(&folder).unwrap();
    for (at, run) in generated.runs.iter().enumerate() {
        fs::write(
            folder.join(format!("{at}.json")),
            serde_json::to_vec(run).unwrap(),
        )
        .unwrap();
    }
    let memory = Memory::default();
    let provider = OnlyRuns {
        results: Results {
            entries: Vec::new(),
        },
        commits: generated.base.commits.clone(),
    };
    let store = Store::new(provider, memory.clone());
    let unit = Unit::new("owner/repo").measured(Measurements::Folder { path: folder });
    let held = history::held(&store, &unit).unwrap();
    assert_eq!(held.commits().len(), 3);
    let spent = store.spent();
    memory.damage("v1/commits/owner/repo/main");
    assert_eq!(history::held(&store, &unit).unwrap(), held);
    assert_eq!(store.spent().since(spent).requests(), 1, "listed once more");

    // One that reads but names a commit twice is listed again too.
    let spent = store.spent();
    memory.alter("v1/commits/owner/repo/main", |stored| {
        let first = stored["commits"][0].clone();
        stored["commits"].as_array_mut().unwrap().push(first);
    });
    assert_eq!(history::held(&store, &unit).unwrap(), held);
    assert_eq!(store.spent().since(spent).requests(), 1, "listed once more");
}

#[test]
fn the_user_file_states_history_keys_the_project_file_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let user = dir.path().join("user");
    fs::create_dir_all(user.join("onebudgetspec")).unwrap();
    fs::write(
        user.join("onebudgetspec/config.yaml"),
        "provider: [from-user]\ncache: {command: [user-cache]}\n",
    )
    .unwrap();
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("onebudgetspec.yaml"), "cache: {from: host}\n").unwrap();
    let environment = [("XDG_CONFIG_HOME", user.to_str().unwrap())];
    let resolved = config::resolve(&sources(&project, &environment, &[])).unwrap();
    assert_eq!(resolved.history().provider.program(), "from-user");
    assert_eq!(
        resolved.history().cache,
        CacheChoice::Host,
        "the project file wins"
    );
}

/// A cache in memory that grants claims, counts their releases, and keeps nothing put.
#[derive(Default)]
struct Unwritable {
    releases: std::sync::Arc<Mutex<usize>>,
}

impl Cache for Unwritable {
    fn get(&self, _: &str) -> Result<Option<Vec<u8>>, CacheError> {
        Ok(None)
    }

    fn put(&self, _: &str, _: &[u8]) -> Result<(), CacheError> {
        Err(CacheError::new("the disk is full"))
    }

    fn claim(&self, _: &str, _: u64, _: Option<&Mark>) -> Result<ClaimState, CacheError> {
        Ok(ClaimState::Granted {
            claim: Mark::new("mine").unwrap(),
        })
    }

    fn release(&self, _: &str, _: &Mark) -> Result<(), CacheError> {
        *self.releases.lock().unwrap() += 1;
        Ok(())
    }
}

#[test]
fn an_answer_the_cache_cannot_keep_is_an_error_and_its_claim_is_released() {
    let cache = Unwritable::default();
    let releases = std::sync::Arc::clone(&cache.releases);
    let generated = Scenario::new(41, 2).generate();
    let store = Store::new(Serving::newest(&generated), cache);
    let error = history::held(&store, &Unit::new("owner/repo")).unwrap_err();
    assert!(error.reason.contains("the disk is full"), "{error}");
    assert_eq!(
        *releases.lock().unwrap(),
        1,
        "the listing's claim is given up"
    );
}

/// The mark `text`, which is never empty here.
fn mark(text: &str) -> Mark {
    Mark::new(text).unwrap()
}

/// A program that appends each request it reads, one per line, to the file its argument
/// names, and gives each operation of either protocol a valid answer.
const RECORDER: &str = r#"
import { appendFileSync } from "node:fs";
const answers = {
  workspace: { repository: "owner/repo", head_sha: "abc", head_ref: "main", clean: true },
  entries: { entries: [], complete: true, unchanged: false, cost: { requests: 1, charged: 1 } },
  entry: { files: [], cost: { requests: 1, charged: 1 } },
  commits: { commits: [], complete: true, cost: { requests: 1, charged: 1 } },
  get: {},
  put: {},
  claim: { state: "unsupported" },
  release: {},
};
let body = "";
process.stdin.on("data", (chunk) => (body += chunk));
process.stdin.on("end", () => {
  appendFileSync(process.argv[2], `${body}\n`);
  process.stdout.write(JSON.stringify(answers[JSON.parse(body).op]));
});
"#;

#[test]
fn provider_and_cache_programs_receive_each_request_whole_as_their_protocols_state_it() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("recorder.mjs");
    fs::write(&script, RECORDER).unwrap();
    let log = dir.path().join("requests.jsonl");
    let command = Program::new(vec![
        "node".into(),
        script.to_string_lossy().into_owned(),
        log.to_string_lossy().into_owned(),
    ])
    .unwrap();
    let provider = ProgramProvider::new(command.clone());
    let text = |path: &Path| path.to_str().unwrap().to_owned();

    provider.workspace(dir.path()).unwrap();
    let mut entries = EntriesQuery::new("owner/repo", "budget-results");
    provider.entries(&entries).unwrap();
    entries.after = Some("key-9".into());
    entries.revision = Some("rev-1".into());
    provider.entries(&entries).unwrap();
    let newest = EntriesQuery::new("owner/repo", "budget-history-rolling");
    let newest = newest.at_most(std::num::NonZeroU32::new(100).unwrap());
    provider.entries(&newest).unwrap();
    let output = dir.path().join("entry");
    provider.entry("owner/repo", "key-9", &output).unwrap();
    let mut commits = CommitsQuery::new("owner/repo", "trunk");
    provider.commits(&commits).unwrap();
    commits.after = Some("abc".into());
    commits.since = Some("2026-01-02T03:04:05Z".parse().unwrap());
    commits.directory = Some(dir.path().to_path_buf());
    provider.commits(&commits).unwrap();

    let cache = ProgramCache::new(command);
    assert_eq!(cache.get("k").unwrap(), None);
    cache.put("k", b"Ma").unwrap();
    assert_eq!(cache.claim("k", 15, None).unwrap(), ClaimState::Unsupported);
    assert_eq!(
        cache.claim("k", 15, Some(&mark("m"))).unwrap(),
        ClaimState::Unsupported
    );
    cache.release("k", &mark("m")).unwrap();

    let recorded: Vec<serde_json::Value> = fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let expected = [
        serde_json::json!({"op": "workspace", "directory": text(dir.path())}),
        serde_json::json!({"op": "entries", "repository": "owner/repo", "artifact": "budget-results"}),
        serde_json::json!({
            "op": "entries", "repository": "owner/repo", "artifact": "budget-results",
            "after": "key-9", "revision": "rev-1",
        }),
        serde_json::json!({
            "op": "entries", "repository": "owner/repo", "artifact": "budget-history-rolling",
            "newest": 100,
        }),
        serde_json::json!({"op": "entry", "repository": "owner/repo", "key": "key-9", "output": text(&output)}),
        serde_json::json!({"op": "commits", "repository": "owner/repo", "base_ref": "trunk"}),
        serde_json::json!({
            "op": "commits", "repository": "owner/repo", "base_ref": "trunk", "after": "abc",
            "since": "2026-01-02T03:04:05Z", "directory": text(dir.path()),
        }),
        serde_json::json!({"op": "get", "key": "k"}),
        serde_json::json!({"op": "put", "key": "k", "value": "TWE="}),
        serde_json::json!({"op": "claim", "key": "k", "seconds": 15}),
        serde_json::json!({"op": "claim", "key": "k", "seconds": 15, "claim": "m"}),
        serde_json::json!({"op": "release", "key": "k", "claim": "m"}),
    ];
    assert_eq!(recorded, expected);
}

/// A program written for an earlier release, which refuses a request field it does not know
/// as `serde`'s `deny_unknown_fields` does.
const BEFORE_NEWEST: &str = r#"
let body = "";
process.stdin.on("data", (chunk) => (body += chunk));
process.stdin.on("end", () => {
  const request = JSON.parse(body);
  if (request.artifact === "broken" || "newest" in request) {
    const what = request.artifact === "broken" ? "the host is down" : "unknown field `newest`, expected one of `op`, `repository`";
    process.stderr.write(what);
    process.exit(1);
  }
  const entries = ["b", "a"].map((key) => ({ key, ref: "main", head_sha: key, created_at: "2026-01-01T00:00:00Z" }));
  process.stdout.write(JSON.stringify({ entries, complete: true, cost: { requests: 1, charged: 1 } }));
});
"#;

#[test]
fn a_provider_that_knows_no_newest_is_asked_for_the_whole_listing_and_any_other_refusal_stands() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("before-newest.mjs");
    fs::write(&script, BEFORE_NEWEST).unwrap();
    let command = Program::new(vec!["node".into(), script.to_string_lossy().into_owned()]);
    let provider = ProgramProvider::new(command.unwrap());
    let newest = |artifact: &str| {
        let query = EntriesQuery::new("owner/repo", artifact);
        provider.entries(&query.at_most(std::num::NonZeroU32::new(1).unwrap()))
    };
    let listing = newest("budget-history-rolling").unwrap();
    assert!(listing.complete);
    let keys: Vec<&str> = listing.entries.iter().map(|e| e.key.as_str()).collect();
    assert_eq!(keys, ["b", "a"]);
    let error = newest("broken").unwrap_err();
    assert!(error.to_string().contains("the host is down"), "{error}");
}

#[test]
fn a_claim_too_long_to_say_until_when_is_refused_and_leaves_the_key_free() {
    let dir = tempfile::tempdir().unwrap();
    let cache = HostCache::new(dir.path());
    let error = cache.claim("k", u64::MAX, None).unwrap_err();
    assert!(error.reason.contains("too long"), "{error}");
    let ClaimState::Granted { claim } = cache.claim("k", 15, None).unwrap() else {
        panic!("the refused claim left the key free")
    };
    let error = cache.claim("k", u64::MAX, Some(&claim)).unwrap_err();
    assert!(error.reason.contains("too long"), "{error}");
    cache.release("k", &claim).unwrap();
}

#[test]
fn keys_a_file_system_would_merge_refuse_or_hide_are_kept_apart_in_the_host_directory() {
    let dir = tempfile::tempdir().unwrap();
    let cache = HostCache::new(dir.path());
    let long = "k".repeat(400);
    let keys = [
        ".".to_owned(),
        "..".to_owned(),
        ".hidden".to_owned(),
        "../escape".to_owned(),
        format!("{long}/one"),
        format!("{long}/two"),
        "é/ünicode".to_owned(),
        // Windows drops a trailing dot or space, so these would be `k` or `.`.
        "k".to_owned(),
        "k.".to_owned(),
        "k..".to_owned(),
        "k ".to_owned(),
        // A disk that folds letter case holds these in one file.
        "A".to_owned(),
        "a".to_owned(),
        "Key".to_owned(),
        "kEY".to_owned(),
        // Windows names devices by these, in any case and with any extension.
        "CON".to_owned(),
        "con".to_owned(),
        "NUL".to_owned(),
        "nul.json".to_owned(),
        "PRN".to_owned(),
        "aux".to_owned(),
        "COM1".to_owned(),
        "lpt9".to_owned(),
        "CONIN$".to_owned(),
    ];
    for (at, key) in keys.iter().enumerate() {
        cache.put(key, at.to_string().as_bytes()).unwrap();
    }
    for (at, key) in keys.iter().enumerate() {
        assert_eq!(
            cache.get(key).unwrap(),
            Some(at.to_string().into_bytes()),
            "{key}"
        );
    }
    let values = dir.path().join("layout-1").join("values");
    let names: Vec<String> = fs::read_dir(&values)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), keys.len(), "one file per key: {names:?}");
    for name in &names {
        assert!(!name.starts_with('.'), "{name} is hidden");
        assert!(name.len() <= 180, "{name} is too long for a file system");
        assert!(
            !name.ends_with(['.', ' ']),
            "{name} would lose its end on Windows"
        );
    }
    // What a disk that folds case, or Windows, would make of each name stays distinct.
    let mut folded: Vec<String> = names
        .iter()
        .map(|name| name.to_lowercase().trim_end_matches(['.', ' ']).to_owned())
        .collect();
    folded.sort();
    folded.dedup();
    assert_eq!(
        folded.len(),
        names.len(),
        "names that fold together: {names:?}"
    );
    for name in &names {
        let stem = name.split('.').next().unwrap_or_default().to_lowercase();
        let device = matches!(
            stem.as_str(),
            "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
        ) || ((stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
        assert!(!device, "{name} is a device's name on Windows");
    }
    let outside: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(outside, ["layout-1"], "nothing escapes the layout");
}

#[test]
fn a_value_is_replaced_while_another_reader_has_its_file_open() {
    let dir = tempfile::tempdir().unwrap();
    let cache = HostCache::new(dir.path());
    cache.put("k", b"old").unwrap();
    let file = dir.path().join("layout-1").join("values").join("k");
    // Held open as another process reading the cache would, and let go a moment later:
    // Windows refuses to replace it until then, and the put waits rather than failing.
    let reader = fs::File::open(&file).unwrap();
    let letting_go = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        drop(reader);
    });
    cache.put("k", b"new").unwrap();
    letting_go.join().unwrap();
    assert_eq!(cache.get("k").unwrap(), Some(b"new".to_vec()));
}

/// A program that answers `{}` and exits without reading its request, after writing
/// `stderr` to its standard error and exiting with `status`.
fn unread(dir: &Path, name: &str, stderr: &str, status: i32) -> Vec<String> {
    let path = dir.join(format!("{name}.mjs"));
    fs::write(
        &path,
        format!(
            "process.stderr.write({stderr:?}, () => {{ process.stdout.write('{{}}', () => process.exit({status})); }});"
        ),
    )
    .unwrap();
    vec!["node".into(), path.to_string_lossy().into_owned()]
}

#[test]
fn a_program_that_answers_without_reading_its_request_is_heard_and_its_stderr_is_cut_to_its_end() {
    let dir = tempfile::tempdir().unwrap();
    // A request far larger than a pipe holds: the program has gone before it is all sent.
    let large = vec![7_u8; 4 << 20];
    let quick = ProgramCache::new(Program::new(unread(dir.path(), "quick", "", 0)).unwrap());
    assert_eq!(quick.put("k", &large), Ok(()));

    // Only the last 2,000 characters of a long diagnostic are kept.
    let said = format!("FIRST{}LAST", "x".repeat(5_000));
    let failing = ProgramCache::new(Program::new(unread(dir.path(), "failing", &said, 1)).unwrap());
    let error = failing.put("k", &large).unwrap_err();
    assert!(error.reason.contains("LAST"), "{error}");
    assert!(!error.reason.contains("FIRST"), "the start is cut");
    assert!(error.reason.contains(&"x".repeat(1_996)), "{error}");
    assert!(!error.reason.contains(&"x".repeat(1_997)), "kept to 2,000");
}

#[test]
fn a_change_whose_result_arrives_unreadable_or_of_another_commit_is_still_waiting() {
    let generated = Scenario::new(43, 3).generate();
    let run = serde_json::to_vec(&generated.runs[2]).unwrap();
    let mut invalid = generated.runs[2].clone();
    invalid.run.attempt = 0;
    let at = generated.commit(2).committed_at;
    let entry = |key: &str, head: &str| ListedEntry::new(key, "feature", head, at);
    let memory = Memory::default();
    let unit = Unit::new("owner/repo");
    let changes = ["a1", "a2", "a3", "a4"];
    let empty = Store::new(
        Results {
            entries: Vec::new(),
        },
        memory.clone(),
    );
    for change in changes {
        assert!(
            history::change_result(&empty, &unit, change)
                .unwrap()
                .is_none()
        );
    }

    // Each has an entry now, but none holds a valid run of its own commit.
    let arrived = Store::new(
        Results {
            entries: vec![
                (
                    entry("no-run", "a1"),
                    vec![("rolling-history.json", b"{}".to_vec())],
                ),
                (
                    entry("not-json", "a2"),
                    vec![("budget-run.json", b"{".to_vec())],
                ),
                (
                    entry("invalid", "a3"),
                    vec![("budget-run.json", serde_json::to_vec(&invalid).unwrap())],
                ),
                (entry("other", "a4"), vec![("budget-run.json", run)]),
            ],
        },
        memory.clone(),
    );
    let refreshed = history::refresh(&arrived, std::slice::from_ref(&unit)).unwrap();
    assert!(refreshed[0].found.is_empty(), "{:?}", refreshed[0].found);
    assert_eq!(refreshed[0].waiting, changes);
    // Still remembered: the next refresh looks for every one of them again.
    let again = history::refresh(&arrived, std::slice::from_ref(&unit)).unwrap();
    assert_eq!(again[0].waiting, changes);
}

#[test]
fn a_compact_history_that_is_not_one_is_held_as_rejected_and_never_downloaded_again() {
    let generated = Scenario::new(47, 4).generate();
    let mut serving = Serving::newest(&generated);
    serving.pack = b"{ not a compact history".to_vec();
    let store = Store::new(serving, Memory::default());
    let unit = Unit::new("owner/repo");
    let held = history::held(&store, &unit).unwrap();
    assert!(held.budgets.is_empty() && held.commits().is_empty());
    assert_eq!(held.rejected.len(), 1, "{:?}", held.rejected);
    assert_eq!(held.rejected[0].name, format!("only/{PACK_FILE}"));
    let spent = store.spent();
    assert_eq!(history::held(&store, &unit).unwrap(), held);
    assert_eq!(store.spent(), spent, "held from the cache, asking nothing");
}

#[test]
fn an_expired_entry_never_held_is_passed_over_for_histories_and_results_alike() {
    let generated = Scenario::new(53, 4).generate();
    let mut serving = Serving::newest(&generated);
    serving.entry.expired = true;
    let store = Store::new(serving, Memory::default());
    let held = history::held(&store, &Unit::new("owner/repo")).unwrap();
    assert!(held.budgets.is_empty() && held.commits().is_empty());
    assert_eq!(held.rejected, []);

    let newest = generated.commit(3);
    let mut expired = ListedEntry::new("gone", "main", &newest.sha, newest.committed_at);
    expired.expired = true;
    let results = Results {
        entries: vec![(
            expired,
            vec![(
                "budget-run.json",
                serde_json::to_vec(&generated.runs[3]).unwrap(),
            )],
        )],
    };
    let store = Store::new(results, Memory::default());
    let held = history::held(&store, &Unit::new("owner/repo")).unwrap();
    assert!(held.budgets.is_empty(), "the expired run is not downloaded");
    assert_eq!(
        store.spent().requests(),
        3,
        "the three listings, no download"
    );
}

#[test]
fn a_compact_history_held_before_its_entry_expired_is_still_read_and_never_downloaded_again() {
    let mut scenario = Scenario::new(59, 4);
    scenario.budgets.push(BudgetScenario::new("b", 5.0, 1.0));
    let generated = scenario.generate();
    let memory = Memory::default();
    let unit = Unit::new("owner/repo");
    let before = history::held(
        &Store::new(Serving::newest(&generated), memory.clone()),
        &unit,
    )
    .unwrap();
    assert!(!before.budgets.is_empty());

    // The host has since expired the entry, and its listing says so; what was fetched is kept.
    let mut serving = Serving::newest(&generated);
    serving.entry.expired = true;
    serving.pack = b"{ not downloaded again".to_vec();
    let store = Store::new(serving, memory);
    let refreshed = history::refresh(&store, std::slice::from_ref(&unit)).unwrap();
    assert_eq!(
        refreshed[0].cost.requests(),
        3,
        "the three listings, no download"
    );
    assert_eq!(history::held(&store, &unit).unwrap(), before);
}

#[test]
fn a_results_entry_held_before_it_expired_is_still_read_and_never_downloaded_again() {
    let generated = Scenario::new(61, 4).generate();
    let newest = generated.commit(3);
    let listed = ListedEntry::new("run-3", "main", &newest.sha, newest.committed_at);
    let run = serde_json::to_vec(&generated.runs[3]).unwrap();
    let memory = Memory::default();
    let unit = Unit::new("owner/repo");
    let provider = |entry: ListedEntry, files: Files| OnlyRuns {
        results: Results {
            entries: vec![(entry, files)],
        },
        commits: generated.base.commits.clone(),
    };
    let fresh = provider(listed.clone(), vec![("budget-run.json", run)]);
    let before = history::held(&Store::new(fresh, memory.clone()), &unit).unwrap();
    assert_eq!(before.commits().len(), 1, "its run is held");

    // The host has since expired the entry, and its listing says so; what was fetched is kept.
    let mut expired = listed;
    expired.expired = true;
    let store = Store::new(provider(expired, Vec::new()), memory);
    history::refresh(&store, std::slice::from_ref(&unit)).unwrap();
    assert_eq!(history::held(&store, &unit).unwrap(), before);
}

/// A provider in process serving entries of the compact history artifact, each its own
/// file, recording each download.
struct Histories {
    entries: Vec<(ListedEntry, Vec<u8>)>,
    downloads: Mutex<Vec<String>>,
}

impl Provider for Histories {
    fn workspace(&self, _: &Path) -> Result<Workspace, ProviderError> {
        Err(ProviderError::new("no checkout"))
    }

    fn entries(&self, query: &EntriesQuery) -> Result<Listing, ProviderError> {
        let entries = if query.artifact == "budget-history" {
            self.entries
                .iter()
                .map(|(entry, _)| entry.clone())
                .collect()
        } else {
            Vec::new()
        };
        Ok(Listing::new(entries, true, None, Cost::new(1, 1).unwrap()))
    }

    fn entry(&self, _: &str, key: &str, output: &Path) -> Result<Downloaded, ProviderError> {
        self.downloads.lock().unwrap().push(key.to_owned());
        let (_, pack) = self
            .entries
            .iter()
            .find(|(entry, _)| entry.key == key)
            .ok_or_else(|| ProviderError::new("no such entry"))?;
        fs::write(output.join(PACK_FILE), pack).unwrap();
        Ok(Downloaded::new(
            vec![PACK_FILE.into()],
            Cost::new(1, 1).unwrap(),
        ))
    }

    fn commits(&self, _: &CommitsQuery) -> Result<CommitListing, ProviderError> {
        Ok(CommitListing::new(Vec::new(), true, Cost::default()))
    }
}

#[test]
fn a_compact_history_saved_before_the_newest_one_s_oldest_run_is_never_downloaded() {
    let mut scenario = Scenario::new(67, 4);
    scenario.budgets.push(BudgetScenario::new("b", 5.0, 1.0));
    let generated = scenario.generate();
    let mut oldest_first = generated.base.commits.clone();
    oldest_first.reverse();
    let pack = pack_append(None, &generated.runs, &oldest_first).unwrap();
    let newest = &generated.base.commits[0];
    let oldest_run = chrono::DateTime::parse_from_rfc3339(&generated.runs[0].run.completed_at)
        .unwrap()
        .with_timezone(&Utc);
    // An older history of a commit the newest one does not hold, saved before its oldest
    // run: what it holds is older than any window reaches, so it is left where it is.
    let older = ListedEntry::new(
        "older",
        "main",
        "0000000000000000000000000000000000000000",
        oldest_run - chrono::Duration::days(1),
    );
    let provider = Histories {
        entries: vec![
            (
                ListedEntry::new("newest", "main", &newest.sha, newest.committed_at),
                serde_json::to_vec(&pack.history).unwrap(),
            ),
            (older, b"{ never downloaded".to_vec()),
        ],
        downloads: Mutex::new(Vec::new()),
    };
    let store = Store::new(provider, Memory::default());
    let held = history::held(&store, &Unit::new("owner/repo")).unwrap();
    assert!(!held.budgets.is_empty());
    assert_eq!(held.rejected, []);
    assert_eq!(
        store.spent().requests(),
        4,
        "the three listings and one download"
    );
}

#[test]
fn a_folder_holds_its_visible_json_files_whatever_their_case_and_none_when_it_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let mut scenario = Scenario::new(59, 3);
    scenario.budgets.push(BudgetScenario::new("b", 5.0, 1.0));
    let generated = scenario.generate();
    let provider = || OnlyRuns {
        results: Results {
            entries: Vec::new(),
        },
        commits: generated.base.commits.clone(),
    };
    let missing = Unit::new("owner/repo").measured(Measurements::Folder {
        path: dir.path().join("not-yet"),
    });
    let held = history::held(&Store::new(provider(), Memory::default()), &missing).unwrap();
    assert!(
        held.budgets.is_empty(),
        "a folder not yet made holds nothing"
    );

    let folder = dir.path().join("runs");
    fs::create_dir_all(&folder).unwrap();
    let saved = |at: usize| serde_json::to_vec(&generated.runs[at]).unwrap();
    fs::write(folder.join("0.json"), saved(0)).unwrap();
    fs::write(folder.join("1.JSON"), saved(1)).unwrap();
    fs::write(folder.join(".2.json"), saved(2)).unwrap();
    fs::write(folder.join("2.json.bak"), saved(2)).unwrap();
    fs::write(folder.join("notes.txt"), "not a run").unwrap();
    let unit = Unit::new("owner/repo").measured(Measurements::Folder { path: folder });
    let held = history::held(&Store::new(provider(), Memory::default()), &unit).unwrap();
    let budget = &held.budgets[0];
    let measured: Vec<String> = held
        .measurements(budget)
        .into_iter()
        .map(|measurement| measurement.commit.sha)
        .collect();
    assert_eq!(
        measured,
        [
            generated.commit(0).sha.clone(),
            generated.commit(1).sha.clone()
        ],
        "only 0.json and 1.JSON are runs"
    );
}

/// A cache in memory that grants claims and fails every release, counting them.
#[derive(Default)]
struct Unreleasable {
    values: Memory,
    releases: std::sync::Arc<Mutex<usize>>,
}

impl Cache for Unreleasable {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, CacheError> {
        self.values.get(key)
    }

    fn put(&self, key: &str, value: &[u8]) -> Result<(), CacheError> {
        self.values.put(key, value)
    }

    fn claim(&self, _: &str, _: u64, _: Option<&Mark>) -> Result<ClaimState, CacheError> {
        Ok(ClaimState::Granted {
            claim: Mark::new("mine").unwrap(),
        })
    }

    fn release(&self, _: &str, _: &Mark) -> Result<(), CacheError> {
        *self.releases.lock().unwrap() += 1;
        Err(CacheError::new("the cache is gone"))
    }
}

#[test]
fn a_release_that_fails_leaves_the_answer_and_the_changes_waiting_kept() {
    let cache = Unreleasable::default();
    let releases = std::sync::Arc::clone(&cache.releases);
    let generated = Scenario::new(61, 3).generate();
    let store = Store::new(Serving::newest(&generated), cache);
    let unit = Unit::new("owner/repo");
    let held = history::held(&store, &unit).unwrap();
    assert_eq!(held.commits().len(), 3);
    let fetched = *releases.lock().unwrap();
    assert!(fetched > 0, "each fetch tried to release its claim");

    assert!(
        history::change_result(&store, &unit, "waiting")
            .unwrap()
            .is_none()
    );
    assert!(*releases.lock().unwrap() > fetched, "and so did the change");
    let refreshed = history::refresh(&store, std::slice::from_ref(&unit)).unwrap();
    assert_eq!(refreshed[0].waiting, ["waiting"], "the change is kept");
    assert_eq!(history::held(&store, &unit).unwrap(), held);
}

#[test]
fn a_claim_stamp_with_an_empty_mark_is_nobody_s_and_its_holder_still_frees_the_key() {
    assert!(serde_json::from_str::<Mark>(r#""""#).is_err());
    assert_eq!(
        serde_json::from_str::<Mark>(r#""m""#).unwrap(),
        mark("m"),
        "a mark reads back as written"
    );
    assert_eq!(serde_json::to_string(&mark("m")).unwrap(), r#""m""#);

    let dir = tempfile::tempdir().unwrap();
    let holder = HostCache::new(dir.path());
    let ClaimState::Granted { claim } = holder.claim("k", 15, None).unwrap() else {
        panic!("granted")
    };
    let stamp = dir.path().join("layout-1").join("claims").join("k.claim");
    assert!(stamp.is_file(), "the claim is stamped");
    fs::write(
        &stamp,
        r#"{"claim": "", "expires_at": "2000-01-01T00:00:00Z"}"#,
    )
    .unwrap();
    // Read as no stamp: the holder cannot renew a claim the stamp does not name, and a
    // stamp that ran out long ago does not hand the live holder's lock to another.
    assert_eq!(
        holder.claim("k", 15, Some(&claim)).unwrap(),
        ClaimState::Held
    );
    let other = HostCache::new(dir.path());
    assert_eq!(other.claim("k", 15, None).unwrap(), ClaimState::Held);
    // Its holder's release still ends its lock, and the key is free again.
    holder.release("k", &claim).unwrap();
    assert!(freed_soon(&other, "k"), "released, the key is free again");
}

/// A derived file whose readings decode but hold a sample that no run could have given, or
/// whose encoding holds a number past 64 bits, is rebuilt from the entries held, asking
/// nothing, and the damaged samples are never read back.
#[test]
fn a_derived_file_with_impossible_samples_or_an_overflowing_number_is_rebuilt() {
    let mut scenario = Scenario::new(17, 6);
    let mut budget = BudgetScenario::new("sampled", 5.0, 1.0);
    budget.samples = 3;
    scenario.budgets.push(budget);
    let generated = scenario.generate();
    let memory = Memory::default();
    let store = Store::new(Serving::newest(&generated), memory.clone());
    let unit = Unit::new("owner/repo");
    let held = history::held(&store, &unit).unwrap();
    let derived_key = "v1/derived/owner/repo/main";
    let derived = memory.value(derived_key);
    let spent = store.spent();

    for (what, sample) in [
        ("a sample that is not a number", f64::NAN),
        ("a sample outside its range", f64::MAX),
    ] {
        memory.alter_derived(derived_key, |derived| {
            let reads = derived["budgets"][0]["reads"].as_array_mut().unwrap();
            let read = reads
                .iter_mut()
                .find(|read| read.get("sample_values").is_some())
                .expect("a reading with samples");
            read["sample_values"][0] = serde_json::json!(sample.to_bits());
        });
        assert_eq!(history::held(&store, &unit).unwrap(), held, "{what}");
        assert_eq!(memory.value(derived_key), derived, "{what} rebuilt");
    }

    // The first reading's position, written again as ten bytes that give the same value
    // but for a bit past 64, its record's length grown to hold them: a decoder dropping
    // that bit would read the file as it was.
    {
        let mut values = memory.0.lock().unwrap();
        let bytes = values.get_mut(derived_key).unwrap();
        let mut raw = Raw::of(bytes);
        let first = raw
            .readings
            .iter()
            .position(|byte| byte & 0x80 == 0)
            .unwrap()
            + 1;
        assert_eq!(first, 1, "a position of one byte");
        let mut overflowing = vec![raw.readings[0] | 0x80];
        overflowing.extend([0x80; 8]);
        overflowing.push(0x02);
        overflowing.extend_from_slice(&raw.readings[first..]);
        raw.readings = overflowing;
        *bytes = raw.bytes(0);
    }
    assert_eq!(history::held(&store, &unit).unwrap(), held);
    assert_eq!(
        memory.value(derived_key),
        derived,
        "an overflowing number rebuilt"
    );
    assert_eq!(store.spent().since(spent).requests(), 0, "asking nothing");
}

/// A held history of one budget with samples and links, its derived file, and the cache
/// that file is kept in, for a test to damage it and see it rebuilt.
struct DerivedCase {
    memory: Memory,
    store: Store,
    unit: Unit,
    held: Held,
    derived: Vec<u8>,
}

const DERIVED_KEY: &str = "v1/derived/owner/repo/main";

impl DerivedCase {
    fn new() -> Self {
        let mut scenario = Scenario::new(23, 6);
        let mut budget = BudgetScenario::new("sampled", 5.0, 1.0);
        budget.samples = 3;
        budget.link = true;
        scenario.budgets.push(budget);
        let generated = scenario.generate();
        let memory = Memory::default();
        let store = Store::new(Serving::newest(&generated), memory.clone());
        let unit = Unit::new("owner/repo");
        let held = history::held(&store, &unit).unwrap();
        let derived = memory.value(DERIVED_KEY).unwrap();
        Self {
            memory,
            store,
            unit,
            held,
            derived,
        }
    }

    /// Asserts the damaged file was read as none: rebuilt, asking nothing, as it was.
    fn rebuilt(&self, what: &str) {
        let spent = self.store.spent();
        assert_eq!(
            history::held(&self.store, &self.unit).unwrap(),
            self.held,
            "{what}"
        );
        assert_eq!(
            self.memory.value(DERIVED_KEY).unwrap(),
            self.derived,
            "{what} rebuilt"
        );
        assert_eq!(self.store.spent().since(spent).requests(), 0, "{what}");
    }
}

/// A change to a derived file's JSON view.
type Damage = fn(&mut serde_json::Value);

/// A derived file that decodes but holds what no run could have given is read as none and
/// rebuilt from the entries held.
#[test]
fn a_derived_file_holding_what_no_run_gives_is_rebuilt() {
    let case = DerivedCase::new();
    // Through the file's JSON view: what decodes but no run could have given.
    let damages: [(&str, Damage); 3] = [
        ("a commit with no hash", |derived| {
            derived["commits"][0]["sha"] = serde_json::json!("");
        }),
        ("a limit below 0", |derived| {
            derived["budgets"][0]["versions"][0]["threshold"] =
                serde_json::json!((-1.0f64).to_bits());
        }),
        ("a command with no program", |derived| {
            derived["budgets"][0]["versions"][0]["listed"]["command"] = serde_json::json!([]);
        }),
    ];
    for (what, damage) in damages {
        case.memory.alter_derived(DERIVED_KEY, damage);
        case.rebuilt(what);
    }
}

/// Where each part of a derived file's first reading begins, as `ReadDoc::write` lays it
/// out, for a test to damage one.
struct Layout {
    flags: u8,
    first_time: usize,
    url_text: usize,
    sample_values: usize,
}

impl Layout {
    fn of(readings: &[u8]) -> Self {
        assert!(
            readings[0] < 0x80 && readings[1] < 0x80,
            "one-byte position and version"
        );
        let flags = readings[2];
        assert_eq!(
            flags & 0x59,
            0x59,
            "a value, an end time, a link and sample values"
        );
        let first_time = 3 + 8;
        let times = [0x02u8, 0x04, 0x08]
            .iter()
            .filter(|flag| flags & **flag != 0)
            .count();
        let url = first_time + 12 * times;
        assert!(readings[url] < 0x80, "a short address");
        let url_text = url + 1;
        let label = url_text + usize::from(readings[url]);
        let samples = label + 1 + usize::from(readings[label]);
        let sample_values = if flags & 0x20 == 0 {
            samples
        } else {
            samples + 1 + 16
        };
        assert!(readings[sample_values] < 0x80, "a few sample values");
        Self {
            flags,
            first_time,
            url_text,
            sample_values,
        }
    }
}

/// A derived file of one budget taken apart as it is written: the JSON at its head, then
/// its one record's length, the record's kind, file, id and positions, its JSON, and its
/// readings.
#[derive(Clone)]
struct Raw {
    head: serde_json::Value,
    prefix: Vec<u8>,
    doc: serde_json::Value,
    readings: Vec<u8>,
}

/// A variable-length number at the start of `bytes`, and the bytes it takes.
fn number(bytes: &[u8]) -> (usize, usize) {
    let mut value = 0;
    for (index, byte) in bytes.iter().enumerate() {
        value |= usize::from(byte & 0x7f) << (7 * index);
        if byte & 0x80 == 0 {
            return (value, index + 1);
        }
    }
    panic!("a number cut short")
}

impl Raw {
    fn of(derived: &[u8]) -> Self {
        let length = usize::try_from(u64::from_le_bytes(derived[..8].try_into().unwrap())).unwrap();
        let head: serde_json::Value = serde_json::from_slice(&derived[8..8 + length]).unwrap();
        assert_eq!(head["records"], 1, "one budget");
        let rest = &derived[8 + length..];
        let record = usize::try_from(u64::from_le_bytes(rest[..8].try_into().unwrap())).unwrap();
        let body = &rest[8..];
        assert_eq!(body.len(), record, "one record ending the file");
        // Its kind, then its file and id as lengths and text, then its positions.
        let mut at = 1;
        for _ in 0..2 {
            let (text, taken) = number(&body[at..]);
            at += taken + text;
        }
        let (positions, taken) = number(&body[at..]);
        at += taken;
        for _ in 0..positions {
            at += number(&body[at..]).1;
        }
        let prefix = body[..at].to_vec();
        let (doc, taken) = number(&body[at..]);
        at += taken;
        Self {
            head,
            prefix,
            doc: serde_json::from_slice(&body[at..at + doc]).unwrap(),
            readings: body[at + doc..].to_vec(),
        }
    }

    /// The file it describes, its record's length stated `more` bytes longer than it is.
    fn bytes(&self, more: u64) -> Vec<u8> {
        let head = serde_json::to_vec(&self.head).unwrap();
        let doc = serde_json::to_vec(&self.doc).unwrap();
        let mut body = self.prefix.clone();
        let mut length = doc.len();
        loop {
            let low = u8::try_from(length & 0x7f).unwrap();
            length >>= 7;
            if length == 0 {
                body.push(low);
                break;
            }
            body.push(low | 0x80);
        }
        body.extend_from_slice(&doc);
        body.extend_from_slice(&self.readings);
        let mut bytes = (head.len() as u64).to_le_bytes().to_vec();
        bytes.extend_from_slice(&head);
        bytes.extend_from_slice(&(body.len() as u64 + more).to_le_bytes());
        bytes.extend_from_slice(&body);
        bytes
    }
}

/// A derived file whose bytes do not hold together, in its head, its record or a reading,
/// is read as none and rebuilt from the entries held.
#[test]
fn a_derived_file_whose_bytes_do_not_hold_together_is_rebuilt() {
    let case = DerivedCase::new();
    let raw = Raw::of(&case.derived);
    let readings = raw.readings.clone();
    let Layout {
        flags,
        first_time,
        url_text,
        sample_values,
    } = Layout::of(&readings);

    let write = |bytes: Vec<u8>| {
        case.memory
            .0
            .lock()
            .unwrap()
            .insert(DERIVED_KEY.to_owned(), bytes);
    };
    let with = |change: &dyn Fn(&mut Raw)| {
        let mut changed = raw.clone();
        change(&mut changed);
        changed
    };
    let at = |offset: usize, bytes: &[u8]| {
        with(&|raw| raw.readings[offset..offset + bytes.len()].copy_from_slice(bytes))
    };
    // Taken apart and put together again, it is read as it is, nothing rebuilt.
    write(raw.bytes(0));
    assert_eq!(history::held(&case.store, &case.unit).unwrap(), case.held);
    assert_eq!(case.memory.value(DERIVED_KEY), Some(raw.bytes(0)));
    let raw_damages: Vec<(&str, Vec<u8>)> = vec![
        ("a record past the end of the file", raw.bytes(5)),
        (
            "a byte after the last record",
            [raw.bytes(0), vec![0]].concat(),
        ),
        (
            "more records than the file holds",
            with(&|raw| raw.head["records"] = serde_json::json!(2)).bytes(0),
        ),
        (
            "more records than any file holds",
            with(&|raw| raw.head["records"] = serde_json::json!(usize::MAX)).bytes(0),
        ),
        (
            "more readings than the record could hold",
            with(&|raw| raw.doc["encoded"] = serde_json::json!(1_000_000)).bytes(0),
        ),
        (
            "a byte after a record's last reading",
            with(&|raw| raw.readings.push(0)).bytes(0),
        ),
        (
            "positions other than its readings'",
            with(&|raw| {
                let last = raw.prefix.len() - 1;
                raw.prefix[last] = raw.prefix[last].wrapping_add(1) & 0x7f;
            })
            .bytes(0),
        ),
        (
            "a kind no record is",
            with(&|raw| raw.prefix[0] = 7).bytes(0),
        ),
        ("a flag no reading writes", at(2, &[flags | 0x80]).bytes(0)),
        (
            "a time outside the calendar",
            at(first_time, &i64::MAX.to_le_bytes()).bytes(0),
        ),
        (
            "an address that is not http",
            at(url_text, b"ftpss").bytes(0),
        ),
        ("text that is not UTF-8", at(url_text, &[0xff]).bytes(0)),
        (
            "more sample values than are left",
            at(sample_values, &[0x7f]).bytes(0),
        ),
    ];
    for (what, bytes) in raw_damages {
        write(bytes);
        case.rebuilt(what);
    }
}

/// A provider in process serving each repository its own compact history entry.
struct ServingEach(HashMap<String, Serving>);

impl ServingEach {
    fn of(&self, repository: &str) -> Result<&Serving, ProviderError> {
        self.0
            .get(repository)
            .ok_or_else(|| ProviderError::new(format!("no repository {repository}")))
    }
}

impl Provider for ServingEach {
    fn workspace(&self, _: &Path) -> Result<Workspace, ProviderError> {
        Err(ProviderError::new("no checkout"))
    }

    fn entries(&self, query: &EntriesQuery) -> Result<Listing, ProviderError> {
        self.of(&query.repository)?.entries(query)
    }

    fn entry(
        &self,
        repository: &str,
        key: &str,
        output: &Path,
    ) -> Result<Downloaded, ProviderError> {
        self.of(repository)?.entry(repository, key, output)
    }

    fn commits(&self, query: &CommitsQuery) -> Result<CommitListing, ProviderError> {
        self.of(&query.repository)?.commits(query)
    }
}

/// Two repositories' histories, of 30 budgets and of 12, and a window covering both.
fn two_repositories() -> (Vec<onebudgetspec_core::testing::Generated>, Span) {
    let generate = |repository: &str, seed: u64, budgets: usize| {
        let mut scenario = Scenario::new(seed, 24);
        scenario.repository = repository.into();
        scenario.budgets = (0..budgets)
            .map(|index| {
                let mut budget = BudgetScenario::new(
                    format!("budget-{index:02}"),
                    10.0 + f64::from(u32::try_from(index).unwrap()),
                    1.0,
                );
                if index % 3 == 0 {
                    budget.events.push(Event::Shift { at: 12, by: 8.0 });
                }
                budget
            })
            .collect();
        scenario.generate()
    };
    let histories = vec![generate(ALPHA, 41, 30), generate(BETA, 43, 12)];
    let times = || {
        histories
            .iter()
            .flat_map(|history| &history.base.commits)
            .map(|commit| commit.committed_at)
    };
    let span = Span {
        since: times().min().unwrap() - chrono::Duration::days(1),
        until: times().max().unwrap() + chrono::Duration::days(1),
    };
    (histories, span)
}

/// A window every question of [`two_repositories`] asks over, so that answers asked apart
/// are alike.
#[derive(Clone, Copy)]
struct Span {
    since: chrono::DateTime<Utc>,
    until: chrono::DateTime<Utc>,
}

const ALPHA: &str = "owner/alpha";
const BETA: &str = "owner/beta";
const ALPHA_DERIVED: &str = "v1/derived/owner/alpha/main";

/// A store serving each of `histories` its own compact history through `cache`.
fn serving_each(
    histories: &[onebudgetspec_core::testing::Generated],
    cache: impl Cache + 'static,
) -> Store {
    Store::new(
        ServingEach(
            histories
                .iter()
                .map(|history| (history.base.repository.clone(), Serving::newest(history)))
                .collect(),
        ),
        cache,
    )
}

/// Derived file `bytes` with the JSON of its last record, its budget's declarations, made
/// unreadable: a scan of its records finds nothing wrong, and every other budget is worked
/// out before it is read.
fn last_record_damaged(bytes: &[u8]) -> Vec<u8> {
    let mut bytes = bytes.to_vec();
    let needle = b"{\"versions\"";
    let at = bytes
        .windows(needle.len())
        .rposition(|window| window == needle)
        .expect("a record's declarations");
    bytes[at] = b'#';
    bytes
}

fn list_of(span: Span, limit: u32) -> onebudgetspec_core::history::ListQuery {
    let mut query = onebudgetspec_core::history::ListQuery::new();
    query.units = vec![ALPHA.into(), BETA.into()];
    query.since = Some(span.since);
    query.until = Some(span.until);
    query.limit = std::num::NonZeroU32::new(limit);
    query
}

/// A list across repositories whose derived file proves damaged only once some of its rows
/// were offered to the page gives what it gives over files that hold together: no row twice,
/// none of another repository's left out, the same totals and cursor, the file rebuilt.
#[test]
fn a_list_across_repositories_over_a_record_found_damaged_answers_as_over_whole_files() {
    use onebudgetspec_core::history::Reader;
    let (histories, span) = two_repositories();
    let memory = Memory::default();
    let store = serving_each(&histories, memory.clone());
    let sources = Sources::new(env!("CARGO_MANIFEST_DIR"));
    let setup = HistorySetup::default();
    let reader = Reader::new(&store, &sources, &setup);
    let answer = |limit: u32| {
        let list = history::list(&reader, &list_of(span, limit)).unwrap();
        (list.rows, list.totals, list.next_cursor)
    };
    let whole = [answer(1_000), answer(10)];
    assert_eq!(whole[0].0.len(), 42, "every budget's row");
    let written = memory.value(ALPHA_DERIVED).expect("alpha's derived file");
    for (limit, whole) in [1_000, 10].into_iter().zip(&whole) {
        memory
            .0
            .lock()
            .unwrap()
            .insert(ALPHA_DERIVED.into(), last_record_damaged(&written));
        let answered = answer(limit);
        let mut keys: Vec<_> = answered
            .0
            .iter()
            .map(|row| (&row.unit, &row.file, &row.id))
            .collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), answered.0.len(), "no row twice, {limit} a page");
        assert_eq!(&answered, whole, "{limit} a page");
        assert!(
            memory.value(ALPHA_DERIVED).as_ref() == Some(&written),
            "rebuilt, {limit} a page"
        );
    }
}

/// A question of one repository, `tree`, `budget` of the budget whose record is damaged
/// and of another, and `shifts`, over a derived file whose last record proves damaged as
/// it is read, answers as over the file whole, which it leaves rebuilt where it read that
/// record.
#[test]
fn a_question_of_one_repository_over_a_record_found_damaged_answers_and_rebuilds_the_file() {
    use onebudgetspec_core::history::{BudgetQuery, Reader, ShiftsQuery, TreeQuery};
    let (histories, span) = two_repositories();
    let memory = Memory::default();
    let store = serving_each(&histories, memory.clone());
    let sources = Sources::new(env!("CARGO_MANIFEST_DIR"));
    let setup = HistorySetup::default();
    let reader = Reader::new(&store, &sources, &setup);
    let mut tree = TreeQuery::new(ALPHA);
    tree.since = Some(span.since);
    tree.until = Some(span.until);
    let budget = |id: &str| {
        let mut budget = BudgetQuery::new(ALPHA, id);
        budget.since = Some(span.since);
        budget.until = Some(span.until);
        budget
    };
    let mut shifts = ShiftsQuery::new();
    shifts.units = vec![ALPHA.into()];
    shifts.since = Some(span.since);
    shifts.until = Some(span.until);
    let ask = || {
        (
            history::tree(&reader, &tree).unwrap(),
            history::budget(&reader, &budget("budget-29")).unwrap(),
            history::budget(&reader, &budget("budget-03")).unwrap(),
            history::shifts(&reader, &shifts).unwrap(),
        )
    };
    let whole = ask();
    assert!(!whole.3.shifts.is_empty(), "shifts to answer");
    let written = memory.value(ALPHA_DERIVED).expect("alpha's derived file");
    let damage = || {
        memory
            .0
            .lock()
            .unwrap()
            .insert(ALPHA_DERIVED.into(), last_record_damaged(&written));
    };
    // Whether each reads the damaged record: one budget's question reads that budget's
    // alone, and leaves a record it never read as it found it.
    let questions: [(&str, bool, &dyn Fn() -> bool); 4] = [
        ("tree", true, &|| {
            history::tree(&reader, &tree).unwrap() == whole.0
        }),
        ("the damaged budget", true, &|| {
            history::budget(&reader, &budget("budget-29")).unwrap() == whole.1
        }),
        ("another budget", false, &|| {
            history::budget(&reader, &budget("budget-03")).unwrap() == whole.2
        }),
        ("shifts", true, &|| {
            history::shifts(&reader, &shifts).unwrap() == whole.3
        }),
    ];
    for (name, reads_it, answers_as_whole) in questions {
        damage();
        assert!(answers_as_whole(), "{name}");
        let rebuilt = memory.value(ALPHA_DERIVED).as_ref() == Some(&written);
        assert_eq!(
            rebuilt, reads_it,
            "{name}: rebuilt where it read the record"
        );
    }
}

/// A cache that holds what it is given but for the value under its key, a derived file it
/// keeps as it was: a rebuilt file is never read back.
struct Forgetful(Memory, String);

impl Cache for Forgetful {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, CacheError> {
        self.0.get(key)
    }

    fn put(&self, key: &str, value: &[u8]) -> Result<(), CacheError> {
        if key == self.1 {
            return Ok(());
        }
        self.0.put(key, value)
    }
}

/// Over a derived file that stays damaged however often it is rebuilt, a list across
/// repositories is refused, saying so, rather than answering with some rows or asking
/// again without end; a question of that repository alone answers from the history rebuilt.
#[test]
fn a_list_over_a_derived_file_that_stays_damaged_is_refused() {
    use onebudgetspec_core::history::{BudgetQuery, QueryError, Reader};
    let (histories, span) = two_repositories();
    let memory = Memory::default();
    let filling = serving_each(&histories, memory.clone());
    let sources = Sources::new(env!("CARGO_MANIFEST_DIR"));
    let setup = HistorySetup::default();
    let mut budget = BudgetQuery::new(ALPHA, "budget-29");
    budget.since = Some(span.since);
    budget.until = Some(span.until);
    let whole = history::budget(&Reader::new(&filling, &sources, &setup), &budget).unwrap();
    history::list(&Reader::new(&filling, &sources, &setup), &list_of(span, 50)).unwrap();
    let written = memory.value(ALPHA_DERIVED).expect("alpha's derived file");
    memory
        .0
        .lock()
        .unwrap()
        .insert(ALPHA_DERIVED.into(), last_record_damaged(&written));

    let store = serving_each(&histories, Forgetful(memory.clone(), ALPHA_DERIVED.into()));
    let reader = Reader::new(&store, &sources, &setup);
    match history::list(&reader, &list_of(span, 50)) {
        Err(QueryError::History(error)) => assert!(
            error.reason.contains("did not hold together, even rebuilt"),
            "{}",
            error.reason
        ),
        other => panic!("refused, not {other:?}"),
    }
    assert_eq!(history::budget(&reader, &budget).unwrap(), whole);
}

/// A derived file an earlier release wrote, of the layout before, over a history whose
/// compact file carries older steps and a budget removed before its runs, is read through
/// the store as it was, by a question reading it a budget at a time and by
/// [`history::held`] reading it whole: each answers as over a file of this layout, asks the
/// provider nothing, and leaves it written again in this layout.
#[test]
fn a_derived_file_of_the_layout_before_is_read_through_the_store_and_written_again() {
    use onebudgetspec_core::history::{ListQuery, Reader};
    let mut scenario = Scenario::new(47, 230);
    let mut shifted = BudgetScenario::new("a-shifted", 100.0, 2.0);
    shifted.events.push(Event::Shift { at: 15, by: 10.0 });
    let mut removed = BudgetScenario::new("b-removed", 10.0, 1.0);
    removed.events.push(Event::Shift { at: 10, by: 4.0 });
    removed.events.push(Event::Remove { at: 25 });
    scenario.budgets = vec![shifted, removed, BudgetScenario::new("c-steady", 5.0, 0.5)];
    let generated = scenario.generate();
    let serving = Serving::newest(&generated);
    let pack = serving.pack.clone();
    let memory = Memory::default();
    let store = Store::new(serving, memory.clone());
    let unit = Unit::new("owner/repo");
    let held = history::held(&store, &unit).unwrap();
    let current = memory.value(DERIVED_KEY).unwrap();
    let before = onebudgetspec_core::testing::derived_in_layout_before(&current, &pack)
        .expect("written in the layout before");
    assert_ne!(before, current, "another layout");
    assert!(
        onebudgetspec_core::testing::derived_view(&before).is_none(),
        "not a file of this layout"
    );

    let sources = Sources::new(env!("CARGO_MANIFEST_DIR"));
    let setup = HistorySetup::default();
    let reader = Reader::new(&store, &sources, &setup);
    let mut query = ListQuery::new();
    query.units = vec![unit.repository.clone()];
    query.since = generated
        .base
        .commits
        .iter()
        .map(|commit| commit.committed_at)
        .min();
    let ask = || {
        let list = history::list(&reader, &query).unwrap();
        (list.rows, list.totals, list.notes)
    };
    let answer = ask();
    assert_eq!(answer.0.len(), 2, "the two budgets still declared");

    let put_before = || {
        memory
            .0
            .lock()
            .unwrap()
            .insert(DERIVED_KEY.to_owned(), before.clone());
    };
    put_before();
    let spent = store.spent();
    assert_eq!(ask(), answer, "a question");
    assert!(
        memory.value(DERIVED_KEY).as_ref() == Some(&current),
        "a question leaves it written again in this layout"
    );
    assert_eq!(store.spent().since(spent).requests(), 0, "asking nothing");

    put_before();
    let spent = store.spent();
    assert_eq!(history::held(&store, &unit).unwrap(), held, "read whole");
    assert!(
        memory.value(DERIVED_KEY).as_ref() == Some(&current),
        "reading it whole leaves it written again in this layout"
    );
    assert_eq!(store.spent().since(spent).requests(), 0, "asking nothing");

    // A budget of it counting more encoded readings than any file holds, beside one stated
    // in its JSON, is a file to rebuild, never a count that overflows.
    let (length, rest) = before.split_first_chunk::<8>().unwrap();
    let length = usize::try_from(u64::from_le_bytes(*length)).unwrap();
    let mut header: serde_json::Value = serde_json::from_slice(&rest[..length]).unwrap();
    let reading =
        onebudgetspec_core::testing::derived_view(&current).unwrap()["budgets"][0]["reads"][0]
            .clone();
    header["budgets"][0]["encoded"] = serde_json::json!(u64::MAX);
    header["budgets"][0]["reads"] = serde_json::json!([reading]);
    let header = serde_json::to_vec(&header).unwrap();
    let mut miscounted = (header.len() as u64).to_le_bytes().to_vec();
    miscounted.extend(header);
    miscounted.extend(&rest[length..]);
    memory
        .0
        .lock()
        .unwrap()
        .insert(DERIVED_KEY.to_owned(), miscounted);
    assert_eq!(ask(), answer, "a miscounted budget");
    assert!(
        memory.value(DERIVED_KEY).as_ref() == Some(&current),
        "a miscounted budget's file rebuilt"
    );
}

/// A cache that holds what it is given, counting each value put under `key`.
struct CountingPuts {
    values: Memory,
    key: &'static str,
    puts: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl Cache for CountingPuts {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, CacheError> {
        self.values.get(key)
    }

    fn put(&self, key: &str, value: &[u8]) -> Result<(), CacheError> {
        if key == self.key {
            self.puts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        self.values.put(key, value)
    }
}

/// A budget whose record begins with more than the first bytes a scan of the derived file
/// reads of each, its budgets file named by a long path, is read whole as the scan finds it,
/// and answers as the history read whole does, the file never rebuilt.
#[test]
fn a_record_longer_at_its_start_than_a_scan_first_reads_is_read_whole() {
    use onebudgetspec_core::history::{BudgetQuery, Reader};
    let long = format!("{}budgets.yaml", "folder/".repeat(700));
    assert!(long.len() > 4096, "past what a scan first reads");
    let mut scenario = Scenario::new(53, 12);
    let mut budget = BudgetScenario::new("deep", 5.0, 0.5);
    budget.file.clone_from(&long);
    scenario.budgets = vec![BudgetScenario::new("alongside", 3.0, 0.5), budget];
    let generated = scenario.generate();
    let puts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let memory = Memory::default();
    let store = Store::new(
        Serving::newest(&generated),
        CountingPuts {
            values: memory.clone(),
            key: DERIVED_KEY,
            puts: std::sync::Arc::clone(&puts),
        },
    );
    let unit = Unit::new("owner/repo");
    let held = history::held(&store, &unit).unwrap();
    assert_eq!(
        puts.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "written once"
    );
    let derived = memory.value(DERIVED_KEY).unwrap();

    let sources = Sources::new(env!("CARGO_MANIFEST_DIR"));
    let setup = HistorySetup::default();
    let reader = Reader::new(&store, &sources, &setup);
    let mut query = BudgetQuery::new("owner/repo", "deep");
    query.file = Some(long.clone());
    query.since = generated
        .base
        .commits
        .iter()
        .map(|commit| commit.committed_at)
        .min();
    let answer = history::budget(&reader, &query).unwrap();
    assert_eq!(answer.row.file, long);
    let read = held.budget(&long, "deep").expect("held");
    assert_eq!(answer.points.len(), held.measurements(read).len());
    assert_eq!(
        puts.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "never rebuilt"
    );
    let unchanged = memory.value(DERIVED_KEY).as_ref() == Some(&derived);
    assert!(unchanged, "the derived file as it was written");
}

/// Every value the cache a release of the layout before left holds, by its key: the files
/// under `fixtures/layout-3-cache`, which 0.3.5's `history::held` wrote over the history
/// [`a_derived_file_of_the_layout_before_is_read_through_the_store_and_written_again`]
/// generates, kept byte for byte.
fn left_by_the_release_before() -> Memory {
    fn walk(root: &Path, directory: &Path, memory: &Memory) {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, memory);
            } else {
                let key = path
                    .strip_prefix(root)
                    .unwrap()
                    .components()
                    .map(|part| part.as_os_str().to_str().unwrap())
                    .collect::<Vec<_>>()
                    .join("/");
                memory.put(&key, &fs::read(&path).unwrap()).unwrap();
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/layout-3-cache");
    let memory = Memory::default();
    walk(&root, &root, &memory);
    memory
}

/// The cache a release of the layout before left, its derived file as that release wrote
/// it, answers every question as the same cache does once its derived file is rebuilt from
/// the entry it holds, asks the provider nothing, and is left holding that rebuilt file:
/// what this release reads as the layout before is what that release wrote, not only what
/// this release's own writer of it gives.
#[test]
fn a_cache_the_release_before_left_answers_as_rebuilt_and_is_written_again() {
    use onebudgetspec_core::history::{BudgetQuery, ListQuery, Reader, ShiftsQuery, TreeQuery};
    let left = left_by_the_release_before();
    let written_before = left.value(DERIVED_KEY).expect("a derived file");
    assert!(
        onebudgetspec_core::testing::derived_view(&written_before).is_none(),
        "not a file of this layout"
    );
    let sources = Sources::new(env!("CARGO_MANIFEST_DIR"));
    let setup = HistorySetup::default();
    let unit = Unit::new("owner/repo");
    let ask = |memory: &Memory| {
        let recorder = Recorder {
            asked: Mutex::new(Vec::new()),
        };
        let store = Store::new(Asking(recorder), memory.clone());
        let reader = Reader::new(&store, &sources, &setup);
        let since = chrono::DateTime::parse_from_rfc3339("2025-12-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut list = ListQuery::new();
        list.units = vec![unit.repository.clone()];
        list.since = Some(since);
        let mut tree = TreeQuery::new(&unit.repository);
        tree.since = Some(since);
        let mut budget = BudgetQuery::new(&unit.repository, "a-shifted");
        budget.since = Some(since);
        let mut shifts = ShiftsQuery::new();
        shifts.units = vec![unit.repository.clone()];
        shifts.since = Some(since);
        let list = history::list(&reader, &list).unwrap();
        let answers = (
            (list.rows, list.totals, list.notes),
            history::tree(&reader, &tree).unwrap().children,
            history::budget(&reader, &budget).unwrap().stretches,
            history::shifts(&reader, &shifts).unwrap().shifts,
            history::held(&store, &unit).unwrap(),
        );
        (answers, store.spent().requests())
    };
    let rebuilt = left_by_the_release_before();
    rebuilt.0.lock().unwrap().remove(DERIVED_KEY);
    let (over_rebuilt, _) = ask(&rebuilt);
    assert_eq!(over_rebuilt.0.0.len(), 2, "the two budgets still declared");
    assert!(!over_rebuilt.3.is_empty(), "shifts to answer");
    let (over_left, requests) = ask(&left);
    assert_eq!(over_left, over_rebuilt);
    assert_eq!(requests, 0, "asking nothing");

    assert!(
        left.value(DERIVED_KEY) == rebuilt.value(DERIVED_KEY),
        "written again in this layout"
    );
}

/// One way to damage a derived file's view, named.
type ViewDamage = (&'static str, fn(&mut serde_json::Value));

/// The record of budget `id` in a derived file's view.
fn record_of<'v>(view: &'v mut serde_json::Value, id: &str) -> &'v mut serde_json::Value {
    view["budgets"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|budget| budget["id"] == id)
        .unwrap()
}

/// The questions [`a_carried_history_found_damaged_is_answered_around_and_its_file_rebuilt`]
/// asks, each over the whole of one generated history and of one change's result.
struct CarriedQuestions<'r> {
    reader: onebudgetspec_core::history::Reader<'r>,
    repository: String,
    head: String,
    since: chrono::DateTime<Utc>,
    until: chrono::DateTime<Utc>,
    out: tempfile::TempDir,
}

impl CarriedQuestions<'_> {
    /// Every question it asks, by name.
    const NAMES: [&'static str; 6] = ["list", "tree", "budget", "shifts", "change", "export"];

    /// The answer to question `name`, comparable.
    fn answer(&self, name: &str) -> String {
        use onebudgetspec_core::history::{
            BudgetQuery, ChangeQuery, ChangeRowsQuery, ExportChange, ExportQuery, ListQuery,
            ShiftsQuery, TreeQuery,
        };
        let (reader, repository) = (&self.reader, &self.repository);
        let (since, until) = (Some(self.since), Some(self.until));
        match name {
            "list" => {
                let mut list = ListQuery::new();
                list.units = vec![repository.clone()];
                (list.since, list.until) = (since, until);
                let list = history::list(reader, &list).unwrap();
                format!("{:?}", (list.rows, list.totals))
            }
            "tree" => {
                let mut tree = TreeQuery::new(repository);
                (tree.since, tree.until) = (since, until);
                format!("{:?}", history::tree(reader, &tree).unwrap())
            }
            "budget" => {
                let mut budget = BudgetQuery::new(repository, "a-shifted");
                (budget.since, budget.until) = (since, until);
                format!("{:?}", history::budget(reader, &budget).unwrap())
            }
            "shifts" => {
                let mut shifts = ShiftsQuery::new();
                shifts.units = vec![repository.clone()];
                (shifts.since, shifts.until) = (since, until);
                format!("{:?}", history::shifts(reader, &shifts).unwrap())
            }
            "change" => {
                let change = ChangeQuery::new("change-0").head(self.head.clone());
                let asked = ChangeRowsQuery::new(repository, change);
                format!("{:?}", history::query::change(reader, &asked).unwrap())
            }
            _ => {
                let mut export = ExportQuery::new(self.out.path());
                export.units = vec![repository.clone()];
                let change = ExportChange::new(repository, "change-0", Some(self.head.clone()));
                export.changes = vec![change];
                let index = history::export(reader, &export).unwrap();
                let mut changes: Vec<(String, String)> =
                    fs::read_dir(self.out.path().join("changes"))
                        .unwrap()
                        .map(|entry| {
                            let path = entry.unwrap().path();
                            let text = fs::read_to_string(&path).unwrap();
                            (path.display().to_string(), text)
                        })
                        .collect();
                changes.sort();
                format!("{:?}", (index.rows, index.totals, changes))
            }
        }
    }
}

/// Each way [`a_carried_history_found_damaged_is_answered_around_and_its_file_rebuilt`]
/// damages a derived file's view, and whether a question of the base alone reads what it
/// damaged.
fn carried_damages() -> [(ViewDamage, bool); 3] {
    [
        (
            ("a record carrying another budget's history", |view| {
                let other = record_of(view, "b-shifted")["carried"].clone();
                record_of(view, "a-shifted")["carried"] = other;
            }),
            true,
        ),
        (
            (
                "a carried history naming steps its file does not hold",
                |view| {
                    record_of(view, "a-shifted")["carried"]["item"]["steps"][0][0] =
                        serde_json::json!(1_000_000);
                },
            ),
            true,
        ),
        // Its readings set aside, the budget is held by its carried history alone, which no
        // question of the base reads, but a change's result declaring it does.
        (
            ("a carried history alone, damaged", |view| {
                let budgets = view["budgets"].as_array_mut().unwrap();
                let at = budgets
                    .iter()
                    .position(|budget| budget["id"] == "c-shifted")
                    .unwrap();
                let mut carried = budgets.remove(at)["carried"].clone();
                carried["item"]["steps"][0][0] = serde_json::json!(1_000_000);
                view["carried_only"] = serde_json::json!([carried]);
            }),
            false,
        ),
    ]
}

/// A history of three budgets that shifted early and late, whose compact file carries each
/// one's older steps, and a change's result at a head of its own.
fn carried_history() -> (
    onebudgetspec_core::testing::Generated,
    onebudgetspec_core::measured::MeasuredRun,
) {
    let mut scenario = Scenario::new(61, 230);
    scenario.budgets = ["a-shifted", "b-shifted", "c-shifted"]
        .into_iter()
        .zip(0_u32..)
        .map(|(id, index)| {
            let mut budget = BudgetScenario::new(id, 10.0 + f64::from(index), 1.0);
            let at = 10 + 5 * usize::try_from(index).unwrap();
            budget.events.push(Event::Shift { at, by: 8.0 });
            budget.events.push(Event::Shift { at: 220, by: 8.0 });
            budget
        })
        .collect();
    let generated = scenario.generate();
    let mut pull = generated.runs.last().unwrap().clone();
    pull.run.head_sha = "c".repeat(40);
    pull.run.run_id = "pull-run".into();
    (generated, pull)
}

/// Over a history whose compact file carries older steps, a derived file whose carried
/// history does not hold together is found so as each question reads it: a budget's record
/// carrying another budget's history, or one naming steps its file does not hold, and a
/// budget whose readings no run kept, its carried history alone, damaged where only a
/// change's result declaring it reads it. Each question, `change` and `export` among them,
/// answers as over the file whole, and leaves it rebuilt.
#[test]
fn a_carried_history_found_damaged_is_answered_around_and_its_file_rebuilt() {
    let (generated, pull) = carried_history();
    let memory = Memory::default();
    let store = generated
        .store_in(std::slice::from_ref(&pull), memory.clone())
        .unwrap();
    let sources = Sources::new(env!("CARGO_MANIFEST_DIR"));
    let setup = HistorySetup::default();
    let unit = generated.unit();
    let derived = format!("v1/derived/{}/{}", unit.repository, unit.base_ref);
    let questions = CarriedQuestions {
        reader: onebudgetspec_core::history::Reader::new(&store, &sources, &setup),
        repository: unit.repository.clone(),
        head: pull.run.head_sha.clone(),
        since: generated
            .base
            .commits
            .iter()
            .map(|commit| commit.committed_at)
            .min()
            .unwrap()
            - chrono::Duration::days(1),
        until: Utc::now(),
        out: tempfile::tempdir().unwrap(),
    };
    let whole: Vec<String> = CarriedQuestions::NAMES
        .iter()
        .map(|name| questions.answer(name))
        .collect();
    for id in ["a-shifted", "b-shifted", "c-shifted"] {
        assert!(whole[0].contains(id), "{id}'s row");
        assert!(whole[4].contains(id), "{id} in the change");
    }
    assert!(
        whole[3].contains("Shift {"),
        "shifts to answer: {}",
        whole[3]
    );
    let written = memory.value(&derived).expect("a derived file");
    let view = onebudgetspec_core::testing::derived_view(&written).unwrap();
    for id in ["a-shifted", "b-shifted", "c-shifted"] {
        assert!(
            record_of(&mut view.clone(), id).get("carried").is_some(),
            "{id}'s older steps are carried"
        );
    }
    for ((damage, change), base_reads_it) in carried_damages() {
        let mut changed = view.clone();
        change(&mut changed);
        let bytes = onebudgetspec_core::testing::derived_from_view(&changed).unwrap();
        for (name, whole) in CarriedQuestions::NAMES.iter().zip(&whole) {
            // A budget set aside to its carried history alone answers otherwise until its
            // file is rebuilt, so that damage is asked of the questions that read it.
            if !base_reads_it && !["change", "export"].contains(name) {
                continue;
            }
            memory
                .0
                .lock()
                .unwrap()
                .insert(derived.clone(), bytes.clone());
            assert!(
                questions.answer(name) == *whole,
                "{name} over {damage}: as over the file whole"
            );
            assert!(
                memory.value(&derived).as_ref() == Some(&written),
                "{name} over {damage}: rebuilt"
            );
        }
    }
}

/// Over a cache that keeps a derived file damaged in a budget held by its carried history
/// alone however often it is rebuilt, an export telling a change whose result declares that
/// budget is refused, saying so, and writes no file, rather than telling the change without
/// it; the change asked alone answers as over the file whole, from the history rebuilt.
#[test]
fn an_export_over_a_carried_history_that_stays_damaged_is_refused() {
    use onebudgetspec_core::history::{
        ChangeQuery, ChangeRowsQuery, ExportChange, ExportQuery, QueryError, Reader,
    };
    let (generated, pull) = carried_history();
    let memory = Memory::default();
    let filling = generated
        .store_in(std::slice::from_ref(&pull), memory.clone())
        .unwrap();
    let sources = Sources::new(env!("CARGO_MANIFEST_DIR"));
    let setup = HistorySetup::default();
    let unit = generated.unit();
    let derived = format!("v1/derived/{}/{}", unit.repository, unit.base_ref);
    let asked = ChangeRowsQuery::new(
        &unit.repository,
        ChangeQuery::new("change-0").head(pull.run.head_sha.clone()),
    );
    let whole = history::query::change(&Reader::new(&filling, &sources, &setup), &asked).unwrap();
    assert!(
        format!("{whole:?}").contains("c-shifted"),
        "the change tells the budget its carried history holds"
    );
    let written = memory.value(&derived).expect("a derived file");
    let mut view = onebudgetspec_core::testing::derived_view(&written).unwrap();
    let ((damage, change), _) = carried_damages()
        .into_iter()
        .find(|(_, base_reads_it)| !base_reads_it)
        .unwrap();
    change(&mut view);
    let damaged = onebudgetspec_core::testing::derived_from_view(&view).unwrap();
    memory.0.lock().unwrap().insert(derived.clone(), damaged);

    let store = generated
        .store_in(
            std::slice::from_ref(&pull),
            Forgetful(memory.clone(), derived.clone()),
        )
        .unwrap();
    let reader = Reader::new(&store, &sources, &setup);
    let out = tempfile::tempdir().unwrap();
    let mut export = ExportQuery::new(out.path());
    export.units = vec![unit.repository.clone()];
    export.changes = vec![ExportChange::new(
        &unit.repository,
        "change-0",
        Some(pull.run.head_sha.clone()),
    )];
    match history::export(&reader, &export) {
        Err(QueryError::History(error)) => assert!(
            error.reason.contains("did not hold together, even rebuilt"),
            "{damage}: {}",
            error.reason
        ),
        other => panic!("{damage}: refused, not {other:?}"),
    }
    assert_eq!(
        fs::read_dir(out.path()).unwrap().count(),
        0,
        "{damage}: nothing written"
    );
    assert_eq!(
        history::query::change(&reader, &asked).unwrap(),
        whole,
        "{damage}: the change alone"
    );
}
