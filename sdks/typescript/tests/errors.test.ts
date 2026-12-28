// How a call that gets no report rejects, and what it refuses before anything runs.
import { afterAll, expect, setDefaultTimeout, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import {
  check,
  historyBudget,
  listBudgets,
  OnebudgetspecError,
  schema,
  validate,
} from "../src/index.ts";
import {
  builtBinary,
  cleanScratch,
  printing,
  ROOT,
  rejection,
  runCli,
  scratch,
  standIn,
  WINDOWS,
} from "./helpers.ts";

afterAll(cleanScratch);

// A test here starts the binary up to four times. Of the 13 macOS runs whose log shows the first
// test, 11 took it in under 0.2 seconds and two stalled past the 5-second default: likely macOS
// checking a new file at its first start, since any task's `cargo run` replaces
// target/debug/onebudgetspec there while this runs.
setDefaultTimeout(60_000);

test("an invalid file rejects every call with the CLI's own message", async () => {
  const dir = scratch();
  writeFileSync(join(dir, "budgets.yaml"), "schema_version: 1\nbudgets: nope\n");
  const cli = runCli(["validate"], dir);
  expect(cli.status).toBe(2);
  for (const call of [check, validate, listBudgets]) {
    const refused = await rejection(call({ cwd: dir, binary: builtBinary() }), OnebudgetspecError);
    expect(refused.exitCode).toBe(2);
    expect(refused.message).toBe(cli.stderr.trim());
    expect(refused.message).toContain("budgets.yaml");
  }
});

test("a binary that cannot run rejects", async () => {
  const dir = scratch();
  const refused = await rejection(
    check({ cwd: dir, binary: join(dir, "absent") }),
    OnebudgetspecError,
  );
  expect(refused.exitCode).toBeNull();
  expect(refused.message).toContain("cannot run");
});

test("a status that is no report rejects with what the binary said", async () => {
  const dir = scratch();
  const refusing = standIn(
    join(dir, "a"),
    'process.stderr.write("launcher: no carrier\\n");\nprocess.exitCode = 69;\n',
  );
  const refused = await rejection(check({ cwd: dir, binary: refusing }), OnebudgetspecError);
  expect([refused.exitCode, refused.message]).toEqual([69, "launcher: no carrier"]);

  const silent = standIn(join(dir, "b"), "process.exit(70);\n");
  expect(
    (await rejection(check({ cwd: dir, binary: silent }), OnebudgetspecError)).message,
  ).toContain("exited 70 with no message");
});

// Windows has no signals: a process ended there by TerminateProcess has an exit status,
// which the case above covers, so no Windows run can end the binary this way.
test.skipIf(WINDOWS)("a binary ended by a signal rejects naming it", async () => {
  const dir = scratch();
  const killed = standIn(join(dir, "c"), 'process.kill(process.pid, "SIGKILL");\n');
  const ended = await rejection(validate({ cwd: dir, binary: killed }), OnebudgetspecError);
  expect(ended.exitCode).toBeNull();
  expect(ended.message).toContain("terminated by SIGKILL");
});

type Call = (binary: string) => Promise<unknown>;
const checkWith: Call = (binary) => check({ binary });
const listWith: Call = (binary) => listBudgets({ binary });
const schemaWith: Call = (binary) => schema({ binary });

test.each<[string, string, Call, string]>([
  ["not json", "check", checkWith, "printed no check-report: SyntaxError"],
  ['{"schema_version": 1, "budgets": [], "extra": 1}', "list", listWith, "no valid list-report"],
  ['{"schema_version": 1}', "check", checkWith, "no valid check-report"],

  ["not json", "schema", schemaWith, "not JSON"],
  ["[]", "schema", schemaWith, "not a JSON object"],
])("stdout %p from %s rejects", async (printed, _name, call, reason) => {
  const dir = scratch();
  const liar = printing(join(dir, "bin"), `${printed}\n`);
  const refused = await rejection(call(liar), OnebudgetspecError);
  expect(refused.message).toContain(reason);
});

/** A check report with one result, its fields overridden by `result` and `host`, printed
 * raw so a value JSON allows but the schema's formats refuse can be written. */
function reportWith(result: Record<string, string>, host: Record<string, string> = {}): string {
  const fields: Record<string, string> = {
    id: '"late"',
    file: '"budgets.yaml"',
    labels: "[]",
    unit: '"seconds"',
    direction: '"max"',
    threshold: "1",
    verdict: '"within"',
    actual: "0.5",
    headroom: "0.5",
    headroom_percent: "50",
    detail: "null",
    error: "null",
    started_at: '"2026-10-05T10:00:00Z"',
    ended_at: '"2026-10-05T10:00:01.123456789+02:00"',
    ...result,
  };
  const hostFields: Record<string, string> = {
    load1: "null",
    cpus: "1",
    mem_available_mib: "null",
    conditions: "{}",
    ...host,
  };
  const object = (entries: Record<string, string>) =>
    `{${Object.entries(entries)
      .map(([key, value]) => `"${key}": ${value}`)
      .join(", ")}}`;
  return `{"schema_version": 1, "results": [${object({ ...fields, host: object(hostFields) })}]}`;
}

test.each<[string, Record<string, string>, Record<string, string>]>([
  ["the defaults", {}, {}],
  ["a leap day", { started_at: '"2024-02-29T00:00:00Z"' }, {}],
  ["a leap day of year 0", { started_at: '"0000-02-29T00:00:00Z"' }, {}],
  [
    "a leap second, which the binary reads and writes",
    { started_at: '"2026-12-31T23:59:60Z"' },
    {},
  ],
  ["the largest uint32", {}, { cpus: "4294967295" }],
  ["the largest uint64", {}, { mem_available_mib: "18446744073709551615" }],
])("a report holding %s is returned", async (_what, result, host) => {
  const dir = scratch();
  const program = printing(dir, `${reportWith(result, host)}\n`);
  const report = await check({ binary: program });
  expect(report.results).toHaveLength(1);
});

test("a report whose every format holds is returned as printed", async () => {
  const dir = scratch();
  const program = printing(dir, `${reportWith({})}\n`);
  const report = await check({ binary: program });
  expect(report.results[0]?.ended_at).toBe("2026-10-05T10:00:01.123456789+02:00");
});

test.each<[string, Record<string, string>, Record<string, string>, string]>([
  ["a timestamp that is not one", { started_at: '"yesterday"' }, {}, 'format "date-time"'],
  ["a day its month lacks", { started_at: '"2026-02-30T00:00:00Z"' }, {}, 'format "date-time"'],
  [
    "a leap day of a common year",
    { started_at: '"2100-02-29T00:00:00Z"' },
    {},
    'format "date-time"',
  ],
  ["an hour past 23", { ended_at: '"2026-10-05T24:00:00Z"' }, {}, 'format "date-time"'],
  [
    "an offset past 23 hours",
    { ended_at: '"2026-10-05T10:00:00+24:00"' },
    {},
    'format "date-time"',
  ],
  [
    "an offset minute past 59",
    { ended_at: '"2026-10-05T10:00:00+02:60"' },
    {},
    'format "date-time"',
  ],
  ["a thirteenth month", { started_at: '"2026-13-01T00:00:00Z"' }, {}, 'format "date-time"'],
  ["a day zero", { started_at: '"2026-10-00T00:00:00Z"' }, {}, 'format "date-time"'],
  ["a minute past 59", { started_at: '"2026-10-05T10:60:00Z"' }, {}, 'format "date-time"'],
  [
    "a second past a leap second",
    { started_at: '"2026-10-05T10:00:61Z"' },
    {},
    'format "date-time"',
  ],
  ["a measurement too large for a double", { actual: "1e400" }, {}, "number"],
  ["more CPUs than 32 bits hold", {}, { cpus: "4294967296" }, "cpus: 4294967296 is not a 32-bit"],
  ["negative CPUs", {}, { cpus: "-1" }, "cpus: -1 is not a 32-bit"],
  ["fractional memory", {}, { mem_available_mib: "1.5" }, "1.5 is not a 64-bit"],
  ["negative memory", {}, { mem_available_mib: "-1" }, "-1 is not a 64-bit"],
  [
    "memory one past the largest uint64",
    {},
    { mem_available_mib: "18446744073709551616" },
    "mem_available_mib: 18446744073709551616 is not a 64-bit unsigned integer",
  ],
  ["memory in exponent form", {}, { mem_available_mib: "1e30" }, "1e30 is not a 64-bit"],
])("%s is refused", async (_what, result, host, reason) => {
  const dir = scratch();
  const program = printing(dir, `${reportWith(result, host)}\n`);
  const refused = await rejection(check({ binary: program }), OnebudgetspecError);
  expect(refused.message).toContain(reason);
});

/** The shared `history budget` answer printed with its first point's `step`, a Rust `usize`,
 * written raw as `step`. */
function budgetWithStep(step: string): string {
  const path = join(ROOT, "conformance", "history", "answers", "budget.json");
  const answer: unknown = JSON.parse(readFileSync(path, "utf8"));
  const points =
    typeof answer === "object" && answer !== null && "points" in answer ? answer.points : undefined;
  const first: unknown = Array.isArray(points) ? points[0] : undefined;
  if (typeof first !== "object" || first === null || Array.isArray(first)) {
    throw new Error("the shared budget answer holds no point to write a step into");
  }
  (first as Record<string, unknown>).step = "STEP";
  return `${JSON.stringify(answer).replace('"STEP"', step)}\n`;
}

test("a history count holding the largest usize is returned", async () => {
  const program = printing(scratch(), budgetWithStep("18446744073709551615"));
  const budget = await historyBudget("build-seconds", { unit: "u", binary: program });
  expect(budget.points).not.toHaveLength(0);
});

test.each([
  ["one past the largest usize", "18446744073709551616"],
  ["negative", "-1"],
])("a history count %s is refused", async (_what, step) => {
  const program = printing(scratch(), budgetWithStep(step));
  const refused = await rejection(
    historyBudget("build-seconds", { unit: "u", binary: program }),
    OnebudgetspecError,
  );
  expect(refused.message).toContain(`step: ${step} is not a 64-bit unsigned integer`);
});

// A JavaScript caller can pass what the types forbid, so each row is typed as the open
// object such a caller holds; the SDK refuses it at the boundary, before anything runs.
const sparse = new Array<string>(2);
sparse[1] = "api";

test.each<[Record<string, unknown>]>([
  [{ labels: sparse }],
  [{ ids: "api" }],
  [{ labels: ["api", 3] }],
  [{ excludeLabels: [null] }],
  [{ paths: "budgets.yaml" }],
  [{ recursive: "false" }],
  [{ recursive: 1 }],
  [{ cwd: 3 }],
  [{ binary: ["onebudgetspec"] }],
])("%p is refused before anything runs", async (options) => {
  const dir = scratch();
  const call = () => check({ cwd: dir, binary: join(dir, "never-run"), ...options });
  await expect(call()).rejects.toBeInstanceOf(TypeError);
});

test("a value shaped like a flag is passed as a value", async () => {
  const dir = scratch();
  writeFileSync(
    join(dir, "budgets.yaml"),
    "schema_version: 1\nbudgets:\n  - id: quick\n    labels: [api]\n    measure: elapsed\n" +
      '    command: ["/bin/sh", "-c", "exit 0"]\n    unit: seconds\n' +
      "    direction: max\n    threshold: 60\n",
  );
  const listed = await listBudgets({ labels: ["--recursive"], cwd: dir, binary: builtBinary() });
  expect(listed.budgets).toEqual([]);
  const refused = await rejection(
    listBudgets({ paths: ["--version"], cwd: dir, binary: builtBinary() }),
    OnebudgetspecError,
  );
  expect(refused.message).toContain("--version");
});

/** A script writing a measurement of 1e20 to the result file. */
const WRITE_1E20 =
  'require("node:fs").writeFileSync(process.env.ONEBUDGETSPEC_RESULT, \'{"value": 1e20}\');';

test("a measurement and threshold too large for an integer come back as the doubles they are", async () => {
  const dir = scratch();
  writeFileSync(
    join(dir, "budgets.yaml"),
    "schema_version: 1\nbudgets:\n  - id: huge\n    measure: reported\n" +
      `    command: ${JSON.stringify([process.execPath, "-e", WRITE_1E20])}\n` +
      "    unit: bytes\n    direction: max\n    threshold: 1e300\n",
  );
  const printed = runCli(["check", "--json"], dir);
  expect(printed.stdout).toContain('"actual": 1e+20');
  const [result] = (await check({ cwd: dir, binary: builtBinary() })).results;
  expect([result?.verdict, result?.actual, result?.threshold]).toEqual(["within", 1e20, 1e300]);
});

// A runtime whose JSON.parse passes a reviver no source text, as runtimes before the
// source-text proposal do: the SDK runs in a child process with that one difference.
const WITHOUT_SOURCE = `
const parse = JSON.parse;
JSON.parse = (text, reviver) =>
  parse(text, reviver && function (key, value) { return reviver.call(this, key, value); });
`;

function withoutSource(printed: string): { status: number | null; stdout: string } {
  const dir = scratch();
  writeFileSync(join(dir, "without-source.js"), WITHOUT_SOURCE);
  const program = printing(dir, `${printed}\n`);
  const script = join(dir, "drive.ts");
  const sdk = join(ROOT, "sdks", "typescript", "src", "index.ts");
  writeFileSync(
    script,
    `import { check } from ${JSON.stringify(sdk)};\n` +
      `check({ binary: ${JSON.stringify(program)} }).then(\n` +
      "  (report) => console.log(JSON.stringify(report.results[0]?.host)),\n" +
      "  (error) => console.log(error.message),\n" +
      ");\n",
  );
  const ran = spawnSync(process.execPath, ["--preload", join(dir, "without-source.js"), script], {
    encoding: "utf8",
  });
  return { status: ran.status, stdout: ran.stdout.trim() };
}

test("without source text, integers a double holds exactly are still read", () => {
  const ran = withoutSource(reportWith({}, { mem_available_mib: "9007199254740991" }));
  expect(ran.status).toBe(0);
  expect(JSON.parse(ran.stdout)).toEqual({
    load1: null,
    cpus: 1,
    mem_available_mib: 9007199254740991,
    conditions: {},
  });
});

test("without source text, an integer past 2^53 is refused as uncheckable", () => {
  const ran = withoutSource(reportWith({}, { mem_available_mib: "18446744073709551615" }));
  expect(ran.status).toBe(0);
  expect(ran.stdout).toContain("this runtime cannot check exactly");
});

/** The real bundle the binary prints, with one `change` applied to its shape. */
function bundleWith(change: string): string {
  const bundle = JSON.parse(runCli(["schema"], scratch()).stdout);
  switch (change) {
    case "empty":
      return "{}";
    case "boolean version":
      bundle.version = true;
      break;
    case "roots array":
      bundle.roots = Object.values(bundle.roots);
      break;
    case "missing root":
      delete bundle.roots["list-report"];
      break;
    case "root not an object":
      bundle.roots["check-report"] = "a schema";
      break;
  }
  return JSON.stringify(bundle);
}

test.each(["empty", "boolean version", "roots array", "missing root", "root not an object"])(
  "a bundle (%s) of another shape rejects naming what to do",
  async (change) => {
    const dir = scratch();
    const program = printing(dir, `${bundleWith(change)}\n`);
    const refused = await rejection(schema({ binary: program }), OnebudgetspecError);
    expect(refused.message).toContain("is not a schema bundle");
    expect(refused.message).toContain("budgets-file");
    expect(refused.message).toContain("list-report");
    expect(refused.message).toContain("reinstall @onebudgetspec/cli");
  },
);
