//! A saved comparison judged by the one definition of worse that a history uses.
//!
//! [`compare`] takes the verdicts, order and 20-commit figures of today's
//! [`crate::compare`] and sets each row's `flag` from the shared definition: an adverse
//! result outside the expected range of its budget's newest baseline step, as
//! [`history::change`] judges it before the change lands. The judgement travels with the
//! input in its [`ComparisonAnalysis`]: [`MeasuredInput::from_history`] works it out from
//! everything a caller has of the base history, and a replay shows it and never judges
//! again, whatever the settings in force there. An input without one, as earlier releases
//! wrote, is judged where it is run from the runs it holds.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;

use super::MeasuredRun;
use crate::comparison::{self, ComparisonInput, ComparisonReport, ComparisonRow, precedence};
use crate::config::{self, Analysis, ConfigError, Sources};
use crate::history::{
    self, Base, BaseHistory, ChangeQuery, Commit, Judgement, Regression, Remeasured, RemovedBudget,
    SavedRuns, Step,
};
use crate::{Direction, Verdict, judge};

/// Said once where an input's regression details were not saved with it.
pub const REGRESSIONS_NOT_SAVED: &str = "Regression details were not saved with this comparison, so what it shows of them may be incomplete.";

/// How many base commits today's 20-commit figures take at most.
const FIGURE_COMMITS: usize = 20;

// llmlint: ignore-block[invalid_states_unrepresentable] These are the comparison shapes the contract fixes (`MeasuredInput`, `MeasuredComparison`, `ComparisonAnalysis { settings, budgets, removed, regressions_saved }`, `JudgedBudget { file, id, baseline?, accepted?, remeasured?, regression? }`), named and typed as it states them; `regressions_saved` is read as false where it is missing, and every other value is derived by `history::change` from runs `validate_run` accepted.
/// A saved comparison input, with what this release adds: each run's additions, and the
/// judgement it was saved with.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct MeasuredInput {
    /// The change's run.
    pub current: MeasuredRun,
    /// The base runs today's 20-commit figures are worked out from.
    pub baseline: Vec<MeasuredRun>,
    /// The judgement it was saved with; `None` in an input an earlier release wrote.
    pub analysis: Option<ComparisonAnalysis>,
    schema_version: u32,
    written: Option<Written>,
}

/// A saved judgement as its file wrote it, beside what it reads as. A replay never judges
/// again, so where `analysis` is still what was read, it is written back as these very
/// bytes: every figure exactly as saved, however the reader rounds a decimal.
#[derive(Debug, Clone)]
struct Written {
    read: ComparisonAnalysis,
    text: Box<RawValue>,
}

impl PartialEq for Written {
    fn eq(&self, other: &Self) -> bool {
        self.read == other.read && self.text.get() == other.text.get()
    }
}

impl Written {
    /// What to write for `analysis`: the saved bytes while it is still what they read as.
    fn of<'a>(written: Option<&'a Self>, analysis: &'a ComparisonAnalysis) -> AnalysisOut<'a> {
        match written {
            Some(written) if written.read == *analysis => AnalysisOut::Saved(&written.text),
            _ => AnalysisOut::Judged(analysis),
        }
    }
}

/// A judgement as it is written: as saved, or as judged here.
#[derive(Serialize)]
#[serde(untagged)]
enum AnalysisOut<'a> {
    Saved(&'a RawValue),
    Judged(&'a ComparisonAnalysis),
}

/// A comparison report, the change's run with its additions, and how each budget was
/// judged.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct MeasuredComparison {
    /// Today's report, whole, its flags from the shared definition.
    pub report: ComparisonReport,
    /// The change's run, with its additions.
    pub current: MeasuredRun,
    /// How each budget was judged, and by which settings.
    pub analysis: ComparisonAnalysis,
    written: Option<Written>,
}

/// The judgement a comparison carries.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComparisonAnalysis {
    /// The settings in force when it was judged.
    pub settings: Analysis,
    /// How each budget the change's result declares was judged.
    pub budgets: Vec<JudgedBudget>,
    /// The budgets worse on the base that the change's result does not declare.
    pub removed: Vec<RemovedBudget>,
    /// Whether each regression was saved whole, as the history gave it; false where it is
    /// missing.
    #[serde(default)]
    pub regressions_saved: bool,
}

