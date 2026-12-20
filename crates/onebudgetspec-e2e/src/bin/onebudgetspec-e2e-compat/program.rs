// A program written against the published onebudgetspec-core 0.3.0, kept as it was
// written. `main.rs` includes it twice, once against that release and once against this
// tree, each under the name `onebudgetspec_core`; it must compile unedited against both and
// answer the same from each.
//
// It builds every public struct of 0.3.0 that can be built by literal, takes each apart
// naming every field, matches every public enum with no catch-all arm, implements the
// public `Reporter` trait, and checks, lists, reports, compares, renders, saves and loads
// through 0.3.0's calls.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use onebudgetspec_core::comparison::{
    BudgetRun, ComparisonInput, ComparisonReport, ComparisonRow, ResultNote, RollingHistory,
    UnavailableBudget, compare_json, validate_history, validate_run,
};
use onebudgetspec_core::delivery::{
    DeliveryResult, ExternalReporter, HistoricalFlag, HistoryEntry, PublishRequest,
    ReportHistory, Reporter,
};
use onebudgetspec_core::{
    Budget, BudgetsFile, CapturedOutput, CheckReport, CheckResult, Checked, CheckedSubjects,
    CommandOutput, Condition, Direction, Discovered, Error, Host, ListReport, ListedBudget,
    LoadedFile, Measure, OutputTail, Selected, Selection, Subject, SubjectReport, Subjects,
    SubjectsReport, Unanswered, Verdict, check_subjects_with, compare, exit, judge, load,
    load_discovered, merge_standing_report, render_markdown, render_text, report,
};
use serde_json::Value;

/// Run one mode: `api`, `load BUDGETS REPORT RUN`, `compare INPUT`, `history FILE`,
/// `check BUDGETS SAVE`, or `report VALUE DETAIL`, the last as a `reported` command.
pub(crate) fn run(args: &[String]) -> Result<String, String> {
    match args {
        [mode] if mode == "api" => Ok(api()),
        [mode, budgets, saved_report, saved_run] if mode == "load" => {
            loaded(Path::new(budgets), Path::new(saved_report), Path::new(saved_run))
        }
        [mode, input] if mode == "compare" => compared(Path::new(input)),
        [mode, file] if mode == "history" => history(Path::new(file)),
        [mode, budgets, save] if mode == "check" => checked(Path::new(budgets), Path::new(save)),
        [mode, value, detail] if mode == "report" => {
            let value: f64 = value.parse().map_err(|_| format!("{value} is not a number"))?;
            report(value, Some(detail))
                .map(|written| format!("{written}\n"))
                .map_err(|error| error.to_string())
        }
        _ => Err(format!("no such mode: {args:?}")),
    }
}

fn host() -> Host {
    let mut conditions = BTreeMap::new();
    conditions.insert("runner".to_owned(), "large".to_owned());
    Host {
        load1: Some(1.5),
        cpus: 8,
        mem_available_mib: Some(4096),
        conditions,
    }
}

fn result() -> CheckResult {
    let at = chrono::DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z")
        .map(|at| at.with_timezone(&chrono::Utc))
        .unwrap_or_default();
    CheckResult {
        id: "gate-time".into(),
        file: "budgets.yaml".into(),
        labels: vec!["ci".into()],
        unit: "seconds".into(),
        direction: Direction::Max,
        threshold: 10.0,
        verdict: Verdict::Within,
        actual: Some(8.0),
        headroom: Some(2.0),
        headroom_percent: Some(20.0),
        detail: None,
        error: None,
        started_at: at,
        ended_at: at,
        host: host(),
    }
}

fn budget() -> Budget {
    Budget {
        id: "gate-time".into(),
        description: Some("the gate".into()),
        labels: vec!["ci".into()],
        measure: Measure::Elapsed,
        command: vec!["node".into(), "gate.js".into()],
        unit: "seconds".into(),
        direction: Direction::Max,
        threshold: 10.0,
        timeout_seconds: Some(60),
    }
}

fn listed() -> ListedBudget {
    ListedBudget {
        id: "gate-time".into(),
        file: "budgets.yaml".into(),
        description: None,
        labels: vec!["ci".into()],
        measure: Measure::Elapsed,
        command: vec!["node".into(), "gate.js".into()],
        unit: "seconds".into(),
        direction: Direction::Max,
        threshold: 10.0,
        timeout_seconds: None,
    }
}

