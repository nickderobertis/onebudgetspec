//! `--json` is a shorthand for `--output json` on every verb but `history refresh`, which
//! prints text only, refuses both, and is the one exception the README states.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use crate::common::{Fixture, file, reported};

/// Drop the per-run fields so two runs of the same check compare equal.
fn stable(mut report: Value) -> Value {
    if let Some(results) = report["results"].as_array_mut() {
        for result in results {
            for key in ["started_at", "ended_at"] {
                result[key] = json!("<time>");
            }
            result["host"]["load1"] = json!("<load>");
            result["host"]["mem_available_mib"] = json!("<mem>");
        }
    }
    report
}

#[test]
fn json_and_output_json_print_the_same_on_every_verb() {
    let fixture = Fixture::new();
    fixture.budgets(
        "budgets.yaml",
        &file(&[
            reported("one", 1.0, "max", 2.0),
            reported("two", 3.0, "max", 2.0),
        ]),
    );

    let short = fixture.run(["check", "--json"]);
    let long = fixture.run(["check", "--output", "json"]);
    assert_eq!((short.status, long.status), (1, 1));
    assert_eq!(stable(short.check_report()), stable(long.check_report()));

    for verb in ["validate", "list", "schema"] {
        let short = fixture.run([verb, "--json"]);
        let long = fixture.run([verb, "--output", "json"]);
        assert_eq!(short.status, 0, "{verb}: {}", short.stderr);
        assert_eq!(short.stdout, long.stdout, "{verb}");
        assert_eq!(short.status, long.status, "{verb}");
        short.json();
    }
    fixture.run(["validate", "--json"]).list_report();
    fixture.run(["list", "--json"]).list_report();
    assert!(fixture.run(["schema", "--json"]).json()["roots"]["check-report"].is_object());

    let both = fixture.run(["list", "--json", "--output", "text"]);
    both.expect_status(2);
}

#[test]
fn history_refresh_refuses_json_as_the_readme_says() {
    let readme = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../README.md"))
        .expect("the README");
    let stated = readme.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        stated.contains(
            "Every verb but `history refresh` takes `--output text|json` (`--json` for short); \
             `history refresh` prints text only and refuses `--json` and `--output json` with exit 2."
        ),
        "the README states the one verb that prints no JSON"
    );

    let fixture = Fixture::new();
    for flags in [&["--json"][..], &["--output", "json"]] {
        let refused = fixture.run(["history", "refresh"].iter().chain(flags));
        refused.expect_status(2);
        assert!(
            refused.stderr.contains("history refresh prints text only"),
            "{flags:?}: {}",
            refused.stderr
        );
        assert!(refused.stdout.is_empty(), "{flags:?}: {}", refused.stdout);
    }
}
