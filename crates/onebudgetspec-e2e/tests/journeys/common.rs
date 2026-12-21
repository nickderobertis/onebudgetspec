//! What every journey shares: a temporary directory holding a real `budgets.yaml` and
//! real commands, the built binary run over it as a subprocess, and the schema every
//! report it prints must validate against. Nothing is doubled.
//!
//! Measuring commands run Node.js, as `node` from `PATH`, or a built program, never a shell
//! or a Unix utility, so the same journey runs on Linux, macOS and Windows.

use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use serde_json::Value;

/// Held while a file is written and while a process is spawned, so the two never overlap.
/// A process forked while another test thread has a program open for writing inherits that
/// descriptor until it execs, and running the program meanwhile fails with "text file busy".
fn fork_lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Spawn `command`, with whatever streams it was given, under the fork lock.
pub fn spawn(command: &mut Command) -> Child {
    let _forking = fork_lock();
    command.spawn().expect("onebudgetspec runs")
}

/// Run `command` to completion with its output captured, spawned under the fork lock.
pub fn output(command: &mut Command) -> Output {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    spawn(command)
        .wait_with_output()
        .expect("onebudgetspec's output is read")
}

/// A write to a child's stdin that failed with anything but the child closing it early.
/// The child has been killed and reaped by the time this is returned.
#[derive(Debug)]
pub struct InputNotDelivered {
    pub error: io::Error,
    pub status: ExitStatus,
    pub stderr: String,
}

impl fmt::Display for InputNotDelivered {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "writing the child's stdin failed ({:?}: {}); it was killed and exited {}\nstderr:\n{}",
            self.error.kind(),
            self.error,
            self.status,
            self.stderr
        )
    }
}

/// Write `input` to `child`'s piped stdin, close it, and wait for the child's output.
///
/// A command may refuse and exit before reading its input, so a broken pipe is that child
/// closing its input early and its own exit and output are returned as usual. Any other
/// write error kills the child, so the wait cannot hang on one that never reads.
/// Either way the child is reaped before this returns.
pub fn feed(mut child: Child, input: &[u8]) -> Result<Output, InputNotDelivered> {
    let mut stdin = child.stdin.take().expect("the child's stdin is piped");
    let written = stdin.write_all(input);
    drop(stdin);
    match written {
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => {
            // The child may still be running and never read; killing one that already
            // exited fails harmlessly, and the wait reaps it either way.
            let _ = child.kill();
            let output = child
                .wait_with_output()
                .expect("the killed child's output is read");
            Err(InputNotDelivered {
                error,
                status: output.status,
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            })
        }
        Ok(()) | Err(_) => Ok(child
            .wait_with_output()
            .expect("the child's output is read")),
    }
}

/// Run `command` with `input` on its stdin and its output captured, spawned under the fork
/// lock; see [`feed`].
pub fn output_with_input(command: &mut Command, input: &[u8]) -> Output {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    feed(spawn(command), input).unwrap_or_else(|undelivered| panic!("{undelivered}"))
}

/// The built `onebudgetspec` binary: `ONEBUDGETSPEC_BIN` when set, else the one cargo
/// built beside this test executable.
pub fn binary() -> PathBuf {
    if let Some(path) = std::env::var_os("ONEBUDGETSPEC_BIN") {
        // Resolved now, because the journeys run it from other working directories.
        return fs::canonicalize(&path).unwrap_or_else(|error| {
            panic!(
                "ONEBUDGETSPEC_BIN={} is not a file ({error})",
                path.display()
            )
        });
    }
    let exe = std::env::current_exe().expect("the test executable has a path");
    let mut dir = exe.parent().expect("the test executable has a directory");
    if dir.ends_with("deps") {
        dir = dir.parent().expect("deps has a parent");
    }
    let binary = dir.join(format!("onebudgetspec{}", std::env::consts::EXE_SUFFIX));
    assert!(
        binary.is_file(),
        "{} is missing; build it first with `cargo build -p onebudgetspec` (Nx's onebudgetspec-e2e:test depends on that build)",
        binary.display()
    );
    binary
}

