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
use onebudgetspec_core::history::cache::{Cache, CacheError, ClaimState, HostCache, ProgramCache};
use onebudgetspec_core::history::provider::{
    CommitListing, CommitsQuery, Cost, Downloaded, EntriesQuery, ListedEntry, Listing,
    ProgramProvider, Provider, ProviderError, Workspace,
};
use onebudgetspec_core::history::{
    self, CacheChoice, HistorySetup, Measurements, PACK_FILE, Quiet, Reading, Store, Unit,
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
fn the_history_keys_resolve_from_every_layer_and_default_to_the_ci_host_and_cache() {
    let dir = tempfile::tempdir().unwrap();
    let resolved = config::resolve(&sources(dir.path(), &[], &[])).unwrap();
    assert_eq!(*resolved.history(), HistorySetup::default());
    assert_eq!(resolved.history().provider, ["onebudgetspec-provider"]);
    assert_eq!(resolved.history().cache, CacheChoice::Host);

    fs::write(
        dir.path().join("onebudgetspec.yaml"),
        "repositories:\n  - repository: github.com/owner/name\n  - repository: quiet/host\n    base_ref: trunk\n    measurements: {from: folder, path: /srv/results}\n  - repository: other/ci\n    measurements: {from: ci, history: h, artifact: r}\nprovider: [my-provider, --flag]\ncache: {command: [my-cache]}\n",
    )
    .unwrap();
    let resolved = config::resolve(&sources(dir.path(), &[], &[])).unwrap();
    let setup = resolved.history();
    assert_eq!(setup.provider, ["my-provider", "--flag"]);
    assert_eq!(
        setup.cache,
        CacheChoice::Program {
            command: vec!["my-cache".into()]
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
    assert_eq!(resolved.history().provider, ["from-flag"]);
    assert_eq!(resolved.history().cache, CacheChoice::Host);
    assert_eq!(resolved.history().repositories.len(), 3);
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
fn a_provider_program_s_every_malformed_answer_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let missing = ProgramProvider::new(vec!["onebudgetspec-no-such-provider".into()]).unwrap();
    let error = missing.workspace(dir.path()).unwrap_err();
    assert!(
        error.reason.contains("onebudgetspec-no-such-provider"),
        "{error}"
    );
    assert!(error.reason.contains("`provider`"), "{error}");
    assert!(ProgramProvider::new(Vec::new()).is_err());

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
            "no key",
        ),
        (
            r#"{"entries":[],"complete":true}"#,
            0,
            "answered entries with",
        ),
    ] {
        let provider =
            ProgramProvider::new(program(dir.path(), "provider", answer, status)).unwrap();
        let error = provider.entries(&query).unwrap_err();
        assert!(error.reason.contains(expected), "{answer}: {error}");
    }
    let provider = ProgramProvider::new(program(
        dir.path(),
        "workspace",
        r#"{"repository":"","head_sha":"a","head_ref":"main","clean":true}"#,
        0,
    ))
    .unwrap();
    assert!(
        provider
            .workspace(dir.path())
            .unwrap_err()
            .reason
            .contains("without a repository")
    );
    let provider = ProgramProvider::new(program(
        dir.path(),
        "commits",
        r#"{"commits":[{"sha":"","summary":"s","author":"a","committed_at":"2026-01-01T00:00:00Z"}],"complete":true,"cost":{"requests":1,"charged":1}}"#,
        0,
    ))
    .unwrap();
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
    let provider = ProgramProvider::new(program(
        dir.path(),
        "entry",
        r#"{"files":["budget-history.json"],"cost":{"requests":1,"charged":1}}"#,
        0,
    ))
    .unwrap();
    let downloaded = provider.entry("r", "k", dir.path()).unwrap();
    assert_eq!(
        downloaded,
        Downloaded::new(vec![PACK_FILE.into()], Cost::new(1, 1))
    );
    assert_eq!(provider.command()[0], "node");
}

#[test]
fn a_cache_program_s_every_malformed_answer_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    assert!(ProgramCache::new(vec![String::new()]).is_err());
    for (answer, expected, ask) in [
        (r#"{"value":"***"}"#, "not base64", "get"),
        (r#"{"value":3}"#, "answered get with", "get"),
        (r#"{"state":"granted","claim":""}"#, "no mark", "claim"),
        (r#"{"state":"lost"}"#, "answered claim with", "claim"),
        ("{}", "said no", "fail"),
    ] {
        let status = i32::from(ask == "fail");
        let cache = ProgramCache::new(program(dir.path(), "cache", answer, status)).unwrap();
        let error = match ask {
            "claim" => cache.claim("k", 15, None).unwrap_err(),
            "fail" => cache.put("k", b"v").unwrap_err(),
            _ => cache.get("k").unwrap_err(),
        };
        assert!(error.reason.contains(expected), "{answer}: {error}");
    }
    let cache = ProgramCache::new(program(
        dir.path(),
        "unsupported",
        r#"{"state":"unsupported"}"#,
        0,
    ))
    .unwrap();
    assert_eq!(
        cache.claim("k", 15, Some("mine")).unwrap(),
        ClaimState::Unsupported
    );
    assert_eq!(cache.release("k", "mine"), Ok(()));
    assert_eq!(cache.command().len(), 2);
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
    assert_eq!(
        HostCache::default_directory(&owned(&[("XDG_CACHE_HOME", "/x"), ("HOME", "/h")])),
        Some(Path::new("/x").join("onebudgetspec"))
    );
    assert_eq!(HostCache::default_directory(&[]), None);
    if cfg!(target_os = "linux") {
        assert_eq!(
            HostCache::default_directory(&owned(&[("XDG_CACHE_HOME", "relative"), ("HOME", "/h")])),
            Some(Path::new("/h/.cache").join("onebudgetspec"))
        );
    }
    let dir = tempfile::tempdir().unwrap();
    let cache = HostCache::new(dir.path());
    assert_eq!(cache.directory(), dir.path());
    // A renewal of a claim the asker does not hold is not granted.
    assert_eq!(
        cache.claim("k", 15, Some("not-mine")).unwrap(),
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

/// A cache in memory that offers no claims.
#[derive(Default)]
struct Memory(Mutex<HashMap<String, Vec<u8>>>);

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
            Cost::new(1, 1),
        ))
    }

    fn entry(&self, _: &str, _: &str, output: &Path) -> Result<Downloaded, ProviderError> {
        *self.downloads.lock().unwrap() += 1;
        fs::write(output.join(PACK_FILE), &self.pack).unwrap();
        Ok(Downloaded::new(
            vec![PACK_FILE.into(), "unknown.txt".into()],
            Cost::new(1, 1),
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
    assert_eq!(refreshed[0].cost, Cost::new(1, 1));
    assert_eq!(refreshed[0].runs, 40);
}

#[test]
fn waiting_for_a_quiet_host_ends_below_the_limit_when_it_passes_or_with_no_load() {
    let mut loads = vec![Some(5.0), Some(3.0), Some(1.0)].into_iter();
    let mut heard = Vec::new();
    let quiet = history::wait_until_quiet(
        2.0,
        Duration::from_secs(10),
        || loads.next().flatten(),
        |load| heard.push(load),
    );
    assert_eq!(quiet, Quiet::Below { load: 1.0 });
    assert_eq!(heard, [5.0, 3.0]);
    let busy = history::wait_until_quiet(2.0, Duration::ZERO, || Some(4.0), |_| {});
    assert_eq!(busy, Quiet::StillBusy { load: 4.0 });
    assert_eq!(
        history::wait_until_quiet(2.0, Duration::ZERO, || None, |_| {}),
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
