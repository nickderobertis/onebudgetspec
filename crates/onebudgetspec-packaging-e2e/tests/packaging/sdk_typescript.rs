//! The packed `@onebudgetspec/sdk`, installed into a fresh project beside the
//! `@onebudgetspec/cli` launcher and this host's carrier, checks, validates and lists a
//! conformance case and prints the schema through that launcher, with type declarations a
//! consumer compiles against; and a measurement written in JavaScript reports through it to
//! that launcher's check. Every history call answers the shared history questions as the
//! binary does, and its types are among those the consumer compiles against. So are those of
//! `@onebudgetspec/sdk/range`, which gives the ranges the launcher reports.

use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::Value;

use crate::common::{
    SDK_CASE, VERSION, artifact, assert_history_answers, assert_reports, assert_sampled,
    assert_sdk_answers, comparison_consumer, conformance_case, history_reader, npm_project_with,
    root, saved_comparison, succeed, write_reporting_budgets, write_sampled_budget,
};

/// Every history call over the history fixture's reader named by argv[1].
const HISTORY: &str = r#"
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, relative } from "node:path";
import * as sdk from "@onebudgetspec/sdk";
import { expectedRange } from "@onebudgetspec/sdk/range";

const cwd = process.argv[1];
const widgets = "example.test/owner/widgets";
const window = { since: "2026-01-01T00:00:00Z", until: "2026-01-04T00:00:00Z" };
const refresh = await sdk.historyRefresh({ cwd });
const out = join(cwd, "export");
await sdk.historyExport({ cwd, out, changes: [[widgets, "pull/7", "7".repeat(40)], [widgets, "feature/six"], [widgets, "pull/8", "8".repeat(40)]] });
const files = {};
const walk = (directory) => {
  for (const name of readdirSync(directory)) {
    const path = join(directory, name);
    if (statSync(path).isDirectory()) walk(path);
    else if (name.endsWith(".json")) files[relative(out, path).split("\\").join("/")] = JSON.parse(readFileSync(path, "utf8"));
  }
};
walk(out);
for (const confidence of [0.9, 0.997]) {
  const { steps } = await sdk.historyBudget("build-seconds", { cwd, unit: widgets, set: { "analysis.confidence": confidence } });
  if (steps.length === 0) throw Error("no baseline step to compare");
  for (const step of steps) {
    const { low, high } = expectedRange(step, confidence);
    // range.test.ts states why the two may differ by this share of the range's width.
    const allowed = 1e-10 * (step.high - step.low);
    if (!(Math.abs(low - step.low) <= allowed && Math.abs(high - step.high) <= allowed)) {
      throw Error(`expected range drift at ${confidence}: ${JSON.stringify({ step, low, high })}`);
    }
  }
}
console.log(JSON.stringify({
  refresh,
  list: await sdk.historyList({ cwd, ...window }),
  tree: await sdk.historyTree({ cwd, unit: widgets, ...window }),
  budget: await sdk.historyBudget("build-seconds", { cwd, unit: widgets, since: "2026-01-02T00:00:00Z", until: "2026-01-04T00:00:00Z" }),
  shifts: await sdk.historyShifts({ cwd, ...window }),
  change: await sdk.historyChange("pull/7", { cwd, unit: widgets, head: "7".repeat(40) }),
  config: (await sdk.configShow({ cwd, unit: widgets })).analysis,
  export: files,
}));
"#;

