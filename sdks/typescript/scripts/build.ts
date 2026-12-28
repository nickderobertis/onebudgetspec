// Build the SDK into dist/ without dist/ ever being absent or holding a partial file.
//
// `bun run build` (nx `sdk-typescript:build`, and scripts/build-dist.sh's `sdk-typescript`
// arm, which the packaging journeys drive) bundles src/index.ts for Node and src/range.ts for
// a browser and emits their declarations into a fresh staging directory, then renames each
// file over its dist/ counterpart and removes what the new build no longer has. A rename
// replaces a file in one step, so a task importing dist/index.js while another rebuilds it, as
// `github-workflows:budgets` does beside the packaging journeys, reads either the old build or
// the new one. Windows can refuse to replace a file while another process has it open, so a
// refused rename is tried again.
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readdirSync, renameSync, rmSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";

const ROOT = resolve(import.meta.dir, "..");
const DIST = join(ROOT, "dist");

function run(command: string[]): void {
  const result = spawnSync(command[0] ?? "", command.slice(1), { cwd: ROOT, stdio: "inherit" });
  if (result.status !== 0) {
    console.error(
      `build: \`${command.join(" ")}\` exited ${result.status ?? result.signal}; fix the error above and re-run \`bun run build\``,
    );
    process.exit(1);
  }
}

/** Every file under `dir`, as paths relative to it. */
function files(dir: string): string[] {
  return readdirSync(dir, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile())
    .map((entry) => relative(dir, join(entry.parentPath, entry.name)));
}

// A reader holds a dist/ file for milliseconds, so a refusal that outlasts this is a held lock or
// a permission, which waiting longer does not clear.
const RENAME_WAIT_MS = 2_000;
const RENAME_RETRY_MS = 10;
/** The codes a rename is refused with while another process has the file open. */
const IN_USE = new Set(["EPERM", "EACCES", "EBUSY"]);

/** Rename `from` over `to`, waiting up to `RENAME_WAIT_MS` for a reader to let go of `to`. */
function replace(from: string, to: string): void {
  const deadline = performance.now() + RENAME_WAIT_MS;
  while (true) {
    try {
      renameSync(from, to);
      return;
    } catch (error) {
      const inUse = error instanceof Error && "code" in error && IN_USE.has(String(error.code));
      if (!inUse || performance.now() >= deadline) {
        throw new Error(
          `build: cannot replace ${to}: ${error}; close any program that has it open, check that its directory is writable, and re-run \`bun run build\``,
          { cause: error },
        );
      }
      Bun.sleepSync(RENAME_RETRY_MS);
    }
  }
}

// node_modules/ is ignored, never packed and on dist/'s filesystem, so a rename cannot cross
// devices; a directory per build keeps two concurrent builds apart.
const cache = join(ROOT, "node_modules", ".cache");
mkdirSync(cache, { recursive: true });
const stage = mkdtempSync(join(cache, "sdk-build-"));
try {
  run([process.execPath, "build", "src/index.ts", "--outdir", stage, "--target", "node"]);
  // Left external, a Node module stays an import tests/build.test.ts finds; for a browser, Bun
  // would otherwise put a polyfill in its place.
  run([
    process.execPath,
    "build",
    "src/range.ts",
    "--outdir",
    stage,
    "--target",
    "browser",
    "--external",
    "node:*",
  ]);
  const tsc = join(dirname(require.resolve("typescript/package.json")), "bin", "tsc");
  run([process.execPath, tsc, "-p", "tsconfig.build.json", "--outDir", stage]);
  const built = files(stage);
  for (const file of built) {
    mkdirSync(dirname(join(DIST, file)), { recursive: true });
    replace(join(stage, file), join(DIST, file));
  }
  const kept = new Set(built);
  for (const file of files(DIST)) {
    if (!kept.has(file)) {
      rmSync(join(DIST, file), { force: true });
    }
  }
} finally {
  rmSync(stage, { recursive: true, force: true });
}
