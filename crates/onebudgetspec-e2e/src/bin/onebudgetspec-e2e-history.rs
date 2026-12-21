//! A Rust program that keeps history current through the library, as another program on the
//! same host would beside the binary: `onebudgetspec-e2e-history [REPOSITORY]...`.
//!
//! It resolves the settings as the binary does, opens the provider and cache they name,
//! calls `history::refresh` for the repositories given (else the configured ones) and
//! prints one line per repository: its runs held and requests made. A failure exits 3 with
//! the reason on stderr.

use std::fmt::Write as _;
use std::process::ExitCode;

use onebudgetspec_core::config::{self, Sources};
use onebudgetspec_core::history::{self, Store};

fn main() -> ExitCode {
    let named: Vec<String> = std::env::args().skip(1).collect();
    match refresh(&named) {
        Ok(lines) => match std::io::Write::write_all(&mut std::io::stdout(), lines.as_bytes()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("onebudgetspec-e2e-history: cannot print what is held: {error}");
                ExitCode::from(3)
            }
        },
        Err(error) => {
            eprintln!("onebudgetspec-e2e-history: {error}");
            ExitCode::from(3)
        }
    }
}

fn refresh(named: &[String]) -> Result<String, String> {
    let sources = Sources::from_process(Vec::new(), None).map_err(|error| error.to_string())?;
    let configuration = config::resolve(&sources).map_err(|error| error.to_string())?;
    let store = Store::open(
        configuration.history(),
        &sources.environment,
        sources.working_directory.clone(),
    )
    .map_err(|error| error.reason)?;
    let units = store
        .units(configuration.history(), named)
        .map_err(|error| error.reason)?;
    let refreshed = history::refresh(&store, &units).map_err(|error| error.reason)?;
    let mut lines = String::new();
    for unit in &refreshed {
        let _ = writeln!(
            lines,
            "{}: {} base run(s) held; {} request(s)",
            unit.repository,
            unit.runs,
            unit.cost.requests()
        );
    }
    Ok(lines)
}
