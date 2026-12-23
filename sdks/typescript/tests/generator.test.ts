// scripts/generate.ts, run as `just generate` and `just lint` run it, over a copy of the
// package: the generator, the committed generated files and the formatter configuration
// laid out as in the workspace, with the installed tools linked in, so nothing in the tree
// is written.
import { afterAll, expect, setDefaultTimeout, test } from "bun:test";
import { spawnSync } from "node:child_process";
import {
  chmodSync,
  cpSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  readlinkSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";
import {
  builtBinary,
  cleanScratch,
  printing,
  ROOT,
  SYMLINKS,
  scratch,
  standIn,
} from "./helpers.ts";

afterAll(cleanScratch);

// A test here runs the generator up to three times, and each run starts the binary and the
// formatter for every model at once: seconds apiece on a Windows runner, past the 5-second
// default. A test whose files end as committed needs no last `--check`, since the first test
// shows the committed files pass it.
setDefaultTimeout(60_000);

const PACKAGE = join(ROOT, "sdks", "typescript");

/** A copy of the workspace holding just what the generator reads; returns its package. Its
 * formatter is the installed biome, else a stand-in whose entry script is `formatter`. */
function workspace(formatter?: string): string {
  const root = join(scratch(), "workspace");
  const copy = join(root, "sdks", "typescript");
  mkdirSync(join(copy, "src"), { recursive: true });
  cpSync(join(PACKAGE, "scripts"), join(copy, "scripts"), { recursive: true });
  cpSync(join(PACKAGE, "src", "generated"), join(copy, "src", "generated"), { recursive: true });
  for (const file of ["biome.json", ".gitignore"]) cpSync(join(ROOT, file), join(root, file));
  // Junctions on Windows, which need no privilege there; directory symlinks elsewhere.
  if (formatter === undefined) {
    symlinkSync(join(ROOT, "node_modules"), join(root, "node_modules"), "junction");
  } else {
    const bin = join(root, "node_modules", "@biomejs", "biome", "bin");
    mkdirSync(bin, { recursive: true });
    writeFileSync(join(bin, "biome"), formatter);
    // The package's own links into the store are relative, and Windows resolves them from
    // this copy rather than the tree, so everything else installed is linked in beside it.
    for (const name of readdirSync(join(ROOT, "node_modules"))) {
      if (name === "@biomejs" || name === ".bin") continue;
      symlinkSync(join(ROOT, "node_modules", name), join(root, "node_modules", name), "junction");
    }
  }
  symlinkSync(join(PACKAGE, "node_modules"), join(copy, "node_modules"), "junction");
  return copy;
}

function generate(copy: string, binary: string, ...args: string[]) {
  const ran = spawnSync(process.execPath, [join(copy, "scripts", "generate.ts"), ...args], {
    cwd: copy,
    encoding: "utf8",
    env: { ...process.env, ONEBUDGETSPEC_BIN: binary },
  });
  return { status: ran.status, stderr: ran.stderr };
}

/** Every entry under the generated directory by relative path, never following a link: a
 * file maps to its text, a symlink to `-> <target>` and a directory to its own entries. */
function contents(copy: string, directory = join(copy, "src", "generated"), prefix = "") {
  const found: Record<string, string> = {};
  for (const name of readdirSync(directory)) {
    const path = join(directory, name);
    const entry = lstatSync(path);
    if (entry.isSymbolicLink()) found[prefix + name] = `-> ${readlinkSync(path)}`;
    else if (entry.isDirectory()) Object.assign(found, contents(copy, path, `${prefix}${name}/`));
    else found[prefix + name] = readFileSync(path, "utf8");
  }
  return found;
}

test("--check passes on the committed files and writes nothing", () => {
  const copy = workspace();
  const checked = generate(copy, builtBinary(), "--check");
  expect(checked).toEqual({ status: 0, stderr: "" });
  expect(contents(copy)).toEqual(contents(PACKAGE));
});

test("--check names stale, missing and extra files; generating repairs them", () => {
  const copy = workspace();
  const committed = contents(copy);
  const generated = join(copy, "src", "generated");
  writeFileSync(join(generated, "check-report.ts"), "// edited by hand\n");
  rmSync(join(generated, "list-report.ts"));
  writeFileSync(join(generated, "stray.ts"), "");
  const drifted = contents(copy);

  const checked = generate(copy, builtBinary(), "--check");
  expect(checked.status).toBe(1);
  for (const name of ["check-report.ts", "list-report.ts", "stray.ts"]) {
    expect(checked.stderr).toContain(`src/generated/${name} differs`);
  }
  expect(checked.stderr).toContain("run 'just generate'");
  expect(contents(copy)).toEqual(drifted);

  expect(generate(copy, builtBinary()).status).toBe(0);
  expect(contents(copy)).toEqual(committed);
  expect(generate(copy, builtBinary(), "--check").status).toBe(0);
});

function fakeBinary(printed: string): string {
  return printing(scratch(), printed);
}

test.each([
  ["not json", "the binary's schema is not JSON"],
  ['{"version": 1, "roots": {"check-report": {}}}', 'has no "list-report" root'],
  ['{"version": "1", "roots": {}}', "lacks an integer `version`"],
])("a bundle printed as %p is refused with a next step", (printed, reason) => {
  const copy = workspace();
  const before = contents(copy);
  const refused = generate(copy, fakeBinary(printed));
  expect(refused.status).toBe(1);
  expect(refused.stderr).toContain(reason);
  expect(refused.stderr).toContain("run 'just generate'");
  expect(contents(copy)).toEqual(before);
});

test("a missing binary is refused with how to build it", () => {
  const copy = workspace();
  const refused = generate(copy, join(copy, "absent"), "--check");
  expect(refused.status).toBe(1);
  expect(refused.stderr).toContain("absent is missing");
  expect(refused.stderr).toContain("run 'just generate', which builds the binary first");
});

test("a binary that fails is refused with its own message", () => {
  const copy = workspace();
  const program = standIn(
    scratch(),
    'process.stderr.write("schema: broken\\n");\nprocess.exitCode = 3;\n',
  );
  const refused = generate(copy, program);
  expect(refused.status).toBe(1);
  expect(refused.stderr).toContain("schema: broken");
});

test("an unknown argument is refused", () => {
  const refused = generate(workspace(), builtBinary(), "--force");
  expect(refused.status).toBe(1);
  expect(refused.stderr).toContain("unknown argument");
});

test("a generated file it cannot write is refused with a next step", () => {
  const copy = workspace();
  const stale = join(copy, "src", "generated", "check-report.ts");
  writeFileSync(stale, "// stale\n");
  chmodSync(stale, 0o444);
  const refused = generate(copy, builtBinary());
  // Writable again, so the scratch directory can be removed on Windows too.
  chmodSync(stale, 0o644);
  expect(refused.status).toBe(1);
  expect(refused.stderr).toContain("make it writable");
});

test("a binary that cannot execute is refused with a next step", () => {
  const program = join(scratch(), "onebudgetspec");
  writeFileSync(program, "not a program\n");
  chmodSync(program, 0o644);
  const refused = generate(workspace(), program);
  expect(refused.status).toBe(1);
  expect(refused.stderr).toContain(`cannot run ${program}`);
  expect(refused.stderr).toContain("run 'just generate'");
});

test("a root the compiler cannot turn into types is refused, writing nothing", () => {
  const copy = workspace();
  const before = contents(copy);
  const unresolvable = '{"$ref": "#/$defs/Missing"}';
  const refused = generate(
    copy,
    fakeBinary(
      JSON.stringify({
        version: 2,
        roots: {
          ...JSON.parse(spawnSync(builtBinary(), ["schema"], { encoding: "utf8" }).stdout).roots,
          "check-report": JSON.parse(unresolvable),
        },
      }),
    ),
  );
  expect(refused.status).toBe(1);
  expect(refused.stderr).toContain('cannot compile the "check-report" root');
  expect(refused.stderr).toContain("run 'just bootstrap'");
  expect(contents(copy)).toEqual(before);
});

test("a directory where a model belongs is named stale and replaced", () => {
  const copy = workspace();
  const committed = contents(copy);
  const model = join(copy, "src", "generated", "check-report.ts");
  rmSync(model);
  mkdirSync(model);
  writeFileSync(join(model, "inside.txt"), "in the way\n");
  const drifted = contents(copy);

  const checked = generate(copy, builtBinary(), "--check");
  expect(checked.status).toBe(1);
  expect(checked.stderr).toContain("src/generated/check-report.ts differs");
  expect(checked.stderr).not.toContain("cannot read or write");
  expect(contents(copy)).toEqual(drifted);

  expect(generate(copy, builtBinary())).toEqual({ status: 0, stderr: "" });
  expect(contents(copy)).toEqual(committed);
});

// A symlink to a file needs a privilege on Windows; see SYMLINKS.
test.skipIf(!SYMLINKS)("a symlink where a model belongs is replaced, never written through", () => {
  const copy = workspace();
  const committed = contents(copy);
  const outside = join(scratch(), "outside.ts");
  writeFileSync(outside, "// not the generator's\n");
  const model = join(copy, "src", "generated", "list-report.ts");
  rmSync(model);
  symlinkSync(outside, model);
  const drifted = contents(copy);

  const checked = generate(copy, builtBinary(), "--check");
  expect(checked.status).toBe(1);
  expect(checked.stderr).toContain("src/generated/list-report.ts differs");
  expect(contents(copy)).toEqual(drifted);

  expect(generate(copy, builtBinary())).toEqual({ status: 0, stderr: "" });
  expect(readFileSync(outside, "utf8")).toBe("// not the generator's\n");
  expect(lstatSync(model).isSymbolicLink()).toBe(false);
  expect(contents(copy)).toEqual(committed);
  expect(generate(copy, builtBinary(), "--check").status).toBe(0);
});

test("an unexpected directory and a link to one outside are named and removed", () => {
  const copy = workspace();
  const committed = contents(copy);
  const generated = join(copy, "src", "generated");
  mkdirSync(join(generated, "notes", "inner"), { recursive: true });
  writeFileSync(join(generated, "notes", "inner", "readme.txt"), "not a model\n");
  const outside = join(scratch(), "outside");
  mkdirSync(outside);
  writeFileSync(join(outside, "keep.txt"), "keep me\n");
  // A junction on Windows, which needs no privilege there; a directory symlink elsewhere.
  symlinkSync(outside, join(generated, "link"), "junction");
  const drifted = contents(copy);

  const checked = generate(copy, builtBinary(), "--check");
  expect(checked.status).toBe(1);
  for (const name of ["notes", "link"]) {
    expect(checked.stderr).toContain(`src/generated/${name} differs`);
  }
  expect(contents(copy)).toEqual(drifted);

  expect(generate(copy, builtBinary())).toEqual({ status: 0, stderr: "" });
  expect(contents(copy)).toEqual(committed);
  expect(readFileSync(join(outside, "keep.txt"), "utf8")).toBe("keep me\n");
  expect(generate(copy, builtBinary(), "--check").status).toBe(0);
});

test.each([
  [
    "fails",
    'process.stderr.write("format: broken\\n");\nprocess.exitCode = 2;\n',
    "format: broken",
  ],
  // It exits as if it had formatted its input without reading it, so the schemas, larger
  // than a pipe holds, cannot all be handed to it; which model is told first varies.
  [
    "stops reading",
    'process.stdout.write("// x\\n");\n',
    "the formatter ended before reading all of",
  ],
  // A signal ends a process only on Unix; on Windows this one exits with a status, told above.
  ...(process.platform === "win32"
    ? []
    : [["is killed", 'process.kill(process.pid, "SIGKILL");\n', "was ended by SIGKILL"]]),
])("a formatter that %s is refused with a next step, writing nothing", (_, formatter, reason) => {
  const copy = workspace(formatter);
  const before = contents(copy);
  const refused = generate(copy, builtBinary());
  expect(refused.status).toBe(1);
  expect(refused.stderr).toContain(reason);
  expect(refused.stderr).toContain("run 'just bootstrap'");
  expect(refused.stderr).not.toContain("    at ");
  expect(contents(copy)).toEqual(before);
});
