// `configShow` names each setting's value and layer exactly as the binary's `config show`:
// each layer alone is in force; with every layer stating one, the flag wins, then the
// environment, the project file, the user file and the default as each is removed. A named
// file replaces both files; an unknown key, a wrong type and a value out of range are
// refused naming the key and the layer.
import { afterAll, afterEach, beforeEach, expect, test } from "bun:test";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import {
  type ConfigShow,
  check,
  checkSubjects,
  compare,
  configShow,
  listBudgets,
  OnebudgetspecError,
  record,
  renderMarkdown,
  type SettingsOptions,
  schema,
  validate,
} from "../src/index.ts";
import { builtBinary, cleanScratch, printing, rejection, runCli, scratch } from "./helpers.ts";

type Layer = "flag" | "environment" | "project" | "user" | "default";
/** Each key, and what each layer states for it; the default's is the one in force alone. */
const KEYS: Record<string, Record<Layer, number>> = {
  min_noise_ratio: { flag: 6, environment: 5.5, project: 4.5, user: 3.5, default: 3 },
  confidence: { flag: 0.9, environment: 0.95, project: 0.98, user: 0.99, default: 0.997 },
  min_measurements: { flag: 9, environment: 8, project: 7, user: 6, default: 5 },
  min_measurements_after: { flag: 8, environment: 7, project: 6, user: 4, default: 3 },
  noise_floor_percent: { flag: 5, environment: 4, project: 3, user: 2, default: 1 },
};
const variable = (key: string) => `ONEBUDGETSPEC_ANALYSIS__${key.toUpperCase()}`;
const VARIABLES = [...Object.keys(KEYS).map(variable), "ONEBUDGETSPEC_CONFIG", "XDG_CONFIG_HOME"];
let caller: Record<string, string | undefined> = {};

beforeEach(() => {
  caller = Object.fromEntries(VARIABLES.map((name) => [name, process.env[name]]));
  for (const name of VARIABLES) delete process.env[name];
});
afterEach(() => {
  for (const [name, value] of Object.entries(caller)) {
    if (value === undefined) delete process.env[name];
    else process.env[name] = value;
  }
});
afterAll(cleanScratch);

/** A working directory below the project root, and a user directory of its own. */
function layout() {
  const root = scratch();
  const work = join(root, "repository", "services", "api");
  mkdirSync(work, { recursive: true });
  process.env.XDG_CONFIG_HOME = join(root, "home", ".config");
  const write = (path: string, layer: Layer) => {
    mkdirSync(join(path, ".."), { recursive: true });
    const lines = Object.entries(KEYS).map(([key, values]) => `  ${key}: ${values[layer]}\n`);
    writeFileSync(path, `analysis:\n${lines.join("")}`);
    return path;
  };
  return {
    root,
    work,
    project: () => write(join(root, "repository", "onebudgetspec.yaml"), "project"),
    user: () => write(join(root, "home", ".config", "onebudgetspec", "config.yaml"), "user"),
  };
}

/** The SDK's answer, asserted equal to the binary's own. */
async function shown(work: string, set?: Record<string, unknown>): Promise<ConfigShow> {
  const flags = Object.entries(set ?? {}).map(
    ([path, value]) => `--set=${path}=${JSON.stringify(value)}`,
  );
  const cli = runCli(["config", "show", "--json", ...flags], work);
  expect(cli.status).toBe(0);
  const answer = await configShow({ cwd: work, set, binary: builtBinary() });
  expect(answer).toEqual(JSON.parse(cli.stdout));
  return answer;
}

function assertFrom(answer: ConfigShow, layer: Layer): void {
  const { analysis } = answer;
  const settings: Record<string, { value: number; layer: string; name?: string | null }> = {
    min_noise_ratio: analysis.min_noise_ratio,
    confidence: analysis.confidence,
    min_measurements: analysis.min_measurements,
    min_measurements_after: analysis.min_measurements_after,
    noise_floor_percent: analysis.noise_floor_percent,
  };
  const names: Record<Layer, (key: string) => string | undefined> = {
    flag: (key) => `analysis.${key}`,
    environment: variable,
    project: () => "onebudgetspec.yaml",
    user: () => "config.yaml",
    default: () => undefined,
  };
  for (const [key, values] of Object.entries(KEYS)) {
    const setting = settings[key];
    expect([key, setting?.value, setting?.layer, setting?.name]).toEqual([
      key,
      values[layer],
      layer,
      names[layer](key),
    ]);
  }
}

const flags = () =>
  Object.fromEntries(Object.entries(KEYS).map(([key, values]) => [`analysis.${key}`, values.flag]));
