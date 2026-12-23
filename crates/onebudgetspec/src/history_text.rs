//! The history questions' answers as text for a person: the result first, then each row.
//!
//! A change is written as its amount and its relative change together, `+46 ms (+24%)`, the
//! relative change to a whole percent and to one decimal below 1%, then the word for its
//! verdict, `worse` or `better`, and its size in standard deviations, `4.4σ`; the sign
//! follows the value. A change from 0 reads `From 0 to 3 requests`. Every value printed
//! carries its date and time.

use std::fmt::Write as _;
use std::path::Path;

use chrono::{DateTime, Utc};
use onebudgetspec_core::Direction;
use onebudgetspec_core::history::{
    BudgetRow, BudgetState, Change, Commit, HistoryBudget, HistoryChange, HistoryIndex,
    HistoryList, HistoryShifts, HistoryTree, ListingIncomplete, PastFoldLimit, Regression,
    RegressionState, Suspects, Totals, TreeKind, Window,
};
use onebudgetspec_core::text::{amount, figure, limit, one_line};

/// The note beside a regression opened at steps only the repository's own settings found.
pub const SAVED_STEPS: &str = "its steps were found under the repository's own settings, which other settings cannot find again";

/// A time as every history text writes it: `2026-12-21 09:30 UTC`.
pub fn time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M UTC").to_string()
}

fn window(window: &Window) -> String {
    format!("{} to {}", time(window.since), time(window.until))
}

/// A signed figure: `+46`, `-4.71`, `0`.
fn signed(value: f64) -> String {
    let text = figure(value);
    if value > 0.0 && !text.starts_with('-') && text != "0" {
        format!("+{text}")
    } else {
        text
    }
}

/// A relative change: a whole percent from 1%, one decimal below it, and two where one
/// decimal would read 0, so a small change never reads `-0%`.
fn percent(value: f64) -> String {
    let magnitude = value.abs();
    let digits = if magnitude >= 1.0 {
        format!("{magnitude:.0}")
    } else if magnitude >= 0.05 {
        format!("{magnitude:.1}")
    } else {
        format!("{magnitude:.2}")
    };
    let zero = digits.bytes().all(|byte| matches!(byte, b'0' | b'.'));
    let sign = if zero {
        ""
    } else if value < 0.0 {
        "-"
    } else {
        "+"
    };
    format!("{sign}{digits}%")
}

/// A size in standard deviations: `4.4σ`, whole from 100.
pub fn sigma(ratio: f64) -> String {
    if ratio.abs() >= 100.0 {
        format!("{}σ", figure(ratio.round()))
    } else {
        format!("{ratio:.1}σ")
    }
}

fn adverse(direction: Direction, amount: f64) -> bool {
    match direction {
        Direction::Max => amount > 0.0,
        Direction::Min => amount < 0.0,
    }
}

/// A move of `amount` in `unit`, `percent` of where it began, as `+46 ms (+24%) worse` or
/// `From 0 to 3 requests worse`.
fn moved(
    amount_moved: f64,
    percent_moved: Option<f64>,
    from_zero: bool,
    direction: Direction,
    unit: &str,
) -> String {
    let word = if amount_moved == 0.0 {
        "unchanged"
    } else if adverse(direction, amount_moved) {
        "worse"
    } else {
        "better"
    };
    if from_zero {
        return format!("From 0 to {} {word}", amount(amount_moved, unit));
    }
    let relative = percent_moved.map_or_else(String::new, |value| format!(" ({})", percent(value)));
    format!("{} {unit}{relative} {word}", signed(amount_moved))
}

/// A change: its move, its size and when it began.
pub fn change_words(change: &Change, direction: Direction, unit: &str) -> String {
    let kind = match change.kind {
        onebudgetspec_core::history::ChangeKind::Gradual => "gradual move, ",
        onebudgetspec_core::history::ChangeKind::Result => "one result, ",
        _ => "",
    };
    format!(
        "{}, {kind}{} since {}",
        moved(
            change.amount,
            change.percent,
            change.from_zero,
            direction,
            unit
        ),
        sigma(change.noise_ratio),
        time(change.began_at)
    )
}

fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

fn commit(commit: &Commit) -> String {
    format!(
        "{} \"{}\" by {} at {}",
        short(&commit.sha),
        one_line(&commit.summary),
        one_line(&commit.author),
        time(commit.committed_at)
    )
}

/// One commit in full; for a gradual move, its first and last commits; else how many and
/// the newest; or that none is named.
fn suspects(suspects: &Suspects) -> String {
    if let Some(span) = &suspects.span {
        return format!(
            "no single commit: a gradual move from {} to {}",
            commit(&span.first),
            commit(&span.last)
        );
    }
    match suspects.commits.as_slice() {
        [] => "no commit named".to_owned(),
        [only] if suspects.total <= 1 => commit(only),
        listed => format!(
            "{} commits, the newest {}",
            suspects.total,
            listed.last().map(commit).unwrap_or_default()
        ),
    }
}

