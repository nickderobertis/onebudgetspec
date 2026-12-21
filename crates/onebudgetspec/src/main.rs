//! The `onebudgetspec` command line.
//!
//! It parses arguments, calls `onebudgetspec-core` and renders what it returns. Loading,
//! discovery, selection, measurement and the reports are the library's; nothing here
//! decides any of them.

mod cli;
mod render;

use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

use clap::Parser;
use onebudgetspec_core::config::{self, Configuration, Sources};
use onebudgetspec_core::measured::{MeasuredReport, read_figures};
use onebudgetspec_core::{
    CommandOutput, Error, Selection, Subjects, check_subjects_with, exit, load, schema_bundle,
};

use crate::cli::{Cli, Command, ConfigCommand, Output, SelectedFiles};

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
        Command::Check(args) if args.subjects.is_some() => run_subjects(stdout, args, output),
        Command::Check(args) if args.over_only => Err(Error::Invocation {
            message: "--over-only filters a --subjects answer, and no --subjects was given".into(),
            next: "pass --subjects FILE, or drop --over-only".into(),
        }),
        Command::Check(args) => {
            if let Some(path) = &args.save_results {
                refuse_unusable_results_file(path)?;
            }
            let SelectedFiles { files, select } = &args.selected;
            let budgets = load(&files.paths, files.recursive)?;
            let selected = budgets.select(&selection(select))?;
            let checked = selected.check_measured(args.command_output());
            let report = checked.report;
            let saved = args
                .save_results
                .as_deref()
                .is_none_or(|path| saved(&report, path));
            let written = match output {
                Output::Json => render::json(stdout, &report),
                Output::Text | Output::Markdown => render::check_text(stdout, &report.report),
            };
            let code = delivered(written, report.exit_code());
            if let CommandOutput::Captured { .. } = args.command_output() {
                let failed = report.report.results.iter().zip(&checked.output);
                print_failure_output(stdout, failed.map(|(result, kept)| (None, result, kept)));
            }
            Ok(if saved { code } else { exit::ERROR })
        }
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
        Command::Record(args) => run_record(stdout, args, output),
        Command::Config(ConfigCommand::Show) => {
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

/// `record`: read the figures, judge each against its budget, and render and save the
/// report as `check` does.
fn run_record(
    stdout: &mut impl Write,
    args: &cli::RecordArgs,
    output: Output,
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
    let written = match output {
        Output::Json => render::json(stdout, &report),
        Output::Text | Output::Markdown => render::check_text(stdout, &report.report),
    };
    let code = delivered(written, report.exit_code());
    Ok(if saved { code } else { exit::ERROR })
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
