// Run the `onebudgetspec` binary once per call and read the JSON report it prints.
//
// Nothing here measures, loads or selects a budget: the binary does all of it, and this
// module turns a call into its argv and its stdout into the generated report type,
// validated against the schema it was generated from.
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { Ajv2020, type ValidateFunction } from "ajv/dist/2020.js";
import type { CheckReport } from "./generated/check-report.ts";
import type { ComparisonReport } from "./generated/comparison-report.ts";
import type { ConfigShow } from "./generated/config-show.ts";
import type { FigureDocument, Figures } from "./generated/figures.ts";
import type { HistoryBudget } from "./generated/history-budget.ts";
import type { HistoryChange } from "./generated/history-change.ts";
import type { HistoryIndex } from "./generated/history-index.ts";
import type { BudgetRow, HistoryList } from "./generated/history-list.ts";
import type { HistoryShifts } from "./generated/history-shifts.ts";
import type { HistoryTree } from "./generated/history-tree.ts";
import type { HistoryUnavailable } from "./generated/history-unavailable.ts";
import type { HistoryUpdate } from "./generated/history-update.ts";
import type { ListReport } from "./generated/list-report.ts";
import { BUNDLE_ROOTS, reportSchemas } from "./generated/schemas.ts";
import type { Subjects } from "./generated/subjects.ts";
import type { SubjectsReport } from "./generated/subjects-report.ts";
import { dateTimeProblem } from "./rfc3339.ts";

export { BUNDLE_ROOTS };

/** The environment variable naming the binary when no explicit one is passed. */
export const BINARY_ENV = "ONEBUDGETSPEC_BIN";
/** The package whose launcher runs the binary for the host it is installed on. */
export const CLI_PACKAGE = "@onebudgetspec/cli";
/** The statuses whose stdout is a report: within, over and error. A verdict is in the
 * report, so none of them rejects. */
const REPORTED: ReadonlySet<number> = new Set([0, 1, 3]);
/** The one status whose stdout answers `config show` or a history question: an invalid
 * question or setting (2) or a failed cache or provider (3) prints nothing on stdout. */
const ANSWERED: ReadonlySet<number> = new Set([0]);

/** Where the budgets files are, how to find the binary, and where to run it. */
export type FileOptions = {
  /** Budgets files, or directories with `recursive`; `./budgets.yaml` when omitted. */
  paths?: readonly string[] | undefined;
  /** Search directories for files named `budgets.yaml`. */
  recursive?: boolean | undefined;
  /** The directory to run from; relative paths are read from it. */
  cwd?: string | undefined;
  /** The binary to run; see {@link resolveBinary}. */
  binary?: string | undefined;
};

/** Which budgets a call keeps; every filter applies. */
export type SelectionOptions = {
  /** Keep only these budgets; an id no file registers is refused. */
  ids?: readonly string[] | undefined;
  /** Keep budgets carrying at least one of these labels. */
  labels?: readonly string[] | undefined;
  /** Drop budgets carrying any of these labels. */
  excludeLabels?: readonly string[] | undefined;
};

/** The settings a call passes the binary, above every other layer. */
export type SettingsOptions = {
  /** Read this settings file in place of the project and user files. */
  config?: string | undefined;
  /** Settings by dotted path, as `{"analysis.min_noise_ratio": 4}`: each a `--set`. */
  set?: Readonly<Record<string, unknown>> | undefined;
};

export type CheckOptions = FileOptions &
  SelectionOptions &
  SettingsOptions & {
    /** Also save the report to this file, as `--save-results`. */
    saveResults?: string | undefined;
  };
export type ValidateOptions = FileOptions & SettingsOptions;
export type ListOptions = FileOptions & SelectionOptions & SettingsOptions;
export type SchemaOptions = SettingsOptions & { binary?: string | undefined };
/** The figures to record, and where their budgets are. */
export type RecordOptions = FileOptions &
  SettingsOptions & {
    /** The figures, as a document or as its `figures` array. */
    figures: Figures | readonly FigureDocument[];
    /** Also save the report to this file, as `--save-results`. */
    saveResults?: string | undefined;
  };
/** Where the project file is found from, and the settings given. */
export type ConfigShowOptions = SettingsOptions & {
  /** The directory the project file is found from; the current one when omitted. */
  cwd?: string | undefined;
  /** The binary to run; see {@link resolveBinary}. */
  binary?: string | undefined;
  /** Show the `analysis` this repository's history is judged by, as every history call
   * reads it: its newest saved result's, at the project layer. */
  unit?: string | undefined;
};

/** The subjects to check, the selection applied to each, and how to run the binary. */
export type CheckSubjectsOptions = SelectionOptions &
  SettingsOptions & {
    /** The subjects document. */
    subjects: Subjects;
    /** Let a subject's `files` name directories to search for `budgets.yaml` files. */
    recursive?: boolean | undefined;
    /** Keep only the results whose verdict is `over`. */
    overOnly?: boolean | undefined;
    /** The directory a relative subject `directory` is read from. */
    cwd?: string | undefined;
    /** The binary to run; see {@link resolveBinary}. */
    binary?: string | undefined;
  };

/** The binary refused the call, could not run, or printed no report. */
export class OnebudgetspecError extends Error {
  /** The binary's exit status: `2` for an invalid invocation or budgets file, and `null`
   * when no binary ran or it was ended by a signal. */
  readonly exitCode: number | null;

  constructor(message: string, exitCode: number | null) {
    super(message);
    this.name = "OnebudgetspecError";
    this.exitCode = exitCode;
  }
}

/** A repository's history is unavailable, so `historyBudget` has no budget to tell: rejected
 * with exit status `2` where the binary printed its `history-unavailable` document, which
 * `unavailable` holds, its `past_fold_limit` set where more base pushes follow the newest
 * checkpoint than a reader folds, its `listing_incomplete` where the host's listing of base
 * pushes stopped short. Its message is the binary's. */
export class HistoryUnavailableError extends OnebudgetspecError {
  /** Why, as the binary's document states it. */
  readonly unavailable: HistoryUnavailable;

  constructor(message: string, unavailable: HistoryUnavailable) {
    super(message, 2);
    this.name = "HistoryUnavailableError";
    this.unavailable = unavailable;
  }
}

/** The `history-unavailable` document `stdout` holds, when it holds one: parsed with every
 * count's literal checked against its width and held to its schema root, as a report is. */
function unavailableIn(stdout: string): HistoryUnavailable | undefined {
  let parsed: unknown;
  try {
    parsed = parseReport(stdout);
  } catch {
    return undefined;
  }
  const validate = historyUnavailableReport();
  return validate(parsed) ? parsed : undefined;
}

