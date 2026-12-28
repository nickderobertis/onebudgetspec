// `expectedRange` gives the range the engine gives for the same step: every step is one the
// built binary worked out, from runs saved in a folder, at each confidence. The SDK follows
// the Rust `expected_range` by hand, so this file is what stops either changing alone.
import { afterAll, beforeAll, expect, test } from "bun:test";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { type BudgetStep, type HistoryBudget, historyExport } from "../src/index.ts";
import { expectedRange } from "../src/range.ts";
import { builtBinary, cleanScratch, ROOT, scratch } from "./helpers.ts";

const FIXTURES = join(ROOT, "conformance", "history", "host", "widgets", "files");
const PROVIDER = join(ROOT, "crates/onebudgetspec-e2e/tests/fixtures/history/provider.mjs");
const REPOSITORY = "example.test/owner/ranges";
const CONFIDENCES = [0.8, 0.9, 0.95, 0.99, 0.997];
/** The longest is past the 200 commits analysed whole, its older runs folded into the step. */
const COUNTS = [2, 3, 30, 1000];
/** A budget's value at its measurement `at`, by the noise its step then has. */
const VALUES: Record<BudgetStep["noise"], (at: number) => number> = {
  measured: (at) => 100 + ((at * 7) % 11) - 5,
  floor: (at) => 1000 + (((at * 7) % 11) - 5) / 1000,
  zero: () => 0,
};
/**
 * How far an end may lie from the engine's, as a share of the range's width. The two are the
 * same arithmetic but for `log` and `exp`, whose last digit differs by platform; the log-gamma
 * terms of a 1000-measurement step are in the thousands and cancel, which leaves about 1e-12.
 * A wrong formula is far outside: one degree of freedom off at 1000 measurements moves the
 * range by 6e-7.
 */
const TOLERANCE = 1e-10;

const NOISES = ["measured", "floor", "zero"] as const;
const BUDGETS = COUNTS.flatMap((count) => NOISES.map((noise) => ({ count, noise })));
/** Each budget's one step by its id, as an export made with each confidence states it. */
const exported = new Map<number, Map<string, BudgetStep>>();
const callersCache = process.env.ONEBUDGETSPEC_CACHE_DIR;

beforeAll(async () => {
  const cwd = scratch();
  process.env.ONEBUDGETSPEC_CACHE_DIR = join(cwd, "cache");
  const longest = Math.max(...COUNTS);
  const saved = JSON.parse(
    readFileSync(join(FIXTURES, "results-pull-7", "budget-run.json"), "utf8"),
  );
  const listed = saved.catalog[0];
  const result = saved.results.results.find((each: { id: string }) => each.id === listed.id);
  const commits: unknown[] = [];
  mkdirSync(join(cwd, "results"));
  for (let at = 0; at < longest; at += 1) {
    const sha = (at + 1).toString(16).padStart(40, "0");
    const time = new Date(Date.UTC(2026, 0, 1, at)).toISOString();
    commits.unshift({ sha, summary: `commit ${at}`, author: "A", committed_at: time, parents: [] });
    const present = BUDGETS.filter(({ count }) => at >= longest - count);
    const identity = ({ count, noise }: (typeof BUDGETS)[number]) => ({
      id: `${noise}-${count}`,
      direction: "max",
      threshold: 5000,
    });
    const run = {
      ...saved,
      repository: REPOSITORY,
      head_sha: sha,
      base_ref: "main",
      run_id: `run-${at}`,
      completed_at: time,
      catalog: present.map((budget) => ({ ...listed, ...identity(budget) })),
      results: {
        ...saved.results,
        results: present.map((budget) => {
          const actual = VALUES[budget.noise](at);
          return {
            ...result,
            ...identity(budget),
            verdict: "within",
            actual,
            headroom: 5000 - actual,
            headroom_percent: ((5000 - actual) / 5000) * 100,
            started_at: time,
            ended_at: time,
          };
        }),
      },
    };
    writeFileSync(join(cwd, "results", `run-${at}.json`), JSON.stringify(run));
  }
  writeFileSync(join(cwd, "commits.json"), JSON.stringify(commits));
  const config = join(cwd, "settings.yaml");
  writeFileSync(
    config,
    JSON.stringify({
      provider: ["node", PROVIDER, cwd],
      cache: { from: "host" },
      repositories: [
        { repository: REPOSITORY, measurements: { from: "folder", path: join(cwd, "results") } },
      ],
      analysis: { min_measurements: 2 },
    }),
  );
  for (const confidence of CONFIDENCES) {
    const out = join(cwd, `export-${confidence}`);
    const set = { "analysis.confidence": confidence };
    const index = await historyExport({ cwd, config, out, set, binary: builtBinary() });
    const steps = new Map<string, BudgetStep>();
    for (const row of index.rows) {
      const budget: HistoryBudget = JSON.parse(
        readFileSync(join(out, "budgets", `${row.key}.json`), "utf8"),
      );
      const [step, ...more] = budget.steps;
      if (step === undefined || more.length > 0) throw new Error(`${row.id} is not one step`);
      steps.set(row.id, step);
    }
    exported.set(confidence, steps);
  }
}, 60_000);
afterAll(() => {
  if (callersCache === undefined) delete process.env.ONEBUDGETSPEC_CACHE_DIR;
  else process.env.ONEBUDGETSPEC_CACHE_DIR = callersCache;
  cleanScratch();
});

for (const confidence of CONFIDENCES) {
  for (const { count, noise } of BUDGETS) {
    test(`${count} measurements of ${noise} noise at ${confidence} have the engine's range`, () => {
      const step = exported.get(confidence)?.get(`${noise}-${count}`);
      if (step === undefined) throw new Error("the export holds no such step");
      expect(step.measurements).toBe(count);
      expect(step.noise).toBe(noise);
      const { low, high } = expectedRange(step, confidence);
      const allowed = TOLERANCE * (step.high - step.low);
      expect(Math.abs(low - step.low)).toBeLessThanOrEqual(allowed);
      expect(Math.abs(high - step.high)).toBeLessThanOrEqual(allowed);
      expect(high > low).toBe(noise !== "zero");
    });
  }
}

test("a confidence that is no fraction between 0 and 1 throws a RangeError naming it", () => {
  const step = { mean: 10, sd: 1, measurements: 5 };
  // What a page's untyped JavaScript can hand over, beside the numbers TypeScript allows.
  const text: unknown = "0.95";
  for (const confidence of [0, 1, -0.5, 95, Number.NaN, Number.POSITIVE_INFINITY, text]) {
    // The cast hands over the text the signature refuses, as untyped JavaScript would.
    const call = () => expectedRange(step, confidence as number);
    expect(call).toThrow(RangeError);
    expect(call).toThrow(new RegExp(`not ${String(confidence)}$`));
  }
});
