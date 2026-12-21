//! The budget report as plain text for a log: the verdict first, then the enforced budgets
//! failing the check, then everything that does not fail it, then the diagnostics.

use super::judged::{Judgements, NoteKind};
use super::{ComparisonReport, ComparisonRow, short_sha};
use crate::text::{against_limit, amount, figure, one_line};
use crate::{CheckResult, Verdict};
use std::fmt::Write;

/// Render `report` as plain text: no Markdown, HTML or terminal escapes, ending with a
/// newline.
///
/// The first line states whether the check failed or passed, by the rule
/// [`ComparisonReport::exit_code`] applies: a budget carrying a label the saved
/// `enforcement_exclude_labels` lists is report-only and never fails it. The lines after it
/// name each enforced budget failing the check, with its value against its limit or its
/// measurement error. Under a heading saying they do not fail the check come the report-only
/// failures, the flagged budgets (each its current value against the base mean and SD), the
/// budgets not measured, and the baseline notes of measured budgets. The diagnostics close
/// it.
#[must_use]
pub fn render_text(report: &ComparisonReport) -> String {
    render(report, None)
}

/// [`render_text`], with what a judged comparison adds where `judged` gives it: when the
/// run measured, the expected range beside every flag, the loosened limits, what is
/// measured differently, the regressions, and each row's own time and link.
pub(crate) fn render(report: &ComparisonReport, judged: Option<&Judgements<'_>>) -> String {
    let current = &report.current;
    let mut failing = Vec::new();
    let mut report_only_failing = Vec::new();
    for result in &current.results.results {
        if matches!(result.verdict, Verdict::Over | Verdict::Error) {
            if report_only(report, &result.file, &result.id) {
                report_only_failing.push(result);
            } else {
                failing.push(result);
            }
        }
    }
    let mut out = String::new();
    opening(&mut out, report, &failing);
    let listed = |row: &ComparisonRow| {
        failing
            .iter()
            .chain(&report_only_failing)
            .any(|result| result.file == row.file && result.id == row.id)
    };
    informational(&mut out, report, &report_only_failing, &listed, judged);
    closing(&mut out, report, judged);
    out
}

/// Whether the budget carries a label the saved `enforcement_exclude_labels` lists.
fn report_only(report: &ComparisonReport, file: &str, id: &str) -> bool {
    let current = &report.current;
    current.catalog.iter().any(|budget| {
        budget.file == file
            && budget.id == id
            && budget
                .labels
                .iter()
                .any(|label| current.enforcement_exclude_labels.contains(label))
    })
}

/// A budget's id, with its file when another file has a budget of that id too.
fn display(report: &ComparisonReport, file: &str, id: &str) -> String {
    let shared = report
        .rows
        .iter()
        .any(|row| row.id == id && row.file != file);
    if shared {
        format!("{id} ({})", one_line(file))
    } else {
        id.to_owned()
    }
}

/// The verdict line, each failing enforced budget, and how many are within their limits.
fn opening(out: &mut String, report: &ComparisonReport, failing: &[&CheckResult]) {
    let current = &report.current;
    let enforced = current
        .catalog
        .iter()
        .filter(|budget| !report_only(report, &budget.file, &budget.id))
        .count();
    if report.exit_code() == 0 {
        let _ = writeln!(
            out,
            "Budget check passed: none of the {enforced} enforced {} fails it.",
            plural(enforced, "budget")
        );
    } else {
        let _ = writeln!(
            out,
            "Budget check failed: {} of {enforced} enforced {} {} it.",
            failing.len(),
            plural(enforced, "budget"),
            if failing.len() == 1 { "fails" } else { "fail" }
        );
    }
    for result in failing {
        let _ = writeln!(
            out,
            "  {}: {}",
            display(report, &result.file, &result.id),
            outcome(result)
        );
    }
    let within = |enforced_side: bool| {
        current
            .results
            .results
            .iter()
            .filter(|result| result.verdict == Verdict::Within)
            .filter(|result| report_only(report, &result.file, &result.id) != enforced_side)
            .count()
    };
    let (enforced_within, report_only_within) = (within(true), within(false));
    let _ = writeln!(
        out,
        "\n{enforced_within} enforced and {report_only_within} report-only {} within their limits.",
        plural(enforced_within + report_only_within, "budget")
    );
}

