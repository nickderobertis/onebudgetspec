//! The `onebudgetspec` command line.
//!
//! It parses arguments, calls `onebudgetspec-core` and renders what it returns. Loading,
//! discovery, selection, measurement and the reports are the library's; nothing here
//! decides any of them.

mod cli;
mod history_text;
mod render;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use onebudgetspec_core::config::{self, Configuration, Sources};
use onebudgetspec_core::history::{self, Measurements, Quiet, Store, provider::Workspace};
use onebudgetspec_core::measured::{MeasuredReport, read_figures};
use onebudgetspec_core::{
    CommandOutput, Error, Selection, Subjects, check_subjects_with, exit, load, schema_bundle,
};

use crate::cli::{Cli, Command, ConfigCommand, HistoryCommand, Output, SelectedFiles};

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            let _ = error.print();
            // clap answers --help and --version through this path too, with exit 0.
            return ExitCode::from(u8::try_from(error.exit_code()).unwrap_or(2));
        }
    };
    let output = cli.output();
    // Every verb resolves the settings first, so a bad one is refused before anything runs.
    let resolved =
        Sources::from_process(cli.sets.clone(), cli.config.clone()).and_then(|sources| {
            config::resolve(&sources).map(|configuration| (sources, configuration))
        });
    let (sources, configuration) = match resolved {
        Ok(resolved) => resolved,
        Err(error) => {
            eprintln!("onebudgetspec: {error}");
            return ExitCode::from(u8::try_from(exit::INVALID).unwrap_or(2));
        }
    };
    let code = match run(&cli.command, output, &sources, &configuration) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("onebudgetspec: {error}");
            error.exit_code()
        }
    };
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

fn run(
    command: &Command,
    output: Output,
    sources: &Sources,
    configuration: &Configuration,
) -> Result<i32, Error> {
    let markdown_allowed = match command {
        Command::Report(_) => true,
        Command::Check(args) => args.subjects.is_some(),
        _ => false,
    };
    if output == Output::Markdown && !markdown_allowed {
        return Err(Error::Invocation {
            message: "--output markdown is supported only by report and check --subjects".into(),
            next: "use --output text or --output json for this command".into(),
        });
    }
    let stdout = &mut std::io::stdout().lock();
    match command {
        Command::Check(args) if args.subjects.is_some() && args.record.record => {
            Err(Error::Invocation {
                message: "--record appends one run, and --subjects checks several".into(),
                next: "drop --record, or check one subject without --subjects".into(),
            })
        }
        Command::Check(args) if args.subjects.is_some() && args.quiet.when_load_below.is_some() => {
            Err(Error::Invocation {
                message: "--when-load-below waits before one check, and --subjects checks several"
                    .into(),
                next: "drop --when-load-below, or check one subject without --subjects".into(),
            })
        }
        Command::Check(args) if args.subjects.is_some() => run_subjects(stdout, args, output),
        Command::Check(args) if args.over_only => Err(Error::Invocation {
            message: "--over-only filters a --subjects answer, and no --subjects was given".into(),
            next: "pass --subjects FILE, or drop --over-only".into(),
        }),
        Command::Check(args) => run_check(stdout, args, output, configuration),
        Command::Validate(files) => {
            let budgets = load(&files.paths, files.recursive)?;
            let written = match output {
                Output::Json => render::json(stdout, &budgets.all().list_measured()),
                Output::Text | Output::Markdown => writeln!(
                    stdout,
                    "valid: {} budget(s) in {} file(s)",
                    budgets.budget_count(),
                    budgets.files().len()
                ),
            };
            Ok(delivered(written, exit::WITHIN))
        }
        Command::List(args) => {
            let budgets = load(&args.files.paths, args.files.recursive)?;
            let report = budgets.select(&selection(&args.select))?.list_measured();
            let written = match output {
                Output::Json => render::json(stdout, &report),
                Output::Text | Output::Markdown => render::list_text(stdout, &report.list),
            };
            Ok(delivered(written, exit::WITHIN))
        }
        Command::Report(args) => run_report(stdout, args, output, sources),
        Command::Record(args) => run_record(stdout, args, output, configuration),
        Command::History(HistoryCommand::Refresh(args)) => {
            run_refresh(stdout, &args.units, output, configuration)
        }
        Command::History(HistoryCommand::Roll(args)) => {
            run_roll(stdout, args, output, configuration)
        }
        Command::History(question) => run_history(stdout, question, output, sources, configuration),
        Command::Config(ConfigCommand::Show(args)) if args.unit.is_some() => {
            let unit = args.unit.as_deref().unwrap_or_default();
            let store = history_store(configuration)?;
            let reader = history::Reader::new(&store, sources, configuration.history());
            let answer =
                answered(history::query::unit_configuration(&reader, unit)).map(
                    |shown| match output {
                        Output::Json => render::json(stdout, &shown),
                        Output::Text | Output::Markdown => {
                            write!(stdout, "{}", shown.render_text())
                        }
                    },
                );
            settled(stdout, output == Output::Json, answer)
        }
        Command::Config(ConfigCommand::Show(_)) => {
            let written = match output {
                Output::Json => render::json(stdout, configuration),
                Output::Text | Output::Markdown => {
                    write!(stdout, "{}", configuration.render_text())
                }
            };
            Ok(delivered(written, exit::WITHIN))
        }
        Command::Schema => Ok(delivered(
            render::json(stdout, &schema_bundle()),
            exit::WITHIN,
        )),
    }
}

