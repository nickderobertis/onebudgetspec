//! What the history journeys share: a CI host the `provider.mjs` stand-in answers the
//! provider protocol from, histories generated to fill it, and the README's cache program.

use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, Utc};
use onebudgetspec_core::history::cache::{HostCache, Program, ProgramCache};
use onebudgetspec_core::history::provider::ProgramProvider;
use onebudgetspec_core::history::{Commit, PACK_FILE, Store, Unit, pack_append};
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
        for artifact in [HISTORY, RESULTS] {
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

/// A budget of the fixture: `id` in `file`, labelled `labels`.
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
                &[(
                    onebudgetspec_core::history::RUN_FILE,
                    serde_json::to_vec_pretty(&pull).expect("JSON"),
                )],
            );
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
        let reader = Self {
            dir: tempfile::tempdir().expect("a temporary directory"),
        };
        copy_tree(&conformance_history().join("host"), &reader.host());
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

    /// How many requests the provider has received.
    #[must_use]
    pub fn requests(&self) -> usize {
        fs::read_to_string(self.host().join("requests.jsonl"))
            .unwrap_or_default()
            .lines()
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
