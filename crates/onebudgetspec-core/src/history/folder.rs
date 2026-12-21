//! A single quiet host: runs recorded into a folder in place of CI artifacts, measured once
//! the host's 1-minute load is low.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{SecondsFormat, Utc};

use super::provider::Workspace;
use crate::CheckReport;
use crate::comparison::BudgetRun;
use crate::measured::{MeasuredList, MeasuredReport, MeasuredRun, SavedAnalysis};

/// The variable naming a file to read the 1-minute load from in place of the platform's,
/// for a host whose own figure is kept elsewhere, such as a container's: the file's first
/// number is the load.
pub const LOAD_FROM_ENV: &str = "ONEBUDGETSPEC_LOAD_FROM";
/// How long `--when-load-below` waits for the load to fall when no limit is given.
pub const QUIET_WAIT_DEFAULT: Duration = Duration::from_hours(1);
/// How often the load is read while waiting.
pub const LOAD_POLL: Duration = Duration::from_secs(1);

/// The run a check of `workspace` recorded: its report, its catalog, the `analysis` its
/// project file states, and the commit and branch it measured.
#[must_use]
pub fn folder_run(
    workspace: &Workspace,
    report: MeasuredReport,
    list: MeasuredList,
    analysis: Option<SavedAnalysis>,
    folder: &Path,
) -> MeasuredRun {
    let completed = Utc::now();
    let run_id = completed.format("%Y%m%dT%H%M%S%.9fZ").to_string();
    let mut run = MeasuredRun::from_parts(
        BudgetRun {
            schema_version: 1,
            repository: workspace.repository.clone(),
            head_sha: workspace.head_sha.clone(),
            base_ref: workspace.head_ref.clone(),
            run_id: run_id.clone(),
            run_url: format!(
                "file://{}",
                folder
                    .join(file_name(&run_id, &workspace.head_sha))
                    .display()
            ),
            attempt: 1,
            completed_at: completed.to_rfc3339_opts(SecondsFormat::Nanos, true),
            catalog: Vec::new(),
            results: CheckReport {
                schema_version: 1,
                results: Vec::new(),
            },
            unavailable: Vec::new(),
            enforcement_exclude_labels: Vec::new(),
            result_notes: Vec::new(),
        },
        report,
        list,
    );
    run.analysis = analysis;
    run
}

/// The file a run is recorded in: its run id and commit, each kept to letters, digits, `.`
/// and `-`, so that no run names a path outside the folder.
fn file_name(run_id: &str, head_sha: &str) -> String {
    let safe = |text: &str| -> String {
        text.chars()
            .filter(|letter| letter.is_ascii_alphanumeric() || matches!(letter, '.' | '-'))
            .collect::<String>()
            .trim_start_matches('.')
            .to_owned()
    };
    format!("{}-{}.json", safe(run_id), safe(head_sha))
}

/// Append `run` to `folder`, creating it, as one file named by its completion and commit,
/// written whole or not at all; where it was written.
///
/// # Errors
/// When the folder or the file cannot be written.
pub fn record(folder: &Path, run: &MeasuredRun) -> io::Result<PathBuf> {
    let path = folder.join(file_name(&run.run.run_id, &run.run.head_sha));
    crate::report::save_json(run, &path)?;
    Ok(path)
}

/// The host's 1-minute load: the first number of the file [`LOAD_FROM_ENV`] names in
/// `environment`, else the platform's; `None` where neither reports one, as on Windows.
#[must_use]
pub fn one_minute_load(environment: &[(String, String)]) -> Option<f64> {
    let named = environment
        .iter()
        .rev()
        .find(|(name, _)| name == LOAD_FROM_ENV)
        .map(|(_, value)| value.as_str())
        .filter(|value| !value.is_empty());
    match named {
        Some(path) => std::fs::read_to_string(path)
            .ok()?
            .split_whitespace()
            .next()?
            .parse::<f64>()
            .ok()
            .filter(|load| load.is_finite() && *load >= 0.0),
        None => crate::host::load1(),
    }
}

/// How waiting for a quiet host ended.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Quiet {
    /// The load fell under the limit.
    Below {
        /// The load then.
        load: f64,
    },
    /// The time allowed passed with the load still at or over the limit.
    StillBusy {
        /// The last load read.
        load: f64,
    },
    /// The platform reports no load.
    Unknown,
}

/// A 1-minute load to wait for the host to fall under: a finite number above 0.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoadLimit(f64);

impl LoadLimit {
    /// The limit `load`; `None` unless it is finite and above 0.
    #[must_use]
    pub fn new(load: f64) -> Option<Self> {
        (load.is_finite() && load > 0.0).then_some(Self(load))
    }

    /// The load.
    #[must_use]
    pub fn value(self) -> f64 {
        self.0
    }
}

/// Wait, reading `load` every [`LOAD_POLL`], until it is under `below`, for at most
/// `at_most`; `waiting` hears the load each time it is still too high. A reading that is not
/// a finite number of at least 0 is no reading.
pub fn wait_until_quiet(
    below: LoadLimit,
    at_most: Duration,
    mut load: impl FnMut() -> Option<f64>,
    mut waiting: impl FnMut(f64),
) -> Quiet {
    let started = Instant::now();
    loop {
        let Some(now) = load().filter(|now| now.is_finite() && *now >= 0.0) else {
            return Quiet::Unknown;
        };
        if now < below.0 {
            return Quiet::Below { load: now };
        }
        let spent = started.elapsed();
        if spent >= at_most {
            return Quiet::StillBusy { load: now };
        }
        waiting(now);
        std::thread::sleep(LOAD_POLL.min(at_most.saturating_sub(spent)));
    }
}