/** Unset each setting's variable: an empty variable is unset, which is also what a child
 * process is sure to see, wherever the runtime keeps its environment. */
const unsetEnvironment = () => {
  for (const key of Object.keys(KEYS)) process.env[variable(key)] = "";
};
const environment = () => {
  for (const [key, values] of Object.entries(KEYS))
    process.env[variable(key)] = String(values.environment);
};

test("each layer alone is the one in force", async () => {
  const { work, project, user } = layout();
  assertFrom(await shown(work), "default");
  assertFrom(await shown(work, flags()), "flag");
  environment();
  assertFrom(await shown(work), "environment");
  unsetEnvironment();
  const written = project();
  assertFrom(await shown(work), "project");
  rmSync(written);
  user();
  assertFrom(await shown(work), "user");
});

test("with every layer set, each wins in turn as those above it are removed", async () => {
  const { work, project, user } = layout();
  const [projectFile, userFile] = [project(), user()];
  environment();
  assertFrom(await shown(work, flags()), "flag");
  assertFrom(await shown(work), "environment");
  unsetEnvironment();
  assertFrom(await shown(work), "project");
  rmSync(projectFile);
  assertFrom(await shown(work), "user");
  rmSync(userFile);
  assertFrom(await shown(work), "default");
});

test("a named file replaces both files from its option and its variable", async () => {
  const { root, work, project, user } = layout();
  project();
  user();
  const named = join(root, "elsewhere", "settings.yaml");
  mkdirSync(join(root, "elsewhere"));
  writeFileSync(named, "analysis:\n  confidence: 0.9\n");
  const fromOption = await configShow({ cwd: work, config: named, binary: builtBinary() });
  process.env.ONEBUDGETSPEC_CONFIG = named;
  const fromVariable = await configShow({ cwd: work, binary: builtBinary() });
  for (const answer of [fromOption, fromVariable]) {
    expect(answer.analysis.confidence).toEqual({
      value: 0.9,
      layer: "project",
      name: "settings.yaml",
    });
    expect(answer.analysis.min_noise_ratio.layer).toBe("default");
  }
});

test("an unknown key, a wrong type and a value out of range are refused by name", async () => {
  const cases: [string, unknown, string][] = [
    ["min_noise_ratios", 4, "is not a setting"],
    ["confidence", "high", "rather than a number"],
    ["confidence", 1.5, "not between 0 and 1"],
    ["min_measurements_after", 1, "under 2"],
  ];
  for (const layer of ["flag", "environment", "project", "user"]) {
    for (const [key, value, reason] of cases) {
      const { work } = layout();
      let set: Record<string, unknown> | undefined;
      if (layer === "flag") set = { [`analysis.${key}`]: value };
      else if (layer === "environment") process.env[variable(key)] = String(value);
      else {
        const path =
          layer === "project"
            ? join(work, "..", "..", "onebudgetspec.yaml")
            : join(process.env.XDG_CONFIG_HOME ?? "", "onebudgetspec", "config.yaml");
        mkdirSync(join(path, ".."), { recursive: true });
        writeFileSync(path, `analysis:\n  ${key}: ${JSON.stringify(value)}\n`);
      }
      const statedBy: Record<string, string> = {
        flag: "the flag --set",
        environment: `the environment variable ${variable(key)}`,
        project: "the project file",
        user: "the user file",
      };
      // Each call starts only when awaited, so no rejection is left unhandled meanwhile.
      const calls = [
        () => configShow({ cwd: work, set, binary: builtBinary() }),
        () => check({ cwd: work, set, binary: builtBinary() }),
        // `schema` takes no working directory, so it finds no project file below this test's.
        ...(layer === "project" ? [] : [() => schema({ set, binary: builtBinary() })]),
      ];
      for (const call of calls) {
        const error = await rejection(call(), OnebudgetspecError);
        expect(error.exitCode).toBe(2);
        for (const word of [`analysis.${key}`, String(statedBy[layer]), reason]) {
          expect(error.message).toContain(word);
        }
      }
      process.env[variable(key)] = "";
    }
  }
});

/** A `config show` document with `min_measurements` written as `count`'s literal and
 * `confidence` as `confidence`, each verbatim, so a literal JSON allows can be printed. */
function shownWith(count: string, confidence = '{"value": 0.997, "layer": "default"}'): string {
  return (
    '{"schema_version": 1, "analysis": {' +
    '"min_noise_ratio": {"value": 3.0, "layer": "default"}, ' +
    `"confidence": ${confidence}, ` +
    `"min_measurements": {"value": ${count}, "layer": "flag", "name": "analysis.min_measurements"}, ` +
    '"min_measurements_after": {"value": 3, "layer": "default"}, ' +
    '"noise_floor_percent": {"value": 1.0, "layer": "default"}}}\n'
  );
}

