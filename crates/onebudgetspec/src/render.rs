//! Rendering what the library returns: JSON for a program, and for a person text that
//! opens with the verdict and what failed it.

use std::fmt::Write as _;
use std::io::{self, Write};

use onebudgetspec_core::text::{self, one_line};
use onebudgetspec_core::{
    CapturedOutput, CheckReport, CheckResult, Host, ListReport, OutputTail, SubjectsReport,
    UNKNOWN, Verdict,
};
use serde::Serialize;

/// One JSON document, then a newline.
pub fn json(out: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    let text = serde_json::to_string_pretty(value).map_err(io::Error::other)?;
    writeln!(out, "{text}")
}

/// The lines of a result's detail kept under it in text output.
const DETAIL_LINES: usize = 10;

/// The characters of each detail line kept in text output.
const DETAIL_LINE_CHARS: usize = 200;

/// The lines of each stream of a failed budget's command output printed after the report.
const OUTPUT_TAIL_LINES: usize = 20;

/// The text report: the opening [`opening`] writes, then a blank line and each result as
/// [`result_text`] writes it, in file order.
pub fn check_text(out: &mut impl Write, report: &CheckReport) -> io::Result<()> {
    let results: Vec<_> = report.results.iter().map(|result| (None, result)).collect();
    write!(out, "{}", opening(&results, 0))?;
    for result in &report.results {
        writeln!(out)?;
        write!(out, "{}", result_text(result))?;
    }
    Ok(())
}

/// [`opening`] over every subject's results, then per subject `subject <id>: <counts>` and
/// its results as [`result_text`] writes them, indented by two spaces; then
/// `subject <id>: unanswered — <reason>` for each subject that could not be checked.
pub fn subjects_text(out: &mut impl Write, answer: &SubjectsReport) -> io::Result<()> {
    let results: Vec<_> = answer
        .subjects
        .iter()
        .flat_map(|subject| {
            let id = subject.id.as_str();
            subject
                .report
                .results
                .iter()
                .map(move |result| (Some(id), result))
        })
        .collect();
    write!(out, "{}", opening(&results, answer.unanswered.len()))?;
    for subject in &answer.subjects {
        writeln!(
            out,
            "\nsubject {}: {}",
            subject.id,
            counts(&subject.report.results)
        )?;
        for result in &subject.report.results {
            for line in result_text(result).lines() {
                writeln!(out, "  {line}")?;
            }
        }
    }
    if !answer.unanswered.is_empty() {
        writeln!(out)?;
    }
    for unanswered in &answer.unanswered {
        writeln!(
            out,
            "subject {}: unanswered — {}",
            unanswered.id,
            one_line(&unanswered.reason)
        )?;
    }
    Ok(())
}

/// The overall verdict, `check failed: ...` or `check passed: ...`, and then every over and
/// errored result, by subject when it has one, with its value against its limit or its
/// error.
fn opening(results: &[(Option<&str>, &CheckResult)], unanswered: usize) -> String {
    let failing: Vec<_> = results
        .iter()
        .filter(|(_, result)| result.verdict != Verdict::Within)
        .collect();
    let subjects = {
        let mut ids: Vec<_> = results.iter().filter_map(|(subject, _)| *subject).collect();
        ids.dedup();
        ids.len()
    };
    let among = if results.iter().any(|(subject, _)| subject.is_some()) {
        format!(
            "{} {} in {subjects} {}",
            results.len(),
            plural(results.len(), "budget"),
            plural(subjects, "subject")
        )
    } else {
        format!("{} {}", results.len(), plural(results.len(), "budget"))
    };
    let mut line = if failing.is_empty() {
        if results.is_empty() {
            "check passed: no budget was measured".to_owned()
        } else if results.len() == 1 {
            format!("check passed: {among}, within its limit")
        } else {
            format!("check passed: all {among} within their limits")
        }
    } else {
        let over = failing
            .iter()
            .filter(|(_, result)| result.verdict == Verdict::Over)
            .count();
        let errors = failing.len() - over;
        format!(
            "check failed: {} of {among} {} it ({over} over, {errors} {})",
            failing.len(),
            if failing.len() == 1 { "fails" } else { "fail" },
            plural(errors, "error")
        )
    };
    if unanswered > 0 {
        let _ = write!(
            line,
            "; {unanswered} {} unanswered",
            plural(unanswered, "subject")
        );
    }
    line.push('\n');
    for (subject, result) in failing {
        let at = subject.map_or_else(String::new, |subject| format!(" in subject {subject}"));
        let _ = writeln!(
            line,
            "  {:<6} {}{at}: {}",
            result.verdict.as_str(),
            result.id,
            outcome(result)
        );
    }
    line
}