/// One run of the binary.
pub struct Run {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Run {
    pub fn from(output: Output) -> Self {
        Self {
            status: output
                .status
                .code()
                .expect("onebudgetspec exits with a status"),
            stdout: String::from_utf8(output.stdout).expect("stdout is UTF-8"),
            // Commands' own output reaches stderr byte for byte, and it may not be UTF-8.
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }

    /// Stdout as exactly one JSON document.
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.stdout).unwrap_or_else(|error| {
            panic!(
                "stdout is not one JSON document ({error}):\n{}\nstderr:\n{}",
                self.stdout, self.stderr
            )
        })
    }

    /// Stdout as a check report, validated against the `check-report` root.
    pub fn check_report(&self) -> Value {
        let report = self.json();
        validate("check-report", &report);
        report
    }

    /// Stdout as a subjects report, validated against the `subjects-report` root.
    pub fn subjects_report(&self) -> Value {
        let report = self.json();
        validate("subjects-report", &report);
        report
    }

    /// Stdout as a list report, validated against the `list-report` root.
    pub fn list_report(&self) -> Value {
        let report = self.json();
        validate("list-report", &report);
        report
    }

    /// Assert the exit status, showing both streams when it differs.
    pub fn expect_status(&self, expected: i32) -> &Self {
        assert_eq!(
            self.status, expected,
            "exit status\nstdout:\n{}\nstderr:\n{}",
            self.stdout, self.stderr
        );
        self
    }
}

/// The schema bundle the binary emits, read once.
pub fn schema_bundle() -> &'static Value {
    static BUNDLE: OnceLock<Value> = OnceLock::new();
    BUNDLE.get_or_init(|| {
        let output = output(Command::new(binary()).arg("schema"));
        assert!(output.status.success(), "onebudgetspec schema failed");
        serde_json::from_slice(&output.stdout).expect("the schema bundle is JSON")
    })
}

/// Assert `instance` validates against the bundle's `root`.
pub fn validate(root: &str, instance: &Value) {
    let schema = &schema_bundle()["roots"][root];
    assert!(schema.is_object(), "the schema bundle has no root {root}");
    let validator = jsonschema::validator_for(schema).expect("the root is a valid JSON Schema");
    let errors: Vec<String> = validator
        .iter_errors(instance)
        .map(|error| format!("{} at {}", error, error.instance_path()))
        .collect();
    assert!(
        errors.is_empty(),
        "{root} does not validate:\n{}\n{instance:#}",
        errors.join("\n")
    );
}