/// `check`: measure the selection once, after waiting for a quiet host when asked, and
/// render, save and record the report.
fn run_check(
    stdout: &mut impl Write,
    args: &cli::CheckArgs,
    output: Output,
    configuration: &Configuration,
) -> Result<i32, Error> {
    if let Some(path) = &args.save_results {
        refuse_unusable_results_file(path)?;
    }
    let SelectedFiles { files, select } = &args.selected;
    let budgets = load(&files.paths, files.recursive)?;
    let selected = budgets.select(&selection(select))?;
    let target = args
        .record
        .record
        .then(|| record_target(configuration))
        .transpose()?;
    if let Some(code) = wait_for_quiet(&args.quiet)? {
        return Ok(code);
    }
    let checked = selected.check_measured(args.command_output());
    let report = checked.report;
    let saved = args
        .save_results
        .as_deref()
        .is_none_or(|path| saved(&report, path));
    let recorded = target
        .as_ref()
        .is_none_or(|target| recorded(target, &report, selected.list_measured(), configuration));
    let written = match output {
        Output::Json => render::json(stdout, &report),
        Output::Text | Output::Markdown => render::check_text(stdout, &report.report),
    };
    let code = delivered(written, report.exit_code());
    if let CommandOutput::Captured { .. } = args.command_output() {
        let failed = report.report.results.iter().zip(&checked.output);
        print_failure_output(stdout, failed.map(|(result, kept)| (None, result, kept)));
    }
    Ok(if saved && recorded { code } else { exit::ERROR })
}

/// `record`: read the figures, judge each against its budget, and render and save the
/// report as `check` does.
fn run_record(
    stdout: &mut impl Write,
    args: &cli::RecordArgs,
    output: Output,
    configuration: &Configuration,
) -> Result<i32, Error> {
    if output == Output::Markdown {
        return Err(Error::Invocation {
            message: "--output markdown is supported only by report and check --subjects".into(),
            next: "use --output text or --output json for this command".into(),
        });
    }
    if let Some(path) = &args.save_results {
        refuse_unusable_results_file(path)?;
    }
    let text = read_input(&args.figures).map_err(|message| Error::Invocation {
        message: format!("cannot read the figures document: {message}"),
        next: "pass --figures a readable JSON file, or - with the document on stdin".into(),
    })?;
    let figures = read_figures(&text)?;
    let budgets = load(&args.files.paths, args.files.recursive)?;
    let target = args
        .record
        .record
        .then(|| record_target(configuration))
        .transpose()?;
    let report = budgets
        .all()
        .record_measured(&figures)
        .map_err(|error| Error::Invalid {
            problems: vec![format!(
                "figures[{}] (\"{}\"): {}",
                error.index, error.id, error.reason
            )],
        })?;
    let saved = args
        .save_results
        .as_deref()
        .is_none_or(|path| saved(&report, path));
    let recorded = target.as_ref().is_none_or(|target| {
        recorded(
            target,
            &report,
            budgets.all().list_measured(),
            configuration,
        )
    });
    let written = match output {
        Output::Json => render::json(stdout, &report),
        Output::Text | Output::Markdown => render::check_text(stdout, &report.report),
    };
    let code = delivered(written, report.exit_code());
    Ok(if saved && recorded { code } else { exit::ERROR })
}