/** The argv prefix that runs the binary: the program and any arguments before the call's. */
export type Program = readonly [string, ...string[]];

/** The `onebudgetspec` launcher a `@onebudgetspec/cli` manifest names, checked. */
function launcherOf(manifestPath: string): string {
  const reinstall = `reinstall ${CLI_PACKAGE}`;
  let manifest: unknown;
  try {
    manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
  } catch (error) {
    throw new OnebudgetspecError(
      `onebudgetspec: cannot read ${manifestPath} (${error}); ${reinstall}`,
      null,
    );
  }
  const bin = isObject(manifest) ? manifest.bin : undefined;
  const launcher = isObject(bin) ? bin.onebudgetspec : undefined;
  if (typeof launcher !== "string" || launcher === "") {
    throw new OnebudgetspecError(
      `onebudgetspec: ${manifestPath} names no onebudgetspec launcher; ${reinstall}`,
      null,
    );
  }
  return launcher;
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * The binary a call runs. In order: `binary` when given, then `ONEBUDGETSPEC_BIN` when set
 * and non-empty, then the launcher of the `@onebudgetspec/cli` package this package
 * resolves, run by the current runtime.
 */
export function resolveBinary(binary?: string): Program {
  if (binary !== undefined) return [binary];
  const fromEnvironment = process.env[BINARY_ENV];
  if (fromEnvironment) return [fromEnvironment];
  const require = createRequire(import.meta.url);
  let manifestPath: string;
  try {
    manifestPath = require.resolve(`${CLI_PACKAGE}/package.json`);
  } catch {
    throw new OnebudgetspecError(
      `onebudgetspec: no binary found; install ${CLI_PACKAGE}, set ${BINARY_ENV}, or pass binary`,
      null,
    );
  }
  const launcher = launcherOf(manifestPath);
  return [process.execPath, join(dirname(manifestPath), launcher)];
}

function strings(name: string, values: readonly string[] | undefined): string[] {
  if (values === undefined) return [];
  // `Array.from` makes a sparse array's holes `undefined`, which `every` would skip.
  if (!Array.isArray(values) || !Array.from(values).every((value) => typeof value === "string")) {
    throw new TypeError(`${name} must be an array of strings, not ${JSON.stringify(values)}`);
  }
  return [...values];
}

/** The flags and operands naming the budgets files, after `--` so none reads as a flag. */
function files(options: FileOptions): string[] {
  const { recursive } = options;
  if (recursive !== undefined && typeof recursive !== "boolean") {
    throw new TypeError(`recursive must be true or false, not ${JSON.stringify(recursive)}`);
  }
  return [...(recursive ? ["--recursive"] : []), "--", ...strings("paths", options.paths)];
}

/** `value`, which a JavaScript caller may pass as anything, when it is a string or absent. */
function optionalString(name: string, value: string | undefined): string | undefined {
  if (value !== undefined && typeof value !== "string") {
    throw new TypeError(`${name} must be a string, not ${JSON.stringify(value)}`);
  }
  return value;
}

/** The selection flags, each value joined to its flag so none can read as a flag. */
function selection(options: SelectionOptions): string[] {
  return [
    ...strings("ids", options.ids).map((value) => `--id=${value}`),
    ...strings("labels", options.labels).map((value) => `--label=${value}`),
    ...strings("excludeLabels", options.excludeLabels).map((value) => `--exclude-label=${value}`),
  ];
}

/** Why `value`, at `at`, is not JSON that writes as given: `JSON.stringify` would drop an
 * `undefined` member, write a non-finite number or an `undefined` item as `null`, and throw
 * on a bigint, so each is refused wherever it sits. `undefined` when it is. */
function jsonProblem(value: unknown, at: string): string | undefined {
  if (value === null || typeof value === "string" || typeof value === "boolean") return undefined;
  if (typeof value === "number") {
    return Number.isFinite(value) ? undefined : `${at} is ${value}, not a finite JSON value`;
  }
  if (Array.isArray(value)) {
    // A `toJSON` of the array's own or of a subclass writes something other than the items
    // checked here.
    if (Object.getPrototypeOf(value) !== Array.prototype || "toJSON" in value) {
      return `${at} is an array with its own serialization, not a JSON value`;
    }
    for (const [index, item] of value.entries()) {
      const problem = jsonProblem(item, `${at}[${index}]`);
      if (problem !== undefined) return problem;
    }
    return undefined;
  }
  if (
    isObject(value) &&
    Object.getPrototypeOf(value) === Object.prototype &&
    !("toJSON" in value)
  ) {
    for (const [key, member] of Object.entries(value)) {
      const problem = jsonProblem(member, `${at}.${key}`);
      if (problem !== undefined) return problem;
    }
    return undefined;
  }
  return `${at} is ${typeof value === "object" ? "an object other than a plain one" : typeof value}, not a JSON value`;
}

/** `--config`, and one `--set PATH=VALUE` per setting, each value written as JSON, which
 * the binary reads as the YAML it also is. */
function settings(options: SettingsOptions): string[] {
  const config = optionalString("config", options.config);
  const flags = config === undefined ? [] : [`--config=${config}`];
  const { set } = options;
  if (set === undefined) return flags;
  if (!isObject(set)) {
    throw new TypeError(
      `set must be an object of dotted paths to values, not ${JSON.stringify(set)}`,
    );
  }
  for (const [path, value] of Object.entries(set)) {
    if (path === "" || path.includes("=")) {
      throw new TypeError(
        `a setting's path must be a dotted name such as analysis.confidence, not ${JSON.stringify(path)}`,
      );
    }
    const problem = jsonProblem(value, path);
    if (problem !== undefined) throw new TypeError(`setting ${path}: ${problem}`);
    flags.push(`--set=${path}=${JSON.stringify(value)}`);
  }
  return flags;
}

function saved(saveResults: string | undefined): string[] {
  const path = optionalString("saveResults", saveResults);
  return path === undefined ? [] : [`--save-results=${path}`];
}

type Ended = { status: number | null; signal: string | null; stdout: string; stderr: string };

/** A started process: `exited` settles once it has exited, `ended` once its output is read. */
type Started = {
  pid: number | undefined;
  exited: Promise<unknown>;
  ended: Promise<Ended>;
  kill: () => void;
};

/**
 * Start `program` through Bun's own API. On macOS, Bun can run its event loop before a spawn
 * returns, and there `node:child_process` emits `exit` and `close` and drops the output of a
 * child that exits at once, before its caller can listen (oven-sh/bun#45483). `Bun.spawn`
 * holds both until they are read.
 */
function startInBun(program: string, argv: string[], cwd?: string, input?: string): Started {
  const child = Bun.spawn([program, ...argv], {
    ...(cwd === undefined ? {} : { cwd }),
    env: process.env,
    stdin: input === undefined ? "ignore" : Buffer.from(input),
    stdout: "pipe",
    stderr: "pipe",
  });
  const output = [new Response(child.stdout).text(), new Response(child.stderr).text()] as const;
  return {
    pid: child.pid,
    exited: child.exited,
    ended: Promise.all([...output, child.exited]).then(([stdout, stderr]) => ({
      status: child.exitCode,
      signal: child.signalCode,
      stdout,
      stderr,
    })),
    kill: () => child.kill("SIGKILL"),
  };
}

function startInNode(program: string, argv: string[], cwd?: string, input?: string): Started {
  const child =
    input === undefined
      ? spawn(program, argv, { cwd, stdio: ["ignore", "pipe", "pipe"] })
      : spawn(program, argv, { cwd, stdio: ["pipe", "pipe", "pipe"] });
  // A binary that exits before reading all of it closes the pipe; its status says why.
  child.stdin?.on("error", () => {});
  child.stdin?.end(input);
  const stdout: Buffer[] = [];
  const stderr: Buffer[] = [];
  child.stdout.on("data", (chunk: Buffer) => stdout.push(chunk));
  child.stderr.on("data", (chunk: Buffer) => stderr.push(chunk));
  return {
    pid: child.pid,
    exited: new Promise((resolve) => child.on("exit", resolve)),
    ended: new Promise((resolve, reject) => {
      child.on("error", reject);
      child.on("close", (status, signal) => {
        resolve({
          status,
          signal,
          stdout: Buffer.concat(stdout).toString("utf8"),
          stderr: Buffer.concat(stderr).toString("utf8"),
        });
      });
    }),
    kill: () => {
      child.kill("SIGKILL");
      // Still open where a descendant outlives it, they would keep this process running.
      child.stdout.destroy();
      child.stderr.destroy();
    },
  };
}

function start(program: string, argv: string[], cwd?: string, input?: string): Started {
  const startHere = process.versions.bun === undefined ? startInNode : startInBun;
  return startHere(program, argv, cwd, input);
}

const MINUTE_MS = 60 * 1000;
/** The verbs that start no program of the caller's and ask no provider. */
const READING_VERBS: ReadonlySet<string | undefined> = new Set([
  "validate",
  "list",
  "schema",
  "record",
]);
/** How long a call waits for the binary before ending it. Every other verb can run a budget's
 * command, a provider or a reporter, which may rightly take hours. */
const READING_LIMIT = { ms: 10 * MINUTE_MS, said: "10 minutes" };
const RUNNING_LIMIT = { ms: 24 * 60 * MINUTE_MS, said: "24 hours" };
/** How long the host has to list or end processes, and an ended one to be seen to exit, before
 * the call rejects regardless. */
const KILL_GRACE_MS = 5_000;

async function within<T>(waited: Promise<T>, ms: number): Promise<T | undefined> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const passed = new Promise<undefined>((resolve) => {
    timer = setTimeout(() => resolve(undefined), ms);
  });
  try {
    return await Promise.race([waited, passed]);
  } finally {
    clearTimeout(timer);
  }
}

