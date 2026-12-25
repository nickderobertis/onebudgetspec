//! Two programs at once fetch each thing once between them. Two real processes, started
//! together on an empty cache, then after one new base entry arrives, then when nothing is
//! new, both end holding the full and correct history while the provider receives one
//! listing of each artifact a look and one download for each entry between them; in each round the provider holds
//! its first answer until the other process says it is waiting. That holds with the host
//! directory and with the README's cache program, for two runs of the binary and for the
//! binary beside a program built on the Rust SDK. A holder renews its claim past its first
//! 15 seconds while the provider holds its answer, and the one waiting is never granted it
//! meanwhile. A holder killed mid-listing or mid-download leaves the one waiting to make that
//! request again, and no other; a holder whose request fails leaves it to ask for itself. A
//! cache that knows only `get` and `put` still leaves both with the full history. The
//! README's cache program refuses a malformed request, keeps a claim to its holder's mark, and
//! clears the directory a dead taker left once it is older than any claim.

use std::fs;
use std::io::{BufRead as _, BufReader, Read as _};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use onebudgetspec_core::history::{self, AnalysisSettings};
use onebudgetspec_core::testing::Generated;
use onebudgetspec_e2e::history::{
    CacheKind, Host, REPOSITORY, Setup, generated, save_history, unit,
};
use serde_json::Value;

use crate::common::{binary, spawn};

/// The Rust program that refreshes through the library.
const SDK_PROGRAM: &str = env!("CARGO_BIN_EXE_onebudgetspec-e2e-history");
/// What a program says once while it waits for another's claim.
const WAITING: &str = "waiting for another program fetching";
/// The longest any step of these journeys may take.
const PATIENCE: Duration = Duration::from_secs(90);

/// Which program refreshes.
#[derive(Clone, Copy)]
enum Program {
    Binary,
    Sdk,
}

/// A process running, its stderr read line by line as it comes.
struct Watched {
    child: Child,
    stderr: Arc<Mutex<String>>,
    reader: Option<JoinHandle<()>>,
}