/// The process's environment, for the cache's directory and the load's source; a variable
/// either reads that is not UTF-8 is refused by name rather than passed over.
fn environment() -> Result<Vec<(String, String)>, Error> {
    let mut environment = Vec::new();
    for (name, value) in std::env::vars_os() {
        // A variable whose name is not UTF-8 is none of ours.
        let Ok(name) = name.into_string() else {
            continue;
        };
        match value.into_string() {
            Ok(value) => environment.push((name, value)),
            Err(_) if READ_FROM_ENVIRONMENT.contains(&name.as_str()) => {
                return Err(Error::Invocation {
                    message: format!(
                        "the environment variable {name} holds text that is not UTF-8"
                    ),
                    next: format!("set {name} to a UTF-8 path, or unset it"),
                });
            }
            Err(_) => {}
        }
    }
    Ok(environment)
}

/// The variables the history commands read paths from.
const READ_FROM_ENVIRONMENT: [&str; 5] = [
    history::cache::CACHE_DIR_ENV,
    history::LOAD_FROM_ENV,
    "XDG_CACHE_HOME",
    "HOME",
    "LOCALAPPDATA",
];

fn history_store(configuration: &Configuration) -> Result<Store, Error> {
    let directory = std::env::current_dir().map_err(|error| Error::Invocation {
        message: format!("the working directory cannot be read: {error}"),
        next: "run from a directory that exists".into(),
    })?;
    Store::open(configuration.history(), &environment()?, directory).map_err(|error| {
        Error::Invocation {
            message: error.reason,
            next: "fix the `provider` or `cache` setting; `onebudgetspec config show` prints the settings file in force".into(),
        }
    })
}

/// Where `--record` appends: this checkout and its repository's measurements folder,
/// refused before anything is measured when the checkout has uncommitted changes or the
/// repository keeps no folder.
fn record_target(configuration: &Configuration) -> Result<(Store, Workspace, PathBuf), Error> {
    let store = history_store(configuration)?;
    let workspace = store.workspace().map_err(|error| Error::Invocation {
        message: format!("--record needs this checkout's repository and commit: {error}"),
        next: "fix the `provider` setting, or drop --record".into(),
    })?;
    if !workspace.clean {
        return Err(Error::Invocation {
            message: format!(
                "--record refuses a checkout with uncommitted changes: {} at {} has some, so its results would name a commit they did not measure",
                workspace.repository, workspace.head_sha
            ),
            next: "commit or stash the changes, then re-run".into(),
        });
    }
    let folder = configuration
        .history()
        .repositories
        .iter()
        .filter(|unit| unit.repository == workspace.repository)
        .find_map(|unit| match &unit.measurements {
            Measurements::Folder { path } => Some(store.resolve(path)),
            _ => None,
        })
        .ok_or_else(|| Error::Invocation {
            message: format!(
                "--record appends to a measurements folder, and the `repositories` setting gives {} none",
                workspace.repository
            ),
            next: format!(
                "add `repositories: [{{repository: {}, measurements: {{from: folder, path: <folder>}}}}]` to onebudgetspec.yaml",
                workspace.repository
            ),
        })?;
    Ok((store, workspace, folder))
}

