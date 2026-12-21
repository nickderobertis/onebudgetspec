//! One change's result judged alike by the `report` command, as its flag, and by
//! `history::change`, as its state, over generated base histories longer than 20 commits:
//! what a flag was judged against, loosened limits, changes of measurement, removed
//! budgets, the change followed after it lands, which runs count, when each value was
//! measured, and regressions older than 200 runs.
//!
//! Inputs are made by `MeasuredInput::from_history`, written out and replayed by the built
//! binary in a directory holding nothing else, with an environment holding nothing else.
//! Every figure of the shared scenario is a multiple of a quarter and every limit chosen so
//! that its headroom is too, so any reader parses each exactly as written and the binary's
//! 20-commit figures equal this process's.

use std::path::Path;
use std::process::Command;

use chrono::{DateTime, Utc};
use onebudgetspec_core::comparison;
use onebudgetspec_core::config::{self, Analysis, Sources};
use onebudgetspec_core::history::{
    BaseHistory, BudgetRow, BudgetState, ChangeKind, ChangeQuery, ChangeState, HistoryChange,
    Regression, RegressionState, Remeasure, SavedRuns, change, pack_append,
};
use onebudgetspec_core::measured::{
    BudgetExtras, Extras, Link, MeasuredInput, MeasuredRun, compare, render_markdown, render_text,
    result_name,
};
use onebudgetspec_core::testing::{BudgetScenario, Event, Generated, Invalid, Scenario};
use onebudgetspec_core::text::figure;
use onebudgetspec_core::{Verdict, judge};
use onebudgetspec_e2e::biome_formatted;
use serde_json::{Value, json};

use crate::common::{Fixture, Run, binary, output, validate};

pub const UNIT: &str = "owner/repo";
pub const PR_HEAD: &str = "pr-head";
const COMMITS: usize = 60;

/// The project file of the shared scenario's change: every setting other than its default.
pub const PROJECT: &str = "analysis:
  min_noise_ratio: 4
  confidence: 0.995
  min_measurements: 6
  min_measurements_after: 4
  noise_floor_percent: 0.05
";

/// A budget at `mean` with noise `noise`, its limit 128, and `events`.
pub fn budget(id: &str, mean: f64, noise: f64, events: Vec<Event>) -> BudgetScenario {
    let mut budget = BudgetScenario::new(id, mean, noise);
    budget.threshold = 128.0;
    budget.events = events;
    budget
}

/// Budget `id`'s result in `run` measured anew as `value`, judged against its limit.
pub fn set(run: &mut MeasuredRun, id: &str, value: f64) {
    let result = run
        .run
        .results
        .results
        .iter_mut()
        .find(|result| result.id == id)
        .unwrap_or_else(|| panic!("no result {id}"));
    let (verdict, headroom, percent) = judge(result.direction, result.threshold, value);
    result.actual = Some(value);
    result.verdict = verdict;
    result.headroom = Some(headroom);
    result.headroom_percent = percent;
    result.error = None;
}

/// Budget `id` in `run` declared with limit `limit`, its result judged against it.
pub fn limit(run: &mut MeasuredRun, id: &str, limit: f64) {
    for budget in &mut run.run.catalog {
        if budget.id == id {
            budget.threshold = limit;
        }
    }
    let value = run
        .run
        .results
        .results
        .iter_mut()
        .find(|result| result.id == id)
        .map(|result| {
            result.threshold = limit;
            result.actual.unwrap()
        })
        .unwrap();
    set(run, id, value);
}

/// Every figure of `generated` made the nearest quarter and judged again, so it and its
/// headroom are written in few digits and read back exactly.
pub fn quarters(generated: &mut Generated) {
    for run in &mut generated.runs {
        let values: Vec<(String, f64)> = run
            .run
            .results
            .results
            .iter()
            .filter_map(|result| {
                result
                    .actual
                    .map(|value| (result.id.clone(), (value * 4.0).round() / 4.0))
            })
            .collect();
        for (id, value) in values {
            set(run, &id, value);
        }
    }
}

/// The pull request's run made from base commit `at`'s: its head `head`, its run its own.
pub fn pull_request(generated: &Generated, at: usize, head: &str) -> MeasuredRun {
    let mut run = generated.run_at(at).expect("a measured commit").clone();
    head.clone_into(&mut run.run.head_sha);
    run.run.run_id = format!("{head}-run");
    run.run.run_url = format!("https://ci.example.test/{head}");
    run
}

/// `saved` with the change's `run` among them, as a folder holding it would be.
pub fn with_change(saved: &SavedRuns, run: &MeasuredRun) -> SavedRuns {
    let mut saved = saved.clone();
    saved.add("the change's run", run.clone());
    saved
}

/// The settings a change's `run` is judged under where nothing else states any: its own
/// `analysis` as the project layer.
pub fn settings_for(run: &MeasuredRun) -> Analysis {
    config::resolve_for_result(
        &Sources::new(Fixture::new().path()),
        run.analysis.as_ref(),
        &result_name(run),
    )
    .expect("the settings resolve")
    .analysis
}

/// A judged change: its base history, its run, its saved input and its `history-change`.
pub struct Judged {
    pub generated: Generated,
    pub saved: SavedRuns,
    pub pr: MeasuredRun,
    pub settings: Analysis,
    pub input: MeasuredInput,
    pub change: HistoryChange,
}

