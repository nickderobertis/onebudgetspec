// The root README's table of TypeScript calls, and this SDK's README, name each call's
// options as the SDK types them: every key listed, with those each README states once for
// every call (`config`, `set` and `binary`; in the root's, `check`'s `saveResults` beside
// it; in this one's, `cwd` for every history question and `refresh` for each but the one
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
  HistoryShiftsOptions,
  HistoryTreeOptions,
  ListOptions,
  RecordOptions,
  ValidateOptions,
} from "../src/index.ts";
import { ROOT } from "./helpers.ts";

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
const history = { cwd: true, binary: true, config: true, set: true, refresh: true } as const;
const window = { since: true, until: true } as const;
const page = { states: true, sort: true, limit: true, cursor: true } as const;
const historyList: Keys<HistoryListOptions> = {
  ...history,
  ...window,
  ...page,
  units: true,
  path: true,
  labels: true,
  search: true,
};
const historyTree: Keys<HistoryTreeOptions> = {
  ...history,
  ...window,
  unit: true,
  path: true,
  labels: true,
  search: true,
};
const historyBudget: Keys<HistoryBudgetOptions> = { ...history, ...window, unit: true, file: true };
const historyShifts: Keys<HistoryShiftsOptions> = { ...history, ...window, units: true };
const historyChange: Keys<HistoryChangeOptions> = {
  ...history,
  ...page,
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
const historyExport: Keys<HistoryExportOptions> = {
  ...history,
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
  historyExport,
};
const STATED_ONCE = ["binary", "config", "set"];
const STATED_BESIDE: Record<string, string[]> = { check: ["saveResults"] };

test("every TypeScript call the README lists names its options type's every key", () => {
  const row = readFileSync(join(ROOT, "README.md"), "utf8")
    .split("\n")
    .find((line) => line.startsWith("| Calls |"));
  const typescript = row?.split(" | ")[3] ?? "";
  const listed = [...typescript.matchAll(/`(\w+)\(\{([^})]*)\}\)`/g)].map(
    ([, name, keys]) => [name ?? "", (keys ?? "").split(",").map((key) => key.trim())] as const,
  );
  expect(listed.map(([name]) => name).toSorted()).toEqual(Object.keys(TYPED).toSorted());
  for (const [name, keys] of listed) {
    const stated = [...keys, ...STATED_ONCE, ...(STATED_BESIDE[name] ?? [])].toSorted();
    expect({ name, keys: stated }).toEqual({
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
  // The one history call the README says takes no `refresh`, which its type lacks too.
  const without = /takes `cwd` and `refresh` \(look for newer results\s+first; not `(\w+)`/.exec(
    readme,
  )?.[1];
  expect(without).toBe("historyRefresh");
  expect(Object.keys(historyRefresh)).not.toContain("refresh");
  for (const [name, keys] of listed) {
    const asked = name.startsWith("history") ? ["cwd"] : [];
    const refresh = name.startsWith("history") && name !== without ? ["refresh"] : [];
    expect({ name, keys: [...keys, ...STATED_ONCE, ...asked, ...refresh].toSorted() }).toEqual({
      name,
      keys: Object.keys(typed[name] ?? {}).toSorted(),
    });
  }
});
