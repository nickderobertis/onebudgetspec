// `record` turns figures measured elsewhere into the check report, as the binary does.
import { afterAll, expect, test } from "bun:test";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { type CheckReport, OnebudgetspecError, record } from "../src/index.ts";
import { builtBinary, cleanScratch, rejection, runCli, scratch } from "./helpers.ts";

afterAll(cleanScratch);

const IDS = ["max-within", "max-over", "min-within", "min-over"];
const FIGURES = [
  {
    id: "min-over",
    value: 88,
    samples: [91, 87, 88],
    measured_at: "2026-02-03T04:05:06Z",
    link: { url: "https://lighthouse.example.test/run/1", label: "Lighthouse" },
    detail: "median of 3",
  },
  { id: "max-within", value: 9.5, samples: [9, 10, 9.5] },
  { id: "max-over", value: 12, measured_at: "2026-02-03T04:05:06+01:00" },
  { id: "min-within", value: 95, detail: "one run" },
];

/** Four budgets, one each side of a limit in each direction, each leaving a marker. */
function budgets(dir: string): void {
  const lines = ["schema_version: 1", "budgets:"];
  for (const id of IDS) {
    const [direction, threshold] = id.startsWith("max") ? ["max", 10] : ["min", 90];
    const marker = JSON.stringify(join(dir, `${id}.ran`));
    const command = ["node", "-e", `require('fs').writeFileSync(${marker}, 'ran')`];
    lines.push(
      `  - id: ${id}`,
      "    measure: reported",
      `    command: ${JSON.stringify(command)}`,
      "    unit: score",
      `    direction: ${direction}`,
      `    threshold: ${threshold}`,
    );
  }
  writeFileSync(join(dir, "budgets.yaml"), `${lines.join("\n")}\n`);
}

function noCommandRan(dir: string): void {
  expect(IDS.filter((id) => existsSync(join(dir, `${id}.ran`)))).toEqual([]);
}

/** Each result without when and where it was recorded. */
function figures(report: CheckReport): unknown[] {
  return report.results.map(({ started_at, ended_at, host, ...rest }) => rest);
}

test("the SDK records what the binary records, running nothing", async () => {
  const dir = scratch();
  budgets(dir);
  writeFileSync(join(dir, "figures.json"), JSON.stringify({ figures: FIGURES }));
  const cli = runCli(
    ["record", "--figures", "figures.json", "--json", "--save-results", "cli.json"],
    dir,
  );
  expect(cli.status).toBe(1);
  const recorded = await record({
    figures: FIGURES,
    cwd: dir,
    saveResults: "sdk.json",
    binary: builtBinary(),
  });
  noCommandRan(dir);
  expect(figures(recorded)).toEqual(figures(JSON.parse(cli.stdout)));
  expect(recorded.results.map((result) => result.verdict)).toEqual([
    "within",
    "over",
    "within",
    "over",
  ]);
  expect(recorded.results[3]).toMatchObject({ actual: 88, headroom: -2, samples: [91, 87, 88] });
  const saved = (name: string) => JSON.parse(readFileSync(join(dir, `${name}.json`), "utf8"));
  expect(figures(saved("sdk"))).toEqual(figures(saved("cli")));
});

test("a document and a figure without extras record today's result", async () => {
  const dir = scratch();
  budgets(dir);
  const report = await record({
    figures: { figures: [{ id: "max-within", value: 3 }] },
    cwd: dir,
    binary: builtBinary(),
  });
  expect(report.results).toHaveLength(1);
  for (const only of report.results) {
    expect(only.verdict).toBe("within");
    for (const key of ["samples", "measured_at", "link"]) expect(only).not.toHaveProperty(key);
  }
  noCommandRan(dir);
});

