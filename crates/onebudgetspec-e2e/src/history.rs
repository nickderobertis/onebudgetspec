//! What the history journeys share: a CI host the `provider.mjs` stand-in answers the
//! provider protocol from, histories generated to fill it, and the README's cache program.

use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, Utc};
use onebudgetspec_core::history::cache::{HostCache, Program, ProgramCache};
use onebudgetspec_core::history::provider::ProgramProvider;
use onebudgetspec_core::history::{
    Commit, HistoryUpdate, PACK_FILE, ROLLING_ARTIFACT, RUN_FILE, Store, UPDATE_FILE, Unit,
    pack_append,
};
use onebudgetspec_core::measured::MeasuredRun;
use onebudgetspec_core::testing::{BudgetScenario, Event, Generated, Scenario};
use serde_json::{Value, json};

/// The repository every generated history states.
pub const REPOSITORY: &str = "example.test/owner/widgets";
/// The compact histories' artifact.
pub const HISTORY: &str = "budget-history";
/// The results' artifact.
pub const RESULTS: &str = "budget-results";

/// A file of `tests/fixtures/history`.
#[must_use]
pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("history")
        .join(name)
}

/// The provider command the journeys configure: Node running `provider.mjs` over `host`.
#[must_use]
pub fn provider_command(host: &Host) -> Vec<String> {
    vec![
        "node".into(),
        fixture("provider.mjs").to_string_lossy().into_owned(),
        host.state().to_string_lossy().into_owned(),
    ]
}

/// The cache program the README gives under "Writing a cache program", as it is written
/// there.
///
/// # Panics
/// When the README holds no such program.
#[must_use]
pub fn readme_cache_program() -> String {
    let readme = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../README.md"))
        .expect("the README is readable");
    let after = readme
        .split("<!-- cache-program -->")
        .nth(1)
        .expect("the README marks its cache program with <!-- cache-program -->");
    let body = after
        .split("```js\n")
        .nth(1)
        .and_then(|rest| rest.split("\n```").next())
        .expect("the cache program is a ```js block after the marker");
    format!("{body}\n")
}

/// A CI host as the stand-in provider answers it: its saved entries and their files, the
/// base branch's commits, the checkout it describes, and every request it received.
pub struct Host {
    dir: tempfile::TempDir,
}

impl Default for Host {
    fn default() -> Self {
        Self::new()
    }
}

impl Host {
    /// A host with nothing saved.
    ///
    /// # Panics
    /// When the temporary directory cannot be made.
    #[must_use]
    pub fn new() -> Self {
        let host = Self {
            dir: tempfile::tempdir().expect("a temporary directory"),
        };
        fs::create_dir_all(host.state().join("artifacts")).expect("the state directory");
        host
    }

    /// The directory the provider answers from, its `PROVIDER_STATE`.
    #[must_use]
    pub fn state(&self) -> &Path {
        self.dir.path()
    }

    fn write(&self, relative: &str, value: &Value) {
        let path = self.state().join(relative);
        fs::create_dir_all(path.parent().expect("a file has a directory")).expect("a directory");
        let temporary = path.with_extension("writing");
        fs::write(&temporary, serde_json::to_vec_pretty(value).expect("JSON")).expect("written");
        fs::rename(&temporary, &path).expect("renamed");
    }

    fn read(&self, relative: &str) -> Value {
        fs::read(self.state().join(relative))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(Value::Null)
    }

    /// Save an entry of `artifact`, newest key first, holding `files`.
    ///
    /// # Panics
    /// When the state cannot be written.
    pub fn save(
        &self,
        artifact: &str,
        key: &str,
        branch: &str,
        head_sha: &str,
        created_at: DateTime<Utc>,
        files: &[(&str, Vec<u8>)],
    ) {
        let directory = self.state().join("files").join(key);
        fs::create_dir_all(&directory).expect("the entry's directory");
        for (name, bytes) in files {
            fs::write(directory.join(name), bytes).expect("the entry's file");
        }
        let listing = format!("artifacts/{artifact}.json");
        let mut entries = self.read(&listing).as_array().cloned().unwrap_or_default();
        entries.insert(
            0,
            json!({"key": key, "ref": branch, "head_sha": head_sha, "created_at": created_at, "expired": false}),
        );
        self.write(&listing, &Value::Array(entries));
    }

    /// Every entry's files deleted and each marked expired, as a host does after its
    /// retention.
    ///
    /// # Panics
    /// When the state cannot be written.
    pub fn expire_everything(&self) {
        let _ = fs::remove_dir_all(self.state().join("files"));
        for artifact in [HISTORY, RESULTS, ROLLING_ARTIFACT] {
            let listing = format!("artifacts/{artifact}.json");
            let mut entries = self.read(&listing).as_array().cloned().unwrap_or_default();
            for entry in &mut entries {
                entry["expired"] = json!(true);
            }
            self.write(&listing, &Value::Array(entries));
        }
    }

    /// The base branch's commits, newest first.
    pub fn set_commits(&self, commits: &[Commit]) {
        let listed: Vec<Value> = commits
            .iter()
            .enumerate()
            .map(|(at, commit)| {
                json!({
                    "sha": commit.sha, "summary": commit.summary, "author": commit.author,
                    "committed_at": commit.committed_at, "url": commit.url,
                    "parents": commits.get(at + 1).map(|parent| vec![parent.sha.clone()]).unwrap_or_default(),
                })
            })
            .collect();
        self.write("commits.json", &Value::Array(listed));
    }

    /// List only the newest `count` commits, as a shallow checkout holds them.
    pub fn shallow(&self, count: usize) {
        self.write("shallow.json", &json!(count));
    }

