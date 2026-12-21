//! Ranked budgets over ten times today's data, listed from a filled host cache: 20
//! repositories holding 10,000 budgets, 5,000 in one, each with 200 measured base commits.
//! The binary and the workload's writer are built with the release profile into a target
//! directory of their own, as a person runs the binary; the writer fills a host cache as a
//! provider would. Five `history list --json` runs each answer the first 50 rows with no
//! provider request, and the median of their wall seconds is recorded with its detail in
//! `crates/onebudgetspec-e2e/telemetry/history-query.json`, which the
//! `history-query-seconds` budget registered beside it reads.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use onebudgetspec_e2e::history::{
    Host, SCALE_BUDGETS, SCALE_COMMITS, SCALE_REPOSITORIES, provider_command, scale_repository,
};
use onebudgetspec_e2e::peak::wait_measured;
use serde_json::{Value, json};

/// The runs whose median is recorded.
const RUNS: usize = 5;

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Build the release binary and the workload's writer, in a target directory of their own,
/// free of the instrumentation the surrounding test run may set; their directory.
fn release_build() -> PathBuf {
    let target = workspace().join("target").join("history-scale");
    let mut cargo = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cargo
        .current_dir(workspace())
        .args([
            "build",
            "--quiet",
            "--release",
            "--locked",
            "-p",
            "onebudgetspec",
            "-p",
            "onebudgetspec-e2e",
            "--bin",
            "onebudgetspec",
            "--bin",
            "onebudgetspec-e2e-scale",
            "--target-dir",
        ])
        .arg(&target);
    for (name, _) in std::env::vars_os() {
        let name = name.to_string_lossy().into_owned();
        if name.starts_with("CARGO_LLVM_COV")
            || name.starts_with("CARGO_ENCODED_RUSTFLAGS")
            || name.ends_with("RUSTFLAGS")
            || name.starts_with("RUSTC_WRAPPER")
            || name.starts_with("RUSTC_WORKSPACE_WRAPPER")
            || name == "LLVM_PROFILE_FILE"
            || name == "CARGO_TARGET_DIR"
            || name == "CARGO_BUILD_TARGET_DIR"
        {
            cargo.env_remove(name);
        }
    }
    let built = cargo.status().expect("cargo runs");
    assert!(built.success(), "the release build failed: {built}");
    target.join("release")
}

fn executable(directory: &Path, name: &str) -> PathBuf {
    directory.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

/// Every file under `directory` and their bytes together.
fn files(directory: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![directory.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in std::fs::read_dir(&next).expect("readable").flatten() {
            if entry.path().is_dir() {
                pending.push(entry.path());
            } else {
                found.push(entry.path());
            }
        }
    }
    found
}

/// A working directory listing every repository of the workload, its provider `host`'s.
fn write_settings(directory: &Path, host: &Host) {
    let repositories = (0..SCALE_REPOSITORIES).fold(String::new(), |mut text, index| {
        let _ = writeln!(text, "  - repository: {}", scale_repository(index));
        text
    });
    std::fs::write(
        directory.join("onebudgetspec.yaml"),
        format!(
            "provider: {}\ncache: {{from: host}}\nrepositories:\n{repositories}",
            json!(provider_command(host))
        ),
    )
    .expect("settings");
    for inner in ["xdg", "home"] {
        std::fs::create_dir_all(directory.join(inner)).expect("a directory");
    }
}

fn median(mut values: Vec<Duration>) -> Duration {
    values.sort();
    values[values.len() / 2]
}

#[test]
fn ranked_budgets_over_ten_times_today_s_data_are_listed_from_the_cache_alone() {
    let release = release_build();
    let dir = tempfile::tempdir().expect("a directory");
    let cache = dir.path().join("cache");
    let written = Command::new(executable(&release, "onebudgetspec-e2e-scale"))
        .arg(&cache)
        .status()
        .expect("the writer runs");
    assert!(written.success(), "the workload is written");
    // A provider that logs every request: none is expected.
    let host = Host::new();
    write_settings(dir.path(), &host);
    let binary = executable(&release, "onebudgetspec");
    let ask = || {
        let mut command = Command::new(&binary);
        command
            .args([
                "history",
                "list",
                "--json",
                "--until",
                "2026-02-01T00:00:00Z",
            ])
            .current_dir(dir.path())
            .env("ONEBUDGETSPEC_CACHE_DIR", &cache)
            .env("XDG_CONFIG_HOME", dir.path().join("xdg"))
            .env("HOME", dir.path().join("home"))
            .env("APPDATA", dir.path().join("xdg"))
            .env("LOCALAPPDATA", dir.path().join("home"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    };
    let mut seconds = Vec::new();
    let mut peak: f64 = 0.0;
    let mut answer = Value::Null;
    for _ in 0..RUNS {
        let started = Instant::now();
        let measured = wait_measured(ask().spawn().expect("the binary runs"));
        seconds.push(started.elapsed());
        assert_eq!(measured.status, 0, "{}", measured.stderr);
        answer = serde_json::from_str(&measured.stdout).expect("a history-list");
        peak = peak.max(measured.mib);
    }
    assert!(
        host.requests().is_empty(),
        "no provider request: {:?}",
        host.requests()
    );
    assert_eq!(
        answer["totals"]["budgets"].as_u64(),
        Some(SCALE_BUDGETS as u64)
    );
    assert_eq!(answer["rows"].as_array().map(Vec::len), Some(50));
    assert_eq!(
        answer["units"].as_array().map(Vec::len),
        Some(SCALE_REPOSITORIES)
    );
    assert!(
        answer["units"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|unit| unit["runs"].as_u64() == Some(SCALE_COMMITS as u64))
    );
    // What reading every file the cache holds takes alone, the rest being analysing and
    // writing the answer.
    let cached = files(&cache);
    let started = Instant::now();
    let bytes: u64 = cached
        .iter()
        .map(|path| std::fs::read(path).expect("a cached file").len() as u64)
        .sum();
    let read = started.elapsed();
    let total = median(seconds.clone());
    let telemetry = json!({
        "schema_version": 1,
        "seconds": total.as_secs_f64(),
        "runs": seconds.iter().map(Duration::as_secs_f64).collect::<Vec<_>>(),
        "read_seconds": read.as_secs_f64(),
        // What reading the files alone leaves of the run: starting, analysing and writing.
        "beyond_reading_seconds": total.saturating_sub(read).as_secs_f64(),
        "peak_mib": peak,
        "peak_reading": if cfg!(windows) {
            "GetProcessMemoryInfo PeakWorkingSetSize of the history list process, the largest of its runs"
        } else {
            "wait4 ru_maxrss of the history list process, the largest of its runs"
        },
        "cache_mib": f64::from(u32::try_from(bytes / 1024).unwrap_or(u32::MAX)) / 1024.0,
        "repositories": SCALE_REPOSITORIES,
        "budgets": SCALE_BUDGETS,
        "commits": SCALE_COMMITS,
        "rows": 50,
        "platform": std::env::consts::OS,
        "cpus": std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get),
    });
    let path = workspace().join("crates/onebudgetspec-e2e/telemetry/history-query.json");
    std::fs::create_dir_all(path.parent().expect("a directory")).expect("made");
    std::fs::write(&path, serde_json::to_vec_pretty(&telemetry).expect("JSON")).expect("written");
}