test("a shown configuration the binary's own reader refuses is rejected", async () => {
  const dir = scratch();
  const fine = await configShow({ binary: printing(join(dir, "fine"), shownWith("7")) });
  expect(fine.analysis.min_measurements.value).toBe(7);
  const cases: [string, string][] = [
    // A count written as a double is still held to its width and its range.
    ["oversized", shownWith("4294967296.0")],
    ["exponent", shownWith("1e20")],
    ["under", shownWith("1")],
    ["confidence", shownWith("7", '{"value": 1.5, "layer": "default"}')],
    ["named default", shownWith("7", '{"value": 0.9, "layer": "default", "name": "x.yaml"}')],
    ["unnamed flag", shownWith("7", '{"value": 0.9, "layer": "flag"}')],
    ["empty name", shownWith("7", '{"value": 0.9, "layer": "project", "name": ""}')],
  ];
  for (const [name, printed] of cases) {
    const binary = printing(join(dir, name.replace(" ", "-")), printed);
    const refused = await rejection(configShow({ binary }), OnebudgetspecError);
    expect(refused.message).toContain("no valid config-show");
  }
  // Eight processes in turn, past the default 5 seconds on a slow Windows host.
}, 60_000);

test("a setting the SDK cannot pass is refused before anything runs", async () => {
  const noBinary = join(scratch(), "no-binary-runs");
  // JSON would write this as an accepted 0.9, not the array checked.
  const hooked = Object.assign([1, 2], { toJSON: () => 0.9 });
  expect(JSON.stringify(hooked)).toBe("0.9");
  for (const set of [
    { "": 1 },
    { "analysis.a=b": 1 },
    { "analysis.confidence": Number.NaN },
    { "analysis.x": undefined },
    { analysis: { confidence: undefined } },
    { analysis: { confidence: Number.POSITIVE_INFINITY } },
    { "analysis.confidence": [0.9, undefined] },
    { "analysis.confidence": 10n },
    { "analysis.confidence": new Date(0) },
    { "analysis.confidence": hooked },
  ]) {
    await expect(configShow({ set, binary: noBinary })).rejects.toThrow(TypeError);
  }
  // What a JavaScript caller, unchecked by the compiler, can pass.
  const loose = configShow as (options: unknown) => Promise<ConfigShow>;
  await expect(loose({ set: ["analysis.confidence=0.9"], binary: noBinary })).rejects.toThrow(
    /must be an object/,
  );
  await expect(loose({ config: 3, binary: noBinary })).rejects.toThrow(/config must be a string/);
});

test("every call passes its config and set to the binary", async () => {
  // Settings are resolved before any verb, so a call that dropped either would answer.
  const { work } = layout();
  const named = join(work, "named.yaml");
  writeFileSync(named, "analysis:\n  confidence: 2\n");
  const binary = builtBinary();
  const calls: Record<string, (settings: SettingsOptions) => Promise<unknown>> = {
    check: (settings) => check({ cwd: work, binary, ...settings }),
    record: (settings) => record({ figures: [], cwd: work, binary, ...settings }),
    checkSubjects: (settings) =>
      checkSubjects({
        subjects: { schema_version: 1, subjects: [] },
        cwd: work,
        binary,
        ...settings,
      }),
    validate: (settings) => validate({ cwd: work, binary, ...settings }),
    listBudgets: (settings) => listBudgets({ cwd: work, binary, ...settings }),
    configShow: (settings) => configShow({ cwd: work, binary, ...settings }),
    schema: (settings) => schema({ binary, ...settings }),
    compare: (settings) => compare({ input: "saved.json", cwd: work, binary, ...settings }),
    renderMarkdown: (settings) =>
      renderMarkdown({ input: "saved.json", cwd: work, binary, ...settings }),
  };
  const refusing: [SettingsOptions, string][] = [
    [{ set: { "analysis.confidence": 1.5 } }, "the flag --set"],
    [{ config: named }, "named.yaml"],
  ];
  for (const [name, call] of Object.entries(calls)) {
    for (const [settings, statedBy] of refusing) {
      const error = await rejection(call(settings), OnebudgetspecError);
      expect([name, error.exitCode]).toEqual([name, 2]);
      for (const word of ["analysis.confidence", statedBy, "not between 0 and 1"]) {
        expect(error.message).toContain(word);
      }
    }
  }
});