/** What the host's own `program` prints, or `undefined` where it is absent, fails or stalls.
 * Never `spawnSync`: one that stalls would hold the caller's whole process, not only this call. */
async function askHost(program: string, argv: string[]): Promise<string | undefined> {
  try {
    const asked = start(program, argv);
    const ended = await within(asked.ended, KILL_GRACE_MS);
    if (ended === undefined) asked.kill();
    return ended?.status === 0 ? ended.stdout : undefined;
  } catch {
    return undefined;
  }
}

/** The ids of every process under `pid`, or none where the host has no `ps` that lists them. */
async function descendants(pid: number): Promise<number[]> {
  const listed = (await askHost("ps", ["-A", "-o", "pid=", "-o", "ppid="])) ?? "";
  const rows = Array.from(listed.matchAll(/^ *([1-9]\d*) +(\d+) *$/gm), (row) => ({
    child: Number(row[1]),
    of: Number(row[2]),
  }));
  const found = [pid];
  for (const parent of found) {
    for (const { child, of } of rows) if (of === parent) found.push(child);
  }
  return found.slice(1);
}

/** End `started` and all it started: the launcher runs the binary as a child of its own, which
 * would outlive it. */
async function endTree({ pid, kill }: Started): Promise<void> {
  let under: number[] = [];
  if (pid !== undefined && process.platform === "win32") {
    await askHost("taskkill", ["/T", "/F", "/PID", String(pid)]);
  } else if (pid !== undefined) {
    under = await descendants(pid);
  }
  kill();
  for (const child of under) {
    try {
      process.kill(child, "SIGKILL");
    } catch {
      // It has exited since it was listed.
    }
  }
}

/** Run the binary with `args` and resolve its stdout when it exits with one of `statuses`,
 * or reject with its message. `input` is written to its standard input; without it, the
 * binary reads none. A binary still running at its verb's limit is ended, with every process
 * it started, and the call rejects naming the command. */
async function run(
  binary: string | undefined,
  args: string[],
  cwd: string | undefined,
  input?: string,
  statuses: ReadonlySet<number> = REPORTED,
): Promise<string> {
  const [program, ...prefix] = resolveBinary(optionalString("binary", binary));
  optionalString("cwd", cwd);
  const argv = [...prefix, ...args];
  const limit = READING_VERBS.has(args[0]) ? READING_LIMIT : RUNNING_LIMIT;
  let started: Started;
  let ended: Ended | undefined;
  try {
    started = start(program, argv, cwd, input);
    ended = await within(started.ended, limit.ms);
  } catch (error) {
    const reason = error instanceof Error ? error.message : String(error);
    throw new OnebudgetspecError(`onebudgetspec: cannot run ${program}: ${reason}`, null);
  }
  if (ended === undefined) {
    await endTree(started);
    await within(started.exited, KILL_GRACE_MS);
    throw new OnebudgetspecError(
      `onebudgetspec: ${[program, ...argv].join(" ")} did not finish within ${limit.said}, so it was killed`,
      null,
    );
  }
  const { status, signal, stdout, stderr } = ended;
  if (status !== null && statuses.has(status)) return stdout;
  const how = signal === null ? `exited ${status}` : `was terminated by ${signal}`;
  const message = stderr.trim() || `onebudgetspec: ${program} ${how} with no message`;
  const unavailable = status === 2 ? unavailableIn(stdout) : undefined;
  throw unavailable === undefined
    ? new OnebudgetspecError(message, status)
    : new HistoryUnavailableError(message, unavailable);
}

