//! `report --output text`, the default: plain text whose first line is the verdict and whose
//! next lines name each failing enforced budget, with everything that does not fail the
//! check under a heading saying so, decided exactly as the exit status is.

use onebudgetspec_core::comparison::{ComparisonInput, ComparisonReport};
use onebudgetspec_core::config::Analysis;
use onebudgetspec_core::measured::{compare_json, render_markdown};
use onebudgetspec_core::{Verdict, judge};
use serde_json::Value;

use crate::common::{Fixture, Run};

/// The synthetic saved comparison reproducing the observed failed check.
const OBSERVED: &str = include_str!("../fixtures/example-widgets-failed-check.json");

const HEADING: &str = "Report-only and informational; none of these fails the check:";

fn observed() -> ComparisonInput {
    serde_json::from_str(OBSERVED).expect("the fixture is a comparison input")
}

/// Set the current run's result for `id` to a measured `value`, judged against its budget.
fn measured(input: &mut ComparisonInput, id: &str, value: f64) {
    let result = input
        .current
        .results
        .results
        .iter_mut()
        .find(|result| result.id == id)
        .unwrap_or_else(|| panic!("no result {id}"));
    let (verdict, headroom, percent) = judge(result.direction, result.threshold, value);
    result.actual = Some(value);
    result.verdict = verdict;
    result.headroom = Some(headroom);
    result.headroom_percent = percent;
    result.error = None;
}

/// The report over `input`: as text with no `--output`, with `--output text`, and as JSON.
fn report(fixture: &Fixture, input: &ComparisonInput) -> (Run, Value) {
    fixture.write("input.json", &serde_json::to_string(input).unwrap());
    let default = fixture.run(["report", "--input", "input.json"]);
    let text = fixture.run(["report", "--input", "input.json", "--output", "text"]);
    assert_eq!(default.stdout, text.stdout);
    assert_eq!(default.status, text.status);
    let json = fixture.run(["report", "--input", "input.json", "--json"]);
    assert_eq!(
        text.status, json.status,
        "the text run exits as the JSON run does"
    );
    let report = json.json();
    (text, report)
}

/// The indented lines under `heading`, up to the next line indented less.
fn group<'a>(text: &'a str, heading: &str) -> Vec<&'a str> {
    let mut lines = text.lines().skip_while(|line| !line.starts_with(heading));
    assert!(lines.next().is_some(), "no {heading:?} in:\n{text}");
    lines.take_while(|line| line.starts_with("    ")).collect()
}

fn assert_plain(text: &str) {
    for markup in [
        "**", "##", "<", ">", "|", "`", "](", "\u{1b}", "⚠", "❌", "✅",
    ] {
        assert!(!text.contains(markup), "{markup:?} in plain text:\n{text}");
    }
    assert!(text.ends_with('\n'), "{text}");
}

#[test]
fn the_observed_failure_reads_verdict_first_with_everything_informational_set_apart() {
    let fixture = Fixture::new();
    let (run, json) = report(&fixture, &observed());
    run.expect_status(1);
    let text = &run.stdout;
    assert_plain(text);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[..3],
        [
            "Budget check failed: 1 of 3 enforced budgets fails it.",
            "  example-score: 87 score, min 88 score, 1 score short",
            "",
        ],
        "{text}"
    );
    let heading = lines
        .iter()
        .position(|line| *line == HEADING)
        .unwrap_or_else(|| panic!("no informational heading:\n{text}"));

    // The report-only failed measurement, apart from what fails the check.
    assert_eq!(
        group(text, "  Report-only failures (1):"),
        [
            "    example-lint-seconds: measurement failed: cannot run hyperfine: No such file or directory (os error 2)"
        ]
    );
    // One SD from the 20-commit mean flagged twenty of these; the expected range of their
    // history holds all but one. That one states the range it was judged against, its move
    // from it, and the 20-commit figures labelled with the commits they cover.
    let flags = group(text, "  Outside the expected range (1):");
    assert_eq!(
        flags,
        [
            "    example-cache-misses: 1 misses; expected -0.73 to 0.83 misses, from 20 commits · \
          +0.95 misses (+1900%), 4.2σ; vs last 20 commits: mean 0.05 misses, SD 0.22 misses, \
          +4.25 SD, +1,900%"
        ],
        "{text}"
    );
    assert!(!text.contains("Moved against the base"), "{text}");
    // Every group above sits after the heading saying none of it fails the check.
    let first_informational = lines
        .iter()
        .position(|line| line.contains("example-lint-seconds"))
        .unwrap();
    assert!(heading < first_informational, "{text}");

    // The budget missing from 2 of its 20 baseline samples is measured: its value, with the
    // gap a baseline note on it, and under no failed, not-measured or missing heading.
    assert_eq!(
        group(text, "  Baseline notes (2):")[0],
        "    example-coverage-percent: 84.2 percent, min 80 percent, 4.20 percent above; \
         baseline note: coverage input coverage/lcov.info missing (2 of 20 baseline samples)"
    );
    assert_eq!(
        text.matches("example-coverage-percent").count(),
        1,
        "{text}"
    );
    assert!(!text.contains("Not measured"), "{text}");
    assert!(!text.to_lowercase().contains("missing:"), "{text}");

    assert!(
        text.contains("\nDiagnostics:\n  baseline: 20 base commits"),
        "{text}"
    );
    assert_eq!(json["rows"].as_array().unwrap().len(), 24);
}

