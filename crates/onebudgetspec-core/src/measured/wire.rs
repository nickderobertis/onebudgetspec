//! The one serde shape of each document a measured type writes, and the lenient readers of
//! today's types.
//!
//! A wire struct holds today's members, in today's order and with today's descriptions, then
//! each addition, optional and left out when empty. The measured types write and read
//! through it, so without additions they write the bytes 0.3.0 wrote, and their schema roots
//! are emitted from it. Today's types read through it too and drop the additions, so a
//! document that carries some still loads into them; any other unknown member is refused as
//! before. `tests/schema.rs` holds each wire's schema, less its additions, to today's type's.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use super::{BudgetExtras, Extras, Link, SavedAnalysis};
use crate::comparison::{BudgetRun, ResultNote, UnavailableBudget};
use crate::model::{Budget, Direction, Measure};
use crate::report::{CheckReport, CheckResult, Host, ListReport, ListedBudget, Verdict};

/// The members this release adds to a document; every one is optional.
pub(crate) const ADDITIONS: [&str; 5] = [
    "samples",
    "measured_at",
    "link",
    "commit_related",
    "analysis",
];

/// Mark every property required but the additions: today's members are always written,
/// `null` where they have no value, and an addition only where it was given.
fn required_but_additions(schema: &mut schemars::Schema) {
    let keys: Vec<serde_json::Value> = schema
        .get("properties")
        .and_then(serde_json::Value::as_object)
        .map(|properties| {
            properties
                .keys()
                .filter(|key| !ADDITIONS.contains(&key.as_str()))
                .cloned()
                .map(serde_json::Value::String)
                .collect()
        })
        .unwrap_or_default();
    schema.insert("required".into(), serde_json::Value::Array(keys));
}

// serde's `skip_serializing_if` hands the field over by reference.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_true(value: &bool) -> bool {
    *value
}

fn default_true() -> bool {
    true
}

// llmlint: ignore-block[invalid_states_unrepresentable] These are the frozen wire shapes of today's documents plus their optional additions, the source the contract's schema roots are emitted from; every value in them is validated where the document is read (load.rs, validate_run) exactly as today's types' are.
/// What `check` answers with: one result per selected budget, in measurement order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "CheckReport", title = "check-report")]
pub(crate) struct ReportWire {
    /// Always `1`.
    #[schemars(schema_with = "crate::model::schema_version_schema")]
    pub schema_version: u32,
    /// One result per selected budget.
    pub results: Vec<ResultWire>,
}

/// One budget's measurement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "CheckResult", transform = required_but_additions)]
pub(crate) struct ResultWire {
    /// The budget's id.
    pub id: String,
    /// The budgets file's path, as discovered or given.
    pub file: String,
    /// The budget's labels, empty when it has none.
    pub labels: Vec<String>,
    /// The budget's unit.
    pub unit: String,
    /// The budget's direction.
    pub direction: Direction,
    /// The budget's threshold.
    pub threshold: f64,
    /// `within`, `over` or `error`.
    pub verdict: Verdict,
    /// The measured value; null on an error.
    pub actual: Option<f64>,
    /// `threshold - actual` under `max`, `actual - threshold` under `min`; negative when
    /// over, null on an error.
    pub headroom: Option<f64>,
    /// `headroom / threshold * 100`; null on an error or when the threshold is 0.
    pub headroom_percent: Option<f64>,
    /// The `detail` a `reported` command wrote; null when it wrote none.
    pub detail: Option<String>,
    /// Why the measurement failed; null unless `verdict` is `error`.
    pub error: Option<String>,
    /// When the measurement started (RFC 3339).
    pub started_at: DateTime<Utc>,
    /// When the measurement ended (RFC 3339), never before `started_at`.
    pub ended_at: DateTime<Utc>,
    /// The host conditions recorded beside this result.
    pub host: Host,
    /// Every sample the measurement took, in the order it gave them; absent when it gave
    /// none. `actual` stays the one figure judged, whatever the samples say.
    #[serde(
        default,
        deserialize_with = "null_is_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub samples: Vec<f64>,
    /// When the figure was really taken (RFC 3339), as the measurement stated it; absent
    /// when it stated none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_at: Option<DateTime<Utc>>,
    /// A link of this measurement's own, which wins over the budget's; absent when it gave
    /// none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<Link>,
}

/// What `list` answers with: the selected budgets, in file order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "ListReport", title = "list-report")]
pub(crate) struct ListWire {
    /// Always `1`.
    #[schemars(schema_with = "crate::model::schema_version_schema")]
    pub schema_version: u32,
    /// The selected budgets.
    pub budgets: Vec<ListedWire>,
}

