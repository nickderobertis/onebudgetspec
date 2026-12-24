// The root README's table of TypeScript calls, and this SDK's README, name each call's
// options as the SDK types them: every key listed, with those each README states once for
// every call (`config`, `set` and `binary`; in the root's, `check`'s `saveResults` beside
// it; in this one's, `cwd` for every history question and `refresh` for each but the two
// that README names), is every key of the call's options type. Each record below is keyed by its
// type's every key, so the type check fails when a key is added or removed until the
// record, and so this comparison, sees it.
import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import type {
  CheckOptions,
  CheckSubjectsOptions,
  ConfigShowOptions,
  HistoryBudgetOptions,
  HistoryChangeOptions,
  HistoryExportOptions,
  HistoryListOptions,
  HistoryRefreshOptions,
  HistoryRollOptions,
  HistoryShiftsOptions,
  HistoryTreeOptions,
  ListOptions,
  RecordOptions,
  ValidateOptions,
} from "../src/index.ts";
import * as sdk from "../src/index.ts";
import { ROOT, runCli } from "./helpers.ts";

type Keys<T> = Record<keyof Required<T>, true>;

const check: Keys<CheckOptions> = {
  paths: true,
  ids: true,
  labels: true,
  excludeLabels: true,
  recursive: true,
  cwd: true,
  binary: true,
  config: true,
  set: true,
  saveResults: true,
};
const checkSubjects: Keys<CheckSubjectsOptions> = {
  subjects: true,
  ids: true,
  labels: true,
  excludeLabels: true,
  recursive: true,
  overOnly: true,
  cwd: true,
  binary: true,
  config: true,
  set: true,
};
const validate: Keys<ValidateOptions> = {
  paths: true,
  recursive: true,
  cwd: true,
  binary: true,
  config: true,
  set: true,
};
const listBudgets: Keys<ListOptions> = {
  paths: true,
  ids: true,
  labels: true,
  excludeLabels: true,
  recursive: true,
  cwd: true,
  binary: true,
  config: true,
  set: true,
};
const record: Keys<RecordOptions> = {
  figures: true,
  paths: true,
  recursive: true,
  cwd: true,
  saveResults: true,
  binary: true,
  config: true,
  set: true,
};
const configShow: Keys<ConfigShowOptions> = {
  cwd: true,
  unit: true,
  binary: true,
  config: true,
  set: true,
};
const TYPED: Record<string, Record<string, true>> = {
  check,
  checkSubjects,
  validate,
  listBudgets,
  record,
  configShow,
};
// Written out key by key: a spread's extra keys would escape the excess-property check.
const historyList: Keys<HistoryListOptions> = {
  cwd: true,
  binary: true,
  config: true,
  set: true,
  refresh: true,
  since: true,
  until: true,
  states: true,
  sort: true,
  limit: true,
  cursor: true,
  units: true,
  path: true,
  labels: true,
  search: true,
};
const historyTree: Keys<HistoryTreeOptions> = {
  cwd: true,
  binary: true,
  config: true,
  set: true,
  refresh: true,
  since: true,
  until: true,
  unit: true,
  path: true,
  labels: true,
  search: true,
};
const historyBudget: Keys<HistoryBudgetOptions> = {
  cwd: true,
  binary: true,
  config: true,
  set: true,
  refresh: true,
  since: true,
  until: true,
  unit: true,
  file: true,
};
const historyShifts: Keys<HistoryShiftsOptions> = {
  cwd: true,
  binary: true,
  config: true,
  set: true,
  refresh: true,
  since: true,
  until: true,
  units: true,
};
const historyChange: Keys<HistoryChangeOptions> = {
  cwd: true,
  binary: true,
  config: true,
  set: true,
  refresh: true,
  states: true,
  sort: true,
  limit: true,
  cursor: true,
  unit: true,
  head: true,
  commit: true,
  search: true,
};
const historyRefresh: Keys<HistoryRefreshOptions> = {
  cwd: true,
  binary: true,
  config: true,
  set: true,
  units: true,
};
const historyRoll: Keys<HistoryRollOptions> = {
  cwd: true,
  binary: true,
  config: true,
  set: true,
  unit: true,
  run: true,
  out: true,
  filled: true,
};
const historyExport: Keys<HistoryExportOptions> = {
  cwd: true,
  binary: true,
  config: true,
  set: true,
  refresh: true,
  out: true,
  units: true,
  changes: true,
};
const HISTORY: Record<string, Record<string, true>> = {
  historyList,
  historyTree,
  historyBudget,
  historyShifts,
  historyChange,
  historyRefresh,
  historyRoll,
  historyExport,
};

/** What the README's prose says, so an exception the checks below allow is one the README
 * documents, and dropping that sentence fails them. */
function stated(text: string, pattern: RegExp): string[] {
  const found = pattern.exec(text);
  expect(found, `the README states ${pattern}`).not.toBeNull();
  return (found ?? []).slice(1).map((group) => group ?? "");
}