    /// The checkout `workspace` describes.
    pub fn set_workspace(&self, repository: &str, head_sha: &str, head_ref: &str, clean: bool) {
        self.write(
            "workspace.json",
            &json!({"repository": repository, "head_sha": head_sha, "head_ref": head_ref, "clean": clean}),
        );
    }

    /// Answer `repository`'s artifacts, files and commits from `other`'s state, logging its
    /// requests here among every other.
    pub fn serve(&self, repository: &str, other: &Self) {
        let mut served = self.read("repositories.json");
        if !served.is_object() {
            served = json!({});
        }
        served[repository] = json!(other.state());
        self.write("repositories.json", &served);
    }

    /// The next request of `op` not yet held waits until [`Host::release`] is given `until`.
    pub fn hold(&self, op: &str, until: &str) {
        let mut holds = self
            .read("holds.json")
            .as_array()
            .cloned()
            .unwrap_or_default();
        holds.push(json!({"op": op, "until": until}));
        self.write("holds.json", &Value::Array(holds));
    }

    /// The next request of `op` not yet failed fails, after any hold.
    pub fn fail(&self, op: &str) {
        let mut fails = self
            .read("fails.json")
            .as_array()
            .cloned()
            .unwrap_or_default();
        fails.push(json!({"op": op}));
        self.write("fails.json", &Value::Array(fails));
    }

    /// The next request of `entry` `key` not yet failed fails.
    pub fn fail_entry(&self, key: &str) {
        let mut fails = self
            .read("fails.json")
            .as_array()
            .cloned()
            .unwrap_or_default();
        fails.push(json!({"op": "entry", "key": key}));
        self.write("fails.json", &Value::Array(fails));
    }

    /// The next listing of `artifact` answers only its first `count` entries, and says it is
    /// incomplete, as a host's listing that stopped early does.
    pub fn cut(&self, artifact: &str, count: usize) {
        let mut cuts = self
            .read("cuts.json")
            .as_array()
            .cloned()
            .unwrap_or_default();
        cuts.push(json!({"artifact": artifact, "count": count}));
        self.write("cuts.json", &Value::Array(cuts));
    }

    /// The entries of `artifact` listed in the order of `keys`, which name every one: a host
    /// lists by key, not by when each was saved.
    ///
    /// # Panics
    /// When `keys` names an entry the listing does not hold, or leaves one out.
    pub fn order(&self, artifact: &str, keys: &[&str]) {
        let listing = format!("artifacts/{artifact}.json");
        let entries = self.read(&listing).as_array().cloned().unwrap_or_default();
        assert_eq!(entries.len(), keys.len(), "every entry is named");
        let ordered: Vec<Value> = keys
            .iter()
            .map(|key| {
                entries
                    .iter()
                    .find(|entry| entry["key"] == *key)
                    .cloned()
                    .expect("an entry listed")
            })
            .collect();
        self.write(&listing, &Value::Array(ordered));
    }

    /// Let the requests held until `until` be answered.
    ///
    /// # Panics
    /// When the state cannot be written.
    pub fn release(&self, until: &str) {
        fs::write(self.state().join(until), b"").expect("released");
    }