fn run_of(head: &str, actual: f64) -> BudgetRun {
    let mut result = result();
    let (verdict, headroom, percent) = judge(Direction::Max, 10.0, actual);
    result.actual = Some(actual);
    result.verdict = verdict;
    result.headroom = Some(headroom);
    result.headroom_percent = percent;
    BudgetRun {
        schema_version: 1,
        repository: "example/widgets".into(),
        head_sha: head.into(),
        base_ref: "main".into(),
        run_id: format!("run-{head}"),
        run_url: format!("https://ci.example.test/{head}"),
        attempt: 1,
        completed_at: "2026-01-02T03:04:05Z".into(),
        catalog: vec![
            listed(),
            ListedBudget {
                id: "absent".into(),
                ..listed()
            },
        ],
        results: CheckReport {
            schema_version: 1,
            results: vec![result],
        },
        unavailable: vec![UnavailableBudget {
            file: "budgets.yaml".into(),
            id: "absent".into(),
            reason: "not measured".into(),
        }],
        enforcement_exclude_labels: Vec::new(),
        result_notes: vec![ResultNote {
            file: "budgets.yaml".into(),
            id: "gate-time".into(),
            note: "a note".into(),
        }],
    }
}

/// A reporter of the caller's own, through the public trait.
struct Recording {
    url: String,
}

impl Reporter for Recording {
    fn publish(&self, request: &PublishRequest) -> DeliveryResult {
        DeliveryResult {
            delivered: !request.markdown.is_empty(),
            url: Some(self.url.clone()),
            diagnostic: None,
        }
    }
}

fn verdict_name(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Within => "within",
        Verdict::Over => "over",
        Verdict::Error => "error",
    }
}

fn direction_name(direction: Direction) -> &'static str {
    match direction {
        Direction::Max => "max",
        Direction::Min => "min",
    }
}

fn measure_name(measure: Measure) -> &'static str {
    match measure {
        Measure::Elapsed => "elapsed",
        Measure::Reported => "reported",
    }
}

fn output_name(output: CommandOutput) -> String {
    match output {
        CommandOutput::Captured {
            still_measuring_every,
        } => format!("captured every {}s", still_measuring_every.as_secs()),
        CommandOutput::Streamed => "streamed".into(),
    }
}

fn error_name(error: &Error) -> String {
    match error {
        Error::Invocation { message, next } => format!("invocation: {message}; {next}"),
        Error::Invalid { problems } => format!("invalid: {}", problems.join("; ")),
    }
}

/// Build, take apart and match every public type, and print what each holds.
fn api() -> String {
    let mut out = String::new();
    api_reports(&mut out);
    api_checked(&mut out);
    api_files(&mut out);
    api_comparison(&mut out);
    api_delivery(&mut out);
    api_subjects(&mut out);
    out
}

fn api_reports(out: &mut String) {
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
    } = result();
    let Host {
        load1,
        cpus,
        mem_available_mib,
        conditions,
    } = host;
    let _ = writeln!(
        out,
        "result {id} {file} {labels:?} {unit} {} {threshold} {} {actual:?} {headroom:?} {headroom_percent:?} {detail:?} {error:?} {started_at} {ended_at} {load1:?} {cpus} {mem_available_mib:?} {conditions:?}",
        direction_name(direction),
        verdict_name(verdict),
    );
    let CheckReport {
        schema_version,
        results,
    } = CheckReport {
        schema_version: 1,
        results: vec![result()],
    };
    let ListReport {
        schema_version: list_version,
        budgets,
    } = ListReport {
        schema_version: 1,
        budgets: vec![listed()],
    };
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
    } = budgets[0].clone();
    let _ = writeln!(
        out,
        "report {schema_version} {} list {list_version} {id} {file} {description:?} {labels:?} {} {command:?} {unit} {} {threshold} {timeout_seconds:?}",
        results.len(),
        measure_name(measure),
        direction_name(direction),
    );
}