/// How one budget was judged.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JudgedBudget {
    /// Its budgets file.
    pub file: String,
    /// Its id.
    pub id: String,
    /// The baseline step the result was judged against; absent with none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<Step>,
    /// The limits from and to, where the change loosened its limit enough to accept it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<[f64; 2]>")]
    pub accepted: Option<(f64, f64)>,
    /// What differs, where the change measures it differently, with what was open on the
    /// base.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remeasured: Option<Remeasured>,
    /// Its regression as judged; absent where the budget has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regression: Option<Regression>,
}

// llmlint: ignore-end[invalid_states_unrepresentable]

impl MeasuredInput {
    /// `input`, its runs carrying no additions and no judgement saved.
    #[must_use]
    pub fn new(input: ComparisonInput) -> Self {
        Self {
            schema_version: input.schema_version,
            current: MeasuredRun::new(input.current),
            baseline: input.baseline.into_iter().map(MeasuredRun::new).collect(),
            analysis: None,
            written: None,
        }
    }

    /// Today's input: the runs without their additions.
    #[must_use]
    pub fn input(&self) -> ComparisonInput {
        ComparisonInput {
            schema_version: self.schema_version,
            current: self.current.run.clone(),
            baseline: self.baseline.iter().map(|run| run.run.clone()).collect(),
        }
    }

    /// The input for `current` from everything a caller has of the base `history`, judged
    /// under the settings in force in this process, resolved with `current`'s own
    /// `analysis` as the project layer ([`config::resolve_for_result`]).
    ///
    /// # Errors
    ///
    /// [`ConfigError`] when the settings are refused.
    pub fn from_history(current: MeasuredRun, history: &BaseHistory) -> Result<Self, ConfigError> {
        let sources = Sources::from_process(Vec::new(), None)?;
        let settings = config::resolve_for_result(
            &sources,
            current.analysis.as_ref(),
            &result_name(&current),
        )?;
        Ok(Self::from_history_with(
            current,
            history,
            &settings.analysis,
        ))
    }

    /// The input for `current` from the base `history`, judged under `settings`: its
    /// `analysis` worked out from all of it, carried steps included, and its `baseline` the
    /// runs today's 20-commit figures take, so the input stays small.
    #[must_use]
    pub fn from_history_with(
        current: MeasuredRun,
        history: &BaseHistory,
        settings: &Analysis,
    ) -> Self {
        let judgement = history::judge_change(
            &history.base,
            &history.saved,
            Ok(Some(&current)),
            &ChangeQuery::new(current.run.head_sha.clone()).head(current.run.head_sha.clone()),
            settings,
            &current.run.repository,
        );
        let mut analysis = ComparisonAnalysis::judged(settings, &judgement);
        analysis.regressions_saved = true;
        Self {
            schema_version: 1,
            baseline: figure_runs(&current, &history.base, &history.saved),
            current,
            analysis: Some(analysis),
            written: None,
        }
    }
}

/// How a result's settings are named as the project layer: by its run.
#[must_use]
pub fn result_name(current: &MeasuredRun) -> String {
    format!("run {}", current.run.run_id)
}

/// The runs on `base` today's [`crate::compare`] takes for `current`: one per commit, by
/// precedence, the newest [`FIGURE_COMMITS`] by completion.
fn figure_runs(current: &MeasuredRun, base: &Base, saved: &SavedRuns) -> Vec<MeasuredRun> {
    let on_base: std::collections::HashSet<&str> = base
        .commits
        .iter()
        .map(|commit| commit.sha.as_str())
        .collect();
    let mut chosen: BTreeMap<&str, &MeasuredRun> = BTreeMap::new();
    for run in saved.parsed() {
        let stated = &run.run;
        if comparison::validate_run(stated).is_err()
            || stated.repository != current.run.repository
            || stated.base_ref != current.run.base_ref
            || stated.head_sha == current.run.head_sha
            || !on_base.contains(stated.head_sha.as_str())
        {
            continue;
        }
        let held = chosen.entry(stated.head_sha.as_str()).or_insert(run);
        if precedence(stated) > precedence(&held.run) {
            *held = run;
        }
    }
    let mut runs: Vec<&MeasuredRun> = chosen.into_values().collect();
    runs.sort_by_key(|run| {
        std::cmp::Reverse((
            DateTime::parse_from_rfc3339(&run.run.completed_at).ok(),
            run.run.head_sha.clone(),
        ))
    });
    runs.into_iter().take(FIGURE_COMMITS).cloned().collect()
}

