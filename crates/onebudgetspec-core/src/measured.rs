//! What a result, a budget and a run carry beyond today's types, and a figure measured
//! elsewhere.
//!
//! Each measured type holds today's type whole, beside what this release adds to it: a
//! result's [`Extras`] (its samples, when its figure was really taken, its own link) and a
//! budget's [`BudgetExtras`] (whether commits cause it, its link). They write today's
//! members where today's types write them and an addition only where one was given, so
//! without additions the JSON is byte for byte what 0.3.0 wrote; today's types read that
//! document too, leaving the additions out.
//!
//! ```no_run
//! use std::path::PathBuf;
//!
//! use onebudgetspec_core::measured::Figure;
//! use onebudgetspec_core::load;
//!
//! let budgets = load(&[PathBuf::from("budgets.yaml")], false)?;
//! let mut figure = Figure::new("lighthouse-score", 91.0);
//! figure.extras.samples = vec![90.0, 93.0, 91.0];
//! let report = budgets.all().record_measured(&[figure])?;
//! report.save("results/check.json".as_ref())?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod comparison;
mod wire;

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::Path;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::comparison::BudgetRun;
use crate::config;
use crate::error::Error;
use crate::host;
use crate::measure::{CapturedOutput, CommandOutput, Measuring, judge};
use crate::model::SCHEMA_VERSION;
use crate::report::{CheckReport, CheckResult, Host, ListReport};
use crate::select::{Selected, SelectedBudgets};

pub use crate::history::RemovedBudget;
pub use comparison::{
    ComparisonAnalysis, JudgedBudget, MeasuredComparison, MeasuredInput, REGRESSIONS_NOT_SAVED,
    compare, compare_json, read_input, render_markdown, render_text, result_name,
};
pub(crate) use comparison::{todays_input, todays_report};
pub(crate) use wire::{BudgetsFileWire, ListedWire, StatedLink};
use wire::{Keyed, ListWire, ReportWire, RunWire, key};

/// The longest link address, in characters.
pub const LINK_URL_MAX_CHARS: usize = 2048;
/// The longest link label, in characters.
pub const LINK_LABEL_MAX_CHARS: usize = 40;
/// [`Link::new`]'s address rules as the schema states them: http or https, a host, and no
/// whitespace or control character.
const URL_PATTERN: &str = concat!(
    r"^[Hh][Tt][Tt][Pp][Ss]?://",
    // User information, ending at its one `@`.
    r"(?:[^/?#@\s\u0000-\u001F\u007F-\u009F]*@)?",
    // A bracketed host, or one without brackets or a colon, then an optional port.
    r"(?:\[[^\[\]/?#@\s\u0000-\u001F\u007F-\u009F]+\]|[^\[\]/?#@:\s\u0000-\u001F\u007F-\u009F]+)",
    r"(?::[0-9]*)?",
    // The path, query or fragment.
    r"(?:[/?#][^\s\u0000-\u001F\u007F-\u009F]*)?$",
);
/// [`Link::new`]'s label rules as the schema states them: not blank, no control character.
const LABEL_PATTERN: &str = r"^[^\u0000-\u001F\u007F-\u009F]*[^\s\u0000-\u001F\u007F-\u009F][^\u0000-\u001F\u007F-\u009F]*$";

/// Something a result or a budget opens other than its commit and time, such as a dashboard
/// or a report: an http or https address and a short label.
///
/// It is valid by construction: [`Link::new`] and reading one from JSON both refuse an
/// address that is not http or https, or either part that is too long.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct Link {
    url: String,
    label: String,
}

/// Why a [`Link`] was refused.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkError {
    /// What is wrong, naming the address and its scheme where it has one.
    pub reason: String,
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for LinkError {}