fn api_checked(out: &mut String) {
    let tail = OutputTail {
        text: "tail".into(),
        dropped_bytes: 3,
    };
    let Checked { report, output } = Checked {
        report: CheckReport {
            schema_version: 1,
            results: vec![result()],
        },
        output: vec![CapturedOutput {
            id: "gate-time".into(),
            file: "budgets.yaml".into(),
            stdout: tail.clone(),
            stderr: tail,
        }],
    };
    let CapturedOutput {
        id,
        file,
        stdout,
        stderr,
    } = output[0].clone();
    let OutputTail { text, dropped_bytes } = stdout;
    let _ = writeln!(
        out,
        "checked {} exit {} {id} {file} {text} {dropped_bytes} {}",
        report.results.len(),
        report.exit_code(),
        stderr.text,
    );
    for output in [
        CommandOutput::Streamed,
        CommandOutput::Captured {
            still_measuring_every: Duration::from_secs(30),
        },
    ] {
        let _ = writeln!(out, "output {}", output_name(output));
    }
    let _ = writeln!(
        out,
        "exits {} {} {} {}",
        exit::WITHIN,
        exit::OVER,
        exit::INVALID,
        exit::ERROR
    );
}

fn api_files(out: &mut String) {
    let BudgetsFile {
        schema_version,
        conditions,
        budgets,
    } = BudgetsFile {
        schema_version: 1,
        conditions: vec![Condition {
            name: "runner".into(),
            command: vec!["node".into(), "-p".into(), "1".into()],
        }],
        budgets: vec![budget()],
    };
    let Condition { name, command } = conditions[0].clone();
    let Budget {
        id,
        description,
        labels,
        measure,
        command: budget_command,
        unit,
        direction,
        threshold,
        timeout_seconds,
    } = budgets[0].clone();
    let _ = writeln!(
        out,
        "file {schema_version} {name} {command:?} {id} {description:?} {labels:?} {} {budget_command:?} {unit} {} {threshold} {timeout_seconds:?}",
        measure_name(measure),
        direction_name(direction),
    );
    let loaded = LoadedFile {
        path: PathBuf::from("budgets.yaml"),
        display: "budgets.yaml".into(),
        dir: PathBuf::from("."),
        contents: BudgetsFile {
            schema_version: 1,
            conditions: Vec::new(),
            budgets: vec![budget()],
        },
    };
    let Selected { file, budget } = Selected {
        file: &loaded,
        budget: &loaded.contents.budgets[0],
    };
    let LoadedFile {
        path,
        display,
        dir,
        contents,
    } = file.clone();
    let Discovered {
        path: discovered,
        display: shown,
    } = Discovered {
        path: path.clone(),
        display: display.clone(),
    };
    let Selection {
        ids,
        labels,
        exclude_labels,
    } = Selection {
        ids: vec![budget.id.clone()],
        labels: Vec::new(),
        exclude_labels: Vec::new(),
    };
    let _ = writeln!(
        out,
        "loaded {} {display} {} {} {} {shown} {ids:?} {labels:?} {exclude_labels:?}",
        path.display(),
        dir.display(),
        contents.budgets.len(),
        discovered.display(),
    );
    let missing = load_discovered(vec![Discovered {
        path: PathBuf::from("no-such-directory/budgets.yaml"),
        display: "missing.yaml".into(),
    }]);
    if let Err(error) = missing {
        let _ = writeln!(out, "refused {} exit {}", error_name(&error), error.exit_code());
    }
}

