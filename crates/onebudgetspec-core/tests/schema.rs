//! The schema bundle's golden digest.
//!
//! Every consumer generates against the bundle `onebudgetspec schema` prints, so it may
//! change only on purpose: when this test fails, the change was to the contract. Bump
//! `SCHEMA_BUNDLE_VERSION`, then record the new digest and version in `schema.golden`.

use std::fmt::Write;

use onebudgetspec_core::comparison::{BudgetRun, ComparisonInput, ComparisonReport};
use onebudgetspec_core::{
    BudgetsFile, CheckReport, ListReport, SCHEMA_BUNDLE_VERSION, schema_bundle,
};
use schemars::schema_for;
use serde_json::Value;
use sha2::{Digest, Sha256};

const GOLDEN: &str = include_str!("../schema.golden");

#[test]
fn the_bundle_matches_its_golden_digest() {
    let text = canonical(&schema_bundle());
    let digest = Sha256::digest(text.as_bytes())
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        });
    let actual = format!("version {SCHEMA_BUNDLE_VERSION}\nsha256 {digest}\n");
    assert_eq!(
        GOLDEN, actual,
        "the schema bundle changed; if that is intended, bump SCHEMA_BUNDLE_VERSION and write\n{actual}into crates/onebudgetspec-core/schema.golden"
    );
}

/// The bundle with every object's keys sorted, so the digest does not depend on whether a
/// build happens to enable `serde_json`'s insertion-ordered maps.
fn canonical(value: &Value) -> String {
    match value {
        Value::Object(fields) => {
            let mut keys: Vec<_> = fields.keys().collect();
            keys.sort();
            let members: Vec<String> = keys
                .into_iter()
                .map(|key| format!("{}:{}", Value::String(key.clone()), canonical(&fields[key])))
                .collect();
            format!("{{{}}}", members.join(","))
        }
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(canonical).collect();
            format!("[{}]", items.join(","))
        }
        scalar => scalar.to_string(),
    }
}

/// `list` reports every field a budget declares, plus its file: a field added to the
/// budgets file but not to the list report fails here.
#[test]
fn a_listed_budget_carries_every_budget_field_and_its_file() {
    let bundle = schema_bundle();
    let properties = |root: &str, definition: &str| -> Vec<String> {
        let mut names: Vec<String> = bundle["roots"][root]["$defs"][definition]["properties"]
            .as_object()
            .unwrap_or_else(|| panic!("{root} defines no {definition}"))
            .keys()
            .cloned()
            .collect();
        names.sort();
        names
    };
    let mut expected = properties("budgets-file", "Budget");
    expected.push("file".to_owned());
    expected.sort();
    assert_eq!(properties("list-report", "ListedBudget"), expected);
}

/// The condition names a file may not use are exactly the host values every result
/// records, so adding or renaming a host value cannot leave the refusal stale.
#[test]
fn the_reserved_condition_names_are_the_sampled_host_values() {
    let bundle = schema_bundle();
    let mut sampled: Vec<String> = bundle["roots"]["check-report"]["$defs"]["Host"]["properties"]
        .as_object()
        .expect("the check report defines Host")
        .keys()
        .filter(|name| name.as_str() != "conditions")
        .cloned()
        .collect();
    sampled.sort();
    let mut reserved = onebudgetspec_core::model::RESERVED_CONDITION_NAMES.map(str::to_owned);
    reserved.sort();
    assert_eq!(sampled, reserved);
}

/// A subject's `report` is today's check report, carrying none of this release's additions:
/// the subjects report's definitions of it, its results and their host are `CheckReport`'s
/// own, which the check-report root is with its additions left out.
#[test]
fn a_subjects_report_holds_the_check_report_unchanged() {
    let bundle = schema_bundle();
    let check = &serde_json::to_value(schema_for!(CheckReport)).unwrap();
    let subjects = &bundle["roots"]["subjects-report"];
    assert_eq!(
        subjects["$defs"]["SubjectReport"]["properties"]["report"]["$ref"],
        "#/$defs/CheckReport"
    );
    let embedded = &subjects["$defs"]["CheckReport"];
    for key in ["properties", "required", "type", "additionalProperties"] {
        assert_eq!(embedded[key], check[key], "CheckReport's {key} differs");
    }
    assert!(
        embedded["properties"].is_object(),
        "subjects-report defines no CheckReport"
    );
    for definition in ["CheckResult", "Host", "Verdict", "Direction"] {
        assert!(
            check["$defs"][definition].is_object(),
            "CheckReport defines no {definition}"
        );
        assert_eq!(
            subjects["$defs"][definition], check["$defs"][definition],
            "{definition} differs between CheckReport and subjects-report"
        );
    }
}

/// The members this release adds to a document, and the definitions only they use.
const ADDITIONS: [&str; 5] = [
    "samples",
    "measured_at",
    "link",
    "commit_related",
    "analysis",
];
const ADDED_DEFINITIONS: [&str; 21] = [
    "Link",
    "SavedAnalysis",
    // What a comparison's `analysis` holds.
    "ComparisonAnalysis",
    "JudgedBudget",
    "RemovedBudget",
    "Analysis",
    "Setting",
    "CountSetting",
    "Layer",
    "Step",
    "Noise",
    "Commit",
    "Regression",
    "RegressionState",
    "Level",
    "LimitChange",
    "Suspects",
    "Span",
    "Remeasured",
    "Remeasure",
    "MeasuredAs",
];

