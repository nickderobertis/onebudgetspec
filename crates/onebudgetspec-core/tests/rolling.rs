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
use onebudgetspec_core::Verdict;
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
    ROLLING_FILE, RUN_FILE, Reader, RolledPush, ShiftsQuery, Store, TreeQuery, UPDATE_FILE, Unit,
    Update,
};
use onebudgetspec_core::measured::{MeasuredRun, SavedAnalysis};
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
    /// How many of the newest commits a shallow checkout lists, where it is one.
    shallow: Option<usize>,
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

    /// Expire entry `key`: it is still listed, as expired, and its files are gone.
    fn expire(&self, artifact: &str, key: &str) {
        let mut saved = self.saved();
        saved.files.remove(key).expect("an entry saved");
        let listed = saved.entries.get_mut(artifact).unwrap();
        let entry = listed.iter_mut().find(|entry| entry.key == key).unwrap();
        entry.expired = true;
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
            "{}:{}:{}",
            all.first().map_or("none", |entry| &entry.key),
            all.len(),
            all.iter().filter(|entry| entry.expired).count()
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
        let most = saved.shallow.unwrap_or(usize::MAX);
        let commits = saved
            .commits
            .iter()
            .take(most)
            .take_while(|commit| Some(&commit.sha) != query.after.as_ref())
            .map(|commit| ListedCommit::new(commit.clone(), Vec::new()))
            .collect();
        let complete = most >= saved.commits.len();
        Ok(CommitListing::new(
            commits,
            complete,
            Cost::new(1, 1).unwrap(),
        ))
    }
}

/// A cache in memory that offers no claims; its clones share it.
#[derive(Default, Clone)]
struct Memory(Arc<Mutex<HashMap<String, Vec<u8>>>>);