/// Append the finished run to the folder, or name the reason on stderr and answer false.
fn recorded(
    (_, workspace, folder): &(Store, Workspace, PathBuf),
    report: &onebudgetspec_core::measured::MeasuredReport,
    list: onebudgetspec_core::measured::MeasuredList,
    configuration: &Configuration,
) -> bool {
    let run = history::folder_run(
        workspace,
        report.clone(),
        list,
        configuration.saved_analysis(),
        folder,
    );
    match history::record(folder, &run) {
        Ok(_) => true,
        Err(error) => {
            eprintln!(
                "onebudgetspec: cannot record the run in {}: {error}; make the folder writable, then re-run",
                folder.display()
            );
            false
        }
    }
}

/// With `--when-load-below`, wait for a quiet host: `None` to measure, or the exit status
/// when the limit passed first.
fn wait_for_quiet(args: &cli::QuietArgs) -> Result<Option<i32>, Error> {
    let Some(below) = args.when_load_below else {
        return Ok(None);
    };
    let environment = environment()?;
    let mut said = false;
    let outcome = history::wait_until_quiet(
        below,
        std::time::Duration::from_secs(args.wait_at_most),
        || history::one_minute_load(&environment),
        |load| {
            if !said {
                eprintln!(
                    "onebudgetspec: waiting for the 1-minute load ({load}) to fall under {}, for at most {} seconds",
                    below.value(),
                    args.wait_at_most
                );
                said = true;
            }
        },
    );
    match outcome {
        Quiet::Below { .. } => Ok(None),
        Quiet::StillBusy { load } => {
            eprintln!(
                "onebudgetspec: the 1-minute load was still {load} after {} seconds, not under {}; nothing was measured or recorded\nnext: re-run when the host is quieter, or raise --wait-at-most",
                args.wait_at_most,
                below.value()
            );
            Ok(Some(exit::BUSY))
        }
        // Unknown, and any way of ending a later release adds, measures nothing.
        _ => Err(Error::Invocation {
            message:
                "--when-load-below needs the host's 1-minute load, and this platform reports none"
                    .into(),
            next: format!(
                "drop --when-load-below, or name a file holding the load in {}",
                history::LOAD_FROM_ENV
            ),
        }),
    }
}

/// `history refresh`: look for newer results of each unit and say what is held.
fn run_refresh(
    stdout: &mut impl Write,
    named: &[String],
    output: Output,
    configuration: &Configuration,
) -> Result<i32, Error> {
    if output != Output::Text {
        return Err(Error::Invocation {
            message: "history refresh prints text only".into(),
            next: "drop --json and --output".into(),
        });
    }
    if let Some(problem) = named
        .iter()
        .find_map(|name| history::Unit::new(name.clone()).problem())
    {
        return Err(Error::Invocation {
            message: format!("--unit: {problem}"),
            next: "name a repository, such as --unit github.com/owner/name".into(),
        });
    }
    let store = history_store(configuration)?;
    let setup = configuration.history();
    let refreshed = store
        .units(setup, named)
        .and_then(|units| history::refresh(&store, &units));
    let refreshed = match refreshed {
        Ok(refreshed) => refreshed,
        Err(error) => {
            eprintln!(
                "onebudgetspec: history refresh failed: {error}\nnext: fix what it names, then re-run; what was stored before is kept"
            );
            return Ok(exit::ERROR);
        }
    };
    let mut text = String::new();
    for unit in &refreshed {
        text.push_str(&render::refreshed_line(unit));
    }
    Ok(delivered(write!(stdout, "{text}"), exit::WITHIN))
}

