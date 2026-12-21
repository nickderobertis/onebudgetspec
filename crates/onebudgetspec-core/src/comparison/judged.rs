//! The phrases both reports give a judged comparison: the expected range a flag was judged
//! against, a move from it, a regression, what a change measures differently, and when each
//! value was measured.

use std::fmt::Write as _;

use chrono::{DateTime, Utc};

use super::{ComparisonRow, short_sha};
use crate::history::{Regression, Remeasure, Remeasured, Step};
use crate::measured::{ComparisonAnalysis, JudgedBudget, Link, MeasuredRun};
use crate::text::figure;

/// Which of the things a judgement adds to a row a [`Note`] says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoteKind {
    /// The row's result is measured differently from the base's newest stretch.
    Remeasured,
    /// This change loosened the limit enough to take the result in.
    Accepted,
    /// A measured row with no baseline step to judge it against.
    NoExpectedRange,
    /// A flagged row's expected range and its move from it.
    Flagged,
}

/// One phrase a judgement adds to a row, with which kind of phrase it is.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Note {
    pub kind: NoteKind,
    pub text: String,
}

impl Note {
    fn new(kind: NoteKind, text: String) -> Self {
        Self { kind, text }
    }
}

/// What a judged comparison adds to today's report, for its renderers.
pub(crate) struct Judgements<'a> {
    pub current: &'a MeasuredRun,
    pub analysis: &'a ComparisonAnalysis,
}

impl Judgements<'_> {
    pub(crate) fn of(&self, row: &ComparisonRow) -> Option<&JudgedBudget> {
        self.analysis.budget(&row.file, &row.id)
    }

    /// When the run measured.
    pub(crate) fn run_time(&self) -> Option<String> {
        DateTime::parse_from_rfc3339(&self.current.run.completed_at)
            .ok()
            .map(|at| time(at.with_timezone(&Utc)))
    }

    /// When `row`'s result says it was measured, where it states a time of its own.
    pub(crate) fn own_time(&self, row: &ComparisonRow) -> Option<String> {
        self.current
            .extras(&row.file, &row.id)
            .and_then(|extras| extras.measured_at)
            .map(time)
    }

    /// The link `row` opens: its result's own, else its budget's.
    pub(crate) fn link(&self, row: &ComparisonRow) -> Option<&Link> {
        self.current.link(&row.file, &row.id)
    }

    /// What `row`'s judgement adds to it, each a phrase: the expected range and its move
    /// from it when flagged, a loosened limit that accepted it, what it measures
    /// differently, or that a measured row has no expected range.
    pub(crate) fn notes(&self, row: &ComparisonRow) -> Vec<Note> {
        let judged = self.of(row);
        let unit = &row.unit;
        let mut notes = Vec::new();
        if let Some(remeasured) = judged.and_then(|judged| judged.remeasured.as_ref()) {
            notes.push(Note::new(
                NoteKind::Remeasured,
                format!("Measured differently: {}", differs(remeasured)),
            ));
            return notes;
        }
        if let Some((from, to)) = judged.and_then(|judged| judged.accepted) {
            notes.push(Note::new(
                NoteKind::Accepted,
                format!(
                    "accepted: limit loosened from {} to {}",
                    amount(from, unit),
                    amount(to, unit)
                ),
            ));
        }
        match (
            row.current,
            judged.and_then(|judged| judged.baseline.as_ref()),
        ) {
            (Some(value), Some(step)) if row.flag => {
                notes.push(Note::new(
                    NoteKind::Flagged,
                    format!("{} · {}", range(step, unit), moved(value, step, unit)),
                ));
            }
            (Some(_), None) => notes.push(Note::new(
                NoteKind::NoExpectedRange,
                "No expected range".to_owned(),
            )),
            _ => {}
        }
        notes
    }

    /// Each regression named after the rows: every open one of a budget the change
    /// declares, every one a change of measurement closed, and every removed budget's.
    pub(crate) fn regressions(&self, name: &dyn Fn(&str, &str) -> String) -> Vec<String> {
        let mut lines = Vec::new();
        for judged in &self.analysis.budgets {
            let unit = self
                .current
                .run
                .catalog
                .iter()
                .find(|budget| budget.file == judged.file && budget.id == judged.id)
                .map_or("", |budget| budget.unit.as_str());
            if let Some(open) = judged.regression.as_ref().filter(|open| open.is_open()) {
                lines.push(format!(
                    "{}: {}",
                    name(&judged.file, &judged.id),
                    regression(open, unit)
                ));
            }
            if let Some(remeasured) = &judged.remeasured
                && let Some(closed) = &remeasured.regression
            {
                lines.push(format!(
                    "{}: Measured differently ({}); it was worse when the measurement changed, {}",
                    name(&judged.file, &judged.id),
                    differs(remeasured),
                    regression(closed, &remeasured.from.measure_unit).trim_start_matches("worse ")
                ));
            }
        }
        for removed in &self.analysis.removed {
            lines.push(format!(
                "{}: removed, renamed or moved by this change; it was worse {}",
                name(&removed.file, &removed.id),
                regression(&removed.regression, &removed.measure_unit).trim_start_matches("worse ")
            ));
        }
        lines
    }
}