/** Whether `value` is an RFC 3339 timestamp the binary reads, as the reports' `date-time`
 * fields carry: a day its month has, every field in range, and a second of 60, which the
 * binary reads and writes back as a leap second. */
function isDateTime(value: string): boolean {
  return dateTimeProblem(value) === undefined;
}
/** The width in bits of each unsigned integer format the binary's Rust types carry. `uint` is
 * a `usize`, 64 bits on every platform the binary ships for. */
const UNSIGNED_WIDTHS: Readonly<Record<string, bigint>> = { uint32: 32n, uint64: 64n, uint: 64n };

/** Each integer property the report schemas declare, by name, with its width in bits. */
function integerFields(schema: unknown, found = new Map<string, bigint>()): Map<string, bigint> {
  if (Array.isArray(schema)) {
    for (const item of schema) integerFields(item, found);
  } else if (isObject(schema)) {
    const properties = isObject(schema.properties) ? schema.properties : {};
    for (const [name, property] of Object.entries(properties)) {
      const bits = isObject(property) ? UNSIGNED_WIDTHS[String(property.format)] : undefined;
      if (bits !== undefined) found.set(name, bits);
    }
    for (const value of Object.values(schema)) integerFields(value, found);
  }
  return found;
}
const INTEGER_FIELDS = integerFields(reportSchemas);

/** Each property the report schemas declare a `double` somewhere, by name. */
function doubleFields(schema: unknown, found = new Set<string>()): Set<string> {
  if (Array.isArray(schema)) {
    for (const item of schema) doubleFields(item, found);
  } else if (isObject(schema)) {
    const properties = isObject(schema.properties) ? schema.properties : {};
    for (const [name, property] of Object.entries(properties)) {
      if (isObject(property) && property.format === "double") found.add(name);
    }
    for (const value of Object.values(schema)) doubleFields(value, found);
  }
  return found;
}
/** Names that are an integer in one place and a double in another, such as a setting's
 * `value`. The binary writes every double with a point or an exponent, so a literal of such
 * a name that is not all digits is left to the schema, which bounds each by where it sits (a
 * count setting's `value` at most 2^32 - 1, so `4294967296.0` and `1e20` are refused there);
 * an integer literal is still held to its width. */
const DOUBLE_FIELDS = doubleFields(reportSchemas);

/** Why the literal of integer field `key`, parsed as `value` from `info`'s source text,
 * does not fit its width, or `undefined` when it does or `key` is no integer field. */
function integerProblem(key: string, value: unknown, info: unknown): string | undefined {
  const bits = INTEGER_FIELDS.get(key);
  if (bits === undefined || typeof value !== "number") return undefined;
  const source = isObject(info) && typeof info.source === "string" ? info.source : undefined;
  if (DOUBLE_FIELDS.has(key) && source !== undefined && !/^\d+$/.test(source)) return undefined;
  const exact = source ?? (Number.isSafeInteger(value) ? String(value) : undefined);
  if (exact === undefined) {
    return (
      `${key}: ${value} is past 2^53, which this runtime cannot check exactly; run on one ` +
      "whose JSON.parse passes source text to a reviver (Node 21+, Bun)"
    );
  }
  if (!/^\d+$/.test(exact) || BigInt(exact) >= 2n ** bits) {
    return `${key}: ${exact} is not a ${bits}-bit unsigned integer`;
  }
  return undefined;
}

/** Drop every problem held against an object or array inside `value`. */
function forgive(value: unknown, problems: Map<object, string>): void {
  if (typeof value !== "object" || value === null) return;
  problems.delete(value);
  for (const member of Object.values(value)) forgive(member, problems);
}

/**
 * `stdout` parsed as JSON, with every integer field's literal checked exactly against its
 * width: a double holds integers exactly only to 2^53, so the largest uint64 and the first
 * integer past it parse to the same number, and only the source text tells them apart. Double
 * fields are left to the schema. A runtime that does not expose the source cannot check a
 * literal past 2^53, so it refuses one. A subject's `context` is the caller's own JSON echoed
 * back, so a member of it that shares an integer field's name, such as `value`, is not held
 * to that width: a problem is held against the object holding its literal, and dropped once
 * that object is found inside a `context`.
 */
function parseReport(stdout: string): unknown {
  const problems = new Map<object, string>();
  const parsed: unknown = JSON.parse(
    stdout,
    function (this: unknown, key: string, value: unknown, ...context: unknown[]) {
      if (key === "context") forgive(value, problems);
      const problem = integerProblem(key, value, context[0]);
      if (problem !== undefined && typeof this === "object" && this !== null) {
        if (!problems.has(this)) problems.set(this, problem);
      }
      return value;
    },
  );
  const [first] = problems.values();
  if (first !== undefined) throw new RangeError(first);
  return parsed;
}

// Every format the schema names is known, so none is skipped as unknown.
const ajv = new Ajv2020({
  allErrors: true,
  formats: {
    "date-time": isDateTime,
    // A double is any JSON number: ajv's own `number` check already refuses a value that
    // overflows to Infinity.
    double: true,
    // Checked exactly on each integer field's literal while parsing (see parseReport).
    uint32: true,
    uint64: true,
    uint: true,
  },
});
/** A validator of the schema `root`, compiled when first asked for: compiling them all on
 * import cost every program importing the SDK, `report`'s measurements among them, a third
 * of a second before it did anything. */
function compiledOnUse<T>(root: keyof typeof reportSchemas): () => ValidateFunction<T> {
  let validator: ValidateFunction<T> | undefined;
  return () => {
    validator ??= ajv.compile<T>(reportSchemas[root]);
    return validator;
  };
}
const checkReport = compiledOnUse<CheckReport>("check-report");
const listReport = compiledOnUse<ListReport>("list-report");
const subjectsReport = compiledOnUse<SubjectsReport>("subjects-report");
const configShowReport = compiledOnUse<ConfigShow>("config-show");
const historyListReport = compiledOnUse<HistoryList>("history-list");
const historyTreeReport = compiledOnUse<HistoryTree>("history-tree");
const historyBudgetReport = compiledOnUse<HistoryBudget>("history-budget");
const historyShiftsReport = compiledOnUse<HistoryShifts>("history-shifts");
const historyChangeReport = compiledOnUse<HistoryChange>("history-change");
const historyIndexReport = compiledOnUse<HistoryIndex>("history-index");
const historyUnavailableReport = compiledOnUse<HistoryUnavailable>("history-unavailable");
const historyUpdateReport = compiledOnUse<HistoryUpdate>("history-update");

