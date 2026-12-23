//! The JSON Schema bundle `onebudgetspec schema` prints.
//!
//! It is emitted from the types in [`crate::model`] and [`crate::report`] rather than
//! committed, so a consumer generating against it can never drift from what this library
//! reads and writes: they are the same types.

use schemars::schema_for;
use serde_json::{Value, json};

use crate::measured::{
    BudgetsFileWire, FiguresDocument, MeasuredComparison, MeasuredInput, MeasuredList,
    MeasuredReport, MeasuredRun,
};

/// The bundle's own version, bumped whenever any root's schema changes — added, removed,
/// renamed or altered inside. The golden digest in `tests/schema.rs` fails until it moves.
pub const SCHEMA_BUNDLE_VERSION: u32 = 12;

/// The bundle: `{"version": ..., "roots": {"budgets-file", "check-report", "list-report", ...}}`,
/// each root a self-contained JSON Schema (draft 2020-12).
#[must_use]
pub fn schema_bundle() -> Value {
    json!({
        "version": SCHEMA_BUNDLE_VERSION,
        "roots": {
            "budgets-file": schema_for!(BudgetsFileWire),
            "check-report": schema_for!(MeasuredReport),
            "list-report": schema_for!(MeasuredList),
            "budget-run": schema_for!(MeasuredRun),
            "comparison-input": schema_for!(MeasuredInput),
            "comparison-report": schema_for!(MeasuredComparison),
            "rolling-history": schema_for!(crate::comparison::RollingHistory),
            "publish-request": schema_for!(crate::delivery::PublishRequest),
            "delivery-result": schema_for!(crate::delivery::DeliveryResult),
            "report-history": schema_for!(crate::delivery::ReportHistory),
            "subjects": schema_for!(crate::subjects::Subjects),
            "subjects-report": schema_for!(crate::subjects::SubjectsReport),
            "figures": schema_for!(FiguresDocument),
            "config-show": schema_for!(crate::config::Configuration),
            "history-pack": schema_for!(crate::history::HistoryPack),
            "history-update": schema_for!(crate::history::HistoryUpdate),
            "history-change": schema_for!(crate::history::HistoryChange),
            "history-list": schema_for!(crate::history::HistoryList),
            "history-tree": schema_for!(crate::history::HistoryTree),
            "history-budget": schema_for!(crate::history::HistoryBudget),
            "history-shifts": schema_for!(crate::history::HistoryShifts),
            "history-index": schema_for!(crate::history::HistoryIndex),
            "history-unavailable": schema_for!(crate::history::HistoryUnavailable),
        },
    })
}
