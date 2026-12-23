// `report` writes a `reported` budget's result, and `onebudgetspec check` reads it.
import { afterAll, afterEach, beforeEach, expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { check, report } from "../src/index.ts";
import { builtBinary, cleanScratch, ROOT, scratch } from "./helpers.ts";

const RESULT_ENV = "ONEBUDGETSPEC_RESULT";
let caller: string | undefined;

beforeEach(() => {
  caller = process.env[RESULT_ENV];
});
afterEach(() => {
  if (caller === undefined) delete process.env[RESULT_ENV];
  else process.env[RESULT_ENV] = caller;
});
afterAll(cleanScratch);

test("with the variable set, the file is replaced by the value and detail", () => {
  const result = join(scratch(), "result.json");
  writeFileSync(result, "what an earlier write left behind");
  process.env[RESULT_ENV] = result;
  expect(report(2.5, "two and a half")).toBe(true);
  expect(JSON.parse(readFileSync(result, "utf8"))).toEqual({
    value: 2.5,
    detail: "two and a half",
  });
  expect(report(3)).toBe(true);
  expect(JSON.parse(readFileSync(result, "utf8"))).toEqual({ value: 3 });
});

test("outside a check nothing is written and report returns false", () => {
  const dir = scratch();
  const cwd = process.cwd();
  process.chdir(dir);
  try {
    delete process.env[RESULT_ENV];
    expect(report(7, "detail")).toBe(false);
    process.env[RESULT_ENV] = "";
    expect(report(7, "detail")).toBe(false);
  } finally {
    process.chdir(cwd);
  }
  expect(readdirSync(dir)).toEqual([]);
});

test("a non-finite value is refused without writing", () => {
  const result = join(scratch(), "result.json");
  writeFileSync(result, "untouched");
  process.env[RESULT_ENV] = result;
  for (const value of [Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY]) {
    expect(() => report(value)).toThrow(RangeError);
    expect(() => report(value)).toThrow("finite");
    expect(readFileSync(result, "utf8")).toBe("untouched");
  }
});

test("a value or detail of the wrong type is refused without writing", () => {
  const result = join(scratch(), "result.json");
  writeFileSync(result, "untouched");
  process.env[RESULT_ENV] = result;
  // What a JavaScript caller, unchecked by the compiler, can pass.
  const loose = report as (value: unknown, detail?: unknown) => boolean;
  for (const [value, detail] of [
    ["3", undefined],
    [true, undefined],
    [null, undefined],
    [3, 7],
    [3, null],
  ]) {
    expect(() => loose(value, detail)).toThrow(TypeError);
    expect(readFileSync(result, "utf8")).toBe("untouched");
  }
});

test("a failed write throws", () => {
  const result = join(scratch(), "no-such-directory", "result.json");
  process.env[RESULT_ENV] = result;
  expect(() => report(1)).toThrow();
  expect(existsSync(result)).toBe(false);
});

test("under the binary, what report wrote is the result's actual and detail", async () => {
  const dir = scratch();
  const sdk = JSON.stringify(join(ROOT, "sdks", "typescript", "src", "index.ts"));
  writeFileSync(
    join(dir, "measure.ts"),
    `import { report } from ${sdk};\nconst [value, detail] = process.argv.slice(2);\nreport(Number(value), detail);\n`,
  );
  const runner = JSON.stringify(process.execPath);
  const budget = (id: string, args: string) =>
    `  - id: ${id}\n    measure: reported\n    command: [${runner}, measure.ts, ${args}]\n` +
    "    unit: ms\n    direction: max\n    threshold: 1500\n";
  writeFileSync(
    join(dir, "budgets.yaml"),
    `schema_version: 1\nbudgets:\n${budget("p95", "'1395.5', p95 of 200 requests")}${budget("bare", "'1600'")}`,
  );
  const checked = await check({ cwd: dir, binary: builtBinary() });
  const byId = Object.fromEntries(checked.results.map((result) => [result.id, result]));
  expect(byId.p95).toMatchObject({
    actual: 1395.5,
    detail: "p95 of 200 requests",
    verdict: "within",
  });
  expect(byId.bare).toMatchObject({ actual: 1600, detail: null, verdict: "over" });
});

// A measurement imports the SDK for `report` alone, and the check keeps what it prints to
// stderr as its output. Compiling the SDK's report validators on import printed ajv's
// warnings there, and cost every such measurement half a second before it measured.
test("a measurement importing the SDK for report alone prints nothing and writes its result", () => {
  const dir = scratch();
  const sdk = JSON.stringify(join(ROOT, "sdks", "typescript", "src", "index.ts"));
  writeFileSync(join(dir, "measure.ts"), `import { report } from ${sdk};\nreport(7, "alone");\n`);
  const result = join(dir, "result.json");
  const ran = spawnSync(process.execPath, ["measure.ts"], {
    cwd: dir,
    env: { ...process.env, [RESULT_ENV]: result },
    encoding: "utf8",
  });
  expect(ran.status).toBe(0);
  expect(ran.stderr).toBe("");
  expect(ran.stdout).toBe("");
  expect(readFileSync(result, "utf8")).toBe('{"value":7,"detail":"alone"}');
});

/** The samples a measurement took: mean and median 12, all within a max limit of 15. */
const SAMPLES = [14, 10, 12, 13, 11];

function measuring(dir: string, source: string): void {
  const sdk = JSON.stringify(join(ROOT, "sdks", "typescript", "src", "index.ts"));
  writeFileSync(join(dir, "measure.ts"), `import { report } from ${sdk};\n${source}\n`);
  const runner = JSON.stringify(process.execPath);
  writeFileSync(
    join(dir, "budgets.yaml"),
    "schema_version: 1\nbudgets:\n  - id: p95\n    measure: reported\n" +
      `    command: [${runner}, measure.ts]\n    unit: ms\n    direction: max\n    threshold: 15\n`,
  );
}

test("samples, a measured time and a link reach the saved report with the value judged", async () => {
  const dir = scratch();
  measuring(
    dir,
    `report(16, "p95 of 5 runs", { samples: ${JSON.stringify(SAMPLES)}, ` +
      `measuredAt: "2026-03-04T05:06:07.250Z", ` +
      `link: { url: "https://dashboards.example.test/p95", label: "Dashboard" } });`,
  );
  const checked = await check({ cwd: dir, saveResults: "out/check.json", binary: builtBinary() });
  const saved = JSON.parse(readFileSync(join(dir, "out", "check.json"), "utf8"));
  expect(saved).toEqual(checked);
  expect(SAMPLES.reduce((sum, sample) => sum + sample) / SAMPLES.length).toBe(12);
  expect(checked.results[0]).toMatchObject({
    actual: 16,
    verdict: "over",
    headroom: -1,
    samples: SAMPLES,
    measured_at: "2026-03-04T05:06:07.250Z",
    link: { url: "https://dashboards.example.test/p95", label: "Dashboard" },
    detail: "p95 of 5 runs",
  });
});

test("today's call writes the result and saved report earlier releases wrote", async () => {
  const result = join(scratch(), "result.json");
  process.env[RESULT_ENV] = result;
  expect(report(3, "d", { samples: [] })).toBe(true);
  expect(readFileSync(result, "utf8")).toBe('{"value":3,"detail":"d"}');
  delete process.env[RESULT_ENV];
  const dir = scratch();
  measuring(dir, 'report(12.5, "today");');
  await check({ cwd: dir, saveResults: "check.json", binary: builtBinary() });
  const [saved] = JSON.parse(readFileSync(join(dir, "check.json"), "utf8")).results;
  for (const key of ["samples", "measured_at", "link"]) expect(saved).not.toHaveProperty(key);
});

test("an invalid extra is refused by name without writing", () => {
  const result = join(scratch(), "result.json");
  writeFileSync(result, "untouched");
  process.env[RESULT_ENV] = result;
  // What a JavaScript caller, unchecked by the compiler, can pass.
  const loose = report as (value: number, detail?: string, options?: unknown) => boolean;
  const refused: [unknown, ErrorConstructor, RegExp][] = [
    [{ link: { url: "ftp://files.example.test/r", label: "R" } }, RangeError, /scheme ftp/],
    [{ link: { url: "javascript://x", label: "R" } }, RangeError, /scheme javascript/],
    [{ link: { url: "https://x.test", label: "a".repeat(41) } }, RangeError, /is invalid/],
    [{ link: { url: "https://x.test" } }, RangeError, /is invalid/],
    [{ link: { url: "https://?query", label: "R" } }, RangeError, /is invalid/],
    [{ link: { url: "https://[foo[bar]/", label: "R" } }, RangeError, /is invalid/],
    [{ link: "https://x.test" }, TypeError, /object of url and label/],
    [{ samples: [1, Number.NaN] }, RangeError, /samples\[1\]/],
    [{ samples: [1, "2"] }, TypeError, /must be a number/],
    [{ samples: "12" }, TypeError, /array of numbers/],
    [{ measuredAt: "yesterday" }, RangeError, /not an RFC 3339 time/],
    [{ measuredAt: "2026-03-04T05:06:07" }, RangeError, /no timezone/],
    [{ measuredAt: "2026-02-30T05:06:07Z" }, RangeError, /not a time on the calendar/],
    [{ measuredAt: "2026-13-04T05:06:07Z" }, RangeError, /not a time on the calendar/],
    [{ measuredAt: "2026-03-04T24:06:07Z" }, RangeError, /not a time on the calendar/],
    [{ measuredAt: "2026-03-04T05:06:07+25:00" }, RangeError, /not a time on the calendar/],
    [{ measuredAt: "2026-03-04T05:06:07+00:00:01" }, RangeError, /in whole minutes/],
    [{ measuredAt: new Date(Number.NaN) }, RangeError, /invalid Date/],
    [{ measuredAt: new Date(Date.UTC(10000, 0, 1)) }, RangeError, /outside the years/],
    [{ measuredAt: new Date(Date.UTC(-1, 0, 1)) }, RangeError, /outside the years/],
    [{ measuredAt: 1700000000 }, TypeError, /must be a Date or a string/],
  ];
  for (const options of [3, "samples", [1, 2], null]) {
    refused.push([options, TypeError, /options must be an object/]);
  }
  for (const [options, error, message] of refused) {
    expect(() => loose(1, undefined, options)).toThrow(error);
    expect(() => loose(1, undefined, options)).toThrow(message);
    expect(readFileSync(result, "utf8")).toBe("untouched");
  }
  expect(report(1, undefined, { measuredAt: new Date(Date.UTC(2026, 2, 4, 5, 6, 7)) })).toBe(true);
  expect(JSON.parse(readFileSync(result, "utf8")).measured_at).toBe("2026-03-04T05:06:07.000Z");
  const link = { url: "https://x.test/a", label: "A" };
  expect(report(1, undefined, { measuredAt: "2026-03-04T05:06:07+02:00", link })).toBe(true);
  expect(JSON.parse(readFileSync(result, "utf8"))).toEqual({
    value: 1,
    measured_at: "2026-03-04T05:06:07+02:00",
    link,
  });
});

/** The cases the binary's own tests hold its link and `measured_at` readers to. */
const measuredValues = JSON.parse(
  readFileSync(join(ROOT, "crates/onebudgetspec-core/tests/fixtures/measured-values.json"), "utf8"),
) as {
  links: { url: string; label: string; valid: boolean }[];
  measured_at: { text: string; valid: boolean }[];
};

test.each(measuredValues.links)(
  "the link %j is accepted exactly as the binary accepts it",
  ({ url, label, valid }) => {
    const result = join(scratch(), "result.json");
    writeFileSync(result, "untouched");
    process.env[RESULT_ENV] = result;
    if (valid) {
      expect(report(1, undefined, { link: { url, label } })).toBe(true);
      expect(JSON.parse(readFileSync(result, "utf8")).link).toEqual({ url, label });
    } else {
      expect(() => report(1, undefined, { link: { url, label } })).toThrow(/link/);
      expect(readFileSync(result, "utf8")).toBe("untouched");
    }
  },
);

test.each(measuredValues.measured_at)(
  "the time %j is accepted exactly as the binary accepts it, and kept as given",
  ({ text, valid }) => {
    const result = join(scratch(), "result.json");
    writeFileSync(result, "untouched");
    process.env[RESULT_ENV] = result;
    if (valid) {
      expect(report(1, undefined, { measuredAt: text })).toBe(true);
      expect(JSON.parse(readFileSync(result, "utf8")).measured_at).toBe(text);
    } else {
      expect(() => report(1, undefined, { measuredAt: text })).toThrow(/measuredAt/);
      expect(readFileSync(result, "utf8")).toBe("untouched");
    }
  },
);