impl MeasuredComparison {
    /// `report`, the change's run carrying no additions, judged by nothing under the
    /// default settings.
    #[must_use]
    pub fn new(report: ComparisonReport) -> Self {
        Self {
            current: MeasuredRun::new(report.current.clone()),
            report,
            analysis: ComparisonAnalysis::new(Analysis::default()),
            written: None,
        }
    }

    /// The exit status today's report gives: flags never change it.
    #[must_use]
    pub fn exit_code(&self) -> i32 {
        self.report.exit_code()
    }

    /// How budget `id` of `file` was judged.
    #[must_use]
    pub fn judged(&self, file: &str, id: &str) -> Option<&JudgedBudget> {
        self.analysis.budget(file, id)
    }
}

impl ComparisonAnalysis {
    /// Nothing judged, under `settings`.
    #[must_use]
    pub fn new(settings: Analysis) -> Self {
        Self {
            settings,
            budgets: Vec::new(),
            removed: Vec::new(),
            regressions_saved: false,
        }
    }

    /// How budget `id` of `file` was judged.
    #[must_use]
    pub fn budget(&self, file: &str, id: &str) -> Option<&JudgedBudget> {
        self.budgets
            .iter()
            .find(|budget| budget.file == file && budget.id == id)
    }

    fn judged(settings: &Analysis, judgement: &Judgement) -> Self {
        let budgets = judgement
            .judged
            .iter()
            .map(|judged| {
                let row = &judged.row;
                let mut budget = JudgedBudget::new(row.file.clone(), row.id.clone());
                if judged.remeasured_here.is_some() {
                    budget.remeasured.clone_from(&judged.remeasured_here);
                } else {
                    budget.baseline.clone_from(&row.baseline);
                    budget.regression.clone_from(&row.regression);
                }
                budget.accepted = judged.accepted;
                budget
            })
            .collect();
        Self {
            settings: settings.clone(),
            budgets,
            removed: judgement.document.removed.clone(),
            regressions_saved: false,
        }
    }
}

impl JudgedBudget {
    /// Budget `id` of `file`, judged against nothing.
    #[must_use]
    pub fn new(file: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            file: file.into(),
            id: id.into(),
            baseline: None,
            accepted: None,
            remeasured: None,
            regression: None,
        }
    }

    /// Whether a result of `value` under `direction` is flagged: adverse and outside the
    /// expected range of its baseline step, not accepted by the change's own limit and not
    /// measured differently.
    #[must_use]
    pub fn flags(&self, direction: Direction, value: f64) -> bool {
        let Some(step) = &self.baseline else {
            return false;
        };
        let adverse = match direction {
            Direction::Max => value > step.mean,
            Direction::Min => value < step.mean,
        };
        self.accepted.is_none()
            && self.remeasured.is_none()
            && adverse
            && (value < step.low || value > step.high)
    }
}

/// `input` compared as today's [`crate::compare`] does, its flags from the shared
/// definition. A judgement saved with it is shown as it is; one without, as earlier
/// releases wrote, is judged here under `settings` from the runs it holds. Either way the
/// diagnostics say when regression details were not saved, and when `settings` differ from
/// those a saved judgement was made with.
#[must_use]
pub fn compare(input: &MeasuredInput, settings: &Analysis) -> MeasuredComparison {
    compare_reading(input, settings, Vec::new())
}

