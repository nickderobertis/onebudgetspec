import { afterAll, expect, test } from "bun:test";
import { spawn } from "node:child_process";
import {
  chmodSync,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { dirname, join } from "node:path";
import { runInNewContext } from "node:vm";
import { cleanScratch, scratch, WINDOWS } from "./helpers.ts";

const ROOT = join(import.meta.dir, "..");
const DIST = join(ROOT, "dist");
const ENTRY = join(DIST, "index.js");
const RANGE = join(DIST, "range.js");

afterAll(cleanScratch);

// `github-workflows:budgets` imports dist/index.js while the packaging journeys rebuild the
// SDK through scripts/build-dist.sh; a rebuild that removes dist/ first fails that import.
test("a rebuild never leaves dist/index.js missing or partial, drops stale files, and gives a range entry a browser runs", async () => {
  const build = (): Promise<number | null> =>
    new Promise((done) => {
      spawn(process.execPath, ["run", "--silent", "build"], { cwd: ROOT, stdio: "ignore" }).on(
        "exit",
        done,
      );
    });
  expect(await build()).toBe(0);
  const size = statSync(ENTRY).size;
  const stale = join(DIST, "stale.js");
  writeFileSync(stale, "export {};\n");

  let finished = false;
  const rebuilt = build().then((status) => {
    finished = true;
    return status;
  });
  const missed: string[] = [];
  let reads = 0;
  while (!finished) {
    try {
      const read = readFileSync(ENTRY).length;
      if (read !== size) missed.push(`read ${read} bytes of ${size}`);
    } catch (error) {
      missed.push(String(error));
    }
    reads += 1;
    await new Promise((tick) => setTimeout(tick, 1));
  }

  expect(await rebuilt).toBe(0);
  expect(reads).toBeGreaterThan(10);
  expect(missed).toEqual([]);
  expect(existsSync(stale)).toBe(false);
  expect(readdirSync(DIST).sort()).toEqual([
    "client.d.ts",
    "generated",
    "index.d.ts",
    "index.js",
    "range.d.ts",
    "range.js",
    "report.d.ts",
    "rfc3339.d.ts",
  ]);

  // Read as built, since a browser bundle can hold a polyfill where a Node import was.
  expect(new Bun.Transpiler({ loader: "js" }).scanImports(readFileSync(RANGE, "utf8"))).toEqual([]);
  const page = join(scratch(), "page.js");
  writeFileSync(
    page,
    `import { expectedRange } from ${JSON.stringify(RANGE)};\n` +
      "globalThis.drawn = expectedRange({ mean: 10, sd: 1, measurements: 5 }, 0.95);\n",
  );
  const bundled = await Bun.build({ entrypoints: [page], target: "browser", format: "iife" });
  const script = (await bundled.outputs[0]?.text()) ?? "";
  expect(new Bun.Transpiler({ loader: "js" }).scanImports(script)).toEqual([]);
  // A context with the language's own globals and none of Node's, `process` and `require`
  // among them.
  const browser: { drawn?: { low: number; high: number } } = {};
  runInNewContext(script, browser);
  // 10 ± t(0.95, 4) √(1 + 1/5), with t from a published table.
  expect(browser.drawn?.low).toBeCloseTo(10 - 2.776 * Math.sqrt(1.2), 2);
  expect(browser.drawn?.high).toBeCloseTo(10 + 2.776 * Math.sqrt(1.2), 2);
}, 60_000);

/**
 * Build a copy of the SDK whose dist/ refuses a rename from before the build starts, and lift
 * that `liftAfter` milliseconds after the new build is staged, or never. Unix refuses it by the
 * directory's mode; Windows, which has no such mode, by a directory standing at index.js, where
 * a file cannot be renamed. The copy sits under node_modules/, where its imports resolve, so no
 * other task reads or builds its dist/.
 */
async function buildRefused(liftAfter: number | undefined) {
  const cache = join(ROOT, "node_modules", ".cache");
  mkdirSync(cache, { recursive: true });
  const copy = mkdtempSync(join(cache, "build-test-"));
  const dist = join(copy, "dist");
  const entry = join(dist, "index.js");
  const old = WINDOWS ? join(entry, "old.js") : entry;
  try {
    for (const part of ["package.json", "tsconfig.json", "tsconfig.build.json", "scripts", "src"]) {
      cpSync(join(ROOT, part), join(copy, part), { recursive: true });
    }
    mkdirSync(dirname(old), { recursive: true });
    writeFileSync(old, "old\n");
    if (!WINDOWS) chmodSync(dist, 0o555);
    const child = spawn(process.execPath, ["scripts/build.ts"], {
      cwd: copy,
      stdio: ["ignore", "ignore", "pipe"],
    });
    let stderr = "";
    child.stderr.on("data", (chunk) => {
      stderr += chunk;
    });
    const exited = new Promise<number | null>((done) => child.on("close", done));
    if (liftAfter !== undefined) {
      const stages = join(copy, "node_modules", ".cache");
      const staged = () =>
        existsSync(stages) &&
        readdirSync(stages).some((stage) => existsSync(join(stages, stage, "index.d.ts")));
      while (child.exitCode === null && !staged()) await Bun.sleep(5);
      await Bun.sleep(liftAfter);
      if (WINDOWS) rmSync(entry, { recursive: true });
      else chmodSync(dist, 0o755);
    }
    const status = await exited;
    return { status, stderr, left: readFileSync(liftAfter === undefined ? old : entry, "utf8") };
  } finally {
    if (!WINDOWS) chmodSync(dist, 0o755);
    rmSync(copy, { recursive: true, force: true });
  }
}

test("a rename refused for a moment is tried again until it succeeds", async () => {
  const { status, stderr, left } = await buildRefused(500);
  expect(stderr).toBe("");
  expect(status).toBe(0);
  expect(left).toContain("export");
}, 60_000);

test("a rename that stays refused fails the build saying what to do, keeping the old file", async () => {
  const { status, stderr, left } = await buildRefused(undefined);
  expect(status).toBe(1);
  expect(stderr).toMatch(/build: cannot replace .*: .*(EACCES|EPERM)/);
  expect(stderr).toContain("check that its directory is writable, and re-run `bun run build`");
  expect(left).toBe("old\n");
}, 60_000);