/** `stdout` as the report `validator` accepts, or the reason it is not one. */
function report<T>(validator: ValidateFunction<T>, root: string, stdout: string): T {
  let parsed: unknown;
  try {
    parsed = parseReport(stdout);
  } catch (error) {
    throw new OnebudgetspecError(`onebudgetspec: the binary printed no ${root}: ${error}`, null);
  }
  if (!validator(parsed)) {
    throw new OnebudgetspecError(
      `onebudgetspec: the binary printed no valid ${root}: ${ajv.errorsText(validator.errors)}`,
      null,
    );
  }
  return parsed;
}

/**
 * Measure every selected budget once: `onebudgetspec check`. Resolves with the report
 * whatever its verdicts, since within, over and error are all in it, each result carrying
 * the `samples`, `measured_at` and `link` its command reported; rejects with the binary's own
 * message when the invocation, a setting or a budgets file is invalid (exit status 2).
 */
export async function check(options: CheckOptions = {}): Promise<CheckReport> {
  const args = [
    "check",
    "--json",
    ...saved(options.saveResults),
    ...settings(options),
    ...selection(options),
    ...files(options),
  ];
  return report(checkReport(), "check-report", await run(options.binary, args, options.cwd));
}

/** Why `value`, at `path`, would not reach the binary as written, or `undefined` when JSON
 * writes it exactly: only `null`, a boolean, a string, a finite number, and arrays and plain
 * objects of them do. `JSON.stringify` writes `NaN` as `null` and drops `undefined`, a
 * function or a symbol, which would turn a refusable figure into an accepted one. */
function notJson(value: unknown, path: string): string | undefined {
  if (value === null || typeof value === "string" || typeof value === "boolean") return;
  if (typeof value === "number") {
    return Number.isFinite(value) ? undefined : `its ${path} ${value} is not a finite number`;
  }
  if (Array.isArray(value)) {
    // A `toJSON` of the array's own or of a subclass writes something other than the items
    // checked here.
    if (Object.getPrototypeOf(value) !== Array.prototype || "toJSON" in value) {
      return `its ${path} is an array with its own serialization, which JSON cannot hold as given`;
    }
    for (let at = 0; at < value.length; at++) {
      if (!(at in value)) return `its ${path}[${at}] is missing`;
      const problem = notJson(value[at], `${path}[${at}]`);
      if (problem !== undefined) return problem;
    }
    return;
  }
  if (
    isObject(value) &&
    [Object.prototype, null].includes(Object.getPrototypeOf(value)) &&
    !("toJSON" in value)
  ) {
    for (const [name, member] of Object.entries(value)) {
      const problem = notJson(member, `${path}.${name}`);
      if (problem !== undefined) return problem;
    }
    return;
  }
  return `its ${path} is ${String(value)}, which JSON cannot hold as given`;
}

/** `item` as a plain-object copy of the figure it is, refusing one that JSON would not write
 * exactly: a class instance could carry an inherited `toJSON` that writes something other
 * than the members checked here, so only a plain object passes, and the copy is what is
 * written. */
function figure(index: number, item: unknown): Record<string, unknown> {
  if (!isObject(item) || ![Object.prototype, null].includes(Object.getPrototypeOf(item))) {
    throw new TypeError(`figures[${index}] must be a plain figure object, not ${String(item)}`);
  }
  const snapshot: Record<string, unknown> = {};
  for (const [name, member] of Object.entries(item)) {
    const problem = notJson(member, name);
    if (problem !== undefined) {
      throw new RangeError(`figures[${index}] (${JSON.stringify(item.id)}): ${problem}`);
    }
    // Defined rather than assigned, so an own `__proto__` member, as JSON.parse reads one,
    // stays a member for the binary to refuse instead of setting the copy's prototype.
    Object.defineProperty(snapshot, name, {
      value: member,
      enumerable: true,
      writable: true,
      configurable: true,
    });
  }
  return snapshot;
}

/**
 * Turn figures measured elsewhere into the check report: `onebudgetspec record`. No
 * budget's command runs; each figure is judged against the budget with its id as `check`
 * judges a measured value. Resolves with the report, one result per figure, in file order.
 * Throws a `TypeError` for a figure that is not a plain object, and a `RangeError` naming a
 * figure whose value or sample is not finite, running nothing; rejects with the binary's message, naming the figure, when one names no budget or
 * repeats one or holds a member of the wrong type or a link that is not http or https
 * (exit status 2), recording nothing.
 */
export async function record(options: RecordOptions): Promise<CheckReport> {
  const given = options.figures;
  const items = Array.isArray(given) ? given : isObject(given) ? given.figures : undefined;
  if (!Array.isArray(items)) {
    throw new TypeError(
      `figures must be a figures document or an array of figures, not ${JSON.stringify(given)}`,
    );
  }
  const document = { figures: Array.from(items, (item, index) => figure(index, item)) };
  const args = [
    "record",
    "--json",
    "--figures",
    "-",
    ...saved(options.saveResults),
    ...settings(options),
    ...files(options),
  ];
  return report(
    checkReport(),
    "check-report",
    await run(options.binary, args, options.cwd, JSON.stringify(document)),
  );
}

/**
 * Every setting in force, and where it came from: `onebudgetspec config show`. Resolves
 * with each setting's value, its layer (`flag`, `environment`, `project`, `user` or
 * `default`) and the flag's path, variable or file's name that stated it; rejects with the
 * binary's message naming the key and its layer when a setting is unknown, of the wrong type
 * or out of range (exit status 2). With `unit`, `analysis` is the one that repository's
 * history is judged by, and a history that cannot be read rejects (exit status 3).
 */
export async function configShow(options: ConfigShowOptions = {}): Promise<ConfigShow> {
  const unit = optionalString("unit", options.unit);
  const args = [
    "config",
    "show",
    "--json",
    ...settings(options),
    ...(unit === undefined ? [] : [`--unit=${unit}`]),
  ];
  return report(
    configShowReport(),
    "config-show",
    await run(options.binary, args, options.cwd, undefined, ANSWERED),
  );
}

/**
 * Check the selection once per subject: `onebudgetspec check --subjects -`. Each subject's
 * budgets files are read from its `directory` and its commands run there, with its `env`
 * added to the inherited environment. Resolves with each checked subject's report, with its
 * `id` and `context`, and every subject that could not be checked under `unanswered`, with
 * its reason; rejects with the binary's own message when the document or the invocation is
 * invalid (exit status 2).
 */