fn state(state: BudgetState) -> String {
    format!("{:<11}", state.name())
}

/// How many of `totals` are in each state that has any, worse first.
pub fn counts(totals: &Totals) -> String {
    let mut parts: Vec<String> = BudgetState::ALL
        .iter()
        .copied()
        .filter(|state| *state != BudgetState::Unmeasured && *state != BudgetState::Learning)
        .chain([BudgetState::Learning, BudgetState::Unmeasured])
        .filter(|state| totals.of(*state) > 0)
        .map(|state| format!("{} {}", totals.of(state), state.name()))
        .collect();
    if totals.over_limit > 0 {
        parts.push(format!("{} over their limit", totals.over_limit));
    }
    let budgets = if totals.budgets == 1 {
        "budget"
    } else {
        "budgets"
    };
    if parts.is_empty() {
        format!("{} {budgets}", totals.budgets)
    } else {
        format!("{} of {} {budgets}", parts.join(", "), totals.budgets)
    }
}

/// A regression's state and story in one line.
fn regression(regression: &Regression, direction: Direction, unit: &str, related: bool) -> String {
    let mut text = format!(
        "{} {}, {} since {}",
        match regression.state {
            RegressionState::Open => "open",
            RegressionState::Fixed => "fixed",
            RegressionState::Accepted => "accepted",
            _ => "measured differently",
        },
        moved(
            regression.amount,
            regression.percent,
            regression.normal.noise == 0.0,
            direction,
            unit
        ),
        sigma(regression.noise_ratio),
        time(regression.opened_at)
    );
    if regression.gradual {
        text.push_str(", gradual");
    }
    if let Some(closed) = regression.closed_at {
        let _ = write!(text, ", closed {}", time(closed));
    }
    if let Some(limit) = &regression.limit {
        let _ = write!(
            text,
            ", limit loosened from {} to {}",
            figure(limit.from),
            figure(limit.to)
        );
    }
    if related && let Some(named) = &regression.suspects {
        let _ = write!(text, "; suspected: {}", suspects(named));
    }
    if let Some(closer) = &regression.closed_by
        && (related || regression.state != RegressionState::Fixed)
    {
        let _ = write!(text, "; closed by {}", suspects(closer));
    }
    if regression.saved_steps == Some(true) {
        let _ = write!(text, "; {SAVED_STEPS}");
    }
    text
}

/// One row: its state and budget, then its change and its value now, each with its time.
fn row(row: &BudgetRow) -> String {
    let mut text = format!(
        "{}{} ({}, {})\n",
        state(row.state),
        row.id,
        row.unit,
        row.file
    );
    let unit = &row.measure_unit;
    if let Some(change) = &row.change {
        let _ = write!(
            text,
            "          {}",
            change_words(change, row.direction, unit)
        );
        if row.commit_related
            && let Some(named) = &row.suspects
        {
            let _ = write!(text, "; suspected: {}", suspects(named));
        }
        text.push('\n');
    }
    if let Some(open) = &row.regression
        && open.saved_steps == Some(true)
    {
        let _ = writeln!(text, "          {SAVED_STEPS}");
    }
    if let Some(reason) = &row.reason {
        let _ = writeln!(text, "          {reason}");
    }
    match (row.current, row.measured_at) {
        (Some(value), Some(at)) => {
            let _ = write!(text, "          {} at {}", amount(value, unit), time(at));
            if let Some(samples) = &row.samples {
                let _ = write!(
                    text,
                    ", {} samples from {} to {}",
                    samples.count,
                    figure(samples.low),
                    figure(samples.high)
                );
            }
            let _ = writeln!(
                text,
                ", {}{}",
                limit(row.direction, row.limit, unit),
                if row.over_limit == Some(true) {
                    ", over it"
                } else {
                    ""
                }
            );
        }
        _ => {
            let _ = writeln!(text, "          {}", limit(row.direction, row.limit, unit));
        }
    }
    if let Some(baseline) = &row.baseline {
        let _ = writeln!(
            text,
            "          baseline {} ± {} ({} to {} expected) from {} to {}",
            amount(baseline.mean, unit),
            figure(baseline.sd),
            figure(baseline.low),
            figure(baseline.high),
            time(baseline.from),
            time(baseline.to)
        );
    }
    text
}

