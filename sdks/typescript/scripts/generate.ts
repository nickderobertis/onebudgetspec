// Generate the SDK's report types and runtime schemas from the binary's own
// `onebudgetspec schema`.
//
// `bun scripts/generate.ts` (`just generate`) writes src/generated; `--check` (run by
// `just lint`) writes nothing and fails, naming each file, when what is committed differs
// from what the current schema generates. The binary is ONEBUDGETSPEC_BIN when set, else the
// workspace's target/debug/onebudgetspec (onebudgetspec.exe on Windows).
import { spawn, spawnSync } from "node:child_process";
import {
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { join, resolve } from "node:path";
import { compile } from "json-schema-to-typescript";

/** The bundle roots the SDK's calls return, and the module each is generated into. */
const ROOTS = {
  "check-report": "check-report.ts",
  "list-report": "list-report.ts",
  "budget-run": "budget-run.ts",
  "comparison-input": "comparison-input.ts",
  "comparison-report": "comparison-report.ts",
  "rolling-history": "rolling-history.ts",
  "publish-request": "publish-request.ts",
  "delivery-result": "delivery-result.ts",
  "report-history": "report-history.ts",
  subjects: "subjects.ts",
  "subjects-report": "subjects-report.ts",
  figures: "figures.ts",
  "config-show": "config-show.ts",
  "history-list": "history-list.ts",
  "history-tree": "history-tree.ts",
  "history-budget": "history-budget.ts",
  "history-shifts": "history-shifts.ts",
  "history-change": "history-change.ts",
  "history-index": "history-index.ts",
  "history-unavailable": "history-unavailable.ts",
  "history-update": "history-update.ts",
} as const;
type Root = keyof typeof ROOTS;
// ROOTS is a closed local literal; Object.keys loses only its known key union.
const ROOT_NAMES = Object.keys(ROOTS) as Root[];
const PACKAGE = resolve(import.meta.dir, "..");
const WORKSPACE = resolve(PACKAGE, "../..");
const GENERATED = join(PACKAGE, "src", "generated");
/** What to do when the binary is missing or prints no usable bundle. */
const REBUILD = "run 'just generate', which builds the binary first, or set ONEBUDGETSPEC_BIN";
const TOOLS = "run 'just bootstrap' to install the generator's tools, then 'just generate'";

function fail(message: string): never {
  console.error(`generate: ${message}`);
  process.exit(1);
}

function run(command: string, args: string[], nextStep: string, input?: string): string {
  const ran = spawnSync(command, args, { encoding: "utf8", input, cwd: WORKSPACE });
  if (ran.error) fail(`cannot run ${command} (${ran.error.message}); ${nextStep}`);
  if (ran.status !== 0) {
    fail(`${command} ${args.join(" ")} exited ${ran.status}:\n${ran.stderr.trim()}\n${nextStep}`);
  }
  return ran.stdout;
}

/** `content` as biome formats a file named `name`, so the committed files pass format-check.
 * Every file's biome runs at once: starting a process takes most of a second on a Windows
 * runner, and twenty in turn made one generation take tens of seconds there. */
function formatted(name: string, content: string): Promise<string> {
  // Biome's own entry script, run by this runtime, picks the platform's binary; the
  // node_modules/.bin link to it is a shell or .exe shim that differs by platform.
  const biome = join(WORKSPACE, "node_modules", "@biomejs", "biome", "bin", "biome");
  const args = [biome, "format", `--stdin-file-path=sdks/typescript/src/generated/${name}`];
  return new Promise((done) => {
    const child = spawn(process.execPath, args, { cwd: WORKSPACE });
    const stdout: Buffer[] = [];
    const stderr: Buffer[] = [];
    child.stdout.on("data", (chunk: Buffer) => stdout.push(chunk));
    child.stderr.on("data", (chunk: Buffer) => stderr.push(chunk));
    child.on("error", (error) =>
      fail(`cannot run ${process.execPath} (${error.message}); ${TOOLS}`),
    );
    // A formatter that ends before it has read the whole file breaks the pipe; that is told
    // once it has ended, after its own exit status and message if it failed.
    let unread: Error | undefined;
    child.stdin.on("error", (error) => {
      unread = error;
    });
    child.on("close", (status, signal) => {
      if (status !== 0) {
        const message = Buffer.concat(stderr).toString("utf8").trim();
        const ended = signal === null ? `exited ${status}` : `was ended by ${signal}`;
        fail(`${process.execPath} ${args.join(" ")} ${ended}:\n${message}\n${TOOLS}`);
      }
      if (unread !== undefined || !child.stdin.writableFinished) {
        const why = unread === undefined ? "" : ` (${unread.message})`;
        fail(`the formatter ended before reading all of ${name}${why}; ${TOOLS}`);
      }
      done(Buffer.concat(stdout).toString("utf8"));
    });
    child.stdin.end(content);
  });
}

type SchemaBundle = {
  version: number;
  roots: Record<Root, Record<string, unknown>>;
  /** Every root the bundle carries, in the order the binary emits them. */
  rootNames: string[];
};

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** The schema `root` of `roots`, or a failure naming it. */
function rootOf(roots: Record<string, unknown>, root: Root): Record<string, unknown> {
  const schema = roots[root];
  if (!isObject(schema)) fail(`the binary's schema bundle has no "${root}" root; ${REBUILD}`);
  return schema;
}

/** The bundle the binary printed, refusing any other shape. */
function parseBundle(text: string): SchemaBundle {
  let document: unknown;
  try {
    document = JSON.parse(text);
  } catch (error) {
    fail(`the binary's schema is not JSON (${error}); ${REBUILD}`);
  }
  if (
    !isObject(document) ||
    typeof document.version !== "number" ||
    !Number.isInteger(document.version) ||
    !isObject(document.roots)
  ) {
    fail(
      `the binary's schema bundle lacks an integer \`version\` or a \`roots\` object; ${REBUILD}`,
    );
  }
  const { roots } = document;
  return {
    version: document.version,
    // Every closed ROOT_NAMES key is inserted once after rootOf validates its value.
    roots: Object.fromEntries(
      ROOT_NAMES.map((root) => [root, rootOf(roots, root)]),
    ) as SchemaBundle["roots"],
    rootNames: Object.keys(roots),
  };
}

const given = process.argv.slice(2);
if (given.some((argument) => argument !== "--check")) {
  fail("unknown argument; run 'just generate', or 'just lint' to check");
}
const checking = given.includes("--check");

const binary =
  process.env.ONEBUDGETSPEC_BIN ||
  join(
    WORKSPACE,
    "target",
    "debug",
    process.platform === "win32" ? "onebudgetspec.exe" : "onebudgetspec",
  );
if (!existsSync(binary)) fail(`${binary} is missing; ${REBUILD}`);
const bundle = parseBundle(run(binary, ["schema"], REBUILD));

/** The keywords that constrain a value; a schema with none of them accepts any JSON. */
const CONSTRAINING = [
  "type",
  "$ref",
  "enum",
  "const",
  "anyOf",
  "oneOf",
  "allOf",
  "not",
  "properties",
  "items",
];

/**
 * `schema` with each schema that accepts any JSON value typed as `unknown`, which
 * json-schema-to-typescript would otherwise read as an object of unknown values: a subject's
 * `context` may be any JSON, an array or a string as much as an object.
 */
function anyValueIsUnknown(schema: unknown): unknown {
  if (Array.isArray(schema)) return schema.map(anyValueIsUnknown);
  if (!isObject(schema)) return schema;
  const copy = Object.fromEntries(
    Object.entries(schema).map(([key, value]) => [key, anyValueIsUnknown(value)]),
  );
  if (isObject(copy.properties)) {
    for (const [name, property] of Object.entries(copy.properties)) {
      if (isObject(property) && !CONSTRAINING.some((keyword) => keyword in property)) {
        copy.properties[name] = { ...property, tsType: "unknown" };
      }
    }
  }
  return copy;
}

const header = (root: string) =>
  `// Generated by sdks/typescript/scripts/generate.ts from the "${root}" root of\n` +
  "// `onebudgetspec schema`. Do not edit: re-run the generator.\n";

const formatting = new Map<string, Promise<string>>();
for (const root of ROOT_NAMES) {
  const file = ROOTS[root];
  let types: string;
  try {
    types = await compile(anyValueIsUnknown(bundle.roots[root]), root, {
      bannerComment: header(root),
      additionalProperties: false,
      format: false,
      strictIndexSignatures: true,
    });
  } catch (error) {
    fail(`json-schema-to-typescript cannot compile the "${root}" root (${error}); ${TOOLS}`);
  }
  formatting.set(file, formatted(file, types));
}
formatting.set(
  "schemas.ts",
  formatted(
    "schemas.ts",
    "// Generated by sdks/typescript/scripts/generate.ts from `onebudgetspec schema`.\n" +
      "// Do not edit: re-run the generator. The client validates every report against these.\n\n" +
      "/** The version of the schema bundle these types were generated from. */\n" +
      `export const SCHEMA_BUNDLE_VERSION = ${JSON.stringify(bundle.version)};\n\n` +
      "/** Every root the schema bundle carries, which the client requires of one. */\n" +
      `export const BUNDLE_ROOTS: readonly string[] = ${JSON.stringify(bundle.rootNames)};\n\n` +
      "/** The bundle roots the client's reports are validated against. */\n" +
      `export const reportSchemas = ${JSON.stringify(bundle.roots)};\n`,
  ),
);
const wanted = new Map<string, string>();
for (const [name, content] of formatting) wanted.set(name, await content);

/** Whether `path` is a regular file in place, never a symlink to one elsewhere. */
function isModelFile(path: string): boolean {
  return lstatSync(path, { throwIfNoEntry: false })?.isFile() ?? false;
}

/** Remove `path` without following a link: a link or file is unlinked, and a real directory
 * is removed with its contents, whose own links are unlinked rather than followed. */
function remove(path: string): void {
  const entry = lstatSync(path, { throwIfNoEntry: false });
  if (entry === undefined) return;
  if (entry.isDirectory()) rmSync(path, { recursive: true });
  else unlinkSync(path);
}

try {
  const present = existsSync(GENERATED) ? readdirSync(GENERATED) : [];
  // A model's name held by anything but a regular file is stale, and is never read through.
  const stale = [...wanted].filter(([name, content]) => {
    const path = join(GENERATED, name);
    return !isModelFile(path) || readFileSync(path, "utf8") !== content;
  });
  const extra = present.filter((name) => !wanted.has(name));
  if (checking) {
    for (const name of [...stale.map(([name]) => name), ...extra]) {
      console.error(
        `generate: src/generated/${name} differs from what \`onebudgetspec schema\` generates; ` +
          "run 'just generate'",
      );
    }
    if (stale.length > 0 || extra.length > 0) process.exit(1);
  } else {
    mkdirSync(GENERATED, { recursive: true });
    for (const [name, content] of stale) {
      const path = join(GENERATED, name);
      if (!isModelFile(path)) remove(path);
      writeFileSync(path, content);
    }
    for (const name of extra) remove(join(GENERATED, name));
  }
} catch (error) {
  fail(`cannot read or write ${GENERATED} (${error}); make it writable, then run 'just generate'`);
}