/// `<n> over, <n> error, <n> within`, leaving out what is zero.
fn counts(results: &[CheckResult]) -> String {
    let parts: Vec<String> = [Verdict::Over, Verdict::Error, Verdict::Within]
        .into_iter()
        .filter_map(|verdict| {
            let count = results.iter().filter(|r| r.verdict == verdict).count();
            (count > 0).then(|| format!("{count} {}", verdict.as_str()))
        })
        .collect();
    if parts.is_empty() {
        "no results".to_owned()
    } else {
        parts.join(", ")
    }
}

/// A measured result's value, limit and distance from it; an errored one's error.
fn outcome(result: &CheckResult) -> String {
    match (result.verdict, result.actual) {
        (Verdict::Within | Verdict::Over, Some(actual)) => {
            text::against_limit(result.direction, result.threshold, actual, &result.unit)
        }
        _ => one_line(result.error.as_deref().unwrap_or("no value was measured")),
    }
}

/// One result: `<verdict> <id>: <outcome>`, then `  host: <readings>`, then for an over or
/// errored result its detail, indented by four spaces and cut as [`detail_lines`] cuts it.
fn result_text(result: &CheckResult) -> String {
    let mut text = format!(
        "{:<6} {}: {}\n  host: {}\n",
        result.verdict.as_str(),
        result.id,
        outcome(result),
        host(&result.host)
    );
    if result.verdict != Verdict::Within {
        for line in detail_lines(result.detail.as_deref().unwrap_or_default()) {
            let _ = writeln!(text, "    {line}");
        }
    }
    text
}

/// A detail's first [`DETAIL_LINES`] lines, each cut to [`DETAIL_LINE_CHARS`] characters,
/// then, when anything was cut, one line saying how much and where all of it is.
fn detail_lines(detail: &str) -> Vec<String> {
    let lines: Vec<&str> = detail.lines().collect();
    let mut cut_chars = 0;
    let mut kept: Vec<String> = lines
        .iter()
        .take(DETAIL_LINES)
        .map(|line| {
            let count = line.chars().count();
            if count <= DETAIL_LINE_CHARS {
                (*line).to_owned()
            } else {
                cut_chars += count - DETAIL_LINE_CHARS;
                let mut cut: String = line.chars().take(DETAIL_LINE_CHARS).collect();
                cut.push('…');
                cut
            }
        })
        .collect();
    let cut_lines = lines.len().saturating_sub(DETAIL_LINES);
    let mut parts = Vec::new();
    if cut_lines > 0 {
        parts.push(format!(
            "{} more {}",
            text::count(cut_lines as u64),
            plural(cut_lines, "line")
        ));
    }
    if cut_chars > 0 {
        parts.push(format!(
            "{} {} from long lines",
            text::count(cut_chars as u64),
            plural(cut_chars, "character")
        ));
    }
    if !parts.is_empty() {
        kept.push(format!(
            "… detail cut: {} left out; --json and --save-results hold all of it",
            parts.join(" and ")
        ));
    }
    kept
}

/// After the report: for each over or errored result, a blank line, `onebudgetspec: output of <verdict>
/// budget <id> (<file>)`, by subject when it has one, then the last [`OUTPUT_TAIL_LINES`]
/// lines of each stream its command wrote, under a line saying how many earlier bytes were
/// left out, or a line saying it wrote nothing.
pub fn failure_output<'a>(
    out: &mut impl Write,
    results: impl Iterator<Item = (Option<&'a str>, &'a CheckResult, &'a CapturedOutput)>,
) -> io::Result<()> {
    for (subject, result, kept) in results {
        if result.verdict == Verdict::Within {
            continue;
        }
        let at = subject.map_or_else(String::new, |subject| format!(" in subject {subject}"));
        writeln!(
            out,
            "\nonebudgetspec: output of {} budget {}{at} ({}):",
            result.verdict.as_str(),
            result.id,
            result.file
        )?;
        let streams = [("stdout", &kept.stdout), ("stderr", &kept.stderr)];
        if streams.iter().all(|(_, tail)| tail.text.is_empty()) {
            writeln!(out, "  (it wrote nothing)")?;
        }
        for (name, tail) in streams {
            if tail.text.is_empty() {
                continue;
            }
            let (lines, left_out) = last_lines(tail);
            if left_out == 0 {
                writeln!(out, "  {name}:")?;
            } else {
                writeln!(
                    out,
                    "  {name}, last {} {}; {} earlier {} left out (--stream-output prints all of it live):",
                    lines.len(),
                    plural(lines.len(), "line"),
                    text::count(left_out),
                    plural(usize::try_from(left_out).unwrap_or(usize::MAX), "byte")
                )?;
            }
            for line in lines {
                writeln!(out, "    {line}")?;
            }
        }
    }
    Ok(())
}

