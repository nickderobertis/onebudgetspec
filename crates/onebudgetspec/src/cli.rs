//! The argument grammar.

use std::path::PathBuf;

use clap::builder::TypedValueParser as _;
use clap::{Args, Parser, Subcommand, ValueEnum};

use onebudgetspec_core::history::BudgetState;

/// Register measurable budgets in budgets.yaml files and gate on them.
///
/// Exit status: 0 when every selected budget is within; 1 when at least one is over and
/// none errored; 3 when at least one measurement errored; 2 when the invocation or a
/// budgets file is invalid, with nothing run; 4 when `--when-load-below` waited its limit
/// and the load never fell, with nothing measured.
#[derive(Debug, Parser)]
#[command(name = "onebudgetspec", version, about, long_about)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,

    /// How to print the result.
    #[arg(long, global = true, value_enum, default_value_t = Output::Text)]
    output: Output,

    /// Shorthand for `--output json`.
    #[arg(long, global = true, conflicts_with = "output")]
    json: bool,

    /// Set a setting, as `--set analysis.min_noise_ratio=4` (repeatable). The value is read
    /// as YAML. A flag wins over the environment, the project file and the user file.
    #[arg(long = "set", global = true, value_name = "PATH=VALUE")]
    pub sets: Vec<String>,

    /// Read this one settings file in place of the project file (the nearest
    /// `onebudgetspec.yaml` from the working directory up) and the user file. Defaults to
    /// `ONEBUDGETSPEC_CONFIG` when that is set.
    #[arg(long, global = true, value_name = "FILE")]
    pub config: Option<PathBuf>,
}