/// `history roll`: write a base push's rolling entry and say what it holds.
fn run_roll(
    stdout: &mut impl Write,
    args: &cli::HistoryRollArgs,
    output: Output,
    configuration: &Configuration,
) -> Result<i32, Error> {
    if let Some(problem) = history::Unit::new(args.unit.clone()).problem() {
        return Err(Error::Invocation {
            message: format!("--unit: {problem}"),
            next: "name a repository, such as --unit github.com/owner/name".into(),
        });
    }
    let read = |path: &Path| {
        std::fs::read(path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| history::read_run(&bytes).map_err(|error| error.reason))
            .map_err(|reason| Error::Invocation {
                message: format!("cannot read the saved run {}: {reason}", path.display()),
                next: "name a budget-run.json a base push saved".into(),
            })
    };
    let run = read(&args.run)?;
    let filled = args
        .filled
        .iter()
        .map(|path| read(path))
        .collect::<Result<Vec<_>, _>>()?;
    let store = history_store(configuration)?;
    let setup = configuration.history();
    let rolled = store
        .units(setup, std::slice::from_ref(&args.unit))
        .and_then(|units| {
            // Naming one unit gives that one.
            let unit = &units[0];
            let push = history::Push::in_checkout(&store, unit, run)?.filling(filled);
            let rolled = history::roll(&store, unit, &push, setup.checkpoints.every())?;
            rolled.save(&args.out)?;
            Ok(rolled)
        });
    let rolled = match rolled {
        Ok(rolled) => rolled,
        Err(error) => {
            eprintln!(
                "onebudgetspec: history roll failed: {error}\nnext: fix what it names, then re-run; with no rolling entry saved, the next base push takes this one in from its results"
            );
            return Ok(exit::ERROR);
        }
    };
    for note in &rolled.notes {
        eprintln!("onebudgetspec: {note}");
    }
    let written = if output == Output::Json {
        render::json(stdout, &rolled.update)
    } else {
        write!(stdout, "{}", render::rolled_line(&args.unit, &rolled))
    };
    Ok(delivered(written, exit::WITHIN))
}

/// A query's answer, or the error the command line exits with: 2 for a setting or a
/// question naming nothing there is, 3 when the cache or the provider failed.
fn answered<T>(answer: Result<T, history::QueryError>) -> Result<T, Unanswered> {
    answer.map_err(|error| match error {
        history::QueryError::History(error) => Unanswered::Failed(format!(
            "history could not be read: {error}\nnext: fix what it names, then re-run; what was stored before is kept"
        )),
        history::QueryError::Settings(error) => Unanswered::Refused(Error::Invocation {
            message: error.to_string(),
            next: "correct the setting it names".into(),
        }),
        history::QueryError::Unavailable(unavailable) => Unanswered::Unavailable(unavailable),
        other => Unanswered::Refused(Error::Invocation {
            message: other.to_string(),
            next: "ask about what `onebudgetspec history list` names".into(),
        }),
    })
}

/// Why a history question has no answer: refused with 2, or failed with 3; refused with 2 too
/// for a budget whose repository's history is unavailable, which `--json` also prints as the
/// `history-unavailable` document.
enum Unanswered {
    Refused(Error),
    Failed(String),
    Unavailable(Box<history::HistoryUnavailable>),
}

impl From<Error> for Unanswered {
    fn from(error: Error) -> Self {
        Self::Refused(error)
    }
}

/// The exit status of a history question: what `written` delivered, 3 with the reason on
/// stderr when it failed, or the refusal.
fn settled(
    stdout: &mut impl Write,
    json: bool,
    answer: Result<std::io::Result<()>, Unanswered>,
) -> Result<i32, Error> {
    match answer {
        Ok(written) => Ok(delivered(written, exit::WITHIN)),
        Err(Unanswered::Refused(error)) => Err(error),
        Err(Unanswered::Failed(reason)) => {
            eprintln!("onebudgetspec: {reason}");
            Ok(exit::ERROR)
        }
        Err(Unanswered::Unavailable(unavailable)) => {
            eprintln!(
                "onebudgetspec: {}\nnext: ask again after the next base push writes a checkpoint, or raise checkpoints.fold_limit",
                unavailable.reason
            );
            if json {
                Ok(delivered(render::json(stdout, &unavailable), exit::INVALID))
            } else {
                Ok(exit::INVALID)
            }
        }
    }
}

fn states(args: &cli::RowsArgs) -> Vec<history::BudgetState> {
    args.states.clone()
}

fn sort(args: &cli::RowsArgs) -> history::Sort {
    sort_of(args.sort)
}