impl Judged {
    /// `pr` over `generated`'s base, judged by `from_history_with` and by `change`.
    pub fn new(generated: Generated, saved: SavedRuns, pr: MeasuredRun) -> Self {
        let settings = settings_for(&pr);
        let input = MeasuredInput::from_history_with(
            pr.clone(),
            &BaseHistory::new(generated.base.clone(), saved.clone()),
            &settings,
        );
        let change = change(
            &generated.base,
            &with_change(&saved, &pr),
            &ChangeQuery::new("pull/1").head(pr.run.head_sha.clone()),
            &settings,
            UNIT,
        );
        Self {
            generated,
            saved,
            pr,
            settings,
            input,
            change,
        }
    }

    pub fn row(&self, id: &str) -> &BudgetRow {
        row(&self.change, id)
    }

    /// Commit `at`'s hash as a report abbreviates it.
    pub fn short(&self, at: usize) -> String {
        self.generated.commit(at).sha[..7].to_owned()
    }
}

pub fn row<'a>(change: &'a HistoryChange, id: &str) -> &'a BudgetRow {
    change
        .rows
        .iter()
        .find(|row| row.id == id)
        .unwrap_or_else(|| panic!("no row {id}"))
}

/// The shared scenario: 60 base commits of thirteen budgets, a lasting shift on several,
/// and a change whose project file states every setting. Among its rows are one flagged
/// and over its limit, one flagged by under 1%, one its loosened limit accepts, one
/// loosened but still over, two measured differently while worse, one judged as usual
/// beside another timeout, one after an undone change of measurement, three whose
/// regressions opened before every run its input keeps (open, fixed and accepted), one
/// removed while worse and one removed while not.
pub fn shared() -> Judged {
    let mut scenario = Scenario::new(41, COMMITS);
    scenario.budgets = shared_budgets();
    let mut generated = scenario.generate();
    quarters(&mut generated);
    let pr = shared_change(&generated);
    let saved = generated.saved();
    Judged::new(generated, saved, pr)
}

/// The shared scenario's budgets, as its base declares them.
fn shared_budgets() -> Vec<BudgetScenario> {
    let shift = |at| Event::Shift { at, by: 8.0 };
    let mut small = budget("small", 1000.0, 0.25, Vec::new());
    small.threshold = 2048.0;
    vec![
        budget("build", 100.0, 2.0, vec![shift(15)]),
        small,
        budget("loosened", 100.0, 2.0, Vec::new()),
        budget("loosened-short", 100.0, 2.0, Vec::new()),
        budget("unit", 100.0, 2.0, vec![shift(15)]),
        budget("command", 100.0, 2.0, vec![shift(15)]),
        budget("timeout", 100.0, 2.0, Vec::new()),
        budget(
            "undone",
            100.0,
            2.0,
            vec![
                Event::Unit {
                    at: 45,
                    unit: "ms".into(),
                    factor: 1000.0,
                },
                Event::Unit {
                    at: 50,
                    unit: "s".into(),
                    factor: 1.0,
                },
            ],
        ),
        budget("open-old", 100.0, 2.0, vec![shift(10)]),
        budget(
            "fixed-old",
            100.0,
            2.0,
            vec![shift(10), Event::Fix { at: 25 }],
        ),
        budget(
            "accepted-old",
            100.0,
            2.0,
            vec![
                shift(10),
                Event::Limit {
                    at: 25,
                    threshold: 256.0,
                },
            ],
        ),
        budget("removed-old", 100.0, 2.0, vec![shift(10)]),
        budget("removed-fine", 100.0, 2.0, Vec::new()),
        budget("steady", 100.0, 2.0, Vec::new()),
    ]
}

/// The shared scenario's change, made from its newest base run.
fn shared_change(generated: &Generated) -> MeasuredRun {
    let mut pr = pull_request(generated, COMMITS - 1, PR_HEAD);
    let project = Fixture::new();
    project.write("onebudgetspec.yaml", PROJECT);
    pr.analysis = config::resolve(&Sources::new(project.path()))
        .unwrap()
        .saved_analysis();
    set(&mut pr, "build", 153.0);
    set(&mut pr, "small", 1006.0);
    limit(&mut pr, "loosened", 160.0);
    set(&mut pr, "loosened", 150.0);
    limit(&mut pr, "loosened-short", 144.0);
    set(&mut pr, "loosened-short", 153.0);
    for budget in &mut pr.run.catalog {
        match budget.id.as_str() {
            "unit" => "ms".clone_into(&mut budget.unit),
            "command" => budget.command.push("--fast".into()),
            "timeout" => budget.timeout_seconds = Some(30),
            _ => {}
        }
    }
    for result in &mut pr.run.results.results {
        if result.id == "unit" {
            "ms".clone_into(&mut result.unit);
            result.threshold = 128_000.0;
        }
    }
    for budget in &mut pr.run.catalog {
        if budget.id == "unit" {
            budget.threshold = 128_000.0;
        }
    }
    set(&mut pr, "unit", 150_000.0);
    set(&mut pr, "command", 150.0);
    set(&mut pr, "timeout", 150.0);
    set(&mut pr, "undone", 150.0);
    pr.run
        .catalog
        .retain(|budget| !budget.id.starts_with("removed-"));
    pr.run
        .results
        .results
        .retain(|result| !result.id.starts_with("removed-"));
    // Its own time and link on one result, a link on another beside its budget's, and a
    // budget's link alone on a third.
    let mut extras = Extras::default();
    extras.measured_at = Some("2026-01-03T09:30:00Z".parse().unwrap());
    extras.link = Some(Link::new("https://traces.example.test/build", "Trace").unwrap());
    pr.set_extras("budgets.yaml", "build", extras);
    let mut extras = Extras::default();
    extras.link = Some(Link::new("https://traces.example.test/loosened", "Own trace").unwrap());
    pr.set_extras("budgets.yaml", "loosened", extras);
    for id in ["loosened", "steady"] {
        let mut extras = BudgetExtras::default();
        extras.link =
            Some(Link::new(format!("https://dashboards.example.test/{id}"), "Dashboard").unwrap());
        pr.set_budget_extras("budgets.yaml", id, extras);
    }
    pr
}

