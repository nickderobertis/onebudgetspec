//! What the packaging journeys share: building an artifact the way the release does, the
//! tools that install it, and one real budgets case to drive an installed entry point over.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Mutex, MutexGuard, OnceLock};

use serde_json::Value;

/// The workspace version every distribution releases at.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The workspace root, two directories above this crate's. Not canonicalized: on Windows
/// that makes a `\\?\` path, which bash and npm do not read as a path.
pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the crate is two directories below the workspace root")
        .to_path_buf()
}

/// `path` as an argument to bash: with `/` separators, which bash on Windows reads as it
/// reads its own, where a `\` may be taken as an escape.
fn bash_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// `name` as this platform names a program file: with `.exe` on Windows.
pub fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// The program a shell would run for the bare name `name`: the first match on `PATH`, in
/// `PATH`'s order, and on Windows as `name.exe` or else `name.cmd` (which is how npm ships).
fn on_path(name: &str) -> Option<PathBuf> {
    let suffixes: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd"]
    } else {
        &[""]
    };
    std::env::split_paths(&std::env::var_os("PATH")?).find_map(|dir| {
        suffixes
            .iter()
            .map(|suffix| dir.join(format!("{name}{suffix}")))
            .find(|candidate| candidate.is_file())
    })
}

/// The bash `scripts/build-dist.sh` is written for: on Windows, Git's, two directories
/// above its exec path under `bin`. A bare `bash` there finds the WSL launcher in Windows'
/// system directory first, which runs nothing without a Linux distribution.
pub fn bash() -> PathBuf {
    if !cfg!(windows) {
        return PathBuf::from("bash");
    }
    let exec_path = succeed("git", &["--exec-path"], Path::new("."));
    let bash = Path::new(exec_path.trim())
        .ancestors()
        .nth(3)
        .expect("git's exec path is three directories into its installation")
        .join("bin")
        .join("bash.exe");
    assert!(
        bash.is_file(),
        "Git for Windows keeps no bash at {}; install Git for Windows, whose bash runs scripts/build-dist.sh",
        bash.display()
    );
    bash
}

/// A program installed under `node_modules/.bin`: npm links a `.cmd` there on Windows.
pub fn npm_bin(project: &Path, name: &str) -> PathBuf {
    let suffix = if cfg!(windows) { ".cmd" } else { "" };
    project.join(format!("node_modules/.bin/{name}{suffix}"))
}

/// Where a virtual environment keeps its programs: `Scripts` on Windows, `bin` elsewhere.
pub fn venv_bin(venv: &Path) -> PathBuf {
    venv.join(if cfg!(windows) { "Scripts" } else { "bin" })
}

/// The directory holding the `node` that runs the cases' measuring commands, for a journey
/// that runs an SDK with a `PATH` of its own.
pub fn node_dir() -> PathBuf {
    let node = succeed("node", &["-p", "process.execPath"], Path::new("."));
    Path::new(node.trim())
        .parent()
        .expect("node is in a directory")
        .to_path_buf()
}

/// Where the artifacts of this test run are built, shared by every journey in it.
fn dist() -> &'static Path {
    static DIST: OnceLock<tempfile::TempDir> = OnceLock::new();
    DIST.get_or_init(|| tempfile::tempdir().expect("a temporary directory"))
        .path()
}

/// Hold while building into the shared `target/` outside [`artifact`]: two release builds
/// of one target at once let one maturin read a binary the other is replacing.
pub fn build_alone() -> MutexGuard<'static, ()> {
    static BUILD: Mutex<()> = Mutex::new(());
    BUILD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Build `artifact` with `scripts/build-dist.sh` (once per run) and return its path.
pub fn artifact(artifact: &str) -> PathBuf {
    static BUILT: Mutex<Vec<(String, PathBuf)>> = Mutex::new(Vec::new());
    let mut built = BUILT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, path)) = built.iter().find(|(name, _)| name == artifact) {
        return path.clone();
    }
    let out = dist().join(artifact);
    let _alone = build_alone();
    let output = Command::new(bash())
        .arg(bash_path(&root().join("scripts/build-dist.sh")))
        .arg(artifact)
        .arg(bash_path(&out))
        .output()
        .expect("bash runs scripts/build-dist.sh");
    assert!(
        output.status.success(),
        "scripts/build-dist.sh {artifact} failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let path = PathBuf::from(String::from_utf8(output.stdout).unwrap().trim());
    assert!(
        path.is_file(),
        "build-dist printed {}, which is not a file",
        path.display()
    );
    built.push((artifact.to_owned(), path.clone()));
    path
}

