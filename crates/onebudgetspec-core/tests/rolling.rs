//! A base branch's history kept as one rolling entry per base push, written by
//! [`history::roll`] and read back through a [`Store`], against the same pushes saved as an
//! earlier release saved them: a results entry each and a compact history at each
//! checkpoint, read whole.
//!
//! Both are served by [`Ci`], which lists in pages of 100 as a host does, holds pull requests'
//! results between the base's, and records everything it is asked.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{Duration, Utc};
use onebudgetspec_core::config::Sources;
use onebudgetspec_core::history::cache::{Cache, CacheError};
use onebudgetspec_core::history::provider::{
    CommitListing, CommitsQuery, Cost, Downloaded, EntriesQuery, ListedCommit, ListedEntry,
    Listing, Provider, ProviderError, Workspace,
};
use onebudgetspec_core::history::rolling::{BasePush, RolledCheckpoint};
use onebudgetspec_core::history::{
    self, BudgetQuery, ChangeQuery, ChangeRowsQuery, Commit, ExportQuery, HistoryPack,
    HistorySetup, HistoryUpdate, ListQuery, PACK_FILE, Push, PushListings, ROLLING_ARTIFACT,
    RUN_FILE, Reader, RolledPush, ShiftsQuery, Store, TreeQuery, UPDATE_FILE, Unit, Update,
};
use onebudgetspec_core::measured::MeasuredRun;
use onebudgetspec_core::testing::{BudgetScenario, Event, Generated, Scenario};
use serde_json::Value;

const HISTORY: &str = "budget-history";
const RESULTS: &str = "budget-results";
const LOOK: &str = "entries budget-history-rolling newest 100: 1 page";

fn count(value: usize) -> NonZeroU32 {
    NonZeroU32::new(u32::try_from(value).unwrap()).unwrap()
}

#[derive(Default)]
struct Saved {
    /// Newest first.
    entries: HashMap<String, Vec<ListedEntry>>,
    files: HashMap<String, Vec<(String, Vec<u8>)>>,
    /// Newest first.
    commits: Vec<Commit>,
    asked: Vec<String>,
    /// Artifacts whose every listing stops after so many entries, as an incomplete one.
    cut: HashMap<String, usize>,
    /// Entries whose download fails, though the host lists them.
    failing: HashSet<String>,
}

/// A CI host; its clones share it.
#[derive(Default, Clone)]
struct Ci(Arc<Mutex<Saved>>);

impl Ci {
    fn saved(&self) -> MutexGuard<'_, Saved> {
        self.0.lock().unwrap()
    }

    fn save(&self, artifact: &str, entry: ListedEntry, files: Vec<(String, Vec<u8>)>) {
        let mut saved = self.saved();
        saved.files.insert(entry.key.clone(), files);
        let listed = saved.entries.entry(artifact.to_owned()).or_default();
        listed.insert(0, entry);
    }

    fn remove(&self, artifact: &str, key: &str) {
        let mut saved = self.saved();
        saved.files.remove(key).expect("an entry saved");
        let listed = saved.entries.get_mut(artifact).unwrap();
        listed.retain(|entry| entry.key != key);
    }

    /// What was asked since the last call.
    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.saved().asked)
    }

    fn listing(&self, artifact: &str) -> Listing {
        let listing = self
            .entries(&EntriesQuery::new("owner/repo", artifact))
            .unwrap();
        self.asked();
        listing
    }
}

impl Provider for Ci {
    fn workspace(&self, _: &Path) -> Result<Workspace, ProviderError> {
        Err(ProviderError::new("no checkout"))
    }

    fn entries(&self, query: &EntriesQuery) -> Result<Listing, ProviderError> {
        let mut saved = self.saved();
        let all = saved
            .entries
            .get(&query.artifact)
            .cloned()
            .unwrap_or_default();
        let revision = format!(
            "{}:{}",
            all.first().map_or("none", |entry| &entry.key),
            all.len()
        );
        let of = query
            .newest
            .map_or_else(String::new, |newest| format!(" newest {newest}"));
        let asked = format!("entries {}{of}", query.artifact);
        if query.revision.as_ref() == Some(&revision) {
            saved.asked.push(format!("{asked}: unchanged"));
            return Ok(Listing::unchanged(Some(revision), Cost::new(1, 0).unwrap()));
        }
        let newer: Vec<ListedEntry> = all
            .iter()
            .take_while(|entry| Some(&entry.key) != query.after.as_ref())
            .cloned()
            .collect();
        let most = query
            .newest
            .map_or(usize::MAX, |newest| usize::try_from(newest.get()).unwrap());
        let cut = saved.cut.get(&query.artifact).copied();
        let held: Vec<ListedEntry> = newer
            .iter()
            .take(most.min(cut.unwrap_or(usize::MAX)))
            .cloned()
            .collect();
        let pages = held.len().div_ceil(100).max(1);
        saved.asked.push(format!(
            "{asked}: {pages} page{}",
            if pages == 1 { "" } else { "s" }
        ));
        let requests = u32::try_from(pages).unwrap();
        let complete = held.len() == newer.len();
        Ok(Listing::new(
            held,
            complete,
            cut.is_none().then_some(revision),
            Cost::new(requests, requests).unwrap(),
        ))
    }

    fn entry(&self, _: &str, key: &str, output: &Path) -> Result<Downloaded, ProviderError> {
        let mut saved = self.saved();
        saved.asked.push(format!("entry {key}"));
        if saved.failing.contains(key) {
            return Err(ProviderError::new(format!("the host refused {key}")));
        }
        let files = saved
            .files
            .get(key)
            .ok_or_else(|| ProviderError::new(format!("no entry {key}")))?;
        for (name, bytes) in files {
            fs::write(output.join(name), bytes).unwrap();
        }
        Ok(Downloaded::new(
            files.iter().map(|(name, _)| name.clone()).collect(),
            Cost::new(1, 1).unwrap(),
        ))
    }

