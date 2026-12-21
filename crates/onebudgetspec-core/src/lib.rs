//! Register measurable budgets in `budgets.yaml` files and gate on them.
//!
//! This crate holds the behaviour; the `onebudgetspec` binary parses arguments, calls it
//! and renders what it returns.
//!
//! ```no_run
//! use std::path::PathBuf;
//!
//! use onebudgetspec_core::{Selection, load};
//!
//! let budgets = load(&[PathBuf::from("budgets.yaml")], false)?;
//! let selected = budgets.select(&Selection {
//!     labels: vec!["nightly".into()],
//!     ..Selection::default()
//! })?;
//! let report = selected.check();
//! std::process::exit(report.exit_code());
//! # Ok::<(), onebudgetspec_core::Error>(())
//! ```
//!
//! Every selected budget is measured exactly once, in file order, one at a time: there is
//! no retry or repeat. Saved comparisons never execute a measuring command. Over budget
//! is a result, not something to re-measure until it passes.
//!
//! [`check_subjects`] checks one selection once per subject, each in its own directory and
//! environment, and reports each subject's verdicts apart.
//!
//! A `reported` budget's command, when written in Rust, writes its result with [`report()`],
//! or with [`Report`] to hand over the samples it took, when its figure was really taken
//! and a link of its own. [`measured`] holds what a result, a budget and a run carry beyond
//! today's types, and records a figure measured elsewhere as a result; [`config`] resolves
//! the layered settings, whose defaults [`history`] declares.

pub mod comparison;
pub mod config;
pub mod delivery;
mod error;
pub mod history;
mod host;
mod load;
mod measure;
pub mod measured;
pub mod model;
pub mod report;
mod reporter;
mod schema;
mod select;
pub mod subjects;
#[cfg(feature = "testing")]
pub mod testing;
pub mod text;

pub use error::Error;
pub use load::{Budgets, Discovered, LoadedFile, discover, load, load_discovered};
pub use measure::{
    CapturedOutput, Checked, CommandOutput, OUTPUT_TAIL_BYTES, OutputTail, UNKNOWN, judge,
};
pub use model::{Budget, BudgetsFile, Condition, Direction, Measure};
pub use report::{CheckReport, CheckResult, Host, ListReport, ListedBudget, Verdict, exit};
pub use reporter::{Report, report};
pub use schema::{SCHEMA_BUNDLE_VERSION, schema_bundle};
pub use select::{Selected, SelectedBudgets, Selection};
pub use subjects::{
    CheckedSubjects, Subject, SubjectReport, Subjects, SubjectsReport, Unanswered, check_subjects,
    check_subjects_with,
};

pub use comparison::{compare, render_markdown, render_text};
pub use delivery::merge_standing_report;