fn sort_of(sort: cli::SortArg) -> history::Sort {
    match sort {
        cli::SortArg::Change => history::Sort::Change,
        cli::SortArg::Name => history::Sort::Name,
    }
}

fn filter(args: &cli::FilterArgs) -> history::Filter {
    let mut filter = history::Filter::new();
    filter.path.clone_from(&args.path);
    filter.labels.clone_from(&args.labels);
    filter.search.clone_from(&args.search);
    filter
}

fn run_history(
    stdout: &mut impl Write,
    question: &HistoryCommand,
    output: Output,
    sources: &Sources,
    configuration: &Configuration,
) -> Result<i32, Error> {
    let store = history_store(configuration)?;
    let reader = history::Reader::new(&store, sources, configuration.history());
    let json = output == Output::Json;
    let answer = ask(stdout, question, json, &reader);
    settled(stdout, json, answer)
}

fn ask(
    stdout: &mut impl Write,
    question: &HistoryCommand,
    json: bool,
    reader: &history::Reader<'_>,
) -> Result<std::io::Result<()>, Unanswered> {
    Ok(match question {
        HistoryCommand::Refresh(_) | HistoryCommand::Roll(_) => unanswerable(),
        HistoryCommand::List(args) => {
            let mut query = history::ListQuery::new();
            query.units.clone_from(&args.units);
            query.filter = filter(&args.filter);
            query.states = states(&args.rows);
            query.sort = sort(&args.rows);
            query.since = args.window.since;
            query.until = args.window.until;
            query.limit = Some(args.rows.limit);
            query.cursor.clone_from(&args.rows.cursor);
            query.refresh = args.refresh.refresh;
            let answer = answered(history::list(reader, &query))?;
            if json {
                render::json(stdout, &answer)
            } else {
                write!(stdout, "{}", history_text::list(&answer))
            }
        }
        HistoryCommand::Tree(args) => {
            let mut query = history::TreeQuery::new(args.unit.clone());
            query.filter = filter(&args.filter);
            query.since = args.window.since;
            query.until = args.window.until;
            query.refresh = args.refresh.refresh;
            let answer = answered(history::tree(reader, &query))?;
            if json {
                render::json(stdout, &answer)
            } else {
                write!(stdout, "{}", history_text::tree(&answer))
            }
        }
        HistoryCommand::Budget(args) => {
            let mut query = history::BudgetQuery::new(args.unit.clone(), args.id.clone());
            query.file.clone_from(&args.file);
            query.since = args.window.since;
            query.until = args.window.until;
            query.refresh = args.refresh.refresh;
            let answer = answered(history::budget(reader, &query))?;
            if json {
                render::json(stdout, &answer)
            } else {
                write!(stdout, "{}", history_text::budget(&answer))
            }
        }
        HistoryCommand::Shifts(args) => {
            let mut query = history::ShiftsQuery::new();
            query.units.clone_from(&args.units);
            query.since = args.window.since;
            query.until = args.window.until;
            query.refresh = args.refresh.refresh;
            let answer = answered(history::shifts(reader, &query))?;
            if json {
                render::json(stdout, &answer)
            } else {
                write!(stdout, "{}", history_text::shifts(&answer))
            }
        }
        HistoryCommand::Change(args) => {
            let mut change = history::ChangeQuery::new(args.reference.clone());
            change.head.clone_from(&args.head);
            change.commit.clone_from(&args.commit);
            let mut query = history::ChangeRowsQuery::new(args.unit.clone(), change);
            query.search.clone_from(&args.search);
            query.states = states(&args.rows);
            query.sort = sort(&args.rows);
            query.limit = Some(args.rows.limit);
            query.cursor.clone_from(&args.rows.cursor);
            query.refresh = args.refresh.refresh;
            let answer = answered(history::query::change(reader, &query))?;
            if json {
                render::json(stdout, &answer)
            } else {
                write!(stdout, "{}", history_text::change(&answer))
            }
        }
        HistoryCommand::Export(args) => {
            let mut query = history::ExportQuery::new(args.out.clone());
            query.units.clone_from(&args.units);
            query.changes.clone_from(&args.changes);
            query.refresh = args.refresh.refresh;
            let index = answered(history::export(reader, &query))?;
            if json {
                render::json(stdout, &index)
            } else {
                write!(stdout, "{}", history_text::exported(&index, &args.out))
            }
        }
    })
}