/// One budget as `list` reports it: every field the file gives, plus the file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "ListedBudget", transform = required_but_additions)]
pub(crate) struct ListedWire {
    /// The budget's id.
    pub id: String,
    /// The budgets file's path, as discovered or given.
    pub file: String,
    /// The budget's description; null when it has none.
    pub description: Option<String>,
    /// The budget's labels, empty when it has none.
    pub labels: Vec<String>,
    /// How the value is measured.
    pub measure: Measure,
    /// The argv that measures it.
    pub command: Vec<String>,
    /// The budget's unit.
    pub unit: String,
    /// The budget's direction.
    pub direction: Direction,
    /// The budget's threshold.
    pub threshold: f64,
    /// The budget's timeout; null when it has none.
    pub timeout_seconds: Option<u64>,
    /// `false` for a figure commits do not cause, such as free cache space; absent when
    /// true, the default.
    #[serde(
        default = "default_true",
        deserialize_with = "null_is_true",
        skip_serializing_if = "is_true"
    )]
    pub commit_related: bool,
    /// The budget's own link, such as a dashboard; absent when it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<Link>,
}

/// One `budgets.yaml` file.
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "BudgetsFile", title = "budgets-file")]
pub(crate) struct BudgetsFileWire {
    /// Always `1`.
    #[schemars(schema_with = "crate::model::schema_version_schema")]
    pub schema_version: u32,
    /// Host conditions recorded beside every result measured from this file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conditions: Vec<crate::model::Condition>,
    /// The budgets this file registers, measured in this order.
    pub budgets: Vec<BudgetWire>,
}

/// A link as a budgets file states it, held to [`Link`]'s rules by `load`, which names the
/// budget in the refusal.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StatedLink {
    pub url: String,
    pub label: String,
}

/// One budget: a command that measures a value, and the threshold it must stay within.
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Budget")]
pub(crate) struct BudgetWire {
    /// Unique in the file, and across every file one discovery finds.
    #[schemars(pattern(crate::model::ID_PATTERN))]
    pub id: String,
    /// Free text: what is measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Free tags a consumer selects on; the library attaches no meaning to them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(inner(pattern(crate::model::LABEL_PATTERN)), extend("uniqueItems" = true))]
    pub labels: Vec<String>,
    /// How the value is measured.
    pub measure: Measure,
    /// The argv to run, once, from the directory holding the file, with no shell.
    #[schemars(length(min = 1))]
    pub command: Vec<String>,
    /// A free label echoed in results. An `elapsed` budget's unit is `seconds`.
    #[schemars(pattern(crate::model::UNIT_PATTERN))]
    pub unit: String,
    /// Which side of the threshold is within.
    pub direction: Direction,
    /// A finite, non-negative number in `unit`.
    #[schemars(range(min = 0))]
    pub threshold: f64,
    /// Past this many seconds the measurement is an error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1))]
    pub timeout_seconds: Option<u64>,
    /// `false` for a figure commits do not cause, such as free cache space; `true` when
    /// omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_related: Option<bool>,
    /// A link of the budget's own, such as a dashboard or a report: an http or https `url`
    /// and a `label`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<Link>")]
    pub link: Option<StatedLink>,
}

/// The saved `BudgetRun` wire contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "BudgetRun")]
pub(crate) struct RunWire {
    /// Always `1`.
    #[schemars(schema_with = "crate::model::schema_version_schema")]
    pub schema_version: u32,
    /// Repository identity recorded by the producer.
    pub repository: String,
    /// Commit measured by this run; never substituted with another head.
    pub head_sha: String,
    /// Base branch reference used to select the history.
    pub base_ref: String,
    /// Host workflow run identity.
    pub run_id: String,
    /// Host run holding the complete summary and artifacts; links may expire.
    pub run_url: String,
    /// Positive host attempt number; the latest completed attempt wins.
    #[schemars(range(min = 1))]
    pub attempt: u32,
    /// Completion timestamp in RFC 3339.
    #[schemars(with = "chrono::DateTime<chrono::Utc>")]
    pub completed_at: String,
    /// Every discovered production budget, including unavailable measurements.
    pub catalog: Vec<ListedWire>,
    /// Unmodified ordinary check results from completed measurements.
    pub results: ReportWire,
    /// Explicit missing-data reasons; no values are inferred.
    pub unavailable: Vec<UnavailableBudget>,
    /// Saved generic selection: matching catalog labels render as report-only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enforcement_exclude_labels: Vec<String>,
    /// One short note per catalog row, shown at the end of that row's report status.
    #[serde(
        default,
        deserialize_with = "null_is_empty",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub result_notes: Vec<ResultNote>,
    /// The `analysis` settings the project file stated when this run measured; absent when
    /// it stated none. A flag, a variable and the user file are never saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analysis: Option<SavedAnalysis>,
}