/// Everything that does not fail the check, under one heading saying so: report-only
/// failures, flags, budgets not measured, baseline notes and the run's notes. `listed` says
/// whether a row is already named as a failure, so it is not named again as a flag.
fn informational(
    out: &mut String,
    report: &ComparisonReport,
    report_only_failing: &[&CheckResult],
    listed: &dyn Fn(&ComparisonRow) -> bool,
    judged: Option<&Judgements<'_>>,
) {
    let name = |row: &ComparisonRow| display(report, &row.file, &row.id);
    // A judged report states the range of every flag, also one already named as failing.
    let flagged: Vec<String> = report
        .rows
        .iter()
        .filter(|row| row.flag && (judged.is_some() || !listed(row)))
        .map(|row| match judged {
            Some(judged) => format!("{}: {}", name(row), judged_line(row, judged)),
            None => format!("{}: {}", name(row), against_base(row)),
        })
        .collect();
    let unmeasured: Vec<String> = report
        .rows
        .iter()
        .filter(|row| row.current.is_none() && !listed(row))
        .map(|row| {
            let reason = row
                .unavailable
                .as_deref()
                .map_or_else(|| "no result this run".to_owned(), one_line);
            format!("{}: {reason}", name(row))
        })
        .collect();
    let baseline_notes: Vec<String> = report
        .rows
        .iter()
        .filter_map(|row| {
            let value = row.current?;
            let note = row.unavailable.as_deref()?;
            Some(format!(
                "{}: {}; baseline note: {}",
                name(row),
                against_limit(row.direction, row.threshold, value, &row.unit),
                one_line(note)
            ))
        })
        .collect();
    let notes: Vec<String> = report
        .current
        .result_notes
        .iter()
        .map(|note| {
            format!(
                "{}: {}",
                display(report, &note.file, &note.id),
                one_line(&note.note)
            )
        })
        .collect();
    let failures: Vec<String> = report_only_failing
        .iter()
        .map(|result| {
            format!(
                "{}: {}",
                display(report, &result.file, &result.id),
                outcome(result)
            )
        })
        .collect();
    let mut groups = vec![
        ("Report-only failures", failures),
        (
            if judged.is_some() {
                "Outside the expected range"
            } else {
                "Moved against the base by at least one SD"
            },
            flagged,
        ),
        ("Not measured this run", unmeasured),
        ("Baseline notes", baseline_notes),
        ("Notes on this run", notes),
    ];
    if let Some(judged) = judged {
        groups.extend(judged_groups(report, judged));
    }
    if groups.iter().all(|(_, lines)| lines.is_empty()) {
        return;
    }
    out.push_str("\nReport-only and informational; none of these fails the check:\n");
    for (heading, lines) in groups {
        if lines.is_empty() {
            continue;
        }
        let _ = writeln!(out, "  {heading} ({}):", lines.len());
        for line in lines {
            let _ = writeln!(out, "    {line}");
        }
    }
}

/// The groups only a judged report has: loosened limits, budgets measured differently or
/// with no expected range, the regressions, and the rows measured at their own time or
/// linked.
fn judged_groups(
    report: &ComparisonReport,
    judged: &Judgements<'_>,
) -> Vec<(&'static str, Vec<String>)> {
    let name = |row: &ComparisonRow| display(report, &row.file, &row.id);
    let noted = |kind: NoteKind| -> Vec<String> {
        report
            .rows
            .iter()
            .filter_map(|row| {
                let notes: Vec<String> = judged
                    .notes(row)
                    .into_iter()
                    .filter(|note| note.kind == kind)
                    .map(|note| note.text)
                    .collect();
                (!notes.is_empty()).then(|| format!("{}: {}", name(row), notes.join("; ")))
            })
            .collect()
    };
    let own: Vec<String> = report
        .rows
        .iter()
        .filter_map(|row| {
            let mut parts = Vec::new();
            if let Some(at) = judged.own_time(row) {
                parts.push(format!("measured {at}"));
            }
            if let Some(link) = judged.link(row) {
                parts.push(format!(
                    "{} <{}>",
                    one_line(link.label()),
                    one_line(link.url())
                ));
            }
            (!parts.is_empty()).then(|| format!("{}: {}", name(row), parts.join("; ")))
        })
        .collect();
    let regressions = judged.regressions(&|file, id| display(report, file, id));
    vec![
        (
            "Accepted by this change's loosened limit",
            noted(NoteKind::Accepted),
        ),
        (
            "Measured differently from the base",
            noted(NoteKind::Remeasured),
        ),
        ("No expected range", noted(NoteKind::NoExpectedRange)),
        ("Worse on the base", regressions),
        ("Measured at their own time or linked", own),
    ]
}