/// A directory holding nothing but what each journey writes, and the binary run in it
/// with an environment naming only that directory's home.
pub struct Alone {
    pub fixture: Fixture,
}

impl Alone {
    pub fn new() -> Self {
        let fixture = Fixture::new();
        std::fs::create_dir_all(fixture.path().join("home").join(".config")).unwrap();
        Self { fixture }
    }

    pub fn path(&self) -> &Path {
        self.fixture.path()
    }

    /// Write `input` as `input.json`.
    pub fn input(&self, input: &MeasuredInput) {
        self.fixture
            .write("input.json", &serde_json::to_string(input).unwrap());
    }

    /// The binary run here with `args` and an environment of only `extra` and the home.
    pub fn run(&self, args: &[&str], extra: &[(&str, &str)]) -> Run {
        let mut command = Command::new(binary());
        command.args(args).current_dir(self.path()).env_clear();
        let home = self.path().join("home");
        command.env("HOME", &home);
        command.env("XDG_CONFIG_HOME", home.join(".config"));
        for (name, value) in extra {
            command.env(name, value);
        }
        // Windows needs its system root to start a process at all, and a coverage run
        // collects the binary's profile where this variable names.
        for kept in ["SYSTEMROOT", "LLVM_PROFILE_FILE"] {
            if let Some(value) = std::env::var_os(kept) {
                command.env(kept, value);
            }
        }
        Run::from(output(&mut command))
    }

    /// `report --input input.json` in `output`, with `extra` arguments and environment.
    pub fn report(&self, output: &str, args: &[&str], env: &[(&str, &str)]) -> Run {
        let mut all = vec!["report", "--input", "input.json", "--output", output];
        all.extend_from_slice(args);
        self.run(&all, env)
    }
}

/// The report's JSON row, and how the input judged, of budget `id`.
pub fn report_row<'a>(report: &'a Value, id: &str) -> &'a Value {
    report["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap_or_else(|| panic!("no row {id}"))
}

pub fn judgement<'a>(report: &'a Value, id: &str) -> &'a Value {
    report["analysis"]["budgets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|budget| budget["id"] == id)
        .unwrap_or_else(|| panic!("no judgement of {id}"))
}

/// The Markdown table line of budget `id`.
fn markdown_row<'a>(markdown: &'a str, id: &str) -> &'a str {
    markdown
        .lines()
        .find(|line| line.starts_with(&format!("| **{id}**")))
        .unwrap_or_else(|| panic!("no row {id} in\n{markdown}"))
}

/// The text line of budget `id` under `heading`.
fn text_line<'a>(text: &'a str, heading: &str, id: &str) -> &'a str {
    text.lines()
        .skip_while(|line| !line.starts_with(heading))
        .skip(1)
        .take_while(|line| line.starts_with("    "))
        .find(|line| line.starts_with(&format!("    {id}: ")))
        .unwrap_or_else(|| panic!("no {id} under {heading:?} in\n{text}"))
}

/// How a report states `row`'s expected range: the very step `history-change` gives.
fn range_of(row: &BudgetRow) -> String {
    let step = row.baseline.as_ref().expect("a baseline step");
    format!(
        "expected {} to {} {}, from {} commits",
        figure(step.low),
        figure(step.high),
        row.measure_unit,
        step.measurements
    )
}

/// `value` as the JSON this process writes.
macro_rules! as_value {
    ($value:expr) => {
        serde_json::to_value($value).unwrap()
    };
}