/// [`compare`], with `read` the diagnostics of reading the input, placed where today's
/// reader places them: after the comparison's own.
fn compare_reading(
    input: &MeasuredInput,
    settings: &Analysis,
    read: Vec<String>,
) -> MeasuredComparison {
    let mut report = comparison::compare(&input.input());
    report.diagnostics.extend(read);
    let mut notes = Vec::new();
    let analysis = match &input.analysis {
        Some(saved) => {
            if saved.settings.values() != settings.values() {
                notes.push(format!(
                    "This shows the judgement saved with this comparison, made with {}; the settings in force here differ.",
                    saved.settings.describe()
                ));
            }
            saved.clone()
        }
        None => judge_here(input, settings),
    };
    if !analysis.regressions_saved {
        notes.push(REGRESSIONS_NOT_SAVED.to_owned());
    }
    for row in &mut report.rows {
        row.flag = flagged(input, &analysis, row);
    }
    report.diagnostics.extend(notes);
    let written = input
        .written
        .clone()
        .filter(|written| Some(&written.read) == input.analysis.as_ref());
    MeasuredComparison {
        report,
        current: input.current.clone(),
        analysis,
        written,
    }
}

/// Whether `row` is flagged by its budget's judgement in `analysis`.
fn flagged(input: &MeasuredInput, analysis: &ComparisonAnalysis, row: &ComparisonRow) -> bool {
    let commit_related = input
        .current
        .budget_extras(&row.file, &row.id)
        .is_none_or(|extras| extras.commit_related);
    let measured = row.verdict.is_some_and(|verdict| verdict != Verdict::Error);
    match (row.current, analysis.budget(&row.file, &row.id)) {
        (Some(value), Some(judged)) if measured && commit_related => {
            judged.flags(row.direction, value)
        }
        _ => false,
    }
}

/// The judgement of an input saved without one, worked out here from the runs it holds:
/// each base run's commit placed by when it completed, newest first.
fn judge_here(input: &MeasuredInput, settings: &Analysis) -> ComparisonAnalysis {
    let current = &input.current;
    let mut saved = SavedRuns::new();
    let mut newest: BTreeMap<&str, DateTime<Utc>> = BTreeMap::new();
    for (index, run) in input.baseline.iter().enumerate() {
        saved.add(format!("baseline {index}"), run.clone());
        let stated = &run.run;
        if comparison::validate_run(stated).is_err()
            || stated.repository != current.run.repository
            || stated.base_ref != current.run.base_ref
            || stated.head_sha == current.run.head_sha
        {
            continue;
        }
        let Ok(at) = DateTime::parse_from_rfc3339(&stated.completed_at) else {
            continue;
        };
        let at = at.with_timezone(&Utc);
        let held = newest.entry(stated.head_sha.as_str()).or_insert(at);
        *held = (*held).max(at);
    }
    let mut commits: Vec<Commit> = newest
        .into_iter()
        .map(|(sha, at)| Commit::new(sha, "", "", at))
        .collect();
    commits.sort_by(|left, right| {
        right
            .committed_at
            .cmp(&left.committed_at)
            .then_with(|| right.sha.cmp(&left.sha))
    });
    let base = Base::new(
        current.run.repository.clone(),
        current.run.base_ref.clone(),
        commits,
    );
    let valid = input.schema_version == 1 && comparison::validate_run(&current.run).is_ok();
    if !valid {
        return ComparisonAnalysis::new(settings.clone());
    }
    let judgement = history::judge_change(
        &base,
        &saved,
        Ok(Some(current)),
        &ChangeQuery::new(current.run.head_sha.clone()).head(current.run.head_sha.clone()),
        settings,
        &current.run.repository,
    );
    ComparisonAnalysis::judged(settings, &judgement)
}

/// Read a saved comparison input from untrusted `bytes`, as [`comparison::compare_json`]
/// does: the change's run must be valid, and a baseline entry that does not parse is left
/// out with a diagnostic. Then [`compare`] it under `settings`.
///
/// # Errors
///
/// Refuses malformed input and an invalid change's run; baseline failures never mask its
/// verdicts.
pub fn compare_json(bytes: &[u8], settings: &Analysis) -> Result<MeasuredComparison, String> {
    let (input, diagnostics) = read_input(bytes)?;
    Ok(compare_reading(&input, settings, diagnostics))
}