/// A temporary directory to lay real files out in and run the binary over.
pub struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    pub fn new() -> Self {
        Self {
            dir: tempfile::tempdir().expect("a temporary directory"),
        }
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Write `text` to `relative`, creating its directories, under the fork lock.
    pub fn write(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.path().join(relative);
        let _writing = fork_lock();
        fs::create_dir_all(path.parent().expect("a file has a directory")).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    /// Copy the file at `from` to `relative`, creating its directories, under the fork
    /// lock, since the copy may be run as a program.
    pub fn copy(&self, relative: &str, from: &Path) -> PathBuf {
        let path = self.path().join(relative);
        let _writing = fork_lock();
        fs::create_dir_all(path.parent().expect("a file has a directory")).unwrap();
        fs::copy(from, &path).unwrap();
        path
    }

    /// Write a budgets file from a JSON value, rendered as block YAML.
    pub fn budgets(&self, relative: &str, contents: &Value) -> PathBuf {
        let yaml = serde_saphyr::to_string_with_options(
            contents,
            serde_saphyr::ser_options! { prefer_block_scalars: false },
        )
        .expect("the value renders as YAML");
        self.write(relative, &yaml)
    }

    /// Write a Node.js script, run by a command such as `["node", "<relative>"]`.
    pub fn script(&self, relative: &str, body: &str) -> PathBuf {
        self.write(relative, &format!("\"use strict\";\n{body}\n"))
    }

    /// A Node.js script that records each invocation by appending `label` to `log`, then
    /// runs `body`. Returns its path.
    pub fn counted(&self, relative: &str, log: &str, label: &str, body: &str) -> PathBuf {
        let log = self.path().join(log);
        self.script(
            relative,
            &format!(
                "require(\"fs\").appendFileSync({}, {});\n{body}",
                js(&log.to_string_lossy()),
                js(&format!("{label}\n"))
            ),
        )
    }

    /// The lines a log written by [`Fixture::counted`] holds; empty when nothing ran.
    pub fn log(&self, relative: &str) -> Vec<String> {
        fs::read_to_string(self.path().join(relative))
            .map(|text| text.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    /// Run the binary from this directory.
    pub fn run<I, S>(&self, args: I) -> Run
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        run_in(self.path(), args, &[])
    }
}

/// The questions `onebudgetspec history` asks, as its `--help` lists them, for a test
/// that asks each to fail when a question is added and it is not.
pub fn history_verbs() -> std::collections::BTreeSet<String> {
    let run = run_in(
        Path::new(env!("CARGO_MANIFEST_DIR")),
        ["history", "--help"],
        &[],
    );
    assert_eq!(run.status, 0, "{}", run.stderr);
    run.stdout
        .split("Commands:")
        .nth(1)
        .and_then(|rest| rest.split("\n\n").next())
        .expect("a list of commands")
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|verb| *verb != "help")
        .map(str::to_owned)
        .collect()
}

/// Run the binary from `cwd`, with extra environment variables.
pub fn run_in<I, S>(cwd: &Path, args: I, env: &[(&str, &str)]) -> Run
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut command = Command::new(binary());
    command.args(args).current_dir(cwd);
    for (name, value) in env {
        command.env(name, value);
    }
    Run::from(output(&mut command))
}

/// `text` as a JavaScript string literal.
pub fn js(text: &str) -> String {
    serde_json::to_string(text).expect("a string renders as JSON")
}

/// The argv running `script` with Node.js, `args` following as `process.argv[1..]`.
pub fn node(script: &str, args: &[&str]) -> Value {
    let mut command = vec![Value::from("node"), Value::from("-e"), Value::from(script)];
    command.extend(args.iter().map(|arg| Value::from(*arg)));
    Value::Array(command)
}

/// JavaScript that writes `result` (a JSON text) to the file `ONEBUDGETSPEC_RESULT` names.
pub fn write_result(result: &str) -> String {
    format!(
        "require(\"fs\").writeFileSync(process.env.ONEBUDGETSPEC_RESULT, {});",
        js(result)
    )
}

/// The argv of a `reported` command that writes `result` (a JSON text) and exits 0.
pub fn reports(result: &str) -> Value {
    node(
        "require(\"fs\").writeFileSync(process.env.ONEBUDGETSPEC_RESULT, process.argv[1]);",
        &[result],
    )
}

/// The argv of a command that writes nothing and exits with `status`.
pub fn exits(status: i32) -> Value {
    node(&format!("process.exitCode = {status};"), &[])
}

/// A `reported` budget writing `value` under `direction` against `threshold`.
pub fn reported(id: &str, value: f64, direction: &str, threshold: f64) -> Value {
    serde_json::json!({
        "id": id,
        "measure": "reported",
        "command": reports(&format!("{{\"value\": {value}}}")),
        "unit": "requests",
        "direction": direction,
        "threshold": threshold,
    })
}

/// A budgets file holding `budgets`.
pub fn file(budgets: &[Value]) -> Value {
    serde_json::json!({ "schema_version": 1, "budgets": budgets })
}

/// The results of a check report.
pub fn results(report: &Value) -> &Vec<Value> {
    report["results"]
        .as_array()
        .expect("a check report has results")
}