    /// Every line the provider logged: each request received, and each one held and answered.
    #[must_use]
    pub fn log(&self) -> Vec<Value> {
        fs::read_to_string(self.state().join("requests.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    /// The requests received, each as the program sent it.
    #[must_use]
    pub fn requests(&self) -> Vec<Value> {
        self.log()
            .into_iter()
            .filter(|line| line.get("op").is_some())
            .collect()
    }

    /// How many requests of `op` were received.
    #[must_use]
    pub fn count(&self, op: &str) -> usize {
        self.requests()
            .iter()
            .filter(|request| request["op"] == op)
            .count()
    }

    /// Whether a request of `op` has been held, answered since or not.
    #[must_use]
    pub fn held_any(&self, op: &str) -> bool {
        self.log().iter().any(|line| line["held"] == op)
    }
}

/// A base branch of `commits` commits whose budgets move: one shifts up for good at commit
/// 60 percent through, one steps up every 10 commits, and one never varies.
#[must_use]
pub fn generated(seed: u64, commits: usize) -> Generated {
    let mut scenario = Scenario::new(seed, commits);
    scenario.repository = REPOSITORY.into();
    let mut shifting = BudgetScenario::new("build-seconds", 100.0, 4.0);
    shifting.events.push(Event::Shift {
        at: commits * 3 / 5,
        by: 8.0,
    });
    shifting.samples = 3;
    let mut stepping = BudgetScenario::new("bundle-kib", 400.0, 2.0);
    stepping.threshold = 1e9;
    for at in (10..commits).step_by(10) {
        stepping.events.push(Event::Shift { at, by: 10.0 });
    }
    let mut flat = BudgetScenario::new("dependency-count", 42.0, 0.0);
    flat.threshold = 50.0;
    scenario.budgets = vec![shifting, stepping, flat];
    scenario.generate()
}

/// The compact history CI saved at commit `at` (counted from 0, the oldest): every run up
/// to it.
///
/// # Panics
/// When the runs cannot be packed.
#[must_use]
pub fn pack_at(history: &Generated, at: usize) -> Vec<u8> {
    pack_lacking(history, at, &[])
}

/// The compact history CI saved at commit `at`, lacking the runs of the commits `lacking`,
/// as one saved while those commits' own runs had not finished.
///
/// # Panics
/// When the runs cannot be packed.
#[must_use]
pub fn pack_lacking(history: &Generated, at: usize, lacking: &[usize]) -> Vec<u8> {
    let runs: Vec<_> = history
        .runs
        .iter()
        .zip(&history.measured)
        .filter(|(_, measured)| **measured <= at && !lacking.contains(measured))
        .map(|(run, _)| run.clone())
        .collect();
    let mut oldest_first = history.base.commits.clone();
    oldest_first.reverse();
    oldest_first.truncate(at + 1);
    let packed = pack_append(None, &runs, &oldest_first).expect("the runs pack");
    serde_json::to_vec(&packed.history).expect("the pack is JSON")
}

/// When CI saved the entries of commit `at`.
#[must_use]
pub fn saved_at(history: &Generated, at: usize) -> DateTime<Utc> {
    history.commit(at).committed_at + Duration::minutes(40)
}

/// Save on `host` the compact history CI saved at commit `at`, keyed `h<at>`.
pub fn save_history(host: &Host, history: &Generated, at: usize) {
    host.save(
        HISTORY,
        &format!("h{at:04}"),
        &history.base.base_ref,
        &history.commit(at).sha,
        saved_at(history, at),
        &[(PACK_FILE, pack_at(history, at))],
    );
}

/// Which cache the programs of a journey share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheKind {
    /// The default host directory.
    Host,
    /// The README's cache program, which offers claims.
    Program,
    /// A program that knows only `get` and `put`.
    Plain,
}

/// A working directory configured to read `repository`'s history from a host through the
/// stand-in provider, sharing one cache of `kind`.
pub struct Setup {
    dir: tempfile::TempDir,
    /// The cache kind configured.
    pub kind: CacheKind,
}

impl Setup {
    /// A working directory whose `onebudgetspec.yaml` lists `repositories` (YAML of the
    /// list's items, or empty for none), names the stand-in provider over `host`, and the
    /// cache `kind`.
    ///
    /// # Panics
    /// When the directory cannot be written.
    #[must_use]
    pub fn new(host: &Host, kind: CacheKind, repositories: &str) -> Self {
        let setup = Self {
            dir: tempfile::tempdir().expect("a temporary directory"),
            kind,
        };
        fs::write(
            setup.path().join("budget-cache.mjs"),
            readme_cache_program(),
        )
        .expect("the cache program");
        let cache = match kind {
            CacheKind::Host => json!({"from": "host"}),
            CacheKind::Program => json!({"command": setup.program_cache_command()}),
            CacheKind::Plain => json!({"command": setup.plain_cache_command()}),
        };
        let mut text = format!(
            "provider: {}\ncache: {}\n",
            json!(provider_command(host)),
            cache
        );
        if !repositories.is_empty() {
            text.push_str("repositories:\n");
            text.push_str(repositories);
        }
        fs::write(setup.path().join("onebudgetspec.yaml"), text).expect("the settings file");
        setup
    }

    /// The working directory.
    #[must_use]
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// The host cache's directory, `ONEBUDGETSPEC_CACHE_DIR`.
    #[must_use]
    pub fn host_cache(&self) -> PathBuf {
        self.path().join("host-cache")
    }

    /// The directory the README's cache program keeps its values in.
    #[must_use]
    pub fn program_cache(&self) -> PathBuf {
        self.path().join("program-cache")
    }

    fn program_cache_command(&self) -> Vec<String> {
        vec![
            "node".into(),
            self.path()
                .join("budget-cache.mjs")
                .to_string_lossy()
                .into_owned(),
            self.program_cache().to_string_lossy().into_owned(),
        ]
    }

    fn plain_cache_command(&self) -> Vec<String> {
        vec![
            "node".into(),
            fixture("plain-cache.mjs").to_string_lossy().into_owned(),
            self.path()
                .join("plain-cache")
                .to_string_lossy()
                .into_owned(),
        ]
    }

    /// The environment every program of the journey runs with.
    #[must_use]
    pub fn environment(&self) -> Vec<(String, String)> {
        vec![(
            "ONEBUDGETSPEC_CACHE_DIR".into(),
            self.host_cache().to_string_lossy().into_owned(),
        )]
    }

    /// A store reading the same cache through the library, asking `host`'s provider.
    ///
    /// # Panics
    /// When the commands name no program.
    #[must_use]
    pub fn store(&self, host: &Host) -> Store {
        let provider =
            ProgramProvider::new(Program::new(provider_command(host)).expect("a provider command"));
        match self.kind {
            CacheKind::Host => Store::new(provider, HostCache::new(self.host_cache())),
            CacheKind::Program => Store::new(
                provider,
                ProgramCache::new(
                    Program::new(self.program_cache_command()).expect("a cache command"),
                ),
            ),
            CacheKind::Plain => Store::new(
                provider,
                ProgramCache::new(
                    Program::new(self.plain_cache_command()).expect("a cache command"),
                ),
            ),
        }
    }
}

/// The unit of the generated repository's base branch, saved by CI.
#[must_use]
pub fn unit() -> Unit {
    Unit::new(REPOSITORY)
}

/// The repository of the shared history fixture with the most budgets.
pub const WIDGETS: &str = "example.test/owner/widgets";
/// The fixture's second repository.
pub const GADGETS: &str = "example.test/owner/gadgets";
/// The pull request of widgets whose result the fixture's CI saved and no base history
/// holds.
pub const PULL_REQUEST: &str = "pull/7";
/// Its head commit.
pub const PULL_HEAD: &str = "7777777777777777777777777777777777777777";
/// A pull request of widgets named by its branch alone, whose newest result the fixture's CI
/// saved and no base history holds: it no longer declares `build-seconds`, and
/// `bundle-kib` is worse.
pub const BRANCH_REQUEST: &str = "feature/six";
/// The head of its newest result.
pub const BRANCH_HEAD: &str = "6666666666666666666666666666666666666666";
/// The head of an older result of that branch, the base's newest run unchanged.
pub const BRANCH_OLDER_HEAD: &str = "6565656565656565656565656565656565656565";
/// A pull request of widgets whose head has no result yet.
pub const PENDING_REQUEST: &str = "pull/8";
/// Its head commit.
pub const PENDING_HEAD: &str = "8888888888888888888888888888888888888888";
/// Where the fixture's host state is committed: every layer's tests copy it and ask the same
/// questions of it, in `conformance/history/questions.json`.
#[must_use]
pub fn conformance_history() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/history")
}

fn fixture_budget(id: &str, file: &str, labels: &[&str], mean: f64, noise: f64) -> BudgetScenario {
    let mut budget = BudgetScenario::new(id, mean, noise);
    budget.file = file.into();
    budget.labels = labels.iter().map(|label| (*label).to_owned()).collect();
    budget
}

/// The fixture's two histories, each with the `analysis` its runs state.
#[must_use]
pub fn fixture_histories() -> Vec<Generated> {
    let web = "apps/web/budgets.yaml";
    let perf = "apps/web/perf/budgets.yaml";
    let api = "services/api/budgets.yaml";
    let mut widgets = Scenario::new(7, 60);
    widgets.repository = WIDGETS.into();
    let mut worse = fixture_budget("build-seconds", web, &["build", "web"], 100.0, 2.0);
    worse.events.push(Event::Shift { at: 45, by: 10.0 });
    worse.samples = 3;
    let mut fixed = fixture_budget("bundle-kib", web, &["size", "web"], 400.0, 2.0);
    fixed.events.push(Event::Shift { at: 25, by: 10.0 });
    fixed.events.push(Event::Fix { at: 40 });
    let mut accepted = fixture_budget("api-latency", api, &["latency"], 50.0, 1.0);
    accepted.events.push(Event::Shift { at: 25, by: 10.0 });
    accepted.events.push(Event::Limit {
        at: 35,
        threshold: 1000.0,
    });
    let mut fps = fixture_budget("frame-rate", perf, &["web", "latency"], 60.0, 0.5);
    fps.direction = onebudgetspec_core::Direction::Min;
    fps.threshold = 30.0;
    fps.unit = "fps".into();
    fps.events.push(Event::Shift { at: 50, by: -10.0 });
    let mut zero = fixture_budget("requests", api, &[], 0.0, 0.0);
    zero.unit = "requests".into();
    zero.threshold = 10.0;
    zero.figures = (0..60).map(|at| if at < 48 { 0.0 } else { 3.0 }).collect();
    let mut free = fixture_budget("cache-free", "ops/budgets.yaml", &["host"], 500.0, 3.0);
    free.commit_related = false;
    free.unit = "gib".into();
    let mut removed = fixture_budget("old-metric", "ops/budgets.yaml", &[], 10.0, 0.2);
    removed.events.push(Event::Remove { at: 40 });
    let mut renamed = fixture_budget("first-paint", web, &["web"], 800.0, 5.0);
    renamed.events.push(Event::Rename {
        at: 40,
        id: "first-contentful-paint".into(),
    });
    let mut moved = fixture_budget("queue-depth", api, &[], 20.0, 0.5);
    moved.events.push(Event::Move {
        at: 40,
        file: "services/queue/budgets.yaml".into(),
    });
    let mut gradual = fixture_budget(
        "heap-mib",
        "services/api/deep/er/budgets.yaml",
        &["memory"],
        300.0,
        1.0,
    );
    gradual.events.push(Event::Gradual {
        from: 20,
        commits: 35,
        by: 12.0,
    });
    let flat = fixture_budget("dependency-count", "budgets.yaml", &["size"], 42.0, 0.0);
    widgets.budgets = vec![
        worse, fixed, accepted, fps, zero, free, removed, renamed, moved, gradual, flat,
    ];
    let mut gadgets = Scenario::new(11, 40);
    gadgets.repository = GADGETS.into();
    let mut startup = fixture_budget("startup-ms", "app/budgets.yaml", &["latency"], 200.0, 3.0);
    startup.events.push(Event::Shift { at: 30, by: 6.0 });
    let mut memory = fixture_budget("memory-mib", "app/budgets.yaml", &["memory"], 120.0, 1.0);
    memory.events.push(Event::Shift { at: 25, by: -8.0 });
    gadgets.budgets = vec![startup, memory];
    let mut widgets = widgets.generate();
    let mut stated = onebudgetspec_core::measured::SavedAnalysis::default();
    stated.min_noise_ratio = Some(3.5);
    for run in &mut widgets.runs {
        run.analysis = Some(stated.clone());
    }
    vec![widgets, gadgets.generate()]
}

/// Write the fixture's host state into `directory`: each repository's commits and one
/// compact history at its newest commit in a directory of its own, the pull request's
/// result, and the checkout of widgets.
///
/// # Panics
/// When the state cannot be written.
pub fn write_fixture_host(directory: &Path) {
    let histories = fixture_histories();
    let mut served = serde_json::Map::new();
    for history in &histories {
        let name = history
            .base
            .repository
            .rsplit('/')
            .next()
            .expect("a repository name");
        served.insert(history.base.repository.clone(), json!(name));
        let host = HostDir(directory.join(name));
        let newest = history.commit(history.base.commits.len() - 1).clone();
        host.write_commits(&history.base.commits);
        let pack = pack_at(history, history.base.commits.len() - 1);
        host.add(
            HISTORY,
            &format!("history-{}", &newest.sha[..12]),
            &history.base.base_ref,
            &newest.sha,
            newest.committed_at + Duration::minutes(40),
            &[(PACK_FILE, pack)],
        );
        if history.base.repository == WIDGETS {
            let mut pull = history.runs.last().expect("a run").clone();
            pull.run.head_sha = PULL_HEAD.into();
            pull.run.run_id = "pull-7-run".into();
            pull.run.run_url = "https://example.test/owner/widgets/actions/runs/7".into();
            let completed = newest.committed_at + Duration::hours(2);
            pull.run.completed_at = completed.to_rfc3339();
            host.add(
                RESULTS,
                "results-pull-7",
                "feature/seven",
                PULL_HEAD,
                completed,
                &[(RUN_FILE, serde_json::to_vec_pretty(&pull).expect("JSON"))],
            );
            for (at, head, changed) in [(3, BRANCH_OLDER_HEAD, false), (4, BRANCH_HEAD, true)] {
                let mut pull = history.runs.last().expect("a run").clone();
                pull.run.head_sha = head.into();
                pull.run.run_id = format!("six-run-{at}");
                pull.run.run_url = format!("https://example.test/owner/widgets/actions/runs/6{at}");
                let completed = newest.committed_at + Duration::hours(at);
                pull.run.completed_at = completed.to_rfc3339();
                if changed {
                    drop_budget(&mut pull, "build-seconds");
                    worsen(&mut pull, "bundle-kib", 30.0);
                }
                host.add(
                    RESULTS,
                    &format!("results-six-{at}"),
                    BRANCH_REQUEST,
                    head,
                    completed,
                    &[(RUN_FILE, serde_json::to_vec_pretty(&pull).expect("JSON"))],
                );
            }
        }
    }
    fs::write(
        directory.join("repositories.json"),
        serde_json::to_vec_pretty(&Value::Object(served)).expect("JSON"),
    )
    .expect("written");
    fs::write(
        directory.join("workspace.json"),
        serde_json::to_vec_pretty(
            &json!({"repository": WIDGETS, "head_sha": PULL_HEAD, "head_ref": "feature/seven", "clean": true}),
        )
        .expect("JSON"),
    )
    .expect("written");
}

/// How many base commits before its newest the checkpointed fixture host's checkpoint is.
pub const CHECKPOINT_BACK: usize = 8;

/// Write the fixture host as [`write_fixture_host`] does, but each repository's history
/// saved as a base branch writing checkpoints saves it: one compact history at the commit
/// [`CHECKPOINT_BACK`] before its newest, then one results entry a base push after it, each
/// holding its own run. The third push after the checkpoint saved nothing, and the next
/// filled its run in, naming it in its `history-update.json`.
///
/// # Panics
/// When the state cannot be written.
pub fn write_checkpointed_fixture_host(directory: &Path) {
    write_fixture_host(directory);
    for history in &fixture_histories() {
        let name = history
            .base
            .repository
            .rsplit('/')
            .next()
            .expect("a repository name");
        let host = HostDir(directory.join(name));
        let newest = history.base.commits.len() - 1;
        let checkpoint = newest - CHECKPOINT_BACK;
        let _ = fs::remove_dir_all(
            host.0
                .join("files")
                .join(format!("history-{}", &history.commit(newest).sha[..12])),
        );
        let _ = fs::remove_file(host.0.join("artifacts").join(format!("{HISTORY}.json")));
        let at = history.commit(checkpoint).clone();
        host.add(
            HISTORY,
            &format!("history-{}", &at.sha[..12]),
            &history.base.base_ref,
            &at.sha,
            at.committed_at + Duration::minutes(40),
            &[(PACK_FILE, pack_at(history, checkpoint))],
        );
        let skipped = checkpoint + 3;
        for pushed in checkpoint + 1..=newest {
            if pushed == skipped {
                continue;
            }
            let commit = history.commit(pushed);
            let run = history
                .run_at(pushed)
                .expect("every commit measured")
                .clone();
            let mut files = vec![(RUN_FILE, serde_json::to_vec_pretty(&run).expect("JSON"))];
            if pushed == skipped + 1 {
                let filled = history.run_at(skipped).expect("measured").clone();
                let update = HistoryUpdate::new(
                    history.base.repository.clone(),
                    history.base.base_ref.clone(),
                    commit.sha.clone(),
                    vec![filled],
                );
                files.push((
                    UPDATE_FILE,
                    serde_json::to_vec_pretty(&update).expect("JSON"),
                ));
            }
            host.add(
                RESULTS,
                &format!("results-base-{pushed:03}"),
                &history.base.base_ref,
                &commit.sha,
                commit.committed_at + Duration::minutes(30),
                &files,
            );
        }
    }
}

fn drop_budget(run: &mut MeasuredRun, id: &str) {
    run.run.catalog.retain(|budget| budget.id != id);
    run.run.results.results.retain(|result| result.id != id);
    run.run.unavailable.retain(|budget| budget.id != id);
}

/// Budget `id`'s result in `run` measured `by` more, judged against its limit.
fn worsen(run: &mut MeasuredRun, id: &str, by: f64) {
    let result = run
        .run
        .results
        .results
        .iter_mut()
        .find(|result| result.id == id)
        .expect("the budget's result");
    let value = result.actual.expect("a value") + by;
    let (verdict, headroom, percent) =
        onebudgetspec_core::judge(result.direction, result.threshold, value);
    result.verdict = verdict;
    result.actual = Some(value);
    result.headroom = Some(headroom);
    result.headroom_percent = percent;
}

/// One repository's state directory as the stand-in provider reads it.
struct HostDir(PathBuf);

impl HostDir {
    fn write_commits(&self, commits: &[Commit]) {
        let listed: Vec<Value> = commits
            .iter()
            .enumerate()
            .map(|(at, commit)| {
                json!({
                    "sha": commit.sha, "summary": commit.summary, "author": commit.author,
                    "committed_at": commit.committed_at, "url": commit.url,
                    "parents": commits.get(at + 1).map(|parent| vec![parent.sha.clone()]).unwrap_or_default(),
                })
            })
            .collect();
        fs::create_dir_all(&self.0).expect("a directory");
        fs::write(
            self.0.join("commits.json"),
            serde_json::to_vec_pretty(&Value::Array(listed)).expect("JSON"),
        )
        .expect("written");
    }