/// Each root a measured type is emitted from is today's type's schema exactly, beside its
/// additions, every one optional: today's types and the measured ones cannot drift apart.
#[test]
fn each_measured_root_is_todays_schema_with_optional_additions() {
    let bundle = schema_bundle();
    let today = [
        (
            "budgets-file",
            serde_json::to_value(schema_for!(BudgetsFile)),
        ),
        (
            "check-report",
            serde_json::to_value(schema_for!(CheckReport)),
        ),
        ("list-report", serde_json::to_value(schema_for!(ListReport))),
        ("budget-run", serde_json::to_value(schema_for!(BudgetRun))),
        (
            "comparison-input",
            serde_json::to_value(schema_for!(ComparisonInput)),
        ),
        (
            "comparison-report",
            serde_json::to_value(schema_for!(ComparisonReport)),
        ),
    ];
    for (root, today) in today {
        let mut emitted = bundle["roots"][root].clone();
        let mut found = Vec::new();
        strip_additions(&mut emitted, &mut found);
        assert!(!found.is_empty(), "{root} carries no addition");
        assert_eq!(emitted, today.unwrap(), "{root} differs from today's type");
    }
}

/// Remove every addition from `schema`, recording each found, and fail on one required.
fn strip_additions(schema: &mut Value, found: &mut Vec<String>) {
    match schema {
        Value::Object(fields) => {
            if let Some(Value::Array(required)) = fields.get("required") {
                for name in ADDITIONS {
                    assert!(
                        !required.contains(&Value::from(name)),
                        "the addition {name} is required"
                    );
                }
            }
            if let Some(Value::Object(properties)) = fields.get_mut("properties") {
                for name in ADDITIONS {
                    if properties.remove(name).is_some() {
                        found.push(name.to_owned());
                    }
                }
            }
            if let Some(Value::Object(definitions)) = fields.get_mut("$defs") {
                for name in ADDED_DEFINITIONS {
                    definitions.remove(name);
                }
            }
            for value in fields.values_mut() {
                strip_additions(value, found);
            }
        }
        Value::Array(items) => {
            for item in items {
                strip_additions(item, found);
            }
        }
        _ => {}
    }
}

/// A history document's copy of one of the history's own types, taking each of its members
/// unchanged and adding only `added`: a member the original gains or changes fails here
/// until the copy holds it too.
fn holds_every_member_of(copy: &Value, original: &Value, added: &[&str], what: &str) {
    let members = |schema: &Value| -> serde_json::Map<String, Value> {
        let mut members = schema["properties"]
            .as_object()
            .expect("properties")
            .clone();
        for member in members.values_mut() {
            if let Some(member) = member.as_object_mut() {
                member.remove("description");
            }
        }
        members
    };
    let mut copied = members(copy);
    for member in added {
        assert!(copied.remove(*member).is_some(), "{what} adds no {member}");
    }
    assert_eq!(copied, members(original), "{what}'s members");
    let mut required: Vec<Value> = copy["required"].as_array().expect("required").clone();
    required.retain(|member| !added.iter().any(|added| member == added));
    assert_eq!(
        &required,
        original["required"].as_array().expect("required"),
        "{what}"
    );
}

#[test]
fn a_budget_s_steps_and_an_index_s_changes_hold_every_member_of_a_step_and_a_change() {
    use onebudgetspec_core::history::{BudgetStep, Change, IndexChange, Step};
    let value = |schema| serde_json::to_value(schema).expect("JSON");
    holds_every_member_of(
        &value(schema_for!(BudgetStep)),
        &value(schema_for!(Step)),
        &["stretch"],
        "BudgetStep",
    );
    holds_every_member_of(
        &value(schema_for!(IndexChange)),
        &value(schema_for!(Change)),
        &["state"],
        "IndexChange",
    );
}

/// An export's index is a list of every row: each member of `history-list`, its rows those
/// of an index, and the budgets removed and changes exported beside them.
#[test]
fn an_index_holds_every_member_of_a_list() {
    use onebudgetspec_core::history::{HistoryIndex, HistoryList};
    let without_rows = |schema: Value, row: &str| {
        let mut schema = schema;
        let rows = schema["properties"]
            .as_object_mut()
            .expect("properties")
            .remove("rows")
            .expect("rows");
        assert_eq!(rows["items"]["$ref"], format!("#/$defs/{row}"));
        schema
    };
    holds_every_member_of(
        &without_rows(
            serde_json::to_value(schema_for!(HistoryIndex)).unwrap(),
            "IndexRow",
        ),
        &without_rows(
            serde_json::to_value(schema_for!(HistoryList)).unwrap(),
            "BudgetRow",
        ),
        &["removed", "exported_changes"],
        "HistoryIndex",
    );
}

/// A stretch states each thing whose change starts a new one, as `remeasured` names it.
#[test]
fn a_stretch_states_everything_whose_change_remeasures_a_budget() {
    use onebudgetspec_core::history::{BudgetStretch, Remeasure};
    let stretch = serde_json::to_value(schema_for!(BudgetStretch)).unwrap();
    let remeasure = serde_json::to_value(schema_for!(Remeasure)).unwrap();
    let names: Vec<&str> = remeasure["oneOf"]
        .as_array()
        .map(|choices| {
            choices
                .iter()
                .filter_map(|choice| choice["const"].as_str())
                .collect()
        })
        .or_else(|| {
            remeasure["enum"]
                .as_array()
                .map(|names| names.iter().filter_map(Value::as_str).collect())
        })
        .expect("Remeasure's names");
    assert!(!names.is_empty());
    for name in names {
        // A stretch's own `unit` would read as the budget's, so it says `measure_unit`.
        let member = if name == "unit" { "measure_unit" } else { name };
        assert!(
            stretch["properties"].get(member).is_some(),
            "a stretch states no {member}"
        );
        assert!(
            stretch["required"]
                .as_array()
                .unwrap()
                .iter()
                .any(|required| required == member),
            "a stretch may leave out {member}"
        );
    }
}