test("a refused figure is named by the binary and nothing is saved", async () => {
  const refused: [Record<string, unknown>, string][] = [
    [{ id: "no-such-budget", value: 1 }, "no selected budget has this id"],
    [{ id: "max-over", value: 1, samples: [1, "two"] }, "samples[1] is a string"],
    [{ id: "max-over", value: "1" }, '"value" is a string'],
    [{ id: "max-over", value: 1, link: { url: "ftp://x.test", label: "R" } }, "scheme ftp"],
    // A figure read from JSON keeps an own `__proto__` member, which the binary refuses.
    [JSON.parse('{"id": "max-over", "value": 1, "__proto__": {"x": 1}}'), 'key "__proto__"'],
  ];
  for (const [figure, reason] of refused) {
    const dir = scratch();
    budgets(dir);
    const error = await rejection(
      record({
        // What a JavaScript caller, unchecked by the compiler, can pass.
        figures: [{ id: "max-within", value: 1 }, figure] as never,
        cwd: dir,
        saveResults: "saved.json",
        binary: builtBinary(),
      }),
      OnebudgetspecError,
    );
    expect(error.exitCode).toBe(2);
    expect(error.message).toContain("figures[1]");
    expect(error.message).toContain(reason);
    expect(existsSync(join(dir, "saved.json"))).toBe(false);
    noCommandRan(dir);
  }
});

test("a value or sample that is not finite, or figures of the wrong shape, are refused before anything runs", async () => {
  const noBinary = join(scratch(), "no-binary-runs");
  for (const figure of [
    { id: "max-over", value: Number.NaN },
    { id: "max-over", value: Number.POSITIVE_INFINITY },
    { id: "max-over", value: 1, samples: [1, Number.NEGATIVE_INFINITY] },
  ]) {
    await expect(record({ figures: [figure], binary: noBinary })).rejects.toThrow(
      /figures\[0\] \("max-over"\).*not a finite number/,
    );
  }
  // What a JavaScript caller, unchecked by the compiler, can pass.
  const loose = record as (options: unknown) => Promise<CheckReport>;
  // JSON would write these samples as `[]`, recording none rather than the two checked, and
  // this link as `1`.
  const hooked = {
    samples: Object.assign([1, 2], { toJSON: () => [] }),
    link: { url: "https://x.test", label: "x", toJSON: () => 1 },
  };
  expect(JSON.stringify(hooked)).toBe('{"samples":[],"link":1}');
  // Members JSON would write as `null` or drop, which would read as absent, are refused.
  for (const [figure, reason] of [
    [{ id: "max-over", value: 1, samples: Number.NaN }, /its samples NaN is not a finite number/],
    [{ id: "max-over", value: 1, measured_at: Number.NaN }, /its measured_at NaN is not a finite/],
    [{ id: "max-over", value: 1, unit: undefined }, /its unit is undefined, which JSON cannot/],
    [{ id: "max-over", value: 1, measured_at: new Date(0) }, /its measured_at is .*JSON cannot/],
    [
      { id: "max-over", value: 1, link: { url: Symbol("x"), label: "x" } },
      /its link\.url is Symbol/,
    ],
    // biome-ignore lint/suspicious/noSparseArray: the hole is the case, an element JSON writes as null.
    [{ id: "max-over", value: 1, samples: [1, , 2] }, /its samples\[1\] is missing/],
    [{ id: "max-over", value: 1, samples: hooked.samples }, /its samples is an array with its own/],
    [{ id: "max-over", value: 1, link: hooked.link }, /its link is \[object Object\], which JSON/],
  ] as const) {
    await expect(loose({ figures: [figure], binary: noBinary })).rejects.toThrow(
      new RegExp(`figures\\[0\\] \\("max-over"\\): ${reason.source}`),
    );
  }
  await expect(loose({ figures: "figures", binary: noBinary })).rejects.toThrow(TypeError);
  await expect(loose({ figures: [3], binary: noBinary })).rejects.toThrow(/figures\[0\] must be/);
  // A class instance's inherited `toJSON` would write a figure other than the one checked.
  class Disguised {
    readonly id: string;
    readonly value: number;
    constructor() {
      this.id = "max-over";
      this.value = 1;
    }
    toJSON() {
      return { id: this.id, value: Number.NaN };
    }
  }
  const disguised = new Disguised();
  // JSON would write the NaN figure as `null`, which reads as absent rather than refused.
  expect(JSON.parse(JSON.stringify(disguised))).toEqual({ id: "max-over", value: null });
  await expect(loose({ figures: [disguised], binary: noBinary })).rejects.toThrow(
    /figures\[0\] must be a plain figure object/,
  );
});