impl Cli {
    /// The output format the invocation asked for.
    pub fn output(&self) -> Output {
        if self.json { Output::Json } else { self.output }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Output {
    /// For a person: the verdict first, then what failed, then the rest.
    Text,
    /// One JSON document on stdout, for a program.
    Json,
    /// Markdown: a saved comparison's report, or `check --subjects`'s one section per subject.
    Markdown,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Measure every selected budget once and report each against its limit.
    ///
    /// Text output opens with the verdict, `check failed` or `check passed`, and straight
    /// after it every over and errored budget with its value, its limit with direction and
    /// how far over it is, or its error. One block per result follows, in file order: a
    /// line opening with its verdict (`over`, `within` or `error`), then the budget, its
    /// value, its limit and the distance from it; then its host readings on a line of their
    /// own. With --subjects it opens the same way over every subject, naming each failing
    /// budget's subject, before each subject's own results. An over or errored
    /// result's detail follows indented, cut to 10 lines of 200 characters, with one line
    /// saying how much was left out; `--json` and `--save-results` hold all of it. A within
    /// result prints no detail. Figures print whole when whole, else rounded: thousands
    /// separators from 100, one decimal from 10, two below.
    ///
    /// Measuring commands' stdout and stderr are captured, never printed while measuring:
    /// stderr gets `onebudgetspec: measuring <id> (<n>/<total>)` as each budget starts and
    /// `onebudgetspec: still measuring <id> after <seconds>s` while a long one runs. After
    /// the report, stderr gets the last 20 lines of each over or errored budget's stdout and
    /// stderr, from the last 4000 bytes kept of each, under a line naming the budget and
    /// saying how many earlier bytes were left out. `--stream-output` prints every command's
    /// output live instead. Stdout carries only the report either way.
    Check(CheckArgs),
    /// Check the files' shape and id uniqueness; runs no command.
    Validate(Files),
    /// Report the selected budgets; runs no command.
    List(SelectedFiles),
    /// Print the JSON Schema bundle: the budgets file, every report and document, and
    /// `config show`'s answer.
    Schema,
    /// Turn figures measured elsewhere into the check report, running no command.
    ///
    /// The figures document is `{"figures": [{"id", "value", "samples"?, "measured_at"?,
    /// "link"?, "detail"?}]}` (the `figures` root of `onebudgetspec schema`). Each figure is
    /// judged against the budget with its id, as `check` judges a measured value, and the
    /// report is printed and saved as `check`'s is, in file order. Nothing is recorded when
    /// any figure names no budget, repeats one, or holds a value or sample that is not a
    /// finite number; that exits 2. Otherwise the exit status is `check`'s.
    Record(RecordArgs),
    /// Work with the settings: `config show` prints each one in force and where it came
    /// from.
    #[command(subcommand)]
    Config(ConfigCommand),
    /// Ask about saved history: ranked budgets, a folder tree, one budget's story, the
    /// shifts, one change's result, and an export of them as static files.
    ///
    /// Every question but `refresh` answers from the cache every program of this host
    /// shares and asks nothing remote, except that a repository the cache never held is
    /// fetched once first; `--refresh` looks for newer results before answering. Each
    /// repository is judged by its own settings: the `analysis` its newest saved result
    /// states, never the project file where this runs; `--set` tries another value, and
    /// a flag or variable covers every repository. The window is the last 7 days by
    /// default. Text output leads with the result; it writes each change as its amount and
    /// relative change, as `+46 ms (+24%) worse`, and its size in standard deviations, as
    /// `4.4σ`, and the date and time of every value.
    #[command(subcommand)]
    History(HistoryCommand),
    /// Reproduce a comparison from saved observations.
    ///
    /// Text output, the default, is plain text for a log: its first line says whether the
    /// check failed or passed, by the same rule as the exit status; the next lines name each
    /// enforced budget failing it with its value against its limit, or its measurement
    /// error. Report-only failures, flagged budgets, budgets not measured, baseline notes,
    /// loosened limits, changes of measurement and the regressions open on the base follow
    /// under a heading saying none of them fails the check; then the run and diagnostics.
    /// A budget is flagged when its result is adverse and outside the expected range of its
    /// history's newest baseline step, which each flag states with the commits it came
    /// from; the input's saved judgement is shown as saved, whatever the settings here.
    /// `--output markdown` prints the pull-request comment, and `--json` the comparison.
    Report(ReportArgs),
}

#[derive(Debug, Subcommand)]
pub enum HistoryCommand {
    /// Look for newer results of each repository and store them in the cache.
    ///
    /// The repositories are the `repositories` setting's, or the repository of the working
    /// directory when it lists none; the `provider` program answers every version control
    /// and CI question. A repository whose base pushes save rolling entries costs nothing when
    /// nothing is new and two requests when something is. A change asked about that has no
    /// result yet is looked for again. Prints one line per repository: the runs held, the
    /// requests made, and the changes found and still waiting.
    Refresh(RefreshArgs),
    /// Write a base push's rolling entry, for its CI job to save as the artifact
    /// `budget-history-rolling`.
    ///
    /// Run it in the push's own checkout, after its results are saved. It takes the entry the
    /// push before saved, takes in every base push that one missed, and writes into --out
    /// `budget-run.json`, `history-update.json` (every base commit since the newest checkpoint)
    /// and, once `checkpoints.every` base commits follow that checkpoint, a new one,
    /// `budget-history.json`; files of those names already there are removed first. The
    /// `provider` lists the artifacts and the checkout's commits. Prints the update with
    /// --json, else one line.
    Roll(HistoryRollArgs),
    /// Every budget's row across the repositories, ranked by its change in standard
    /// deviations (`--sort name` for alphabetical), a page at a time, with the totals in
    /// each state and notes on each saved run left out.
    List(HistoryListArgs),
    /// One level of a repository's folders and budgets files under `--path`, each with
    /// its totals in each state.
    Tree(HistoryTreeArgs),
    /// One budget's story: its row, measurements, baseline steps, stretches, regressions
    /// and limits.
    Budget(HistoryBudgetArgs),
    /// Every substantial lasting shift and gradual move that began in the window, largest
    /// first.
    Shifts(HistoryShiftsArgs),
    /// One change's result judged against its base by the one definition of worse, its
    /// totals the whole change's.
    Change(HistoryChangeArgs),
    /// Write the history as static files: `index.json`, `budgets/<key>.json`,
    /// `shifts.json`, and `changes/<key>.json` for each `--change`.
    Export(HistoryExportArgs),
}

#[derive(Debug, Args)]
pub struct RefreshArgs {
    /// Refresh only this repository (repeatable).
    #[arg(long = "unit", value_name = "REPOSITORY")]
    pub units: Vec<String>,
}

// llmlint: ignore-block[invalid_states_unrepresentable] The repository is opaque here: the library refuses one that names nothing with status 2 before anything is read.
#[derive(Debug, Args)]
pub struct HistoryRollArgs {
    /// The repository.
    #[arg(long, value_name = "REPOSITORY")]
    pub unit: String,
    /// The push's own saved run, `budget-run.json`.
    #[arg(long, value_name = "FILE")]
    pub run: PathBuf,
    /// A saved run the push filled in for a base commit that had none, oldest first
    /// (repeatable).
    #[arg(long = "filled", value_name = "FILE")]
    pub filled: Vec<PathBuf>,
    /// The directory written.
    #[arg(long, value_name = "DIR")]
    pub out: PathBuf,
}
// llmlint: ignore-end[invalid_states_unrepresentable]

/// The window a question answers over.
#[derive(Debug, Args)]
pub struct WindowArgs {
    /// Its start, as `2026-12-01` or `2026-12-01T09:00:00Z`; 7 days before its end by
    /// default.
    #[arg(long, value_name = "DATE", value_parser = date)]
    pub since: Option<chrono::DateTime<chrono::Utc>>,
    /// Its end, as `--since`; now by default.
    #[arg(long, value_name = "DATE", value_parser = date)]
    pub until: Option<chrono::DateTime<chrono::Utc>>,
}

/// `--refresh`.
#[derive(Debug, Args)]
pub struct RefreshFlag {
    /// Look for newer results before answering.
    #[arg(long)]
    pub refresh: bool,
}

/// Which budgets a list or tree keeps.
#[derive(Debug, Args)]
pub struct FilterArgs {
    /// Keep budgets whose budgets file is this file or under this folder.
    #[arg(long, value_name = "PATH")]
    pub path: Option<String>,
    /// Keep budgets carrying at least one of these labels (repeatable).
    #[arg(long = "label", value_name = "LABEL")]
    pub labels: Vec<String>,
    /// Keep budgets whose id, budgets file or description contains this, ignoring case.
    #[arg(long, value_name = "TEXT")]
    pub search: Option<String>,
}

/// The order of rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SortArg {
    /// By the change in standard deviations, largest first.
    Change,
    /// Alphabetically.
    Name,
}

/// `--state`'s values: every budget state, by the name the history's documents give it.
fn budget_state() -> impl clap::builder::TypedValueParser<Value = BudgetState> {
    clap::builder::PossibleValuesParser::new(BudgetState::ALL.map(BudgetState::name)).try_map(
        |name: String| {
            BudgetState::ALL
                .into_iter()
                .find(|state| state.name() == name)
                .ok_or("not a budget state")
        },
    )
}

/// Paging and narrowing rows.
#[derive(Debug, Args)]
pub struct RowsArgs {
    /// Keep only rows in this state (repeatable); the totals still count every state.
    #[arg(long = "state", value_name = "STATE", value_parser = budget_state())]
    pub states: Vec<BudgetState>,
    /// The order of rows.
    #[arg(long, value_enum, default_value_t = SortArg::Change)]
    pub sort: SortArg,
    /// The rows a page holds.
    #[arg(long, value_name = "N", default_value_t = onebudgetspec_core::history::PAGE_ROWS)]
    pub limit: std::num::NonZeroU32,
    /// Where the page starts: the `next_cursor` of the page before.
    #[arg(long, value_name = "CURSOR")]
    pub cursor: Option<onebudgetspec_core::history::Cursor>,
}

// llmlint: ignore-block[invalid_states_unrepresentable] A repository, budget id, budgets file, reference and head are handed to the library's questions as the command line gave them, opaque here: the library refuses a blank or unconfigured repository, a blank reference or commit and an exported change with a blank part before anything is read, and a budget id or file the history does not hold once it is read, each with status 2; `--change` is parsed by `ExportChange::parse`, which refuses a blank part with 2 at once.
#[derive(Debug, Args)]
pub struct HistoryListArgs {
    /// Only this repository (repeatable); the configured ones, else this checkout's.
    #[arg(long = "unit", value_name = "REPOSITORY")]
    pub units: Vec<String>,
    #[command(flatten)]
    pub filter: FilterArgs,
    #[command(flatten)]
    pub rows: RowsArgs,
    #[command(flatten)]
    pub window: WindowArgs,
    #[command(flatten)]
    pub refresh: RefreshFlag,
}

#[derive(Debug, Args)]
pub struct HistoryTreeArgs {
    /// The repository.
    #[arg(long, value_name = "REPOSITORY")]
    pub unit: String,
    #[command(flatten)]
    pub filter: FilterArgs,
    #[command(flatten)]
    pub window: WindowArgs,
    #[command(flatten)]
    pub refresh: RefreshFlag,
}

#[derive(Debug, Args)]
pub struct HistoryBudgetArgs {
    /// The budget's id.
    #[arg(value_name = "ID")]
    pub id: String,
    /// The repository.
    #[arg(long, value_name = "REPOSITORY")]
    pub unit: String,
    /// Its budgets file, where the id is in several.
    #[arg(long, value_name = "FILE")]
    pub file: Option<String>,
    #[command(flatten)]
    pub window: WindowArgs,
    #[command(flatten)]
    pub refresh: RefreshFlag,
}

#[derive(Debug, Args)]
pub struct HistoryShiftsArgs {
    /// Only this repository (repeatable).
    #[arg(long = "unit", value_name = "REPOSITORY")]
    pub units: Vec<String>,
    #[command(flatten)]
    pub window: WindowArgs,
    #[command(flatten)]
    pub refresh: RefreshFlag,
}

#[derive(Debug, Args)]
pub struct HistoryChangeArgs {
    /// What the change is known by, such as its pull request.
    #[arg(value_name = "REF")]
    pub reference: String,
    /// The repository.
    #[arg(long, value_name = "REPOSITORY")]
    pub unit: String,
    /// Its head commit, whose newest result is judged; without it, the newest result of
    /// the branch REF names.
    #[arg(long, value_name = "SHA")]
    pub head: Option<String>,
    /// The base commit it landed as, to follow it after landing.
    #[arg(long, value_name = "SHA")]
    pub commit: Option<String>,
    /// Keep rows whose id, budgets file or description contains this, ignoring case.
    #[arg(long, value_name = "TEXT")]
    pub search: Option<String>,
    #[command(flatten)]
    pub rows: RowsArgs,
    #[command(flatten)]
    pub refresh: RefreshFlag,
}

#[derive(Debug, Args)]
pub struct HistoryExportArgs {
    /// The directory written.
    #[arg(long, value_name = "DIR")]
    pub out: PathBuf,
    /// Only this repository (repeatable).
    #[arg(long = "unit", value_name = "REPOSITORY")]
    pub units: Vec<String>,
    /// Hold this change, as `UNIT:REF` or `UNIT:REF:HEAD` (repeatable).
    #[arg(long = "change", value_name = "UNIT:REF[:HEAD]", value_parser = export_change)]
    pub changes: Vec<onebudgetspec_core::history::ExportChange>,
    #[command(flatten)]
    pub refresh: RefreshFlag,
}
// llmlint: ignore-end[invalid_states_unrepresentable]

/// `2026-12-01` (its midnight, UTC) or an RFC 3339 time.
fn date(text: &str) -> Result<chrono::DateTime<chrono::Utc>, String> {
    if let Ok(time) = chrono::DateTime::parse_from_rfc3339(text) {
        return Ok(time.with_timezone(&chrono::Utc));
    }
    chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .and_then(|day| day.and_hms_opt(0, 0, 0))
        .map(|time| time.and_utc())
        .ok_or_else(|| format!("{text:?} is not a date such as 2026-12-01 or 2026-12-01T09:00:00Z"))
}

fn export_change(text: &str) -> Result<onebudgetspec_core::history::ExportChange, String> {
    onebudgetspec_core::history::ExportChange::parse(text)
        .ok_or_else(|| format!("{text:?} is not UNIT:REF or UNIT:REF:HEAD"))
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Print every setting, its value, and the layer and the flag's path, variable or
    /// file's name it came from: flag, environment, project, user or default.
    Show(ConfigShowArgs),
}

// llmlint: ignore-block[invalid_states_unrepresentable] `--unit` names a repository as the command line gave it, opaque here: `config show` hands it to `history::query::unit_configuration`, whose reader refuses a blank or unconfigured repository with status 2 before anything is read.
#[derive(Debug, Args)]
pub struct ConfigShowArgs {
    /// Print the `analysis` this repository's history is judged by: its newest saved
    /// result's at the project layer, as every `history` question reads it.
    #[arg(long, value_name = "REPOSITORY")]
    pub unit: Option<String>,
}
// llmlint: ignore-end[invalid_states_unrepresentable]

#[derive(Debug, Args)]
pub struct RecordArgs {
    #[command(flatten)]
    pub files: Files,