export async function checkSubjects(options: CheckSubjectsOptions): Promise<SubjectsReport> {
  const { subjects, recursive, overOnly } = options;
  if (!isObject(subjects)) {
    throw new TypeError(`subjects must be a subjects document, not ${JSON.stringify(subjects)}`);
  }
  for (const [name, value] of [
    ["recursive", recursive],
    ["overOnly", overOnly],
  ] as const) {
    if (value !== undefined && typeof value !== "boolean") {
      throw new TypeError(`${name} must be true or false, not ${JSON.stringify(value)}`);
    }
  }
  const args = [
    "check",
    "--json",
    "--subjects",
    "-",
    ...settings(options),
    ...(overOnly ? ["--over-only"] : []),
    ...(recursive ? ["--recursive"] : []),
    ...selection(options),
  ];
  return report(
    subjectsReport(),
    "subjects-report",
    await run(options.binary, args, options.cwd, JSON.stringify(subjects)),
  );
}

/**
 * Check the files' shape and id uniqueness, running no command: `onebudgetspec validate`.
 * Resolves with every budget the valid files register, as `list` reports them.
 */
export async function validate(options: ValidateOptions = {}): Promise<ListReport> {
  const args = ["validate", "--json", ...settings(options), ...files(options)];
  return report(listReport(), "list-report", await run(options.binary, args, options.cwd));
}

/** Report the selected budgets, running no command: `onebudgetspec list`. */
export async function listBudgets(options: ListOptions = {}): Promise<ListReport> {
  const args = ["list", "--json", ...settings(options), ...selection(options), ...files(options)];
  return report(listReport(), "list-report", await run(options.binary, args, options.cwd));
}

/** The JSON Schema bundle the binary prints: `onebudgetspec schema`. */
export async function schema(options: SchemaOptions = {}): Promise<Record<string, unknown>> {
  const stdout = await run(options.binary, ["schema", ...settings(options)], undefined);
  let bundle: unknown;
  try {
    bundle = JSON.parse(stdout);
  } catch (error) {
    throw new OnebudgetspecError(`onebudgetspec: the schema is not JSON: ${error}`, null);
  }
  if (!isObject(bundle)) {
    throw new OnebudgetspecError("onebudgetspec: the schema is not a JSON object", null);
  }
  const { version, roots } = bundle;
  if (
    typeof version !== "number" ||
    !Number.isInteger(version) ||
    !isObject(roots) ||
    !BUNDLE_ROOTS.every((root) => isObject(roots[root]))
  ) {
    throw new OnebudgetspecError(
      "onebudgetspec: the binary's output is not a schema bundle: it needs an integer " +
        `\`version\` and the \`roots\` ${JSON.stringify(BUNDLE_ROOTS)}, each an object; point ` +
        `${BINARY_ENV} at an onebudgetspec binary, or reinstall ${CLI_PACKAGE}`,
      null,
    );
  }
  return bundle;
}

/** Saved-input reproduction; no measuring commands run. */
export type CompareOptions = SettingsOptions & {
  input: string;
  binary?: string | undefined;
  cwd?: string | undefined;
  reporter?: string | undefined;
  destination?: string | undefined;
  key?: string | undefined;
};

/** Compare saved ordinary results; delivery errors remain report diagnostics. */
export async function compare(options: CompareOptions): Promise<ComparisonReport> {
  const args = ["report", "--input", requiredInput(options.input), "--json", ...settings(options)];
  if (options.reporter !== undefined) {
    args.push(
      "--reporter",
      optionalString("reporter", options.reporter) ?? "",
      "--destination",
      optionalString("destination", options.destination) ?? "",
      "--key",
      optionalString("key", options.key) ?? "",
    );
  }
  return report(
    ajv.compile<ComparisonReport>(reportSchemas["comparison-report"]),
    "comparison-report",
    await run(options.binary, args, options.cwd),
  );
}

/** Render saved observations through the installed report command, without measuring. */
export async function renderMarkdown(
  options: Pick<CompareOptions, "input" | "binary" | "cwd" | "config" | "set">,
): Promise<string> {
  return run(
    options.binary,
    [
      "report",
      "--input",
      requiredInput(options.input),
      "--output",
      "markdown",
      ...settings(options),
    ],
    options.cwd,
  );
}

function requiredInput(value: string): string {
  const input = optionalString("input", value);
  if (input === undefined) throw new TypeError("input must be a saved ComparisonInput path");
  return input;
}

/** A budget's state in a history: `worse`, `fixed`, `accepted`, `better`, `normal`,
 * `learning` or `unmeasured`. */
export type HistoryState = BudgetRow["state"];
// Keyed by every generated state, so a state the schema adds fails the type check until
// it is accepted here too.
const HISTORY_STATE_KEYS: Record<HistoryState, true> = {
  worse: true,
  fixed: true,
  accepted: true,
  better: true,
  normal: true,
  learning: true,
  unmeasured: true,
};
const HISTORY_STATES = Object.keys(HISTORY_STATE_KEYS) as HistoryState[];
/** Each order of rows the binary's `--sort` takes; `history.test.ts` holds it to `--help`. */
export const HISTORY_SORTS = ["change", "name"] as const;
/** The order of rows: by the change in standard deviations, largest first, or by name. */
export type HistorySort = (typeof HISTORY_SORTS)[number];
/** A time a history window starts or ends at: a `Date`, or an RFC 3339 date-time with an
 * offset, as `2026-12-01T09:00:00Z`, or a date, as `2026-12-01`, read as its midnight UTC. */
export type HistoryTime = Date | string;

/** Where to run the binary, the settings given, and whether to look for newer results. */
export type HistoryOptions = SettingsOptions & {
  /** The directory the project file is found from; the current one when omitted. */
  cwd?: string | undefined;
  /** The binary to run; see {@link resolveBinary}. */
  binary?: string | undefined;
  /** Look for newer results before answering, as `--refresh`; otherwise the cache answers. */
  refresh?: boolean | undefined;
};
/** The window a history call answers for. */
export type HistoryWindowOptions = {
  /** Its start; 7 days before its end when omitted. */
  since?: HistoryTime | undefined;
  /** Its end; now when omitted. */
  until?: HistoryTime | undefined;
};
/** Which budgets a history call keeps; every filter applies. */
export type HistoryFilterOptions = {
  /** Keep budgets whose budgets file is this file or under this folder. */
  path?: string | undefined;
  /** Keep budgets carrying at least one of these labels. */
  labels?: readonly string[] | undefined;
  /** Keep budgets whose id, budgets file or description contains this, ignoring case. */
  search?: string | undefined;
};
/** Which rows a page holds, and in what order. */
export type HistoryPageOptions = {
  /** Keep only rows in these states; the totals still count every state. */
  states?: readonly HistoryState[] | undefined;
  /** The order of rows; `change` when omitted. */
  sort?: HistorySort | undefined;
  /** The rows a page holds; 50 when omitted. */
  limit?: number | undefined;
  /** Where the page starts: the `next_cursor` of the page before. */
  cursor?: string | undefined;
};
export type HistoryListOptions = HistoryOptions &
  HistoryWindowOptions &
  HistoryFilterOptions &
  HistoryPageOptions & {
    /** Only these repositories; the configured ones, else the checkout's, when omitted. */
    units?: readonly string[] | undefined;
  };