    fn add(
        &self,
        artifact: &str,
        key: &str,
        branch: &str,
        head_sha: &str,
        created_at: DateTime<Utc>,
        files: &[(&str, Vec<u8>)],
    ) {
        let directory = self.0.join("files").join(key);
        fs::create_dir_all(&directory).expect("the entry's directory");
        for (name, bytes) in files {
            fs::write(directory.join(name), bytes).expect("the entry's file");
        }
        let listing = self.0.join("artifacts").join(format!("{artifact}.json"));
        fs::create_dir_all(listing.parent().expect("a directory")).expect("a directory");
        let mut entries: Vec<Value> = fs::read(&listing)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        entries.insert(
            0,
            json!({"key": key, "ref": branch, "head_sha": head_sha, "created_at": created_at, "expired": false}),
        );
        fs::write(
            listing,
            serde_json::to_vec_pretty(&Value::Array(entries)).expect("JSON"),
        )
        .expect("written");
    }
}

/// A reader of the fixture host: a copy of it, a working directory whose project file names
/// the stand-in provider over that copy, the host cache and both repositories, and a home
/// and user configuration directory of its own, so no user file is read.
pub struct FixtureReader {
    dir: tempfile::TempDir,
}

impl Default for FixtureReader {
    fn default() -> Self {
        Self::new()
    }
}

impl FixtureReader {
    /// A reader of a fresh copy of the committed fixture host, its cache empty.
    ///
    /// # Panics
    /// When the directory cannot be written.
    #[must_use]
    pub fn new() -> Self {
        Self::over(|host| copy_tree(&conformance_history().join("host"), host))
    }

