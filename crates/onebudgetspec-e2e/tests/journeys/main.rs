//! The journeys: the built `onebudgetspec` binary driven as a subprocess over temporary
//! directories holding real `budgets.yaml` files and real commands. AGENTS.md lists what
//! each journey file proves, and a test there fails when that list and these files part.

mod common;

mod budget_id;
mod command_environment;
mod command_stderr;
mod comparison;
mod compatibility;
mod conditions;
mod configuration;
mod detail;
mod discovery;
mod elapsed;
mod errors;
mod files;
mod folder;
mod history;
mod history_cache;
mod history_claims;
mod history_export;
mod history_judged;
mod history_rolling;
mod history_text;
mod host;
mod invalid_files;
mod json_flag;
mod list;
mod measurement_order;
mod output_streams;
mod quiet_host;
mod readme;
mod record;
mod report_layout;
mod report_text;
mod returned_conditions;
mod rust_report;
mod sample_reporting;
mod save_results;
mod saved_report;
mod selection;
mod standing_report;
mod subjects;
mod text_output;
mod validate;
mod verdicts;