/// The one result with `id`.
pub fn result<'a>(report: &'a Value, id: &str) -> &'a Value {
    results(report)
        .iter()
        .find(|result| result["id"] == id)
        .unwrap_or_else(|| panic!("no result for {id} in {report:#}"))
}

/// The ids of a report's results, in order.
pub fn ids(report: &Value, key: &str) -> Vec<String> {
    report[key]
        .as_array()
        .expect("a report holds a list")
        .iter()
        .map(|item| item["id"].as_str().expect("an id").to_owned())
        .collect()
}

/// [`feed`] driven against real `node` children, since every journey sending input
/// relies on it.
mod feed_tests {
    use super::*;

    /// More than any platform's pipe buffer holds, so a write cannot complete unread.
    const LARGE: usize = 4 * 1024 * 1024;

    fn node_child(script: &str) -> Child {
        spawn(
            Command::new("node")
                .args(["-e", script])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
        )
    }

    #[test]
    fn a_child_that_exits_before_reading_keeps_its_own_status_and_stderr() {
        let mut child = node_child(
            "process.stdout.write(\"partial\"); process.stderr.write(\"refused: no input wanted\"); process.exitCode = 2;",
        );
        // Exited before any write, so the write meets a closed pipe rather than a buffer.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while child.try_wait().expect("the child is polled").is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "the child never exited"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        let output = feed(child, &vec![b'x'; LARGE]).expect("an early close is no failure");

        assert_eq!(output.status.code(), Some(2));
        assert_eq!(String::from_utf8_lossy(&output.stdout), "partial");
        assert_eq!(
            String::from_utf8_lossy(&output.stderr),
            "refused: no input wanted"
        );
    }

    #[test]
    fn a_child_that_reads_gets_the_whole_input() {
        let child = node_child(
            "let n = 0; process.stdin.on(\"data\", (c) => { n += c.length; }); \
             process.stdin.on(\"end\", () => { process.stdout.write(String(n)); });",
        );

        let output = feed(child, &vec![b'x'; LARGE]).expect("the input is delivered");

        assert!(output.status.success(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout), LARGE.to_string());
    }

    /// Unix only: Windows offers no way to make an anonymous pipe's write end non-blocking,
    /// which is how this induces a write error other than a broken pipe.
    #[cfg(unix)]
    #[test]
    fn any_other_write_error_is_a_diagnostic_and_the_child_is_reaped() {
        use std::os::fd::AsRawFd as _;

        let child = node_child("process.stderr.write(\"waiting\"); setTimeout(() => {}, 600000);");
        let pid = libc::pid_t::try_from(child.id()).expect("a pid fits pid_t");
        let fd = child.stdin.as_ref().expect("stdin is piped").as_raw_fd();
        // SAFETY: `fd` is the child's stdin pipe, open and owned by `child` throughout.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        assert!(flags >= 0, "F_GETFL: {}", io::Error::last_os_error());
        // SAFETY: as above; only the status flags of that one descriptor change.
        let set = unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };
        assert_eq!(set, 0, "F_SETFL: {}", io::Error::last_os_error());

        let undelivered =
            feed(child, &vec![b'x'; LARGE]).expect_err("a full non-blocking pipe fails the write");

        assert_eq!(undelivered.error.kind(), io::ErrorKind::WouldBlock);
        let diagnostic = undelivered.to_string();
        assert!(diagnostic.contains("WouldBlock"), "{diagnostic}");
        assert!(
            !undelivered.status.success() && undelivered.status.code().is_none(),
            "killed by a signal: {diagnostic}"
        );
        // SAFETY: signal 0 only asks whether `pid` still exists; it delivers nothing.
        let alive = unsafe { libc::kill(pid, 0) };
        assert_eq!(
            (alive, io::Error::last_os_error().raw_os_error()),
            (-1, Some(libc::ESRCH)),
            "the child's process remains after the helper returned"
        );
    }
}