    fn commits(&self, query: &CommitsQuery) -> Result<CommitListing, ProviderError> {
        let mut saved = self.saved();
        saved.asked.push("commits".into());
        let commits = saved
            .commits
            .iter()
            .take_while(|commit| Some(&commit.sha) != query.after.as_ref())
            .map(|commit| ListedCommit::new(commit.clone(), Vec::new()))
            .collect();
        Ok(CommitListing::new(commits, true, Cost::new(1, 1).unwrap()))
    }
}

/// A cache in memory that offers no claims; its clones share it.
#[derive(Default, Clone)]
struct Memory(Arc<Mutex<HashMap<String, Vec<u8>>>>);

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

fn unit() -> Unit {
    Unit::new("owner/repo")
}

/// One base branch, its pushes saved on two hosts.
struct Branch {
    generated: Generated,
    /// The branch now, oldest first.
    commits: Vec<Commit>,
    every: usize,
    fold_limit: usize,
    /// Rolling entries, and each push's results.
    rolling: Ci,
    /// Each push's results, and a compact history at each checkpoint.
    whole: Ci,
}

impl Branch {
    fn new(commits: usize, every: usize, fold_limit: usize) -> Self {
        let mut scenario = Scenario::new(41, commits);
        let mut shifting = BudgetScenario::new("shifting", 100.0, 1.0);
        for at in (4..commits).step_by(11) {
            shifting.events.push(Event::Shift { at, by: 9.0 });
        }
        scenario.budgets = vec![shifting, BudgetScenario::new("steady", 20.0, 0.5)];
        Self {
            generated: scenario.generate(),
            commits: Vec::new(),
            every,
            fold_limit,
            rolling: Ci::default(),
            whole: Ci::default(),
        }
    }

    /// Add commit `at` to the branch, on both hosts.
    fn commit(&mut self, at: usize) {
        self.commits.push(self.generated.commit(at).clone());
        self.list_commits();
    }

    fn list_commits(&self) {
        for ci in [&self.rolling, &self.whole] {
            ci.saved().commits = self.commits.iter().rev().cloned().collect();
        }
    }

    fn run(&self, at: usize) -> MeasuredRun {
        self.generated.run_at(at).unwrap().clone()
    }

    /// The run of commit `at` measured again by a re-run of its job.
    fn rerun(&self, at: usize) -> MeasuredRun {
        let mut run = self.run(at);
        run.run.attempt += 1;
        let result = &mut run.run.results.results[1];
        let value = result.actual.unwrap() + 0.25;
        let (verdict, headroom, percent) =
            onebudgetspec_core::judge(result.direction, result.threshold, value);
        result.verdict = verdict;
        result.actual = Some(value);
        result.headroom = Some(headroom);
        result.headroom_percent = percent;
        run
    }

    fn entry(&self, key: &str, head_sha: &str) -> ListedEntry {
        let at = self.commits.iter().position(|held| held.sha == head_sha);
        let commit = &self.commits[at.unwrap_or(self.commits.len() - 1)];
        ListedEntry::new(
            key,
            "main",
            head_sha,
            commit.committed_at + Duration::minutes(30),
        )
    }

    /// Save `files` as results entry `key` on both hosts, three pull requests' results after
    /// it.
    fn save_results(&self, key: &str, head_sha: &str, files: &[(String, Vec<u8>)]) {
        for ci in [&self.rolling, &self.whole] {
            let entry = self.entry(key, head_sha);
            for pull in 0..3 {
                let mut other = entry.clone();
                other.key = format!("pull-{pull}-after-{key}");
                other.branch = format!("feature/{pull}");
                other.head_sha = format!("{pull:040}");
                ci.save(RESULTS, other, Vec::new());
            }
            // Listed in the order saved: the pull requests' before this one are older.
            ci.save(RESULTS, entry, files.to_vec());
        }
    }

    /// The results of `run`, which filled in `filled`, as `key`.
    fn save_run(&self, key: &str, run: &MeasuredRun, filled: Vec<MeasuredRun>) {
        let head_sha = &run.run.head_sha;
        let mut files = vec![(RUN_FILE.to_owned(), serde_json::to_vec(run).unwrap())];
        if !filled.is_empty() {
            let update = HistoryUpdate::new("owner/repo", "main", head_sha, filled);
            files.push((UPDATE_FILE.to_owned(), serde_json::to_vec(&update).unwrap()));
        }
        self.save_results(key, head_sha, &files);
    }

    /// What a push of `run` that filled in `filled` writes, its cache empty.
    fn rolled(&self, run: &MeasuredRun, filled: Vec<MeasuredRun>) -> RolledPush {
        let store = Store::new(self.rolling.clone(), Memory::default());
        let through = self
            .commits
            .iter()
            .position(|commit| commit.sha == run.run.head_sha)
            .unwrap();
        let push = Push::new(run.clone(), self.commits[..=through].to_vec()).filling(filled);
        history::roll(&store, &unit(), &push, count(self.every)).unwrap()
    }

    /// Save `rolled` as rolling entry `key`, and, where it holds a checkpoint, the compact
    /// history an earlier release would have written, which it is, as `checkpoint-<key>`.
    fn publish(&self, key: &str, rolled: &RolledPush) {
        let head_sha = &rolled.run.run.head_sha;
        let files = rolled
            .files()
            .unwrap()
            .into_iter()
            .map(|(name, bytes)| (name.to_owned(), bytes))
            .collect();
        self.rolling
            .save(ROLLING_ARTIFACT, self.entry(key, head_sha), files);
        if let Some(checkpoint) = &rolled.checkpoint {
            let bytes = serde_json::to_vec(checkpoint).unwrap();
            let earlier = serde_json::to_vec(&self.checkpoint_through(head_sha)).unwrap();
            assert!(bytes == earlier, "the checkpoint of {key}");
            self.whole.save(
                HISTORY,
                self.entry(&format!("checkpoint-{key}"), head_sha),
                vec![(PACK_FILE.to_owned(), bytes)],
            );
        }
    }