/// The last [`OUTPUT_TAIL_LINES`] whole lines of `tail`, and how many bytes the command
/// wrote before them. A line the kept bytes start inside of is left out too.
fn last_lines(tail: &OutputTail) -> (Vec<&str>, u64) {
    let mut text = tail.text.as_str();
    let mut left_out = tail.dropped_bytes;
    if left_out > 0
        && let Some((partial, rest)) = text.split_once('\n')
    {
        left_out += partial.len() as u64 + 1;
        text = rest;
    }
    let lines: Vec<&str> = text.lines().collect();
    let skip = lines.len().saturating_sub(OUTPUT_TAIL_LINES);
    left_out += lines[..skip]
        .iter()
        .map(|line| line.len() as u64 + 1)
        .sum::<u64>();
    (lines[skip..].to_vec(), left_out)
}

/// One section per checked subject, each a table of its results, then one listing every
/// subject that could not be checked, with its reason; all after a heading saying whether
/// the check failed or passed and a list of every over and errored budget by subject.
pub fn subjects_markdown(out: &mut impl Write, answer: &SubjectsReport) -> io::Result<()> {
    let results: Vec<_> = answer
        .subjects
        .iter()
        .flat_map(|subject| {
            let id = subject.id.as_str();
            subject
                .report
                .results
                .iter()
                .map(move |result| (id, result))
        })
        .collect();
    let failing: Vec<_> = results
        .iter()
        .filter(|(_, result)| result.verdict != Verdict::Within)
        .collect();
    let opening = opening(
        &results
            .iter()
            .map(|(subject, result)| (Some(*subject), *result))
            .collect::<Vec<_>>(),
        answer.unanswered.len(),
    );
    let summary = opening.lines().next().unwrap_or_default();
    let (heading, rest) = summary.split_once(": ").unwrap_or((summary, ""));
    writeln!(out, "# Budget {heading}\n")?;
    writeln!(out, "{}.", capitalized(rest))?;
    if !failing.is_empty() {
        writeln!(out)?;
    }
    for (subject, result) in failing {
        writeln!(
            out,
            "- **{}** `{}` in subject `{}`: {}",
            result.verdict.as_str(),
            code(&result.id),
            code(subject),
            cell(&outcome(result))
        )?;
    }
    for subject in &answer.subjects {
        writeln!(out, "\n## Subject `{}`\n", code(&subject.id))?;
        if subject.report.results.is_empty() {
            writeln!(out, "No results.")?;
            continue;
        }
        writeln!(out, "| Verdict | Budget | Value | Limit | From the limit |")?;
        writeln!(out, "| --- | --- | --- | --- | --- |")?;
        for result in &subject.report.results {
            let unit = &result.unit;
            let (value, from) = match (result.verdict, result.actual) {
                (Verdict::Within | Verdict::Over, Some(actual)) => (
                    text::amount(actual, unit),
                    text::distance(result.direction, result.threshold, actual, unit),
                ),
                _ => ("—".to_owned(), outcome(result)),
            };
            writeln!(
                out,
                "| {} | `{}` | {} | {} | {} |",
                result.verdict.as_str(),
                code(&result.id),
                cell(&value),
                cell(&text::limit(result.direction, result.threshold, unit)),
                cell(&from),
            )?;
        }
    }
    if !answer.unanswered.is_empty() {
        writeln!(out, "\n## Unanswered\n")?;
        for unanswered in &answer.unanswered {
            writeln!(
                out,
                "- `{}`: {}",
                code(&unanswered.id),
                cell(&unanswered.reason)
            )?;
        }
    }
    Ok(())
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// `text` safe inside a table cell or a list item: one line, with `|` escaped.
fn cell(text: &str) -> String {
    one_line(text).replace('|', "\\|")
}

/// `text` safe inside an inline code span.
fn code(text: &str) -> String {
    cell(text).replace('`', "'")
}

/// `load <l> on <n> CPUs, <m> MiB available`, then `;` and each condition as `name=value`.
fn host(host: &Host) -> String {
    let mut line = format!(
        "load {} on {} {}, {}",
        host.load1.map_or_else(|| UNKNOWN.to_owned(), text::figure),
        host.cpus,
        if host.cpus == 1 { "CPU" } else { "CPUs" },
        host.mem_available_mib.map_or_else(
            || format!("available memory {UNKNOWN}"),
            |mib| format!("{} MiB available", text::count(mib))
        )
    );
    if !host.conditions.is_empty() {
        line.push(';');
    }
    for (name, value) in &host.conditions {
        let _ = write!(line, " {name}={}", one_line(value));
    }
    line
}

fn plural(count: usize, noun: &str) -> String {
    if count == 1 {
        noun.to_owned()
    } else {
        format!("{noun}s")
    }
}

/// One line per budget: `<id> (<file>): <measure> <direction> <threshold> <unit>`, with
/// its labels when it has any.
pub fn list_text(out: &mut impl Write, report: &ListReport) -> io::Result<()> {
    for budget in &report.budgets {
        let mut line = format!(
            "{} ({}): {} {} {} {}",
            budget.id,
            budget.file,
            budget.measure.as_str(),
            budget.direction.as_str(),
            budget.threshold,
            budget.unit
        );
        if !budget.labels.is_empty() {
            let _ = write!(line, " [{}]", budget.labels.join(", "));
        }
        writeln!(out, "{line}")?;
    }
    Ok(())
}

/// One line for a refreshed unit: the runs held, the requests made and charged, and the
/// changes found and still waiting.
pub fn refreshed_line(unit: &onebudgetspec_core::history::Refreshed) -> String {
    use std::fmt::Write as _;
    let mut line = format!(
        "{}: {} base run(s) held; {} request(s), {} charged",
        unit.repository,
        unit.runs,
        unit.cost.requests(),
        unit.cost.charged()
    );
    if !unit.found.is_empty() {
        let _ = write!(line, "; found results of {}", unit.found.join(", "));
    }
    if !unit.waiting.is_empty() {
        let _ = write!(line, "; still waiting for {}", unit.waiting.join(", "));
    }
    line.push('\n');
    line
}

/// What a base push's rolling entry holds, in one line.
pub fn rolled_line(unit: &str, rolled: &onebudgetspec_core::history::RolledPush) -> String {
    let head = rolled
        .update
        .head_sha
        .get(..12)
        .unwrap_or(&rolled.update.head_sha);
    if rolled.checkpoint.is_some() {
        return format!("{unit}: a new checkpoint at {head}\n");
    }
    let commits = rolled
        .update
        .rolled
        .as_ref()
        .map_or(0, |rolled| rolled.commits.len());
    format!(
        "{unit}: {commits} base commit(s) since the newest checkpoint, through {head}, {} with saved results\n",
        rolled.update.pushes()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An errored result, as the report spells it, carrying `detail`. The engine attaches
    /// no detail to an error result, so no real run can produce one.
    fn errored(detail: Option<&str>) -> CheckReport {
        serde_json::from_value(serde_json::json!({
            "schema_version": 1,
            "results": [{
                "id": "broken",
                "file": "budgets.yaml",
                "labels": [],
                "unit": "requests",
                "direction": "max",
                "threshold": 1.0,
                "verdict": "error",
                "actual": null,
                "headroom": null,
                "headroom_percent": null,
                "detail": detail,
                "error": "node exited with status 5",
                "started_at": "1970-01-01T00:00:00Z",
                "ended_at": "1970-01-01T00:00:00Z",
                "host": { "load1": 0.5, "cpus": 2, "mem_available_mib": null, "conditions": {} },
            }],
        }))
        .expect("a valid check report")
    }

    fn text(report: &CheckReport) -> String {
        let mut out = Vec::new();
        check_text(&mut out, report).unwrap();
        String::from_utf8(out).unwrap()
    }

    const OPENING: &str = "check failed: 1 of 1 budget fails it (0 over, 1 error)\n  error  broken: node exited with status 5\n\n";
    const LINE: &str = "error  broken: node exited with status 5\n  host: load 0.50 on 2 CPUs, available memory unknown\n";

    #[test]
    fn an_error_results_detail_follows_its_lines_indented() {
        assert_eq!(
            text(&errored(Some("retried twice\nthen gave up"))),
            format!("{OPENING}{LINE}    retried twice\n    then gave up\n")
        );
    }

    #[test]
    fn an_error_result_without_detail_is_its_lines_alone() {
        assert_eq!(text(&errored(None)), format!("{OPENING}{LINE}"));
        assert_eq!(text(&errored(Some(""))), format!("{OPENING}{LINE}"));
    }

    #[test]
    fn a_cut_tail_leaves_out_its_partial_first_line_and_counts_it() {
        let tail = OutputTail {
            text: "artial\nwhole one\nwhole two\n".to_owned(),
            dropped_bytes: 10,
        };
        assert_eq!(last_lines(&tail), (vec!["whole one", "whole two"], 17));
        let whole = OutputTail {
            text: "one\ntwo".to_owned(),
            dropped_bytes: 0,
        };
        assert_eq!(last_lines(&whole), (vec!["one", "two"], 0));
    }
}