/// Why the authority opening `rest`, what follows a link's `://`, is malformed: it ends at
/// the first `/`, `?` or `#`, holds at most one `@` ending its user information, then a
/// host, bracketed or not, and an optional `:` and port of digits.
fn authority_problem(rest: &str) -> Option<&'static str> {
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_and_port = match authority.split_once('@') {
        Some((_, after)) if after.contains('@') => {
            return Some("holds more than one @ before its path");
        }
        Some((_, after)) => after,
        None => authority,
    };
    let (host, port) = if let Some(literal) = host_and_port.strip_prefix('[') {
        let Some((address, after)) = literal.split_once(']') else {
            return Some("opens a bracketed host it never closes");
        };
        (address, after)
    } else {
        let end = host_and_port.find(':').unwrap_or(host_and_port.len());
        host_and_port.split_at(end)
    };
    if host.is_empty() {
        return Some("names no host");
    }
    if host.contains(['[', ']']) {
        return Some("holds a bracket outside a bracketed host");
    }
    match port.strip_prefix(':') {
        None if port.is_empty() => None,
        Some(digits) if digits.chars().all(|c| c.is_ascii_digit()) => None,
        _ => Some("has a port that is not a number"),
    }
}

impl Link {
    /// A link to `url`, shown as `label`.
    ///
    /// # Errors
    ///
    /// [`LinkError`] when `url` is not an http or https address with a host, is longer than
    /// [`LINK_URL_MAX_CHARS`] or holds whitespace or a control character, or when `label`
    /// is empty, longer than [`LINK_LABEL_MAX_CHARS`] or holds a control character.
    pub fn new(url: impl Into<String>, label: impl Into<String>) -> Result<Self, LinkError> {
        let (url, label) = (url.into(), label.into());
        let refuse = |reason: String| Err(LinkError { reason });
        let Some((scheme, rest)) = url.split_once("://") else {
            return refuse(format!(
                "the link \"{url}\" has no scheme; a link must be an http or https address"
            ));
        };
        if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
            return refuse(format!(
                "the link \"{url}\" has the scheme {scheme}; a link must be http or https"
            ));
        }
        if let Some(reason) = authority_problem(rest) {
            return refuse(format!("the link \"{url}\" {reason}"));
        }
        if url.chars().count() > LINK_URL_MAX_CHARS {
            return refuse(format!(
                "the link address is longer than {LINK_URL_MAX_CHARS} characters"
            ));
        }
        if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return refuse(format!(
                "the link \"{url}\" holds whitespace or a control character"
            ));
        }
        if label.trim().is_empty() {
            return refuse(format!("the link \"{url}\" has an empty label"));
        }
        if label.chars().count() > LINK_LABEL_MAX_CHARS {
            return refuse(format!(
                "the link label \"{label}\" is longer than {LINK_LABEL_MAX_CHARS} characters"
            ));
        }
        if label.chars().any(char::is_control) {
            return refuse(format!(
                "the link label \"{label}\" holds a control character"
            ));
        }
        Ok(Self { url, label })
    }

    /// The http or https address.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// What the link is shown as.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }
}

impl<'de> Deserialize<'de> for Link {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let StatedLink { url, label } = StatedLink::deserialize(deserializer)?;
        Self::new(url, label).map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for Link {
    fn schema_name() -> Cow<'static, str> {
        "Link".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "Something to open other than the commit and time, such as a dashboard: an http or https `url` and a short `label`.",
            "type": "object",
            "properties": {
                "url": {
                    "description": "An http or https address, at most 2,048 characters.",
                    "type": "string",
                    "pattern": URL_PATTERN,
                    "maxLength": LINK_URL_MAX_CHARS,
                },
                "label": {
                    "description": "What the link is shown as, at most 40 characters.",
                    "type": "string",
                    "pattern": LABEL_PATTERN,
                    "maxLength": LINK_LABEL_MAX_CHARS,
                },
            },
            "required": ["url", "label"],
            "additionalProperties": false,
        })
    }
}

/// What one result carries beyond [`CheckResult`]. [`Default`] carries none of it.
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Extras {
    /// Every sample the measurement took, in its order. The result's `actual` stays the
    /// one figure judged, whatever these say.
    pub samples: Vec<f64>,
    /// When the figure was really taken, which a command reading recorded telemetry states
    /// because its own start and end say only when it read the record.
    pub measured_at: Option<DateTime<Utc>>,
    /// A link of this measurement's own, which wins over its budget's.
    pub link: Option<Link>,
}