    /// The figures document (`-` reads it from stdin).
    #[arg(long, value_name = "FILE|-")]
    pub figures: PathBuf,

    /// Also write the JSON report `--output json` prints to this file. Missing parent
    /// directories are created.
    #[arg(long, value_name = "FILE")]
    pub save_results: Option<PathBuf>,

    #[command(flatten)]
    pub record: RecordFlag,
}

/// Appending the finished run to a folder, for a single quiet host with no CI.
#[derive(Debug, Args)]
pub struct RecordFlag {
    /// Append the finished run to the measurements folder the `repositories` setting gives
    /// this checkout's repository (`measurements: {from: folder, path}`), its repository,
    /// commit and branch from the `provider`. A checkout with uncommitted changes is
    /// refused before anything is measured.
    #[arg(long)]
    pub record: bool,
}

/// Waiting for a quiet host before measuring.
#[derive(Debug, Args)]
pub struct QuietArgs {
    /// Wait until the host's 1-minute load is under this before measuring. Where the
    /// platform reports no load, as on Windows, it is refused with nothing measured.
    #[arg(long, value_name = "LOAD", value_parser = positive_load)]
    pub when_load_below: Option<onebudgetspec_core::history::LoadLimit>,

    /// With --when-load-below, wait at most this long; when it passes, nothing is measured
    /// or recorded, the load is printed, and the exit status is 4.
    #[arg(
        long,
        value_name = "SECONDS",
        default_value_t = onebudgetspec_core::history::QUIET_WAIT_DEFAULT.as_secs(),
        requires = "when_load_below"
    )]
    pub wait_at_most: u64,
}