#[test]
fn markdown_and_json_print_what_they_printed_and_text_exits_as_json_does() {
    let fixture = Fixture::new();
    let mut input = observed();
    let (failing, _) = report(&fixture, &input);
    failing.expect_status(1);
    let saved = std::fs::read(fixture.path().join("input.json")).unwrap();
    let expected = compare_json(&saved, &Analysis::default()).unwrap();
    let markdown = fixture.run(["report", "--input", "input.json", "--output", "markdown"]);
    assert_eq!(markdown.expect_status(1).stdout, render_markdown(&expected));
    let json = fixture.run(["report", "--input", "input.json", "--json"]);
    // The binary and this test build `serde_json` with different features, so a parsed
    // figure may differ in its last bit: every row is compared by what decides the report.
    let printed: ComparisonReport = serde_json::from_str(&json.expect_status(1).stdout)
        .expect("--json prints a ComparisonReport");
    let expected = &expected.report;
    let decided = |report: &ComparisonReport| {
        report
            .rows
            .iter()
            .map(|row| {
                (
                    row.id.clone(),
                    row.verdict,
                    row.flag,
                    row.baseline_n,
                    row.unavailable.clone(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(decided(&printed), decided(expected));
    assert_eq!(printed.diagnostics, expected.diagnostics);
    assert_eq!(printed.current.head_sha, expected.current.head_sha);

    measured(&mut input, "example-score", 88.0);
    let (passing, json) = report(&fixture, &input);
    passing.expect_status(0);
    assert_plain(&passing.stdout);
    assert_eq!(
        passing.stdout.lines().next().unwrap(),
        "Budget check passed: none of the 3 enforced budgets fails it."
    );
    assert_eq!(json["rows"][0]["verdict"], "error");
}

#[test]
fn an_excluded_label_keeps_an_over_budget_report_only_exactly_as_the_exit_status_does() {
    let fixture = Fixture::new();
    let mut input = observed();
    measured(&mut input, "example-score", 88.0);
    measured(&mut input, "example-lint-seconds", 60.0);
    measured(&mut input, "example-step-01-seconds", 1200.0);
    let only = input
        .current
        .results
        .results
        .iter()
        .filter(|result| result.verdict == Verdict::Over)
        .map(|result| result.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(only, ["example-step-01-seconds"]);

    let (run, _) = report(&fixture, &input);
    run.expect_status(0);
    let lines: Vec<&str> = run.stdout.lines().collect();
    assert_eq!(
        lines[..2],
        [
            "Budget check passed: none of the 3 enforced budgets fails it.",
            "",
        ],
        "{}",
        run.stdout
    );
    assert_eq!(
        group(&run.stdout, "  Report-only failures (1):"),
        ["    example-step-01-seconds: 1,200 seconds, max 1,000 seconds, 200 seconds over"]
    );

    // A second over budget, with no excluded label: now it alone fails the check.
    measured(&mut input, "example-build-seconds", 700.0);
    let (run, _) = report(&fixture, &input);
    assert_ne!(run.status, 0);
    run.expect_status(1);
    let lines: Vec<&str> = run.stdout.lines().collect();
    assert_eq!(
        lines[..3],
        [
            "Budget check failed: 1 of 3 enforced budgets fails it.",
            "  example-build-seconds: 700 seconds, max 600 seconds, 100 seconds over",
            "",
        ],
        "{}",
        run.stdout
    );
    assert_eq!(
        group(&run.stdout, "  Report-only failures (1):"),
        ["    example-step-01-seconds: 1,200 seconds, max 1,000 seconds, 200 seconds over"]
    );
}