    /// A reader of the fixture host saved as a base branch writing checkpoints saves it
    /// ([`write_checkpointed_fixture_host`]), its cache empty.
    ///
    /// # Panics
    /// When the directory cannot be written.
    #[must_use]
    pub fn checkpointed() -> Self {
        Self::over(write_checkpointed_fixture_host)
    }

    fn over(write_host: impl FnOnce(&Path)) -> Self {
        let reader = Self {
            dir: tempfile::tempdir().expect("a temporary directory"),
        };
        write_host(&reader.host());
        let provider = vec![
            "node".to_owned(),
            fixture("provider.mjs").to_string_lossy().into_owned(),
            reader.host().to_string_lossy().into_owned(),
        ];
        fs::write(
            reader.path().join("onebudgetspec.yaml"),
            format!(
                "provider: {}\ncache: {{from: host}}\nrepositories:\n  - repository: {WIDGETS}\n  - repository: {GADGETS}\n",
                json!(provider)
            ),
        )
        .expect("the settings file");
        for directory in ["xdg", "home"] {
            fs::create_dir_all(reader.path().join(directory)).expect("a directory");
        }
        reader
    }

    /// The working directory.
    #[must_use]
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// The copy of the host the provider answers from.
    #[must_use]
    pub fn host(&self) -> PathBuf {
        self.path().join("host")
    }

