//! `tree`, `budget` and `change` work out only the budgets they answer for, and answer as
//! they did when every budget of the history was worked out first.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use chrono::{Duration, TimeZone};

use super::*;
use crate::history::held;

use crate::history::derived::analysed;
use crate::history::provider::{
    CommitListing, CommitsQuery, Cost, Downloaded, EntriesQuery, ListedCommit, ListedEntry,
    Listing, Provider, ProviderError, Workspace,
};
use crate::history::{AnalysisSettings, HeldBudget};
use crate::testing::{BudgetScenario, Event, Generated, InMemory, Scenario};

/// The base history as it was worked out before a change was judged over it: every budget
/// of it, whatever the change covers, so that one the change needs and a scoped question
/// leaves out is told.
struct Whole<'h>(&'h Held);

impl BaseHistoryOf for Whole<'_> {
    fn base(&self) -> &super::super::Base {
        &self.0.base
    }

    fn each_budget<R: Send>(
        &self,
        landed: Option<usize>,
        current: Option<&MeasuredRun>,
        settings: &AnalysisSettings,
        _: impl Fn(&str, &str, bool) -> bool,
        each: impl Fn(&BudgetHistory) -> R + Sync,
    ) -> Vec<R> {
        self.0
            .analyse_before(landed, current, settings)
            .budgets
            .iter()
            .map(each)
            .collect()
    }
}

/// What a repository's whole history gives the questions asked of it, worked out once.
struct WholeHistory {
    unit: Unit,
    held: Held,
    analysis: Analysis,
    history: History,
}

impl WholeHistory {
    fn of(reader: &Reader<'_>, named: &str) -> Self {
        let unit = reader.unit(named).expect("a unit");
        let held = held(reader.store, &unit).expect("held");
        let analysis = reader.analysis_of(&held).expect("settings");
        let history = held.analyse(None, &analysis.values());
        Self {
            unit,
            held,
            analysis,
            history,
        }
    }

    /// `tree`'s answer as it was given before: every budget's row from the whole history,
    /// those the filter keeps counted under the child of the level they are in.
    fn tree(&self, query: &TreeQuery) -> HistoryTree {
        let window = window_of(query.since, query.until).expect("a window");
        let path = query.filter.path().to_owned();
        let kept: Vec<BudgetRow> = overview(&self.history, &self.unit.repository, &window)
            .rows
            .into_iter()
            .filter(|row| query.filter.keeps(row))
            .collect();
        let mut children: BTreeMap<String, (TreeKind, Vec<&BudgetRow>)> = BTreeMap::new();
        for row in &kept {
            let rest = if path.is_empty() {
                row.file.as_str()
            } else {
                match row
                    .file
                    .strip_prefix(&path)
                    .and_then(|rest| rest.strip_prefix('/'))
                {
                    Some(rest) => rest,
                    None => continue,
                }
            };
            let (name, kind) = match rest.split_once('/') {
                Some((folder, _)) => (folder, TreeKind::Folder),
                None => (rest, TreeKind::File),
            };
            children
                .entry(name.to_owned())
                .or_insert_with(|| (kind, Vec::new()))
                .1
                .push(row);
        }
        let children = children
            .into_iter()
            .map(|(name, (kind, rows))| {
                let owned: Vec<BudgetRow> = rows.into_iter().cloned().collect();
                TreeChild {
                    path: if path.is_empty() {
                        name.clone()
                    } else {
                        format!("{path}/{name}")
                    },
                    name,
                    kind,
                    totals: totals(&owned),
                }
            })
            .collect();
        HistoryTree {
            schema_version: SCHEMA_VERSION,
            unit: self.unit.repository.clone(),
            path,
            window,
            analysis: self.analysis.clone(),
            totals: totals(&kept),
            children,
            past_fold_limit: None,
            listing_incomplete: None,
        }
    }

    /// `budget`'s answer as it was given before: found among every budget's history.
    fn budget(&self, query: &BudgetQuery) -> Result<HistoryBudget, QueryError> {
        let window = window_of(query.since, query.until)?;
        let found = find(
            &self.history.budgets,
            &self.unit.repository,
            &query.id,
            query.file.as_deref(),
        )?;
        Ok(budget_document(
            &Described {
                held: &self.held,
                analysis: &self.analysis,
                settings: &self.history.settings,
                unit: &self.unit.repository,
            },
            found,
            &window,
        ))
    }

    /// `change`'s answer as it was given before: judged over every budget's history.
    fn change(
        &self,
        reader: &Reader<'_>,
        query: &ChangeRowsQuery,
    ) -> Result<HistoryChange, QueryError> {
        unaskable(&self.unit, &query.change)?;
        let mut document = judged_change_over(
            reader,
            &self.unit,
            &self.held,
            &Whole(&self.held),
            &query.change,
        )?;
        document.rows.retain(|row| {
            searched(query.search.as_deref(), row)
                && (query.states.is_empty() || query.states.contains(&row.state))
        });
        document
            .rows
            .sort_by(|left, right| compare(query.sort, left, right));
        let rows = std::mem::take(&mut document.rows);
        let (rows, next) = page(rows, query.limit, query.cursor)?;
        document.rows = rows;
        document.next_cursor = next;
        Ok(document)
    }
}