/// Run `program` with `args` from `cwd`, asserting it succeeds; returns its stdout.
pub fn succeed(program: impl AsRef<std::ffi::OsStr>, args: &[&str], cwd: &Path) -> String {
    let output = run(program.as_ref(), args, cwd);
    assert!(
        output.status.success(),
        "{} {args:?} failed:\nstdout:\n{}\nstderr:\n{}",
        program.as_ref().to_string_lossy(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("stdout is UTF-8")
}

/// Run `program` with `args` from `cwd`. A bare name is found on `PATH` as a shell would.
pub fn run(program: impl AsRef<std::ffi::OsStr>, args: &[&str], cwd: &Path) -> Output {
    let program = program.as_ref();
    let bare = Path::new(program).components().count() == 1;
    let resolved = bare
        .then(|| program.to_str().and_then(on_path))
        .flatten()
        .map_or_else(|| program.to_owned(), PathBuf::into_os_string);
    Command::new(&resolved)
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap_or_else(|error| {
            panic!(
                "cannot run {}: {error}; install it (the packaging journeys need uv, node and npm)",
                program.to_string_lossy()
            )
        })
}

/// A fresh virtual environment under `dir`, with `wheel` installed from the local file.
/// Returns the environment's [`venv_bin`] directory.
pub fn venv_with(dir: &Path, wheel: &Path) -> PathBuf {
    let venv = dir.join("venv");
    succeed("uv", &["venv", "--quiet", venv.to_str().unwrap()], dir);
    let python = venv_bin(&venv).join(exe("python"));
    succeed(
        "uv",
        &[
            "pip",
            "install",
            "--quiet",
            "--offline",
            "--no-deps",
            "--python",
            python.to_str().unwrap(),
            wheel.to_str().unwrap(),
        ],
        dir,
    );
    venv_bin(&venv)
}

/// A fresh npm project under `dir` with `tarballs` installed from the local files and no
/// registry contacted. Returns the project directory.
pub fn npm_project_with(dir: &Path, tarballs: &[&Path]) -> PathBuf {
    let project = dir.join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(
        project.join("package.json"),
        r#"{"name": "consumer", "private": true}"#,
    )
    .unwrap();
    let mut args = vec![
        "install",
        "--offline",
        "--ignore-scripts",
        "--no-audit",
        "--no-fund",
        "--silent",
    ];
    let paths: Vec<String> = tarballs
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    args.extend(paths.iter().map(String::as_str));
    succeed("npm", &args, &project);
    project
}

/// The cargo-built binary, which an installed entry point must behave exactly like.
pub fn direct_binary() -> PathBuf {
    let binary = root().join("target/debug").join(exe("onebudgetspec"));
    assert!(
        binary.is_file(),
        "{} is missing; build it with `cargo build -p onebudgetspec` (Nx's test target depends on that build)",
        binary.display()
    );
    binary
}

/// Lay out one real case under `dir`: a budget within and a budget over, so its check
/// exits 1 and reports both.
pub fn case(dir: &Path) -> PathBuf {
    let case = dir.join("case");
    fs::create_dir_all(&case).unwrap();
    fs::write(
        case.join("budgets.yaml"),
        r#"schema_version: 1
budgets:
  - id: fast
    measure: reported
    command: ["node", "-e", "require('fs').writeFileSync(process.env.ONEBUDGETSPEC_RESULT, '{\"value\": 2}')"]
    unit: ms
    direction: max
    threshold: 5
  - id: slow
    measure: reported
    command: ["node", "-e", "require('fs').writeFileSync(process.env.ONEBUDGETSPEC_RESULT, '{\"value\": 9, \"detail\": \"too slow\"}')"]
    unit: ms
    direction: max
    threshold: 5
"#,
    )
    .unwrap();
    case
}

/// `check --json` over `case` with `program`: its exit status and its report with the
/// timestamps and host values (which differ between any two runs) normalized away.
pub fn check(program: &Path, case: &Path) -> (i32, Value) {
    let output = run(program, &["check", "--json"], case);
    let mut report: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "{} printed no report ({error}):\n{}",
            program.display(),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    for result in report["results"].as_array_mut().expect("a results array") {
        result["started_at"] = Value::Null;
        result["ended_at"] = Value::Null;
        result["host"] = Value::Null;
    }
    (output.status.code().expect("an exit status"), report)
}

/// Assert `program` reports the release version and checks `case` exactly as the
/// cargo-built binary does.
pub fn behaves_like_the_binary(program: &Path, dir: &Path) {
    let version = succeed(program, &["--version"], dir);
    assert_eq!(version.trim(), format!("onebudgetspec {VERSION}"));
    let case = case(dir);
    let installed = check(program, &case);
    let direct = check(&direct_binary(), &case);
    assert_eq!(installed.0, 1, "one budget is over, so the check exits 1");
    assert_eq!(
        installed, direct,
        "the installed entry point and the binary disagree"
    );
    let verdicts: Vec<&str> = installed.1["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|result| result["verdict"].as_str().unwrap())
        .collect();
    assert_eq!(verdicts, ["within", "over"]);
}

/// The conformance case the SDK journeys drive: ids, labels and excluded labels together.
pub const SDK_CASE: &str = "selection";

/// Copy the conformance case `name` into `dir`; returns the copy and its case.json.
pub fn conformance_case(dir: &Path, name: &str) -> (PathBuf, Value) {
    fn copy(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), target).unwrap();
            }
        }
    }
    let source = root().join("conformance/cases").join(name);
    let copied = dir.join(name);
    copy(&source, &copied);
    let case = serde_json::from_str(&fs::read_to_string(source.join("case.json")).unwrap())
        .expect("case.json is JSON");
    (copied, case)
}