impl Extras {
    /// Whether it carries nothing, so its result is written as today's.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty() && self.measured_at.is_none() && self.link.is_none()
    }

    /// The smallest and largest sample: a measurement's sample range. It says nothing about
    /// how the samples are distributed. `None` without samples.
    #[must_use]
    pub fn sample_range(&self) -> Option<(f64, f64)> {
        let mut samples = self.samples.iter().copied();
        let first = samples.next()?;
        Some(samples.fold((first, first), |(low, high), sample| {
            (low.min(sample), high.max(sample))
        }))
    }
}

/// What one budget carries beyond its declaration: whether commits cause its figure, and a
/// link of its own. [`Default`] is commit related, with no link.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetExtras {
    // llmlint: ignore[invalid_states_unrepresentable] the contract states this member as a boolean `commit_related`, default true, and the budgets file and saved documents spell it that way; both values are valid states.
    /// `false` for a figure commits do not cause, such as free cache space.
    pub commit_related: bool,
    /// The budget's own link, such as a dashboard.
    pub link: Option<Link>,
}

impl Default for BudgetExtras {
    fn default() -> Self {
        Self {
            commit_related: true,
            link: None,
        }
    }
}

/// The `analysis` settings a project file states, saved with a run: only the keys it
/// states, each `None` where it states none. A saved run is read back only with every
/// stated value in the range the configuration accepts.
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SavedAnalysis {
    /// The smallest shift, in multiples of noise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("exclusiveMinimum" = 0))]
    pub min_noise_ratio: Option<f64>,
    /// The confidence of the expected range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("exclusiveMinimum" = 0, "exclusiveMaximum" = 1))]
    pub confidence: Option<f64>,
    /// Distinct measurements before a budget has a baseline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 2))]
    pub min_measurements: Option<u32>,
    /// Distinct measurements on the new side of a shift.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 2))]
    pub min_measurements_after: Option<u32>,
    /// The least noise, as a percentage of the mean.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("exclusiveMinimum" = 0))]
    pub noise_floor_percent: Option<f64>,
}

/// A saved `analysis` as written, before its values are held to their ranges.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedAnalysisDocument {
    #[serde(default)]
    min_noise_ratio: Option<f64>,
    #[serde(default)]
    confidence: Option<f64>,
    #[serde(default)]
    min_measurements: Option<u32>,
    #[serde(default)]
    min_measurements_after: Option<u32>,
    #[serde(default)]
    noise_floor_percent: Option<f64>,
}

impl<'de> Deserialize<'de> for SavedAnalysis {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let document = SavedAnalysisDocument::deserialize(deserializer)?;
        let saved = Self {
            min_noise_ratio: document.min_noise_ratio,
            confidence: document.confidence,
            min_measurements: document.min_measurements,
            min_measurements_after: document.min_measurements_after,
            noise_floor_percent: document.noise_floor_percent,
        };
        match saved.range_problem() {
            Some(problem) => Err(serde::de::Error::custom(problem)),
            None => Ok(saved),
        }
    }
}

impl SavedAnalysis {
    /// The first value it states outside its range, as `analysis.<key> <why>`.
    pub(crate) fn range_problem(&self) -> Option<String> {
        let numbers = [
            ("min_noise_ratio", self.min_noise_ratio),
            ("confidence", self.confidence),
            ("min_measurements", self.min_measurements.map(f64::from)),
            (
                "min_measurements_after",
                self.min_measurements_after.map(f64::from),
            ),
            ("noise_floor_percent", self.noise_floor_percent),
        ];
        numbers.into_iter().find_map(|(key, value)| {
            value
                .and_then(|value| config::analysis_range_problem(key, value))
                .map(|reason| format!("analysis.{key} {reason}"))
        })
    }

