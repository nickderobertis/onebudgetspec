// Saved observations drive the real CLI, with no measurement executable present.
import { afterAll, expect, test } from "bun:test";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import {
  type ComparisonInput,
  type ComparisonReport,
  compare,
  type JudgedBudget,
  type RollingHistory,
  renderMarkdown,
} from "../src/index.ts";
import { builtBinary, cleanScratch, ROOT, runCli, scratch } from "./helpers.ts";

const FIXTURES = join(ROOT, "crates/onebudgetspec-e2e/tests/fixtures");
// The saved input the command line's comparison journey reads, made by `from_history` over 60
// base commits, and the `history-change` document of the same change.
const HISTORY_INPUT = join(FIXTURES, "history-comparison.json");
const HISTORY_CHANGE = join(FIXTURES, "history-comparison.change.json");
const NOT_SAVED =
  "Regression details were not saved with this comparison, so what it shows of them may be incomplete.";

afterAll(cleanScratch);

test("saved rolling history roundtrips through comparison and Markdown rendering", async () => {
  const dir = scratch();
  const current = JSON.parse(
    readFileSync(join(ROOT, "crates/onebudgetspec-core/tests/fixtures/budget-run.json"), "utf8"),
  );
  const history: RollingHistory = {
    schema_version: 1,
    repository: current.repository,
    base_ref: current.base_ref,
    runs: [
      { ...current, head_sha: "base-0" },
      { ...current, head_sha: "base-1" },
      { ...current, head_sha: "base-2" },
      { ...current, head_sha: "base-3" },
      { ...current, head_sha: "base-4" },
    ],
  };
  const saved: ComparisonInput = {
    schema_version: 1,
    current,
    // This JSON is produced only from the typed local history above, with no external input.
    baseline: (JSON.parse(JSON.stringify(history)) as RollingHistory).runs,
  };
  const input = join(dir, "input.json");
  writeFileSync(input, JSON.stringify(saved));
  const options = { input, binary: builtBinary(), cwd: dir };
  const report = await compare(options);
  expect(report.rows[0]?.baseline_n).toBe(5);
  expect(report.rows[0]?.verdict).toBe("over");
  expect(report.rows[0]?.sigma_change).toBe(0);
  expect(report.rows[0]?.flag).toBe(false);
  const markdown = await renderMarkdown(options);
  // Five copies of one measurement are one distinct measurement: no expected range yet.
  expect(markdown).toContain(
    "| **latency** | 15.0 ms<br>+0.0% (+0.0 SD) vs last 5 commits<br>No expected range | Over limit (report-only) |",
  );
  const failed = await compare({ ...options, reporter: join(dir, "missing") });
  expect(failed.rows).toEqual(report.rows);
  expect(failed.diagnostics.some((d) => d.includes("cannot start reporter"))).toBe(true);
  writeFileSync(input, "{}");
  await expect(compare(options)).rejects.toThrow("missing field");
  await expect(renderMarkdown(options)).rejects.toThrow("missing field");
});

test("saved input and reporter arguments reject non-string JavaScript values", async () => {
  // JavaScript can omit the required input; bypass TypeScript to prove runtime rejection.
  await expect(compare({ input: undefined as never })).rejects.toThrow("input must be");
  // JavaScript can supply a numeric path; bypass TypeScript to test that boundary.
  await expect(renderMarkdown({ input: 3 as never })).rejects.toThrow("input must be");
  // JavaScript can supply a numeric executable; bypass TypeScript to test that boundary.
  await expect(compare({ input: "input.json", reporter: 3 as never })).rejects.toThrow(
    "reporter must be",
  );
});