#[test]
fn a_result_reads_alike_as_the_reports_flag_and_as_history_changes_state() {
    let judged = shared();
    let alone = Alone::new();
    alone.input(&judged.input);
    let run = alone.report("json", &[], &[]);
    let report = run.expect_status(1).json();
    validate("comparison-report", &report);

    // The flag is the state: worse, and nothing else, is flagged.
    for row in report["rows"].as_array().unwrap() {
        let id = row["id"].as_str().unwrap();
        let state = judged.row(id).state;
        assert_eq!(row["flag"], state == BudgetState::Worse, "{id}: {state:?}");
    }
    let flagged: Vec<&str> = report["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["flag"] == true)
        .map(|row| row["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        flagged
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>(),
        ["build", "small", "loosened-short", "timeout", "undone"]
            .into_iter()
            .collect(),
        "{flagged:?}"
    );
    // Each is judged against the very step history-change gives.
    for id in &flagged {
        assert_eq!(
            judgement(&report, id)["baseline"],
            as_value!(judged.row(id).baseline.as_ref().unwrap()),
            "{id}"
        );
        assert_eq!(
            judged.row(id).change.as_ref().unwrap().kind,
            ChangeKind::Result
        );
    }

    // A loosened limit that takes the result in accepts it, from 128 to 160, in both.
    let loosened = judged.row("loosened");
    assert_eq!(loosened.state, BudgetState::Accepted);
    let limit = loosened.regression.as_ref().unwrap().limit.unwrap();
    assert_eq!((limit.from, limit.to), (128.0, 160.0));
    assert_eq!(report_row(&report, "loosened")["flag"], false);
    assert_eq!(
        judgement(&report, "loosened")["accepted"],
        json!([128.0, 160.0])
    );
    // Loosened, but still over the new limit: worse, and flagged.
    assert_eq!(judged.row("loosened-short").state, BudgetState::Worse);
    assert_eq!(report_row(&report, "loosened-short")["verdict"], "over");

    // Verdicts, order and 20-commit figures are today's compare's.
    let today = comparison::compare(&judged.input.input());
    let mut rows = report["rows"].clone();
    let mut today_rows = as_value!(&today.rows);
    for rows in [&mut rows, &mut today_rows] {
        for row in rows.as_array_mut().unwrap() {
            row.as_object_mut().unwrap().remove("flag");
        }
    }
    assert_eq!(rows, today_rows);

    // Reproducing the saved input gives the same, and from_history gives the same input.
    assert_eq!(alone.report("json", &[], &[]).stdout, run.stdout);
    let again = Judged::new(
        judged.generated.clone(),
        judged.saved.clone(),
        judged.pr.clone(),
    );
    assert_eq!(
        serde_json::to_string(&again.input).unwrap(),
        serde_json::to_string(&judged.input).unwrap()
    );
}
/// The shared input's report and the ids it flags.
fn flagged_report(judged: &Judged, alone: &Alone) -> (Value, Vec<String>) {
    alone.input(&judged.input);
    let report = alone.report("json", &[], &[]).expect_status(1).json();
    let flagged = report["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["flag"] == true)
        .map(|row| row["id"].as_str().unwrap().to_owned())
        .collect();
    (report, flagged)
}

#[test]
fn a_flag_states_the_step_it_was_judged_against_beside_labelled_20_commit_figures() {
    let judged = shared();
    let alone = Alone::new();
    let (report, flagged) = flagged_report(&judged, &alone);
    let flagged: Vec<&str> = flagged.iter().map(String::as_str).collect();
    let markdown = alone
        .report("markdown", &[], &[])
        .expect_status(1)
        .stdout
        .clone();
    let text = alone
        .report("text", &[], &[])
        .expect_status(1)
        .stdout
        .clone();
    for id in &flagged {
        let row = judged.row(id);
        let range = range_of(row);
        let cell = markdown_row(&markdown, id);
        let line = text_line(&text, "  Outside the expected range", id);
        for shown in [cell, line] {
            assert!(shown.contains(&range), "{range} not in {shown}");
            assert!(shown.contains('σ') && !shown.contains("noise"), "{shown}");
        }
    }
    // Over its limit and flagged: both, with the range.
    assert!(
        markdown_row(&markdown, "build").ends_with("| Over limit · outside expected range |"),
        "{markdown}"
    );
    // A change under 1% to one decimal, absolute and relative together.
    let small = judged.row("small");
    let step = small.baseline.as_ref().unwrap();
    let moved = format!(
        "+{} {} ({:+.1}%)",
        figure(1006.0 - step.mean),
        "s",
        (1006.0 - step.mean) / step.mean * 100.0
    );
    assert!(
        markdown_row(&markdown, "small").contains(&moved),
        "{moved} in {markdown}"
    );
    assert!(text_line(&text, "  Outside the expected range", "small").contains(&moved));
    // The step differs from the 20-commit figures, which are labelled with their commits.
    let build = report_row(&report, "build");
    let step = judged.row("build").baseline.as_ref().unwrap();
    assert_ne!(
        u64::from(step.measurements),
        build["baseline_n"].as_u64().unwrap()
    );
    assert_ne!(Some(step.mean), build["mean"].as_f64());
    assert!(markdown_row(&markdown, "build").contains("vs last 20 commits"));
    for line in markdown.lines().filter(|line| line.starts_with("| **")) {
        if line.contains(" SD)") || line.contains("<br>base ") {
            assert!(line.contains(" vs last "), "{line}");
        }
    }
    for line in text.lines().filter(|line| line.contains(" SD")) {
        assert!(line.contains("vs last "), "{line}");
    }
}

#[test]
fn a_change_of_measurement_says_what_it_ends_and_a_limit_or_timeout_alone_does_not() {
    let judged = shared();
    let alone = Alone::new();
    alone.input(&judged.input);
    let report = alone.report("json", &[], &[]).json();
    let markdown = alone.report("markdown", &[], &[]).stdout.clone();
    let text = alone.report("text", &[], &[]).stdout.clone();
    for (id, what, shown) in [
        ("unit", Remeasure::Unit, "unit was s"),
        ("command", Remeasure::Command, "command changed"),
    ] {
        let row = judged.row(id);
        assert_eq!(row.state, BudgetState::Learning, "{id}");
        assert!(row.baseline.is_none() && row.change.is_none(), "{id}");
        let remeasured = row.remeasured.as_ref().unwrap();
        assert_eq!(remeasured.changed, vec![what]);
        let closed = remeasured.regression.as_ref().unwrap();
        assert_eq!(closed.state, RegressionState::MeasuredDifferently);
        let opened = &closed.suspects.as_ref().unwrap().commits;
        assert!(
            opened
                .iter()
                .any(|commit| commit.sha == judged.generated.commit(15).sha)
        );
        assert_eq!(report_row(&report, id)["flag"], false);
        // The saved input carries it, and the replay gives it again.
        assert_eq!(judgement(&report, id)["remeasured"], as_value!(remeasured));
        assert!(judgement(&report, id).get("baseline").is_none());
        let worse = format!(
            "{id}: Measured differently ({shown}); it was worse when the measurement changed, since {}, by +",
            judged.short(15)
        );
        assert!(
            markdown.contains(&format!("**{worse}"))
                || markdown.contains(&worse.replacen(id, &format!("**{id}**"), 1)),
            "{worse}\n{markdown}"
        );
        assert!(text.contains(&worse), "{worse}\n{text}");
        assert!(markdown_row(&markdown, id).contains(&format!("Measured differently: {shown}")));
    }
    // Another timeout alone is judged as usual.
    let timeout = judged.row("timeout");
    assert_eq!(timeout.state, BudgetState::Worse);
    assert!(timeout.remeasured.is_none());
    assert_eq!(report_row(&report, "timeout")["flag"], true);
    // After a change of measurement was undone: the range from the newest stretch alone,
    // the 20-commit figures today's compare gives, each labelled as what it is.
    let undone = judged.row("undone");
    assert_eq!(undone.baseline.as_ref().unwrap().measurements, 10);
    let today = comparison::compare(&judged.input.input());
    let figures = today.rows.iter().find(|row| row.id == "undone").unwrap();
    assert_eq!(figures.baseline_n, 15);
    assert_eq!(report_row(&report, "undone")["baseline_n"], 15);
    let cell = markdown_row(&markdown, "undone");
    assert!(
        cell.contains("vs last 15 commits") && cell.contains("from 10 commits"),
        "{cell}"
    );
}

#[test]
fn a_budget_removed_while_worse_is_named_and_one_removed_while_not_is_not() {
    let judged = shared();
    let [removed] = judged.change.removed.as_slice() else {
        panic!("{:?}", judged.change.removed);
    };
    assert_eq!(
        (removed.id.as_str(), removed.measure_unit.as_str()),
        ("removed-old", "s")
    );
    assert!(removed.regression.is_open());
    assert!(
        judged
            .change
            .rows
            .iter()
            .all(|row| !row.id.starts_with("removed-"))
    );
    let alone = Alone::new();
    alone.input(&judged.input);
    let report = alone.report("json", &[], &[]).json();
    assert_eq!(
        report["analysis"]["removed"],
        as_value!(&judged.change.removed)
    );
    let named = format!(
        "removed-old: removed, renamed or moved by this change; it was worse since {}, by +",
        judged.short(10)
    );
    for output in ["markdown", "text"] {
        let shown = alone.report(output, &[], &[]).stdout.clone();
        assert!(shown.replace("**", "").contains(&named), "{named}\n{shown}");
        assert!(!shown.contains("removed-fine"), "{shown}");
        assert!(shown.contains(" s (+"), "its own unit: {shown}");
    }
}

/// A change landed as base commit 30 of `commits`, its result the run of that commit made
/// the pull request's, with `edit` applied to it and to the base's runs.
fn landed(
    budgets: Vec<BudgetScenario>,
    commits: usize,
    edit: impl Fn(&mut Generated, &mut MeasuredRun),
) -> (Generated, HistoryChange) {
    let mut scenario = Scenario::new(43, commits);
    scenario.budgets = budgets;
    let mut generated = scenario.generate();
    quarters(&mut generated);
    let mut pr = pull_request(&generated, 30, "pr-30");
    edit(&mut generated, &mut pr);
    let document = change(
        &generated.base,
        &with_change(&generated.saved(), &pr),
        &ChangeQuery::new("pull/30")
            .head("pr-30")
            .landed(generated.commit(30).sha.clone()),
        &Analysis::default(),
        UNIT,
    );
    (generated, document)
}

/// Budgets a change landed as commit 30 made worse, each followed its own way.
fn following_budgets() -> Vec<BudgetScenario> {
    let shift = || Event::Shift { at: 30, by: 8.0 };
    vec![
        budget("confirmed", 100.0, 2.0, vec![shift()]),
        budget("fixed", 100.0, 2.0, vec![shift(), Event::Fix { at: 40 }]),
        budget(
            "accepted",
            100.0,
            2.0,
            vec![
                shift(),
                Event::Limit {
                    at: 40,
                    threshold: 256.0,
                },
            ],
        ),
        budget(
            "loosened-here",
            100.0,
            2.0,
            vec![
                shift(),
                Event::Limit {
                    at: 30,
                    threshold: 256.0,
                },
            ],
        ),
        budget("unconfirmed", 100.0, 2.0, Vec::new()),
        budget("replayed", 100.0, 2.0, Vec::new()),
    ]
}

/// The change's outliers, and on the base, after two fresh measurements past it, every
/// later run of `replayed` replaying the one before.
fn outlier_then_replays(generated: &mut Generated, pr: &mut MeasuredRun) {
    set(pr, "unconfirmed", 140.0);
    set(pr, "replayed", 140.0);
    let first = generated.measured.iter().position(|at| *at == 32).unwrap();
    let copied = generated.runs[first]
        .run
        .results
        .results
        .iter()
        .find(|result| result.id == "replayed")
        .unwrap()
        .clone();
    for run in &mut generated.runs[first + 1..] {
        for result in &mut run.run.results.results {
            if result.id == "replayed" {
                *result = copied.clone();
            }
        }
    }
}

#[test]
fn after_it_lands_a_row_it_made_worse_follows_the_base_and_keeps_its_reading() {
    let (generated, document) = landed(following_budgets(), 50, outlier_then_replays);
    assert_eq!(document.state, ChangeState::Measured);
    assert_eq!(
        document.commit.as_ref().unwrap().sha,
        generated.commit(30).sha
    );
    let opened_here = |row: &BudgetRow| {
        row.regression
            .as_ref()
            .and_then(|regression| regression.suspects.as_ref())
            .is_some_and(|suspects| {
                suspects
                    .commits
                    .iter()
                    .any(|commit| commit.sha == generated.commit(30).sha)
            })
    };
    let confirmed = row(&document, "confirmed");
    assert_eq!(confirmed.state, BudgetState::Worse);
    assert!(confirmed.regression.as_ref().unwrap().is_open() && opened_here(confirmed));
    let fixed = row(&document, "fixed");
    assert_eq!(fixed.state, BudgetState::Fixed);
    assert!(opened_here(fixed));
    assert_eq!(
        fixed.regression.as_ref().unwrap().state,
        RegressionState::Fixed
    );
    let accepted = row(&document, "accepted");
    assert_eq!(accepted.state, BudgetState::Accepted);
    assert_eq!(
        accepted.regression.as_ref().unwrap().state,
        RegressionState::Accepted
    );
    // Its own loosened limit accepts it at once.
    let here = row(&document, "loosened-here");
    assert_eq!(here.state, BudgetState::Accepted);
    let limit = here.regression.as_ref().unwrap().limit.unwrap();
    assert_eq!((limit.from, limit.to), (128.0, 256.0));
    // The base did not bear out the single result: normal, with both figures.
    let unconfirmed = row(&document, "unconfirmed");
    assert_eq!(unconfirmed.state, BudgetState::Normal);
    let taken_back = unconfirmed.unconfirmed.as_ref().unwrap();
    assert_eq!(taken_back.value.to_bits(), 140.0_f64.to_bits());
    assert!(
        (taken_back.later.mean - 100.0).abs() < 4.0,
        "{taken_back:?}"
    );
    // Two distinct later measurements and the rest replays: not yet three.
    let replayed = row(&document, "replayed");
    assert_eq!(replayed.state, BudgetState::Worse, "{replayed:?}");
    assert!(replayed.unconfirmed.is_none());
    // Every row keeps the reading taken before landing.
    for row in &document.rows {
        let change = row
            .change
            .as_ref()
            .unwrap_or_else(|| panic!("{} has no change", row.id));
        assert_eq!(change.kind, ChangeKind::Result, "{}", row.id);
    }
    assert_eq!(document.totals.worse, 2);
}

#[test]
fn after_it_lands_a_worse_row_measured_differently_or_removed_since_reads_normal() {
    let shift = || Event::Shift { at: 30, by: 8.0 };
    let (generated, document) = landed(
        vec![
            budget(
                "remeasured-later",
                100.0,
                2.0,
                vec![
                    shift(),
                    Event::Unit {
                        at: 32,
                        unit: "ms".into(),
                        factor: 1000.0,
                    },
                ],
            ),
            budget(
                "removed-later",
                100.0,
                2.0,
                vec![shift(), Event::Remove { at: 32 }],
            ),
        ],
        40,
        |_, _| {},
    );
    let remeasured = row(&document, "remeasured-later");
    assert_eq!(remeasured.state, BudgetState::Normal);
    let since = remeasured.remeasured.as_ref().unwrap();
    assert!(
        since
            .commits
            .as_ref()
            .unwrap()
            .commits
            .iter()
            .any(|commit| commit.sha == generated.commit(32).sha)
    );
    let removed = row(&document, "removed-later");
    assert_eq!(removed.state, BudgetState::Normal);
    let at = &removed.removed.as_ref().unwrap().commits.commits;
    assert!(
        at.iter()
            .any(|commit| commit.sha == generated.commit(32).sha)
    );
    assert_eq!(document.totals.worse, 0);
    // Each keeps the reading that called it worse before landing.
    for row in &document.rows {
        assert_eq!(row.change.as_ref().unwrap().kind, ChangeKind::Result);
    }
}

#[test]
fn only_sound_runs_are_judged_and_a_figure_past_the_finite_range_flags_nothing() {
    let mut huge = budget("huge", 0.0, 1.0, Vec::new());
    huge.figures = (0..40)
        .map(|at| if at % 2 == 0 { 1.79e308 } else { -1.79e308 })
        .collect();
    let mut free = budget("free-space", 100.0, 2.0, Vec::new());
    free.commit_related = false;
    let mut scenario = Scenario::new(47, 40);
    scenario.budgets = vec![budget("build", 100.0, 2.0, Vec::new()), huge, free];
    let generated = scenario.generate();
    let mut pr = pull_request(&generated, 39, PR_HEAD);
    set(&mut pr, "build", 150.0);
    set(&mut pr, "huge", 1.0);
    set(&mut pr, "free-space", 150.0);
    let sound = Judged::new(generated.clone(), generated.saved(), pr.clone());

    // Invalid runs and an earlier attempt completed later change nothing.
    let mut noisy = generated.saved();
    for (kind, at) in [
        (Invalid::ContradictedVerdict, 10),
        (Invalid::Unparseable, 11),
        (Invalid::EarlierAttempt, 12),
        (Invalid::OtherRepository, 13),
    ] {
        noisy.read(format!("{kind:?}"), &generated.invalid(kind, at));
    }
    let noisy = Judged::new(generated.clone(), noisy, pr.clone());
    assert_eq!(
        as_value!(&noisy.input.analysis),
        as_value!(&sound.input.analysis)
    );
    assert_eq!(as_value!(&noisy.change.rows), as_value!(&sound.change.rows));
    let alone = Alone::new();
    alone.input(&noisy.input);
    let report = alone.report("json", &[], &[]).json();
    assert_eq!(report_row(&report, "build")["flag"], true);
    assert_eq!(
        judgement(&report, "build")["baseline"],
        as_value!(sound.row("build").baseline.as_ref().unwrap())
    );

    // A result whose commit is already in the history is judged by the same baseline.
    let mut own = generated.run_at(39).unwrap().clone();
    set(&mut own, "build", 150.0);
    let without_own = {
        let mut saved = SavedRuns::new();
        for (run, at) in generated.runs.iter().zip(&generated.measured) {
            if *at != 39 {
                saved.add(format!("run {at}"), run.clone());
            }
        }
        saved
    };
    let in_history = Judged::new(generated.clone(), generated.saved(), own.clone());
    let not_in_history = Judged::new(generated.clone(), without_own, own);
    assert_eq!(
        as_value!(&in_history.input.analysis),
        as_value!(&not_in_history.input.analysis)
    );

    // A change whose own run is invalid is unavailable, with the reason.
    let mut invalid = pr.clone();
    invalid.run.results.results[0].verdict = Verdict::Within;
    invalid.run.head_sha = "invalid-head".into();
    let document = change(
        &generated.base,
        &with_change(&generated.saved(), &invalid),
        &ChangeQuery::new("pull/2").head("invalid-head"),
        &Analysis::default(),
        UNIT,
    );
    assert_eq!(document.state, ChangeState::Unavailable);
    assert!(
        document.reason.as_deref().unwrap().contains("not valid"),
        "{document:?}"
    );

    // Figures past the finite range: no 20-commit figures, with today's reason, and no
    // expected range, with the row's reason.
    let huge = report_row(&report, "huge");
    assert!(
        huge.get("sd").is_none() && huge.get("sigma_change").is_none(),
        "{huge}"
    );
    assert!(
        huge["unavailable"]
            .as_str()
            .unwrap()
            .contains("exceeds finite range")
    );
    assert_eq!(huge["flag"], false);
    let row = sound.row("huge");
    assert_eq!(row.state, BudgetState::Learning);
    assert!(row.baseline.is_none() && row.reason.is_some(), "{row:?}");
    let markdown = alone.report("markdown", &[], &[]).stdout.clone();
    assert!(
        markdown_row(&markdown, "huge").contains("No expected range"),
        "{markdown}"
    );
    // A figure commits do not cause is never worse nor flagged.
    assert_ne!(sound.row("free-space").state, BudgetState::Worse);
    assert_eq!(report_row(&report, "free-space")["flag"], false);
}

#[test]
fn every_value_states_when_it_was_measured_and_its_link() {
    let judged = shared();
    let alone = Alone::new();
    alone.input(&judged.input);
    let markdown = alone.report("markdown", &[], &[]).stdout.clone();
    let text = alone.report("text", &[], &[]).stdout.clone();
    let completed: DateTime<Utc> = judged.pr.run.completed_at.parse().unwrap();
    let run_time = completed.format("%Y-%m-%d %H:%M UTC").to_string();
    assert_eq!(
        markdown.matches(&format!("measured {run_time}")).count(),
        1,
        "{markdown}"
    );
    assert_eq!(
        text.matches(&format!("measured {run_time}")).count(),
        1,
        "{text}"
    );
    // Its own time, and its own link.
    let build = markdown_row(&markdown, "build");
    assert!(build.contains("measured 2026-01-03 09:30 UTC"), "{build}");
    assert!(
        build.contains("[Trace](https://traces.example.test/build)"),
        "{build}"
    );
    // The result's own link before its budget's.
    let loosened = markdown_row(&markdown, "loosened");
    assert!(
        loosened.contains("[Own trace](https://traces.example.test/loosened)"),
        "{loosened}"
    );
    assert!(!loosened.contains("dashboards"), "{loosened}");
    assert!(
        markdown_row(&markdown, "steady")
            .contains("[Dashboard](https://dashboards.example.test/steady)")
    );
    assert!(!markdown_row(&markdown, "small").contains("]("));
    let own = text_line(&text, "  Measured at their own time or linked", "build");
    assert!(
        own.contains("measured 2026-01-03 09:30 UTC")
            && own.contains("Trace <https://traces.example.test/build>"),
        "{own}"
    );
    assert!(
        text_line(&text, "  Measured at their own time or linked", "steady").contains("Dashboard")
    );
    assert!(!text.contains("    small: measured"), "{text}");
}

/// A history of 260 commits whose budgets' regressions opened at commit 20, one still open
/// and one fixed at 30, both more than 200 runs before the newest.
fn ancient() -> Generated {
    let shift = || Event::Shift { at: 20, by: 8.0 };
    let mut scenario = Scenario::new(53, 260);
    scenario.budgets = vec![
        budget("old-open", 100.0, 2.0, vec![shift()]),
        budget(
            "old-fixed",
            100.0,
            2.0,
            vec![shift(), Event::Fix { at: 30 }],
        ),
    ];
    let mut generated = scenario.generate();
    quarters(&mut generated);
    generated
}

#[test]
fn a_regression_that_opened_more_than_200_runs_ago_is_stated_whole_by_both() {
    let generated = ancient();
    let oldest_first: Vec<_> = generated.base.commits.iter().rev().cloned().collect();
    let packed = pack_append(None, &generated.runs, &oldest_first).unwrap();
    let mut compact = SavedRuns::new();
    compact.read(
        "history.json",
        &serde_json::to_vec(&packed.history).unwrap(),
    );
    let mut folder = SavedRuns::new();
    for (name, bytes) in generated.documents() {
        folder.read(name, &bytes);
    }
    let every = generated.saved();
    let pr = pull_request(&generated, 259, PR_HEAD);
    let mut reader = Analysis::default();
    reader.min_noise_ratio.value = 5.0;
    reader.noise_floor_percent.value = 2.0;
    let alone = Alone::new();
    for (source, saved) in [
        ("compact", &compact),
        ("folder", &folder),
        ("every run", &every),
    ] {
        for (whose, settings) in [("own", Analysis::default()), ("reader's", reader.clone())] {
            let input = MeasuredInput::from_history_with(
                pr.clone(),
                &BaseHistory::new(generated.base.clone(), saved.clone()),
                &settings,
            );
            let document = change(
                &generated.base,
                &with_change(saved, &pr),
                &ChangeQuery::new("pull/9").head(PR_HEAD),
                &settings,
                UNIT,
            );
            alone.input(&input);
            let report = alone.report("json", &[], &[]).json();
            for id in ["old-open", "old-fixed"] {
                let regression: &Regression = row(&document, id).regression.as_ref().unwrap();
                let opened = &regression.suspects.as_ref().unwrap().commits;
                assert!(
                    opened
                        .iter()
                        .any(|commit| commit.sha == generated.commit(20).sha),
                    "{source}, {whose}: {regression:?}"
                );
                assert_eq!(
                    judgement(&report, id)["regression"],
                    as_value!(regression),
                    "{source}, {whose}: {id}"
                );
            }
            assert!(
                row(&document, "old-open")
                    .regression
                    .as_ref()
                    .unwrap()
                    .is_open()
            );
            assert_eq!(
                row(&document, "old-fixed")
                    .regression
                    .as_ref()
                    .unwrap()
                    .state,
                RegressionState::Fixed
            );
            let markdown = alone.report("markdown", &[], &[]).stdout.clone();
            let open = row(&document, "old-open").regression.as_ref().unwrap();
            let named = format!(
                "old-open**: worse since {}, by +{} s (+{:.0}%), {:.1}σ",
                &generated.commit(20).sha[..7],
                figure(open.amount),
                open.percent.unwrap(),
                open.noise_ratio
            );
            assert!(
                markdown.contains(&named),
                "{source}, {whose}: {named}\n{markdown}"
            );
            let text = alone.report("text", &[], &[]).stdout.clone();
            let plain = format!("    {}", named.replacen("**", "", 1));
            assert!(text.contains(&plain), "{source}, {whose}: {plain}\n{text}");
        }
    }
}

/// The committed input both SDKs' comparison tests read, and the `history-change` document
/// they hold its regressions to.
pub const FIXTURE_INPUT: &str = "tests/fixtures/history-comparison.json";
pub const FIXTURE_CHANGE: &str = "tests/fixtures/history-comparison.change.json";

#[test]
fn the_committed_history_comparison_is_what_from_history_and_change_give() {
    let judged = shared();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let input = serde_json::to_value(&judged.input).unwrap();
    let document = serde_json::to_value(&judged.change).unwrap();
    if std::env::var_os("UPDATE_FIXTURES").is_some() {
        for (path, value) in [(FIXTURE_INPUT, &input), (FIXTURE_CHANGE, &document)] {
            let named = format!("crates/onebudgetspec-e2e/{path}");
            let bytes = serde_json::to_vec(value).unwrap();
            std::fs::write(root.join(path), biome_formatted(&named, &bytes)).unwrap();
        }
    }
    let committed = |path: &str| -> Value {
        serde_json::from_slice(&std::fs::read(root.join(path)).unwrap()).unwrap()
    };
    assert_eq!(
        committed(FIXTURE_INPUT),
        input,
        "re-record with UPDATE_FIXTURES=1 cargo test -p onebudgetspec-e2e --test journeys committed_history"
    );
    assert_eq!(committed(FIXTURE_CHANGE), document);
    validate("comparison-input", &input);
    validate("history-change", &document);
    // Its rows include one flagged, one accepted and one measured differently.
    let compared = compare(&judged.input, &judged.settings);
    assert!(compared.report.rows.iter().any(|row| row.flag));
    assert!(
        compared
            .analysis
            .budgets
            .iter()
            .any(|budget| budget.accepted.is_some())
    );
    assert!(
        compared
            .analysis
            .budgets
            .iter()
            .any(|budget| budget.remeasured.is_some())
    );
    // And they render as the binary renders them.
    let alone = Alone::new();
    alone.input(&judged.input);
    assert_eq!(
        alone.report("markdown", &[], &[]).stdout,
        render_markdown(&compared)
    );
    assert_eq!(
        alone.report("text", &[], &[]).stdout,
        render_text(&compared)
    );
}