/// Each call over the case named by argv[1], with the selection its case.json gives.
const DRIVE: &str = r#"
import { readFileSync, writeFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { join } from "node:path";
import * as sdk from "@onebudgetspec/sdk";

const cwd = process.argv[1];
const input = process.argv[2], reporter = process.argv[3];
const saved = JSON.parse(readFileSync(input, "utf8"));
const history = JSON.parse(readFileSync(join(input, "..", "history.json"), "utf8"));
saved.baseline = JSON.parse(JSON.stringify(history)).runs;
writeFileSync(input, JSON.stringify(saved));
const comparison = await sdk.compare({input});
if (!(await sdk.renderMarkdown({input})).includes("budget-99")) throw Error("incomplete Markdown");
if (comparison.rows.length !== 100 || !comparison.rows.every(r => r.baseline_n === 20 && r.flag && r.verdict === "over")) throw Error("incomplete comparison");
const rust = JSON.parse(execFileSync(reporter, [input], {encoding: "utf8"}));
if (JSON.stringify(comparison) !== JSON.stringify(rust)) throw Error("Rust/TypeScript comparison drift");
for (const key of ["ok", "malformed", "exit"]) {
  const delivered = await sdk.compare({input, reporter, destination: join(input, "..", "typescript-standing.md"), key});
  if (delivered.rows.length !== 100 || (key !== "ok" && !delivered.diagnostics.some(d => d.includes("reporter")))) throw Error("delivery masked budget failure");
}
for (const field of ["repository", "base_ref"]) {
  const broken = JSON.parse(JSON.stringify(saved));
  broken.baseline[0][field] = "wrong";
  writeFileSync(input, JSON.stringify(broken));
  if ((await sdk.compare({input})).rows[0].baseline_n !== 19) throw Error("invalid provenance accepted");
}
writeFileSync(input, JSON.stringify(saved));

const [, ...args] = JSON.parse(readFileSync(join(cwd, "case.json"), "utf8")).args;
const flags = { "--id": [], "--label": [], "--exclude-label": [] };
for (let index = 0; index < args.length; index++) {
  if (args[index] in flags) flags[args[index]].push(args[++index]);
}
const selection = {
  ids: flags["--id"],
  labels: flags["--label"],
  excludeLabels: flags["--exclude-label"],
};
console.log(JSON.stringify({
  check: await sdk.check({ cwd, ...selection }),
  subjects: await sdk.checkSubjects({
    subjects: { schema_version: 1, subjects: [{ id: "case", directory: cwd, context: { case: "selection" } }] },
    ...selection,
  }),
  list: await sdk.listBudgets({ cwd, ...selection }),
  validate: await sdk.validate({ cwd }),
  schema: await sdk.schema(),
  binary: sdk.resolveBinary()[1],
}));
"#;

/// A consumer the installed declarations must type-check: every call and the report types.
const CONSUMER: &str = r#"
import {
  type CheckReport,
  type RollingHistory,
  type ComparisonInput,
  type ComparisonReport,
  compare,
  type ListReport,
  check,
  checkSubjects,
  type SubjectsReport,
  listBudgets,
  report,
  schema,
  validate,
  historyList,
  type HistoryList,
  historyBudget,
  type HistoryBudget,
  historyExport,
  type HistoryIndex,
} from "@onebudgetspec/sdk";
import { expectedRange } from "@onebudgetspec/sdk/range";

const ranked: HistoryList = await historyList({ units: ["owner/repo"], states: ["worse"], sort: "name", limit: 10 });
const story: HistoryBudget = await historyBudget("a", { unit: "owner/repo", since: new Date() });
const exported: HistoryIndex = await historyExport({ out: "export", changes: [["owner/repo", "pull/1"]] });
const drawn: { low: number; high: number }[] = story.steps.map((step) => expectedRange(step, 0.95));
const baseline = ranked.rows[0]?.baseline;
console.log(drawn, baseline ? expectedRange(baseline, 0.95).high : undefined);
console.log(ranked.rows[0]?.change?.noise_ratio, story.points[0]?.samples, exported.exported_changes);

const history: RollingHistory = { schema_version: 1, repository: "owner/repo", base_ref: "main", runs: [] };
function inputFromHistory(history: RollingHistory): ComparisonInput | undefined {
  const current = history.runs[0];
  if (current === undefined) return undefined;
  return { schema_version: 1, current, baseline: history.runs };
}
const saved = inputFromHistory(history);
const comparison: ComparisonReport = await compare({ input: "comparison.json" });
console.log(saved, comparison.rows);
const checked: CheckReport = await check({ ids: ["a"], labels: ["b"], excludeLabels: ["c"], recursive: true, cwd: "." });
const conditions: string | undefined = checked.results[0]?.host.conditions["region"];
const listed: ListReport = await listBudgets({ paths: ["budgets.yaml"] });
const bySubject: SubjectsReport = await checkSubjects({
  subjects: { schema_version: 1, subjects: [{ id: "a", directory: ".", env: { A: "1" }, files: ["budgets.yaml"], context: [1] }] },
  labels: ["b"],
  overOnly: true,
});
const subjectReport: CheckReport | undefined = bySubject.subjects[0]?.report;
console.log(subjectReport, bySubject.unanswered[0]?.reason);
const validated: ListReport = await validate({ paths: ["budgets.yaml"], recursive: false });
const bundle: Record<string, unknown> = await schema();
const reported: boolean = report(1.5, "detail") && report(2);
console.log(conditions, listed.budgets.length, validated.schema_version, Object.keys(bundle), reported);
"#;

/// The manifest packed into `tarball`. Named relative to its directory, since a `C:` in a
/// path is a remote host to GNU tar, which Git Bash puts on a Windows PATH.
fn packed_manifest(tarball: &Path) -> Value {
    let manifest = succeed(
        "tar",
        &[
            "-xOzf",
            tarball.file_name().unwrap().to_str().unwrap(),
            "package/package.json",
        ],
        tarball.parent().unwrap(),
    );
    serde_json::from_str(&manifest).expect("the packed package.json is JSON")
}

#[test]
fn the_tarball_takes_the_cli_as_an_optional_dependency_at_the_workspace_version() {
    let manifest = packed_manifest(&artifact("sdk-typescript"));
    assert_eq!(manifest["name"], "@onebudgetspec/sdk");
    assert_eq!(manifest["version"], VERSION);
    assert_eq!(
        manifest["optionalDependencies"],
        serde_json::json!({ "@onebudgetspec/cli": VERSION })
    );
    assert!(
        manifest["dependencies"].get("@onebudgetspec/cli").is_none(),
        "the CLI is a dependency, not only an optional one: {manifest}"
    );
}

#[test]
fn the_installed_sdk_answers_a_conformance_case_through_the_launcher() {
    let sdk = artifact("sdk-typescript");
    let launcher = artifact("npm-launcher");
    let carrier = artifact("npm-carrier");
    let dir = tempfile::tempdir().unwrap();
    let project = npm_project_with(dir.path(), &[&carrier, &launcher, &sdk]);
    let version = succeed(
        "node",
        &[
            "--input-type=module",
            "-e",
            "import { VERSION } from '@onebudgetspec/sdk'; console.log(VERSION)",
        ],
        &project,
    );
    assert_eq!(version.trim(), VERSION);

    let (case_dir, case) = conformance_case(dir.path(), SDK_CASE);
    let input = saved_comparison(dir.path());
    let reporter = comparison_consumer();
    let output = Command::new("node")
        .args([
            "--input-type=module",
            "-e",
            DRIVE,
            case_dir.to_str().unwrap(),
            input.to_str().unwrap(),
            reporter.to_str().unwrap(),
        ])
        .env_remove("ONEBUDGETSPEC_BIN")
        .current_dir(&project)
        .output()
        .expect("node runs");
    assert!(
        output.status.success(),
        "the SDK failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let answers: Value = serde_json::from_slice(&output.stdout).expect("one JSON document");
    let launcher = project
        .join("node_modules/@onebudgetspec/cli/bin/onebudgetspec.js")
        .canonicalize()
        .unwrap();
    let mut answers = answers;
    let resolved = Path::new(answers["binary"].as_str().unwrap())
        .canonicalize()
        .unwrap();
    answers["binary"] = resolved.to_string_lossy().into_owned().into();
    assert_sdk_answers(&answers, &case_dir, &case, &launcher);
}

#[test]
fn a_consumer_type_checks_against_the_installed_declarations() {
    let sdk = artifact("sdk-typescript");
    let dir = tempfile::tempdir().unwrap();
    let project = npm_project_with(dir.path(), &[&sdk]);
    assert!(
        project
            .join("node_modules/@onebudgetspec/sdk/dist/index.d.ts")
            .is_file(),
        "the package ships no type declarations"
    );
    fs::write(project.join("consumer.ts"), CONSUMER).unwrap();
    fs::write(
        project.join("tsconfig.json"),
        r#"{"compilerOptions": {"target": "ES2023", "module": "NodeNext", "moduleResolution": "NodeNext", "strict": true, "noEmit": true, "skipLibCheck": false, "types": []}, "files": ["consumer.ts"]}"#,
    )
    .unwrap();
    fs::write(
        project.join("package.json"),
        r#"{"name": "consumer", "private": true, "type": "module"}"#,
    )
    .unwrap();
    let tsc = root().join("node_modules/typescript/bin/tsc");
    succeed("node", &[tsc.to_str().unwrap(), "-p", "."], &project);
}

/// One generic runner for every budget of a file: its figure is chosen by the budget's id.
const MEASURE: &str = r#"
import { report } from "@onebudgetspec/sdk";

const figures = { "api-requests": [12.5, "p95 of the api"], "worker-requests": [30] };
const [value, detail] = figures[process.env.ONEBUDGETSPEC_BUDGET_ID];
if (report(value, detail) !== true) throw new Error("report wrote nothing under a check");
"#;

#[test]
fn a_javascript_measurement_reports_through_the_installed_sdk_to_the_launcher() {
    let sdk = artifact("sdk-typescript");
    let launcher = artifact("npm-launcher");
    let carrier = artifact("npm-carrier");
    let dir = tempfile::tempdir().unwrap();
    let project = npm_project_with(dir.path(), &[&carrier, &launcher, &sdk]);
    // Beside node_modules, so the runner resolves the installed SDK from the directory the
    // check runs it in.
    fs::write(project.join("measure.mjs"), MEASURE).unwrap();
    write_reporting_budgets(&project, &["node", "measure.mjs"]);
    assert_reports(
        Path::new("node"),
        &["node_modules/@onebudgetspec/cli/bin/onebudgetspec.js"],
        &project,
    );
}

/// A measurement that hands over its samples, when its figure was really taken and a link.
const MEASURE_SAMPLED: &str = r#"
import { report } from "@onebudgetspec/sdk";

const written = report(16, "p95 of 5 runs", {
  samples: [14, 10, 12, 13, 11],
  measuredAt: "2026-03-04T05:06:07.250Z",
  link: { url: "https://dashboards.example.test/p95", label: "Dashboard" },
});
if (written !== true) throw new Error("report wrote nothing under a check");
"#;

#[test]
fn a_javascript_measurement_s_samples_time_and_link_reach_the_saved_report_and_run() {
    let sdk = artifact("sdk-typescript");
    let launcher = artifact("npm-launcher");
    let carrier = artifact("npm-carrier");
    let dir = tempfile::tempdir().unwrap();
    let project = npm_project_with(dir.path(), &[&carrier, &launcher, &sdk]);
    fs::write(project.join("measure.mjs"), MEASURE_SAMPLED).unwrap();
    write_sampled_budget(&project, &["node", "measure.mjs"]);
    assert_sampled(
        Path::new("node"),
        &["node_modules/@onebudgetspec/cli/bin/onebudgetspec.js"],
        &project,
    );
}

#[test]
fn the_installed_sdk_answers_every_history_question_as_the_binary_does() {
    let sdk = artifact("sdk-typescript");
    let launcher = artifact("npm-launcher");
    let carrier = artifact("npm-carrier");
    let dir = tempfile::tempdir().unwrap();
    let project = npm_project_with(dir.path(), &[&carrier, &launcher, &sdk]);
    let (work, environment) = history_reader(dir.path());
    let output = Command::new("node")
        .args(["--input-type=module", "-e", HISTORY, work.to_str().unwrap()])
        .env_remove("ONEBUDGETSPEC_BIN")
        .envs(environment)
        .current_dir(&project)
        .output()
        .expect("node runs");
    assert!(
        output.status.success(),
        "the SDK failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_history_answers(&serde_json::from_slice(&output.stdout).expect("one JSON document"));
}