/// `history refresh` and `history roll` are answered before [`run_history`] is reached.
fn unanswerable() -> std::io::Result<()> {
    Err(std::io::Error::other(
        "history refresh and history roll are answered by their own verbs",
    ))
}

/// The bytes of `source`, or of stdin for `-`.
fn read_input(source: &Path) -> Result<Vec<u8>, String> {
    if source == Path::new("-") {
        let mut text = Vec::new();
        std::io::Read::read_to_end(&mut std::io::stdin().lock(), &mut text)
            .map(|_| text)
            .map_err(|error| format!("stdin: {error}"))
    } else {
        std::fs::read(source).map_err(|error| format!("{}: {error}", source.display()))
    }
}

/// `check --subjects`: read the document, check each subject, and render the answer.
fn run_subjects(
    stdout: &mut impl Write,
    args: &cli::CheckArgs,
    output: Output,
) -> Result<i32, Error> {
    let source = args.subjects.as_deref().unwrap_or(Path::new("-"));
    let text = read_input(source).map_err(|message| Error::Invocation {
        message: format!("cannot read the subjects document: {message}"),
        next: "pass --subjects a readable JSON file, or - with the document on stdin".into(),
    })?;
    let subjects = Subjects::from_json(&text)?;
    let SelectedFiles { files, select } = &args.selected;
    let checked = check_subjects_with(
        &subjects,
        &selection(select),
        files.recursive,
        args.command_output(),
    );
    let mut answer = checked.report.clone();
    let code = answer.exit_code();
    if args.over_only {
        answer.retain_over();
    }
    let written = match output {
        Output::Json => render::json(stdout, &answer),
        Output::Text => render::subjects_text(stdout, &answer),
        Output::Markdown => render::subjects_markdown(stdout, &answer),
    };
    let code = delivered(written, code);
    if let CommandOutput::Captured { .. } = args.command_output() {
        let failed = checked
            .report
            .subjects
            .iter()
            .zip(&checked.output)
            .flat_map(|(subject, kept)| {
                let id = subject.id.as_str();
                subject
                    .report
                    .results
                    .iter()
                    .zip(kept)
                    .map(move |(result, kept)| (Some(id), result, kept))
            });
        print_failure_output(stdout, failed);
    }
    Ok(code)
}

/// After the report, the tails kept of each over or errored budget's command output, on
/// stderr. Stdout is flushed first, so a terminal showing both shows the report first.
fn print_failure_output<'a>(
    stdout: &mut impl Write,
    results: impl Iterator<
        Item = (
            Option<&'a str>,
            &'a onebudgetspec_core::CheckResult,
            &'a onebudgetspec_core::CapturedOutput,
        ),
    >,
) {
    let _ = stdout.flush();
    let mut text = Vec::new();
    // Writing to a Vec cannot fail.
    let _ = render::failure_output(&mut text, results);
    let _ = std::io::stderr().lock().write_all(&text);
}

/// Save the report to `path`, or name the reason on stderr and answer false.
fn saved(report: &MeasuredReport, path: &Path) -> bool {
    let outcome = report.save(path);
    if let Err(error) = &outcome {
        eprintln!(
            "onebudgetspec: cannot save the results to {}: {error}; re-run with a writable --save-results path",
            path.display()
        );
    }
    outcome.is_ok()
}

/// Refuse a `--save-results` path that could never name a file, before anything is measured.
fn refuse_unusable_results_file(path: &Path) -> Result<(), Error> {
    if path.file_name().is_some() && !path.is_dir() {
        return Ok(());
    }
    Err(Error::Invocation {
        message: format!(
            "--save-results {:?} does not name a file",
            path.display().to_string()
        ),
        next: "pass a file path, for example --save-results results/check.json".into(),
    })
}