/// A saved input read leniently, as today's reader reads one, with the diagnostics of the
/// baseline entries left out.
///
/// # Errors
///
/// Refuses malformed input and an invalid change's run.
pub fn read_input(bytes: &[u8]) -> Result<(MeasuredInput, Vec<String>), String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct SavedInput<'a> {
        schema_version: u32,
        current: MeasuredRun,
        baseline: Vec<serde_json::Value>,
        #[serde(default, borrow)]
        analysis: Option<&'a RawValue>,
    }
    let saved: SavedInput<'_> = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    check_version(saved.schema_version, "comparison input")?;
    let written = saved
        .analysis
        .filter(|text| text.get() != "null")
        .map(|text| {
            serde_json::from_str::<ComparisonAnalysis>(text.get())
                .map(|read| Written {
                    read,
                    text: text.to_owned(),
                })
                .map_err(|error| format!("analysis: {error}"))
        })
        .transpose()?;
    validate_judged(
        &saved.current,
        written.as_ref().map(|written| &written.read),
    )?;
    let mut diagnostics = Vec::new();
    let baseline = saved
        .baseline
        .into_iter()
        .enumerate()
        .filter_map(|(index, value)| match serde_json::from_value(value) {
            Ok(run) => Some(run),
            Err(error) => {
                diagnostics.push(format!(
                    "baseline entry {index}: invalid saved run: {error}"
                ));
                None
            }
        })
        .collect();
    Ok((
        MeasuredInput {
            schema_version: saved.schema_version,
            current: saved.current,
            baseline,
            analysis: written.as_ref().map(|written| written.read.clone()),
            written,
        },
        diagnostics,
    ))
}

/// Refuse a saved comparison `document` of another version.
fn check_version(schema_version: u32, document: &str) -> Result<(), String> {
    if schema_version == 1 {
        Ok(())
    } else {
        Err(format!("unsupported {document} schema_version"))
    }
}

/// Refuse an invalid change's run, and a saved judgement of it no judging could have
/// written.
fn validate_judged(
    current: &MeasuredRun,
    analysis: Option<&ComparisonAnalysis>,
) -> Result<(), String> {
    comparison::validate_run(&current.run)?;
    analysis.map_or(Ok(()), |analysis| {
        validate_saved(analysis, current).map_err(|error| format!("analysis: {error}"))
    })
}

/// Refuse a saved regression no history could have found: a level, size or noise that is
/// not finite or is negative where it cannot be, a level of no measurements, and an open
/// one with a closing or a closed one without one, or closed before it opened.
fn validate_regression(name: &str, regression: &Regression) -> Result<(), String> {
    let normal = &regression.normal;
    let sound = normal.mean.is_finite()
        && normal.noise.is_finite()
        && normal.noise >= 0.0
        && normal.measurements > 0
        && regression.noise_ratio.is_finite()
        && regression.noise_ratio >= 0.0
        && regression.amount.is_finite()
        && regression.percent.is_none_or(f64::is_finite);
    if !sound {
        return Err(format!(
            "{name}'s regression must have finite figures, no negative noise and a normal level \
             of at least one measurement"
        ));
    }
    let closing = match (regression.is_open(), regression.closed_at) {
        (true, None) => true,
        (false, Some(closed)) => closed >= regression.opened_at,
        _ => false,
    };
    if !closing {
        return Err(format!(
            "{name}'s regression must be open with no closing, or closed no earlier than it opened"
        ));
    }
    Ok(())
}