/// `history list`: the totals over the window, each repository's, then a row per budget,
/// the next page and the notes.
pub fn list(answer: &HistoryList) -> String {
    let mut text = format!(
        "history: {} in {} {}, {}\n",
        counts(&answer.totals),
        answer.units.len(),
        if answer.units.len() == 1 {
            "repository"
        } else {
            "repositories"
        },
        window(&answer.window)
    );
    for unit in &answer.units {
        if let Some(line) = unavailable(
            &unit.unit,
            unit.past_fold_limit.as_ref(),
            unit.listing_incomplete.as_ref(),
        ) {
            let _ = writeln!(text, "  {line}");
            continue;
        }
        let _ = write!(
            text,
            "  {}: {}; {} base runs held{}",
            unit.unit,
            counts(&unit.totals),
            unit.runs,
            if unit.limited {
                ", its newest 20-commit file only"
            } else {
                ""
            }
        );
        match unit.refreshed_at {
            Some(at) => {
                let _ = writeln!(text, ", refreshed {}", time(at));
            }
            None => text.push('\n'),
        }
    }
    for listed in &answer.rows {
        text.push('\n');
        text.push_str(&row(listed));
    }
    if let Some(cursor) = &answer.next_cursor {
        let _ = writeln!(text, "\nmore rows: --cursor {cursor}");
    }
    notes(&mut text, &answer.notes);
    text
}

/// The one line saying a repository's history is unavailable, where it is.
fn unavailable(
    unit: &str,
    past: Option<&PastFoldLimit>,
    incomplete: Option<&ListingIncomplete>,
) -> Option<String> {
    past.map(|past| past.line(unit))
        .or_else(|| incomplete.map(|incomplete| incomplete.line(unit)))
}

fn notes(text: &mut String, notes: &[String]) {
    if !notes.is_empty() {
        text.push_str("\nnotes:\n");
        for note in notes {
            let _ = writeln!(text, "  {note}");
        }
    }
}

/// `history tree`: the totals under the path, then each folder and file.
pub fn tree(answer: &HistoryTree) -> String {
    let path = if answer.path.is_empty() {
        "/".to_owned()
    } else {
        format!("{}/", answer.path)
    };
    let mut text = format!(
        "{} {path}: {}, {}\n",
        answer.unit,
        counts(&answer.totals),
        window(&answer.window)
    );
    if let Some(line) = unavailable(
        &answer.unit,
        answer.past_fold_limit.as_ref(),
        answer.listing_incomplete.as_ref(),
    ) {
        let _ = writeln!(text, "  {line}");
    }
    for child in &answer.children {
        let name = match child.kind {
            TreeKind::Folder => format!("{}/", child.name),
            _ => child.name.clone(),
        };
        let _ = writeln!(text, "  {name}: {}", counts(&child.totals));
    }
    text
}

/// `history budget`: its row, then its regressions, measurements, steps and limits.
pub fn budget(answer: &HistoryBudget) -> String {
    let budget = &answer.row;
    let unit = &budget.measure_unit;
    let related = budget.commit_related;
    let mut text = row(budget);
    if !related {
        text.push_str("          not commit related: no commit is suspected of its figure\n");
    }
    if let Some(removed) = &budget.removed {
        let _ = writeln!(
            text,
            "          removed at {}, by {}",
            time(removed.at),
            suspects(&removed.commits)
        );
    }
    if !answer.regressions.is_empty() {
        text.push_str("\nregressions:\n");
        for found in &answer.regressions {
            let _ = writeln!(
                text,
                "  {}",
                regression(found, budget.direction, unit, related)
            );
        }
    }
    text.push_str(&points(answer));
    if !answer.steps.is_empty() {
        text.push_str("\nbaseline steps:\n");
        for step in &answer.steps {
            let _ = writeln!(
                text,
                "  {} ± {} over {} measurements, {} to {}",
                amount(step.mean, unit),
                figure(step.sd),
                step.measurements,
                time(step.from),
                time(step.to)
            );
        }
    }
    if !answer.limits.is_empty() {
        text.push_str("\nlimits:\n");
        for changed in &answer.limits {
            let from = changed
                .from
                .map_or_else(String::new, |from| format!("from {} ", figure(from)));
            let _ = writeln!(
                text,
                "  {from}to {} at {}, by {}",
                limit(budget.direction, changed.to, unit),
                time(changed.at),
                suspects(&changed.commits)
            );
        }
    }
    if let Some(known) = &answer.limit_known_from {
        let _ = writeln!(text, "  its limit is known from {}", commit(known));
    }
    if let Some(left) = &answer.left_out {
        let _ = writeln!(
            text,
            "\nleft out for size by its compact history: {} older steps, {} changes of limit, {} changes of what is measured{}; and the links of {} results of its repository",
            left.steps,
            left.limits,
            left.remeasured,
            if left.history {
                ", all its earlier history"
            } else {
                ""
            },
            left.links
        );
    }
    text
}