/// A judged flagged row: its value, the expected range and its move from it, then the
/// 20-commit figures, labelled with the commits they cover.
fn judged_line(row: &ComparisonRow, judged: &Judgements<'_>) -> String {
    let mut parts = vec![
        row.current
            .map_or_else(|| "no value".to_owned(), |value| amount(value, &row.unit)),
    ];
    parts.extend(judged.notes(row).into_iter().map(|note| note.text));
    if let (Some(mean), Some(sd)) = (row.mean, row.sd) {
        let mut figures = format!(
            "vs last {} commits: mean {}, SD {}",
            row.baseline_n,
            amount(mean, &row.unit),
            amount(sd, &row.unit)
        );
        if let Some(sigma) = row.sigma_change {
            let _ = write!(figures, ", {} SD", signed(sigma));
        }
        if let Some(percent) = row.percent_change {
            let _ = write!(figures, ", {}%", signed(percent));
        }
        parts.push(figures);
    }
    parts.join("; ")
}

/// The run the report is of, when it measured where judged, then the diagnostics.
fn closing(out: &mut String, report: &ComparisonReport, judged: Option<&Judgements<'_>>) {
    let current = &report.current;
    let measured = judged
        .and_then(Judgements::run_time)
        .map_or_else(String::new, |at| format!(", measured {at}"));
    let _ = writeln!(
        out,
        "\nRun: {} head {}, run {} attempt {}{measured}, {}",
        one_line(&current.repository),
        one_line(short_sha(&current.head_sha)),
        one_line(&current.run_id),
        current.attempt,
        one_line(&current.run_url)
    );
    if !report.diagnostics.is_empty() {
        out.push_str("Diagnostics:\n");
        for diagnostic in &report.diagnostics {
            let _ = writeln!(out, "  {}", one_line(diagnostic));
        }
    }
}

/// An over or errored result: its value against its limit, or its measurement error.
fn outcome(result: &CheckResult) -> String {
    match result.actual {
        Some(actual) if result.verdict != Verdict::Error => {
            against_limit(result.direction, result.threshold, actual, &result.unit)
        }
        _ => format!(
            "measurement failed: {}",
            one_line(result.error.as_deref().unwrap_or("no value was measured"))
        ),
    }
}

/// A flagged row's current value against the base mean and its SD, then the move: in the
/// unit and in SDs, and as a percent only when the mean is further than one SD from zero,
/// where a percent of it means something.
fn against_base(row: &ComparisonRow) -> String {
    let unit = &row.unit;
    let now = row
        .current
        .map_or_else(|| "no value".to_owned(), |value| amount(value, unit));
    let (Some(mean), Some(sd)) = (row.mean, row.sd) else {
        return format!("{now}; no base mean yet");
    };
    let mut line = format!(
        "{now} against base mean {}, SD {}",
        amount(mean, unit),
        amount(sd, unit)
    );
    let Some(current) = row.current else {
        return line;
    };
    let _ = write!(line, ": {} {unit}", signed(current - mean));
    if let Some(sigma) = row.sigma_change {
        let _ = write!(line, ", {} SD", signed(sigma));
    } else if sd == 0.0 {
        line.push_str(", from a constant base");
    }
    if let Some(percent) = row.percent_change.filter(|_| mean.abs() > sd) {
        let _ = write!(line, ", {}%", signed(percent));
    }
    line
}

/// A change with its sign: `+0.95`, `-1.10`.
fn signed(value: f64) -> String {
    let text = figure(value);
    if value > 0.0 && text != "0" && text != "0.00" {
        format!("+{text}")
    } else {
        text
    }
}

fn plural(count: usize, noun: &str) -> String {
    if count == 1 {
        noun.to_owned()
    } else {
        format!("{noun}s")
    }
}
