// The README's table of TypeScript calls names each call's options as the SDK types them:
// every key it lists, with `config`, `set` and `binary`, which it states once for every
// call, and `check`'s `saveResults`, which it states beside the call, is every key of the
// call's options type. Each record below is keyed by its type's every key, so the type check
// fails when a key is added or removed until the record, and so this comparison, sees it.
import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import type {
  CheckOptions,
  CheckSubjectsOptions,
  ConfigShowOptions,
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