/// A check report normalized as conformance/README.md defines, for a case whose results
/// carry no error and no timing.
pub fn normalized(mut report: Value) -> Value {
    for result in report["results"].as_array_mut().expect("a results array") {
        assert!(result["error"].is_null(), "an unexpected error: {result}");
        result["started_at"] = "1970-01-01T00:00:00Z".into();
        result["ended_at"] = "1970-01-01T00:00:00Z".into();
        result["host"]["load1"] = 0.0.into();
        result["host"]["cpus"] = 1.into();
        result["host"]["mem_available_mib"] = 0.into();
    }
    report
}

/// What the cargo-built binary prints for `args` run from `cwd`, as JSON.
pub fn direct_json(args: &[&str], cwd: &Path) -> Value {
    serde_json::from_str(&succeed(direct_binary(), args, cwd)).expect("the binary printed JSON")
}

/// The case's `args` after the verb and `--json`, as `list` takes them.
pub fn case_selection(case: &Value) -> Vec<String> {
    case["args"].as_array().expect("args")[1..]
        .iter()
        .map(|arg| arg.as_str().unwrap().to_owned())
        .filter(|arg| arg != "--json")
        .collect()
}

/// `value` with every number as a float, so a report JavaScript printed (`120`) compares
/// equal to the same report Rust printed (`120.0`).
fn numbers_as_floats(value: Value) -> Value {
    match value {
        Value::Number(number) => number.as_f64().expect("a finite number").into(),
        Value::Array(items) => items.into_iter().map(numbers_as_floats).collect(),
        Value::Object(fields) => fields
            .into_iter()
            .map(|(key, field)| (key, numbers_as_floats(field)))
            .collect(),
        other => other,
    }
}

