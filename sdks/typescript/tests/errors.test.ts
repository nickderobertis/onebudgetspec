// How a call that gets no report rejects, and what it refuses before anything runs.
import { afterAll, expect, spyOn, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { delimiter, dirname, join } from "node:path";
import { pathToFileURL } from "node:url";
import {
  check,
  historyBudget,
  listBudgets,
  OnebudgetspecError,
  record,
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

/** Have the next `Bun.spawn` start the real process and hand it to `then` before its caller. */
function spawning(then: (child: Bun.Subprocess) => void) {
  const start = Bun.spawn;
  return spyOn(Bun, "spawn").mockImplementationOnce(((...given: Parameters<typeof Bun.spawn>) => {
    const child = start(...given);
    then(child);
    return child;
    // The overloads of `Bun.spawn` have no one signature an implementation can state.
  }) as typeof Bun.spawn);
}

// On macOS under `bun test`, Bun can run its event loop before a spawn returns, so a child that
// exits at once has ended before its caller sees it (oven-sh/bun#45483). Waiting on a promise
// matcher inside the spawn runs the loop there on every platform.
test("a binary that exits before its spawn returns still rejects with its message", async () => {
  const dir = scratch();
  writeFileSync(join(dir, "budgets.yaml"), "schema_version: 1\nbudgets: nope\n");
  const cli = runCli(["validate"], dir);
  const endedInside: (number | null)[] = [];
  const spawned = spawning((child) => {
    void expect(child.exited.then(() => Bun.sleep(50))).resolves.toBeUndefined();
    endedInside.push(child.exitCode);
  });
  try {
    const refused = await rejection(
      validate({ cwd: dir, binary: builtBinary() }),
      OnebudgetspecError,
    );
    expect([refused.exitCode, refused.message]).toEqual([2, cli.stderr.trim()]);
    expect(endedInside).toEqual([2]);
  } finally {
    spawned.mockRestore();
  }
});

/** Source that keeps its process running while `dir` is there, so that one a failed test leaves
 * ends once {@link cleanScratch} has run. */
function runningWhile(dir: string): string {
  return `setInterval(() => require("node:fs").existsSync(${JSON.stringify(dir)}) || process.exit(), 1000);\n`;
}

/** Stand-in source that never exits and starts a child that never does, as the launcher runs
 * the binary, then writes both process ids to `pids`. */
function neverExiting(pids: string): string {
  const forever = runningWhile(dirname(pids));
  return (
    'const { spawn } = require("node:child_process");\n' +
    'const { renameSync, writeFileSync } = require("node:fs");\n' +
    `const child = spawn("node", ["-e", ${JSON.stringify(forever)}], { stdio: "inherit" });\n` +
    `writeFileSync(${JSON.stringify(`${pids}.part`)}, JSON.stringify([process.pid, child.pid]));\n` +
    `renameSync(${JSON.stringify(`${pids}.part`)}, ${JSON.stringify(pids)});\n` +
    forever
  );
}

function running(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

/** Those of `pids` still running once an orphan's new parent has had time to reap it. */
async function leftRunning(pids: number[]): Promise<number[]> {
  for (let tries = 0; tries < 100 && pids.some(running); tries += 1) await Bun.sleep(20);
  return pids.filter(running);
}

/** Wait for `met`, failing before the runner's own limit: Bun cannot time out a test that never
 * yields, and one that stalls would stall every test after it. */
async function until(met: () => boolean): Promise<void> {
  const deadline = performance.now() + 4000;
  while (!met()) {
    if (performance.now() > deadline) throw new Error(`gave up waiting until ${met}`);
    await Bun.sleep(5);
  }
}

/** Hold every `setTimeout` until `advance` takes this clock to it. Not Bun's fake timers: taken
 * past the host's uptime, as a new CI runner's is by minutes, they leave Bun 1.3.14 reporting no
 * child's exit for the rest of the process. */
function heldClock() {
  let now = 0;
  const held = new Map<object, { at: number; ring: () => void }>();
  const set = spyOn(globalThis, "setTimeout").mockImplementation(((ring: () => void, ms = 0) => {
    const timer = {};
    held.set(timer, { at: now + ms, ring });
    return timer;
    // The SDK only hands the timer back to `clearTimeout`, so it needs none of a real one's methods.
  }) as unknown as typeof setTimeout);
  const clear = spyOn(globalThis, "clearTimeout").mockImplementation(((timer: object) => {
    held.delete(timer);
    // `clearTimeout` also takes ids, which the timers above never are.
  }) as typeof clearTimeout);
  return {
    advance(ms: number) {
      now += ms;
      for (const [timer, { at, ring }] of held) if (at <= now && held.delete(timer)) ring();
    },
    restore() {
      set.mockRestore();
      clear.mockRestore();
    },
  };
}

const recordNothing = (options: { cwd: string; binary: string }) =>
  record({ ...options, figures: [] });

const MINUTES_10 = 10 * 60 * 1000;
const HOURS_24 = 24 * 60 * 60 * 1000;

// The last row starts the binary as the SDK does under Node, which this runtime runs too.
test.each([
  ["validate", validate, MINUTES_10, "10 minutes", process.versions.bun],
  ["check", check, HOURS_24, "24 hours", process.versions.bun],
  ["schema", schema, MINUTES_10, "10 minutes", process.versions.bun],
  ["record", recordNothing, MINUTES_10, "10 minutes", process.versions.bun],
  ["list", listBudgets, MINUTES_10, "10 minutes", undefined],
] as const)(
  "a binary that never exits is ended and %s rejects naming it",
  async (verb, call, limit, said, bun) => {
    const dir = scratch();
    const pids = join(dir, "pids");
    const binary = standIn(dir, neverExiting(pids));
    const versions = Object.getOwnPropertyDescriptor(process, "versions") ?? {};
    let started: number[] = [];
    const clock = heldClock();
    try {
      Object.defineProperty(process, "versions", {
        ...versions,
        value: { ...process.versions, bun },
      });
      const refusal = rejection(call({ cwd: dir, binary }), OnebudgetspecError);
      Object.defineProperty(process, "versions", versions);
      await until(() => existsSync(pids));
      started = JSON.parse(readFileSync(pids, "utf8"));
      clock.advance(limit - 1);
      expect(started.filter(running)).toEqual(started);
      clock.advance(1);
      const refused = await refusal;
      expect(running(started[0] ?? 0)).toBe(false);
      expect(refused.exitCode).toBeNull();
      expect(refused.message).toContain(`${binary} ${verb}`);
      expect(refused.message).toContain(`did not finish within ${said}`);
    } finally {
      Object.defineProperty(process, "versions", versions);
      clock.restore();
    }
    expect(await leftRunning(started)).toEqual([]);
  },
);

const GRACE = 5000;

/** How `validate` refuses a binary that never exits. The host is changed only once the binary
 * runs, since starting it needs that host whole. Once `stalled`, each grace the SDK gives what
 * it waits for passes. */
async function overdue(
  prepare: (started: number[]) => void,
  stalled: (started: number[]) => boolean,
) {
  const dir = scratch();
  const pids = join(dir, "pids");
  const binary = standIn(dir, neverExiting(pids));
  const clock = heldClock();
  try {
    let settled = false;
    const refusal = rejection(validate({ cwd: dir, binary }), OnebudgetspecError).finally(() => {
      settled = true;
    });
    await until(() => existsSync(pids));
    const started: number[] = JSON.parse(readFileSync(pids, "utf8"));
    prepare(started);
    clock.advance(MINUTES_10);
    await until(() => {
      if (stalled(started)) clock.advance(GRACE);
      return settled;
    });
    return { binary, started, refused: await refusal };
  } finally {
    clock.restore();
  }
}

test("a binary whose exit is never reported is still ended, and the call rejects", async () => {
  const spawned = spawning((child) => {
    Object.defineProperty(child, "exited", { value: new Promise(() => {}) });
  });
  try {
    const { binary, started, refused } = await overdue(
      () => {},
      (started) => !started.some(running),
    );
    expect(refused.message).toContain(`${binary} validate --json`);
    expect(await leftRunning(started)).toEqual([]);
  } finally {
    spawned.mockRestore();
  }
});

// Windows ends a process tree with taskkill, so no `ps` is asked there and nothing is left.
test.each([
  // The id is above the highest either system gives, so it is never a running process.
  [
    "lists a process that has already exited",
    (root: number, child: number) => `echo "${2 ** 31 - 1} ${root}"\necho "${child} ${root}"`,
    false,
  ],
  ["cannot list processes", () => "exit 1", !WINDOWS],
  ["never answers", () => 'echo $$ > "$0.part"\nmv "$0.part" "$0.pid"\nexec sleep 1000', !WINDOWS],
] as const)("where ps %s, the binary is still ended", async (_, listing, orphans) => {
  const bin = scratch();
  const path = process.env.PATH;
  const asked = join(bin, "ps.pid");
  const { binary, started, refused } = await overdue(
    ([root = 0, child = 0]) => {
      writeFileSync(join(bin, "ps"), `#!/bin/sh\n${listing(root, child)}\n`, { mode: 0o755 });
      process.env.PATH = `${bin}${delimiter}${path}`;
    },
    () => existsSync(asked),
  ).finally(() => {
    process.env.PATH = path;
  });
  const [ended = 0, orphan = 0] = started;
  expect(refused.message).toContain(`${binary} validate --json`);
  expect(await leftRunning([ended])).toEqual([]);
  // One that nothing listed is this test's to end; its being there shows `ps` was asked.
  if (orphans) expect(process.kill(orphan, "SIGKILL")).toBe(true);
  expect(await leftRunning(started)).toEqual([]);
  if (existsSync(asked)) {
    expect(await leftRunning([Number(readFileSync(asked, "utf8"))])).toEqual([]);
  }
});

/** Have the SDK end processes as it does on Windows, each `taskkill` it starts running
 * `program` instead: Windows can find its own before one on `PATH`. The commands asked for
 * are added to `asked`. */
function endingWith(program: string, asked: string[][]) {
  const platform = Object.getOwnPropertyDescriptor(process, "platform") ?? {};
  const start = Bun.spawn;
  const spawned = spyOn(Bun, "spawn").mockImplementation(((
    command: string[],
    options: Parameters<typeof Bun.spawn>[1],
  ) => {
    if (command[0] !== "taskkill") return start(command, options);
    asked.push(command);
    return start([program, ...command.slice(1)], options);
    // The overloads of `Bun.spawn` have no one signature an implementation can state.
  }) as typeof Bun.spawn);
  Object.defineProperty(process, "platform", { ...platform, value: "win32" });
  return () => {
    Object.defineProperty(process, "platform", platform);
    spawned.mockRestore();
  };
}

test.each([
  ["is absent", undefined],
  ["fails", () => "process.exit(1);\n"],
  [
    "never answers",
    (dir: string) =>
      'const { renameSync, writeFileSync } = require("node:fs");\n' +
      'const pid = require("node:path").join(__dirname, "pid");\n' +
      'writeFileSync(pid + ".part", String(process.pid));\n' +
      'renameSync(pid + ".part", pid);\n' +
      runningWhile(dir),
  ],
] as const)("where taskkill %s, the binary is still ended", async (_, source) => {
  const dir = scratch();
  const program = source === undefined ? join(dir, "absent") : standIn(dir, source(dir));
  const stalled = join(dir, "pid");
  const asked: string[][] = [];
  const restore = endingWith(program, asked);
  const { binary, started, refused } = await overdue(
    () => {},
    () => existsSync(stalled),
  ).finally(restore);
  const [ended = 0, orphan = 0] = started;
  expect(asked).toEqual([["taskkill", "/T", "/F", "/PID", String(ended)]]);
  expect(refused.exitCode).toBeNull();
  expect(refused.message).toContain(`${binary} validate --json`);
  expect(await leftRunning([ended])).toEqual([]);
  try {
    process.kill(orphan, "SIGKILL");
  } catch {
    // Windows can end it with its parent; elsewhere it is this test's to end.
  }
  expect(await leftRunning(started)).toEqual([]);
  if (existsSync(stalled)) {
    expect(await leftRunning([Number(readFileSync(stalled, "utf8"))])).toEqual([]);
  }
});

/** The SDK bundled for Node, by a process of its own: Bun 1.3.14 fails a second `Bun.build` in one
 * process, and a call after it can lose its output. */
function sdkForNode(dir: string): string {
  const source = join(ROOT, "sdks", "typescript", "src", "index.ts");
  const outfile = join(dir, "sdk.mjs");
  const built = spawnSync(
    process.execPath,
    ["build", source, "--target=node", "--outfile", outfile],
    { cwd: dir, encoding: "utf8", timeout: 4000 },
  );
  expect([built.status, built.stderr]).toEqual([0, ""]);
  return pathToFileURL(outfile).href;
}

/** Run the module `body` under Node, where `refusal(binary)` is how `validate` refuses. Node
 * ends only once nothing the SDK opened holds it, or at the timeout. */
function underNode(dir: string, body: string) {
  writeFileSync(
    join(dir, "drive.mjs"),
    `import { existsSync } from "node:fs";
import { mock } from "node:test";
import { validate } from ${JSON.stringify(sdkForNode(dir))};
const refusal = (binary) => validate({ binary }).then(
  () => "a resolved call",
  (error) => ({ exitCode: error.exitCode, message: error.message }),
);
${body}`,
  );
  return spawnSync("node", ["drive.mjs"], { cwd: dir, encoding: "utf8", timeout: 4000 });
}

/** Script for {@link underNode} that takes a call of `binary` past its limit, as `overdue`,
 * running `before` once the binary runs. */
function takenPastLimit(binary: string, before = ""): string {
  return `mock.timers.enable({ apis: ["setTimeout"] });
const overdue = refusal(${JSON.stringify(binary)});
while (!existsSync("pids")) await new Promise(setImmediate);
${before}
mock.timers.tick(${MINUTES_10});
`;
}

test("under Node, a refusal keeps its message and a binary that never exits is ended", async () => {
  const dir = scratch();
  writeFileSync(join(dir, "budgets.yaml"), "schema_version: 1\nbudgets: nope\n");
  const pids = join(dir, "pids");
  const binary = standIn(dir, neverExiting(pids));
  const ran = underNode(
    dir,
    `const invalid = await refusal(${JSON.stringify(builtBinary())});
const absent = await refusal("./absent");
${takenPastLimit(binary)}console.log(JSON.stringify([invalid, absent, await overdue]));
`,
  );
  expect(ran.status).toBe(0);
  const [invalid, absent, overdue] = JSON.parse(ran.stdout);
  expect(invalid).toEqual({ exitCode: 2, message: runCli(["validate"], dir).stderr.trim() });
  expect(absent.message).toContain("cannot run ./absent");
  expect(overdue.exitCode).toBeNull();
  expect(overdue.message).toContain(`${binary} validate --json`);
  expect(await leftRunning(JSON.parse(readFileSync(pids, "utf8")))).toEqual([]);
});

// Windows ends a process tree with taskkill, so no descendant is left holding the output there.
test.skipIf(WINDOWS)("under Node, with no ps, a descendant keeps no caller running", async () => {
  const dir = scratch();
  const pids = join(dir, "pids");
  const binary = standIn(dir, neverExiting(pids));
  const past = takenPastLimit(binary, 'process.env.PATH = "absent";');
  const ran = underNode(dir, `${past}console.log(JSON.stringify(await overdue));`);
  const [ended = 0, orphan = 0]: number[] = JSON.parse(readFileSync(pids, "utf8"));
  // It still held the output when Node ended, and is this test's to end.
  expect(process.kill(orphan, "SIGKILL")).toBe(true);
  expect(ran.status).toBe(0);
  expect(JSON.parse(ran.stdout).message).toContain(`${binary} validate --json`);
  expect(await leftRunning([ended])).toEqual([]);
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