/// Refuse a saved judgement no judging could have written, without judging again: each
/// budget judged once and declared by the change's run, each removed one once and not
/// declared with an open regression, every expected range finite, holding its mean and from
/// at least one commit, and every accepted pair of limits loosened to the result's own
/// limit, which takes its value in; every regression as [`validate_regression`] reads it,
/// and every change of measurement naming what changed.
fn validate_saved(analysis: &ComparisonAnalysis, current: &MeasuredRun) -> Result<(), String> {
    let declared = |file: &str, id: &str| {
        current
            .run
            .catalog
            .iter()
            .any(|budget| budget.file == file && budget.id == id)
    };
    let mut seen = std::collections::BTreeSet::new();
    for judged in &analysis.budgets {
        let name = format!("{}#{}", judged.file, judged.id);
        if !seen.insert((judged.file.as_str(), judged.id.as_str())) {
            return Err(format!("{name} is judged more than once"));
        }
        if !declared(&judged.file, &judged.id) {
            return Err(format!(
                "{name} is judged but the change's run does not declare it"
            ));
        }
        if let Some(step) = &judged.baseline {
            let finite = [step.mean, step.low, step.high, step.sd]
                .iter()
                .all(|figure| figure.is_finite());
            let ordered = step.low <= step.mean && step.mean <= step.high;
            if !finite || !ordered || step.sd < 0.0 || step.measurements == 0 {
                return Err(format!(
                    "{name}'s expected range must be finite and hold its mean, its deviation \
                     not negative and its commits at least one"
                ));
            }
        }
        if let Some(regression) = &judged.regression {
            validate_regression(&name, regression)?;
        }
        if let Some(remeasured) = &judged.remeasured {
            if remeasured.changed.is_empty() {
                return Err(format!(
                    "{name} is measured differently with nothing changed"
                ));
            }
            if let Some(regression) = &remeasured.regression {
                validate_regression(&name, regression)?;
            }
        }
        if let Some((from, to)) = judged.accepted {
            let result = current
                .run
                .results
                .results
                .iter()
                .find(|result| result.file == judged.file && result.id == judged.id);
            let accepts = result.is_some_and(|result| {
                let loosened = match result.direction {
                    Direction::Max => to > from,
                    Direction::Min => to < from,
                };
                from.is_finite()
                    && to.to_bits() == result.threshold.to_bits()
                    && loosened
                    && result
                        .actual
                        .is_some_and(|value| judge(result.direction, to, value).0 != Verdict::Over)
            });
            if !accepts {
                return Err(format!(
                    "{name}'s accepted limits must loosen the limit to its result's own, which \
                     takes its value in"
                ));
            }
        }
    }
    let mut removed = std::collections::BTreeSet::new();
    for gone in &analysis.removed {
        let name = format!("{}#{}", gone.file, gone.id);
        if !removed.insert((gone.file.as_str(), gone.id.as_str())) {
            return Err(format!("{name} is removed more than once"));
        }
        if declared(&gone.file, &gone.id) {
            return Err(format!(
                "{name} is removed but the change's run declares it"
            ));
        }
        validate_regression(&name, &gone.regression)?;
        if !gone.regression.is_open() {
            return Err(format!(
                "{name} is removed with a regression that is not open"
            ));
        }
    }
    Ok(())
}

// The one shape a measured input is written and read as: today's members, then `analysis`.
/// The saved `ComparisonInput` wire contract.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "ComparisonInput")]
struct InputWire {
    /// Always `1`.
    #[schemars(schema_with = "crate::model::schema_version_schema")]
    schema_version: u32,
    /// Current ordinary observations, independent of the baseline.
    current: MeasuredRun,
    /// Saved base observations; at most 20 unique heads are selected.
    baseline: Vec<MeasuredRun>,
    /// The judgement it was saved with: the settings, and how each budget was judged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    analysis: Option<ComparisonAnalysis>,
}

// The one shape a measured comparison is written and read as: today's members, then
// `analysis`.
/// The saved `ComparisonReport` wire contract.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "ComparisonReport")]
struct ReportWire {
    /// Always `1`.
    #[schemars(schema_with = "crate::model::schema_version_schema")]
    schema_version: u32,
    /// Current ordinary observations, independent of the baseline.
    current: MeasuredRun,
    /// Every catalog budget, with ordinary errors and failures first.
    rows: Vec<ComparisonRow>,
    /// Rejected baseline entries, saved provenance and delivery diagnostics.
    diagnostics: Vec<String>,
    /// How each budget was judged, and by which settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    analysis: Option<ComparisonAnalysis>,
}

/// What a measured input writes: [`InputWire`]'s members, its judgement as saved where it
/// still reads as that.
#[derive(Serialize)]
struct InputOut<'a> {
    schema_version: u32,
    current: &'a MeasuredRun,
    baseline: &'a [MeasuredRun],
    #[serde(skip_serializing_if = "Option::is_none")]
    analysis: Option<AnalysisOut<'a>>,
}