/// Assert an SDK's answers over [`SDK_CASE`], printed as one JSON document with `check`,
/// `subjects` (the case's directory as the one subject `case`), `list`, `validate`, `schema`
/// and `binary`, are what the case and the binary answer, number for number.
pub fn assert_sdk_answers(answers: &Value, case_dir: &Path, case: &Value, binary: &Path) {
    let expected: Value =
        serde_json::from_str(&fs::read_to_string(case_dir.join("expected.json")).unwrap()).unwrap();
    assert_eq!(
        numbers_as_floats(normalized(answers["check"].clone())),
        numbers_as_floats(expected),
        "the SDK's check differs from the case's expected report"
    );
    let subjects = &answers["subjects"];
    assert_eq!(subjects["unanswered"], serde_json::json!([]), "{subjects}");
    assert_eq!(subjects["subjects"][0]["id"], "case", "{subjects}");
    assert_eq!(
        subjects["subjects"][0]["context"],
        serde_json::json!({ "case": "selection" })
    );
    assert_eq!(
        numbers_as_floats(normalized(subjects["subjects"][0]["report"].clone())),
        numbers_as_floats(
            serde_json::from_str(&fs::read_to_string(case_dir.join("expected.json")).unwrap())
                .unwrap()
        ),
        "the SDK's check_subjects differs from the case's expected report"
    );
    let selection = case_selection(case);
    let mut list_args = vec!["list", "--json"];
    list_args.extend(selection.iter().map(String::as_str));
    for (call, args) in [
        ("list", list_args),
        ("validate", vec!["validate", "--json"]),
        ("schema", vec!["schema"]),
    ] {
        assert_eq!(
            numbers_as_floats(answers[call].clone()),
            numbers_as_floats(direct_json(&args, case_dir)),
            "the SDK's {call} differs from the binary's"
        );
    }
    assert_eq!(
        Path::new(
            answers["binary"]
                .as_str()
                .expect("the binary the SDK resolved")
        ),
        binary,
        "the SDK did not run the binary installed beside it"
    );
}

/// What the generic runner of [`write_reporting_budgets`] reports for each budget, by id:
/// its value, and its detail when it gives one.
pub const REPORTED: [(&str, f64, Option<&str>); 2] = [
    ("api-requests", 12.5, Some("p95 of the api")),
    ("worker-requests", 30.0, None),
];

/// Write `dir/budgets.yaml`: the two `reported` budgets of [`REPORTED`], each measured by
/// `command`, one generic runner that picks its figure by `ONEBUDGETSPEC_BUDGET_ID` and
/// writes it through an SDK's `report`. The first is within its threshold and the second
/// over.
pub fn write_reporting_budgets(dir: &Path, command: &[&str]) {
    let budgets: Vec<Value> = REPORTED
        .iter()
        .map(|(id, _, _)| {
            serde_json::json!({
                "id": id,
                "measure": "reported",
                "command": command,
                "unit": "requests",
                "direction": "max",
                "threshold": 20,
            })
        })
        .collect();
    let file = serde_json::json!({ "schema_version": 1, "budgets": budgets });
    // JSON is YAML, so the file needs no YAML writer of its own.
    fs::write(dir.join("budgets.yaml"), file.to_string()).unwrap();
}

/// Assert `check --json`, run by `program` with `args` before it from `dir`, reports what
/// the runner of [`write_reporting_budgets`] reported: each value as `actual` and each
/// detail as `detail`.
pub fn assert_reports(program: &Path, args: &[&str], dir: &Path) {
    let mut args = args.to_vec();
    args.extend(["check", "--json"]);
    let output = run(program, &args, dir);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(1),
        "one budget is over:\n{stderr}"
    );
    let report: Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("no report ({error}):\n{stderr}"));
    let results = report["results"].as_array().expect("a results array");
    assert_eq!(results.len(), REPORTED.len(), "{report:#}");
    for ((id, value, detail), result) in REPORTED.iter().zip(results) {
        assert_eq!(result["id"], *id, "{report:#}");
        assert_eq!(result["actual"].as_f64(), Some(*value), "{result:#}");
        assert_eq!(result["detail"], serde_json::json!(detail), "{result:#}");
        let verdict = if *value <= 20.0 { "within" } else { "over" };
        assert_eq!(result["verdict"], verdict, "{result:#}");
    }
}

/// The samples the sampled measurement takes: mean and median 12, every one within its
/// max limit of 15.
pub const SAMPLES: [f64; 5] = [14.0, 10.0, 12.0, 13.0, 11.0];
/// The value it reports, over that limit: the one figure judged, whatever the samples say.
pub const SAMPLED_VALUE: f64 = 16.0;
/// When it says its figure was really taken.
pub const MEASURED_AT: &str = "2026-03-04T05:06:07.250Z";
/// The link of its own it reports.
pub const LINK_URL: &str = "https://dashboards.example.test/p95";