test("every TypeScript call the README lists names its options type's every key", () => {
  const row = readFileSync(join(ROOT, "README.md"), "utf8")
    .split("\n")
    .find((line) => line.startsWith("| Calls |"));
  const typescript = row?.split(" | ")[3] ?? "";
  const [config, set, beside, besideKey] = stated(
    typescript,
    /each also taking `(\w+)` and `(\w+)`, and `(\w+)` `(\w+)`/,
  );
  const binaryRow = readFileSync(join(ROOT, "README.md"), "utf8")
    .split("\n")
    .find((line) => line.startsWith("| Binary |"));
  const [binary] = stated(binaryRow?.split(" | ")[3] ?? "", /^the `(\w+)` option/);
  const statedOnce = [binary, config, set];
  const statedBeside: Record<string, string[]> = { [beside ?? ""]: [besideKey ?? ""] };
  const listed = [...typescript.matchAll(/`(\w+)\(\{([^})]*)\}\)`/g)].map(
    ([, name, keys]) => [name ?? "", (keys ?? "").split(",").map((key) => key.trim())] as const,
  );
  expect(listed.map(([name]) => name).toSorted()).toEqual(Object.keys(TYPED).toSorted());
  for (const [name, keys] of listed) {
    const all = [...keys, ...statedOnce, ...(statedBeside[name] ?? [])].toSorted();
    expect({ name, keys: all }).toEqual({
      name,
      keys: Object.keys(TYPED[name] ?? {}).toSorted(),
    });
  }
});

test("every call this SDK's README lists names its options type's every key", () => {
  const readme = readFileSync(join(import.meta.dir, "..", "README.md"), "utf8");
  const listed = [...readme.matchAll(/^- `(\w+)\((?:\w+, )?\{([^})]*)\}\)`/gm)].map(
    ([, name, keys]) => [name ?? "", (keys ?? "").split(",").map((key) => key.trim())] as const,
  );
  const typed = { ...TYPED, ...HISTORY };
  expect(listed.map(([name]) => name).toSorted()).toEqual(Object.keys(typed).toSorted());
  const [config, set] = stated(readme, /Every call above also takes `(\w+)` \([^)]*\) and `(\w+)`/);
  const [binary] = stated(readme, /the `(\w+)` option every call takes/);
  // The history calls the README says take no `refresh`, which their types lack too.
  const [cwd, refresh, ...without] = stated(
    readme,
    /Each also takes `(\w+)` and `(\w+)` \(look for newer results\s+first; not `(\w+)` or `(\w+)`/,
  );
  expect(without).toEqual(["historyRefresh", "historyRoll"]);
  for (const call of [historyRefresh, historyRoll]) {
    expect(Object.keys(call)).not.toContain(refresh);
  }
  for (const [name, keys] of listed) {
    const history = name.startsWith("history") ? [cwd ?? ""] : [];
    const refreshed = name.startsWith("history") && !without.includes(name) ? [refresh ?? ""] : [];
    const all = [...keys, binary ?? "", config ?? "", set ?? "", ...history, ...refreshed];
    expect({ name, keys: all.toSorted() }).toEqual({
      name,
      keys: Object.keys(typed[name] ?? {}).toSorted(),
    });
  }
});

test("there is one history call for each question the binary asks, and the README lists each", () => {
  const asked = runCli(["history", "--help"], ROOT);
  expect(asked.status).toBe(0);
  const commands = asked.stdout.split("Commands:")[1]?.split(/\r?\n\r?\n/)[0] ?? "";
  const verbs = commands
    .split(/\r?\n/)
    .map((line) => line.trim().split(/\s+/)[0] ?? "")
    .filter((verb) => verb !== "" && verb !== "help");
  expect(verbs.length).toBeGreaterThan(0);
  const calls = verbs.map((verb) => `history${verb[0]?.toUpperCase()}${verb.slice(1)}`).toSorted();
  const exported = Object.entries(sdk)
    .filter(([name, value]) => name.startsWith("history") && typeof value === "function")
    .map(([name]) => name)
    .toSorted();
  expect(exported).toEqual(calls);
  expect(Object.keys(HISTORY).toSorted()).toEqual(calls);
});

/** The long flags `onebudgetspec <verb> --help` lists. */
function helpFlags(verb: string[]): string[] {
  const help = runCli([...verb, "--help"], ROOT);
  expect(help.status).toBe(0);
  return help.stdout
    .split(/\r?\n/)
    .map((line) => /^\s+(?:-\w, )?--([\w-]+)/.exec(line)?.[1])
    .filter((flag): flag is string => flag !== undefined);
}

test("each history call's options are its question's flags", () => {
  // What every call takes for the SDK itself, and what the binary takes of every verb.
  const own = new Set(["cwd", "binary", "config", "set"]);
  const everyVerb = new Set(helpFlags(["schema"]));
  // An option listing several values is named by the flag it repeats.
  const repeated: Record<string, string> = {
    units: "unit",
    labels: "label",
    states: "state",
    changes: "change",
  };
  for (const [call, keys] of Object.entries(HISTORY)) {
    const verb = call.slice("history".length).toLowerCase();
    const options = Object.keys(keys)
      .filter((key) => !own.has(key))
      .map((key) => repeated[key] ?? key)
      .toSorted();
    const flags = helpFlags(["history", verb])
      .filter((flag) => !everyVerb.has(flag))
      .toSorted();
    expect({ call, options }).toEqual({ call, options: flags });
  }
});