fn positive_load(text: &str) -> Result<onebudgetspec_core::history::LoadLimit, String> {
    text.parse::<f64>()
        .ok()
        .and_then(onebudgetspec_core::history::LoadLimit::new)
        .ok_or_else(|| format!("{text:?} is not a load above 0"))
}

#[derive(Debug, Args)]
pub struct Files {
    /// Budgets files, or directories with --recursive. Defaults to ./budgets.yaml.
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,

    /// Search directories for files named budgets.yaml, honouring .gitignore.
    #[arg(long)]
    pub recursive: bool,
}

#[derive(Debug, Args)]
pub struct SelectedFiles {
    #[command(flatten)]
    pub files: Files,

    #[command(flatten)]
    pub select: SelectArgs,
}

#[derive(Debug, Args)]
pub struct CheckArgs {
    #[command(flatten)]
    pub selected: SelectedFiles,

    /// Also write the JSON report `--output json` prints to this file, whatever the verdict.
    /// Missing parent directories are created.
    #[arg(long, value_name = "FILE", conflicts_with = "subjects")]
    pub save_results: Option<PathBuf>,

    /// Check the selection once per subject this JSON document names (`-` reads it from
    /// stdin), each in its own directory and environment, and report each apart. Each
    /// subject names its own budgets files, so no PATH is given.
    #[arg(long, value_name = "FILE|-", conflicts_with = "paths")]
    pub subjects: Option<PathBuf>,