/// Write `dir/budgets.yaml`: one `reported` budget, `sampled`, max 15, measured by
/// `command`, which reports [`SAMPLED_VALUE`] with [`SAMPLES`], [`MEASURED_AT`] and a link
/// to [`LINK_URL`] labelled `Dashboard`.
pub fn write_sampled_budget(dir: &Path, command: &[&str]) {
    let file = serde_json::json!({ "schema_version": 1, "budgets": [{
        "id": "sampled",
        "measure": "reported",
        "command": command,
        "unit": "ms",
        "direction": "max",
        "threshold": 15,
    }]});
    fs::write(dir.join("budgets.yaml"), file.to_string()).unwrap();
}

/// Assert `check --save-results`, run by `program` with `args` before it from `dir`, saves
/// a report holding the sampled measurement's samples in order, its time and its link, with
/// its value judged; and that a run made of that report and the listed catalog, as a CI step
/// saves one, holds the same and is read by `report`.
pub fn assert_sampled(program: &Path, args: &[&str], dir: &Path) {
    let with = |rest: &[&str]| {
        let mut all = args.to_vec();
        all.extend(rest);
        run(program, &all, dir)
    };
    let output = with(&["check", "--json", "--save-results", "saved/check.json"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(1),
        "the value is over:\n{stderr}"
    );
    let saved: Value =
        serde_json::from_slice(&fs::read(dir.join("saved/check.json")).unwrap()).unwrap();
    let printed: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(saved, printed);
    let result = &saved["results"][0];
    let mean = SAMPLES.iter().sum::<f64>() / 5.0;
    assert!(
        mean < 15.0 && SAMPLED_VALUE > 15.0,
        "the samples and the value straddle the limit"
    );
    assert_eq!(result["actual"].as_f64(), Some(SAMPLED_VALUE), "{result:#}");
    assert_eq!(result["verdict"], "over", "{result:#}");
    assert_eq!(result["samples"], serde_json::json!(SAMPLES), "{result:#}");
    assert_eq!(result["measured_at"], MEASURED_AT, "{result:#}");
    assert_eq!(
        result["link"],
        serde_json::json!({"url": LINK_URL, "label": "Dashboard"}),
        "{result:#}"
    );

    let listed = with(&["list", "--json"]);
    let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
    let run_document = serde_json::json!({
        "schema_version": 1,
        "repository": "example/widgets",
        "head_sha": "cccc",
        "base_ref": "main",
        "run_id": "run-7",
        "run_url": "https://ci.example.test/run-7",
        "attempt": 1,
        "completed_at": "2026-03-04T05:10:00Z",
        "catalog": listed["budgets"],
        "results": saved,
        "unavailable": [],
    });
    fs::write(dir.join("saved/budget-run.json"), run_document.to_string()).unwrap();
    let reread: Value =
        serde_json::from_slice(&fs::read(dir.join("saved/budget-run.json")).unwrap()).unwrap();
    assert_eq!(
        reread["results"]["results"][0]["samples"],
        serde_json::json!(SAMPLES)
    );
    assert_eq!(reread["results"]["results"][0]["measured_at"], MEASURED_AT);
    let input = serde_json::json!({"schema_version": 1, "current": reread, "baseline": []});
    fs::write(dir.join("saved/input.json"), input.to_string()).unwrap();
    let compared = with(&["report", "--input", "saved/input.json", "--json"]);
    assert_eq!(
        compared.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&compared.stderr)
    );
    let compared: Value = serde_json::from_slice(&compared.stdout).unwrap();
    assert_eq!(compared["rows"][0]["current"].as_f64(), Some(SAMPLED_VALUE));
}

