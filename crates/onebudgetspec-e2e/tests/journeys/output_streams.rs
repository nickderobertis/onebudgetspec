//! A command's own output never reaches stdout, which is only the report. By default it is
//! captured: while measuring, stderr gets one progress line per budget and none of the
//! commands' output; after the report, the bounded tail of each over or errored budget's
//! output. `--stream-output` copies every command's output to stderr live instead. However
//! loud a command, the check keeps only that tail of it.

use std::process::{Command, Stdio};

use onebudgetspec_e2e::peak::{Measured, wait_measured};
use regex::Regex;
use serde_json::{Value, json};

use crate::common::{Fixture, Run, node, results, write_result};

fn noisy(fixture: &Fixture) {
    fixture.budgets(
        "budgets.yaml",
        &json!({
            "schema_version": 1,
            "conditions": [{
                "name": "noisy_condition",
                "command": node("console.log(\"CONDITION-OUT\"); console.error(\"CONDITION-ERR\");", &[]),
            }],
            "budgets": [{
                "id": "noisy",
                "measure": "reported",
                "command": node(
                    &format!(
                        "console.log(\"BUDGET-OUT\"); console.error(\"BUDGET-ERR\"); {}",
                        write_result(r#"{"value": 1}"#)
                    ),
                    &[],
                ),
                "unit": "runs",
                "direction": "max",
                "threshold": 2,
            }],
        }),
    );
}

const MARKS: [&str; 4] = ["CONDITION-OUT", "CONDITION-ERR", "BUDGET-OUT", "BUDGET-ERR"];

/// The report's text with the condition's recorded value, the one command output it holds,
/// taken out.
fn without_condition_value(report: &Value) -> String {
    let mut rest = report.clone();
    rest["results"][0]["host"]["conditions"]
        .as_object_mut()
        .unwrap()
        .remove("noisy_condition");
    rest.to_string()
}

#[test]
fn json_stdout_is_exactly_one_report_and_streamed_command_output_is_on_stderr() {
    let fixture = Fixture::new();
    noisy(&fixture);
    for streaming in [false, true] {
        let mut args = vec!["check", "--output", "json"];
        if streaming {
            args.push("--stream-output");
        }
        let run = fixture.run(&args);
        let report = run.expect_status(0).check_report();
        assert_eq!(results(&report).len(), 1);
        assert_eq!(
            results(&report)[0]["host"]["conditions"]["noisy_condition"],
            "CONDITION-OUT"
        );
        // Stdout parsed as one report, so nothing else was printed there. The condition's
        // stdout is its recorded value; past that one field, no command output is in it.
        let rest = without_condition_value(&report);
        for mark in MARKS {
            assert!(
                !rest.contains(mark),
                "{mark} leaked onto stdout:\n{}",
                run.stdout
            );
            // Captured, a within budget's output and a condition's are printed nowhere.
            assert_eq!(
                run.stderr.contains(mark),
                streaming,
                "{args:?}: {mark}:\n{}",
                run.stderr
            );
        }
    }
}

#[test]
fn text_stdout_holds_none_of_the_command_output_beyond_recorded_conditions() {
    let fixture = Fixture::new();
    noisy(&fixture);
    for args in [&["check"][..], &["check", "--stream-output"][..]] {
        let run = fixture.run(args);
        run.expect_status(0);
        assert!(
            run.stdout
                .starts_with("check passed: 1 budget, within its limit\n"),
            "{}",
            run.stdout
        );
        // The condition's stdout is its recorded value, so it appears on the host line as
        // `noisy_condition=CONDITION-OUT` and nowhere else.
        assert!(
            run.stdout.contains(" noisy_condition=CONDITION-OUT"),
            "{}",
            run.stdout
        );
        let rest = run.stdout.replace(" noisy_condition=CONDITION-OUT", "");
        for mark in MARKS {
            assert!(
                !rest.contains(mark),
                "{mark} leaked onto stdout:\n{}",
                run.stdout
            );
        }
    }
}

/// A `reported` budget whose command prints `lines` numbered lines, alternating between
/// stdout and stderr and each marked with `mark`, then reports `value` against a limit of 10.
fn loud(id: &str, mark: &str, lines: u32, value: u32) -> Value {
    json!({
        "id": id,
        "measure": "reported",
        "command": node(
            &format!(
                "for (let i = 0; i < {lines}; i++) {{ \
                 (i % 2 ? console.error : console.log)(`{mark} line ${{i}}`); }} {}",
                write_result(&format!("{{\"value\": {value}}}"))
            ),
            &[],
        ),
        "unit": "runs",
        "direction": "max",
        "threshold": 10,
    })
}

fn loud_pair(fixture: &Fixture) {
    fixture.budgets(
        "budgets.yaml",
        &crate::common::file(&[
            loud("quiet-within", "WITHIN", 200, 1),
            loud("loud-over", "OVER", 200, 11),
        ]),
    );
}

#[test]
fn captured_output_shows_progress_while_measuring_and_only_a_failures_tail_after() {
    let fixture = Fixture::new();
    loud_pair(&fixture);
    let run = fixture.run(["check"]);
    run.expect_status(1);
    let marker = "\nonebudgetspec: output of over budget loud-over (budgets.yaml):\n";
    let (measuring, after) = run
        .stderr
        .split_once(marker)
        .unwrap_or_else(|| panic!("no failure tail on stderr:\n{}", run.stderr));
    // While measuring: one progress line per budget, and no command's output.
    assert_eq!(
        measuring.lines().collect::<Vec<_>>(),
        [
            "onebudgetspec: measuring quiet-within (1/2)",
            "onebudgetspec: measuring loud-over (2/2)",
        ]
    );
    // After the report: the over budget's last lines of each stream, none of its earlier
    // ones, and nothing of the within budget's.
    assert!(!after.contains("WITHIN"), "{after}");
    assert!(after.contains("\n    OVER line 198\n"), "{after}");
    assert!(after.ends_with("\n    OVER line 199\n"), "{after}");
    assert!(after.contains("  stdout, last 20 lines; "), "{after}");
    assert!(after.contains("  stderr, last 20 lines; "), "{after}");
    assert!(!after.contains("OVER line 159\n"), "{after}");
    assert!(after.contains("    OVER line 161\n"), "{after}");
    assert_eq!(after.matches("OVER line").count(), 40, "{after}");
    // Stdout is the report alone.
    assert!(!run.stdout.contains("OVER line"), "{}", run.stdout);
    assert!(!run.stdout.contains("WITHIN line"), "{}", run.stdout);
    assert!(
        run.stdout
            .starts_with("check failed: 1 of 2 budgets fails it"),
        "{}",
        run.stdout
    );
}

#[test]
fn streamed_output_reaches_stderr_live_and_whole_for_every_budget() {
    let fixture = Fixture::new();
    loud_pair(&fixture);
    let run = fixture.run(["check", "--stream-output"]);
    run.expect_status(1);
    for mark in ["WITHIN", "OVER"] {
        for line in 0..200 {
            assert!(
                run.stderr.contains(&format!("{mark} line {line}\n")),
                "{mark} line {line} missing:\n{}",
                run.stderr
            );
        }
    }
    // Live: the within budget's output comes before the over budget's starts, and no
    // progress line or tail is printed.
    let within = run.stderr.rfind("WITHIN line").unwrap();
    assert!(within < run.stderr.find("OVER line").unwrap());
    assert!(
        !run.stderr.contains("onebudgetspec: measuring"),
        "{}",
        run.stderr
    );
    assert!(
        !run.stderr.contains("onebudgetspec: output of"),
        "{}",
        run.stderr
    );
    assert!(!run.stdout.contains(" line "), "{}", run.stdout);
}

/// Bytes the loud command writes to each stream: 128 writes of 1 MiB.
const LOUD_BYTES: u64 = 128 * 1024 * 1024;

/// A `node` one-liner writing 128 MiB to stdout and 128 MiB to stderr in alternating 1 MiB
/// writes of 64-byte lines, `<stream> chunk <c> line <l>` padded with dots, then reporting
/// 2 runs against a limit of 1. Each line is written into one reused buffer, digit by digit:
/// a string per line would grow Node's own heap past what the budget allows `check`.
const LOUDEST: &str = "const fs = require(\"fs\"); const b = Buffer.alloc(1048576); \
    const put = (fd) => { let at = 0; while (at < b.length) { \
    try { at += fs.writeSync(fd, b, at); } catch (e) { if (e.code !== \"EAGAIN\") throw e; } } }; \
    for (let c = 0; c < 128; c++) for (const [fd, name] of [[1, \"stdout\"], [2, \"stderr\"]]) { \
    const head = Buffer.from(`${name} chunk ${c} line `); \
    for (let l = 0; l < 16384; l++) { const at = l * 64; \
    const end = at + head.copy(b, at) + (l > 9999 ? 5 : l > 999 ? 4 : l > 99 ? 3 : l > 9 ? 2 : 1); \
    let n = l; let i = end; do { b[--i] = 48 + (n % 10); n = Math.floor(n / 10); } while (n > 0); \
    b[end] = 32; b.fill(46, end + 1, at + 63); b[at + 63] = 10; } put(fd); } \
    fs.writeFileSync(process.env.ONEBUDGETSPEC_RESULT, JSON.stringify({ value: 2 }));";

/// Run `command` to its end, reading both streams, and take its peak memory as the budget
/// `onebudgetspec-check-output-peak-memory` measures it.
fn run_measured(command: &mut Command) -> (Run, Measured) {
    let measured = wait_measured(crate::common::spawn(command));
    let run = Run {
        status: measured.status,
        stdout: measured.stdout.clone(),
        stderr: measured.stderr.clone(),
    };
    (run, measured)
}

/// Over a budget whose command prints 128 MiB to each stream, the check completes, prints
/// the last lines of each after its report under a notice of how much was left out, and
/// records its peak memory for that budget, which this test reads no figure of.
#[test]
fn a_command_printing_256_mib_is_captured_in_bounded_memory() {
    let fixture = Fixture::new();
    fixture.budgets(
        "budgets.yaml",
        &crate::common::file(&[json!({
            "id": "loudest",
            "measure": "reported",
            "command": node(LOUDEST, &[]),
            "unit": "runs",
            "direction": "max",
            "threshold": 1,
        })]),
    );
    let (run, peak) = run_measured(
        Command::new(crate::common::binary())
            .arg("check")
            .current_dir(fixture.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    );
    run.expect_status(1);
    assert!(
        run.stdout
            .starts_with("check failed: 1 of 1 budget fails it (1 over, 0 errors)\n"),
        "{}",
        run.stdout
    );
    let marker = "onebudgetspec: output of over budget loudest (budgets.yaml):\n";
    let tail = &run.stderr[run
        .stderr
        .find(marker)
        .unwrap_or_else(|| panic!("no failure tail:\n{}", run.stderr))..];
    for stream in ["stdout", "stderr"] {
        let last = format!("    {stream} chunk 127 line 16383 ");
        assert!(
            tail.contains(&last),
            "{stream}'s last line missing:\n{tail}"
        );
        let notice = Regex::new(&format!(
            r"\n  {stream}, last 20 lines; [0-9,]+ earlier bytes left out \(--stream-output prints all of it live\):\n"
        ))
        .unwrap();
        assert!(notice.is_match(tail), "{stream}'s notice missing:\n{tail}");
    }
    assert!(!tail.contains("chunk 0 "), "{tail}");
    assert!(!tail.contains("chunk 126 "), "{tail}");
    assert_eq!(
        tail.lines().filter(|line| line.contains(" chunk ")).count(),
        40
    );
    assert!(
        !run.stdout.contains(" chunk "),
        "the report holds no command output"
    );

    let telemetry = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("telemetry/check-output-peak-memory.json");
    std::fs::create_dir_all(telemetry.parent().unwrap()).unwrap();
    std::fs::write(
        &telemetry,
        serde_json::to_string_pretty(&json!({
            "schema_version": 1,
            "peak_mib": peak.mib,
            "platform": std::env::consts::OS,
            "reading": peak.reading,
            "stdout_bytes": LOUD_BYTES,
            "stderr_bytes": LOUD_BYTES,
            "failure_tail_chars": tail.chars().count(),
        }))
        .unwrap(),
    )
    .unwrap();
}

/// A report that cannot be written is an error: exit status 3 and the reason on stderr,
/// for every verb that writes one, even when every budget is within, and for `history
/// refresh` once it has stored what it fetched.
// Linux only: /dev/full, a device that refuses every write, exists only there.
#[cfg(target_os = "linux")]
#[test]
fn an_unwritable_stdout_is_reported_on_stderr() {
    use onebudgetspec_e2e::history::{CacheKind, Host, REPOSITORY, Setup, generated, save_history};
    let fixture = Fixture::new();
    noisy(&fixture);
    for args in [
        &["check", "--json"][..],
        &["check"][..],
        &["validate"][..],
        &["list", "--json"][..],
        &["schema"][..],
    ] {
        let full = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .expect("/dev/full opens for writing");
        let output = crate::common::spawn(
            std::process::Command::new(crate::common::binary())
                .args(args)
                .current_dir(fixture.path())
                .stdin(std::process::Stdio::null())
                .stdout(full)
                .stderr(std::process::Stdio::piped()),
        )
        .wait_with_output()
        .expect("onebudgetspec's output is read");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(3), "{args:?}: {stderr}");
        assert!(
            stderr.contains("onebudgetspec: cannot write the report: No space left on device"),
            "{args:?}: {stderr}"
        );
    }

    // `history refresh` fetches and stores what is new, then cannot say what it holds.
    let host = Host::new();
    let history = generated(7, 4);
    save_history(&host, &history, 3);
    let setup = Setup::new(&host, CacheKind::Host, "");
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .expect("/dev/full opens for writing");
    let output = crate::common::spawn(
        std::process::Command::new(crate::common::binary())
            .args(["history", "refresh", "--unit", REPOSITORY])
            .envs(setup.environment())
            .current_dir(setup.path())
            .stdin(std::process::Stdio::null())
            .stdout(full)
            .stderr(std::process::Stdio::piped()),
    )
    .wait_with_output()
    .expect("onebudgetspec's output is read");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(3), "history refresh: {stderr}");
    assert!(
        stderr.contains("onebudgetspec: cannot write the report: No space left on device"),
        "history refresh: {stderr}"
    );
    assert!(
        host.count("entry") > 0,
        "it fetched before it wrote: {stderr}"
    );
}