/// Two answers alike, byte for byte as JSON, an error alike as its message.
fn same<T: serde::Serialize + fmt::Debug>(
    asked: &str,
    scoped: &Result<T, QueryError>,
    whole: &Result<T, QueryError>,
) {
    match (scoped, whole) {
        (Ok(scoped), Ok(whole)) => assert!(
            serde_json::to_vec(scoped).expect("JSON") == serde_json::to_vec(whole).expect("JSON"),
            "{asked}: {scoped:#?}\nwhole: {whole:#?}"
        ),
        (Err(scoped), Err(whole)) => assert_eq!(scoped, whole, "{asked}"),
        _ => panic!("{asked}: {scoped:?}\nwhole: {whole:?}"),
    }
}

/// Every level a tree can be asked for in `held`: the root, each folder and each budgets
/// file, and one that holds nothing.
fn levels(held: &Held) -> BTreeSet<String> {
    let mut levels = BTreeSet::from([String::new(), "nowhere".to_owned()]);
    for budget in &held.budgets {
        let mut path = String::new();
        for part in budget.file.split('/') {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(part);
            levels.insert(path.clone());
        }
    }
    levels
}

/// A window holding every commit of the histories here.
fn everything() -> (Option<DateTime<Utc>>, Option<DateTime<Utc>>) {
    let start = Utc.with_ymd_and_hms(2025, 12, 1, 0, 0, 0).single();
    let end = Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).single();
    (start, end)
}

/// Ask `tree` of every level under several filters, `budget` of every budget held, by id
/// and by file and id, and `change` of each of `changes`, of `unit` through `reader`, and
/// hold each answer to the one the whole history gave.
fn answers_as_the_whole_history(reader: &Reader<'_>, named: &str, changes: &[ChangeQuery]) {
    let whole = WholeHistory::of(reader, named);
    let (since, until) = everything();
    let windows = [
        (since, until),
        (None, until),
        (until.map(|until| until - Duration::hours(12)), until),
    ];
    let mut filters = vec![Filter::new()];
    let mut labelled = Filter::new();
    labelled.labels = vec!["web".into(), "latency".into()];
    filters.push(labelled);
    let mut searched = Filter::new();
    searched.search = Some("PART-01".into());
    filters.push(searched);
    for level in levels(&whole.held) {
        for filter in &filters {
            for (since, until) in windows {
                let mut query = TreeQuery::new(named);
                query.filter = filter.clone();
                query.filter.path = Some(level.clone());
                query.since = since;
                query.until = until;
                same(
                    &format!("tree {level} {filter:?} {since:?}"),
                    &tree(reader, &query),
                    &Ok(whole.tree(&query)),
                );
            }
        }
    }
    let mut asked = 0;
    for budget in &whole.held.budgets {
        for file in [None, Some(budget.file.clone())] {
            for (since, until) in windows {
                let mut query = BudgetQuery::new(named, budget.id.clone());
                query.file.clone_from(&file);
                query.since = since;
                query.until = until;
                same(
                    &format!("budget {} {file:?} {since:?}", budget.id),
                    &super::budget(reader, &query),
                    &whole.budget(&query),
                );
                asked += 1;
            }
        }
    }
    assert!(asked > 0, "{named} holds budgets");
    let unknown = BudgetQuery::new(named, "no-such-budget");
    same(
        "an unknown budget",
        &super::budget(reader, &unknown),
        &whole.budget(&unknown),
    );
    for change in changes {
        for limit in [None, NonZeroU32::new(u32::MAX)] {
            let mut query = ChangeRowsQuery::new(named, change.clone());
            query.limit = limit;
            same(
                &format!("change {change:?}"),
                &super::change(reader, &query),
                &whole.change(reader, &query),
            );
        }
    }
}

/// The conformance fixture's CI host, as its stand-in provider answers it from its files.
struct FixtureHost(PathBuf);

impl FixtureHost {
    fn new() -> Self {
        Self(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/history/host"))
    }

    fn json(path: &Path) -> serde_json::Value {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(serde_json::Value::Null)
    }

    /// The directory `repository`'s artifacts, files and commits are answered from.
    fn served(&self, repository: &str) -> PathBuf {
        let named = Self::json(&self.0.join("repositories.json"));
        self.0.join(named[repository].as_str().unwrap_or("."))
    }

    fn results(&self, repository: &str) -> Vec<ListedEntry> {
        let path = self
            .served(repository)
            .join("artifacts/budget-results.json");
        serde_json::from_value(Self::json(&path)).unwrap_or_default()
    }

    fn commits(&self, repository: &str) -> Vec<Commit> {
        let listed = Self::json(&self.served(repository).join("commits.json"));
        listed
            .as_array()
            .into_iter()
            .flatten()
            .map(|commit| {
                let mut commit = commit.clone();
                commit
                    .as_object_mut()
                    .map(|commit| commit.remove("parents"));
                serde_json::from_value(commit).expect("a commit")
            })
            .collect()
    }
}

impl Provider for FixtureHost {
    fn workspace(&self, _: &Path) -> Result<Workspace, ProviderError> {
        Err(ProviderError::new(
            "the fixture host is read without a checkout",
        ))
    }