    /// Whether it states no key.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A check report, and each result's [`Extras`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct MeasuredReport {
    /// Today's report, whole.
    pub report: CheckReport,
    extras: Keyed<Extras>,
}

impl MeasuredReport {
    /// `report`, with no result carrying any extras.
    #[must_use]
    pub fn new(report: CheckReport) -> Self {
        Self {
            report,
            extras: Keyed::new(),
        }
    }

    /// The extras of the result for budget `id` of `file`, when it carries any.
    #[must_use]
    pub fn extras(&self, file: &str, id: &str) -> Option<&Extras> {
        self.extras.get(&key(file, id))
    }

    /// Give the result for budget `id` of `file` these extras; empty ones remove any it had.
    pub fn set_extras(&mut self, file: &str, id: &str, extras: Extras) {
        set(&mut self.extras, file, id, extras, Extras::is_empty);
    }

    /// The exit status the report earns, as [`CheckReport::exit_code`].
    #[must_use]
    pub fn exit_code(&self) -> i32 {
        self.report.exit_code()
    }

    /// Write this report to `path` as the JSON document `check --output json` prints, as
    /// [`CheckReport::save`] does: parent directories created, the write atomic.
    ///
    /// # Errors
    /// Returns why a directory or the file could not be written; `path` is then unchanged.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        crate::report::save_json(self, path)
    }
}

impl Serialize for MeasuredReport {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        ReportWire::new(&self.report, &self.extras).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for MeasuredReport {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (report, extras) = ReportWire::deserialize(deserializer)?.split();
        Ok(Self { report, extras })
    }
}

impl JsonSchema for MeasuredReport {
    fn schema_name() -> Cow<'static, str> {
        ReportWire::schema_name()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        ReportWire::json_schema(generator)
    }
}

/// A list report, and each budget's [`BudgetExtras`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct MeasuredList {
    /// Today's list, whole.
    pub list: ListReport,
    budgets: Keyed<BudgetExtras>,
}

impl MeasuredList {
    /// `list`, with every budget's extras the default.
    #[must_use]
    pub fn new(list: ListReport) -> Self {
        Self {
            list,
            budgets: Keyed::new(),
        }
    }

    /// The extras of budget `id` of `file`, when they differ from the default.
    #[must_use]
    pub fn budget_extras(&self, file: &str, id: &str) -> Option<&BudgetExtras> {
        self.budgets.get(&key(file, id))
    }

    /// Give budget `id` of `file` these extras; the default removes any it had.
    pub fn set_budget_extras(&mut self, file: &str, id: &str, extras: BudgetExtras) {
        set(&mut self.budgets, file, id, extras, is_default_budget);
    }
}

impl Serialize for MeasuredList {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        ListWire::new(&self.list, &self.budgets).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for MeasuredList {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (list, budgets) = ListWire::deserialize(deserializer)?.split();
        Ok(Self { list, budgets })
    }
}

impl JsonSchema for MeasuredList {
    fn schema_name() -> Cow<'static, str> {
        ListWire::schema_name()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        ListWire::json_schema(generator)
    }
}

/// A saved run, each result's [`Extras`], each catalog budget's [`BudgetExtras`], and the
/// `analysis` settings its project file stated.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct MeasuredRun {
    /// Today's run, whole.
    pub run: BudgetRun,
    /// What the project file's `analysis` stated when the run measured; `None` when it
    /// stated none.
    pub analysis: Option<SavedAnalysis>,
    results: Keyed<Extras>,
    budgets: Keyed<BudgetExtras>,
}

impl MeasuredRun {
    /// `run`, carrying no additions.
    #[must_use]
    pub fn new(run: BudgetRun) -> Self {
        Self {
            run,
            analysis: None,
            results: Keyed::new(),
            budgets: Keyed::new(),
        }
    }