export type HistoryTreeOptions = HistoryOptions &
  HistoryWindowOptions &
  HistoryFilterOptions & {
    /** The repository. */
    unit: string;
  };
export type HistoryBudgetOptions = HistoryOptions &
  HistoryWindowOptions & {
    /** The repository. */
    unit: string;
    /** Its budgets file, where the id is in several. */
    file?: string | undefined;
  };
export type HistoryShiftsOptions = HistoryOptions &
  HistoryWindowOptions & {
    /** Only these repositories. */
    units?: readonly string[] | undefined;
  };
export type HistoryChangeOptions = HistoryOptions &
  HistoryPageOptions & {
    /** The repository. */
    unit: string;
    /** Its head commit, whose newest result is judged. */
    head?: string | undefined;
    /** The base commit it landed as, to follow it after landing. */
    commit?: string | undefined;
    /** Keep rows whose id, budgets file or description contains this, ignoring case. */
    search?: string | undefined;
  };
export type HistoryRefreshOptions = SettingsOptions & {
  /** The directory the project file is found from; the current one when omitted. */
  cwd?: string | undefined;
  /** The binary to run; see {@link resolveBinary}. */
  binary?: string | undefined;
  /** Refresh only these repositories; every configured one when omitted. */
  units?: readonly string[] | undefined;
};
/** The base push whose rolling entry is written. */
export type HistoryRollOptions = SettingsOptions & {
  /** The push's checkout, whose commits the provider lists; the current one when omitted. */
  cwd?: string | undefined;
  /** The binary to run; see {@link resolveBinary}. */
  binary?: string | undefined;
  /** The repository. */
  unit: string;
  /** The push's own saved run, a `budget-run.json`. */
  run: string;
  /** The directory written. */
  out: string;
  /** Saved runs the push measured for base commits that had none, oldest first. */
  filled?: readonly string[] | undefined;
};
/** A change an export holds: its repository and reference, and its head commit when named. */
export type HistoryExportChange = readonly [string, string] | readonly [string, string, string];
export type HistoryExportOptions = HistoryOptions & {
  /** The directory written. */
  out: string;
  /** Only these repositories. */
  units?: readonly string[] | undefined;
  /** The changes to hold, each written as `changes/<key>.json`. */
  changes?: readonly HistoryExportChange[] | undefined;
};

function flag(name: string, flagName: string, value: string | undefined): string[] {
  const given = optionalString(name, value);
  return given === undefined ? [] : [`--${flagName}=${given}`];
}

function repeated(name: string, flagName: string, values: readonly string[] | undefined) {
  return strings(name, values).map((value) => `--${flagName}=${value}`);
}

/** `time` as `--since` or `--until`, refusing what the binary would not read. */
function windowFlag(name: string, time: HistoryTime | undefined): string[] {
  if (time === undefined) return [];
  if (time instanceof Date) {
    if (Number.isNaN(time.getTime())) throw new RangeError(`${name} is an invalid Date`);
    return [`--${name}=${time.toISOString()}`];
  }
  const day = typeof time === "string" && /^\d{4}-\d{2}-\d{2}$/.test(time);
  if (typeof time !== "string" || dateTimeProblem(day ? `${time}T00:00:00Z` : time) !== undefined) {
    throw new RangeError(
      `${name} must be a Date, an RFC 3339 date-time with an offset such as ` +
        `2026-12-01T09:00:00Z, or a date such as 2026-12-01, not ${JSON.stringify(time)}`,
    );
  }
  return [`--${name}=${time}`];
}

function windowFlags(options: HistoryWindowOptions): string[] {
  return [...windowFlag("since", options.since), ...windowFlag("until", options.until)];
}

function refreshFlag(refresh: boolean | undefined): string[] {
  if (refresh !== undefined && typeof refresh !== "boolean") {
    throw new TypeError(`refresh must be true or false, not ${JSON.stringify(refresh)}`);
  }
  return refresh ? ["--refresh"] : [];
}

function filterFlags(options: HistoryFilterOptions): string[] {
  return [
    ...flag("path", "path", options.path),
    ...repeated("labels", "label", options.labels),
    ...flag("search", "search", options.search),
  ];
}

/** The largest `limit` the binary reads, a non-zero 32-bit unsigned integer;
 * `history.test.ts` holds it, and the smallest, 1, to what the binary refuses. */
export const HISTORY_LIMIT_MAX = 2 ** 32 - 1;

function pageFlags(options: HistoryPageOptions): string[] {
  const states = strings("states", options.states);
  const unknown = states.find((state) => !HISTORY_STATES.some((known) => known === state));
  if (unknown !== undefined) {
    throw new TypeError(
      `states must each be one of ${HISTORY_STATES.join(", ")}, not ${JSON.stringify(unknown)}`,
    );
  }
  const { sort, limit } = options;
  if (sort !== undefined && !HISTORY_SORTS.some((known) => known === sort)) {
    throw new TypeError(
      `sort must be one of ${HISTORY_SORTS.join(", ")}, not ${JSON.stringify(sort)}`,
    );
  }
  if (
    limit !== undefined &&
    !(Number.isInteger(limit) && limit >= 1 && limit <= HISTORY_LIMIT_MAX)
  ) {
    throw new RangeError(
      `limit must be an integer from 1 to ${HISTORY_LIMIT_MAX}, not ${JSON.stringify(limit)}`,
    );
  }
  return [
    ...states.map((state) => `--state=${state}`),
    ...(sort === undefined ? [] : [`--sort=${sort}`]),
    ...(limit === undefined ? [] : [`--limit=${limit}`]),
    ...flag("cursor", "cursor", options.cursor),
  ];
}

function requiredString(name: string, value: string): string {
  if (typeof value !== "string" || value === "") {
    throw new TypeError(`${name} must be a non-empty string, not ${JSON.stringify(value)}`);
  }
  return value;
}