/// A saved synthetic 100-budget, 20-base-commit workload for installed consumers: each base
/// commit its own measurement of 10, a day apart, and every current result of 15 outside the
/// expected range they give, so that every row is flagged.
pub fn saved_comparison(dir: &Path) -> PathBuf {
    let mut current: Value = serde_json::from_str(include_str!(
        "../../../onebudgetspec-core/tests/fixtures/budget-run.json"
    ))
    .unwrap();
    let budget = current["catalog"][0].clone();
    let result = current["results"]["results"][0].clone();
    current["catalog"] = (0..100)
        .map(|i| {
            let mut b = budget.clone();
            b["id"] = format!("budget-{i}").into();
            b
        })
        .collect();
    current["results"]["results"] = (0..100)
        .map(|i| {
            let mut r = result.clone();
            r["id"] = format!("budget-{i}").into();
            r
        })
        .collect();
    current["enforcement_exclude_labels"] = serde_json::json!([]);
    let runs: Vec<Value> = (0..20)
        .map(|i| {
            let mut run = current.clone();
            run["head_sha"] = format!("base-{i}").into();
            let day = format!("2026-10-{:02}", i + 1);
            run["completed_at"] = format!("{day}T00:00:02Z").into();
            for result in run["results"]["results"].as_array_mut().unwrap() {
                result["started_at"] = format!("{day}T00:00:00Z").into();
                result["ended_at"] = format!("{day}T00:00:01Z").into();
                result["actual"] = 10.into();
                result["verdict"] = "within".into();
                result["headroom"] = 2.into();
                result["headroom_percent"] = serde_json::json!(2.0_f64 / 12.0 * 100.0);
            }
            run
        })
        .collect();
    let history = serde_json::json!({ "schema_version": 1, "repository": current["repository"], "base_ref": current["base_ref"], "runs": runs });
    fs::write(dir.join("history.json"), history.to_string()).unwrap();
    let input =
        serde_json::json!({ "schema_version": 1, "current": current, "baseline": history["runs"] });
    let path = dir.join("comparison.json");
    fs::write(&path, input.to_string()).unwrap();
    path
}

/// Build an external Rust SDK consumer which also implements the reporter protocol.
pub fn comparison_consumer() -> &'static Path {
    static CONSUMER: OnceLock<PathBuf> = OnceLock::new();
    CONSUMER.get_or_init(|| {
        let dir = dist().join("rust-comparison-consumer");
        fs::create_dir_all(dir.join("src")).unwrap();
        let core = serde_json::to_string(&root().join("crates/onebudgetspec-core")).unwrap();
        let manifest = format!("[package]\nname = \"saved-comparison-consumer\"\nversion = \"0.0.0\"\nedition = \"2024\"\n[workspace]\n[dependencies]\nonebudgetspec-core = {{ path = {core} }}\nserde_json = \"1\"\n");
        fs::write(dir.join("Cargo.toml"), manifest).unwrap();
        fs::write(dir.join("src/main.rs"), RUST_COMPARISON_CONSUMER).unwrap();
        let _building = build_alone();
        succeed("cargo", &["build", "--quiet", "--offline", "--manifest-path", dir.join("Cargo.toml").to_str().unwrap(), "--target-dir", root().join("target").to_str().unwrap()], &dir);
        root().join("target/debug").join(exe("saved-comparison-consumer"))
    })
}

const RUST_COMPARISON_CONSUMER: &str = r#"
use std::io::{Read, Write};
use onebudgetspec_core::comparison::{RollingHistory, ComparisonInput, validate_history};
use onebudgetspec_core::config::{self, Sources};
use onebudgetspec_core::measured::{compare_json, read_input, result_name};
use onebudgetspec_core::delivery::{PublishRequest, DeliveryResult, merge_standing_report};
fn main() {
    if let Some(input) = std::env::args().nth(1) {
        let bytes = std::fs::read(input).unwrap();
        let input: ComparisonInput = serde_json::from_slice(&bytes).unwrap();
        let history = RollingHistory { schema_version: 1, repository: input.current.repository.clone(), base_ref: input.current.base_ref.clone(), runs: input.baseline.clone() };
        let history: RollingHistory = serde_json::from_str(&serde_json::to_string(&history).unwrap()).unwrap();
        validate_history(&history).unwrap();
        // Judged as the report command judges it: under the settings in force here, the
        // change's own result standing as the project layer.
        let (measured, _) = read_input(&bytes).unwrap();
        let settings = config::resolve_for_result(&Sources::from_process(Vec::new(), None).unwrap(), measured.current.analysis.as_ref(), &result_name(&measured.current)).unwrap();
        println!("{}", serde_json::to_string(&compare_json(&bytes, &settings.analysis).unwrap()).unwrap());
        return;
    }
    let mut bytes = Vec::new();
    std::io::stdin().read_to_end(&mut bytes).unwrap();
    let request: PublishRequest = serde_json::from_slice(&bytes).unwrap();
    match request.key.as_str() {
        "exit" => std::process::exit(7),
        "malformed" => { println!("not JSON"); return; }
        _ => {}
    }
    let previous = std::fs::read_to_string(&request.destination).ok();
    let markdown = merge_standing_report(previous.as_deref(), &request, 4096);
    std::fs::write(&request.destination, markdown).unwrap();
    let result = DeliveryResult { delivered: true, url: Some(request.run_url), diagnostic: None };
    std::io::stdout().write_all(&serde_json::to_vec(&result).unwrap()).unwrap();
}
"#;