    /// The compact history an earlier release writes at `head_sha`: the newest before it, with
    /// each base push's results since folded onto it.
    fn checkpoint_through(&self, head_sha: &str) -> HistoryPack {
        let saved = self.whole.saved();
        let through = self
            .commits
            .iter()
            .position(|commit| commit.sha == head_sha)
            .unwrap();
        let commits = &self.commits[..=through];
        let before: Option<HistoryPack> = saved
            .entries
            .get(HISTORY)
            .and_then(|entries| entries.first())
            .map(|entry| serde_json::from_slice(&saved.files[&entry.key][0].1).unwrap());
        // The first checkpoint follows the branch's start; a re-run's, its own commit.
        let mut updates: Vec<ListedEntry> = before.as_ref().map_or_else(
            || {
                commits
                    .iter()
                    .filter_map(|commit| {
                        saved.entries[RESULTS]
                            .iter()
                            .find(|entry| entry.branch == "main" && entry.head_sha == commit.sha)
                            .cloned()
                    })
                    .collect()
            },
            |before| history::updates_after(before, &saved.entries[RESULTS], commits),
        );
        if updates.is_empty() {
            let own = saved.entries[RESULTS]
                .iter()
                .find(|entry| entry.head_sha == head_sha);
            updates.extend(own.cloned());
        }
        let updates: Vec<Update> = updates
            .iter()
            .filter_map(|entry| {
                let files = &saved.files[&entry.key];
                let file = |name: &str| {
                    files
                        .iter()
                        .find(|(held, _)| held == name)
                        .map(|(_, bytes)| bytes)
                };
                let run: MeasuredRun = serde_json::from_slice(file(RUN_FILE)?).ok()?;
                let update = file(UPDATE_FILE)
                    .map(|bytes| serde_json::from_slice::<HistoryUpdate>(bytes).unwrap());
                (run.run.head_sha == entry.head_sha).then(|| {
                    Update::new(run, update.map(|update| update.filled).unwrap_or_default())
                })
            })
            .collect();
        history::fold(before.as_ref(), &updates, commits)
            .unwrap()
            .packed
            .history
    }

    /// Commit `at` pushed: its results saved, then its rolling entry `b<at>`.
    fn push(&mut self, at: usize) -> RolledPush {
        self.commit(at);
        self.save_run(&format!("r{at:04}"), &self.run(at), Vec::new());
        self.roll_on(at)
    }

    fn roll_on(&self, at: usize) -> RolledPush {
        let rolled = self.rolled(&self.run(at), Vec::new());
        self.publish(&format!("b{at:04}"), &rolled);
        rolled
    }

    /// A store of `ci` over `cache`.
    fn store(&self, ci: &Ci, cache: &Memory) -> Store {
        Store::new(ci.clone(), cache.clone()).with_fold_limit(count(self.fold_limit))
    }

    /// Assert that a first load of the rolling host answers as the whole read of the other
    /// host does, and give what the first load asked.
    fn assert_read(&self, what: &str) -> Vec<String> {
        let whole = answers(&self.store(&self.whole, &Memory::default()));
        self.rolling.asked();
        let store = self.store(&self.rolling, &Memory::default());
        let read = answers(&store);
        assert_same(&read, &whole, what);
        let asked = self.rolling.asked();
        // A base commit judged as a change, which also reads that commit's own results entry.
        let landed = &self.commits[self.commits.len() / 2].sha;
        let whole = self.store(&self.whole, &Memory::default());
        assert_eq!(change(&store, landed), change(&whole, landed), "{what}");
        asked
    }
}

/// `read` and `whole` are the same bytes, question by question.
fn assert_same(read: &[String], whole: &[String], what: &str) {
    assert_eq!(read.len(), whole.len(), "{what}");
    for (read, whole) in read.iter().zip(whole) {
        assert!(read == whole, "{what}:\n{read}\nis not\n{whole}");
    }
}

/// Each history document of the unit in `store` after a look at the host, less when it was
/// observed and refreshed, with the runs it holds.
fn answers(store: &Store) -> Vec<String> {
    let runs = history::refresh(store, &[unit()]).unwrap()[0].runs;
    let since = Some("2000-01-01T00:00:00Z".parse().unwrap());
    let until = Some("2100-01-01T00:00:00Z".parse().unwrap());
    let mut list = ListQuery::new();
    (list.since, list.until) = (since, until);
    let mut tree = TreeQuery::new("owner/repo");
    (tree.since, tree.until) = (since, until);
    let mut budget = BudgetQuery::new("owner/repo", "shifting");
    (budget.since, budget.until) = (since, until);
    let mut shifts = ShiftsQuery::new();
    (shifts.since, shifts.until) = (since, until);
    let out = tempfile::tempdir().unwrap();
    let held = history::held(store, &unit()).unwrap();
    let mut answers = asking(store, |reader| {
        history::export(reader, &ExportQuery::new(out.path())).unwrap();
        vec![
            json(&history::list(reader, &list).unwrap()),
            json(&history::tree(reader, &tree).unwrap()),
            // Refused where the history is unavailable, naming why.
            history::budget(reader, &budget)
                .map_or_else(|error| error.to_string(), |told| json(&told)),
            json(&history::shifts(reader, &shifts).unwrap()),
            json(&held.past_fold_limit()),
            json(&held.listing_incomplete()),
            format!("{runs} runs, {:?}", held.commits()),
        ]
    });
    for directory in ["", "budgets"] {
        let mut files: Vec<_> = fs::read_dir(out.path().join(directory))
            .into_iter()
            .flatten()
            .map(|file| file.unwrap().path())
            .filter(|path| path.is_file())
            .collect();
        files.sort();
        for path in files {
            let document: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            answers.push(format!("{name} {}", json(&document)));
        }
    }
    answers
}

/// Base commit `landed` judged as a change, as JSON.
fn change(store: &Store, landed: &str) -> String {
    let mut change = ChangeQuery::new("main");
    change.commit = Some(landed.to_owned());
    asking(store, |reader| {
        json(
            &history::query::change(reader, &ChangeRowsQuery::new("owner/repo", change.clone()))
                .unwrap(),
        )
    })
}