    /// The environment every program reading it runs with.
    #[must_use]
    pub fn environment(&self) -> Vec<(String, String)> {
        let at = |name: &str| self.path().join(name).to_string_lossy().into_owned();
        vec![
            ("ONEBUDGETSPEC_CACHE_DIR".into(), at("cache")),
            ("XDG_CONFIG_HOME".into(), at("xdg")),
            ("HOME".into(), at("home")),
            ("APPDATA".into(), at("xdg")),
            ("LOCALAPPDATA".into(), at("home")),
        ]
    }

    /// How many requests the provider has received: its log's lines naming an `op`, and
    /// not those it writes on holding or answering one.
    #[must_use]
    pub fn requests(&self) -> usize {
        fs::read_to_string(self.host().join("requests.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter(|line| {
                serde_json::from_str::<Value>(line).is_ok_and(|entry| entry.get("op").is_some())
            })
            .count()
    }
}

/// Copy every file under `from` to `to`.
///
/// # Panics
/// When a file cannot be read or written.
pub fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("a directory");
    for entry in fs::read_dir(from).expect("a readable directory") {
        let entry = entry.expect("an entry");
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copied");
        }
    }
}

/// `value` with every `observed_at` and `refreshed_at` removed, and every `window` too when
/// `windows` is set: what is the same however often, and whenever, a question is asked.
#[must_use]
pub fn steady(mut value: Value, windows: bool) -> Value {
    fn strip(value: &mut Value, windows: bool) {
        match value {
            Value::Object(fields) => {
                fields.remove("observed_at");
                fields.remove("refreshed_at");
                if windows {
                    fields.remove("window");
                }
                fields.values_mut().for_each(|inner| strip(inner, windows));
            }
            Value::Array(items) => items.iter_mut().for_each(|inner| strip(inner, windows)),
            _ => {}
        }
    }
    strip(&mut value, windows);
    value
}

