//! `check --when-load-below N` measures only once the host's 1-minute load is under `N`:
//! it waits, saying the load, and measures and records once the load falls. When
//! `--wait-at-most` passes first it measures and records nothing, says what the load was and
//! exits 4. Where no load is reported it refuses with 2 before measuring, as it does a
//! `--wait-at-most` given with no load to wait for. The load is read
//! from the file `ONEBUDGETSPEC_LOAD_FROM` names, as a host whose own figure is kept
//! elsewhere gives it, so a journey can move it; on Windows, with no such file, the platform
//! itself reports none.

use std::fs::{self, File};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use onebudgetspec_e2e::history::{CacheKind, Host, Setup, generated};

use crate::common::{binary, spawn};
use crate::folder::{budgets, measured, recorded};

/// The repository the quiet host measures.
const LOCAL: &str = "example.test/owner/quiet";

fn quiet_host(host: &Host) -> Setup {
    let history = generated(97, 2);
    host.set_commits(&history.base.commits);
    host.set_workspace(LOCAL, &history.commit(1).sha, "main", true);
    let setup = Setup::new(
        host,
        CacheKind::Host,
        &format!("  - repository: {LOCAL}\n    measurements: {{from: folder, path: results}}\n"),
    );
    budgets(&setup, 7.0);
    setup
}

/// Run `check --record` with `args`, the load read from `load`; its status and stderr.
fn check(setup: &Setup, load: Option<&str>, args: &[&str]) -> (Option<i32>, String) {
    let stderr = setup.path().join("stderr.log");
    let mut command = Command::new(binary());
    command
        .args(["check", "--record"])
        .args(args)
        .current_dir(setup.path())
        .envs(setup.environment())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(File::create(&stderr).expect("a log"));
    if let Some(load) = load {
        command.env("ONEBUDGETSPEC_LOAD_FROM", setup.path().join(load));
    }
    let status = spawn(&mut command).wait().expect("waited");
    (
        status.code(),
        fs::read_to_string(stderr).unwrap_or_default(),
    )
}

#[test]
fn it_measures_once_the_load_falls() {
    let host = Host::new();
    let setup = quiet_host(&host);
    fs::write(setup.path().join("load"), "9.5 4.0 2.0 1/300 4242\n").expect("the load");
    let stderr = setup.path().join("stderr.log");
    let mut command = Command::new(binary());
    command
        .args([
            "check",
            "--record",
            "--when-load-below",
            "2",
            "--wait-at-most",
            "120",
        ])
        .current_dir(setup.path())
        .envs(setup.environment())
        .env("ONEBUDGETSPEC_LOAD_FROM", setup.path().join("load"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(File::create(&stderr).expect("a log"));
    let mut child = spawn(&mut command);
    let deadline = Instant::now() + Duration::from_mins(1);
    while !fs::read_to_string(&stderr)
        .unwrap_or_default()
        .contains("waiting for the 1-minute load (9.5) to fall under 2")
    {
        assert!(Instant::now() < deadline, "it never said it waits");
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        measured(&setup),
        0,
        "nothing is measured while the load is high"
    );
    assert!(recorded(&setup).is_empty());
    fs::write(setup.path().join("load"), "0.4\n").expect("the load falls");
    let status = child.wait().expect("waited");
    assert_eq!(
        status.code(),
        Some(0),
        "{}",
        fs::read_to_string(&stderr).unwrap_or_default()
    );
    assert_eq!(measured(&setup), 1);
    assert_eq!(recorded(&setup).len(), 1);
}

#[test]
fn when_the_limit_passes_it_measures_and_records_nothing_and_exits_4() {
    let host = Host::new();
    let setup = quiet_host(&host);
    fs::write(setup.path().join("load"), "9").expect("the load");
    let (status, stderr) = check(
        &setup,
        Some("load"),
        &["--when-load-below", "2", "--wait-at-most", "1"],
    );
    assert_eq!(status, Some(4), "{stderr}");
    assert!(
        stderr.contains("the 1-minute load was still 9 after 1 seconds"),
        "{stderr}"
    );
    assert_eq!(measured(&setup), 0);
    assert!(recorded(&setup).is_empty());
}

#[test]
fn where_no_load_is_reported_it_refuses_before_measuring() {
    let host = Host::new();
    let setup = quiet_host(&host);
    fs::write(setup.path().join("load"), "").expect("no load");
    let (status, stderr) = check(&setup, Some("load"), &["--when-load-below", "2"]);
    assert_eq!(status, Some(2), "{stderr}");
    assert!(stderr.contains("this platform reports none"), "{stderr}");
    assert_eq!(measured(&setup), 0);
    assert!(recorded(&setup).is_empty());

    let (status, stderr) = check(&setup, None, &["--when-load-below", "0"]);
    assert_eq!(status, Some(2), "a load limit must be above 0: {stderr}");
}

#[test]
fn a_wait_with_no_load_to_wait_for_is_refused_before_measuring() {
    let host = Host::new();
    let setup = quiet_host(&host);
    fs::write(setup.path().join("load"), "0.1").expect("a quiet load");
    let (status, stderr) = check(&setup, Some("load"), &["--wait-at-most", "5"]);
    assert_eq!(status, Some(2), "{stderr}");
    assert!(
        stderr.contains("--when-load-below"),
        "it names the flag the wait needs: {stderr}"
    );
    assert_eq!(measured(&setup), 0);
    assert!(recorded(&setup).is_empty());
}

// Only Windows reports no load of its own; elsewhere the platform's load is always there.
#[cfg(windows)]
#[test]
fn windows_reports_no_load_and_is_refused() {
    let host = Host::new();
    let setup = quiet_host(&host);
    let (status, stderr) = check(&setup, None, &["--when-load-below", "2"]);
    assert_eq!(status, Some(2), "{stderr}");
    assert_eq!(measured(&setup), 0);
}