    /// A run of `report`'s results whose catalog is `list`'s budgets, keeping both their
    /// extras; the rest of `run` is kept as given.
    #[must_use]
    pub fn from_parts(mut run: BudgetRun, report: MeasuredReport, list: MeasuredList) -> Self {
        run.results = report.report;
        run.catalog = list.list.budgets;
        Self {
            run,
            analysis: None,
            results: report.extras,
            budgets: list.budgets,
        }
    }

    /// The extras of the result for budget `id` of `file`, when it carries any.
    #[must_use]
    pub fn extras(&self, file: &str, id: &str) -> Option<&Extras> {
        self.results.get(&key(file, id))
    }

    /// Give the result for budget `id` of `file` these extras; empty ones remove any it had.
    pub fn set_extras(&mut self, file: &str, id: &str, extras: Extras) {
        set(&mut self.results, file, id, extras, Extras::is_empty);
    }

    /// The extras of catalog budget `id` of `file`, when they differ from the default.
    #[must_use]
    pub fn budget_extras(&self, file: &str, id: &str) -> Option<&BudgetExtras> {
        self.budgets.get(&key(file, id))
    }

    /// Give catalog budget `id` of `file` these extras; the default removes any it had.
    pub fn set_budget_extras(&mut self, file: &str, id: &str, extras: BudgetExtras) {
        set(&mut self.budgets, file, id, extras, is_default_budget);
    }

    /// The link budget `id` of `file` opens: its result's own when it gave one, else its
    /// budget's, else none.
    #[must_use]
    pub fn link(&self, file: &str, id: &str) -> Option<&Link> {
        self.extras(file, id)
            .and_then(|extras| extras.link.as_ref())
            .or_else(|| {
                self.budget_extras(file, id)
                    .and_then(|extras| extras.link.as_ref())
            })
    }
}

impl Serialize for MeasuredRun {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let analysis = self
            .analysis
            .as_ref()
            .filter(|analysis| !analysis.is_empty());
        RunWire::new(&self.run, analysis, &self.results, &self.budgets).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for MeasuredRun {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let split = RunWire::deserialize(deserializer)?.split();
        Ok(Self {
            run: split.run,
            analysis: split.analysis,
            results: split.results,
            budgets: split.budgets,
        })
    }
}

impl JsonSchema for MeasuredRun {
    fn schema_name() -> Cow<'static, str> {
        RunWire::schema_name()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        RunWire::json_schema(generator)
    }
}

fn is_default_budget(extras: &BudgetExtras) -> bool {
    *extras == BudgetExtras::default()
}

fn set<T>(map: &mut Keyed<T>, file: &str, id: &str, value: T, empty: fn(&T) -> bool) {
    if empty(&value) {
        map.remove(&key(file, id));
    } else {
        map.insert(key(file, id), value);
    }
}

/// A check's [`MeasuredReport`], and what it kept of each budget's command output, in
/// result order.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct MeasuredChecked {
    /// The report, with each result's extras.
    pub report: MeasuredReport,
    /// One entry per result, in the same order, as [`crate::Checked::output`].
    pub output: Vec<CapturedOutput>,
}

/// A figure measured elsewhere, to record as a budget's result.
// llmlint: ignore-block[invalid_states_unrepresentable] `Figure { id: String, value: f64, detail, extras }` is the shape this release's contract states for `record_measured`, and a budget's id is a plain `String` throughout today's frozen types. An id is checked where it counts: `record_measured` refuses one no selected budget has, naming the figure.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct Figure {
    /// The id of the budget it is a result of.
    pub id: String,
    /// The one figure judged against the budget's threshold.
    pub value: f64,
    /// Free text kept as the result's `detail`.
    pub detail: Option<String>,
    /// Its samples, when it was taken, and a link of its own.
    pub extras: Extras,
}
// llmlint: ignore-end[invalid_states_unrepresentable]

impl Figure {
    /// A figure of `value` for budget `id`, with no detail or extras.
    #[must_use]
    pub fn new(id: impl Into<String>, value: f64) -> Self {
        Self {
            id: id.into(),
            value,
            detail: None,
            extras: Extras::default(),
        }
    }
}