// llmlint: ignore-end[invalid_states_unrepresentable]

/// The generated Python model dumps an absent optional list as `null`, so a run that SDK
/// loaded and saved again reads as one with no notes rather than as a refused document.
fn null_is_empty<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<ResultNote>, D::Error> {
    null_is_default(deserializer)
}

/// An addition the generated Python model dumps as `null` when absent reads as absent.
fn null_is_default<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// `commit_related` dumped as `null` by the generated Python model is the default, true.
fn null_is_true<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or(true))
}

impl ResultWire {
    pub(crate) fn new(result: &CheckResult, extras: Option<&Extras>) -> Self {
        let CheckResult {
            id,
            file,
            labels,
            unit,
            direction,
            threshold,
            verdict,
            actual,
            headroom,
            headroom_percent,
            detail,
            error,
            started_at,
            ended_at,
            host,
        } = result.clone();
        let extras = extras.cloned().unwrap_or_default();
        Self {
            id,
            file,
            labels,
            unit,
            direction,
            threshold,
            verdict,
            actual,
            headroom,
            headroom_percent,
            detail,
            error,
            started_at,
            ended_at,
            host,
            samples: extras.samples,
            measured_at: extras.measured_at,
            link: extras.link,
        }
    }

    pub(crate) fn split(self) -> (CheckResult, Extras) {
        let result = CheckResult {
            id: self.id,
            file: self.file,
            labels: self.labels,
            unit: self.unit,
            direction: self.direction,
            threshold: self.threshold,
            verdict: self.verdict,
            actual: self.actual,
            headroom: self.headroom,
            headroom_percent: self.headroom_percent,
            detail: self.detail,
            error: self.error,
            started_at: self.started_at,
            ended_at: self.ended_at,
            host: self.host,
        };
        let extras = Extras {
            samples: self.samples,
            measured_at: self.measured_at,
            link: self.link,
        };
        (result, extras)
    }
}

impl ListedWire {
    pub(crate) fn new(budget: &ListedBudget, extras: Option<&BudgetExtras>) -> Self {
        let ListedBudget {
            id,
            file,
            description,
            labels,
            measure,
            command,
            unit,
            direction,
            threshold,
            timeout_seconds,
        } = budget.clone();
        let extras = extras.cloned().unwrap_or_default();
        Self {
            id,
            file,
            description,
            labels,
            measure,
            command,
            unit,
            direction,
            threshold,
            timeout_seconds,
            commit_related: extras.commit_related,
            link: extras.link,
        }
    }

    pub(crate) fn split(self) -> (ListedBudget, BudgetExtras) {
        let budget = ListedBudget {
            id: self.id,
            file: self.file,
            description: self.description,
            labels: self.labels,
            measure: self.measure,
            command: self.command,
            unit: self.unit,
            direction: self.direction,
            threshold: self.threshold,
            timeout_seconds: self.timeout_seconds,
        };
        let extras = BudgetExtras {
            commit_related: self.commit_related,
            link: self.link,
        };
        (budget, extras)
    }
}

/// Results keyed by `(file, id)`, the pair that names one result across every file.
pub(crate) type Keyed<T> = BTreeMap<(String, String), T>;

impl ReportWire {
    pub(crate) fn new(report: &CheckReport, extras: &Keyed<Extras>) -> Self {
        Self {
            schema_version: report.schema_version,
            results: report
                .results
                .iter()
                .map(|result| ResultWire::new(result, extras.get(&key(&result.file, &result.id))))
                .collect(),
        }
    }

    pub(crate) fn split(self) -> (CheckReport, Keyed<Extras>) {
        let mut extras = Keyed::new();
        let results = self
            .results
            .into_iter()
            .map(|wire| {
                let (result, given) = wire.split();
                if !given.is_empty() {
                    extras.insert(key(&result.file, &result.id), given);
                }
                result
            })
            .collect();
        let report = CheckReport {
            schema_version: self.schema_version,
            results,
        };
        (report, extras)
    }
}

impl ListWire {
    pub(crate) fn new(list: &ListReport, extras: &Keyed<BudgetExtras>) -> Self {
        Self {
            schema_version: list.schema_version,
            budgets: listed_wires(&list.budgets, extras),
        }
    }