/// A budget's measurements, each with its time.
fn points(answer: &HistoryBudget) -> String {
    let unit = &answer.row.measure_unit;
    let mut text = String::new();
    let _ = writeln!(
        text,
        "\nmeasurements, {} in {}:",
        answer.points.len(),
        window(&answer.window)
    );
    for point in &answer.points {
        let _ = write!(
            text,
            "  {}  {}",
            time(point.measured_at),
            amount(point.value, unit)
        );
        if let (Some(low), Some(high)) = (point.low, point.high) {
            let count = point.samples.as_ref().map_or(0, Vec::len);
            let _ = write!(
                text,
                ", {count} samples from {} to {}",
                figure(low),
                figure(high)
            );
        }
        if let Some(measured) = &point.commit {
            let _ = write!(text, "  {}", short(&measured.sha));
        }
        if point.replayed {
            text.push_str("  replayed");
        }
        if let Some(link) = &point.link {
            let _ = write!(text, "  {}", link.url());
        }
        text.push('\n');
    }
    text
}

/// `history shifts`: how many, then each, largest first.
pub fn shifts(answer: &HistoryShifts) -> String {
    let mut text = format!(
        "shifts: {} in {}\n",
        answer.shifts.len(),
        window(&answer.window)
    );
    for unit in &answer.units {
        if let Some(line) = unavailable(
            &unit.unit,
            unit.past_fold_limit.as_ref(),
            unit.listing_incomplete.as_ref(),
        ) {
            let _ = writeln!(text, "  {line}");
        }
    }
    for shift in &answer.shifts {
        let _ = write!(
            text,
            "{}{} ({}, {}): {} {} at {}",
            state(shift.state),
            shift.id,
            shift.unit,
            shift.file,
            sigma(shift.noise_ratio),
            if shift.gradual {
                "gradual move"
            } else {
                "shift"
            },
            time(shift.at)
        );
        if let Some(suspected) = &shift.commit {
            let _ = write!(text, "; suspected: {}", commit(suspected));
        }
        text.push('\n');
    }
    text
}

/// `history change`: its state and totals, then each row.
pub fn change(answer: &HistoryChange) -> String {
    let state = serde_json::to_value(answer.state)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default();
    let mut text = format!(
        "change {} of {}: {state}; {}\n",
        answer.reference,
        answer.unit,
        counts(&answer.totals)
    );
    if let Some(reason) = &answer.reason {
        let _ = writeln!(text, "  {reason}");
    }
    if let Some(landed) = &answer.commit {
        let _ = writeln!(text, "  landed as {}", commit(landed));
    }
    for listed in &answer.rows {
        text.push('\n');
        text.push_str(&row(listed));
    }
    for removed in &answer.removed {
        let _ = writeln!(
            text,
            "\nremoved  {} ({}): {}",
            removed.id,
            removed.file,
            regression(
                &removed.regression,
                removed.direction,
                &removed.measure_unit,
                true
            )
        );
    }
    if let Some(cursor) = &answer.next_cursor {
        let _ = writeln!(text, "\nmore rows: --cursor {cursor}");
    }
    text
}

/// `history export`: what was written where.
pub fn exported(index: &HistoryIndex, out: &Path) -> String {
    let mut text = format!(
        "exported {} to {}: {} budget files, {} changes, written {}\n",
        counts(&index.totals),
        out.display(),
        index.rows.len() + index.removed.len(),
        index.exported_changes.len(),
        time(index.observed_at)
    );
    for unit in &index.units {
        if let Some(line) = unavailable(
            &unit.unit,
            unit.past_fold_limit.as_ref(),
            unit.listing_incomplete.as_ref(),
        ) {
            let _ = writeln!(text, "  {line}");
        }
    }
    notes(&mut text, &index.notes);
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_reads_as_its_amount_and_relative_change_and_its_size_in_sigma() {
        assert_eq!(
            moved(46.0, Some(24.2), false, Direction::Max, "ms"),
            "+46 ms (+24%) worse"
        );
        assert_eq!(
            moved(-4.71, Some(-8.0), false, Direction::Min, "fps"),
            "-4.71 fps (-8%) worse"
        );
        assert_eq!(
            moved(-0.3, Some(-0.31), false, Direction::Max, "ms"),
            "-0.30 ms (-0.3%) better"
        );
        assert_eq!(percent(-0.04), "-0.04%");
        assert_eq!(percent(0.0001), "0.00%");
        assert_eq!(
            moved(3.0, None, true, Direction::Max, "requests"),
            "From 0 to 3 requests worse"
        );
        assert_eq!(sigma(4.44), "4.4σ");
        assert_eq!(sigma(1e6), "1,000,000σ");
    }
}