    fn entries(&self, query: &EntriesQuery) -> Result<Listing, ProviderError> {
        let path = self
            .served(&query.repository)
            .join("artifacts")
            .join(format!("{}.json", query.artifact));
        let all: Vec<ListedEntry> = serde_json::from_value(Self::json(&path)).unwrap_or_default();
        let stop = all
            .iter()
            .position(|entry| Some(&entry.key) == query.after.as_ref())
            .unwrap_or(all.len());
        Ok(Listing::new(
            all[..stop].to_vec(),
            true,
            None,
            Cost::default(),
        ))
    }

    fn entry(
        &self,
        repository: &str,
        key: &str,
        output: &Path,
    ) -> Result<Downloaded, ProviderError> {
        let directory = self.served(repository).join("files").join(key);
        let mut names = Vec::new();
        for file in
            std::fs::read_dir(&directory).map_err(|error| ProviderError::new(error.to_string()))?
        {
            let file = file.map_err(|error| ProviderError::new(error.to_string()))?;
            let name = file.file_name().to_string_lossy().into_owned();
            std::fs::copy(file.path(), output.join(&name))
                .map_err(|error| ProviderError::new(error.to_string()))?;
            names.push(name);
        }
        Ok(Downloaded::new(names, Cost::default()))
    }

    fn commits(&self, query: &CommitsQuery) -> Result<CommitListing, ProviderError> {
        let listed = Self::json(&self.served(&query.repository).join("commits.json"));
        let mut commits = Vec::new();
        for commit in listed.as_array().into_iter().flatten() {
            if commit["sha"].as_str() == query.after.as_deref() {
                break;
            }
            let parents = serde_json::from_value(commit["parents"].clone()).unwrap_or_default();
            let mut bare = commit.clone();
            bare.as_object_mut().map(|bare| bare.remove("parents"));
            let bare: Commit = serde_json::from_value(bare)
                .map_err(|error| ProviderError::new(error.to_string()))?;
            commits.push(ListedCommit::new(bare, parents));
        }
        Ok(CommitListing::new(commits, true, Cost::default()))
    }
}

/// The settings every question here is read with: none but what each repository's saved
/// runs state.
fn sources() -> Sources {
    Sources::new(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn the_fixture_s_trees_budgets_and_changes_answer_as_its_whole_history_does() {
    let host = FixtureHost::new();
    let sources = sources();
    let setup = HistorySetup::default();
    for repository in ["example.test/owner/widgets", "example.test/owner/gadgets"] {
        let store = Store::new(FixtureHost::new(), InMemory::default()).with_notice(|_| {});
        let reader = Reader::new(&store, &sources, &setup);
        let mut changes = vec![
            ChangeQuery::new("pull/8").head("8".repeat(40)),
            ChangeQuery::new("feature/six"),
            ChangeQuery::new("no/such/branch"),
        ];
        for result in host.results(repository) {
            changes.push(ChangeQuery::new(result.branch.clone()).head(result.head_sha.clone()));
            // Each landing point cuts the base at another run, so every reading taken before
            // landing, and each follow-up after it, is held to the whole history's.
            for commit in host.commits(repository) {
                changes.push(
                    ChangeQuery::new(result.branch.clone())
                        .head(result.head_sha.clone())
                        .landed(commit.sha),
                );
            }
        }
        answers_as_the_whole_history(&reader, repository, &changes);
    }
}

fn real(count: usize) -> f64 {
    f64::from(u32::try_from(count).expect("a small count"))
}

/// A budget of a generated history: `index`th, in a folder by its index, with something
/// happening to most.
fn varied(index: usize, commits: usize) -> BudgetScenario {
    let mut budget = BudgetScenario::new(
        format!("budget-{index:04}"),
        100.0 + real(index % 17),
        1.0 + real(index % 5),
    );
    budget.file = format!("area-{:02}/part-{:02}/budgets.yaml", index % 4, index % 3);
    if index % 4 == 1 {
        budget.labels = vec!["web".into()];
    }
    let half = commits / 2;
    match index % 11 {
        // Worse, still open.
        0 => budget.events.push(Event::Shift { at: half, by: 9.0 }),
        // Fixed.
        1 => {
            budget.events.push(Event::Shift {
                at: half / 2,
                by: 9.0,
            });
            budget.events.push(Event::Fix { at: half });
        }
        // Accepted by a loosened limit.
        2 => {
            budget.events.push(Event::Shift {
                at: half / 2,
                by: 9.0,
            });
            budget.events.push(Event::Limit {
                at: half,
                threshold: 1e6,
            });
        }
        3 => budget.events.push(Event::Gradual {
            from: half / 2,
            commits: half,
            by: 9.0,
        }),
        4 => budget.events.push(Event::Remove { at: commits - 8 }),
        5 => budget.events.push(Event::Rename {
            at: half,
            id: format!("renamed-{index:04}"),
        }),
        6 => budget.events.push(Event::Move {
            at: half,
            file: "moved/budgets.yaml".into(),
        }),
        7 => budget.commit_related = false,
        8 => {
            budget.samples = 2;
            budget.failures = 0.1;
        }
        9 => budget.events.push(Event::Unit {
            at: half,
            unit: "ms".into(),
            factor: 1000.0,
        }),
        _ => {}
    }
    budget
}

/// A history of `repository`'s `main` over `commits` commits, of `budgets` budgets that
/// [`varied`] gives, one id also in a second file, and of `elsewhere` more in a folder of
/// their own, each removed before the newest 10 commits.
fn many(repository: &str, budgets: usize, elsewhere: usize, commits: usize) -> Generated {
    let mut scenario = Scenario::new(43, commits);
    scenario.repository = repository.into();
    scenario.gaps = 0.05;
    scenario.budgets = (0..budgets).map(|index| varied(index, commits)).collect();
    let mut twin = BudgetScenario::new("budget-0010", 30.0, 1.0);
    twin.file = "area-00/budgets.yaml".into();
    scenario.budgets.push(twin);
    scenario.budgets.extend((0..elsewhere).map(|index| {
        let mut budget = BudgetScenario::new(format!("elsewhere-{index:04}"), 10.0, 1.0);
        budget.file = "elsewhere/budgets.yaml".into();
        budget.events.push(Event::Shift { at: 5, by: 9.0 });
        budget.events.push(Event::Remove { at: commits - 10 });
        budget
    }));
    scenario.generate()
}

fn drop_budget(run: &mut MeasuredRun, id: &str) {
    run.run.catalog.retain(|budget| budget.id != id);
    run.run.results.results.retain(|result| result.id != id);
    run.run.unavailable.retain(|budget| budget.id != id);
}

/// Budget `id`'s result in `run` measured `by` more, judged against its limit.
fn worsen(run: &mut MeasuredRun, id: &str, by: f64) {
    if let Some(result) = run
        .run
        .results
        .results
        .iter_mut()
        .find(|result| result.id == id)
        && let Some(value) = result.actual.map(|value| value + by)
    {
        let (verdict, headroom, percent) = crate::judge(result.direction, result.threshold, value);
        result.verdict = verdict;
        result.actual = Some(value);
        result.headroom = Some(headroom);
        result.headroom_percent = percent;
    }
}

/// A change's result made from the newest run of `generated`, of head `head`: two budgets
/// it no longer declares, one of them worse on the base, one declared that the base never
/// measured, and three measured worse.
fn pull_request(generated: &Generated, head: &str) -> MeasuredRun {
    let mut pull = generated.runs.last().expect("a run").clone();
    pull.run.head_sha = head.into();
    pull.run.run_id = format!("run-{head}");
    drop_budget(&mut pull, "budget-0000");
    drop_budget(&mut pull, "budget-0007");
    for id in ["budget-0003", "budget-0012", "budget-0021"] {
        worsen(&mut pull, id, 40.0);
    }
    let added = pull
        .run
        .catalog
        .iter()
        .position(|budget| budget.id == "budget-0013")
        .expect("a budget to copy");
    let mut budget = pull.run.catalog[added].clone();
    budget.id = "budget-new".into();
    let mut result = pull
        .run
        .results
        .results
        .iter()
        .find(|result| result.id == "budget-0013")
        .expect("its result")
        .clone();
    result.id = "budget-new".into();
    pull.run.catalog.push(budget);
    pull.run.results.results.push(result);
    pull
}

/// The changes asked about a generated history: `pull` before it lands and landed at
/// several commits, each base run given as its own commit's result, a branch named alone,
/// and one with no result.
fn changes_of(generated: &Generated, pull: &MeasuredRun, landed: &[usize]) -> Vec<ChangeQuery> {
    let mut changes = vec![
        ChangeQuery::new("pull/1").head(pull.run.head_sha.clone()),
        ChangeQuery::new("change-0"),
        ChangeQuery::new("pull/2").head("9".repeat(40)),
    ];
    for at in landed {
        let sha = generated.commit(*at).sha.clone();
        changes.push(
            ChangeQuery::new("pull/1")
                .head(pull.run.head_sha.clone())
                .landed(sha.clone()),
        );
        changes.push(ChangeQuery::new("main").landed(sha));
    }
    changes
}

#[test]
fn a_generated_history_s_trees_budgets_and_changes_answer_as_its_whole_history_does() {
    let commits = 40;
    let generated = many("example.test/owner/many", 120, 8, commits);
    let pull = pull_request(&generated, &"a".repeat(40));
    let landed = [commits / 3, commits / 2, commits - 6, commits - 1];
    let mut results = vec![pull.clone()];
    results.extend(
        landed
            .iter()
            .filter_map(|at| generated.run_at(*at).cloned()),
    );
    let store = generated.store(&results).expect("a store");
    let sources = sources();
    let setup = HistorySetup::default();
    let reader = Reader::new(&store, &sources, &setup);
    answers_as_the_whole_history(
        &reader,
        &generated.base.repository,
        &changes_of(&generated, &pull, &landed),
    );
}

/// Ask `ask` of `repository` and give the budgets it analysed, by file and id, sorted, each
/// as often as it was.
fn analysed_by<T>(repository: &str, ask: impl FnOnce() -> T) -> Vec<(String, String)> {
    analysed::take(repository);
    ask();
    let mut seen = analysed::take(repository);
    seen.sort();
    seen
}

fn keys(held: &Held, keep: impl Fn(&HeldBudget) -> bool) -> Vec<(String, String)> {
    let mut keys: Vec<(String, String)> = held
        .budgets
        .iter()
        .filter(|budget| keep(budget))
        .map(|budget| (budget.file.clone(), budget.id.clone()))
        .collect();
    keys.sort();
    keys
}

fn declared(run: &MeasuredRun) -> Vec<(String, String)> {
    let mut keys: Vec<_> = run
        .run
        .catalog
        .iter()
        .map(|budget| (budget.file.clone(), budget.id.clone()))
        .collect();
    keys.sort();
    keys
}

fn union(left: &[(String, String)], right: &[(String, String)]) -> Vec<(String, String)> {
    let all: BTreeSet<(String, String)> = left.iter().chain(right).cloned().collect();
    all.into_iter().collect()
}

/// What trees and budgets of `held`'s repository work out, each held to what it answers
/// for.
fn trees_and_budgets(reader: &Reader<'_>, held: &Held) -> Vec<Vec<(String, String)>> {
    let repository = held.base.repository.as_str();
    // At the root, every budget.
    let mut root = TreeQuery::new(repository);
    root.filter.labels = vec!["web".into()];
    let seen = analysed_by(repository, || tree(reader, &root).expect("a tree"));
    assert_eq!(seen, keys(held, |_| true));
    // Under a level, those under it alone, whatever the filter.
    let mut asked = Vec::new();
    for level in ["area-01", "area-02/part-01", "area-00/part-00/budgets.yaml"] {
        let mut query = TreeQuery::new(repository);
        query.filter.path = Some(level.into());
        query.filter.labels = vec!["web".into()];
        let seen = analysed_by(repository, || tree(reader, &query).expect("a tree"));
        assert_eq!(
            seen,
            keys(held, |budget| under(&budget.file, level)),
            "{level}"
        );
        asked.push(seen);
    }
    // A budget, itself alone, or each budget of its id where no file is named.
    let mut query = BudgetQuery::new(repository, "budget-0010");
    let seen = analysed_by(repository, || super::budget(reader, &query));
    assert_eq!(seen, keys(held, |budget| budget.id == "budget-0010"));
    assert_eq!(seen.len(), 2, "the id is in two files");
    asked.push(seen);
    query.file = Some("area-00/budgets.yaml".into());
    let seen = analysed_by(repository, || {
        super::budget(reader, &query).expect("a budget")
    });
    assert_eq!(
        seen,
        [("area-00/budgets.yaml".to_owned(), "budget-0010".to_owned())]
    );
    asked.push(seen);
    asked
}

/// What changes of `generated` work out: `pull` before it lands, and the base run of commit
/// `at` as its own commit's result, landed. Each is held to the budgets its result declares
/// and those the base's newest run before it declares that it does not, which it removes;
/// landed, then the budgets its result declares again, followed over the whole base.
fn changes_asked(
    reader: &Reader<'_>,
    generated: &Generated,
    pull: &MeasuredRun,
    at: usize,
) -> Vec<Vec<(String, String)>> {
    let repository = generated.base.repository.as_str();
    let newest = generated.runs.last().expect("a run");
    let query = ChangeRowsQuery::new(
        repository,
        ChangeQuery::new("pull/1").head(pull.run.head_sha.clone()),
    );
    let seen = analysed_by(repository, || {
        super::change(reader, &query).expect("a change")
    });
    assert_eq!(seen, union(&declared(pull), &declared(newest)));
    let mut asked = vec![seen];

    let landed = generated.run_at(at).expect("a run");
    let before = generated
        .runs
        .iter()
        .zip(&generated.measured)
        .filter(|(_, measured)| **measured < at)
        .map(|(run, _)| run)
        .next_back()
        .expect("a run before it");
    let sha = generated.commit(at).sha.clone();
    let query = ChangeRowsQuery::new(repository, ChangeQuery::new("main").landed(sha));
    let seen = analysed_by(repository, || {
        super::change(reader, &query).expect("a change")
    });
    let mut expected = union(&declared(landed), &declared(before));
    expected.extend(declared(landed));
    expected.sort();
    assert_eq!(seen, expected);
    asked.push(seen);
    asked
}

#[test]
fn each_question_works_out_only_the_budgets_it_answers_for() {
    let commits = 30;
    let mut asked_before: Option<Vec<Vec<(String, String)>>> = None;
    for elsewhere in [0, 60] {
        let repository = format!("example.test/analysed/elsewhere-{elsewhere}");
        let generated = many(&repository, 40, elsewhere, commits);
        let pull = pull_request(&generated, &"b".repeat(40));
        let at = commits - 5;
        let landed = generated.run_at(at).expect("a run").clone();
        let store = generated.store(&[pull.clone(), landed]).expect("a store");
        let sources = sources();
        let setup = HistorySetup::default();
        let reader = Reader::new(&store, &sources, &setup);
        let held = held(&store, &generated.unit()).expect("held");
        let unrelated = keys(&held, |budget| budget.file.starts_with("elsewhere/"));
        assert_eq!(unrelated.len(), elsewhere);

        let mut asked = trees_and_budgets(&reader, &held);
        asked.extend(changes_asked(&reader, &generated, &pull, at));
        for seen in &asked {
            assert!(
                seen.iter().all(|key| !unrelated.contains(key)),
                "no unrelated budget is worked out: {seen:?}"
            );
        }
        // Budgets added beside them change nothing any question works out.
        match &asked_before {
            Some(before) => assert_eq!(&asked, before),
            None => asked_before = Some(asked),
        }
    }
}

/// `list`'s answer as it was given before, over `loaded`, each repository's whole history
/// read at once: every row of every repository kept, counted, ranked and then paged.
fn whole_list(loaded: &[Loaded], query: &ListQuery) -> Result<HistoryList, QueryError> {
    let window = window_of(query.since, query.until)?;
    let mut rows = Vec::new();
    let mut listed = Vec::new();
    for loaded in loaded {
        let kept: Vec<BudgetRow> = overview(&loaded.history, &loaded.unit.repository, &window)
            .rows
            .into_iter()
            .filter(|row| query.filter.keeps(row))
            .collect();
        listed.push(listed_unit(&loaded.summary(), totals(&kept)));
        rows.extend(kept);
    }
    let all = totals(&rows);
    rows.retain(|row| query.states.is_empty() || query.states.contains(&row.state));
    rows.sort_by(|left, right| compare(query.sort, left, right));
    let (rows, next_cursor) = page(rows, query.limit, query.cursor)?;
    Ok(HistoryList {
        schema_version: SCHEMA_VERSION,
        observed_at: Utc::now(),
        window,
        units: listed,
        totals: all,
        rows,
        next_cursor,
        notes: notes(&loaded.iter().map(Loaded::summary).collect::<Vec<_>>()),
    })
}

/// `shifts`' answer as it was given before, over `loaded`, each repository's whole history
/// read at once.
fn whole_shifts(loaded: &[Loaded], query: &ShiftsQuery) -> Result<HistoryShifts, QueryError> {
    let window = window_of(query.since, query.until)?;
    let mut shifts: Vec<Shift> = loaded
        .iter()
        .flat_map(|loaded| shifts_of(loaded, &window))
        .collect();
    rank_shifts(&mut shifts);
    Ok(HistoryShifts {
        schema_version: SCHEMA_VERSION,
        window,
        units: loaded
            .iter()
            .map(|loaded| ShiftsUnit {
                unit: loaded.unit.repository.clone(),
                analysis: loaded.analysis.clone(),
                past_fold_limit: None,
                listing_incomplete: None,
            })
            .collect(),
        shifts,
    })
}

/// `list` answers `query` as it did, page after page from its first, its `observed_at`
/// aside; the rows it matched, counted from its pages.
fn lists_as_before(reader: &Reader<'_>, loaded: &[Loaded], query: &ListQuery) -> usize {
    let mut query = query.clone();
    let mut matched = 0;
    let mut walked_to_end = false;
    // A few pages from the first, then the last rows, then where they end and past it.
    for _ in 0..4 {
        let asked = format!("list {query:?}");
        let whole = whole_list(loaded, &query);
        let mut bounded = list(reader, &query);
        if let (Ok(bounded), Ok(whole)) = (&mut bounded, &whole) {
            bounded.observed_at = whole.observed_at;
        }
        same(&asked, &bounded, &whole);
        let Ok(whole) = whole else {
            return 0;
        };
        matched = query.cursor.map_or(0, |Cursor(start)| start) + whole.rows.len();
        if let Some(next) = whole.next_cursor {
            query.cursor = Some(next.parse().expect("a cursor"));
        } else {
            walked_to_end = true;
            break;
        }
    }
    if !walked_to_end {
        // Where the rows end, to ask from just before, at and just past it: what the
        // pages not walked hold, from the next page's cursor on, counted from the whole
        // history's answer alone. A walk that reached the last page counted it already.
        let rest = whole_list(
            loaded,
            &ListQuery {
                limit: NonZeroU32::new(u32::MAX),
                ..query.clone()
            },
        )
        .expect("the rest");
        matched += rest.rows.len();
    }
    let every = whole_list(
        loaded,
        &ListQuery {
            cursor: None,
            limit: NonZeroU32::new(u32::MAX),
            ..query.clone()
        },
    )
    .expect("every row");
    assert_eq!(matched, every.rows.len(), "rows matched by {query:?}");
    for at in [matched.saturating_sub(1), matched, matched + 1] {
        query.cursor = Some(Cursor(at));
        let whole = whole_list(loaded, &query);
        let mut bounded = list(reader, &query);
        if let (Ok(bounded), Ok(whole)) = (&mut bounded, &whole) {
            bounded.observed_at = whole.observed_at;
        }
        same(&format!("list {query:?}"), &bounded, &whole);
    }
    matched
}

/// Ask `list` of `named`, together, under every order, several filters, states, windows and
/// page sizes, and `shifts` of each and of all over several windows, and hold each answer to
/// the one each whole history gave.
fn lists_and_shifts_as_before(reader: &Reader<'_>, named: &[String]) {
    let units = reader.units(named).expect("units");
    let loaded = reader.load_all(&units).expect("loaded");
    let (since, until) = everything();
    let windows = [
        (since, until),
        (None, until),
        (until.map(|until| until - Duration::hours(12)), until),
    ];
    let mut filters = vec![Filter::new()];
    let mut labelled = Filter::new();
    labelled.labels = vec!["web".into(), "latency".into()];
    filters.push(labelled);
    let mut searched = Filter::new();
    searched.search = Some("PART-01".into());
    filters.push(searched);
    let mut pathed = Filter::new();
    pathed.path = Some("area-01".into());
    filters.push(pathed);
    let states = [
        Vec::new(),
        vec![BudgetState::Worse],
        vec![BudgetState::Normal, BudgetState::Better, BudgetState::Fixed],
    ];
    let mut matched = 0;
    for sort in Sort::ALL {
        for filter in &filters {
            for states in &states {
                for limit in [None, NonZeroU32::new(1), NonZeroU32::new(13)] {
                    let mut query = ListQuery::new();
                    query.units = named.to_vec();
                    query.sort = sort;
                    query.filter = filter.clone();
                    query.states.clone_from(states);
                    query.limit = limit;
                    query.since = since;
                    query.until = until;
                    matched += lists_as_before(reader, &loaded, &query);
                }
            }
        }
        for (since, until) in windows {
            let mut query = ListQuery::new();
            query.units = named.to_vec();
            query.sort = sort;
            query.since = since;
            query.until = until;
            query.limit = NonZeroU32::new(u32::MAX);
            lists_as_before(reader, &loaded, &query);
        }
    }
    assert!(matched > 0, "{named:?} list rows");
    let refused = ListQuery {
        units: named.to_vec(),
        since: until,
        until: since,
        ..ListQuery::new()
    };
    lists_as_before(reader, &loaded, &refused);

    let mut found = 0;
    let mut asked: Vec<(Vec<String>, Vec<Loaded>)> = named
        .iter()
        .map(|name| {
            let unit = reader.units(std::slice::from_ref(name)).expect("a unit");
            (vec![name.clone()], reader.load_all(&unit).expect("loaded"))
        })
        .collect();
    asked.push((named.to_vec(), loaded));
    for (named, loaded) in &asked {
        for (since, until) in windows.into_iter().chain([(until, since)]) {
            let mut query = ShiftsQuery::new();
            query.units.clone_from(named);
            query.since = since;
            query.until = until;
            let whole = whole_shifts(loaded, &query);
            if let Ok(whole) = &whole {
                found += whole.shifts.len();
            }
            same(
                &format!("shifts {query:?}"),
                &shifts(reader, &query),
                &whole,
            );
        }
    }
    assert!(found > 0, "{named:?} have shifts");
}

#[test]
fn the_fixture_s_lists_and_shifts_answer_as_its_whole_histories_do() {
    let sources = sources();
    let setup = HistorySetup::default();
    let store = Store::new(FixtureHost::new(), InMemory::default()).with_notice(|_| {});
    let reader = Reader::new(&store, &sources, &setup);
    lists_and_shifts_as_before(
        &reader,
        &[
            "example.test/owner/widgets".into(),
            "example.test/owner/gadgets".into(),
        ],
    );
}

#[test]
fn generated_repositories_lists_and_shifts_answer_as_their_whole_histories_do() {
    // More repositories than are read at once, of many sizes, one asked about twice.
    let sizes = [(120, 8), (6, 0), (45, 4), (1, 0), (70, 0), (25, 2)];
    let histories: Vec<Generated> = sizes
        .iter()
        .enumerate()
        .map(|(index, (budgets, elsewhere))| {
            many(
                &format!("example.test/several/unit-{index}"),
                *budgets,
                *elsewhere,
                30 + index * 2,
            )
        })
        .collect();
    let store = crate::testing::store_of(&histories).expect("a store");
    let sources = sources();
    let setup = HistorySetup::default();
    let reader = Reader::new(&store, &sources, &setup);
    let mut named: Vec<String> = histories
        .iter()
        .map(|history| history.base.repository.clone())
        .collect();
    named.push(named[2].clone());
    lists_and_shifts_as_before(&reader, &named);

    // A repository that cannot be read is told before a window refused, as it was.
    let mut missing = named.clone();
    missing.insert(3, "example.test/several/missing".into());
    let (since, until) = everything();
    let mut query = ShiftsQuery::new();
    query.units.clone_from(&missing);
    query.since = until;
    query.until = since;
    let refused = shifts(&reader, &query);
    assert!(
        matches!(&refused, Err(QueryError::History(error)) if error.reason.contains("missing")),
        "{refused:?}"
    );
    let mut query = ListQuery::new();
    query.units = missing;
    query.since = since;
    query.until = until;
    let refused = list(&reader, &query);
    assert!(
        matches!(&refused, Err(QueryError::History(error)) if error.reason.contains("missing")),
        "{refused:?}"
    );
}

/// A provider that panics when asked about any of `panics`, recording each repository it is
/// asked about.
struct Panicking<P> {
    provider: P,
    panics: BTreeSet<String>,
    asked: std::sync::Arc<std::sync::Mutex<BTreeSet<String>>>,
}

impl<P: Provider> Panicking<P> {
    fn asked(&self, repository: &str) {
        self.asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(repository.to_owned());
        assert!(!self.panics.contains(repository), "a provider that panics");
    }
}

impl<P: Provider> Provider for Panicking<P> {
    fn workspace(&self, directory: &Path) -> Result<Workspace, ProviderError> {
        self.provider.workspace(directory)
    }

    fn entries(&self, query: &EntriesQuery) -> Result<Listing, ProviderError> {
        self.asked(&query.repository);
        self.provider.entries(query)
    }

    fn entry(
        &self,
        repository: &str,
        key: &str,
        output: &Path,
    ) -> Result<Downloaded, ProviderError> {
        self.asked(repository);
        self.provider.entry(repository, key, output)
    }

    fn commits(&self, query: &CommitsQuery) -> Result<CommitListing, ProviderError> {
        self.asked(&query.repository);
        self.provider.commits(query)
    }
}

/// A question asked of a reader, its answer dropped.
type Asked<'a> = dyn Fn(&Reader<'_>) -> Result<(), QueryError> + 'a;

#[test]
fn a_repository_whose_reading_panics_refuses_the_question_and_every_other_is_still_read() {
    let histories: Vec<Generated> = (0..9)
        .map(|index| many(&format!("example.test/panics/unit-{index}"), 3, 0, 12))
        .collect();
    let named: Vec<String> = histories
        .iter()
        .map(|history| history.base.repository.clone())
        .collect();
    let sources = sources();
    let setup = HistorySetup::default();
    let unreadable = Err(QueryError::Invalid(
        "a repository's history could not be read".into(),
    ));
    let questions: [(&str, &Asked<'_>); 2] = [
        ("list", &|reader| {
            let mut query = ListQuery::new();
            query.units.clone_from(&named);
            list(reader, &query).map(drop)
        }),
        ("shifts", &|reader| {
            let mut query = ShiftsQuery::new();
            query.units.clone_from(&named);
            shifts(reader, &query).map(drop)
        }),
    ];
    // One repository, read by whichever thread takes it; then every one, so that the thread
    // asking takes one too.
    let one = BTreeSet::from([named[2].clone()]);
    let every: BTreeSet<String> = named.iter().cloned().collect();
    for ((name, ask), panics) in questions
        .iter()
        .flat_map(|question| [(question, &one), (question, &every)])
    {
        let asked = std::sync::Arc::default();
        let provider = Panicking {
            provider: crate::testing::provider_of(&histories).expect("a provider"),
            panics: panics.clone(),
            asked: std::sync::Arc::clone(&asked),
        };
        let store = Store::new(provider, InMemory::default()).with_notice(|_| {});
        let reader = Reader::new(&store, &sources, &setup);
        assert_eq!(ask(&reader), unreadable, "{name}");
        // Each thread went on to the repositories after one that panicked.
        let asked = asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert_eq!(asked, every, "{name}");
    }
}
