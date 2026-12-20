// `configShow` names each setting's value and layer exactly as the binary's `config show`:
// each layer alone is in force; with every layer stating one, the flag wins, then the
// environment, the project file, the user file and the default as each is removed. A named
// file replaces both files; an unknown key, a wrong type and a value out of range are
// refused naming the key and the layer.
import { afterAll, afterEach, beforeEach, expect, test } from "bun:test";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { type ConfigShow, check, configShow, OnebudgetspecError, schema } from "../src/index.ts";
import { builtBinary, cleanScratch, rejection, runCli, scratch } from "./helpers.ts";

/** Each key, and what the flag, the environment, the project file, the user file state, and
 * its default. */
const KEYS: Record<string, number[]> = {
  min_noise_ratio: [6, 5.5, 4.5, 3.5, 3],
  confidence: [0.9, 0.95, 0.98, 0.99, 0.997],
  min_measurements: [9, 8, 7, 6, 5],
  min_measurements_after: [8, 7, 6, 4, 3],
  noise_floor_percent: [5, 4, 3, 2, 1],
};
const LAYERS = ["flag", "environment", "project", "user", "default"] as const;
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
  const write = (path: string, layer: number) => {
    mkdirSync(join(path, ".."), { recursive: true });
    const lines = Object.entries(KEYS).map(([key, values]) => `  ${key}: ${values[layer]}\n`);
    writeFileSync(path, `analysis:\n${lines.join("")}`);
    return path;
  };
  return {
    root,
    work,
    project: (layer = 2) => write(join(root, "repository", "onebudgetspec.yaml"), layer),
    user: (layer = 3) =>
      write(join(root, "home", ".config", "onebudgetspec", "config.yaml"), layer),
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

function assertFrom(answer: ConfigShow, layer: number): void {
  const { analysis } = answer;
  const settings: Record<string, { value: number; layer: string; name?: string | null }> = {
    min_noise_ratio: analysis.min_noise_ratio,
    confidence: analysis.confidence,
    min_measurements: analysis.min_measurements,
    min_measurements_after: analysis.min_measurements_after,
    noise_floor_percent: analysis.noise_floor_percent,
  };
  const layerName = LAYERS[layer] ?? "default";
  const names: Record<string, (key: string) => string | undefined> = {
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
      layerName,
      names[layerName]?.(key),
    ]);
  }
}

const flags = () =>
  Object.fromEntries(Object.entries(KEYS).map(([key, values]) => [`analysis.${key}`, values[0]]));
/** Unset each setting's variable: an empty variable is unset, which is also what a child
 * process is sure to see, wherever the runtime keeps its environment. */
const unsetEnvironment = () => {
  for (const key of Object.keys(KEYS)) process.env[variable(key)] = "";
};
const environment = () => {
  for (const [key, values] of Object.entries(KEYS)) process.env[variable(key)] = String(values[1]);
};

test("each layer alone is the one in force", async () => {
  const { work, project, user } = layout();
  assertFrom(await shown(work), 4);
  assertFrom(await shown(work, flags()), 0);
  environment();
  assertFrom(await shown(work), 1);
  unsetEnvironment();
  const written = project();
  assertFrom(await shown(work), 2);
  rmSync(written);
  user();
  assertFrom(await shown(work), 3);
});

test("with every layer set, each wins in turn as those above it are removed", async () => {
  const { work, project, user } = layout();
  const [projectFile, userFile] = [project(), user()];
  environment();
  assertFrom(await shown(work, flags()), 0);
  assertFrom(await shown(work), 1);
  unsetEnvironment();
  assertFrom(await shown(work), 2);
  rmSync(projectFile);
  assertFrom(await shown(work), 3);
  rmSync(userFile);
  assertFrom(await shown(work), 4);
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
      const calls = [
        configShow({ cwd: work, set, binary: builtBinary() }),
        check({ cwd: work, set, binary: builtBinary() }),
        // `schema` takes no working directory, so it finds no project file below this test's.
        ...(layer === "project" ? [] : [schema({ set, binary: builtBinary() })]),
      ];
      for (const call of calls) {
        const error = await rejection(call, OnebudgetspecError);
        expect(error.exitCode).toBe(2);
        for (const word of [`analysis.${key}`, String(statedBy[layer]), reason]) {
          expect(error.message).toContain(word);
        }
      }
      process.env[variable(key)] = "";
    }
  }
});

test("a setting the SDK cannot pass is refused before anything runs", async () => {
  const noBinary = join(scratch(), "no-binary-runs");
  for (const set of [
    { "": 1 },
    { "analysis.a=b": 1 },
    { "analysis.confidence": Number.NaN },
    { "analysis.x": undefined },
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