/// The scale workload of `history-query-seconds`: 20 repositories holding 10,000 budgets,
/// 5,000 of them in one, each repository with 200 measured base commits.
pub const SCALE_REPOSITORIES: usize = 20;
/// The budgets of the scale workload's largest repository.
pub const SCALE_LARGEST: usize = 5_000;
/// Every budget of the scale workload.
pub const SCALE_BUDGETS: usize = 10_000;
/// The measured base commits of each repository of the scale workload.
pub const SCALE_COMMITS: usize = 200;

/// The repository `index` of the scale workload.
#[must_use]
pub fn scale_repository(index: usize) -> String {
    format!("example.test/scale/repository-{index:02}")
}

/// The budgets of the scale workload's repository `index`: [`SCALE_LARGEST`] in the first,
/// the rest shared among the others, the first of them taking one more each until every one
/// of [`SCALE_BUDGETS`] is held.
#[must_use]
pub fn scale_budgets_of(index: usize) -> usize {
    let rest = SCALE_BUDGETS - SCALE_LARGEST;
    let others = SCALE_REPOSITORIES - 1;
    match index {
        0 => SCALE_LARGEST,
        _ => rest / others + usize::from(index <= rest % others),
    }
}

/// Fill the host cache `directory` with the scale workload, as a provider would have, each
/// repository's compact history and derived file; budgets spread over nested folders, a
/// share of them shifting.
///
/// # Panics
/// When the histories cannot be packed or the directory written.
pub fn write_scale_cache(directory: &Path) {
    std::thread::scope(|scope| {
        for index in 0..SCALE_REPOSITORIES {
            scope.spawn(move || {
                let count = scale_budgets_of(index);
                let mut scenario =
                    Scenario::new(1_000 + u64::try_from(index).unwrap_or(0), SCALE_COMMITS);
                scenario.repository = scale_repository(index);
                scenario.budgets = (0..count)
                    .map(|budget| {
                        let mut scenario = BudgetScenario::new(
                            format!("budget-{budget:05}"),
                            100.0 + real(budget % 17),
                            1.0 + real(budget % 5),
                        );
                        scenario.file = format!(
                            "area-{:02}/part-{:02}/budgets.yaml",
                            budget % 23,
                            budget % 7
                        );
                        if budget % 10 == 0 {
                            scenario.events.push(Event::Shift {
                                at: 120 + budget % 60,
                                by: 6.0,
                            });
                        }
                        scenario
                    })
                    .collect();
                scenario
                    .generate()
                    .write_cache(directory)
                    .expect("the scale history is written");
            });
        }
    });
}

/// The repository of the judged history.
pub const JUDGED: &str = "example.test/owner/judged";
/// The commits of the judged history.
pub const JUDGED_COMMITS: usize = 260;

/// A budget of the judged history whose figure is `shape(at)` at commit `at`, with noise
/// of deviation `noise` added by a seeded draw.
fn shaped(id: &str, noise: f64, shape: impl Fn(usize) -> f64) -> BudgetScenario {
    let mut budget = BudgetScenario::new(id, 100.0, noise);
    let mut draw = onebudgetspec_core::testing::Random(u64::try_from(id.len()).unwrap_or(1) * 7919);
    budget.figures = (0..JUDGED_COMMITS)
        .map(|at| shape(at) + noise * draw.normal())
        .collect();
    budget.threshold = 1e6;
    budget
}

