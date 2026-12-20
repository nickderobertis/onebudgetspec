//! A Rust program that records figures measured elsewhere through the library:
//! `onebudgetspec-e2e-record BUDGETS FIGURES SAVE [--not-finite ID]`.
//!
//! It loads BUDGETS, reads the figures document FIGURES with `measured::read_figures`, calls
//! `SelectedBudgets::record_measured` over every budget, saves the report to SAVE and prints
//! it as JSON, exiting with the report's status. `--not-finite ID` replaces that figure's
//! value with NaN first, which only a caller in Rust can hold. A refusal exits 2 with the
//! reason on stderr, having saved and printed nothing.

use std::path::PathBuf;
use std::process::ExitCode;

use onebudgetspec_core::load;
use onebudgetspec_core::measured::read_figures;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (budgets, figures, save, not_finite) = match args.as_slice() {
        [budgets, figures, save] => (budgets, figures, save, None),
        [budgets, figures, save, flag, id] if flag == "--not-finite" => {
            (budgets, figures, save, Some(id))
        }
        _ => {
            eprintln!("usage: onebudgetspec-e2e-record BUDGETS FIGURES SAVE [--not-finite ID]");
            return ExitCode::from(64);
        }
    };
    match record(budgets, figures, save, not_finite) {
        Ok((json, code)) => {
            println!("{json}");
            ExitCode::from(u8::try_from(code).unwrap_or(1))
        }
        Err(error) => {
            eprintln!("onebudgetspec-e2e-record: {error}");
            ExitCode::from(2)
        }
    }
}

fn record(
    budgets: &str,
    figures: &str,
    save: &str,
    not_finite: Option<&String>,
) -> Result<(String, i32), String> {
    let budgets = load(&[PathBuf::from(budgets)], false).map_err(|error| error.to_string())?;
    let text = std::fs::read(figures).map_err(|error| format!("{figures}: {error}"))?;
    let mut figures = read_figures(&text).map_err(|error| error.to_string())?;
    for figure in &mut figures {
        if not_finite == Some(&figure.id) {
            figure.value = f64::NAN;
        }
    }
    let report = budgets
        .all()
        .record_measured(&figures)
        .map_err(|error| error.to_string())?;
    report
        .save(save.as_ref())
        .map_err(|error| format!("{save}: {error}"))?;
    let json = serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?;
    Ok((json, report.exit_code()))
}