/// A reader of the committed history fixture under `dir`: a copy of its host, a working
/// directory whose project file names the stand-in provider over that copy, the host cache
/// and both repositories, and the environment to run in, which reads no user file.
pub fn history_reader(dir: &Path) -> (PathBuf, Vec<(String, String)>) {
    fn copy(from: &Path, to: &Path) {
        fs::create_dir_all(to).expect("a directory");
        for entry in fs::read_dir(from).expect("readable").flatten() {
            let target = to.join(entry.file_name());
            if entry.path().is_dir() {
                copy(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), target).expect("copied");
            }
        }
    }
    let work = dir.join("history-reader");
    let host = work.join("host");
    copy(&root().join("conformance/history/host"), &host);
    let provider = serde_json::json!([
        "node",
        root().join("crates/onebudgetspec-e2e/tests/fixtures/history/provider.mjs"),
        host,
    ]);
    fs::write(
        work.join("onebudgetspec.yaml"),
        format!(
            "provider: {provider}\ncache: {{from: host}}\nrepositories:\n  - repository: example.test/owner/widgets\n  - repository: example.test/owner/gadgets\n"
        ),
    )
    .expect("the settings file");
    let at = |name: &str| {
        let path = work.join(name);
        fs::create_dir_all(&path).expect("a directory");
        path.to_string_lossy().into_owned()
    };
    let environment = vec![
        ("ONEBUDGETSPEC_CACHE_DIR".to_owned(), at("cache")),
        ("XDG_CONFIG_HOME".to_owned(), at("xdg")),
        ("HOME".to_owned(), at("home")),
        ("APPDATA".to_owned(), at("xdg")),
        ("LOCALAPPDATA".to_owned(), at("home")),
    ];
    (work, environment)
}

/// `value` without when it was asked or refreshed, nor, with `windows`, any window.
fn steady(value: &mut Value, windows: bool) {
    match value {
        Value::Object(fields) => {
            fields.remove("observed_at");
            fields.remove("refreshed_at");
            if windows {
                fields.remove("window");
            }
            fields.values_mut().for_each(|inner| steady(inner, windows));
        }
        Value::Array(items) => items.iter_mut().for_each(|inner| steady(inner, windows)),
        _ => {}
    }
}

/// `value` with every number a float.
fn floats(value: Value) -> Value {
    match value {
        Value::Number(number) => number
            .as_f64()
            .and_then(serde_json::Number::from_f64)
            .map_or(Value::Null, Value::Number),
        Value::Array(items) => Value::Array(items.into_iter().map(floats).collect()),
        Value::Object(fields) => Value::Object(
            fields
                .into_iter()
                .map(|(key, inner)| (key, floats(inner)))
                .collect(),
        ),
        other => other,
    }
}

/// Hold an installed SDK's answers to the history questions `list`, `tree`, `budget`,
/// `shifts`, `change`, `config-widgets` and `export` to `conformance/history/answers`,
/// which the binary and the library answer alike, and its refresh to naming both
/// repositories.
pub fn assert_history_answers(printed: &Value) {
    let answer_of = |name: &str| -> Value {
        let path = root().join(format!("conformance/history/answers/{name}.json"));
        serde_json::from_slice(&fs::read(path).expect("the answer")).expect("JSON")
    };
    for (key, name) in [
        ("list", "list"),
        ("tree", "tree"),
        ("budget", "budget"),
        ("shifts", "shifts"),
        ("change", "change"),
        ("config", "config-widgets"),
        ("export", "export"),
    ] {
        let mut answer = printed[key].clone();
        steady(&mut answer, key == "export");
        // JavaScript writes 3.0 as 3: every number is compared as the float it is.
        assert_eq!(
            floats(answer),
            floats(answer_of(name)),
            "{key} differs from the binary's answer"
        );
    }
    let refreshed = printed["refresh"].as_str().expect("refresh prints text");
    for repository in ["example.test/owner/widgets", "example.test/owner/gadgets"] {
        assert!(refreshed.contains(repository), "{refreshed}");
    }
}