test("a judged input compares as the command line reports it, typed", async () => {
  const dir = scratch();
  const report: ComparisonReport = await compare({
    input: HISTORY_INPUT,
    binary: builtBinary(),
    cwd: dir,
  });
  const cli = runCli(["report", "--input", HISTORY_INPUT, "--json"], dir);
  // The command's own JSON, parsed to compare the SDK's typed answer with.
  const printed = JSON.parse(cli.stdout) as ComparisonReport;
  expect(report).toEqual(printed);
  const analysis = report.analysis;
  if (!analysis) throw new Error("no analysis");
  expect(analysis.regressions_saved).toBe(true);
  const judged = new Map<string, JudgedBudget>(analysis.budgets.map((b) => [b.id, b]));
  const flagged = new Set(report.rows.filter((row) => row.flag).map((row) => row.id));
  for (const id of ["build", "small", "loosened-short"]) expect(flagged.has(id)).toBe(true);
  for (const id of flagged) {
    const step = judged.get(id)?.baseline;
    if (!step) throw new Error(`${id} has no baseline`);
    expect(step.low).toBeLessThan(step.high);
    expect(step.measurements).toBeGreaterThanOrEqual(6);
  }
  // Its loosened limit accepts one, and one is measured differently: neither is flagged.
  expect(judged.get("loosened")?.accepted).toEqual([128, 160]);
  expect(judged.get("unit")?.remeasured).toBeDefined();
  expect(judged.get("unit")?.baseline).toBeUndefined();
  expect(flagged.has("loosened") || flagged.has("unit")).toBe(false);
  // Every regression, member for member, as history-change gave it from the whole history.
  const change = JSON.parse(readFileSync(HISTORY_CHANGE, "utf8")) as {
    rows: { id: string; regression?: unknown }[];
    removed: unknown[];
  };
  for (const id of ["open-old", "fixed-old", "accepted-old", "build"]) {
    expect(judged.get(id)?.regression).toEqual(
      change.rows.find((row) => row.id === id)?.regression as never,
    );
  }
  expect(analysis.removed).toEqual(change.removed as never);
  const markdown = await renderMarkdown({ input: HISTORY_INPUT, binary: builtBinary(), cwd: dir });
  expect(markdown).toBe(
    runCli(["report", "--input", HISTORY_INPUT, "--output", "markdown"], dir).stdout,
  );
  expect(markdown).toContain("Outside expected range");
  expect(markdown).toContain("σ");
});

test("an input an earlier release saved keeps its figures and gets the shared flags", async () => {
  const dir = scratch();
  const golden = JSON.parse(readFileSync(join(FIXTURES, "v0.2.0-outcomes.json"), "utf8"))[
    "onepipeline-ui-686.json"
  ] as { rows: Record<string, unknown>[] };
  const report = await compare({
    input: join(FIXTURES, "onepipeline-ui-686.json"),
    binary: builtBinary(),
    cwd: dir,
  });
  expect(report.rows.length).toBe(golden.rows.length);
  report.rows.forEach((row, index) => {
    const was = golden.rows[index] ?? {};
    expect([row.id, row.verdict ?? null, row.baseline_n]).toEqual([
      was.id,
      was.verdict,
      was.baseline_n,
    ] as never);
    expect([row.mean ?? null, row.sd ?? null]).toEqual([was.mean, was.sd] as never);
    expect([row.percent_change ?? null, row.sigma_change ?? null]).toEqual([
      was.percent_change,
      was.sigma_change,
    ] as never);
    // One SD from the 20-commit mean flagged a row; its expected range holds them all.
    expect(row.flag).toBe(false);
  });
  expect(report.diagnostics.filter((note) => note === NOT_SAVED).length).toBe(1);
  expect(report.analysis?.regressions_saved ?? false).toBe(false);
  const widgets = join(FIXTURES, "example-widgets-failed-check.json");
  expect(await renderMarkdown({ input: widgets, binary: builtBinary(), cwd: dir })).toContain(
    NOT_SAVED,
  );
  const shared = await compare({ input: widgets, binary: builtBinary(), cwd: dir });
  expect(shared.rows.filter((row) => row.flag).map((row) => row.id)).toEqual([
    "example-cache-misses",
  ]);
});