/// Why a figure was refused; nothing is recorded when any is.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordError {
    /// The figure's position among those given, from 0.
    pub index: usize,
    /// The figure's id, as given.
    pub id: String,
    /// What is wrong with it.
    pub reason: String,
}

impl fmt::Display for RecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "figures[{}] (\"{}\"): {}\nnext: fix that figure, then re-run; nothing was recorded",
            self.index, self.id, self.reason
        )
    }
}

impl std::error::Error for RecordError {}

impl SelectedBudgets<'_> {
    /// [`Self::check_with`], keeping each result's [`Extras`]: the samples, time and link a
    /// `reported` command wrote beside its value.
    #[must_use]
    pub fn check_measured(&self, output: CommandOutput) -> MeasuredChecked {
        let (checked, extras) =
            self.check_in_measured(None, &BTreeMap::new(), output, Measuring::Plain);
        let mut report = MeasuredReport::new(checked.report);
        for (result, extras) in report.report.results.clone().iter().zip(extras) {
            report.set_extras(&result.file, &result.id, extras);
        }
        MeasuredChecked {
            report,
            output: checked.output,
        }
    }

    /// [`Self::list_report`], keeping each budget's [`BudgetExtras`]. Runs no command.
    #[must_use]
    pub fn list_measured(&self) -> MeasuredList {
        let mut list = MeasuredList::new(self.list_report());
        for (Selected { file, budget }, extras) in self.entries.iter().zip(&self.extras) {
            list.set_budget_extras(&file.display, &budget.id, (*extras).clone());
        }
        list
    }

    /// Turn figures measured elsewhere into the ordinary check report, starting no command:
    /// each is judged against its budget with [`judge`], in the selection's order.
    ///
    /// A result's `started_at` and `ended_at` are when it was recorded, and its host is
    /// this one's, with no conditions, since none is run.
    ///
    /// # Errors
    ///
    /// [`RecordError`] naming the first figure for no selected budget, a budget already
    /// given a figure, a value or a sample that is not finite; nothing is recorded then.
    pub fn record_measured(&self, figures: &[Figure]) -> Result<MeasuredReport, RecordError> {
        let mut given: BTreeMap<&str, &Figure> = BTreeMap::new();
        for (index, figure) in figures.iter().enumerate() {
            let refuse = |reason: String| RecordError {
                index,
                id: figure.id.clone(),
                reason,
            };
            if !self
                .entries
                .iter()
                .any(|selected| selected.budget.id == figure.id)
            {
                return Err(refuse("no selected budget has this id".into()));
            }
            if given.insert(&figure.id, figure).is_some() {
                return Err(refuse(
                    "an earlier figure is already for this budget".into(),
                ));
            }
            if !figure.value.is_finite() {
                return Err(refuse(format!(
                    "its value {} is not a finite number",
                    figure.value
                )));
            }
            if let Some((position, sample)) = figure
                .extras
                .samples
                .iter()
                .enumerate()
                .find(|(_, sample)| !sample.is_finite())
            {
                return Err(refuse(format!(
                    "its samples[{position}] {sample} is not a finite number"
                )));
            }
        }
        let recorded_at = Utc::now();
        let sample = host::sample();
        let mut report = MeasuredReport::new(CheckReport {
            schema_version: SCHEMA_VERSION,
            results: Vec::new(),
        });
        for Selected { file, budget } in &self.entries {
            let Some(figure) = given.get(budget.id.as_str()) else {
                continue;
            };
            let (verdict, headroom, headroom_percent) =
                judge(budget.direction, budget.threshold, figure.value);
            report.report.results.push(CheckResult {
                id: budget.id.clone(),
                file: file.display.clone(),
                labels: budget.labels.clone(),
                unit: budget.unit.clone(),
                direction: budget.direction,
                threshold: budget.threshold,
                verdict,
                actual: Some(figure.value),
                headroom: Some(headroom),
                headroom_percent,
                detail: figure.detail.clone(),
                error: None,
                started_at: recorded_at,
                ended_at: recorded_at,
                host: Host {
                    load1: sample.load1,
                    cpus: sample.cpus,
                    mem_available_mib: sample.mem_available_mib,
                    conditions: BTreeMap::new(),
                },
            });
            report.set_extras(&file.display, &budget.id, figure.extras.clone());
        }
        Ok(report)
    }
}