fn api_comparison(out: &mut String) {
    let input = ComparisonInput {
        schema_version: 1,
        current: run_of("cccc", 14.0),
        baseline: ["aaaa", "bbbb", "dddd", "eeee", "ffff"]
            .iter()
            .zip([8.0, 8.5, 7.5, 8.0, 8.25])
            .map(|(head, actual)| run_of(head, actual))
            .collect(),
    };
    let ComparisonInput {
        schema_version,
        current,
        baseline,
    } = input.clone();
    let BudgetRun {
        schema_version: run_version,
        repository,
        head_sha,
        base_ref,
        run_id,
        run_url,
        attempt,
        completed_at,
        catalog,
        results,
        unavailable,
        enforcement_exclude_labels,
        result_notes,
    } = current;
    let UnavailableBudget { file, id, reason } = unavailable[0].clone();
    let ResultNote {
        file: note_file,
        id: note_id,
        note,
    } = result_notes[0].clone();
    let _ = writeln!(
        out,
        "run {schema_version} {run_version} {repository} {head_sha} {base_ref} {run_id} {run_url} {attempt} {completed_at} {} {} {file} {id} {reason} {enforcement_exclude_labels:?} {note_file} {note_id} {note} baseline {}",
        catalog.len(),
        results.results.len(),
        baseline.len(),
    );
    let compared = compare(&input);
    let ComparisonReport {
        schema_version,
        current,
        rows,
        diagnostics,
    } = compared.clone();
    let ComparisonRow {
        file,
        id,
        unit,
        direction,
        threshold,
        current: value,
        verdict,
        baseline_n,
        mean,
        sd,
        percent_change,
        sigma_change,
        flag,
        unavailable,
    } = rows[0].clone();
    let _ = writeln!(
        out,
        "compared {schema_version} {} {file} {id} {unit} {} {threshold} {value:?} {} {baseline_n} {mean:?} {sd:?} {percent_change:?} {sigma_change:?} {flag} {unavailable:?} {diagnostics:?} exit {}",
        current.head_sha,
        direction_name(direction),
        verdict.map_or("none", verdict_name),
        compared.exit_code(),
    );
    let _ = writeln!(out, "{}", render_text(&compared));
    let _ = writeln!(out, "{}", render_markdown(&compared));
    let history = RollingHistory {
        schema_version: 1,
        repository: "example/widgets".into(),
        base_ref: "main".into(),
        runs: input.baseline,
    };
    let RollingHistory {
        schema_version,
        repository,
        base_ref,
        runs,
    } = history.clone();
    let _ = writeln!(
        out,
        "history {schema_version} {repository} {base_ref} {} {:?}",
        runs.len(),
        validate_history(&history)
    );
}

fn api_delivery(out: &mut String) {
    let flag = HistoricalFlag {
        file: "budgets.yaml".into(),
        id: "gate-time".into(),
        sigma_change: Some(2.5),
        constant_baseline_change: false,
    };
    let request = PublishRequest {
        schema_version: 1,
        destination: "pr-7".into(),
        key: "budgets".into(),
        head_sha: "cccc".into(),
        run_id: "run-cccc".into(),
        run_url: "https://ci.example.test/cccc".into(),
        markdown: "# Budget check passed\n".into(),
        attempt: 1,
        flags: vec![flag],
    };
    let PublishRequest {
        schema_version,
        destination,
        key,
        head_sha,
        run_id,
        run_url,
        markdown,
        attempt,
        flags,
    } = request.clone();
    let HistoricalFlag {
        file,
        id,
        sigma_change,
        constant_baseline_change,
    } = flags[0].clone();
    let _ = writeln!(
        out,
        "request {schema_version} {destination} {key} {head_sha} {run_id} {run_url} {} {attempt} {file} {id} {sigma_change:?} {constant_baseline_change}",
        markdown.trim(),
    );
    let reporters: [&dyn Reporter; 2] = [
        &Recording {
            url: "https://reports.example.test/1".into(),
        },
        &ExternalReporter {
            executable: PathBuf::from("no-such-reporter-program"),
        },
    ];
    for reporter in reporters {
        let DeliveryResult {
            delivered,
            url,
            diagnostic,
        } = reporter.publish(&request);
        let _ = writeln!(
            out,
            "delivered {delivered} {url:?} {}",
            diagnostic.is_some()
        );
    }
    let ReportHistory {
        schema_version,
        entries,
        omitted_heads,
    } = ReportHistory {
        schema_version: 1,
        entries: vec![HistoryEntry {
            head_sha: "bbbb".into(),
            run_id: "run-bbbb".into(),
            run_url: "https://ci.example.test/bbbb".into(),
            attempt: 1,
            flags: Vec::new(),
        }],
        omitted_heads: 0,
    };
    let HistoryEntry {
        head_sha,
        run_id,
        run_url,
        attempt,
        flags,
    } = entries[0].clone();
    let _ = writeln!(
        out,
        "report-history {schema_version} {omitted_heads} {head_sha} {run_id} {run_url} {attempt} {}",
        flags.len()
    );
    let _ = writeln!(out, "{}", merge_standing_report(None, &request, 65_536));
}