    /// With --subjects, keep only the results whose verdict is `over`.
    #[arg(long)]
    pub over_only: bool,

    /// Copy every measuring command's stdout and stderr to stderr live, as they arrive,
    /// rather than capturing them and printing failures' tails after the report.
    #[arg(long)]
    pub stream_output: bool,

    /// While output is captured, write a still-measuring line to stderr this often for a
    /// measurement that is still running.
    #[arg(
        long,
        value_name = "SECONDS",
        default_value_t = 30,
        value_parser = clap::value_parser!(u64).range(1..),
        conflicts_with = "stream_output"
    )]
    pub still_measuring_every: u64,

    #[command(flatten)]
    pub record: RecordFlag,

    #[command(flatten)]
    pub quiet: QuietArgs,
}

impl CheckArgs {
    /// What the check does with its commands' output.
    pub fn command_output(&self) -> onebudgetspec_core::CommandOutput {
        if self.stream_output {
            onebudgetspec_core::CommandOutput::Streamed
        } else {
            onebudgetspec_core::CommandOutput::Captured {
                still_measuring_every: std::time::Duration::from_secs(self.still_measuring_every),
            }
        }
    }
}

// llmlint: ignore-block[invalid_states_unrepresentable] the contract gives these their meaning at selection, not parsing: an id matching no budget is refused by Budgets::select with status 2, and a label matching none leaves an empty selection that exits 0, which a validating type here would turn into a refusal.
#[derive(Debug, Args)]
pub struct SelectArgs {
    /// Keep only this budget (repeatable). An id no file registers is an error.
    #[arg(long = "id", value_name = "ID")]
    pub ids: Vec<String>,

    /// Keep budgets carrying at least one of these labels (repeatable).
    #[arg(long = "label", value_name = "LABEL")]
    pub labels: Vec<String>,

    /// Drop budgets carrying any of these labels (repeatable).
    #[arg(long = "exclude-label", value_name = "LABEL")]
    pub exclude_labels: Vec<String>,
}
// llmlint: ignore-end[invalid_states_unrepresentable]

/// Saved comparison and optional external delivery.
#[derive(Debug, Args)]
pub struct ReportArgs {
    /// Saved `ComparisonInput` JSON.
    #[arg(long)]
    pub input: PathBuf,
    /// External JSON reporter executable.
    #[arg(long)]
    pub reporter: Option<PathBuf>,
    /// Reporter destination.
    #[arg(long, default_value = "")]
    pub destination: String,
    /// Standing report key.
    #[arg(long, default_value = "")]
    pub key: String,
}