/// The exit status once the report is written: `outcome` when it was, and `3` (an error)
/// with the reason on stderr when it could not be, because an answer nobody received must
/// never read as a pass.
fn delivered(written: std::io::Result<()>, outcome: i32) -> i32 {
    match written {
        Ok(()) => outcome,
        Err(error) => {
            eprintln!(
                "onebudgetspec: cannot write the report: {error}; re-run with stdout writable, for example redirected to a file"
            );
            exit::ERROR
        }
    }
}

fn selection(args: &cli::SelectArgs) -> Selection {
    Selection {
        ids: args.ids.clone(),
        labels: args.labels.clone(),
        exclude_labels: args.exclude_labels.clone(),
    }
}

fn run_report(
    stdout: &mut impl Write,
    args: &cli::ReportArgs,
    output: Output,
    sources: &Sources,
) -> Result<i32, Error> {
    use onebudgetspec_core::delivery::{
        ExternalReporter, HistoricalFlag, PublishRequest, Reporter,
    };
    use onebudgetspec_core::measured::{self, read_input, result_name};
    let invalid = |message: String| Error::Invocation {
        message,
        next: "provide a valid saved ComparisonInput JSON file".into(),
    };
    let bytes = std::fs::read(&args.input)
        .map_err(|e| invalid(format!("{}: {e}", args.input.display())))?;
    // The settings in force here, the change's own result standing as the project layer, as
    // where its comparison was saved.
    let (input, _) = read_input(&bytes).map_err(invalid)?;
    let settings = config::resolve_for_result(
        sources,
        input.current.analysis.as_ref(),
        &result_name(&input.current),
    )
    .map_err(|error| Error::Invocation {
        message: error.to_string(),
        next: "correct the setting it names".into(),
    })?;
    let mut compared = measured::compare_json(&bytes, &settings.analysis).map_err(invalid)?;
    let markdown = measured::render_markdown(&compared);
    let report = &mut compared.report;
    if let Some(executable) = &args.reporter {
        let request = PublishRequest {
            schema_version: 1,
            destination: args.destination.clone(),
            key: args.key.clone(),
            head_sha: report.current.head_sha.clone(),
            run_id: report.current.run_id.clone(),
            run_url: report.current.run_url.clone(),
            attempt: report.current.attempt,
            markdown,
            flags: report
                .rows
                .iter()
                .filter(|r| r.flag)
                .map(|r| HistoricalFlag {
                    file: r.file.clone(),
                    id: r.id.clone(),
                    sigma_change: r.sigma_change,
                    constant_baseline_change: r.sd == Some(0.0),
                })
                .collect(),
        };
        let delivery = ExternalReporter {
            executable: executable.clone(),
        }
        .publish(&request);
        if let Some(diagnostic) = delivery.diagnostic {
            report.diagnostics.push(diagnostic);
        }
        if !delivery.delivered {
            report
                .diagnostics
                .push("report not delivered; saved comparison remains available offline".into());
        }
    }
    let written = match output {
        Output::Json => render::json(stdout, &compared),
        Output::Markdown => write!(stdout, "{}", measured::render_markdown(&compared)),
        Output::Text => write!(stdout, "{}", measured::render_text(&compared)),
    };
    Ok(delivered(written, compared.exit_code()))
}

#[cfg(test)]
mod sort_tests {
    use clap::ValueEnum;
    use onebudgetspec_core::history::Sort;

    use super::{cli::SortArg, sort_of};

    /// `--sort` offers every order the library has, each by its name, and asks for that one.
    #[test]
    fn every_order_the_library_has_is_offered_by_its_name() {
        let offered: Vec<(String, Sort)> = SortArg::value_variants()
            .iter()
            .map(|arg| {
                let name = arg
                    .to_possible_value()
                    .expect("shown")
                    .get_name()
                    .to_owned();
                (name, sort_of(*arg))
            })
            .collect();
        let held: Vec<(String, Sort)> = Sort::ALL
            .into_iter()
            .map(|sort| (sort.name().to_owned(), sort))
            .collect();
        assert_eq!(offered, held);
    }
}