/// The history the library's own tests judge, as one repository's base branch of
/// [`JUDGED_COMMITS`] commits: a sudden and a gradual regression, one fixed, one accepted
/// and one still open since before the newest 200 runs with 12 worsening steps after it; a
/// budget that changed its unit, its command, its limit and its timeout; one removed, one
/// renamed and one moved; one that is not commit related; figures whose statistics are not
/// finite, and a regression past any percentage. Every run states `min_noise_ratio` 3.5.
#[must_use]
pub fn judged_history() -> Generated {
    let mut scenario = Scenario::new(61, JUDGED_COMMITS);
    scenario.repository = JUDGED.into();
    let mut sudden = BudgetScenario::new("sudden", 100.0, 2.0);
    sudden.events.push(Event::Shift { at: 230, by: 8.0 });
    let mut gradual = BudgetScenario::new("gradual", 100.0, 1.0);
    gradual.events.push(Event::Gradual {
        from: 150,
        commits: 100,
        by: 12.0,
    });
    let mut fixed = BudgetScenario::new("fixed", 100.0, 2.0);
    fixed.events.push(Event::Shift { at: 200, by: 8.0 });
    fixed.events.push(Event::Fix { at: 235 });
    let mut accepted = BudgetScenario::new("accepted", 100.0, 2.0);
    accepted.threshold = 110.0;
    accepted.events.push(Event::Shift { at: 210, by: 8.0 });
    accepted.events.push(Event::Limit {
        at: 225,
        threshold: 200.0,
    });
    let mut unit = BudgetScenario::new("unit-changed", 100.0, 2.0);
    unit.events.push(Event::Unit {
        at: 220,
        unit: "ms".into(),
        factor: 1000.0,
    });
    let mut command = BudgetScenario::new("command-changed", 100.0, 2.0);
    command.events.push(Event::Shift { at: 205, by: 8.0 });
    command.events.push(Event::Command {
        at: 228,
        command: vec!["node".into(), "measure-v2.js".into()],
    });
    let mut limit = BudgetScenario::new("limit-changed", 100.0, 2.0);
    limit.events.push(Event::Limit {
        at: 220,
        threshold: 150.0,
    });
    let mut timeout = BudgetScenario::new("timeout-changed", 100.0, 2.0);
    timeout.events.push(Event::Timeout {
        at: 220,
        seconds: Some(90),
    });
    let mut removed = BudgetScenario::new("removed", 100.0, 2.0);
    removed.events.push(Event::Shift { at: 200, by: 8.0 });
    removed.events.push(Event::Remove { at: 240 });
    let mut renamed = BudgetScenario::new("renamed", 100.0, 2.0);
    renamed.events.push(Event::Rename {
        at: 240,
        id: "renamed-now".into(),
    });
    let mut moved = BudgetScenario::new("moved", 100.0, 2.0);
    moved.events.push(Event::Move {
        at: 240,
        file: "elsewhere/budgets.yaml".into(),
    });
    let mut unrelated = BudgetScenario::new("not-commit-related", 100.0, 2.0);
    unrelated.commit_related = false;
    unrelated.events.push(Event::Shift { at: 230, by: 8.0 });
    unrelated.events.push(Event::Limit {
        at: 235,
        threshold: 400.0,
    });
    // Open since commit 30, 230 commits ago, then worse again every 15 commits from 60, 12
    // times.
    let old = shaped("old", 1.0, |at| {
        let steps = if at < 60 { 0 } else { (at - 60) / 15 + 1 };
        let opened = if at < 30 { 0.0 } else { 6.0 };
        100.0 + opened + 6.0 * real(steps.min(12))
    });
    let mut unbounded = BudgetScenario::new("unbounded", 1.0, 0.1);
    unbounded.threshold = 1e300;
    unbounded.figures = (0..JUDGED_COMMITS)
        .map(|at| if at % 2 == 0 { -1.7e308 } else { 1.7e308 })
        .collect();
    let mut tiny = BudgetScenario::new("tiny", 1.0, 0.1);
    tiny.threshold = 1e300;
    tiny.figures = (0..JUDGED_COMMITS)
        .map(|at| {
            if at < 240 {
                1e-300 * (1.0 + 0.01 * real(at % 3))
            } else {
                1e10
            }
        })
        .collect();
    scenario.budgets = vec![
        sudden, gradual, fixed, accepted, unit, command, limit, timeout, removed, renamed, moved,
        unrelated, old, unbounded, tiny,
    ];
    let mut generated = scenario.generate();
    let mut stated = onebudgetspec_core::measured::SavedAnalysis::default();
    stated.min_noise_ratio = Some(3.5);
    for run in &mut generated.runs {
        run.analysis = Some(stated.clone());
    }
    generated
}

/// A count as a float: exact, since every one here is far under 2^32.
fn real(count: usize) -> f64 {
    f64::from(u32::try_from(count).unwrap_or(u32::MAX))
}

/// `count` commits of `repository`'s main, oldest first, an hour apart from 2026-01-01.
#[must_use]
pub fn hourly_commits(repository: &str, count: usize) -> Vec<Commit> {
    let start = DateTime::<Utc>::from_timestamp(1_767_225_600, 0).unwrap_or_default();
    (0..count)
        .map(|at| {
            let sha = format!(
                "{:040x}",
                0x00c0_ffee_u64 * 1_000 + u64::try_from(at).unwrap_or(0)
            );
            let mut commit = Commit::new(
                sha.clone(),
                format!("commit {at}"),
                "A Person",
                start + Duration::hours(i64::try_from(at).unwrap_or(0)),
            );
            commit.url = Some(format!("https://example.test/{repository}/commit/{sha}"));
            commit
        })
        .collect()
}

/// The run CI saves of `report` and `list`, as `check --json` (or `record --json`) and
/// `list --json` printed them, measured at `commit` of `repository`'s main.
///
/// # Panics
/// When either is not the document it should be.
#[must_use]
pub fn run_of(
    report: &str,
    list: &str,
    repository: &str,
    commit: &Commit,
) -> onebudgetspec_core::measured::MeasuredRun {
    use onebudgetspec_core::comparison::BudgetRun;
    use onebudgetspec_core::measured::{MeasuredList, MeasuredReport, MeasuredRun};
    let report: MeasuredReport = serde_json::from_str(report).expect("a check report");
    let list: MeasuredList = serde_json::from_str(list).expect("a list report");
    let run = BudgetRun {
        schema_version: 1,
        repository: repository.into(),
        head_sha: commit.sha.clone(),
        base_ref: "main".into(),
        run_id: format!("run-{}", &commit.sha[..8]),
        run_url: format!("https://ci.example.test/{}", &commit.sha[..8]),
        attempt: 1,
        completed_at: (commit.committed_at + Duration::minutes(30)).to_rfc3339(),
        catalog: Vec::new(),
        results: report.report.clone(),
        unavailable: Vec::new(),
        enforcement_exclude_labels: Vec::new(),
        result_notes: Vec::new(),
    };
    MeasuredRun::from_parts(run, report, list)
}

/// Serve `runs`, measured at `commits` (both oldest first), as CI saves them: the branch's
/// commits, and one compact history at the newest commit.
///
/// # Panics
/// When the runs cannot be packed.
pub fn serve_as_ci(
    host: &Host,
    runs: &[onebudgetspec_core::measured::MeasuredRun],
    commits: &[Commit],
) {
    let mut newest_first = commits.to_vec();
    newest_first.reverse();
    host.set_commits(&newest_first);
    let packed = pack_append(None, runs, commits).expect("the runs pack");
    let newest = commits.last().expect("a commit");
    host.save(
        HISTORY,
        &format!("history-{}", &newest.sha[..8]),
        "main",
        &newest.sha,
        newest.committed_at + Duration::hours(1),
        &[(
            PACK_FILE,
            serde_json::to_vec(&packed.history).expect("JSON"),
        )],
    );
}