fn api_subjects(out: &mut String) {
    let subjects = Subjects {
        schema_version: 1,
        subjects: vec![Subject {
            id: "missing".into(),
            directory: "no-such-directory".into(),
            env: BTreeMap::new(),
            files: vec!["budgets.yaml".into()],
            context: Value::Null,
        }],
    };
    let Subjects {
        schema_version,
        subjects: listed,
    } = subjects.clone();
    let Subject {
        id,
        directory,
        env,
        files,
        context,
    } = listed[0].clone();
    let CheckedSubjects { report, output } = check_subjects_with(
        &subjects,
        &Selection::default(),
        false,
        CommandOutput::Streamed,
    );
    let SubjectsReport {
        schema_version: answer_version,
        subjects: answered,
        unanswered,
    } = report.clone();
    let Unanswered {
        id: unanswered_id,
        context: unanswered_context,
        reason,
    } = unanswered[0].clone();
    let SubjectReport {
        id: built,
        context: built_context,
        report: built_report,
    } = SubjectReport {
        id: "built".into(),
        context: Value::Null,
        report: CheckReport {
            schema_version: 1,
            results: Vec::new(),
        },
    };
    let _ = writeln!(
        out,
        "subjects {schema_version} {id} {directory} {env:?} {files:?} {context} {answer_version} {} {} {unanswered_id} {unanswered_context} {} {built} {built_context} {} exit {}",
        answered.len(),
        output.len(),
        reason.contains("no-such-directory"),
        built_report.results.len(),
        report.exit_code(),
    );
}

/// Load a budgets file, a saved check report and a saved run, and print what each holds as
/// 0.3.0's types read it.
fn loaded(budgets: &Path, saved_report: &Path, saved_run: &Path) -> Result<String, String> {
    let mut out = String::new();
    let loaded = load(&[budgets.to_path_buf()], false).map_err(|error| error_name(&error))?;
    let contents = &loaded.files()[0].contents;
    let _ = writeln!(
        out,
        "budgets {}",
        serde_json::to_string(contents).map_err(|error| error.to_string())?
    );
    let list = loaded.all().list_report();
    let _ = writeln!(
        out,
        "list {}",
        serde_json::to_string(&list).map_err(|error| error.to_string())?
    );
    let text = std::fs::read(saved_report).map_err(|error| error.to_string())?;
    let report: CheckReport = serde_json::from_slice(&text).map_err(|error| error.to_string())?;
    let _ = writeln!(
        out,
        "report exit {} {}",
        report.exit_code(),
        serde_json::to_string(&report).map_err(|error| error.to_string())?
    );
    let text = std::fs::read(saved_run).map_err(|error| error.to_string())?;
    let run: BudgetRun = serde_json::from_slice(&text).map_err(|error| error.to_string())?;
    let _ = writeln!(
        out,
        "run {:?} {}",
        validate_run(&run),
        serde_json::to_string(&run).map_err(|error| error.to_string())?
    );
    Ok(out)
}

/// Compare a saved comparison input and render it every way.
fn compared(input: &Path) -> Result<String, String> {
    let text = std::fs::read(input).map_err(|error| error.to_string())?;
    let report = compare_json(&text)?;
    Ok(format!(
        "exit {}\n{}\n{}\n{}\n",
        report.exit_code(),
        serde_json::to_string(&report).map_err(|error| error.to_string())?,
        render_text(&report),
        render_markdown(&report)
    ))
}

/// Load a saved rolling history and validate it.
fn history(file: &Path) -> Result<String, String> {
    let text = std::fs::read(file).map_err(|error| error.to_string())?;
    let history: RollingHistory =
        serde_json::from_slice(&text).map_err(|error| error.to_string())?;
    Ok(format!(
        "history {:?} {}\n",
        validate_history(&history),
        serde_json::to_string(&history).map_err(|error| error.to_string())?
    ))
}

/// Check every budget of a file, save the report, and print each verdict and value.
fn checked(budgets: &Path, save: &Path) -> Result<String, String> {
    let loaded = load(&[budgets.to_path_buf()], false).map_err(|error| error_name(&error))?;
    let selected = loaded
        .select(&Selection::default())
        .map_err(|error| error_name(&error))?;
    let Checked { report, output } = selected.check_with(CommandOutput::Captured {
        still_measuring_every: Duration::from_secs(30),
    });
    report.save(save).map_err(|error| error.to_string())?;
    let saved: CheckReport = serde_json::from_slice(
        &std::fs::read(save).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    let mut out = format!("exit {} kept {}\n", saved.exit_code(), output.len());
    for result in &saved.results {
        let _ = writeln!(
            out,
            "{} {} {:?} {:?} {:?} {:?}",
            result.id,
            verdict_name(result.verdict),
            result.actual,
            result.headroom,
            result.detail,
            result.error
        );
    }
    Ok(out)
}