/** Each change as `--change=UNIT:REF[:HEAD]`. Neither a repository nor a reference holds a
 * colon, so a part with one, or a blank part, could not be read back and is refused. */
function exportChanges(changes: readonly HistoryExportChange[] | undefined): string[] {
  if (changes === undefined) return [];
  if (!Array.isArray(changes)) {
    throw new TypeError(`changes must be an array, not ${JSON.stringify(changes)}`);
  }
  return Array.from(changes, (change: unknown, index) => {
    const parts = Array.isArray(change) ? Array.from(change) : [];
    if (
      (parts.length !== 2 && parts.length !== 3) ||
      !parts.every((part) => typeof part === "string" && part.trim() !== "" && !part.includes(":"))
    ) {
      throw new TypeError(
        `changes[${index}] must be [unit, reference] or [unit, reference, head], each a ` +
          `non-empty string without a colon, not ${JSON.stringify(change)}`,
      );
    }
    return `--change=${parts.join(":")}`;
  });
}

/** Ask the binary a history question and resolve its answer as `validator` accepts it; any
 * status but 0 rejects with the binary's message and status. An `operand`, a budget's id or
 * a change's reference, goes last, after `--`, so none can read as a flag. */
async function history<T>(
  validator: ValidateFunction<T>,
  root: string,
  args: string[],
  options: HistoryOptions,
  operand?: string,
): Promise<T> {
  const argv = [
    "history",
    ...args,
    "--json",
    ...refreshFlag(options.refresh),
    ...settings(options),
    ...(operand === undefined ? [] : ["--", operand]),
  ];
  return report(validator, root, await run(options.binary, argv, options.cwd, undefined, ANSWERED));
}

/**
 * Every budget's row across the repositories, ranked, a page at a time: `onebudgetspec
 * history list`. Resolves with the page's rows, the totals in each state, each repository's
 * own totals, and `next_cursor` when another page follows; rejects with the binary's message
 * and status when the question or a setting is invalid (2) or the history cannot be read (3).
 */
export async function historyList(options: HistoryListOptions = {}): Promise<HistoryList> {
  const args = [
    "list",
    ...repeated("units", "unit", options.units),
    ...filterFlags(options),
    ...pageFlags(options),
    ...windowFlags(options),
  ];
  return history(historyListReport(), "history-list", args, options);
}

/**
 * One level of a repository's folders and budgets files under `path`, each with its totals
 * in each state: `onebudgetspec history tree`. Rejects as {@link historyList} does.
 */
export async function historyTree(options: HistoryTreeOptions): Promise<HistoryTree> {
  const args = [
    "tree",
    `--unit=${requiredString("unit", options.unit)}`,
    ...filterFlags(options),
    ...windowFlags(options),
  ];
  return history(historyTreeReport(), "history-tree", args, options);
}

/**
 * One budget's story, by its `id`: its row, measurements, baseline steps, stretches,
 * regressions and limits: `onebudgetspec history budget`. Rejects as {@link historyList}
 * does, with status 2 for an id the repository's history does not hold.
 */
export async function historyBudget(
  id: string,
  options: HistoryBudgetOptions,
): Promise<HistoryBudget> {
  const args = [
    "budget",
    `--unit=${requiredString("unit", options.unit)}`,
    ...flag("file", "file", options.file),
    ...windowFlags(options),
  ];
  const operand = requiredString("id", id);
  return history(historyBudgetReport(), "history-budget", args, options, operand);
}

/**
 * Every substantial lasting shift and gradual move that began in the window, largest first:
 * `onebudgetspec history shifts`. Rejects as {@link historyList} does.
 */
export async function historyShifts(options: HistoryShiftsOptions = {}): Promise<HistoryShifts> {
  const args = ["shifts", ...repeated("units", "unit", options.units), ...windowFlags(options)];
  return history(historyShiftsReport(), "history-shifts", args, options);
}

/**
 * One change's result, by the `reference` it is known by (such as `pull/7`), judged against
 * its base, and followed after landing when `commit` names the base commit it landed as:
 * `onebudgetspec history change`. Its totals are the whole change's, whatever the page
 * holds. Rejects as {@link historyList} does.
 */
export async function historyChange(
  reference: string,
  options: HistoryChangeOptions,
): Promise<HistoryChange> {
  const args = [
    "change",
    `--unit=${requiredString("unit", options.unit)}`,
    ...flag("head", "head", options.head),
    ...flag("commit", "commit", options.commit),
    ...flag("search", "search", options.search),
    ...pageFlags(options),
  ];
  const operand = requiredString("reference", reference);
  return history(historyChangeReport(), "history-change", args, options, operand);
}

/**
 * Look for newer results of each repository and store them in the cache: `onebudgetspec
 * history refresh`. Resolves with the text it printed, one line per repository: the runs
 * held, the requests made, and the changes found and still waiting. Rejects as
 * {@link historyList} does.
 */
export async function historyRefresh(options: HistoryRefreshOptions = {}): Promise<string> {
  const args = [
    "history",
    "refresh",
    ...repeated("units", "unit", options.units),
    ...settings(options),
  ];
  return run(options.binary, args, options.cwd, undefined, ANSWERED);
}

/**
 * Write a base push's rolling entry into `out`: `budget-run.json`, `history-update.json` and,
 * once `checkpoints.every` base commits follow the newest checkpoint, a new one,
 * `budget-history.json`: `onebudgetspec history roll`. The push's CI job saves them as one
 * entry of the artifact `budget-history-rolling`. Resolves with the update it wrote. Rejects
 * as {@link historyList} does, with status 2 for a run that does not read.
 */
export async function historyRoll(options: HistoryRollOptions): Promise<HistoryUpdate> {
  const args = [
    "roll",
    `--unit=${requiredString("unit", options.unit)}`,
    `--run=${requiredString("run", options.run)}`,
    ...repeated("filled", "filled", options.filled),
    `--out=${requiredString("out", options.out)}`,
  ];
  return history(historyUpdateReport(), "history-update", args, options);
}

/**
 * Write the history as static files under `out`: `index.json`, `budgets/<key>.json`,
 * `shifts.json`, and `changes/<key>.json` for each of `changes`: `onebudgetspec history
 * export`. Resolves with the index it wrote. Rejects as {@link historyList} does.
 */
export async function historyExport(options: HistoryExportOptions): Promise<HistoryIndex> {
  const args = [
    "export",
    `--out=${requiredString("out", options.out)}`,
    ...repeated("units", "unit", options.units),
    ...exportChanges(options.changes),
  ];
  return history(historyIndexReport(), "history-index", args, options);
}