    pub(crate) fn split(self) -> (ListReport, Keyed<BudgetExtras>) {
        let (budgets, extras) = split_listed(self.budgets);
        let list = ListReport {
            schema_version: self.schema_version,
            budgets,
        };
        (list, extras)
    }
}

fn listed_wires(budgets: &[ListedBudget], extras: &Keyed<BudgetExtras>) -> Vec<ListedWire> {
    budgets
        .iter()
        .map(|budget| ListedWire::new(budget, extras.get(&key(&budget.file, &budget.id))))
        .collect()
}

fn split_listed(wires: Vec<ListedWire>) -> (Vec<ListedBudget>, Keyed<BudgetExtras>) {
    let mut extras = Keyed::new();
    let budgets = wires
        .into_iter()
        .map(|wire| {
            let (budget, given) = wire.split();
            if given != BudgetExtras::default() {
                extras.insert(key(&budget.file, &budget.id), given);
            }
            budget
        })
        .collect();
    (budgets, extras)
}

/// What a run splits into: today's run, then what this release adds to it.
pub(crate) struct SplitRun {
    pub run: BudgetRun,
    pub analysis: Option<SavedAnalysis>,
    pub results: Keyed<Extras>,
    pub budgets: Keyed<BudgetExtras>,
}

impl RunWire {
    pub(crate) fn new(
        run: &BudgetRun,
        analysis: Option<&SavedAnalysis>,
        results: &Keyed<Extras>,
        budgets: &Keyed<BudgetExtras>,
    ) -> Self {
        let BudgetRun {
            schema_version,
            repository,
            head_sha,
            base_ref,
            run_id,
            run_url,
            attempt,
            completed_at,
            catalog,
            results: report,
            unavailable,
            enforcement_exclude_labels,
            result_notes,
        } = run.clone();
        Self {
            schema_version,
            repository,
            head_sha,
            base_ref,
            run_id,
            run_url,
            attempt,
            completed_at,
            catalog: listed_wires(&catalog, budgets),
            results: ReportWire::new(&report, results),
            unavailable,
            enforcement_exclude_labels,
            result_notes,
            analysis: analysis.cloned(),
        }
    }

    pub(crate) fn split(self) -> SplitRun {
        let (catalog, budgets) = split_listed(self.catalog);
        let (report, results) = self.results.split();
        let run = BudgetRun {
            schema_version: self.schema_version,
            repository: self.repository,
            head_sha: self.head_sha,
            base_ref: self.base_ref,
            run_id: self.run_id,
            run_url: self.run_url,
            attempt: self.attempt,
            completed_at: self.completed_at,
            catalog,
            results: report,
            unavailable: self.unavailable,
            enforcement_exclude_labels: self.enforcement_exclude_labels,
            result_notes: self.result_notes,
        };
        SplitRun {
            run,
            analysis: self.analysis,
            results,
            budgets,
        }
    }
}

impl BudgetWire {
    /// Today's budget, and the additions as stated, before `load` validates them.
    pub(crate) fn split(self) -> (Budget, Option<bool>, Option<StatedLink>) {
        let budget = Budget {
            id: self.id,
            description: self.description,
            labels: self.labels,
            measure: self.measure,
            command: self.command,
            unit: self.unit,
            direction: self.direction,
            threshold: self.threshold,
            timeout_seconds: self.timeout_seconds,
        };
        (budget, self.commit_related, self.link)
    }
}

pub(crate) fn key(file: &str, id: &str) -> (String, String) {
    (file.to_owned(), id.to_owned())
}

impl<'de> Deserialize<'de> for CheckResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ResultWire::deserialize(deserializer).map(|wire| wire.split().0)
    }
}

impl<'de> Deserialize<'de> for ListedBudget {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ListedWire::deserialize(deserializer).map(|wire| wire.split().0)
    }
}

impl<'de> Deserialize<'de> for Budget {
    /// Today's budget, leaving its additions out; a link is still held to `Link::new`, so a
    /// budget read directly refuses the address `load` would.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (budget, _, link) = BudgetWire::deserialize(deserializer)?.split();
        if let Some(StatedLink { url, label }) = link {
            Link::new(url, label).map_err(|error| {
                serde::de::Error::custom(format!("budget \"{}\": link: {error}", budget.id))
            })?;
        }
        Ok(budget)
    }
}

impl<'de> Deserialize<'de> for BudgetRun {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        RunWire::deserialize(deserializer).map(|wire| wire.split().run)
    }
}