/// The figures document `record --figures` reads: `{"figures": [{"id", "value", ...}]}`.
// llmlint: ignore-block[invalid_states_unrepresentable] the serde shape of an untrusted document and the source of its schema root; `read_figures` holds every member to its rules and names the figure in each refusal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "figures")]
pub struct FiguresDocument {
    /// The figures, one per budget at most.
    pub figures: Vec<FigureDocument>,
}

/// One figure measured elsewhere.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FigureDocument {
    /// The id of the budget it is a result of.
    pub id: String,
    /// The one figure judged against the budget's threshold.
    pub value: f64,
    /// Every sample taken, in order; `value` stays the figure judged. `null` reads as none,
    /// as `read_figures` reads it.
    #[serde(
        default,
        deserialize_with = "null_as_no_samples",
        skip_serializing_if = "Vec::is_empty"
    )]
    #[schemars(with = "Option<Vec<f64>>")]
    pub samples: Vec<f64>,
    /// When the figure was really taken (RFC 3339).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_at: Option<DateTime<Utc>>,
    /// A link of this measurement's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<Link>,
    /// Free text kept as the result's `detail`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}
// llmlint: ignore-end[invalid_states_unrepresentable]

/// A figure's `samples`, `null` read as none, as its schema and `read_figures` read it.
fn null_as_no_samples<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<f64>, D::Error> {
    Ok(Option::<Vec<f64>>::deserialize(deserializer)?.unwrap_or_default())
}

/// Read a figures document, naming the figure in any refusal.
///
/// # Errors
///
/// [`Error::Invalid`] when the text is not a JSON object holding only `figures`, an array
/// of objects, or when a figure lacks a string `id` or a finite `value`, holds a sample that
/// is not a finite number, a `measured_at` that is not RFC 3339, a malformed or non-http(s)
/// `link`, a `detail` that is not a string, or an unknown member.
pub fn read_figures(text: &[u8]) -> Result<Vec<Figure>, Error> {
    let invalid = |problem: String| Error::Invalid {
        problems: vec![format!("figures: {problem}")],
    };
    let document: Value = serde_json::from_slice(text)
        .map_err(|error| invalid(format!("not valid JSON ({error})")))?;
    let Value::Object(mut fields) = document else {
        return Err(invalid(format!(
            "{} rather than a JSON object",
            kind(&document)
        )));
    };
    if let Some(unknown) = fields.keys().find(|key| *key != "figures") {
        return Err(invalid(format!(
            "an unknown key \"{unknown}\"; the document holds only figures"
        )));
    }
    let Some(Value::Array(items)) = fields.remove("figures") else {
        return Err(invalid("no \"figures\" array".into()));
    };
    items
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
            let named = |reason: String, id: &str| Error::Invalid {
                problems: vec![format!("figures[{index}] (\"{id}\"): {reason}")],
            };
            let Value::Object(fields) = item else {
                return Err(named(format!("{} rather than an object", kind(&item)), ""));
            };
            let id = match fields.get("id") {
                Some(Value::String(id)) => id.clone(),
                Some(other) => {
                    return Err(named(
                        format!("its \"id\" is {} rather than a string", kind(other)),
                        "",
                    ));
                }
                None => return Err(named("it has no \"id\"".into(), "")),
            };
            let read = read_measurement(&fields, "figure", &["id"])
                .map_err(|reason| named(reason, &id))?;
            Ok(Figure {
                id,
                value: read.value,
                detail: read.detail,
                extras: read.extras,
            })
        })
        .collect()
}

/// What a measurement's JSON object states: a `reported` result file's, or a figure's.
pub(crate) struct ReadMeasurement {
    pub value: f64,
    pub detail: Option<String>,
    pub extras: Extras,
}