/// What a measured comparison writes: [`ReportWire`]'s members, its judgement as saved where
/// it still reads as that.
#[derive(Serialize)]
struct ReportOut<'a> {
    schema_version: u32,
    current: &'a MeasuredRun,
    rows: &'a [ComparisonRow],
    diagnostics: &'a [String],
    analysis: AnalysisOut<'a>,
}

impl Serialize for MeasuredInput {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        InputOut {
            schema_version: self.schema_version,
            current: &self.current,
            baseline: &self.baseline,
            analysis: self
                .analysis
                .as_ref()
                .map(|analysis| Written::of(self.written.as_ref(), analysis)),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for MeasuredInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = InputWire::deserialize(deserializer)?;
        check_version(wire.schema_version, "comparison input")
            .and_then(|()| validate_judged(&wire.current, wire.analysis.as_ref()))
            .map_err(serde::de::Error::custom)?;
        Ok(Self {
            schema_version: wire.schema_version,
            current: wire.current,
            baseline: wire.baseline,
            analysis: wire.analysis,
            written: None,
        })
    }
}

impl JsonSchema for MeasuredInput {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        InputWire::schema_name()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        InputWire::json_schema(generator)
    }
}

impl Serialize for MeasuredComparison {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut current = self.current.clone();
        current.run = self.report.current.clone();
        ReportOut {
            schema_version: self.report.schema_version,
            current: &current,
            rows: &self.report.rows,
            diagnostics: &self.report.diagnostics,
            analysis: Written::of(self.written.as_ref(), &self.analysis),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for MeasuredComparison {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = ReportWire::deserialize(deserializer)?;
        check_version(wire.schema_version, "comparison report")
            .and_then(|()| validate_judged(&wire.current, wire.analysis.as_ref()))
            .map_err(serde::de::Error::custom)?;
        Ok(Self {
            report: ComparisonReport {
                schema_version: wire.schema_version,
                current: wire.current.run.clone(),
                rows: wire.rows,
                diagnostics: wire.diagnostics,
            },
            current: wire.current,
            analysis: wire
                .analysis
                .unwrap_or_else(|| ComparisonAnalysis::new(Analysis::default())),
            written: None,
        })
    }
}

impl JsonSchema for MeasuredComparison {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        ReportWire::schema_name()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        ReportWire::json_schema(generator)
    }
}

impl MeasuredComparison {
    fn judgements(&self) -> comparison::Judgements<'_> {
        comparison::Judgements {
            current: &self.current,
            analysis: &self.analysis,
        }
    }
}

/// `compared` as the Markdown pull request comment today's [`crate::render_markdown`]
/// gives, with what its judgement adds: when the run measured, each row's own time and
/// link, the expected range, move and σ beside every flag, every 20-commit figure labelled
/// with the commits it covers, loosened limits, budgets measured differently, and the
/// regressions after the rows.
#[must_use]
pub fn render_markdown(compared: &MeasuredComparison) -> String {
    comparison::render_judged_markdown(&compared.report, Some(&compared.judgements()))
}

/// `compared` as the plain text today's [`crate::render_text`] gives, with what its
/// judgement adds, as [`render_markdown`] does.
#[must_use]
pub fn render_text(compared: &MeasuredComparison) -> String {
    comparison::render_judged_text(&compared.report, Some(&compared.judgements()))
}

/// Today's input, reading one that carries this release's additions and leaving them out.
pub(crate) fn todays_input<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<ComparisonInput, D::Error> {
    let wire = InputWire::deserialize(deserializer)?;
    Ok(ComparisonInput {
        schema_version: wire.schema_version,
        current: wire.current.run,
        baseline: wire.baseline.into_iter().map(|run| run.run).collect(),
    })
}

/// Today's report, reading one that carries this release's additions and leaving them out.
pub(crate) fn todays_report<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<ComparisonReport, D::Error> {
    let wire = ReportWire::deserialize(deserializer)?;
    Ok(ComparisonReport {
        schema_version: wire.schema_version,
        current: wire.current.run,
        rows: wire.rows,
        diagnostics: wire.diagnostics,
    })
}
