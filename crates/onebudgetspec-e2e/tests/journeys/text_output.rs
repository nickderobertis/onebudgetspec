//! The text report: the verdict and every failing budget first, then one block per result
//! opening with its verdict, with the host readings beneath it and a failing result's detail
//! cut to a bound; and the JSON report for the same run still whole.

use regex::Regex;
use serde_json::{Value, json};

use crate::common::{Fixture, exits, file, node, reported, reports, result};

fn detailed(id: &str, value: f64, direction: &str, threshold: f64, detail: &str) -> Value {
    json!({
        "id": id,
        "measure": "reported",
        "command": reports(&json!({ "value": value, "detail": detail }).to_string()),
        "unit": "requests",
        "direction": direction,
        "threshold": threshold,
    })
}

/// Forty detail lines, the fifth 500 characters long.
fn long_detail() -> String {
    (0..40)
        .map(|line| {
            if line == 4 {
                format!("detail line 4 {}", "x".repeat(486))
            } else {
                format!("detail line {line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Two within budgets, then an over one with a long detail, then an errored one.
fn mixed(fixture: &Fixture) {
    fixture.budgets(
        "budgets.yaml",
        &json!({
            "schema_version": 1,
            "conditions": [
                { "name": "dispatches", "command": node("console.log(\"3\");", &[]) },
                { "name": "flaky", "command": exits(1) },
            ],
            "budgets": [
                detailed("gate-time", 1395.0, "max", 1800.0, "WITHIN-DETAIL"),
                reported("free-tier", 0.25, "min", 0.0),
                detailed("bundle-size", 1234.5678, "max", 800.0, &long_detail()),
                {
                    "id": "broken",
                    "measure": "reported",
                    "command": exits(5),
                    "unit": "requests",
                    "direction": "max",
                    "threshold": 1,
                },
            ],
        }),
    );
}

#[test]
fn the_verdict_and_every_failing_budget_come_first_then_each_result_opens_with_its_verdict() {
    let fixture = Fixture::new();
    mixed(&fixture);
    let text = fixture.run(["check"]);
    text.expect_status(3);
    let report = fixture
        .run(["check", "--json"])
        .expect_status(3)
        .check_report();
    let lines: Vec<&str> = text.stdout.lines().collect();

    // The opening: the verdict, then the over and the errored budget, before anything else.
    assert_eq!(
        lines[..4],
        [
            "check failed: 2 of 4 budgets fail it (1 over, 1 error)",
            "  over   bundle-size: 1,235 requests, max 800 requests, 435 requests over",
            "  error  broken: node exited with status 5",
            "",
        ],
        "{}",
        text.stdout
    );
    assert_eq!(
        result(&report, "broken")["error"],
        "node exited with status 5"
    );

    // Linux and macOS have a load average and Windows has none; Linux and Windows report
    // available memory and macOS does not.
    let load = if cfg!(unix) { r"[0-9.,]+" } else { "unknown" };
    let mem = if cfg!(any(target_os = "linux", windows)) {
        r"[0-9,]+ MiB available"
    } else {
        "available memory unknown"
    };
    let host = Regex::new(&format!(
        r"^  host: load {load} on [0-9]+ CPUs?, {mem}; dispatches=3 flaky=unknown$"
    ))
    .unwrap();
    let verdict = Regex::new(r"^(?P<verdict>within|over|error) +(?P<id>[a-z-]+): ").unwrap();

    // Each result: its verdict line, its host line, then for a failing one its detail.
    let blocks: Vec<&[&str]> = lines[4..].split(|line| line.is_empty()).collect();
    let ids: Vec<&str> = blocks
        .iter()
        .map(|block| {
            let captures = verdict
                .captures(block[0])
                .unwrap_or_else(|| panic!("not a verdict line: {}", block[0]));
            assert!(!block[0].contains("host"), "{}", block[0]);
            assert!(!block[0].contains("load"), "{}", block[0]);
            let id = captures.name("id").unwrap().as_str();
            assert_eq!(
                &captures["verdict"],
                result(&report, id)["verdict"].as_str().unwrap()
            );
            assert!(host.is_match(block[1]), "not a host line: {}", block[1]);
            id
        })
        .collect();
    assert_eq!(ids, ["gate-time", "free-tier", "bundle-size", "broken"]);
    assert_eq!(
        blocks[0][0],
        "within gate-time: 1,395 requests, max 1,800 requests, 405 requests under"
    );
    assert_eq!(
        blocks[1][0],
        "within free-tier: 0.25 requests, min 0 requests, 0.25 requests above"
    );
    // A within result prints no detail, even one it has.
    assert_eq!(blocks[0].len(), 2, "{:?}", blocks[0]);
    assert!(!text.stdout.contains("WITHIN-DETAIL"), "{}", text.stdout);

    // The over result's detail: its first ten lines, each cut to 200 characters, then one
    // line saying what was left out and where all of it is.
    let over = blocks[2];
    assert_eq!(over.len(), 2 + 10 + 1, "{over:#?}");
    assert_eq!(over[2], "    detail line 0");
    assert_eq!(
        over[6],
        format!("    detail line 4 {}…", "x".repeat(186)),
        "a long line is cut to 200 characters"
    );
    assert_eq!(over[11], "    detail line 9");
    assert_eq!(
        over[12],
        "    … detail cut: 30 more lines and 300 characters from long lines left out; \
         --json and --save-results hold all of it"
    );
    assert_eq!(blocks[3].len(), 2, "{:?}", blocks[3]);
    assert!(text.stdout.ends_with('\n'), "{}", text.stdout);

    // After the report, stderr says the errored budget's command wrote nothing.
    assert!(
        text.stderr.ends_with(
            "\nonebudgetspec: output of error budget broken (budgets.yaml):\n  (it wrote nothing)\n"
        ),
        "{}",
        text.stderr
    );

    // The JSON report for the same run still carries the whole detail.
    assert_eq!(result(&report, "bundle-size")["detail"], long_detail());
    assert_eq!(result(&report, "gate-time")["detail"], "WITHIN-DETAIL");
}

#[test]
fn a_passing_check_says_so_and_a_failing_detail_prints_whole_under_the_bound() {
    let fixture = Fixture::new();
    fixture.budgets(
        "budgets.yaml",
        &file(&[
            detailed("steady", 4.0, "max", 10.0, "4 of 10 calls hit the cache"),
            detailed("empty", 4.0, "max", 10.0, ""),
        ]),
    );
    let none = fixture.run(["check", "--label", "absent"]);
    assert_eq!(
        none.expect_status(0).stdout,
        "check passed: no budget was measured\n"
    );
    let passing = fixture.run(["check"]);
    passing.expect_status(0);
    let lines: Vec<&str> = passing.stdout.lines().collect();
    assert_eq!(lines[0], "check passed: all 2 budgets within their limits");
    assert_eq!(lines[1], "", "{}", passing.stdout);
    assert!(!passing.stdout.contains("calls hit"), "{}", passing.stdout);

    fixture.budgets(
        "budgets.yaml",
        &file(&[detailed(
            "grew",
            900.0,
            "max",
            800.0,
            "vendor chunk: 610 requests\napp chunk: 290 requests\n\n  nested: 4",
        )]),
    );
    let failing = fixture.run(["check"]);
    failing.expect_status(1);
    let lines: Vec<&str> = failing.stdout.lines().collect();
    assert_eq!(
        lines[..2],
        [
            "check failed: 1 of 1 budget fails it (1 over, 0 errors)",
            "  over   grew: 900 requests, max 800 requests, 100 requests over",
        ]
    );
    assert_eq!(
        lines[3],
        "over   grew: 900 requests, max 800 requests, 100 requests over"
    );
    // Under the bound, the detail is whole, each line indented by four spaces.
    assert_eq!(
        lines[5..],
        [
            "    vendor chunk: 610 requests",
            "    app chunk: 290 requests",
            "    ",
            "      nested: 4",
        ]
    );
}