/// Read `value`, `detail`, `samples`, `measured_at` and `link` from `fields`, refusing any
/// member but those and `others`. `what` names the object in a reason.
pub(crate) fn read_measurement(
    fields: &Map<String, Value>,
    what: &str,
    others: &[&str],
) -> Result<ReadMeasurement, String> {
    const MEMBERS: [&str; 5] = ["value", "detail", "samples", "measured_at", "link"];
    if let Some(unknown) = fields
        .keys()
        .find(|key| !MEMBERS.contains(&key.as_str()) && !others.contains(&key.as_str()))
    {
        let mut allowed: Vec<&str> = MEMBERS.to_vec();
        allowed.extend(others);
        return Err(format!(
            "the {what} has an unknown key \"{unknown}\"; it may hold only {}",
            allowed.join(", ")
        ));
    }
    let value = match fields.get("value") {
        None => return Err(format!("the {what} has no \"value\"")),
        Some(Value::Number(number)) => number
            .as_f64()
            .filter(|value| value.is_finite())
            .ok_or_else(|| format!("the {what}'s \"value\" {number} is not a finite number"))?,
        Some(other) => {
            return Err(format!(
                "the {what}'s \"value\" is {} rather than a number",
                kind(other)
            ));
        }
    };
    let detail = match fields.get("detail") {
        None | Some(Value::Null) => None,
        Some(Value::String(detail)) => Some(detail.clone()),
        Some(other) => {
            return Err(format!(
                "the {what}'s \"detail\" is {} rather than a string",
                kind(other)
            ));
        }
    };
    let samples = match fields.get("samples") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .enumerate()
            .map(|(position, item)| match item {
                Value::Number(number) => {
                    number.as_f64().filter(|x| x.is_finite()).ok_or_else(|| {
                        format!("the {what}'s samples[{position}] {number} is not a finite number")
                    })
                }
                other => Err(format!(
                    "the {what}'s samples[{position}] is {} rather than a number",
                    kind(other)
                )),
            })
            .collect::<Result<_, _>>()?,
        Some(other) => {
            return Err(format!(
                "the {what}'s \"samples\" is {} rather than an array of numbers",
                kind(other)
            ));
        }
    };
    let measured_at = match fields.get("measured_at") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(
            DateTime::parse_from_rfc3339(text)
                .map_err(|error| {
                    format!(
                        "the {what}'s \"measured_at\" \"{text}\" is not an RFC 3339 time ({error})"
                    )
                })?
                .with_timezone(&Utc),
        ),
        Some(other) => {
            return Err(format!(
                "the {what}'s \"measured_at\" is {} rather than an RFC 3339 string",
                kind(other)
            ));
        }
    };
    let link = match fields.get("link") {
        None | Some(Value::Null) => None,
        Some(Value::Object(link)) => {
            Some(read_link(link).map_err(|reason| format!("the {what}'s \"link\": {reason}"))?)
        }
        Some(other) => {
            return Err(format!(
                "the {what}'s \"link\" is {} rather than an object of url and label",
                kind(other)
            ));
        }
    };
    Ok(ReadMeasurement {
        value,
        detail,
        extras: Extras {
            samples,
            measured_at,
            link,
        },
    })
}

fn read_link(fields: &Map<String, Value>) -> Result<Link, String> {
    if let Some(unknown) = fields
        .keys()
        .find(|key| !matches!(key.as_str(), "url" | "label"))
    {
        return Err(format!(
            "an unknown key \"{unknown}\"; a link holds only url and label"
        ));
    }
    let text = |name: &str| match fields.get(name) {
        Some(Value::String(text)) => Ok(text.clone()),
        Some(other) => Err(format!(
            "its \"{name}\" is {} rather than a string",
            kind(other)
        )),
        None => Err(format!("it has no \"{name}\"")),
    };
    Link::new(text("url")?, text("label")?).map_err(|error| error.reason)
}

pub(crate) fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}
