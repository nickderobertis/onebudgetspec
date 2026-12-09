//! `render_text` called in process, as the GitHub Action calls it: its first line is the
//! verdict, decided as `ComparisonReport::exit_code` decides it, so a report-only budget
//! never fails the check.
use onebudgetspec_core::comparison::{
    BudgetRun, ComparisonInput, ComparisonReport, ResultNote, compare,
};
use onebudgetspec_core::render_text;

/// The fixture's one budget, `latency`, measured 15 ms against a limit of 12 ms: over.
/// It carries the label `report`, which `excluded` makes report-only.
fn report(excluded: bool) -> ComparisonReport {
    let mut current: BudgetRun =
        serde_json::from_str(include_str!("fixtures/budget-run.json")).unwrap();
    if !excluded {
        current.enforcement_exclude_labels.clear();
    }
    compare(&ComparisonInput {
        schema_version: 1,
        current,
        baseline: Vec::new(),
    })
}

#[test]
fn an_enforced_over_budget_fails_the_check_on_the_first_line() {
    let report = report(false);
    let render: fn(&ComparisonReport) -> String = render_text;
    let text = render(&report);
    assert_ne!(report.exit_code(), 0);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[..2],
        [
            "Budget check failed: 1 of 1 enforced budget fails it.",
            "  latency: 15 ms, max 12 ms, 3 ms over",
        ],
        "{text}"
    );
    assert!(!text.contains("Report-only failures"), "{text}");
    assert!(text.ends_with('\n'));
}

#[test]
fn a_report_only_over_budget_passes_the_check_and_is_listed_as_not_failing_it() {
    let report = report(true);
    let text = render_text(&report);
    assert_eq!(report.exit_code(), 0);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[0], "Budget check passed: none of the 0 enforced budgets fails it.",
        "{text}"
    );
    let heading = lines
        .iter()
        .position(|line| *line == "Report-only and informational; none of these fails the check:")
        .unwrap_or_else(|| panic!("{text}"));
    assert_eq!(
        lines[heading + 1..heading + 3],
        [
            "  Report-only failures (1):",
            "    latency: 15 ms, max 12 ms, 3 ms over"
        ],
        "{text}"
    );
}

#[test]
fn unmeasured_budgets_notes_and_shared_ids_are_informational() {
    let mut current: BudgetRun =
        serde_json::from_str(include_str!("fixtures/budget-run.json")).unwrap();
    // A second `latency`, in another file and measured within its limit, and a budget with
    // no result at all.
    let mut twin = current.catalog[0].clone();
    twin.file = "api/budgets.yaml".into();
    twin.threshold = 20.0;
    let mut twin_result = current.results.results[0].clone();
    twin_result.file = twin.file.clone();
    twin_result.threshold = 20.0;
    twin_result.verdict = onebudgetspec_core::Verdict::Within;
    twin_result.headroom = Some(5.0);
    twin_result.headroom_percent = Some(25.0);
    let mut absent = current.catalog[0].clone();
    absent.id = "throughput".into();
    current.catalog.extend([twin, absent]);
    current.results.results.push(twin_result);
    current.result_notes.push(ResultNote {
        file: "api/budgets.yaml".into(),
        id: "latency".into(),
        note: "measured on\na cold cache".into(),
    });
    let report = compare(&ComparisonInput {
        schema_version: 1,
        current,
        baseline: Vec::new(),
    });
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    let text = render_text(&report);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[0], "Budget check passed: none of the 0 enforced budgets fails it.",
        "{text}"
    );
    assert_eq!(
        lines[1..],
        [
            "",
            "0 enforced and 1 report-only budget within their limits.",
            "",
            "Report-only and informational; none of these fails the check:",
            "  Report-only failures (1):",
            "    latency (budgets.yaml): 15 ms, max 12 ms, 3 ms over",
            "  Not measured this run (1):",
            "    throughput: current measurement unavailable or incomplete",
            "  Notes on this run (1):",
            "    latency (api/budgets.yaml): measured on a cold cache",
            "",
            "Run: owner/repo head current, run run-current attempt 1, https://example.test/run/current",
        ],
        "{text}"
    );
}