/// A time as both reports write it.
pub(crate) fn time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M UTC").to_string()
}

/// `step`'s expected range in `unit`, and how many commits it came from.
fn range(step: &Step, unit: &str) -> String {
    format!(
        "expected {} to {} {unit}, from {} {}",
        figure(step.low),
        figure(step.high),
        step.measurements,
        if step.measurements == 1 {
            "commit"
        } else {
            "commits"
        }
    )
}

/// `value`'s move from `step`'s mean: its amount and relative change together, and its
/// size in multiples of the step's deviation.
fn moved(value: f64, step: &Step, unit: &str) -> String {
    let amount = value - step.mean;
    let mut text = change(amount, percent_of(amount, step.mean), unit);
    if step.sd > 0.0 {
        let _ = write!(text, ", {}σ", sigma((amount / step.sd).abs()));
    } else {
        text.push_str(", from a level that never varied");
    }
    text
}

/// A signed amount in `unit`, and its relative change where it has one.
fn change(amount: f64, percent: Option<f64>, unit: &str) -> String {
    match percent {
        Some(percent) => format!("{} ({})", signed_amount(amount, unit), relative(percent)),
        None => signed_amount(amount, unit),
    }
}

fn percent_of(amount: f64, mean: f64) -> Option<f64> {
    (mean != 0.0)
        .then(|| amount / mean.abs() * 100.0)
        .filter(|percent| percent.is_finite())
}

/// `percent` to a whole percent, or to one decimal under 1%, never `-0`.
pub(crate) fn relative(percent: f64) -> String {
    let text = if percent.abs() < 1.0 {
        format!("{percent:+.1}")
    } else {
        format!("{percent:+.0}")
    };
    let text = match text.as_str() {
        "-0.0" | "+0.0" => "0.0".to_owned(),
        _ => text,
    };
    format!("{text}%")
}

/// A size in multiples of a deviation, to one decimal.
fn sigma(size: f64) -> String {
    format!("{size:.1}")
}

fn signed_amount(value: f64, unit: &str) -> String {
    let text = figure(value);
    if value > 0.0 {
        format!("+{text} {unit}")
    } else {
        format!("{text} {unit}")
    }
}

fn amount(value: f64, unit: &str) -> String {
    format!("{} {unit}", figure(value))
}

/// An open or closed regression: since when, by how much, and who is suspected.
fn regression(regression: &Regression, unit: &str) -> String {
    let since = match &regression.suspects {
        Some(suspects) => match (&suspects.span, suspects.commits.first()) {
            (Some(span), _) => format!(
                "since {}, gradually to {}",
                short_sha(&span.first.sha),
                short_sha(&span.last.sha)
            ),
            (None, Some(first)) => format!("since {}", short_sha(&first.sha)),
            (None, None) => format!("since {}", time(regression.opened_at)),
        },
        None => format!("since {}", time(regression.opened_at)),
    };
    let mut text = format!(
        "worse {since}, by {}, {}σ",
        change(regression.amount, regression.percent, unit),
        sigma(regression.noise_ratio)
    );
    if let Some(suspects) = &regression.suspects
        && suspects.span.is_none()
        && suspects.total > 1
    {
        let listed: Vec<&str> = suspects
            .commits
            .iter()
            .map(|commit| short_sha(&commit.sha))
            .collect();
        let _ = write!(
            text,
            "; suspects ({} commits): {}",
            suspects.total,
            listed.join(", ")
        );
    }
    if regression.saved_steps == Some(true) {
        text.push_str("; opened at steps found under the repository's own settings");
    }
    text
}

/// What a change of measurement changed, as `unit was s`.
fn differs(remeasured: &Remeasured) -> String {
    let parts: Vec<String> = remeasured
        .changed
        .iter()
        .map(|changed| match changed {
            Remeasure::Unit => format!("unit was {}", remeasured.from.measure_unit),
            Remeasure::Direction => {
                format!("direction was {}", remeasured.from.direction.as_str())
            }
            Remeasure::Measure => "way of measuring changed".to_owned(),
            Remeasure::Command => "command changed".to_owned(),
        })
        .collect();
    if parts.is_empty() {
        "what it measures changed".to_owned()
    } else {
        parts.join(", ")
    }
}