impl Watched {
    fn start(program: Program, setup: &Setup) -> Self {
        let mut command = match program {
            Program::Binary => {
                let mut command = Command::new(binary());
                command.args(["history", "refresh", "--unit", REPOSITORY]);
                command
            }
            Program::Sdk => {
                let mut command = Command::new(SDK_PROGRAM);
                command.arg(REPOSITORY);
                command
            }
        };
        command
            .current_dir(setup.path())
            .envs(setup.environment())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = spawn(&mut command);
        let stream = child.stderr.take().expect("stderr is piped");
        let stderr = Arc::new(Mutex::new(String::new()));
        let shared = Arc::clone(&stderr);
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stream).lines().map_while(Result::ok) {
                let mut text = shared.lock().unwrap_or_else(PoisonError::into_inner);
                text.push_str(&line);
                text.push('\n');
            }
        });
        Self {
            child,
            stderr,
            reader: Some(reader),
        }
    }

    fn stderr(&self) -> String {
        self.stderr
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn says(&self, text: &str) -> bool {
        self.stderr().contains(text)
    }

    /// Its exit status, stdout and stderr once it ends.
    fn finish(mut self) -> (ExitStatus, String, String) {
        let deadline = Instant::now() + PATIENCE;
        let status = loop {
            if let Some(status) = self.child.try_wait().expect("waited") {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "the process did not end:\n{}",
                self.stderr()
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        let mut stdout = String::new();
        if let Some(mut out) = self.child.stdout.take() {
            out.read_to_string(&mut stdout).expect("stdout read");
        }
        if let Some(reader) = self.reader.take() {
            reader.join().expect("stderr read");
        }
        (status, stdout, self.stderr())
    }

    fn kill(mut self) {
        self.child.kill().expect("killed");
        self.child.wait().expect("reaped");
    }
}

/// Wait until `ready` holds, failing with `what` after [`PATIENCE`].
fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn succeeded((status, stdout, stderr): (ExitStatus, String, String)) -> String {
    assert!(
        status.success(),
        "{status}\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    stderr
}

/// How many requests of `op` the provider has answered.
fn answered(host: &Host, op: &str) -> usize {
    host.log()
        .iter()
        .filter(|line| line["answered"] == op)
        .count()
}

/// Start both, holding the provider's first `op` until one of them says it is waiting;
/// both must succeed.
fn together(host: &Host, setup: &Setup, programs: [Program; 2], op: &str, round: &str) {
    let earlier = answered(host, op);
    host.hold(op, round);
    let first = Watched::start(programs[0], setup);
    let second = Watched::start(programs[1], setup);
    until(&format!("one program waits in {round}"), || {
        first.says(WAITING) || second.says(WAITING)
    });
    assert_eq!(
        answered(host, op),
        earlier,
        "the provider answered before the other was seen waiting"
    );
    host.release(round);
    succeeded(first.finish());
    succeeded(second.finish());
}

/// Both programs hold `history`'s runs up to commit `at`, as its own compact history gives
/// them, and reading them asks the provider nothing.
fn holds_everything(host: &Host, setup: &Setup, history: &Generated, at: usize) {
    let asked = host.requests().len();
    let held = history::held(&setup.store(host), &unit()).expect("held");
    assert_eq!(
        host.requests().len(),
        asked,
        "reading what is held asks nothing"
    );
    let shas: Vec<&str> = held
        .commits()
        .iter()
        .map(|commit| commit.sha.as_str())
        .collect();
    let expected: Vec<&str> = (0..=at).map(|at| history.commit(at).sha.as_str()).collect();
    assert_eq!(shas, expected);
    let analysed = held.analyse(None, &AnalysisSettings::default());
    assert_eq!(analysed.budgets.len(), 3);
    assert!(analysed.rejected.is_empty(), "{:?}", analysed.rejected);
}

fn two_at_once(kind: CacheKind, programs: [Program; 2]) {
    let host = Host::new();
    let history = generated(61, 30);
    for at in 0..29 {
        save_history(&host, &history, at);
    }
    let setup = Setup::new(&host, kind, "");

    // Each look lists the rolling entries, the compact histories and the results once
    // between them.
    together(&host, &setup, programs, "entries", "release-empty");
    assert_eq!(
        (host.count("entries"), host.count("entry")),
        (3, 1),
        "{:#?}",
        host.requests()
    );
    holds_everything(&host, &setup, &history, 28);

    save_history(&host, &history, 29);
    together(&host, &setup, programs, "entries", "release-new");
    assert_eq!(
        (host.count("entries"), host.count("entry")),
        (6, 2),
        "{:#?}",
        host.requests()
    );
    holds_everything(&host, &setup, &history, 29);

    together(&host, &setup, programs, "entries", "release-quiet");
    assert_eq!(
        (host.count("entries"), host.count("entry")),
        (9, 2),
        "{:#?}",
        host.requests()
    );
    holds_everything(&host, &setup, &history, 29);
}

#[test]
fn two_binaries_fetch_each_thing_once_through_the_host_directory() {
    two_at_once(CacheKind::Host, [Program::Binary, Program::Binary]);
}

#[test]
fn two_binaries_fetch_each_thing_once_through_a_program_cache() {
    two_at_once(CacheKind::Program, [Program::Binary, Program::Binary]);
}

#[test]
fn the_binary_and_a_rust_program_fetch_each_thing_once_through_the_host_directory() {
    two_at_once(CacheKind::Host, [Program::Binary, Program::Sdk]);
}

#[test]
fn the_binary_and_a_rust_program_fetch_each_thing_once_through_a_program_cache() {
    two_at_once(CacheKind::Program, [Program::Sdk, Program::Binary]);
}

/// Every claim's stamp the cache holds now: its mark and until when it holds.
fn stamps(setup: &Setup) -> Vec<(String, DateTime<Utc>)> {
    let (directory, until) = match setup.kind {
        CacheKind::Host => (
            setup.host_cache().join("layout-1").join("claims"),
            "expires_at",
        ),
        _ => (setup.program_cache(), "until"),
    };
    let Ok(listed) = fs::read_dir(directory) else {
        return Vec::new();
    };
    listed
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "claim"))
        .filter_map(|entry| fs::read(entry.path()).ok())
        .filter_map(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .filter_map(|stamp| {
            let mark = stamp["claim"].as_str()?.to_owned();
            let held = match &stamp[until] {
                Value::String(text) => DateTime::parse_from_rfc3339(text).ok()?.with_timezone(&Utc),
                Value::Number(millis) => DateTime::from_timestamp_millis(millis.as_i64()?)?,
                _ => return None,
            };
            Some((mark, held))
        })
        .collect()
}

/// Hold the provider's answer to `op` past the claim's first 15 seconds while a second
/// process waits: the claim is renewed before they are over and stays the first one's.
fn renewed_past_fifteen_seconds(host: &Host, setup: &Setup, op: &str, round: &str) {
    host.hold(op, round);
    let first = Watched::start(Program::Binary, setup);
    until(&format!("the provider holds {op}"), || host.held_any(op));
    let granted = Instant::now();
    // Read before the second starts, which can take past the first renewal on a slow host.
    let mut initial = Vec::new();
    until("the claim's stamp is read", || {
        initial = stamps(setup);
        !initial.is_empty()
    });
    assert_eq!(initial.len(), 1, "one claim is held: {initial:?}");
    let (mark, expires) = initial[0].clone();
    let mut renewed_by = None;
    let second = Watched::start(Program::Binary, setup);
    until("the second waits", || {
        if renewed_by.is_none()
            && stamps(setup)
                .iter()
                .any(|(held, until)| *held == mark && *until > expires)
        {
            renewed_by = Some(granted.elapsed());
        }
        second.says(WAITING)
    });
    let asked = host.count(op);
    while granted.elapsed() < Duration::from_secs(17) {
        let now = stamps(setup);
        // A stamp being replaced can be unreadable for a moment, as on Windows.
        if now.is_empty() {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        assert_eq!(now.len(), 1, "one claim is held: {now:?}");
        assert_eq!(now[0].0, mark, "the claim stays the first one's");
        if renewed_by.is_none() && now[0].1 > expires {
            renewed_by = Some(granted.elapsed());
        }
        assert_eq!(host.count(op), asked, "nobody else asks");
        std::thread::sleep(Duration::from_millis(100));
    }
    let renewed_by = renewed_by.expect("the claim was renewed");
    assert!(
        renewed_by < Duration::from_secs(15),
        "renewed after {renewed_by:?}"
    );
    assert!(second.says(WAITING) && !first.says(WAITING));
    host.release(round);
    succeeded(first.finish());
    succeeded(second.finish());
}

fn renewal(kind: CacheKind) {
    let host = Host::new();
    let history = generated(67, 20);
    for at in 0..20 {
        save_history(&host, &history, at);
    }
    let setup = Setup::new(&host, kind, "");
    renewed_past_fifteen_seconds(&host, &setup, "entries", "release-listing");
    assert_eq!((host.count("entries"), host.count("entry")), (3, 1));
    // Then a download is held, with a fresh cache: the first lists every artifact and
    // downloads, and the second, starting after those listings, lists them again and waits
    // for the download.
    let fresh = Setup::new(&host, kind, "");
    let listed = host.count("entries");
    renewed_past_fifteen_seconds(&host, &fresh, "entry", "release-download");
    assert_eq!(
        (host.count("entries"), host.count("entry")),
        (listed + 6, 2)
    );
    holds_everything(&host, &setup, &history, 19);
    holds_everything(&host, &fresh, &history, 19);
}

#[test]
fn a_claim_is_renewed_while_its_holder_fetches_through_a_program_cache() {
    renewal(CacheKind::Program);
}

#[test]
fn a_claim_is_renewed_while_its_holder_fetches_through_the_host_directory() {
    renewal(CacheKind::Host);
}

/// Kill the holder while the provider holds its `op`, with a second process already
/// waiting: that one makes the interrupted request again and no other.
fn killed_holder(kind: CacheKind, op: &str) {
    let host = Host::new();
    let history = generated(71, 15);
    for at in 0..15 {
        save_history(&host, &history, at);
    }
    let setup = Setup::new(&host, kind, "");
    host.hold(op, "release-orphan");
    let first = Watched::start(Program::Binary, &setup);
    until(&format!("the provider holds {op}"), || host.held_any(op));
    let second = Watched::start(Program::Binary, &setup);
    until("the second waits", || second.says(WAITING));
    let before = (host.count("entries"), host.count("entry"));
    first.kill();
    let stderr = succeeded(second.finish());
    // The killed one's request was interrupted; the provider still holds it, and is let go.
    host.release("release-orphan");
    let after = (host.count("entries"), host.count("entry"));
    // Listing again, the one waiting lists the two artifacts after it, as every look does.
    let expected = if op == "entries" {
        (before.0 + 3, before.1 + 1)
    } else {
        (before.0, before.1 + 1)
    };
    assert_eq!(after, expected, "{stderr}\n{:#?}", host.requests());
    holds_everything(&host, &setup, &history, 14);
}

#[test]
fn a_holder_killed_during_a_listing_leaves_the_one_waiting_to_list_through_the_host_directory() {
    killed_holder(CacheKind::Host, "entries");
}

#[test]
fn a_holder_killed_during_a_download_leaves_the_one_waiting_to_download_through_the_host_directory()
{
    killed_holder(CacheKind::Host, "entry");
}

#[test]
fn a_holder_killed_during_a_listing_leaves_the_one_waiting_to_list_through_a_program_cache() {
    killed_holder(CacheKind::Program, "entries");
}

#[test]
fn a_holder_killed_during_a_download_leaves_the_one_waiting_to_download_through_a_program_cache() {
    killed_holder(CacheKind::Program, "entry");
}

#[test]
fn a_holder_whose_request_fails_leaves_the_one_waiting_to_ask_for_itself() {
    let host = Host::new();
    let history = generated(73, 10);
    for at in 0..10 {
        save_history(&host, &history, at);
    }
    let setup = Setup::new(&host, CacheKind::Host, "");
    host.hold("entries", "release-failing");
    host.fail("entries");
    let first = Watched::start(Program::Binary, &setup);
    until("the provider holds the listing", || {
        host.held_any("entries")
    });
    let second = Watched::start(Program::Binary, &setup);
    until("the second waits", || second.says(WAITING));
    host.release("release-failing");
    let (status, _, stderr) = first.finish();
    assert_eq!(status.code(), Some(3), "{stderr}");
    assert!(stderr.contains("the host refused entries"), "{stderr}");
    succeeded(second.finish());
    assert_eq!((host.count("entries"), host.count("entry")), (4, 1));
    holds_everything(&host, &setup, &history, 9);
}

#[test]
fn a_cache_that_knows_only_get_and_put_still_gives_both_the_full_history() {
    let host = Host::new();
    let history = generated(79, 18);
    for at in 0..18 {
        save_history(&host, &history, at);
    }
    let setup = Setup::new(&host, CacheKind::Plain, "");
    let first = Watched::start(Program::Binary, &setup);
    let second = Watched::start(Program::Sdk, &setup);
    let first = succeeded(first.finish());
    let second = succeeded(second.finish());
    assert!(!first.contains(WAITING) && !second.contains(WAITING));
    holds_everything(&host, &setup, &history, 17);
    let downloads = host.count("entry");
    assert!((1..=2).contains(&downloads), "{downloads}");
}

#[test]
fn takers_of_a_claim_that_ran_out_are_granted_it_one_at_most_by_the_readme_s_cache() {
    let host = Host::new();
    let setup = Setup::new(&host, CacheKind::Program, "");
    let program = setup.path().join("budget-cache.mjs");
    let ask = |request: &str| {
        let mut command = Command::new("node");
        command
            .arg(&program)
            .arg(setup.program_cache())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = spawn(&mut command);
        std::io::Write::write_all(&mut child.stdin.take().expect("stdin"), request.as_bytes())
            .expect("the request is sent");
        child
    };
    let first = ask(r#"{"op":"claim","key":"k","seconds":0}"#)
        .wait_with_output()
        .expect("answered");
    assert!(String::from_utf8_lossy(&first.stdout).contains("granted"));
    std::thread::sleep(Duration::from_millis(20));
    let takers: Vec<Child> = (0..8)
        .map(|_| ask(r#"{"op":"claim","key":"k","seconds":15}"#))
        .collect();
    let granted = takers
        .into_iter()
        .map(|taker| taker.wait_with_output().expect("answered"))
        .filter(|answer| String::from_utf8_lossy(&answer.stdout).contains("granted"))
        .count();
    assert_eq!(granted, 1);
    let refused = ask(r#"{"op":"claim","key":"k","seconds":"soon"}"#)
        .wait_with_output()
        .expect("answered");
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("not a request"));
}

/// What the README's cache program of `setup` answers `request`: its stdout, whether it
/// succeeded, and its stderr.
fn ask_readme_cache(setup: &Setup, request: &str) -> (Value, bool, String) {
    let mut command = Command::new("node");
    command
        .arg(setup.path().join("budget-cache.mjs"))
        .arg(setup.program_cache())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = spawn(&mut command);
    std::io::Write::write_all(&mut child.stdin.take().expect("stdin"), request.as_bytes())
        .expect("the request is sent");
    let output = child.wait_with_output().expect("answered");
    let stdout = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
    (
        stdout,
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn the_readme_s_cache_refuses_malformed_requests_keeps_claims_to_their_holders_and_clears_a_dead_taker()
 {
    let host = Host::new();
    let setup = Setup::new(&host, CacheKind::Program, "");
    for request in [
        r#"{"op":"get"}"#,
        r#"{"op":"get","key":""}"#,
        r#"{"op":"forget","key":"k"}"#,
        r#"{"op":"put","key":"k"}"#,
        r#"{"op":"claim","key":"k","seconds":-1}"#,
        r#"{"op":"claim","key":"k","seconds":15,"claim":""}"#,
        r#"{"op":"release","key":"k"}"#,
    ] {
        let (answer, succeeded, stderr) = ask_readme_cache(&setup, request);
        assert!(!succeeded, "{request} was answered {answer}");
        assert!(stderr.contains("not a request"), "{request}: {stderr}");
    }

    // A claim is its holder's alone: another mark neither renews nor releases it.
    let (granted, ..) = ask_readme_cache(&setup, r#"{"op":"claim","key":"k","seconds":15}"#);
    assert_eq!(granted["state"], "granted", "{granted}");
    let mark = granted["claim"].as_str().expect("a mark").to_owned();
    let claim = |extra: &str| {
        ask_readme_cache(
            &setup,
            &format!(r#"{{"op":"claim","key":"k","seconds":15{extra}}}"#),
        )
        .0
    };
    assert_eq!(claim("")["state"], "held");
    assert_eq!(claim(r#","claim":"not-mine""#)["state"], "held");
    assert_eq!(
        claim(&format!(r#","claim":"{mark}""#)),
        serde_json::json!({"state": "granted", "claim": mark}),
        "its holder renews it"
    );
    ask_readme_cache(&setup, r#"{"op":"release","key":"k","claim":"not-mine"}"#);
    assert_eq!(claim("")["state"], "held", "another mark released nothing");
    ask_readme_cache(
        &setup,
        &format!(r#"{{"op":"release","key":"k","claim":"{mark}"}}"#),
    );

    // A taker that died left its `.taking` directory: young, it is left alone; once older
    // than any claim, the next asker clears it, and the one after is granted the claim.
    let claims: Vec<_> = fs::read_dir(setup.program_cache())
        .expect("the cache's directory")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "claim")
        })
        .collect();
    assert!(claims.is_empty(), "released: {claims:?}");
    let (value, ..) = ask_readme_cache(&setup, r#"{"op":"put","key":"k","value":"djE="}"#);
    assert_eq!(value, serde_json::json!({}));
    let stored = fs::read_dir(setup.program_cache())
        .expect("the cache's directory")
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.extension().is_none())
        .expect("the value's file");
    let taking = stored.with_extension("taking");
    fs::create_dir(&taking).expect("a taker's directory");
    assert_eq!(claim("")["state"], "held");
    assert!(taking.is_dir(), "a young one is left alone");
    let aged = Command::new("node")
        .arg("-e")
        .arg("const fs = require('fs'); const old = new Date(Date.now() - 120000); fs.utimesSync(process.argv[1], old, old);")
        .arg(&taking)
        .status()
        .expect("node runs");
    assert!(aged.success());
    assert_eq!(claim("")["state"], "held", "the asker that clears it waits");
    assert!(!taking.exists(), "an old one is cleared");
    assert_eq!(claim("")["state"], "granted");
}