/// What `ask` gives of a reader of `store` with no settings stated.
fn asking<T>(store: &Store, ask: impl Fn(&Reader<'_>) -> T) -> T {
    let nothing = tempfile::tempdir().unwrap();
    let mut sources = Sources::new(nothing.path());
    sources.environment = vec![(
        "XDG_CONFIG_HOME".into(),
        nothing.path().to_string_lossy().into_owned(),
    )];
    let mut setup = HistorySetup::default();
    setup.repositories = vec![unit()];
    ask(&Reader::new(store, &sources, &setup))
}

fn json(document: &impl serde::Serialize) -> String {
    fn strip(value: &mut Value) {
        match value {
            Value::Object(fields) => {
                for name in ["observed_at", "refreshed_at", "window"] {
                    fields.remove(name);
                }
                fields.values_mut().for_each(strip);
            }
            Value::Array(items) => items.iter_mut().for_each(strip),
            _ => {}
        }
    }
    let mut value = serde_json::to_value(document).unwrap();
    strip(&mut value);
    value.to_string()
}

/// The rolling updates' commits that saved no run.
fn gaps(rolled: &RolledPush) -> Vec<&str> {
    let rolled = rolled.update.rolled.as_ref().unwrap();
    rolled
        .commits
        .iter()
        .filter(|commit| commit.push.is_none())
        .map(|commit| commit.sha.as_str())
        .collect()
}

/// More base pushes than one page holds, a checkpoint each `every` of them: a first load, then
/// a look after each of the pushes from `warm_from` on, among them a rollover and its re-run.
fn read_through_a_page_of_pushes(every: usize, pushes: usize, warm_from: usize) {
    let mut branch = Branch::new(pushes, every, 2 * every);
    for at in 0..warm_from {
        branch.push(at);
    }
    let newest = format!("entry b{:04}", warm_from - 1);
    let checkpoint = (warm_from / every * every)
        .checked_sub(1)
        .map(|at| format!("entry b{at:04}"));
    let mut expected = vec![LOOK.to_owned(), newest];
    expected.extend(checkpoint);
    assert_eq!(branch.assert_read("a first load"), expected);

    let cache = Memory::default();
    let store = branch.store(&branch.rolling, &cache);
    answers(&store);
    let look = |branch: &Branch, key: &str| {
        branch.rolling.asked();
        let read = answers(&branch.store(&branch.rolling, &cache));
        assert_eq!(
            branch.rolling.asked(),
            [LOOK.to_owned(), format!("entry {key}")],
            "a warm read after {key}"
        );
        let whole = answers(&branch.store(&branch.whole, &Memory::default()));
        assert_same(&read, &whole, key);
    };
    let mut rollovers = 0;
    for at in warm_from..pushes {
        let rolled = branch.push(at);
        look(&branch, &format!("b{at:04}"));
        if rolled.checkpoint.is_some() {
            rollovers += 1;
            // The checkpoint is in the newest entry, which is all a first load downloads.
            assert_eq!(
                branch.assert_read("a first load of a rollover"),
                [LOOK.to_owned(), format!("entry b{at:04}")]
            );
            let again = branch.rerun(at);
            branch.save_run(&format!("r{at:04}-2"), &again, Vec::new());
            let rolled = branch.rolled(&again, Vec::new());
            assert!(rolled.checkpoint.is_some(), "the checkpoint is replaced");
            branch.publish(&format!("b{at:04}-2"), &rolled);
            look(&branch, &format!("b{at:04}-2"));
        }
    }
    assert_eq!(rollovers, 1);
    // Nothing new is that listing alone, unchanged.
    let read = answers(&branch.store(&branch.rolling, &cache));
    assert_eq!(
        branch.rolling.asked(),
        ["entries budget-history-rolling newest 100: unchanged"]
    );
    assert_same(
        &read,
        &answers(&branch.store(&branch.whole, &Memory::default())),
        "nothing new",
    );
}

#[test]
fn a_page_of_pushes_at_the_default_interval_is_read_from_one_listing_and_one_entry_a_push() {
    read_through_a_page_of_pushes(20, 122, 118);
}

#[test]
fn a_page_of_pushes_at_a_configured_interval_past_a_page_is_read_the_same_way() {
    read_through_a_page_of_pushes(110, 112, 108);
}

/// The newest base entry holds an earlier release's update, naming only the runs filled in.
#[test]
fn a_newest_entry_of_an_earlier_release_s_update_is_read_whole() {
    let mut branch = Branch::new(12, 5, 10);
    for at in 0..8 {
        branch.push(at);
    }
    branch.commit(8);
    branch.commit(9);
    let filled = vec![branch.run(8)];
    branch.save_run("r0009", &branch.run(9), filled.clone());
    let update = HistoryUpdate::new("owner/repo", "main", &branch.commits[9].sha, filled);
    branch.rolling.save(
        ROLLING_ARTIFACT,
        branch.entry("b0009", &branch.commits[9].sha),
        vec![
            (RUN_FILE.into(), serde_json::to_vec(&branch.run(9)).unwrap()),
            (UPDATE_FILE.into(), serde_json::to_vec(&update).unwrap()),
        ],
    );
    let asked = branch.assert_read("an update of schema 1");
    assert!(asked.iter().any(|line| line.contains(RESULTS)), "{asked:?}");
    // One without an update is read the same way.
    branch.rolling.remove(ROLLING_ARTIFACT, "b0009");
    branch.rolling.save(
        ROLLING_ARTIFACT,
        branch.entry("b0009", &branch.commits[9].sha),
        vec![(RUN_FILE.into(), serde_json::to_vec(&branch.run(9)).unwrap())],
    );
    branch.assert_read("no update");
    // The next push starts from a checkpoint of all of it, and is read alone again.
    let rolled = branch.push(10);
    assert!(rolled.checkpoint.is_some());
    assert_eq!(branch.assert_read("the push after"), [LOOK, "entry b0010"]);
}

#[test]
fn an_update_whose_checkpoint_is_gone_is_read_whole_from_the_one_before_it() {
    let mut branch = Branch::new(14, 5, 10);
    for at in 0..12 {
        branch.push(at);
    }
    branch.rolling.remove(ROLLING_ARTIFACT, "b0009");
    branch.whole.remove(HISTORY, "checkpoint-b0009");
    let asked = branch.assert_read("a checkpoint gone");
    assert!(asked.contains(&"entry b0004".to_owned()), "{asked:?}");
    let rolled = branch.push(12);
    assert!(rolled.checkpoint.is_some(), "a new one is started from");
    assert_eq!(branch.assert_read("the push after"), [LOOK, "entry b0012"]);
}

#[test]
fn two_pushes_written_from_the_same_one_are_read_whole_until_the_next_takes_both_in() {
    let mut branch = Branch::new(12, 10, 20);
    for at in 0..6 {
        branch.push(at);
    }
    for at in [6, 7] {
        branch.commit(at);
        branch.save_run(&format!("r{at:04}"), &branch.run(at), Vec::new());
    }
    let first = branch.rolled(&branch.run(6), Vec::new());
    let second = branch.rolled(&branch.run(7), Vec::new());
    // The later push took the other's run in from its results, already saved, but not its
    // entry, which a reader cannot tell apart from one holding something else.
    branch.publish("b0007", &second);
    branch.publish("b0006", &first);
    let asked = branch.assert_read("two raced");
    assert!(asked.iter().any(|line| line.contains(RESULTS)), "{asked:?}");
    let next = branch.push(8);
    assert_eq!(gaps(&next), Vec::<&str>::new());
    assert_eq!(branch.assert_read("the push after"), [LOOK, "entry b0008"]);
}

/// The branch rewritten from commit `from`: each commit and run under a new hash.
fn rewrite(branch: &mut Branch, from: usize) -> Vec<MeasuredRun> {
    let mut runs = Vec::new();
    for at in from..branch.commits.len() {
        let mut run = branch.run(at);
        run.run.head_sha = format!("{at:040x}").replace("00000000", "deadbeef");
        run.run.run_id = format!("rewritten-{at}");
        branch.commits[at].sha.clone_from(&run.run.head_sha);
        runs.push(run);
    }
    branch.list_commits();
    runs
}

#[test]
fn a_branch_rewritten_after_the_newest_update_is_read_as_its_next_push_records_it() {
    // Of commits after the checkpoint, and of the checkpoint's own.
    for from in [6, 3] {
        let mut branch = Branch::new(12, 5, 10);
        for at in 0..8 {
            branch.push(at);
        }
        let runs = rewrite(&mut branch, from);
        // One push of the rewritten commits: its own run, the others filled in.
        let (own, filled) = runs.split_last().unwrap();
        branch.save_run("r-rewritten", own, filled.to_vec());
        let rolled = branch.rolled(own, filled.to_vec());
        branch.publish("b-rewritten", &rolled);
        branch.assert_read(&format!("rewritten from {from}"));
        branch.push(8);
        branch.assert_read(&format!("the push after one rewritten from {from}"));
    }
}

#[test]
fn a_base_commit_whose_job_saved_nothing_is_a_gap_once_the_next_push_records_it() {
    let mut branch = Branch::new(12, 10, 20);
    for at in 0..5 {
        branch.push(at);
    }
    let before = answers(&branch.store(&branch.rolling, &Memory::default()));
    // The newest commit's job saved nothing: nothing says so until a later push does.
    branch.commit(5);
    let store = branch.store(&branch.rolling, &Memory::default());
    assert_same(&answers(&store), &before, "the commit is not yet seen");
    let next = branch.push(6);
    assert_eq!(gaps(&next), [branch.commits[5].sha.as_str()]);
    assert_eq!(branch.assert_read("a gap"), [LOOK, "entry b0006"]);
    // One in the middle stays a gap past the checkpoint that covers it.
    for at in 7..12 {
        branch.push(at);
    }
    branch.assert_read("a gap a checkpoint covers");
}

#[test]
fn a_push_whose_rolling_entry_failed_to_upload_is_taken_in_from_its_results_by_the_next() {
    let mut branch = Branch::new(12, 10, 20);
    for at in 0..5 {
        branch.push(at);
    }
    let before = answers(&branch.store(&branch.rolling, &Memory::default()));
    branch.commit(5);
    branch.save_run("r0005", &branch.run(5), Vec::new());
    let store = branch.store(&branch.rolling, &Memory::default());
    assert_same(&answers(&store), &before, "not yet seen");

    branch.commit(6);
    branch.save_run("r0006", &branch.run(6), Vec::new());
    branch.rolling.asked();
    let next = branch.roll_on(6);
    assert_eq!(
        branch.rolling.asked(),
        [
            LOOK,
            "entry b0004",
            "entries budget-results: 1 page",
            "entry r0005"
        ],
        "the entry before and the run taken in"
    );
    assert_eq!(gaps(&next), Vec::<&str>::new());
    assert_eq!(
        branch.assert_read("the run is in the history"),
        [LOOK, "entry b0006"]
    );
}

#[test]
fn a_listing_that_stops_before_an_unaccounted_entry_leaves_the_history_incomplete() {
    let mut branch = Branch::new(12, 5, 10);
    for at in 0..8 {
        branch.push(at);
    }
    for ci in [&branch.rolling, &branch.whole] {
        ci.saved().cut = [(ROLLING_ARTIFACT.to_owned(), 1), (RESULTS.to_owned(), 1)].into();
    }
    branch.assert_read("listings cut short");
    let store = branch.store(&branch.rolling, &Memory::default());
    let held = history::held(&store, &unit()).unwrap();
    let incomplete = held.listing_incomplete().expect("incomplete");
    let checkpoint = incomplete.checkpoint.as_ref().expect("its checkpoint");
    assert_eq!(checkpoint.sha, branch.commits[4].sha);
}

/// Results 0.4.1 leaves out or folds without their update: each is left out or folded alike,
/// and the update names each one left out, with why.
#[test]
fn a_push_that_cannot_be_folded_is_left_out_and_named_by_the_update() {
    let mut branch = Branch::new(12, 10, 20);
    for at in 0..4 {
        branch.push(at);
    }
    // A run of another commit than its entry's, saved with no rolling entry.
    branch.commit(4);
    let wrong = serde_json::to_vec(&branch.run(2)).unwrap();
    let head_sha = branch.commits[4].sha.clone();
    branch.save_results("r0004", &head_sha, &[(RUN_FILE.into(), wrong)]);
    // An update naming another commit, whose filled run is therefore not read.
    branch.commit(5);
    let other = HistoryUpdate::new("owner/repo", "main", "another", vec![branch.run(4)]);
    let head_sha = branch.commits[5].sha.clone();
    branch.save_results(
        "r0005",
        &head_sha,
        &[
            (RUN_FILE.into(), serde_json::to_vec(&branch.run(5)).unwrap()),
            (UPDATE_FILE.into(), serde_json::to_vec(&other).unwrap()),
        ],
    );
    let next = branch.push(6);
    let rolled = next.update.rolled.as_ref().unwrap();
    let skipped: Vec<(&str, &str)> = rolled
        .commits
        .iter()
        .filter_map(|commit| match &commit.push {
            Some(BasePush::Skipped { entry, reason }) => Some((entry.as_str(), reason.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert_eq!(skipped[0].0, "r0004");
    assert!(skipped[0].1.contains(&branch.commits[2].sha), "{skipped:?}");
    assert_eq!(branch.assert_read("left out"), [LOOK, "entry b0006"]);
}

#[test]
fn more_pushes_than_the_fold_limit_are_unavailable_from_the_newest_entry_alone() {
    let mut branch = Branch::new(14, 5, 6);
    for at in 0..9 {
        branch.push(at);
    }
    // The checkpoint cannot be read, so each push after writes none and keeps every run.
    branch.rolling.saved().failing.insert("b0004".into());
    for at in 9..12 {
        let rolled = branch.push(at);
        assert!(rolled.checkpoint.is_none());
        assert!(
            rolled.notes[0].contains("the host refused b0004"),
            "{:?}",
            rolled.notes
        );
    }
    branch.rolling.saved().failing.clear();
    assert_eq!(
        branch.assert_read("past the fold limit"),
        [LOOK, "entry b0011"]
    );
    let store = branch.store(&branch.rolling, &Memory::default());
    let held = history::held(&store, &unit()).unwrap();
    let past = held.past_fold_limit().expect("past it");
    assert_eq!((past.after_checkpoint, past.fold_limit), (7, 6));
    assert_eq!(
        past.checkpoint.as_ref().map(|commit| commit.sha.as_str()),
        Some(branch.commits[4].sha.as_str())
    );
    // The next push reads it and writes the checkpoint.
    assert!(branch.push(12).checkpoint.is_some());
    assert_eq!(branch.assert_read("available again"), [LOOK, "entry b0012"]);
}

#[test]
fn a_raced_push_taken_in_by_the_next_is_still_read_past_a_page_of_pushes() {
    let mut branch = Branch::new(110, 200, 400);
    for at in 0..3 {
        branch.push(at);
    }
    // Neither saw the other: the results of each were saved after both had listed.
    branch.commit(3);
    let first = branch.rolled(&branch.run(3), Vec::new());
    branch.commit(4);
    let second = branch.rolled(&branch.run(4), Vec::new());
    assert_eq!(gaps(&second), [branch.commits[3].sha.as_str()]);
    for (at, rolled) in [(3, &first), (4, &second)] {
        branch.save_run(&format!("r{at:04}"), &branch.run(at), Vec::new());
        branch.publish(&format!("b{at:04}"), rolled);
    }
    let asked = branch.assert_read("unrepaired");
    assert!(asked.iter().any(|line| line.contains(RESULTS)), "{asked:?}");

    assert_eq!(gaps(&branch.push(5)), Vec::<&str>::new());
    for at in 6..110 {
        branch.push(at);
    }
    let listed = branch.rolling.listing(ROLLING_ARTIFACT);
    assert!(
        listed.entries[..100]
            .iter()
            .all(|entry| entry.key != "b0003")
    );
    assert_eq!(
        branch.assert_read("repaired, past a page"),
        [LOOK, "entry b0109"]
    );
}

#[test]
fn a_page_of_pushes_that_all_missed_one_are_read_whole_until_a_push_lists_back_to_it() {
    let mut branch = Branch::new(112, 200, 400);
    for at in 0..3 {
        branch.push(at);
    }
    // Every one of these listed before any other's entry appeared.
    let listed = PushListings::new(
        branch.rolling.listing(ROLLING_ARTIFACT),
        branch.rolling.listing(RESULTS),
    );
    let mut raced = Vec::new();
    for at in 3..108 {
        branch.commit(at);
        let store = branch.store(&branch.rolling, &Memory::default());
        let push = Push::new(branch.run(at), branch.commits.clone());
        raced.push(history::roll_listed(&store, &unit(), &push, count(200), &listed).unwrap());
    }
    for (at, rolled) in (3..).zip(&raced) {
        branch.save_run(&format!("r{at:04}"), &branch.run(at), Vec::new());
        branch.publish(&format!("b{at:04}"), rolled);
    }
    let missed = branch.commits[3].sha.clone();
    assert!(gaps(raced.last().unwrap()).contains(&missed.as_str()));
    let newest = branch.rolling.listing(ROLLING_ARTIFACT).entries;
    assert!(newest[..100].iter().all(|entry| entry.key != "b0003"));
    let asked = branch.assert_read("each missed the others");
    assert!(asked.iter().any(|line| line.contains(RESULTS)), "{asked:?}");

    // One that listed a page alone accounts for every entry a reader lists, yet not for the
    // one past it, which it says by how far back its listing had to reach.
    let mut page = branch.rolling.listing(ROLLING_ARTIFACT);
    page.entries.truncate(100);
    page.complete = false;
    let page = PushListings::new(page, listed.results);
    branch.commit(108);
    branch.save_run("r0108", &branch.run(108), Vec::new());
    let store = branch.store(&branch.rolling, &Memory::default());
    let push = Push::new(branch.run(108), branch.commits.clone());
    let short = history::roll_listed(&store, &unit(), &push, count(200), &page).unwrap();
    assert!(gaps(&short).contains(&missed.as_str()));
    let update = short.update.rolled.as_ref().unwrap();
    assert_eq!(update.listed.rolling.as_deref(), Some("b0002"));
    branch.publish("b0108", &short);
    let newest = branch.rolling.listing(ROLLING_ARTIFACT).entries;
    assert!(
        newest[1..100]
            .iter()
            .all(|entry| update.accounted.contains(&entry.key))
    );
    let asked = branch.assert_read("a listing that did not reach back");
    assert!(asked.iter().any(|line| line.contains(RESULTS)), "{asked:?}");

    // The next push lists past its first page, back to what the one before had listed.
    branch.commit(109);
    branch.save_run("r0109", &branch.run(109), Vec::new());
    branch.rolling.asked();
    let next = branch.roll_on(109);
    let asked = branch.rolling.asked();
    assert_eq!(
        asked[..3],
        [
            LOOK,
            "entry b0108",
            "entries budget-history-rolling: 2 pages"
        ]
    );
    assert!(asked.contains(&"entry b0003".to_owned()));
    assert_eq!(gaps(&next), Vec::<&str>::new());
    assert_eq!(branch.assert_read("the push after"), [LOOK, "entry b0109"]);
}

#[test]
fn a_checkpoint_named_before_its_entry_had_a_key_is_that_rolling_entry() {
    let mut branch = Branch::new(8, 5, 10);
    for at in 0..4 {
        branch.push(at);
    }
    let cache = Memory::default();
    answers(&branch.store(&branch.rolling, &cache));
    branch.commit(4);
    branch.save_run("results-of-4", &branch.run(4), Vec::new());
    let rolled = branch.rolled(&branch.run(4), Vec::new());
    let update = serde_json::to_value(&rolled.update).unwrap();
    assert_eq!(update["rolled"]["checkpoint"]["in"], "this_bundle");
    assert!(update["rolled"]["checkpoint"].get("entry").is_none());
    assert_eq!(update["rolled"]["commits"], serde_json::json!([]));
    branch.publish("rolling-of-4", &rolled);

    branch.rolling.asked();
    let read = answers(&branch.store(&branch.rolling, &cache));
    assert_eq!(
        branch.rolling.asked(),
        [LOOK, "entry rolling-of-4"],
        "never the results entry"
    );
    let whole = answers(&branch.store(&branch.whole, &Memory::default()));
    assert_same(&read, &whole, "the rollover");

    let next = branch.push(5);
    let checkpoint = next.update.rolled.as_ref().unwrap().checkpoint.as_ref();
    let Some(RolledCheckpoint::Entry { entry, sha, .. }) = checkpoint else {
        panic!("{checkpoint:?} names no entry");
    };
    assert_eq!(
        (entry.as_str(), sha),
        ("rolling-of-4", &branch.commits[4].sha)
    );
    assert_eq!(
        branch.assert_read("the push after"),
        [LOOK, "entry b0005", "entry rolling-of-4"]
    );
}

#[test]
fn a_writer_with_no_cache_downloads_the_entry_before_it_and_at_a_checkpoint_the_last_one() {
    let mut branch = Branch::new(12, 5, 10);
    for at in 0..5 {
        branch.push(at);
    }
    let writes = |branch: &mut Branch, at: usize| {
        branch.commit(at);
        branch.save_run(&format!("r{at:04}"), &branch.run(at), Vec::new());
        branch.rolling.asked();
        let rolled = branch.roll_on(at);
        let asked = branch.rolling.asked();
        branch.assert_read(&format!("push {at}"));
        (asked, rolled.checkpoint.is_some())
    };
    let results = "entries budget-results: 1 page";
    for at in 5..9 {
        let before = format!("entry b{:04}", at - 1);
        assert_eq!(
            writes(&mut branch, at),
            (vec![LOOK.into(), before, results.into()], false)
        );
    }
    let rollover = [LOOK, "entry b0008", results, "entry b0004"];
    assert_eq!(
        writes(&mut branch, 9),
        (rollover.map(Into::into).into(), true)
    );

    // An entry its predecessor does not account for is the one more it downloads.
    branch.commit(10);
    let raced = branch.rolled(&branch.run(10), Vec::new());
    branch.commit(11);
    let newest = branch.rolled(&branch.run(11), Vec::new());
    for (at, rolled) in [(10, &raced), (11, &newest)] {
        branch.save_run(&format!("r{at:04}"), &branch.run(at), Vec::new());
        branch.publish(&format!("b{at:04}"), rolled);
    }
    let again = branch.rerun(11);
    branch.save_run("r0011-2", &again, Vec::new());
    branch.rolling.asked();
    let rolled = branch.rolled(&again, Vec::new());
    assert_eq!(
        branch.rolling.asked(),
        [LOOK, "entry b0011", results, "entry b0010"]
    );
    branch.publish("b0011-2", &rolled);
    assert_eq!(
        branch.assert_read("the entry repaired"),
        [LOOK, "entry b0011-2", "entry b0009"]
    );
}

#[test]
fn a_checkpoint_is_written_once_as_many_commits_follow_the_last_as_the_interval_says() {
    assert_eq!(HistorySetup::default().checkpoints.every().get(), 20);
    assert_eq!(HistorySetup::default().checkpoints.fold_limit().get(), 40);
    for every in [3, 20] {
        let mut branch = Branch::new(42, every, 2 * every);
        for at in 0..=2 * every {
            let rolled = branch.push(at);
            assert_eq!(
                rolled.checkpoint.is_some(),
                (at + 1) % every == 0,
                "commit {at} at {every}"
            );
            let update = &rolled.update;
            assert_eq!(update.schema_version, 2);
            assert_eq!(update.problem(), None);
            let bytes = serde_json::to_vec(update).unwrap();
            assert_eq!(
                &serde_json::from_slice::<HistoryUpdate>(&bytes).unwrap(),
                update,
                "it round-trips"
            );
        }
    }
    // A commit whose job saved nothing counts towards the interval.
    let mut branch = Branch::new(8, 3, 6);
    branch.push(0);
    branch.commit(1);
    assert!(branch.push(2).checkpoint.is_some());
}

#[test]
fn an_update_of_schema_1_reads_and_writes_as_it_did() {
    let branch = Branch::new(4, 5, 10);
    let text = serde_json::json!({
        "schema_version": 1, "repository": "owner/repo", "base_ref": "main",
        "head_sha": "abc", "filled": [branch.run(1)],
    });
    let update: HistoryUpdate = serde_json::from_value(text.clone()).unwrap();
    assert_eq!(update.rolled, None);
    assert_eq!(update.problem(), None);
    assert_eq!(serde_json::to_value(&update).unwrap(), text);
}

/// A history an earlier release saved, its checkpoint in the compact histories' artifact, is
/// read as before, and its first rolling entry holds a checkpoint of all of it.
#[test]
fn a_repository_s_first_rolling_entry_starts_from_the_history_an_earlier_release_saved() {
    let mut branch = Branch::new(12, 10, 20);
    for at in 0..6 {
        branch.commit(at);
        branch.save_run(&format!("r{at:04}"), &branch.run(at), Vec::new());
        if at == 3 {
            let checkpoint = branch.checkpoint_through(&branch.commits[3].sha);
            for ci in [&branch.rolling, &branch.whole] {
                ci.save(
                    HISTORY,
                    branch.entry("h0003", &branch.commits[3].sha),
                    vec![(PACK_FILE.into(), serde_json::to_vec(&checkpoint).unwrap())],
                );
            }
        }
    }
    branch.assert_read("no rolling entry");
    assert!(branch.push(6).checkpoint.is_some());
    assert_eq!(branch.assert_read("the first"), [LOOK, "entry b0006"]);
    branch.push(7);
    assert_eq!(
        branch.assert_read("the second"),
        [LOOK, "entry b0007", "entry b0006"]
    );
}

/// A push rolled forward on a host whose programs read through the same cache leaves the
/// reader to make its own first load, not to answer from what the writer listed.
#[test]
fn a_reader_sharing_a_writer_s_cache_reads_every_push_since() {
    let mut branch = Branch::new(6, 10, 20);
    let cache = Memory::default();
    for at in 0..4 {
        branch.commit(at);
        branch.save_run(&format!("r{at:04}"), &branch.run(at), Vec::new());
        let store = branch.store(&branch.rolling, &cache);
        let push = Push::new(branch.run(at), branch.commits.clone());
        let rolled = history::roll(&store, &unit(), &push, count(10)).unwrap();
        branch.publish(&format!("b{at:04}"), &rolled);
    }
    branch.rolling.asked();
    let held = history::held(&branch.store(&branch.rolling, &cache), &unit()).unwrap();
    assert!(held.commits().into_iter().eq(&branch.commits));
    assert_eq!(branch.rolling.asked(), [LOOK, "entry b0003"]);
}

/// A change's result, saved after a refresh that listed only rolling entries, is found by the
/// refresh after the question.
#[test]
fn a_change_s_result_is_found_beside_a_history_read_from_its_rolling_entry() {
    let mut branch = Branch::new(6, 5, 10);
    for at in 0..5 {
        branch.push(at);
    }
    let cache = Memory::default();
    let store = branch.store(&branch.rolling, &cache);
    history::refresh(&store, &[unit()]).unwrap();
    branch.rolling.asked();
    assert_eq!(
        history::change_result(&store, &unit(), "change").unwrap(),
        None
    );
    assert_eq!(branch.rolling.asked(), ["entries budget-results: 1 page"]);
    let mut run = branch.run(4);
    run.run.head_sha = "change".into();
    run.run.base_ref = "feature/9".into();
    let mut entry = branch.entry("r-change", "change");
    entry.branch = "feature/9".into();
    branch.rolling.save(
        RESULTS,
        entry,
        vec![(RUN_FILE.into(), serde_json::to_vec(&run).unwrap())],
    );
    let refreshed = history::refresh(&store, &[unit()]).unwrap();
    assert_eq!(refreshed[0].found, ["change"]);
    assert_eq!(
        history::change_result(&store, &unit(), "change").unwrap(),
        Some(run)
    );
}

#[test]
fn a_push_that_cannot_be_rolled_forward_is_refused_saying_why() {
    let mut branch = Branch::new(8, 5, 10);
    for at in 0..4 {
        branch.push(at);
    }
    let store = branch.store(&branch.rolling, &Memory::default());
    let refused = |push: &Push, unit: &Unit| {
        history::roll(&store, unit, push, count(5))
            .unwrap_err()
            .reason
    };
    let push = Push::new(branch.run(5), branch.commits.clone());
    let reason = refused(&push, &unit());
    assert!(reason.contains("commits do not list"), "{reason}");
    let mut elsewhere = branch.run(3);
    elsewhere.run.base_ref = "feature".into();
    let push = Push::new(elsewhere, branch.commits.clone());
    let reason = refused(&push, &unit());
    assert!(reason.contains("base branch feature, not main"), "{reason}");
    let mut twice = branch.commits.clone();
    twice.insert(0, twice[1].clone());
    let reason = refused(&Push::new(branch.run(3), twice), &unit());
    assert!(reason.contains("twice"), "{reason}");
    let folder = unit().measured(history::Measurements::Folder {
        path: "results".into(),
    });
    let push = Push::new(branch.run(3), branch.commits.clone());
    let reason = refused(&push, &folder);
    assert!(reason.contains("folder"), "{reason}");
    // Nothing to roll forward, and listings that stop short: no checkpoint would be exact.
    branch.rolling.saved().entries.remove(ROLLING_ARTIFACT);
    branch.rolling.saved().cut = [(RESULTS.to_owned(), 1)].into();
    let reason = refused(&push, &unit());
    assert!(reason.contains("no checkpoint"), "{reason}");
    assert!(branch.commits.last().unwrap().committed_at < Utc::now());
}
