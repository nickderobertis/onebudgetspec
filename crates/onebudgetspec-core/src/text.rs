//! How every plain-text output writes a budget's figures, so `check`, `check --subjects` and
//! [`crate::render_text`] round alike and say a limit and the distance from it alike.

use crate::Direction;

/// A figure as plain text: a whole value whole (`87`, `1`), and any other with thousands
/// separators from 100, one decimal from 10, else two. Never unrounded, never `-0`.
#[must_use]
pub fn figure(value: f64) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    let magnitude = value.abs();
    let text = if value.fract() == 0.0 || magnitude >= 100.0 {
        grouped(&format!("{magnitude:.0}"))
    } else if magnitude >= 10.0 {
        format!("{magnitude:.1}")
    } else {
        format!("{magnitude:.2}")
    };
    let zero = text.bytes().all(|byte| matches!(byte, b'0' | b'.'));
    if value.is_sign_negative() && !zero {
        format!("-{text}")
    } else {
        text
    }
}

/// A count, such as of lines or bytes, with thousands separators: `268,435,456`.
#[must_use]
pub fn count(value: u64) -> String {
    grouped(&value.to_string())
}

/// `digits` with a `,` before every third digit from the right.
fn grouped(digits: &str) -> String {
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// A figure and its unit: `87 score`.
#[must_use]
pub fn amount(value: f64, unit: &str) -> String {
    format!("{} {unit}", figure(value))
}

/// A limit with its direction: `min 88 score`, `max 800 requests`.
#[must_use]
pub fn limit(direction: Direction, threshold: f64, unit: &str) -> String {
    format!("{} {}", direction.as_str(), amount(threshold, unit))
}

/// How far `actual` is from `threshold`, in the unit: `1 score short` or `3 score above`
/// under `min`, `100 requests over` or `405 requests under` under `max`, and `at the limit`
/// when equal.
#[must_use]
pub fn distance(direction: Direction, threshold: f64, actual: f64, unit: &str) -> String {
    let gap = (actual - threshold).abs();
    if gap == 0.0 {
        return "at the limit".to_owned();
    }
    let side = match (direction, actual > threshold) {
        (Direction::Max, true) => "over",
        (Direction::Max, false) => "under",
        (Direction::Min, true) => "above",
        (Direction::Min, false) => "short",
    };
    format!("{} {side}", amount(gap, unit))
}

/// A measured value against its limit: `87 score, min 88 score, 1 score short`.
#[must_use]
pub fn against_limit(direction: Direction, threshold: f64, actual: f64, unit: &str) -> String {
    format!(
        "{}, {}, {}",
        amount(actual, unit),
        limit(direction, threshold, unit),
        distance(direction, threshold, actual, unit)
    )
}

/// `text` as one plain line: every run of whitespace or control characters, line breaks
/// and terminal escapes included, made one space.
#[must_use]
pub fn one_line(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_values_print_whole_and_others_round_by_size() {
        assert_eq!(figure(87.0), "87");
        assert_eq!(figure(1.0), "1");
        assert_eq!(figure(0.0), "0");
        assert_eq!(figure(-0.0), "0");
        assert_eq!(figure(14_562.0), "14,562");
        assert_eq!(figure(1_234_567.8), "1,234,568");
        assert_eq!(figure(12.345), "12.3");
        assert_eq!(figure(1.098_632_812_5), "1.10");
        assert_eq!(figure(-1.136_363_636_363_636_5), "-1.14");
        assert_eq!(figure(-0.001), "0.00");
        assert_eq!(count(268_435_456), "268,435,456");
        assert_eq!(count(999), "999");
    }

    #[test]
    fn distance_names_the_side_in_the_budgets_terms() {
        assert_eq!(
            against_limit(Direction::Min, 88.0, 87.0, "score"),
            "87 score, min 88 score, 1 score short"
        );
        assert_eq!(
            distance(Direction::Max, 800.0, 900.0, "requests"),
            "100 requests over"
        );
        assert_eq!(distance(Direction::Max, 1800.0, 1395.0, "s"), "405 s under");
        assert_eq!(distance(Direction::Min, 1.0, 3.0, "x"), "2 x above");
        assert_eq!(distance(Direction::Min, 1.0, 1.0, "x"), "at the limit");
    }

    #[test]
    fn one_line_drops_breaks_and_escapes() {
        assert_eq!(one_line("a\n\tb\u{1b}[31m  c\r\n"), "a b [31m c");
    }
}