impl Memory {
    /// Change what is held under each key of `kind`, as [`Store`] names its keys, by `with`.
    fn alter(&self, kind: &str, with: impl Fn(&mut Vec<u8>)) {
        let mut held = self.0.lock().unwrap();
        let part = format!("/{kind}/");
        let mut values: Vec<_> = held
            .iter_mut()
            .filter(|(key, _)| key.contains(&part))
            .collect();
        assert!(!values.is_empty(), "nothing is held of {kind}");
        for (_, value) in &mut values {
            with(value);
        }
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
        // What a job run again saved, `<key>-2`, is newer than what its first run did.
        let after = if key.ends_with("-2") { 40 } else { 30 };
        ListedEntry::new(
            key,
            "main",
            head_sha,
            commit.committed_at + Duration::minutes(after),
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

    /// Save `run` as results entry `key` on the whole host alone, among the others as if in
    /// time.
    fn whole_result(&self, key: &str, run: &MeasuredRun) {
        let entry = self.entry(key, &run.run.head_sha);
        let run = serde_json::to_vec(run).unwrap();
        self.whole
            .save(RESULTS, entry, vec![(RUN_FILE.into(), run)]);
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

    /// Save `rolled` as rolling entry `key`, written beside others: any checkpoint it holds is
    /// one of the rolling host's alone.
    fn save_late(&self, key: &str, rolled: &RolledPush) {
        let files = rolled.files().unwrap();
        let files = files
            .into_iter()
            .map(|(name, bytes)| (name.to_owned(), bytes))
            .collect();
        let entry = self.entry(key, &rolled.run.run.head_sha);
        self.rolling.save(ROLLING_ARTIFACT, entry, files);
    }

    /// The checkpoint rolling entry `key` holds.
    fn checkpoint_of(&self, key: &str) -> HistoryPack {
        let saved = self.rolling.saved();
        let (_, bytes) = saved.files[key]
            .iter()
            .find(|(name, _)| name == PACK_FILE)
            .expect("a checkpoint");
        serde_json::from_slice(bytes).unwrap()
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
        // Documents are long: the first difference alone, with what surrounds it.
        let at = read
            .bytes()
            .zip(whole.bytes())
            .take_while(|(read, whole)| read == whole)
            .count();
        let near = |text: &str| {
            let bytes = &text.as_bytes()[at.saturating_sub(200)..text.len().min(at + 200)];
            String::from_utf8_lossy(bytes).into_owned()
        };
        assert!(
            read == whole,
            "{what}:\n{}\nis not\n{}",
            near(read),
            near(whole)
        );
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
        if from <= 4 {
            // Abandoned with its commit, so the next checkpoint is not folded onto it.
            branch.whole.remove(HISTORY, "checkpoint-b0004");
        }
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

/// The base branch reset to before a checkpoint and pushed to again: the next push builds on the
/// newest checkpoint still on the branch, or on none, and never on the abandoned one.
#[test]
fn a_checkpoint_a_force_push_abandoned_is_never_built_on() {
    // How many pushes there were, how many the reset keeps, whether the host still lists the
    // results the kept checkpoint covers, and the checkpoint entry abandoned.
    for (pushes, kept, results_listed, abandoned) in [
        (9, 7, true, "b0007"),
        (9, 7, false, "b0007"),
        (5, 2, true, "b0003"),
    ] {
        let what = format!("{pushes} pushes reset to {kept}, results listed: {results_listed}");
        let mut branch = Branch::new(pushes + 6, 4, 8);
        for at in 0..pushes {
            branch.push(at);
        }
        if !results_listed {
            for at in 0..4 {
                for ci in [&branch.rolling, &branch.whole] {
                    ci.remove(RESULTS, &format!("r{at:04}"));
                }
            }
        }
        // The other host never saw the abandoned pushes.
        let checkpoint = format!("checkpoint-{abandoned}");
        branch.whole.remove(HISTORY, &checkpoint);
        for at in kept..pushes {
            branch.whole.remove(RESULTS, &format!("r{at:04}"));
        }
        branch.commits.truncate(kept);

        let mut rollovers = 0;
        for at in pushes..pushes + 6 {
            // `publish` holds a checkpoint to the one the other host's pushes fold to.
            let Some(checkpoint) = branch.push(at).checkpoint else {
                continue;
            };
            rollovers += 1;
            let held = checkpoint.earlier().into_iter().chain(checkpoint.commits());
            assert!(held.eq(branch.commits.iter().cloned()), "{what}: {at}");
            let measured = checkpoint.runs().into_iter().map(|run| run.run.head_sha);
            let shas = branch.commits.iter().map(|commit| commit.sha.clone());
            assert!(measured.eq(shas), "{what}: {at}");
            branch.assert_read(&format!("{what}: the checkpoint at {at}"));
        }
        assert!(rollovers >= 2, "{what}: {rollovers}");
        assert_eq!(branch.assert_read(&what)[0], LOOK, "{what}");
        let store = branch.store(&branch.rolling, &Memory::default());
        history::refresh(&store, &[unit()]).unwrap();
        let held = history::held(&store, &unit()).unwrap();
        assert!(held.commits().into_iter().eq(&branch.commits), "{what}");
    }
}

/// The same where the checkpoints are an earlier release's compact histories: the first rolling
/// entry after the force push builds on the compact history still on the branch, or on the
/// results saved where there is none, though the host still lists the abandoned one.
#[test]
fn a_compact_history_a_force_push_abandoned_is_never_built_on() {
    for kept_checkpoint in [true, false] {
        let what = format!("a compact history still on the branch: {kept_checkpoint}");
        let mut branch = Branch::new(12, 4, 8);
        for at in 0..9 {
            branch.commit(at);
            branch.save_run(&format!("r{at:04}"), &branch.run(at), Vec::new());
        }
        if kept_checkpoint {
            save_earlier_checkpoint(&branch, 3);
        }
        save_earlier_checkpoint(&branch, 7);
        if kept_checkpoint {
            // Only the kept compact history still holds these runs.
            for at in 0..4 {
                for ci in [&branch.rolling, &branch.whole] {
                    ci.remove(RESULTS, &format!("r{at:04}"));
                }
            }
        }
        // The other host never saw the abandoned pushes; the one rolled on still lists them.
        branch.whole.remove(HISTORY, "h0007");
        for at in 7..9 {
            branch.whole.remove(RESULTS, &format!("r{at:04}"));
        }
        branch.commits.truncate(7);

        // `publish` holds the checkpoint to the one the other host's pushes fold to.
        let first = branch.push(9);
        let checkpoint = first.checkpoint.expect("the first rolling entry's");
        let held = checkpoint.earlier().into_iter().chain(checkpoint.commits());
        assert!(held.eq(branch.commits.iter().cloned()), "{what}");
        let measured = checkpoint.runs().into_iter().map(|run| run.run.head_sha);
        let shas = branch.commits.iter().map(|commit| commit.sha.clone());
        assert!(measured.eq(shas), "{what}");
        assert_eq!(branch.assert_read(&what), [LOOK, "entry b0009"], "{what}");
        branch.push(10);
        let next = [LOOK, "entry b0010", "entry b0009"];
        assert_eq!(branch.assert_read(&what), next, "{what}");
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

/// A push's run carried by a later update is no run of its commit, or no valid one: it is left
/// out of every answer, as the same run saved as that push's results is.
#[test]
fn a_run_an_update_carries_that_is_not_its_commit_s_is_left_out() {
    let (branch, sound) = eight_pushes();
    let elsewhere = branch.commits[5].sha.clone();
    for (field, value) in [
        ("head_sha", Value::from(elsewhere)),
        ("schema_version", 99.into()),
    ] {
        let mut update = sound.clone();
        let run = &mut update["rolled"]["commits"][1]["push"]["run"];
        run[field] = value;
        let results = serde_json::to_vec(run).unwrap();
        for ci in [&branch.rolling, &branch.whole] {
            ci.saved().files.get_mut("r0006").unwrap()[0].1 = results.clone();
        }
        let update: HistoryUpdate = serde_json::from_value(update).unwrap();
        assert_eq!(
            update.problem(),
            None,
            "{field}: the update itself is sound"
        );
        let checkpoint = branch.checkpoint_of("b0004");
        let folded = history::fold_rolled(Some(&checkpoint), &update).unwrap();
        assert_eq!(folded.folded, 2, "{field}");
        let held: Vec<String> = folded
            .packed
            .history
            .runs()
            .into_iter()
            .map(|run| run.run.head_sha)
            .collect();
        assert!(!held.contains(&branch.commits[6].sha), "{field}");
        branch.rolling.saved().files.get_mut("b0007").unwrap()[1].1 =
            serde_json::to_vec(&update).unwrap();
        assert_eq!(
            branch.assert_read(field),
            [LOOK, "entry b0007", "entry b0004"]
        );
    }
}

/// Pushes the checkpoint's history cannot take as they are, each saved by a job as sound: one
/// that filled in a run of another repository is folded without it, and one whose own run is
/// of another repository, or measured another branch, not at all. The pushes after are.
#[test]
fn a_push_the_checkpoint_cannot_take_is_folded_without_what_it_cannot() {
    let of = |mut run: MeasuredRun, repository: &str, base_ref: &str| {
        run.run.repository = repository.into();
        run.run.base_ref = base_ref.into();
        run
    };
    let mut branch = Branch::new(10, 5, 10);
    for at in 0..5 {
        branch.push(at);
    }
    // Commit 5's job saved nothing; the push after filled it in under another name.
    branch.commit(5);
    branch.commit(6);
    let filled = vec![of(branch.run(5), "owner/renamed", "main")];
    branch.save_run("r0006", &branch.run(6), filled.clone());
    branch.publish("b0006", &branch.rolled(&branch.run(6), filled));
    assert_eq!(
        branch.assert_read("a filled run left out"),
        [LOOK, "entry b0006", "entry b0004"]
    );
    let held = |branch: &Branch| {
        let store = branch.store(&branch.rolling, &Memory::default());
        history::refresh(&store, &[unit()]).unwrap()[0].runs
    };
    assert_eq!(held(&branch), 6);

    branch.commit(7);
    let renamed = of(branch.run(7), "owner/renamed", "main");
    branch.save_run("r0007", &renamed, Vec::new());
    branch.publish("b0007", &branch.rolled(&renamed, Vec::new()));
    assert_eq!(
        branch.assert_read("a push of another repository"),
        [LOOK, "entry b0007", "entry b0004"]
    );
    assert_eq!(held(&branch), 6);
    branch.push(8);
    assert_eq!(
        branch.assert_read("the push after"),
        [LOOK, "entry b0008", "entry b0004"]
    );
    assert_eq!(held(&branch), 7);

    // One of another branch, which only an update some other program wrote carries.
    let key = "b0008";
    let mut update: Value =
        serde_json::from_slice(&branch.rolling.saved().files[key][1].1).unwrap();
    update["rolled"]["commits"][1]["push"]["run"]["base_ref"] = "feature".into();
    let update: HistoryUpdate = serde_json::from_value(update).unwrap();
    let checkpoint = branch.checkpoint_of("b0004");
    let folded = history::fold_rolled(Some(&checkpoint), &update).unwrap();
    assert_eq!(folded.folded, 1, "the newest push alone");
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
    branch.commit(0);
    branch.save_run("r0000", &branch.run(0), Vec::new());
    save_earlier_checkpoint(&branch, 0);
    for at in 1..3 {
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
    // The checkpoint, older than all it listed, is still the one it follows.
    assert!(next.checkpoint.is_none());
    assert!(
        !asked
            .iter()
            .any(|line| line.starts_with("entries budget-history:")),
        "{asked:?}"
    );
    assert_eq!(
        branch.assert_read("the push after"),
        [LOOK, "entry b0109", "entry b0001"]
    );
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
    let mut unnamed = branch.rolling.listing(ROLLING_ARTIFACT);
    unnamed.entries[0].key = " ".into();
    let results = branch.rolling.listing(RESULTS);
    for listed in [
        PushListings::new(unnamed.clone(), results.clone()),
        PushListings::new(branch.rolling.listing(ROLLING_ARTIFACT), unnamed),
    ] {
        let refused = history::roll_listed(&store, &unit(), &push, count(5), &listed).unwrap_err();
        assert!(
            refused.reason.contains("no key, branch or commit"),
            "{refused}"
        );
    }
    // Nothing to roll forward, and listings that stop short: no checkpoint would be exact.
    branch.rolling.saved().entries.remove(ROLLING_ARTIFACT);
    branch.rolling.saved().cut = [(RESULTS.to_owned(), 1)].into();
    let reason = refused(&push, &unit());
    assert!(reason.contains("no checkpoint"), "{reason}");
    assert!(branch.commits.last().unwrap().committed_at < Utc::now());
}

/// A shallow checkout rolls forward to the same bytes from a checkpoint it holds, a new one
/// included, and is refused where it holds none, rather than writing part of a history.
#[test]
fn a_shallow_checkout_is_rolled_forward_only_from_a_checkpoint_it_holds() {
    let mut branch = Branch::new(12, 5, 10);
    let pushed = |branch: &Branch, at: usize, shallow: Option<usize>| {
        branch.rolling.saved().shallow = shallow;
        let store = branch.store(&branch.rolling, &Memory::default());
        let push = Push::in_checkout(&store, &unit(), branch.run(at)).unwrap();
        history::roll(&store, &unit(), &push, count(5))
    };
    let refused = |branch: &Branch, at: usize, shallow: usize| {
        let reason = pushed(branch, at, Some(shallow)).unwrap_err().reason;
        assert!(
            reason.contains(&format!("only the newest {shallow} commits of main")),
            "{reason}"
        );
    };
    for at in 0..12 {
        branch.commit(at);
        branch.save_run(&format!("r{at:04}"), &branch.run(at), Vec::new());
        let whole = pushed(&branch, at, None).unwrap();
        match at {
            // No checkpoint yet: the branch's start is what the history starts from.
            1..5 => refused(&branch, at, at),
            // The checkpoint's commit is the oldest listed, then just past the listing.
            5..12 => {
                let since = (at - 5) % 5 + 2;
                assert!(pushed(&branch, at, Some(since)).unwrap() == whole, "{at}");
                refused(&branch, at, since - 1);
            }
            _ => {}
        }
        branch.publish(&format!("b{at:04}"), &whole);
    }
    // A program that lists its own commits says that they stop short.
    let store = branch.store(&branch.rolling, &Memory::default());
    let push = Push::new(branch.run(11), branch.commits[10..].to_vec()).shallow();
    let refused = history::roll(&store, &unit(), &push, count(5)).unwrap_err();
    assert!(
        refused.reason.contains("only the newest 2 commits"),
        "{refused}"
    );
}

/// Eight pushes, the fifth's entry holding a checkpoint, and the newest's update.
fn eight_pushes() -> (Branch, Value) {
    let mut branch = Branch::new(12, 5, 10);
    for at in 0..8 {
        branch.push(at);
    }
    let update = serde_json::from_slice(&branch.rolling.saved().files["b0007"][1].1).unwrap();
    (branch, update)
}

/// Assert that `update`, saved in place of the newest of [`eight_pushes`], is refused saying
/// `problem` by a program folding it, read past by a reader and not rolled forward by a push.
fn assert_refused(branch: &mut Branch, update: &Value, problem: &str) {
    let bytes = serde_json::to_vec(update).unwrap();
    let update: HistoryUpdate = serde_json::from_slice(&bytes).unwrap();
    let said = update.problem().expect(problem);
    assert!(said.contains(problem), "{said}");
    let checkpoint = branch.checkpoint_of("b0004");
    let refused = history::fold_rolled(Some(&checkpoint), &update).unwrap_err();
    assert!(refused.to_string().contains(problem), "{refused}");
    branch.rolling.saved().files.get_mut("b0007").unwrap()[1].1 = bytes;
    let asked = branch.assert_read(problem);
    assert!(asked.iter().any(|line| line.contains(RESULTS)), "{asked:?}");
    // Nothing of it is rolled forward.
    branch.commits.push(branch.generated.commit(8).clone());
    let next = branch.rolled(&branch.run(8), Vec::new());
    assert!(next.checkpoint.is_some(), "{problem}");
    branch.commits.pop();
}

/// An entry or commit an update names by a blank reference is never looked up or downloaded.
#[test]
fn an_update_naming_an_entry_or_a_commit_by_a_blank_reference_is_refused() {
    let (mut branch, sound) = eight_pushes();
    let unplaced =
        |entry: &str, head_sha: &str| serde_json::json!([{"entry": entry, "head_sha": head_sha}]);
    for (at, blank) in [
        ("/checkpoint/entry", " ".into()),
        ("/checkpoint/sha", "".into()),
        ("/listed/rolling", "".into()),
        ("/listed/results", " ".into()),
        ("/accounted/0", "".into()),
        ("/unplaced", unplaced(" ", "abc")),
        ("/unplaced", unplaced("r0008", "")),
        (
            "/commits/0/push",
            serde_json::json!({"saved": "skipped", "entry": "", "reason": "it does not read"}),
        ),
    ] {
        let mut update = sound.clone();
        // Left out where there are none.
        update["rolled"]["unplaced"] = serde_json::json!([]);
        *update["rolled"].pointer_mut(at).expect(at) = blank;
        assert_refused(&mut branch, &update, "by a blank reference");
    }
}

/// What an update's problem says, and what gives it that problem.
type Break<'a> = (&'a str, Box<dyn Fn(&mut Value) + 'a>);

/// The newest entry's update does not hold together: it is refused saying how, by a reader and
/// a folding program alike, the history is read whole, and the next push starts again from it.
#[test]
fn an_update_that_does_not_hold_together_is_read_whole_and_never_folded() {
    let (mut branch, sound) = eight_pushes();
    let this_bundle = serde_json::json!({
        "in": "this_bundle",
        "sha": branch.commits[4].sha,
        "committed_at": branch.commits[4].committed_at,
    });
    let breaks: [Break; 8] = [
        (
            "rolls nothing forward under schema_version 2",
            Box::new(|update| {
                update.as_object_mut().unwrap().remove("rolled");
            }),
        ),
        (
            "rolls nothing forward under schema_version 3",
            Box::new(|update| {
                update.as_object_mut().unwrap().remove("rolled");
                update["schema_version"] = 3.into();
            }),
        ),
        (
            "rolls forward under schema_version 1",
            Box::new(|update| update["schema_version"] = 1.into()),
        ),
        (
            "twice or blank",
            Box::new(|update| {
                let commits = update["rolled"]["commits"].as_array_mut().unwrap();
                commits.insert(0, commits[1].clone());
            }),
        ),
        (
            "twice or blank",
            Box::new(|update| update["rolled"]["commits"][0]["sha"] = " ".into()),
        ),
        (
            "after the checkpoint of its own push",
            Box::new(|update| update["rolled"]["checkpoint"] = this_bundle.clone()),
        ),
        (
            "does not end at its own commit",
            Box::new(|update| {
                update["rolled"]["commits"].as_array_mut().unwrap().pop();
            }),
        ),
        (
            "and its own run of owner/repo main",
            Box::new(|update| update["repository"] = "owner/other".into()),
        ),
    ];
    for (problem, broken) in breaks {
        let mut update = sound.clone();
        broken(&mut update);
        assert_refused(&mut branch, &update, problem);
    }
}

/// What a program folding a rolling update by itself is given: the history the same pushes'
/// results fold to, and what the update says a reader may do with it.
#[test]
fn a_program_folds_a_rolling_update_as_the_same_pushes_results_are_folded() {
    let mut branch = Branch::new(9, 5, 10);
    let mut updates = Vec::new();
    for at in 0..8 {
        // Commit 6's job saved nothing.
        if at == 6 {
            branch.commit(at);
        } else {
            updates.push(branch.push(at).update);
        }
    }
    let checkpoint = branch.checkpoint_of("b0004");
    let newest = updates.last().unwrap();
    let folded = history::fold_rolled(Some(&checkpoint), newest).unwrap();
    assert_eq!(folded.folded, 2);
    let whole = branch.checkpoint_through(&branch.commits[7].sha);
    assert_eq!(json(&folded.packed.history), json(&whole));
    // Before the first checkpoint there is none to fold onto.
    let first = history::fold_rolled(None, &updates[3]).unwrap();
    assert_eq!(first.folded, 4);
    // A checkpoint's own update folds nothing more.
    let rollover = history::fold_rolled(Some(&checkpoint), &updates[4]).unwrap();
    assert_eq!(rollover.folded, 0);
    assert_eq!(json(&rollover.packed.history), json(&checkpoint));

    let refused = |checkpoint: Option<&HistoryPack>, update: &HistoryUpdate| {
        history::fold_rolled(checkpoint, update)
            .unwrap_err()
            .to_string()
    };
    let at_checkpoint = format!("it follows the checkpoint of {}", branch.commits[4].sha);
    assert!(refused(None, newest).contains(&at_checkpoint));
    assert!(refused(Some(&whole), newest).contains(&at_checkpoint));
    assert!(refused(Some(&checkpoint), &updates[3]).contains("it follows no checkpoint"));
    let filled = HistoryUpdate::new("owner/repo", "main", "abc", Vec::new());
    assert!(refused(None, &filled).contains("rolls nothing forward"));
    // Sound, but its one push saved nothing a history holds and there is none before it.
    let mut empty = updates[0].clone();
    empty.rolled.as_mut().unwrap().commits[0].push = None;
    assert_eq!(empty.problem(), None);
    assert!(refused(None, &empty).contains("it holds no run and names no checkpoint"));

    let listing = branch.rolling.listing(ROLLING_ARTIFACT).entries;
    assert!(newest.covers("b0007", &listing, true));
    assert!(newest.covers("b0007", &listing[..3], false));
    assert!(!newest.covers("b0007", &listing[..1], false), "too short");
    let mut raced = listing.clone();
    raced.insert(1, branch.entry("raced", &branch.commits[6].sha));
    assert!(!newest.covers("b0007", &raced, true), "one not taken in");
    assert!(!filled.covers("b0007", &listing, true));
    assert_eq!(newest.past_fold_limit(2), None);
    let past = newest.past_fold_limit(1).expect("past it");
    assert_eq!((past.after_checkpoint, past.fold_limit), (2, 1));
    assert_eq!(past.checkpoint.unwrap().sha, branch.commits[4].sha);
    assert_eq!(filled.past_fold_limit(1), None);
}

/// Rolling entries the host has expired: a reader holding them reads on from them, and one that
/// does not, or a push that would roll them forward, reads the history whole, none of them
/// downloading one.
#[test]
fn an_expired_rolling_entry_is_read_only_where_it_is_held() {
    let mut branch = Branch::new(9, 5, 10);
    for at in 0..8 {
        branch.push(at);
    }
    let cache = Memory::default();
    let before = answers(&branch.store(&branch.rolling, &cache));
    branch.rolling.expire(ROLLING_ARTIFACT, "b0007");
    let asked = branch.assert_read("the newest entry expired, never held");
    assert!(asked.iter().any(|line| line.contains(RESULTS)), "{asked:?}");
    assert!(!asked.contains(&"entry b0007".to_owned()), "{asked:?}");
    let next = branch.rolled(&branch.run(7), Vec::new());
    assert!(next.checkpoint.is_some(), "nothing to roll forward");

    branch.rolling.expire(ROLLING_ARTIFACT, "b0004");
    branch.rolling.asked();
    let held = answers(&branch.store(&branch.rolling, &cache));
    assert_same(&held, &before, "expired once held");
    assert_eq!(branch.rolling.asked(), [LOOK]);
}

/// The newest checkpoint does not read, in the newest rolling entry and then named by later
/// ones: it is named as an earlier release names it, and the history is read from the one
/// before it.
#[test]
fn a_rolling_checkpoint_that_does_not_read_is_named_and_the_one_before_it_read() {
    let mut branch = Branch::new(12, 5, 10);
    let damaged = |branch: &Branch, what: &str| {
        let mut sound = Vec::new();
        for (ci, key) in [
            (&branch.rolling, "b0009"),
            (&branch.whole, "checkpoint-b0009"),
        ] {
            let mut saved = ci.saved();
            let files = saved.files.get_mut(key).unwrap();
            let (_, bytes) = files
                .iter_mut()
                .find(|(name, _)| name == PACK_FILE)
                .unwrap();
            sound.push((ci, key, std::mem::replace(bytes, b"{".to_vec())));
        }
        branch.rolling.asked();
        let refresh = |ci: &Ci| {
            let store = branch.store(ci, &Memory::default());
            let read = answers(&store);
            let skipped = history::held(&store, &unit()).unwrap().rejected;
            (read, format!("{skipped:?}").replace("checkpoint-b", "b"))
        };
        let (read, skipped) = refresh(&branch.rolling);
        let asked = branch.rolling.asked();
        assert!(
            asked.contains(&"entry b0004".to_owned()),
            "{what}: {asked:?}"
        );
        assert!(skipped.contains("b0009"), "{what}: {skipped}");
        let (whole, named) = refresh(&branch.whole);
        assert_eq!(skipped, named, "{what}");
        let whole: Vec<String> = whole
            .iter()
            .map(|answer| answer.replace("checkpoint-b", "b"))
            .collect();
        assert_same(&read, &whole, what);
        for (ci, key, bytes) in sound {
            let mut saved = ci.saved();
            let files = saved.files.get_mut(key).unwrap();
            files
                .iter_mut()
                .find(|(name, _)| name == PACK_FILE)
                .unwrap()
                .1 = bytes;
        }
    };
    for at in 0..12 {
        branch.push(at);
        match at {
            9 => damaged(&branch, "in the newest entry"),
            11 => damaged(&branch, "named by the newest entry"),
            _ => {}
        }
    }
}

/// What was worked out from entries still held is worked out again from them, whatever became
/// of it, and the host is asked for nothing.
#[test]
fn what_a_cache_worked_out_of_a_rolling_entry_is_rebuilt_from_the_entry_when_damaged() {
    let mut branch = Branch::new(12, 5, 8);
    for at in 0..8 {
        branch.push(at);
    }
    let cache = Memory::default();
    let sound = answers(&branch.store(&branch.rolling, &cache));
    branch.rolling.asked();
    let unchanged = "entries budget-history-rolling newest 100: unchanged";
    let damaged = |value: &mut Vec<u8>| value.truncate(value.len() / 2);
    // Still JSON, and of the same length.
    let altered = |value: &mut Vec<u8>| {
        // An outline's count of pushes, which is held against the fold limit, or the last figure.
        let count = br#""pushes":"#;
        let at = value
            .windows(count.len())
            .position(|held| held == count)
            .map_or_else(
                || value.iter().rposition(u8::is_ascii_digit).unwrap(),
                |at| at + count.len(),
            );
        value[at] = if value[at] == b'9' { b'8' } else { b'9' };
    };
    for with in [&damaged as &dyn Fn(&mut Vec<u8>), &altered] {
        for kinds in [&["rolled"][..], &["derived"], &["fold", "derived"]] {
            for kind in kinds {
                // The derived file is only dropped, for the fold to be read again.
                cache.alter(kind, if *kind == "derived" { &damaged } else { with });
            }
            let read = answers(&branch.store(&branch.rolling, &cache));
            assert_same(&read, &sound, &format!("{kinds:?}"));
            assert_eq!(branch.rolling.asked(), [unchanged], "{kinds:?}");
        }
    }
    // A fold of the same commits, one measured again since: not one to fold on from.
    let again = branch.rerun(7);
    branch.save_run("r0007-2", &again, Vec::new());
    branch.publish("b0007-2", &branch.rolled(&again, Vec::new()));
    branch.rolling.asked();
    let read = answers(&branch.store(&branch.rolling, &cache));
    assert_eq!(branch.rolling.asked(), [LOOK, "entry b0007-2"]);
    let whole = answers(&branch.store(&branch.whole, &Memory::default()));
    assert_same(&read, &whole, "measured again");
    // And one of the checkpoint before, once a push writes the next.
    for at in 8..11 {
        branch.push(at);
    }
    let read = answers(&branch.store(&branch.rolling, &cache));
    let whole = answers(&branch.store(&branch.whole, &Memory::default()));
    assert_same(&read, &whole, "another checkpoint");
}

/// A push whose job finishes, or is run again, after a later push's saved its entry: the later
/// one is left for the next push to take in, and the history is read whole until it has.
#[test]
fn a_push_that_finishes_after_a_later_one_leaves_it_to_the_next() {
    // The later push follows the late one: in its commits, in its checkpoint, as it.
    for (late, until) in [(6, 8), (8, 10), (4, 6), (8, 11)] {
        let what = format!("{late} after {until}");
        let mut branch = Branch::new(14, 5, 10);
        for at in 0..until {
            branch.push(at);
        }
        let again = branch.rerun(late);
        branch.save_run(&format!("r{late:04}-2"), &again, Vec::new());
        let rolled = branch.rolled(&again, Vec::new());
        let update = rolled.update.rolled.as_ref().unwrap();
        let later: Vec<String> = (late + 1..until).map(|at| format!("b{at:04}")).collect();
        assert!(
            later.iter().all(|key| !update.accounted.contains(key)),
            "{what}: {:?}",
            update.accounted
        );
        branch.publish(&format!("b{late:04}-2"), &rolled);
        let asked = branch.assert_read(&what);
        assert!(asked.iter().any(|line| line.contains(RESULTS)), "{asked:?}");
        let next = branch.push(until);
        assert_eq!(gaps(&next), Vec::<&str>::new(), "{what}");
        branch.assert_read(&format!("the push after {what}"));
    }
}

/// The first rolling entries of a branch, its first push finishing after its second, each
/// rolled over listings the program made itself.
#[test]
fn a_first_push_that_finishes_after_the_second_starts_the_history_all_the_same() {
    let mut branch = Branch::new(6, 5, 10);
    branch.commit(0);
    branch.commit(1);
    let rolled = |branch: &Branch, at: usize| {
        let store = branch.store(&branch.rolling, &Memory::default());
        let push = Push::new(branch.run(at), branch.commits[..=at].to_vec());
        let listed = PushListings::new(
            branch.rolling.listing(ROLLING_ARTIFACT),
            branch.rolling.listing(RESULTS),
        );
        history::roll_listed(&store, &unit(), &push, count(5), &listed).unwrap()
    };
    for (at, key) in [(1, "b0001"), (0, "b0000")] {
        branch.save_run(&format!("r{at:04}"), &branch.run(at), Vec::new());
        branch.publish(key, &rolled(&branch, at));
    }
    let saved = branch.rolling.saved().files["b0000"][1].1.clone();
    let first: HistoryUpdate = serde_json::from_slice(&saved).unwrap();
    let first = first.rolled.unwrap();
    assert_eq!((first.checkpoint, first.commits.len()), (None, 1));
    assert_eq!(first.accounted, Vec::<String>::new());
    branch.assert_read("the first push last");
    assert_eq!(gaps(&branch.push(2)), Vec::<&str>::new());
    assert_eq!(branch.assert_read("the push after"), [LOOK, "entry b0002"]);
}

/// Save on both hosts the compact history an earlier release wrote at commit `at`, as `h<at>`.
fn save_earlier_checkpoint(branch: &Branch, at: usize) {
    let head_sha = &branch.commits[at].sha;
    let bytes = serde_json::to_vec(&branch.checkpoint_through(head_sha)).unwrap();
    for ci in [&branch.rolling, &branch.whole] {
        ci.save(
            HISTORY,
            branch.entry(&format!("h{at:04}"), head_sha),
            vec![(PACK_FILE.into(), bytes.clone())],
        );
    }
}

/// A job run again after later pushes, one of whose entries does not read: whether it is of a
/// later push cannot be said, and the push after both takes every run in all the same.
#[test]
fn a_later_entry_that_does_not_read_loses_no_push() {
    // The newest update, and the checkpoint the newest names.
    for (late, until, damaged, file) in [(6, 8, "b0007", UPDATE_FILE), (8, 11, "b0009", PACK_FILE)]
    {
        let mut branch = Branch::new(14, 5, 10);
        for at in 0..until {
            branch.push(at);
        }
        let hosts = [
            (&branch.rolling, damaged.to_owned()),
            (&branch.whole, format!("checkpoint-{damaged}")),
        ];
        for (ci, key) in hosts {
            let mut saved = ci.saved();
            // The other host holds checkpoints alone.
            if let Some(files) = saved.files.get_mut(&key) {
                files.iter_mut().find(|(name, _)| name == file).unwrap().1 = b"{".to_vec();
            }
        }
        let again = branch.rerun(late);
        branch.save_run(&format!("r{late:04}-2"), &again, Vec::new());
        branch.save_late(&format!("b{late:04}-2"), &branch.rolled(&again, Vec::new()));
        branch.commit(until);
        branch.save_run(&format!("r{until:04}"), &branch.run(until), Vec::new());
        let next = branch.rolled(&branch.run(until), Vec::new());
        assert_eq!(gaps(&next), Vec::<&str>::new(), "{damaged}");
        branch.save_late(&format!("b{until:04}"), &next);
        let store = branch.store(&branch.rolling, &Memory::default());
        history::refresh(&store, &[unit()]).unwrap();
        let held = history::held(&store, &unit()).unwrap();
        assert!(held.commits().into_iter().eq(&branch.commits), "{damaged}");
    }
}

/// A push whose own listing of results stops short says it reached no further than the one
/// before, so that the next lists back and takes in what it could not see.
#[test]
fn a_results_listing_that_stops_short_leaves_the_rest_to_the_next_push() {
    let mut branch = Branch::new(8, 10, 20);
    let before = (0..4).map(|at| branch.push(at)).last().unwrap();
    // Commit 4's rolling entry failed to upload.
    branch.commit(4);
    branch.save_run("r0004", &branch.run(4), Vec::new());
    branch.commit(5);
    branch.save_run("r0005", &branch.run(5), Vec::new());
    let mut results = branch.rolling.listing(RESULTS);
    results.entries.truncate(1);
    results.complete = false;
    let listed = PushListings::new(branch.rolling.listing(ROLLING_ARTIFACT), results);
    let store = branch.store(&branch.rolling, &Memory::default());
    let push = Push::new(branch.run(5), branch.commits.clone());
    let short = history::roll_listed(&store, &unit(), &push, count(10), &listed).unwrap();
    assert_eq!(gaps(&short), [&branch.commits[4].sha]);
    let reached = |rolled: &RolledPush| {
        rolled
            .update
            .rolled
            .as_ref()
            .unwrap()
            .listed
            .results
            .clone()
    };
    assert!(reached(&short).is_some());
    assert_eq!(reached(&short), reached(&before));
    branch.publish("b0005", &short);
    assert_eq!(gaps(&branch.push(6)), Vec::<&str>::new());
    assert_eq!(branch.assert_read("the push after"), [LOOK, "entry b0006"]);
}

/// Results no history holds stay out of a checkpoint, and give way to a sound run of the same
/// commit saved since.
#[test]
fn results_that_are_no_run_stay_out_of_a_checkpoint_until_measured_again() {
    let mut branch = Branch::new(10, 9, 18);
    for at in 0..5 {
        branch.push(at);
    }
    for at in 5..7 {
        branch.commit(at);
        let head_sha = branch.commits[at].sha.clone();
        branch.save_results(
            &format!("r{at:04}"),
            &head_sha,
            &[(RUN_FILE.into(), b"{}".to_vec())],
        );
    }
    branch.push(7);
    branch.save_run("r0006-2", &branch.rerun(6), Vec::new());
    let runs = branch.push(8).checkpoint.expect("a checkpoint").runs();
    let held: Vec<&str> = runs.iter().map(|run| run.run.head_sha.as_str()).collect();
    assert!(!held.contains(&branch.commits[5].sha.as_str()));
    assert!(held.contains(&branch.commits[6].sha.as_str()));
    assert_eq!(branch.assert_read("the checkpoint"), [LOOK, "entry b0008"]);
}

/// A checkpoint is due at a push its history cannot take, as after the repository is renamed:
/// the push is saved without one, saying so, and so are the ones after, each read as the
/// results alone are.
#[test]
fn a_checkpoint_due_at_a_push_it_cannot_take_is_put_off() {
    let mut branch = Branch::new(8, 5, 10);
    for at in 0..4 {
        branch.push(at);
    }
    for at in 4..6 {
        branch.commit(at);
        let mut run = branch.run(at);
        run.run.repository = "owner/renamed".into();
        branch.save_run(&format!("r{at:04}"), &run, Vec::new());
        let rolled = branch.rolled(&run, Vec::new());
        assert!(rolled.checkpoint.is_none());
        assert_eq!(rolled.notes.len(), 1, "{:?}", rolled.notes);
        assert!(
            rolled.notes[0].contains("could not be folded"),
            "{:?}",
            rolled.notes
        );
        let key = format!("b{at:04}");
        branch.publish(&key, &rolled);
        assert_eq!(
            branch.assert_read(&key),
            [LOOK.to_owned(), format!("entry {key}")]
        );
    }
}

/// The first push of a branch, rolled before its own results are listed.
#[test]
fn a_first_push_with_no_results_listed_starts_the_history() {
    let mut branch = Branch::new(4, 5, 10);
    branch.commit(0);
    let first = branch.rolled(&branch.run(0), Vec::new());
    assert!(first.checkpoint.is_none());
    branch.save_run("r0000", &branch.run(0), Vec::new());
    branch.publish("b0000", &first);
    assert_eq!(branch.assert_read("the first"), [LOOK, "entry b0000"]);
    branch.push(1);
    assert_eq!(branch.assert_read("the second"), [LOOK, "entry b0001"]);
}

/// The checkpoint lies past the newest page: one the host refuses for now fails the read, and
/// one that is gone is read whole, from the checkpoint of an earlier release before it, until a
/// push due a checkpoint starts again.
#[test]
fn a_checkpoint_past_the_newest_page_is_told_apart_from_one_that_is_gone() {
    let mut branch = Branch::new(108, 105, 210);
    for at in 0..2 {
        branch.commit(at);
        branch.save_run(&format!("r{at:04}"), &branch.run(at), Vec::new());
    }
    save_earlier_checkpoint(&branch, 1);
    for at in 2..107 {
        branch.push(at);
    }
    assert_eq!(
        branch.assert_read("a checkpoint past the page"),
        [LOOK, "entry b0106", "entry b0002"]
    );
    // One raced past the page: the whole read finds the checkpoint in the whole listing.
    let other = branch.rolled(&branch.rerun(106), Vec::new());
    branch.save_run("r0106-2", &branch.rerun(106), Vec::new());
    branch.save_late("raced", &other);
    branch.save_late("b0106-2", &other);
    let asked = branch.assert_read("raced");
    assert!(asked.contains(&"entry b0002".to_owned()), "{asked:?}");
    for key in ["raced", "b0106-2"] {
        branch.rolling.remove(ROLLING_ARTIFACT, key);
    }
    for ci in [&branch.rolling, &branch.whole] {
        ci.remove(RESULTS, "r0106-2");
    }

    branch.rolling.saved().failing.insert("b0002".into());
    let store = branch.store(&branch.rolling, &Memory::default());
    let failed = history::refresh(&store, &[unit()]).unwrap_err();
    assert!(failed.reason.contains("the host refused b0002"), "{failed}");
    branch.rolling.saved().failing.clear();

    branch.rolling.remove(ROLLING_ARTIFACT, "b0002");
    branch.whole.remove(HISTORY, "checkpoint-b0002");
    branch.rolling.asked();
    let asked = branch.assert_read("a checkpoint gone past the page");
    assert!(asked.contains(&"entry h0001".to_owned()), "{asked:?}");
    // Two older rolling checkpoints, past the page too: the newer is read, and none after it.
    for (key, at) in [("old", 1), ("older", 0)] {
        let bytes = branch.rolling.saved().files["h0001"][0].1.clone();
        let entry = branch.entry(key, &branch.commits[at].sha);
        let mut saved = branch.rolling.saved();
        saved
            .files
            .insert(key.into(), vec![(PACK_FILE.into(), bytes)]);
        saved.entries.get_mut(ROLLING_ARTIFACT).unwrap().push(entry);
    }
    branch.rolling.asked();
    let asked = branch.assert_read("older rolling checkpoints past the page");
    assert!(asked.contains(&"entry old".to_owned()), "{asked:?}");
    assert!(!asked.contains(&"entry older".to_owned()), "{asked:?}");
    let rolled = branch.push(107);
    assert!(rolled.checkpoint.is_some(), "a new one is started from");
    assert_eq!(branch.assert_read("the push after"), [LOOK, "entry b0107"]);
}

/// A repository whose first rolling entries follow an earlier release's checkpoints, two of
/// which overlap, is read whole from both kinds of entry together, newest first.
#[test]
fn checkpoints_of_both_artifacts_are_read_together() {
    let mut branch = Branch::new(14, 5, 10);
    for at in 0..7 {
        branch.commit(at);
        branch.save_run(&format!("r{at:04}"), &branch.run(at), Vec::new());
    }
    // Two jobs of an earlier release each wrote a history the other's run is missing from.
    let fold = |ats: &[usize]| {
        let updates: Vec<Update> = ats
            .iter()
            .map(|at| Update::new(branch.run(*at), Vec::new()))
            .collect();
        let folded = history::fold(None, &updates, &branch.commits).unwrap();
        serde_json::to_vec(&folded.packed.history).unwrap()
    };
    for (key, at, bytes) in [
        ("h0004", 4, fold(&[0, 1, 2, 4])),
        ("h0005", 5, fold(&[0, 1, 3, 5])),
    ] {
        for ci in [&branch.rolling, &branch.whole] {
            ci.save(
                HISTORY,
                branch.entry(key, &branch.commits[at].sha),
                vec![(PACK_FILE.into(), bytes.clone())],
            );
        }
    }
    branch.assert_read("no rolling entry");
    let first = branch.rolled(&branch.run(6), Vec::new());
    let runs = first.checkpoint.as_ref().unwrap().runs();
    let measured: Vec<&str> = runs.iter().map(|run| run.run.head_sha.as_str()).collect();
    let commits: Vec<&str> = branch
        .commits
        .iter()
        .map(|held| held.sha.as_str())
        .collect();
    assert_eq!(measured, commits, "each history's runs");
    // Its checkpoint is the one every run folds to, and no earlier release wrote it.
    branch.save_late("b0006", &first);
    let read = answers(&branch.store(&branch.rolling, &Memory::default()));
    let whole = answers(&branch.store(&branch.whole, &Memory::default()));
    assert_same(&read, &whole, "the first rolling entry");

    // An unaccounted entry: both artifacts' checkpoints are read, the rolling one the newest.
    branch.commit(7);
    let raced = branch.rolled(&branch.run(7), Vec::new());
    branch.save_run("r0007", &branch.run(7), Vec::new());
    branch.save_late("raced", &raced);
    branch.save_late("b0007", &raced);
    branch.rolling.asked();
    let read = answers(&branch.store(&branch.rolling, &Memory::default()));
    let asked = branch.rolling.asked();
    assert!(asked.contains(&"entry b0006".to_owned()), "{asked:?}");
    assert!(asked.iter().any(|line| line.contains(HISTORY)), "{asked:?}");
    let whole = answers(&branch.store(&branch.whole, &Memory::default()));
    assert_same(&read, &whole, "both kinds of checkpoint");
}

/// The first push of a repository that saved no compact history, only results whose 20-commit
/// file holds runs the host no longer lists, starts from that file.
#[test]
fn a_first_rolling_entry_takes_in_the_twenty_commits_a_results_entry_holds() {
    let mut branch = Branch::new(8, 5, 10);
    for at in 0..4 {
        branch.commit(at);
    }
    let generated = branch.generated.clone();
    let twenty = |ats: std::ops::Range<usize>| {
        let runs: Vec<_> = ats.map(|at| generated.run_at(at).unwrap()).collect();
        serde_json::json!({
            "schema_version": 1, "repository": "owner/repo", "base_ref": "main", "runs": runs,
        })
    };
    branch.commit(4);
    let head_sha = branch.commits[4].sha.clone();
    let run = serde_json::to_vec(&branch.run(4)).unwrap();
    branch.save_results(
        "r0004",
        &head_sha,
        &[
            (RUN_FILE.into(), run),
            (
                ROLLING_FILE.into(),
                serde_json::to_vec(&twenty(0..5)).unwrap(),
            ),
        ],
    );
    let first = branch.rolled(&branch.run(4), Vec::new());
    let checkpoint = first.checkpoint.as_ref().expect("a checkpoint of them all");
    let held: Vec<String> = checkpoint
        .runs()
        .into_iter()
        .map(|run| run.run.head_sha)
        .collect();
    let commits: Vec<String> = branch.commits.iter().map(|at| at.sha.clone()).collect();
    assert_eq!(held, commits);
    branch.save_late("b0004", &first);
    let store = branch.store(&branch.rolling, &Memory::default());
    let held = history::held(&store, &unit()).unwrap();
    assert!(held.commits().into_iter().eq(&branch.commits));
}

/// A branch of `commits` base commits, a checkpoint due every 5, whose newest results hold a
/// 20-commit file of `twenty` too.
fn with_twenty(commits: usize, twenty: impl Fn(&Branch) -> Vec<MeasuredRun>) -> Branch {
    let mut branch = Branch::new(commits + 3, 5, 10);
    for at in 0..commits {
        branch.commit(at);
        if at + 1 < commits {
            branch.save_run(&format!("r{at:04}"), &branch.run(at), Vec::new());
        }
    }
    let own = branch.run(commits - 1);
    let twenty = serde_json::json!({
        "schema_version": 1, "repository": "owner/repo", "base_ref": "main",
        "runs": twenty(&branch),
    });
    let files = [
        (RUN_FILE.into(), serde_json::to_vec(&own).unwrap()),
        (ROLLING_FILE.into(), serde_json::to_vec(&twenty).unwrap()),
    ];
    branch.save_results("newest", &own.run.head_sha, &files);
    branch
}

/// Take the 20-commit file out of the results of [`with_twenty`], on both hosts.
fn remove_twenty(branch: &Branch) {
    for ci in [&branch.rolling, &branch.whole] {
        let mut saved = ci.saved();
        let files = saved.files.get_mut("newest").unwrap();
        files.retain(|(name, _)| name != ROLLING_FILE);
    }
}

/// A 20-commit file of commits a force push abandoned alone holds nothing of the branch, which
/// starts its history as one without the file does: rolled forward, with no checkpoint yet.
#[test]
fn a_twenty_commit_file_of_abandoned_commits_starts_no_checkpoint_before_one_is_due() {
    let branch = with_twenty(3, |branch| {
        let mut abandoned = branch.run(1);
        abandoned.run.head_sha = "a".repeat(40);
        vec![abandoned]
    });
    let first = branch.rolled(&branch.run(2), Vec::new());
    assert!(first.checkpoint.is_none());
    remove_twenty(&branch);
    let without = branch.rolled(&branch.run(2), Vec::new());
    assert_eq!(first.files().unwrap(), without.files().unwrap());
    let rolled = first.update.rolled.as_ref().unwrap();
    assert!(rolled.checkpoint.is_none());
    let runs: Vec<MeasuredRun> = rolled
        .commits
        .iter()
        .map(|commit| match &commit.push {
            Some(BasePush::Run { run, .. }) => run.as_ref().clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(runs, [branch.run(0), branch.run(1), branch.run(2)]);
    branch.save_late("first", &first);
    branch.assert_read("abandoned commits");
}

/// One that holds a commit of the branch starts its first checkpoint, even before one is due.
#[test]
fn a_twenty_commit_file_of_a_short_branch_starts_its_first_checkpoint() {
    let mut branch = with_twenty(3, |branch| (0..3).map(|at| branch.run(at)).collect());
    let first = branch.rolled(&branch.run(2), Vec::new());
    let runs = (0..3).map(|at| branch.run(at));
    assert_eq!(read_back(&first), folded(&branch, runs));
    branch.save_late("first", &first);
    branch.commit(3);
    branch.save_run("r0003", &branch.run(3), Vec::new());
    let next = branch.rolled(&branch.run(3), Vec::new());
    assert!(next.checkpoint.is_none());
    branch.save_late("next", &next);
    assert_eq!(
        branch.assert_read("the push after"),
        [LOOK, "entry next", "entry first"]
    );
}

/// `run` with a later attempt than any other of its commit, but of no valid schema, stating
/// settings out of range, or of another repository or base branch, none of which the branch's
/// history holds.
fn invalid_runs(run: &MeasuredRun) -> [MeasuredRun; 4] {
    let mut unread = run.clone();
    unread.run.attempt = 9;
    let mut unsettled = unread.clone();
    let mut renamed = unread.clone();
    renamed.run.repository = "owner/renamed".into();
    let mut elsewhere = unread.clone();
    elsewhere.run.base_ref = "release".into();
    unread.run.schema_version = 99;
    let mut analysis = SavedAnalysis::default();
    analysis.min_noise_ratio = Some(-1.0);
    unsettled.analysis = Some(analysis);
    [unread, unsettled, renamed, elsewhere]
}

/// An invalid run of a commit the 20-commit file holds a valid one of too is passed over,
/// though its attempt is later, wherever it is listed and even of the branch's first commit,
/// which is folded onto nothing: the checkpoint holds the valid one.
#[test]
fn an_invalid_run_the_twenty_commits_hold_displaces_no_valid_run_of_its_commit() {
    for (which, of, invalid_at) in (0..4)
        .flat_map(|which| [0, 2].map(|of| (which, of)))
        .flat_map(|(which, of)| (0..3).map(move |at| (which, of, at)))
    {
        let mut branch = with_twenty(6, |branch| {
            let mut runs = vec![branch.run(1), branch.rerun(of)];
            runs.insert(invalid_at, invalid_runs(&branch.run(of))[which].clone());
            runs
        });
        let what = format!("invalid run {which} of commit {of}, listed at {invalid_at}");
        let first = branch.rolled(&branch.run(5), Vec::new());
        let valid = |at| {
            if at == of {
                branch.rerun(at)
            } else {
                branch.run(at)
            }
        };
        assert_eq!(
            read_back(&first),
            folded(&branch, (0..6).map(valid)),
            "{what}"
        );
        // The whole read has only results to go by.
        branch.whole_result(&format!("r{of:04}-2"), &branch.rerun(of));
        branch.save_late("first", &first);
        branch.commit(6);
        branch.save_run("r0006", &branch.run(6), Vec::new());
        branch.save_late("next", &branch.rolled(&branch.run(6), Vec::new()));
        assert_eq!(
            branch.assert_read(&what),
            [LOOK, "entry next", "entry first"]
        );
    }
}

/// A 20-commit file of invalid runs alone changes nothing a push writes: no checkpoint before
/// one is due, and the one its pushes fold to once it is.
#[test]
fn a_twenty_commit_file_of_invalid_runs_alone_is_passed_over() {
    for (commits, due) in [(3, false), (6, true)] {
        let branch = with_twenty(commits, |branch| {
            (0..commits)
                .flat_map(|at| invalid_runs(&branch.run(at)))
                .collect()
        });
        let first = branch.rolled(&branch.run(commits - 1), Vec::new());
        assert_eq!(first.checkpoint.is_some(), due, "{commits} commits");
        if due {
            let runs = (0..commits).map(|at| branch.run(at));
            assert_eq!(read_back(&first), folded(&branch, runs));
        }
        remove_twenty(&branch);
        let without = branch.rolled(&branch.run(commits - 1), Vec::new());
        assert_eq!(first.files().unwrap(), without.files().unwrap());
        branch.save_late("first", &first);
        branch.assert_read(&format!("{commits} commits"));
    }
}

/// Three runs of the commit `run` measured, each of which is newer than it by one thing alone:
/// `rerun`, its next attempt; one of its attempt that completed later, though its run id is
/// lower; and one that completed with it too, whose run id is higher.
fn newer_runs(run: &MeasuredRun, rerun: MeasuredRun) -> [MeasuredRun; 3] {
    let mut later = rerun.clone();
    later.run.attempt = run.run.attempt;
    later.run.run_id = "0".into();
    assert!(later.run.run_id < run.run.run_id);
    let completed: chrono::DateTime<Utc> = run.run.completed_at.parse().unwrap();
    later.run.completed_at = (completed + Duration::minutes(9)).to_rfc3339();
    let mut higher = rerun.clone();
    higher.run.attempt = run.run.attempt;
    higher.run.run_id = format!("{}-again", run.run.run_id);
    assert_eq!(higher.run.completed_at, run.run.completed_at);
    [rerun, later, higher]
}

/// Where the 20-commit file and a commit's own results hold different runs of it, the newest is
/// held, by attempt, then completion, then run id, whichever holds it, and the commit is
/// counted once.
#[test]
fn a_commit_the_twenty_commits_hold_another_run_of_is_held_once_by_its_newest() {
    let newer = |branch: &Branch, at: usize| {
        let [attempt, later, higher] = newer_runs(&branch.run(at), branch.rerun(at));
        match at {
            1 | 4 => attempt,
            2 | 5 => later,
            3 | 6 => higher,
            _ => branch.run(at),
        }
    };
    // The file holds the newer runs of commits 1 to 3; results of their own, those of 4 to 6.
    let mut branch = with_twenty(9, |branch| {
        let held = |at| {
            if at < 4 {
                newer(branch, at)
            } else {
                branch.run(at)
            }
        };
        (0..8).map(held).collect()
    });
    for at in 4..7 {
        branch.save_run(&format!("r{at:04}-2"), &newer(&branch, at), Vec::new());
    }
    // Listed in the order saved, before the results that hold the file.
    for ci in [&branch.rolling, &branch.whole] {
        let mut saved = ci.saved();
        let listed = saved.entries.get_mut(RESULTS).unwrap();
        listed.sort_by_key(|entry| std::cmp::Reverse(entry.created_at));
    }
    let first = branch.rolled(&branch.run(8), Vec::new());
    let checkpoint = read_back(&first);
    let newest = (0..9).map(|at| newer(&branch, at));
    assert_eq!(checkpoint, folded(&branch, newest));
    for id in ["shifting", "steady"] {
        assert_eq!(measurements(&checkpoint, id), 9, "{id}");
    }

    // The whole read has only results to go by.
    for at in 1..4 {
        branch.whole_result(&format!("r{at:04}-2"), &newer(&branch, at));
    }
    branch.save_late("first", &first);
    branch.assert_read("another run");
    branch.commit(9);
    branch.save_run("r0009", &branch.run(9), Vec::new());
    branch.save_late("next", &branch.rolled(&branch.run(9), Vec::new()));
    assert_eq!(
        branch.assert_read("the push after"),
        [LOOK, "entry next", "entry first"]
    );
}

/// More base commits than a compact history holds one by one, and two pushes after them.
const LONG: usize = 226;

/// A branch of `LONG` base commits and their results, saved on both hosts with no checkpoint:
/// steps few enough that a compact history leaves none out, found under settings its runs
/// state, and a commit in `unlisted` without results of its own.
fn long_branch(unlisted: &[usize]) -> Branch {
    let mut branch = Branch::new(LONG + 2, 20, 2 * LONG);
    let mut scenario = Scenario::new(43, LONG + 2);
    let mut shifting = BudgetScenario::new("shifting", 100.0, 1.0);
    for (at, by) in [(12, 4.0), (40, 12.0), (104, 12.0), (170, 12.0)] {
        shifting.events.push(Event::Shift { at, by });
    }
    scenario.budgets = vec![shifting, BudgetScenario::new("steady", 20.0, 0.5)];
    branch.generated = scenario.generate();
    for at in 0..LONG {
        branch.commit(at);
        if !unlisted.contains(&at) {
            branch.save_run(&format!("r{at:04}"), &long_run(&branch, at), Vec::new());
        }
    }
    branch
}

/// The run of commit `at`, stating settings that find every shift but the first, which the
/// defaults find too.
fn long_run(branch: &Branch, at: usize) -> MeasuredRun {
    let mut run = branch.run(at);
    let mut analysis = SavedAnalysis::default();
    analysis.min_noise_ratio = Some(7.0);
    run.analysis = Some(analysis);
    run
}

/// Stating [`long_run`]'s settings, without which its steps would be found under the defaults.
fn long_rerun(branch: &Branch, at: usize) -> MeasuredRun {
    let mut run = branch.rerun(at);
    run.analysis = long_run(branch, at).analysis;
    run
}

/// What folding `runs` one push at a time, oldest first, gives.
fn folded(branch: &Branch, runs: impl IntoIterator<Item = MeasuredRun>) -> HistoryPack {
    let updates: Vec<Update> = runs
        .into_iter()
        .map(|run| Update::new(run, Vec::new()))
        .collect();
    let folded = history::fold(None, &updates, &branch.commits).unwrap();
    folded.packed.history
}

fn folded_in_order(branch: &Branch, ats: impl IntoIterator<Item = usize>) -> HistoryPack {
    folded(branch, ats.into_iter().map(|at| long_run(branch, at)))
}

/// Commit `at` pushed to a long branch, its rolling entry read back as a reader reads it.
fn long_push(branch: &mut Branch, at: usize) -> RolledPush {
    branch.commit(at);
    let run = long_run(branch, at);
    branch.save_run(&format!("r{at:04}"), &run, Vec::new());
    branch.rolled(&run, Vec::new())
}

fn read_back(rolled: &RolledPush) -> HistoryPack {
    let files = rolled.files().unwrap();
    let (_, bytes) = files
        .iter()
        .find(|(name, _)| *name == PACK_FILE)
        .expect("a checkpoint");
    serde_json::from_slice(bytes).unwrap_or_else(|error| panic!("the checkpoint: {error}"))
}

/// Save the checkpoint `first` holds and push the commit after it, which rolls forward from it:
/// each is read as the results of every push are, folded whole.
fn assert_rolls_on(branch: &mut Branch, first: &RolledPush) {
    branch.save_late("first", first);
    branch.assert_read("the checkpoint");
    let next = long_push(branch, LONG + 1);
    let rolled = next.update.rolled.as_ref().unwrap();
    assert_eq!(
        rolled.checkpoint.as_ref().map(RolledCheckpoint::sha),
        Some(branch.commits[LONG].sha.as_str())
    );
    assert_eq!(rolled.commits.len(), 1);
    branch.save_late("next", &next);
    assert_eq!(
        branch.assert_read("the push after"),
        [LOOK, "entry next", "entry first"]
    );
}

/// How many measurements of budget `id` `pack` holds, in its carried steps and one by one.
fn measurements(pack: &HistoryPack, id: &str) -> u64 {
    assert_eq!(pack.left_out("budgets.yaml", id), None, "{id}");
    let held = pack.runs().into_iter().filter(|run| {
        let mut results = run.run.results.results.iter();
        results.any(|result| result.id == id && result.actual.is_some())
    });
    carried_measurements(pack, id) + u64::try_from(held.count()).unwrap()
}

/// How many measurements of budget `id` the steps `pack` carries count.
fn carried_measurements(pack: &HistoryPack, id: &str) -> u64 {
    let written = serde_json::to_value(pack).unwrap();
    written["carried"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| {
            let budget = usize::try_from(item["budget"].as_u64().unwrap()).unwrap();
            written["budgets"][budget]["id"] == id
        })
        .flat_map(|item| item["steps"].as_array().unwrap())
        .map(|step| step[6].as_u64().unwrap())
        .sum()
}

/// The first checkpoint of a long history whose newest results entry holds the last 20
/// commits' runs too, is the one its pushes fold to in order, a commit in `unlisted` among them
/// where only that file holds its run.
fn assert_first_checkpoint_in_order(unlisted: &[usize]) {
    let mut branch = long_branch(unlisted);
    let newest = LONG - 1;
    let runs: Vec<MeasuredRun> = (LONG - 20..LONG).map(|at| long_run(&branch, at)).collect();
    let twenty = serde_json::json!({
        "schema_version": 1, "repository": "owner/repo", "base_ref": "main", "runs": runs,
    });
    let key = format!("r{newest:04}");
    for ci in [&branch.rolling, &branch.whole] {
        let mut saved = ci.saved();
        let files = saved.files.get_mut(&key).unwrap();
        files.push((ROLLING_FILE.into(), serde_json::to_vec(&twenty).unwrap()));
    }
    let first = long_push(&mut branch, LONG);
    // The newest results are this push's own, which hold no 20-commit file.
    let without = read_back(&first);
    let listed = (0..=LONG).filter(|at| !unlisted.contains(at));
    assert!(without == folded_in_order(&branch, listed), "without it");

    for ci in [&branch.rolling, &branch.whole] {
        ci.remove(RESULTS, &format!("r{LONG:04}"));
    }
    let first = branch.rolled(&long_run(&branch, LONG), Vec::new());
    let checkpoint = read_back(&first);
    assert!(checkpoint == folded_in_order(&branch, 0..=LONG), "with it");
    for at in unlisted {
        let run = checkpoint
            .runs()
            .into_iter()
            .find(|run| run.run.head_sha == branch.commits[*at].sha);
        assert_eq!(run.unwrap().run.run_id, branch.run(*at).run.run_id);
        // The whole read has only results to go by.
        branch.whole_result(&format!("r{at:04}"), &long_run(&branch, *at));
    }
    branch.save_run(&format!("r{LONG:04}"), &long_run(&branch, LONG), Vec::new());
    assert_rolls_on(&mut branch, &first);
}

#[test]
fn a_first_checkpoint_of_a_long_history_is_folded_in_order_whatever_the_twenty_commits_hold() {
    assert_first_checkpoint_in_order(&[]);
}

#[test]
fn a_run_only_the_twenty_commits_hold_takes_its_commit_s_place_in_a_long_history() {
    assert_first_checkpoint_in_order(&[LONG - 7]);
}

/// The next push of a long branch on which an older checkpoint, of commits `older`, saved
/// after commit `saved_at`, overlaps the newest, of every commit but `missing`.
fn after_overlapping(
    older: impl IntoIterator<Item = usize>,
    saved_at: usize,
    missing: &[usize],
) -> (Branch, RolledPush) {
    let mut branch = long_branch(&[]);
    let newer = folded_in_order(&branch, (0..LONG).filter(|at| !missing.contains(at)));
    let older = folded_in_order(&branch, older);
    let next = push_after(&mut branch, &older, saved_at, &newer);
    (branch, next)
}

/// Save `pack` on the rolling host as compact history `key`, after commit `saved_at`.
fn save_checkpoint(branch: &Branch, key: &str, pack: &HistoryPack, saved_at: usize) {
    let mut entry = branch.entry(key, &pack.commits().last().unwrap().sha);
    entry.created_at = branch.commits[saved_at].committed_at + Duration::minutes(30);
    let bytes = serde_json::to_vec(pack).unwrap();
    branch
        .rolling
        .save(HISTORY, entry, vec![(PACK_FILE.into(), bytes)]);
}

/// The next push of a long `branch` on which `older`, saved after commit `saved_at`, and
/// `newer` overlap: each commit is counted once in its checkpoint.
fn push_after(
    branch: &mut Branch,
    older: &HistoryPack,
    saved_at: usize,
    newer: &HistoryPack,
) -> RolledPush {
    save_checkpoint(branch, "older", older, saved_at);
    save_checkpoint(branch, "newer", newer, LONG - 1);
    branch.rolling.asked();
    let next = long_push(branch, LONG);
    let asked = branch.rolling.asked();
    assert!(asked.contains(&"entry older".to_owned()), "{asked:?}");
    let checkpoint = read_back(&next);
    for id in ["shifting", "steady"] {
        let runs = u64::try_from(LONG + 1).unwrap();
        assert_eq!(measurements(&checkpoint, id), runs, "{id}");
    }
    next
}

/// The older checkpoint holds the run of a push that raced the newer one's, and commits the
/// newer has only as carried history.
#[test]
fn a_checkpoint_after_two_that_overlap_over_a_long_history_counts_each_run_once() {
    let (mut branch, next) = after_overlapping(0..=100, 100, &[100]);
    assert_eq!(read_back(&next), folded_in_order(&branch, 0..=LONG));
    assert_rolls_on(&mut branch, &next);
}

/// Each lacks a run the other has, the newer's now only carried history.
#[test]
fn an_older_checkpoint_missing_a_run_the_newer_carries_only_fills_the_newer_in() {
    let older = (0..=100).filter(|at| *at != 5);
    let (mut branch, next) = after_overlapping(older, 100, &[100]);
    assert_rolls_on(&mut branch, &next);
}

/// Saved late, the older checkpoint ends before the oldest run the newer holds one by one.
#[test]
fn an_older_checkpoint_the_newer_carries_whole_adds_nothing() {
    let (mut branch, next) = after_overlapping(0..=10, 100, &[]);
    assert_eq!(read_back(&next), folded_in_order(&branch, 0..=LONG));
    assert_rolls_on(&mut branch, &next);
}

/// Longer than a compact history holds one by one itself, the older checkpoint counts what the
/// newer dropped partly as carried history and partly by runs it still holds.
#[test]
fn an_older_checkpoint_that_carries_history_itself_counts_each_run_once() {
    let (mut branch, next) = after_overlapping(0..=215, 215, &[215]);
    let older = folded_in_order(&branch, 0..=215);
    let written = serde_json::to_value(&older).unwrap();
    assert!(!written["carried"].as_array().unwrap().is_empty());
    assert_eq!(read_back(&next), folded_in_order(&branch, 0..=LONG));
    assert_rolls_on(&mut branch, &next);

    // Its carried history lacks a run the newer's counts, so it only fills the newer in.
    let (mut branch, next) = after_overlapping((0..=215).filter(|at| *at != 5), 215, &[215]);
    assert_rolls_on(&mut branch, &next);
}

/// The newer checkpoint started late, and lacks the run of the push that saved the older one:
/// it carries nothing, so what the older one carries is in that one alone.
#[test]
fn a_newer_checkpoint_that_carries_nothing_leaves_the_older_one_s_carried_history_counted() {
    let mut branch = long_branch(&[]);
    let older = folded_in_order(&branch, 0..=215);
    assert!(older.carried("budgets.yaml", "steady").is_some());
    let newer = folded_in_order(&branch, (150..LONG).filter(|at| *at != 215));
    assert!(newer.carried("budgets.yaml", "steady").is_none());
    let next = push_after(&mut branch, &older, 215, &newer);
    assert_eq!(read_back(&next), folded_in_order(&branch, 0..=LONG));
    assert_rolls_on(&mut branch, &next);
}

/// Neither carries history, and only the newer holds the branch's first runs.
#[test]
fn runs_before_an_older_checkpoint_that_carries_nothing_are_filled_in() {
    let mut branch = long_branch(&[]);
    let older = folded_in_order(&branch, 10..=100);
    let newer = folded_in_order(&branch, (0..150).filter(|at| *at != 100));
    let next = push_after(&mut branch, &older, 100, &newer);
    assert_eq!(read_back(&next), folded_in_order(&branch, 0..=LONG));
    assert_rolls_on(&mut branch, &next);
}

/// The older checkpoint is of the repository under another name, which no fold takes with the
/// newer's: its later attempts displace none of the newer one's runs, nor is it folded onto.
#[test]
fn an_overlapping_checkpoint_of_another_repository_is_passed_over() {
    let mut branch = long_branch(&[]);
    let renamed = |at| {
        let mut run = long_rerun(&branch, at);
        run.run.repository = "owner/renamed".into();
        run
    };
    let older = folded(&branch, (0..=100).map(renamed));
    // Only a commit the newer lacks has the older one read at all.
    let lacking = |through| (0..=through).filter(|at| *at != 100);
    let newer = folded_in_order(&branch, lacking(LONG - 1));
    save_checkpoint(&branch, "older", &older, 100);
    save_checkpoint(&branch, "newer", &newer, LONG - 1);
    branch.rolling.asked();
    let next = long_push(&mut branch, LONG);
    let asked = branch.rolling.asked();
    assert!(asked.contains(&"entry older".to_owned()), "{asked:?}");
    assert_eq!(read_back(&next), folded_in_order(&branch, lacking(LONG)));
}

/// The older checkpoint holds a run of commit 3 whose measurement failed, the newer one's
/// carried history the measurement a re-run gave.
#[test]
fn a_failed_measurement_an_older_checkpoint_holds_is_not_counted_for_the_one_the_newer_carries() {
    let mut branch = long_branch(&[]);
    let mut failed = long_run(&branch, 3);
    let result = &mut failed.run.results.results[1];
    assert_eq!(result.id, "steady");
    result.verdict = Verdict::Error;
    result.actual = None;
    result.headroom = None;
    result.headroom_percent = None;
    result.error = Some("the command exited with status 1".into());
    let mut runs: Vec<_> = (0..=LONG + 1).map(|at| long_run(&branch, at)).collect();
    runs[3] = failed;
    let older = folded(&branch, runs[..=100].to_vec());
    runs[3] = long_rerun(&branch, 3);
    let mut held = runs[..LONG].to_vec();
    held.remove(100);
    let newer = folded(&branch, held);
    let next = push_after(&mut branch, &older, 100, &newer);
    assert_eq!(read_back(&next), folded(&branch, runs[..=LONG].to_vec()));
    branch.whole_result("r0003-2", &runs[3]);
    assert_rolls_on(&mut branch, &next);
}

/// The newer checkpoint left out its oldest steps, so what it still carries is fewer
/// measurements than the older one holds, though commits it dropped are after all of those.
#[test]
fn an_older_checkpoint_that_ends_before_what_the_newer_carries_is_not_folded_onto() {
    let commits = 460;
    let mut branch = Branch::new(commits + 1, 20, commits);
    let mut scenario = Scenario::new(47, commits + 1);
    let mut stepping = BudgetScenario::new("stepping", 100.0, 1.0);
    for at in (12..commits).step_by(12) {
        stepping.events.push(Event::Shift { at, by: 12.0 });
    }
    scenario.budgets = vec![stepping];
    branch.generated = scenario.generate();
    for at in 0..commits {
        branch.commit(at);
    }
    let packed = |branch: &Branch, through: usize| {
        let runs: Vec<_> = (0..=through).map(|at| branch.run(at)).collect();
        let packed = history::pack_append(None, &runs, &branch.commits);
        packed.unwrap().history
    };
    let older = packed(&branch, 190);
    let newer = packed(&branch, commits - 1);
    assert!(newer.left_out("budgets.yaml", "stepping").is_some());
    assert!(carried_measurements(&newer, "stepping") < measurements(&older, "stepping"));
    // Saved late, after the oldest run the newer holds one by one.
    save_checkpoint(&branch, "older", &older, 300);
    save_checkpoint(&branch, "newer", &newer, commits - 1);
    branch.commit(commits);
    let own = branch.run(commits);
    branch.rolling.asked();
    let next = branch.rolled(&own, Vec::new());
    let asked = branch.rolling.asked();
    assert!(asked.contains(&"entry older".to_owned()), "{asked:?}");
    let onto_newer = history::fold(
        Some(&newer),
        &[Update::new(own, Vec::new())],
        &branch.commits,
    );
    assert_eq!(read_back(&next), onto_newer.unwrap().packed.history);
}

/// Where two checkpoints that overlap hold different runs of a commit, the newest is held, by
/// attempt, then completion, then run id, whichever holds it and whichever is folded onto: the
/// older, or, where that lacks commit 5, the newer.
#[test]
fn a_commit_two_checkpoints_hold_different_runs_of_is_held_once_by_its_newest() {
    // The commits whose newer run each checkpoint holds.
    let (in_older, in_newer) = (40..43, 60..63);
    for lacking in [None, Some(5)] {
        let mut branch = long_branch(&[]);
        let newer_run = |branch: &Branch, at: usize| {
            let runs = newer_runs(&long_run(branch, at), long_rerun(branch, at));
            runs[at % 20].clone()
        };
        let runs = |branch: &Branch, ats: std::ops::Range<usize>, newer: &[usize]| {
            let run = |at| {
                if newer.contains(&at) {
                    newer_run(branch, at)
                } else {
                    long_run(branch, at)
                }
            };
            ats.map(run).collect::<Vec<_>>()
        };
        let mut held = runs(&branch, 0..101, &in_older.clone().collect::<Vec<_>>());
        if let Some(at) = lacking {
            held.remove(at);
        }
        let older = folded(&branch, held);
        let mut held = runs(&branch, 0..LONG, &in_newer.clone().collect::<Vec<_>>());
        // The run of the push the older checkpoint was saved by, which raced the newer's.
        held.remove(100);
        let newer = folded(&branch, held);
        let next = push_after(&mut branch, &older, 100, &newer);
        let replaced: Vec<usize> = in_older.clone().chain(in_newer.clone()).collect();
        let checkpoint = read_back(&next);
        for at in &replaced {
            let held = checkpoint
                .runs()
                .into_iter()
                .find(|run| run.run.head_sha == branch.commits[*at].sha);
            let (held, newest) = (held.unwrap().run, newer_run(&branch, *at).run);
            assert_eq!(
                (held.run_id, held.attempt, held.results.results[1].actual),
                (
                    newest.run_id,
                    newest.attempt,
                    newest.results.results[1].actual
                ),
                "commit {at}, lacking {lacking:?}"
            );
        }
        let newest = runs(&branch, 0..LONG + 1, &replaced);
        assert_eq!(checkpoint, folded(&branch, newest), "lacking {lacking:?}");
        // The whole read has only results to go by.
        for at in replaced {
            branch.whole_result(&format!("r{at:04}-2"), &newer_run(&branch, at));
        }
        assert_rolls_on(&mut branch, &next);
    }
}

/// Two runs of one commit, the later a new run and so a first attempt, whose rolling entry
/// failed to upload: the next push takes the one saved last, as the whole read does.
#[test]
fn the_run_of_a_commit_saved_last_is_taken_in_whatever_its_attempt() {
    let mut branch = Branch::new(9, 10, 20);
    for at in 0..7 {
        branch.push(at);
    }
    let mut again = branch.rerun(6);
    again.run.attempt = 1;
    again.run.run_id = "another".into();
    let completed: chrono::DateTime<Utc> = again.run.completed_at.parse().unwrap();
    again.run.completed_at = (completed + Duration::minutes(9)).to_rfc3339();
    branch.save_run("r0006-2", &again, Vec::new());
    let next = branch.push(7);
    let taken = &next.update.rolled.as_ref().unwrap().commits[6].push;
    let Some(BasePush::Run { run, .. }) = taken else {
        panic!("{taken:?}");
    };
    assert_eq!(run.run.run_id, "another");
    assert_eq!(branch.assert_read("run again"), [LOOK, "entry b0007"]);
}
