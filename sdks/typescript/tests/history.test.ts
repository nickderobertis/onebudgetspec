// The history calls answer every shared question in conformance/history exactly as the
// committed answers, which the binary and the Rust library are held to; they page and filter
// as the totals say, reject a failure with the binary's message and status, refresh by
// name, ask the provider nothing once the cache is filled, and read back a run a `report`
// through this SDK recorded in a folder.
import { afterAll, afterEach, beforeEach, expect, setDefaultTimeout, test } from "bun:test";
import {
  cpSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { join, relative, sep } from "node:path";
import { Ajv2020 } from "ajv/dist/2020.js";
import { HISTORY_LIMIT_MAX, HISTORY_SORTS } from "../src/client.ts";
import { reportSchemas } from "../src/generated/schemas.ts";
import {
  configShow,
  type HistoryBudget,
  type HistoryExportChange,
  type HistoryIndex,
  type HistorySort,
  type HistoryState,
  historyBudget,
  historyChange,
  historyExport,
  historyList,
  historyRefresh,
  historyRoll,
  historyShifts,
  historyTree,
  HistoryUnavailableError,
  type HistoryUpdate,
  OnebudgetspecError,
} from "../src/index.ts";
import {
  builtBinary,
  cleanScratch,
  printing,
  ROOT,
  rejection,
  runCli,
  scratch,
  standIn,
} from "./helpers.ts";

const HISTORY = join(ROOT, "conformance", "history");
const PROVIDER = join(
  ROOT,
  "crates",
  "onebudgetspec-e2e",
  "tests",
  "fixtures",
  "history",
  "provider.mjs",
);
const WIDGETS = "example.test/owner/widgets";
const GADGETS = "example.test/owner/gadgets";
const WINDOW = { since: "2026-01-01T00:00:00Z", until: "2026-01-04T00:00:00Z" };
/** Every state a row can take, read from the generated schema its type is generated from, so
 * a state the contract adds is counted here too. */
const STATES: HistoryState[] = rowStates();

function rowStates(): HistoryState[] {
  const schema: unknown = reportSchemas["history-list"];
  const state = isRecord(schema) && isRecord(schema.$defs) ? schema.$defs.BudgetState : undefined;
  const choices = isRecord(state) ? state.oneOf : undefined;
  if (!Array.isArray(choices) || choices.length === 0) {
    throw new Error("history-list's schema states no BudgetState choices");
  }
  return choices.map((choice) => {
    if (!isRecord(choice) || typeof choice.const !== "string") {
      throw new Error(`history-list's BudgetState holds a choice that is no state name`);
    }
    return choice.const as HistoryState;
  });
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

type Question = {
  name: string;
  verb: string;
  set?: Record<string, unknown>;
  user_file?: string;
  [key: string]: unknown;
};
// Every key `ask` reads of a question; one it does not is refused rather than dropped.
const QUESTION_KEYS = new Set([
  "name",
  "verb",
  "set",
  "user_file",
  "unit",
  "units",
  "path",
  "labels",
  "search",
  "states",
  "sort",
  "limit",
  "cursor",
  "id",
  "file",
  "reference",
  "head",
  "commit",
  "since",
  "until",
  "changes",
]);
const questions = readQuestions(JSON.parse(readFileSync(join(HISTORY, "questions.json"), "utf8")));

function readQuestions(parsed: unknown): { repositories: string[]; questions: Question[] } {
  const strings = (value: unknown) =>
    Array.isArray(value) && value.every((item) => typeof item === "string");
  if (!isRecord(parsed) || !strings(parsed.repositories) || !Array.isArray(parsed.questions)) {
    throw new Error("questions.json holds no repositories and questions");
  }
  const questions = parsed.questions.map((question, at) => {
    if (
      !isRecord(question) ||
      typeof question.name !== "string" ||
      !/^[\w.-]+$/.test(question.name) ||
      typeof question.verb !== "string" ||
      !(question.set === undefined || isRecord(question.set)) ||
      !(question.user_file === undefined || typeof question.user_file === "string")
    ) {
      throw new Error(`questions.json's question ${at} is not of a question's shape`);
    }
    const unread = Object.keys(question).filter((key) => !QUESTION_KEYS.has(key));
    if (unread.length > 0) throw new Error(`questions.json's question ${at} holds ${unread}`);
    return question as Question;
  });
  return { repositories: parsed.repositories as string[], questions };
}
// One committed file a question, each the binary's answer to it.
const answers: Record<string, unknown> = Object.fromEntries(
  readdirSync(join(HISTORY, "answers")).map((file) => [
    file.replace(/\.json$/, ""),
    JSON.parse(readFileSync(join(HISTORY, "answers", file), "utf8")),
  ]),
);

const VARIABLES = [
  "ONEBUDGETSPEC_CACHE_DIR",
  "XDG_CONFIG_HOME",
  "HOME",
  "APPDATA",
  "LOCALAPPDATA",
  "ONEBUDGETSPEC_CONFIG",
];
let caller: Record<string, string | undefined> = {};
beforeEach(() => {
  caller = Object.fromEntries(VARIABLES.map((name) => [name, process.env[name]]));
});
afterEach(() => {
  for (const [name, value] of Object.entries(caller)) {
    if (value === undefined) delete process.env[name];
    else process.env[name] = value;
  }
});
afterAll(cleanScratch);

// A test here asks the binary every shared question, some twice, and each start of it is
// most of a second on a Windows runner: one passed the 5-second default there. A test past
// it would run on while the next one's `afterEach` restores the environment it reads.
setDefaultTimeout(60_000);

/** The environment that keeps a reader of `dir` from every user file and shared cache; the
 * SDK's child inherits it. */
function isolate(dir: string): void {
  for (const name of ["xdg", "home"]) mkdirSync(join(dir, name), { recursive: true });
  process.env.ONEBUDGETSPEC_CACHE_DIR = join(dir, "cache");
  process.env.XDG_CONFIG_HOME = join(dir, "xdg");
  process.env.HOME = join(dir, "home");
  process.env.APPDATA = join(dir, "xdg");
  process.env.LOCALAPPDATA = join(dir, "home");
  delete process.env.ONEBUDGETSPEC_CONFIG;
}

/** A reader of a fresh copy of the fixture host, as the journeys' `FixtureReader` is. */
function fixtureReader() {
  const cwd = scratch();
  const host = join(cwd, "host");
  cpSync(join(HISTORY, "host"), host, { recursive: true });
  const provider = JSON.stringify(["node", PROVIDER, host]);
  writeFileSync(
    join(cwd, "onebudgetspec.yaml"),
    `provider: ${provider}\ncache: {from: host}\nrepositories:\n` +
      `  - repository: ${WIDGETS}\n  - repository: ${GADGETS}\n`,
  );
  isolate(cwd);
  const requests = () => {
    const log = join(host, "requests.jsonl");
    if (!existsSync(log)) return 0;
    // The provider logs a line on receiving a request, naming its `op`, and others on
    // holding or answering it: only the first kind is a request.
    return readFileSync(log, "utf8")
      .split("\n")
      .filter((line) => {
        if (line === "") return false;
        const entry: unknown = JSON.parse(line);
        return typeof entry === "object" && entry !== null && "op" in entry;
      }).length;
  };
  return { cwd, host, requests, options: { cwd, binary: builtBinary() } };
}

/** `value` with every `observed_at` and `refreshed_at` removed, and every `window` too when
 * `windows` is set: what is the same however often, and whenever, a question is asked. */
function steady(value: unknown, windows: boolean): unknown {
  if (Array.isArray(value)) return value.map((item) => steady(item, windows));
  if (typeof value !== "object" || value === null) return value;
  return Object.fromEntries(
    Object.entries(value)
      .filter(
        ([key]) =>
          key !== "observed_at" && key !== "refreshed_at" && !(windows && key === "window"),
      )
      .map(([key, member]) => [key, steady(member, windows)]),
  );
}

function exported(out: string): Record<string, unknown> {
  const files: Record<string, unknown> = {};
  const walk = (dir: string) => {
    for (const name of readdirSync(dir)) {
      const path = join(dir, name);
      if (statSync(path).isDirectory()) walk(path);
      else files[relative(out, path).split(sep).join("/")] = JSON.parse(readFileSync(path, "utf8"));
    }
  };
  walk(out);
  return files;
}

function text(question: Question, key: string): string | undefined {
  const value = question[key];
  if (value === undefined || typeof value === "string") return value;
  throw new Error(`question ${question.name}'s ${key} is not text`);
}

function required(question: Question, key: string): string {
  const value = text(question, key);
  if (value === undefined) throw new Error(`question ${question.name} states no ${key}`);
  return value;
}

function states(question: Question): HistoryState[] | undefined {
  const given = list(question, "states");
  if (given === undefined) return undefined;
  return given.map((state) => {
    const known = STATES.find((each) => each === state);
    if (known === undefined) throw new Error(`question ${question.name}'s state ${state}`);
    return known;
  });
}

function sort(question: Question): HistorySort | undefined {
  const given = text(question, "sort");
  if (given === undefined) return undefined;
  const known = HISTORY_SORTS.find((each) => each === given);
  if (known === undefined) throw new Error(`question ${question.name}'s sort ${given}`);
  return known;
}

function count(question: Question, key: string): number | undefined {
  const value = question[key];
  if (value === undefined || (typeof value === "number" && Number.isInteger(value))) return value;
  throw new Error(`question ${question.name}'s ${key} is not a whole number`);
}

function isExportChange(change: unknown): change is HistoryExportChange {
  return (
    Array.isArray(change) &&
    (change.length === 2 || change.length === 3) &&
    change.every((part) => typeof part === "string")
  );
}

function exportChanges(question: Question): HistoryExportChange[] | undefined {
  const value = question.changes;
  if (value === undefined) return undefined;
  if (Array.isArray(value) && value.every(isExportChange)) return value;
  throw new Error(`question ${question.name}'s changes are not [unit, reference, head?] lists`);
}

function list(question: Question, key: string): string[] | undefined {
  const value = question[key];
  if (value === undefined) return undefined;
  if (Array.isArray(value) && value.every((item) => typeof item === "string")) return value;
  throw new Error(`question ${question.name}'s ${key} is not a list of text`);
}

/** The SDK's answer to `question`, as the journey maps each key to the binary's flag. */
async function ask(
  question: Question,
  options: { cwd: string; binary: string },
  out: string,
): Promise<unknown> {
  const given = { ...options, set: question.set };
  const window = { since: text(question, "since"), until: text(question, "until") };
  const unit = () => required(question, "unit");
  const filter = {
    path: text(question, "path"),
    labels: list(question, "labels"),
    search: text(question, "search"),
  };
  const page = {
    states: states(question),
    sort: sort(question),
    limit: count(question, "limit"),
    cursor: text(question, "cursor"),
  };
  switch (question.verb) {
    case "list":
      return historyList({
        ...given,
        ...window,
        ...filter,
        ...page,
        units: list(question, "units"),
      });
    case "tree":
      return historyTree({ ...given, ...window, ...filter, unit: unit() });
    case "budget":
      return historyBudget(required(question, "id"), {
        ...given,
        ...window,
        unit: unit(),
        file: text(question, "file"),
      });
    case "shifts":
      return historyShifts({ ...given, ...window, units: list(question, "units") });
    case "change":
      return historyChange(required(question, "reference"), {
        ...given,
        ...page,
        unit: unit(),
        head: text(question, "head"),
        commit: text(question, "commit"),
        search: text(question, "search"),
      });
    case "config":
      return (await configShow({ ...given, unit: unit() })).analysis;
    case "export": {
      const index = await historyExport({
        ...given,
        out,
        units: list(question, "units"),
        changes: exportChanges(question),
      });
      const files = exported(out);
      expect(steady(index, true)).toEqual(steady(files["index.json"], true));
      return files;
    }
    default:
      throw new Error(`questions.json asks an unknown verb ${question.verb}`);
  }
}

test("every shared question is answered as its committed answer holds, then again from the cache alone", async () => {
  const reader = fixtureReader();
  const userFile = join(reader.cwd, "xdg", "onebudgetspec", "config.yaml");
  const askAll = async (round: string) => {
    const answered: Record<string, unknown> = {};
    for (const question of questions.questions) {
      if (question.user_file !== undefined) {
        mkdirSync(join(userFile, ".."), { recursive: true });
        writeFileSync(userFile, question.user_file);
      }
      try {
        const out = join(reader.cwd, `${round}-${question.name}`);
        const answer = await ask(question, reader.options, out);
        answered[question.name] = steady(answer, question.verb === "export");
      } finally {
        rmSync(userFile, { force: true });
      }
    }
    return answered;
  };
  expect(await askAll("first")).toEqual(answers);
  const filled = reader.requests();
  expect(filled).toBeGreaterThan(0);
  expect(await askAll("again")).toEqual(answers);
  expect(reader.requests()).toBe(filled);
});

test("each state's total is the number of rows that state lists", async () => {
  const { options } = fixtureReader();
  const all = await historyList({ ...options, ...WINDOW, limit: 1000 });
  let counted = 0;
  for (const state of STATES) {
    const rows = (await historyList({ ...options, ...WINDOW, states: [state], limit: 1000 })).rows;
    expect({ state, rows: rows.length }).toEqual({ state, rows: all.totals[state] });
    expect(rows.every((row) => row.state === state)).toBe(true);
    counted += rows.length;
  }
  expect(counted).toBe(all.totals.budgets);
  expect(counted).toBeGreaterThan(0);
});

const PULL_7 = "7777777777777777777777777777777777777777";

test("a change's states narrow its rows and leave its totals the whole change's", async () => {
  const { options } = fixtureReader();
  const change = { ...options, unit: WIDGETS, head: PULL_7 };
  const whole = await historyChange("pull/7", change);
  expect(whole.rows.length).toBe(whole.totals.budgets);
  expect(whole.rows.length).toBeGreaterThan(0);
  for (const state of STATES) {
    const kept = await historyChange("pull/7", { ...change, states: [state] });
    expect(kept.rows.every((row) => row.state === state)).toBe(true);
    expect({ state, rows: kept.rows.length }).toEqual({ state, rows: whole.totals[state] });
    expect(kept.totals).toEqual(whole.totals);
  }
});

test("with refresh a question asks the provider, and without it asks nothing", async () => {
  const reader = fixtureReader();
  const { options } = reader;
  const calls: Record<string, (refresh: boolean) => Promise<unknown>> = {
    historyList: (refresh) => historyList({ ...options, refresh }),
    historyTree: (refresh) => historyTree({ ...options, unit: WIDGETS, refresh }),
    historyBudget: (refresh) =>
      historyBudget("build-seconds", { ...options, unit: WIDGETS, refresh }),
    historyShifts: (refresh) => historyShifts({ ...options, refresh }),
    historyChange: (refresh) =>
      historyChange("pull/7", { ...options, unit: WIDGETS, head: PULL_7, refresh }),
    historyExport: (refresh) =>
      historyExport({ ...options, out: join(reader.cwd, `out-${refresh}`), refresh }),
  };
  for (const [name, call] of Object.entries(calls)) {
    // Asked once first, so the cache holds what the question reads.
    await call(false);
    const asked = reader.requests();
    await call(false);
    expect({ name, requests: reader.requests() }).toEqual({ name, requests: asked });
    await call(true);
    expect({ name, more: reader.requests() > asked }).toEqual({ name, more: true });
  }
});

test("paging by name through next_cursor gives every row once, alphabetically", async () => {
  const { options } = fixtureReader();
  const all = await historyList({ ...options, ...WINDOW, sort: "name", limit: 1000 });
  const paged: string[] = [];
  let cursor: string | undefined;
  let pages = 0;
  do {
    const page = await historyList({ ...options, ...WINDOW, sort: "name", limit: 3, cursor });
    expect(page.rows.length).toBeLessThanOrEqual(3);
    paged.push(...page.rows.map((row) => `${row.unit} ${row.file} ${row.id}`));
    cursor = page.next_cursor ?? undefined;
    pages += 1;
    // A cursor that never ends would page forever; the fixture holds far fewer pages.
  } while (cursor !== undefined && pages < 100);
  const names = all.rows.map((row) => `${row.unit} ${row.file} ${row.id}`);
  expect(paged).toEqual(names);
  expect(new Set(paged).size).toBe(all.totals.budgets);
  expect(all.rows.map((row) => row.id)).toEqual(all.rows.map((row) => row.id).toSorted());
  expect(pages).toBe(Math.ceil(names.length / 3));
});

test("an export holds each change it is told to as historyChange answers it", async () => {
  const { options, cwd } = fixtureReader();
  // Two unlanded changes with results, one named by its head and one by its branch alone,
  // and one with no result yet.
  const asked: HistoryExportChange[] = [
    [WIDGETS, "pull/7", "7".repeat(40)],
    [WIDGETS, "feature/six"],
    [WIDGETS, "pull/8", "8".repeat(40)],
  ];
  const out = join(cwd, "export");
  const index = await historyExport({ ...options, out, changes: asked });
  const files = exported(out);
  expect(index.exported_changes.map((entry) => [entry.unit, entry.ref, entry.head])).toEqual([
    [WIDGETS, "pull/7", "7".repeat(40)],
    [WIDGETS, "feature/six", undefined],
    [WIDGETS, "pull/8", "8".repeat(40)],
  ]);
  const states: string[] = [];
  for (const entry of index.exported_changes) {
    const answer = await historyChange(entry.ref, {
      ...options,
      unit: entry.unit,
      head: entry.head ?? undefined,
      limit: 1000,
    });
    expect(files[`changes/${entry.key}.json`]).toEqual(answer);
    states.push(answer.state);
  }
  expect(states).toEqual(["measured", "measured", "pending"]);
  const six = await historyChange("feature/six", { ...options, unit: WIDGETS, limit: 1000 });
  expect(six.head).toBe("6".repeat(40));
  expect(six.removed.map((removed) => removed.id)).toEqual(["build-seconds"]);
  expect(six.totals.worse).toBe(1);

  const plain = join(cwd, "plain");
  expect((await historyExport({ ...options, out: plain })).exported_changes).toEqual([]);
  expect(Object.keys(exported(plain)).filter((path) => path.startsWith("changes/"))).toEqual([]);
});

/** What 0.3.3, the release before an export's changes stated their suspects and its points
 * their position and own link, wrote over the fixture host. */
const RELEASED = join(HISTORY, "released", "0.3.3");

/** Whether each change of `index` states its suspects, `null` among them. */
function suspectsStated(index: HistoryIndex): boolean[] {
  return index.rows.flatMap((row) => row.changes.map((change) => "suspects" in change));
}

test("an export the previous release wrote reads apart from one stating no suspects", async () => {
  const { options, cwd } = fixtureReader();
  const written = readFileSync(join(RELEASED, "index.json"), "utf8");
  const old = await historyExport({ out: "old", binary: printing(join(cwd, "index"), written) });
  expect(suspectsStated(old)).toEqual(Array(9).fill(false));
  const budget = await historyBudget("bundle-kib", {
    unit: WIDGETS,
    binary: printing(
      join(cwd, "budget"),
      readFileSync(join(RELEASED, "budgets", "5d30202a3b5f78296df7.json"), "utf8"),
    ),
  });
  expect(budget.points).toHaveLength(60);
  for (const point of budget.points) {
    expect("position" in point || "result_link" in point).toBe(false);
  }

  const stated = JSON.parse(written) as HistoryIndex;
  const at = stated.rows.findIndex((row) => row.id === "bundle-kib");
  const commits = budget.limits[0]?.commits;
  const [none, named] = stated.rows[at]?.changes ?? [];
  if (none === undefined || named === undefined || commits === undefined) {
    throw new Error("bundle-kib holds two changes and a limit");
  }
  none.suspects = null;
  named.suspects = commits;
  const read = await historyExport({
    out: "new",
    binary: printing(join(cwd, "stated"), JSON.stringify(stated)),
  });
  const [noneRead, namedRead] = read.rows[at]?.changes ?? [];
  expect(noneRead !== undefined && "suspects" in noneRead).toBe(true);
  expect(noneRead?.suspects).toBeNull();
  expect(namedRead?.suspects).toEqual(commits);
  expect(suspectsStated(read).filter(Boolean)).toHaveLength(2);

  const out = join(cwd, "export");
  const index = await historyExport({ ...options, out });
  expect(suspectsStated(index).length).toBeGreaterThan(0);
  expect(suspectsStated(index).every(Boolean)).toBe(true);
  const points = Object.entries(exported(out))
    .filter(([path]) => path.startsWith("budgets/"))
    .flatMap(([, file]) => (file as HistoryBudget).points);
  expect(points.some((point) => typeof point.position === "number")).toBe(true);
});

test("a budget the history does not hold rejects with the binary's message and status 2", async () => {
  const { options, cwd } = fixtureReader();
  const error = await rejection(
    historyBudget("no-such-budget", { ...options, unit: WIDGETS, ...WINDOW }),
    OnebudgetspecError,
  );
  const cli = runCli(
    [
      "history",
      "budget",
      "--unit",
      WIDGETS,
      ...Object.entries(WINDOW).flatMap(([k, v]) => [`--${k}`, v]),
      "--json",
      "no-such-budget",
    ],
    cwd,
  );
  expect(cli.status).toBe(2);
  expect(cli.stdout).toBe("");
  expect(error.exitCode).toBe(2);
  expect(error.message).toBe(cli.stderr.trim());
  expect(error.message).toContain("no-such-budget");
});

/** Add `pushes` base pushes of widgets after its compact history; its newest commit. */
function pastItsCheckpoint(host: string, pushes: number): string {
  const widgets = join(host, "widgets");
  const commits: Record<string, unknown>[] = JSON.parse(
    readFileSync(join(widgets, "commits.json"), "utf8"),
  );
  const checkpoint = String(commits[0]?.sha ?? "");
  const results = join(widgets, "artifacts", "budget-results.json");
  const listed: unknown[] = JSON.parse(readFileSync(results, "utf8"));
  for (let at = 0; at < pushes; at += 1) {
    const sha = (at + 1).toString(16).padStart(40, "0");
    commits.unshift({
      sha,
      summary: `push ${at}`,
      author: "A Person",
      committed_at: `2026-01-03T2${at}:00:00Z`,
      parents: [String(commits[0]?.sha ?? "")],
    });
    listed.unshift({
      key: `base-push-${at}`,
      ref: "main",
      head_sha: sha,
      created_at: `2026-01-03T2${at}:30:00Z`,
      expired: false,
    });
  }
  writeFileSync(join(widgets, "commits.json"), JSON.stringify(commits));
  writeFileSync(results, JSON.stringify(listed));
  return checkpoint;
}

test("a budget of a history past its fold limit rejects with a typed unavailable error", async () => {
  const { options, host } = fixtureReader();
  const checkpoint = pastItsCheckpoint(host, 3);
  const set = { "checkpoints.every": 1, "checkpoints.fold_limit": 2 };
  const error = await rejection(
    historyBudget("build-seconds", { ...options, unit: WIDGETS, set }),
    HistoryUnavailableError,
  );
  expect(error).toBeInstanceOf(OnebudgetspecError);
  expect(error.exitCode).toBe(2);
  expect(error.unavailable.listing_incomplete).toBeUndefined();
  expect(error.unavailable.past_fold_limit).toEqual({
    after_checkpoint: 3,
    fold_limit: 2,
    checkpoint: {
      sha: checkpoint,
      committed_at: error.unavailable.past_fold_limit?.checkpoint?.committed_at ?? "",
    },
  });
  expect(error.message).toContain("3 base commits follow");
  const listed = await historyList({ ...options, units: [WIDGETS], set });
  expect(listed.rows).toEqual([]);
  expect(listed.units[0]?.past_fold_limit).toEqual(error.unavailable.past_fold_limit);
  // A budget no history holds is still the plain refusal.
  const plain = await rejection(
    historyBudget("no-such-budget", { ...options, unit: GADGETS }),
    OnebudgetspecError,
  );
  expect(plain).not.toBeInstanceOf(HistoryUnavailableError);
});

test("a budget of a history whose listing stopped short rejects with a typed unavailable error", async () => {
  const { options, host } = fixtureReader();
  const checkpoint = pastItsCheckpoint(host, 3);
  // The first results listing answers only the newest push, as incomplete.
  writeFileSync(
    join(host, "cuts.json"),
    JSON.stringify([{ artifact: "budget-results", count: 1 }]),
  );
  const error = await rejection(
    historyBudget("build-seconds", { ...options, unit: WIDGETS }),
    HistoryUnavailableError,
  );
  expect(error.exitCode).toBe(2);
  expect(error.unavailable.past_fold_limit).toBeUndefined();
  expect(error.unavailable.listing_incomplete).toEqual({
    checkpoint: {
      sha: checkpoint,
      committed_at: error.unavailable.listing_incomplete?.checkpoint?.committed_at ?? "",
    },
  });
  expect(error.unavailable.listing_incomplete?.checkpoint?.committed_at).toMatch(
    /Z$|[+-]\d\d:\d\d$/,
  );
  expect(error.message).toContain("incomplete");
  const listed = await historyList({ ...options, units: [WIDGETS] });
  expect(listed.rows).toEqual([]);
  expect(listed.units[0]?.listing_incomplete).toEqual(error.unavailable.listing_incomplete);
});

/** A stand-in that prints `stdout`, says it is unavailable and exits 2. */
function refusing(directory: string, stdout: string): string {
  return standIn(
    directory,
    `process.stdout.write(${JSON.stringify(stdout)});\n` +
      'process.stderr.write("onebudgetspec: unavailable\\n");\nprocess.exit(2);\n',
  );
}

test("a status 2 document out of its schema is the plain refusal", async () => {
  const valid =
    '{"schema_version":1,"unit":"example.test/owner/widgets","reason":"unavailable",' +
    '"past_fold_limit":{"after_checkpoint":3,"fold_limit":2,"checkpoint":null}}';
  for (const [name, wrong] of [
    ["wide", "18446744073709551616"],
    ["string", '"3"'],
  ] as const) {
    const binary = refusing(
      join(scratch(), name),
      valid.replace('"after_checkpoint":3', `"after_checkpoint":${wrong}`),
    );
    const error = await rejection(
      historyBudget("build-seconds", { unit: WIDGETS, binary }),
      OnebudgetspecError,
    );
    expect(error).not.toBeInstanceOf(HistoryUnavailableError);
    expect(error.exitCode).toBe(2);
    expect(error.message).toBe("onebudgetspec: unavailable");
  }
  // The same document within its schema is typed.
  const typed = await rejection(
    historyBudget("build-seconds", {
      unit: WIDGETS,
      binary: refusing(join(scratch(), "valid"), valid),
    }),
    HistoryUnavailableError,
  );
  expect(typed.unavailable.past_fold_limit?.after_checkpoint).toBe(3);
});

test("a budget id or reference that looks like a flag reaches the binary as the operand it is", async () => {
  const { options } = fixtureReader();
  // Were it read as a flag, `--json` would be refused as given twice, and `-x` as unknown.
  const error = await rejection(
    historyBudget("--json", { ...options, unit: WIDGETS, ...WINDOW }),
    OnebudgetspecError,
  );
  expect(error.exitCode).toBe(2);
  expect(error.message).toContain("holds no budget --json");
  const change = await historyChange("-x", { ...options, unit: WIDGETS });
  expect(change.ref).toBe("-x");
  expect(change.state).toBe("pending");
});

test("a provider that cannot start rejects every history call with status 3", async () => {
  const { options, cwd } = fixtureReader();
  writeFileSync(
    join(cwd, "onebudgetspec.yaml"),
    `provider: [${JSON.stringify(join(cwd, "no-such-provider"))}]\ncache: {from: host}\n` +
      `repositories:\n  - repository: ${WIDGETS}\n`,
  );
  const calls: [string, () => Promise<unknown>][] = [
    ["list", () => historyList(options)],
    ["tree", () => historyTree({ ...options, unit: WIDGETS })],
    ["budget", () => historyBudget("build-seconds", { ...options, unit: WIDGETS })],
    ["shifts", () => historyShifts(options)],
    ["change", () => historyChange("pull/7", { ...options, unit: WIDGETS })],
    ["refresh", () => historyRefresh(options)],
    ["roll", () => historyRoll({ ...options, unit: WIDGETS, run: PULL_7_RUN, out: "rolling" })],
    ["export", () => historyExport({ ...options, out: join(cwd, "out") })],
    ["config", () => configShow({ ...options, unit: WIDGETS })],
  ];
  for (const [name, call] of calls) {
    const error = await rejection(call(), OnebudgetspecError);
    expect({ name, exitCode: error.exitCode }).toEqual({ name, exitCode: 3 });
    expect(error.message).toContain("no-such-provider");
  }
});

test("refresh resolves to the text naming each repository, and nothing after asks again", async () => {
  const reader = fixtureReader();
  const printed = await historyRefresh(reader.options);
  expect(printed).toContain(WIDGETS);
  expect(printed).toContain(GADGETS);
  expect(printed.trim().split("\n")).toHaveLength(2);
  const one = await historyRefresh({ ...reader.options, units: [GADGETS] });
  expect(one).toContain(GADGETS);
  expect(one).not.toContain(WIDGETS);
  const filled = reader.requests();
  expect(filled).toBeGreaterThan(0);
  await historyList({ ...reader.options, ...WINDOW });
  await historyBudget("build-seconds", { ...reader.options, unit: WIDGETS, ...WINDOW });
  await historyShifts({ ...reader.options, ...WINDOW });
  await historyTree({ ...reader.options, unit: GADGETS, ...WINDOW });
  expect(reader.requests()).toBe(filled);
});

const PULL_7_RUN = join(HISTORY, "host", "widgets", "files", "results-pull-7", "budget-run.json");
const ROLLED = "example.test/owner/rolled";
const shaOf = (at: number) => at.toString(16).padStart(40, "0");
const hour = (at: number, minutes: string) => `2026-01-03T0${at}:${minutes}:00Z`;

/** A base branch of `ROLLED` on a host with nothing else saved, whose each push rolls its
 * history forward. */
function rolledBranch() {
  const reader = fixtureReader();
  rmSync(reader.host, { recursive: true });
  mkdirSync(join(reader.host, "artifacts"), { recursive: true });
  const commits: unknown[] = [];
  const entries: unknown[] = [];
  const runOf = (at: number) => {
    const path = join(reader.cwd, `run-${at}.json`);
    const run = {
      ...JSON.parse(readFileSync(PULL_7_RUN, "utf8")),
      repository: ROLLED,
      head_sha: shaOf(at),
      run_id: `run-${at}`,
      completed_at: hour(at, "30"),
    };
    writeFileSync(path, JSON.stringify(run));
    return path;
  };
  const commit = (at: number) => {
    commits.unshift({
      sha: shaOf(at),
      summary: `commit ${at}`,
      author: "An Author",
      committed_at: hour(at, "00"),
      parents: [],
    });
    writeFileSync(join(reader.host, "commits.json"), JSON.stringify(commits));
  };
  const outOf = (at: number) => join(reader.host, "files", `b${at}`);
  const push = async (at: number, every: number, filled: number[] = []) => {
    commit(at);
    const update = await historyRoll({
      ...reader.options,
      unit: ROLLED,
      run: runOf(at),
      out: outOf(at),
      filled: filled.map(runOf),
      set: { "checkpoints.every": every },
    });
    entries.unshift({
      key: `b${at}`,
      ref: "main",
      head_sha: shaOf(at),
      created_at: hour(at, "40"),
    });
    const listing = join(reader.host, "artifacts", "budget-history-rolling.json");
    writeFileSync(listing, JSON.stringify(entries));
    return update;
  };
  return { ...reader, commit, outOf, push };
}

test("each push rolls the history forward, and a configured interval starts it again", async () => {
  const branch = rolledBranch();
  let newest: HistoryUpdate | undefined;
  for (const at of [0, 1, 2, 3, 4]) {
    // Commit 3's job saved nothing; the next push measured it too.
    if (at === 3) {
      branch.commit(at);
      continue;
    }
    newest = await branch.push(at, 3, at === 4 ? [3] : []);
    const written = readFileSync(join(branch.outOf(at), "history-update.json"), "utf8");
    expect(newest).toEqual(JSON.parse(written));
    expect(newest.schema_version).toBe(2);
    expect(newest.filled.map((run) => run.head_sha)).toEqual(at === 4 ? [shaOf(3)] : []);
    const names = readdirSync(branch.outOf(at)).toSorted();
    if (at === 2) {
      expect(names).toEqual(["budget-history.json", "budget-run.json", "history-update.json"]);
      expect(newest.rolled?.checkpoint).toMatchObject({ in: "this_bundle", sha: shaOf(2) });
      expect(newest.rolled?.commits).toEqual([]);
    } else {
      expect(names).toEqual(["budget-run.json", "history-update.json"]);
      const shas = at > 2 ? [3, 4] : [0, 1].slice(0, at + 1);
      expect(newest.rolled?.commits.map((commit) => commit.sha)).toEqual(shas.map(shaOf));
    }
  }
  expect(newest?.rolled?.checkpoint).toMatchObject({ in: "entry", entry: "b2", sha: shaOf(2) });
  expect(newest?.rolled?.commits.map((commit) => commit.push?.saved)).toEqual([undefined, "run"]);
  const asked = branch.requests();
  const listed = await historyList({ ...branch.options, units: [ROLLED], ...WINDOW });
  expect(listed.units[0]?.runs).toBe(5);
  // One listing and the one entry no push yet read.
  expect(branch.requests() - asked).toBe(2);
});

test("an update an earlier release saved is still one the schema and the type read", () => {
  const update: HistoryUpdate = {
    schema_version: 1,
    repository: ROLLED,
    base_ref: "main",
    head_sha: PULL_7,
    filled: [JSON.parse(readFileSync(PULL_7_RUN, "utf8"))],
  };
  const ajv = new Ajv2020({ strict: false, strictTuples: false, validateFormats: false });
  const validate = ajv.compile(reportSchemas["history-update"]);
  expect(validate(update)).toBe(true);
  expect(validate({ ...update, schema_version: 3 })).toBe(false);
});

test("a checkpoint's interval is 20 by default and never above the 40 folded", async () => {
  const branch = rolledBranch();
  const { checkpoints } = await configShow(branch.options);
  expect(checkpoints?.every.value).toBe(20);
  expect(checkpoints?.fold_limit.value).toBe(40);
  const refused = await rejection(branch.push(0, 41), OnebudgetspecError);
  expect(refused.exitCode).toBe(2);
  expect(refused.message).toContain("40 is below checkpoints.every, 41");
});

test("a file that is no saved run is refused before anything is written", async () => {
  const branch = rolledBranch();
  branch.commit(0);
  writeFileSync(join(branch.cwd, "not-a-run.json"), "{}");
  const call = historyRoll({
    ...branch.options,
    unit: ROLLED,
    run: "not-a-run.json",
    out: "rolling",
  });
  const refused = await rejection(call, OnebudgetspecError);
  expect(refused.exitCode).toBe(2);
  expect(refused.message).toContain("not-a-run.json: it is not a saved run");
  expect(existsSync(join(branch.cwd, "rolling"))).toBe(false);
});

test("refresh asks the provider again, and Dates and dates read as the strings they are", async () => {
  const reader = fixtureReader();
  const asString = await historyList({ ...reader.options, ...WINDOW });
  const filled = reader.requests();
  const asDate = await historyList({
    ...reader.options,
    since: new Date(WINDOW.since),
    until: "2026-01-04",
    refresh: true,
  });
  expect(reader.requests()).toBeGreaterThan(filled);
  expect(steady(asDate, false)).toEqual(steady(asString, false));
  expect(asDate.window).toEqual(asString.window);
});

test("the sorts and the page bounds checked here are the binary's own", async () => {
  const { options, cwd } = fixtureReader();
  for (const verb of ["list", "change"]) {
    const help = runCli(["history", verb, "--help"], cwd);
    expect(help.status).toBe(0);
    const after = help.stdout.slice(help.stdout.indexOf("--sort"));
    const lines = after.slice(after.indexOf("Possible values:")).split(/\r?\n/).slice(1);
    const sorts: string[] = [];
    for (const line of lines) {
      const value = /^\s+- (\w+):/.exec(line)?.[1];
      if (value === undefined) break;
      sorts.push(value);
    }
    expect(sorts).toEqual([...HISTORY_SORTS]);
  }
  const largest = await historyList({ ...options, ...WINDOW, limit: HISTORY_LIMIT_MAX });
  expect(largest.rows.length).toBeGreaterThan(0);
  for (const limit of [0, HISTORY_LIMIT_MAX + 1]) {
    const refused = runCli(["history", "list", `--limit=${limit}`, "--json"], cwd);
    expect(refused.status).toBe(2);
    expect(refused.stderr).toContain(`'${limit}' for '--limit <N>'`);
  }
});

test("arguments the binary could not read as given are refused before it runs", async () => {
  const { options } = fixtureReader();
  // What a JavaScript caller, unchecked by the compiler, can pass.
  const loose = <T>(value: unknown) => value as T;
  // A list of `length` with a hole at every index `items` leaves out.
  const holed = (length: number, items: Record<number, unknown>) =>
    Object.assign(new Array<unknown>(length), items);
  const cases: [() => Promise<unknown>, ErrorConstructor, RegExp][] = [
    [() => historyList({ ...options, since: "yesterday" }), RangeError, /since must be a Date/],
    [() => historyList({ ...options, until: "2026-02-30" }), RangeError, /until must be a Date/],
    [() => historyList({ ...options, since: new Date(Number.NaN) }), RangeError, /invalid Date/],
    [() => historyList({ ...options, until: loose(5) }), RangeError, /until must be a Date/],
    [() => historyList({ ...options, states: loose(["bad"]) }), TypeError, /states must/],
    [() => historyList({ ...options, sort: loose("size") }), TypeError, /sort must/],
    [() => historyList({ ...options, limit: -1 }), RangeError, /limit must/],
    [() => historyList({ ...options, limit: 0 }), RangeError, /limit must/],
    [() => historyList({ ...options, limit: 1.5 }), RangeError, /limit must/],
    [() => historyList({ ...options, limit: 2 ** 32 }), RangeError, /limit must/],
    [() => historyList({ ...options, refresh: loose("yes") }), TypeError, /refresh must/],
    [() => historyList({ ...options, units: loose("one") }), TypeError, /units must/],
    [() => historyList({ ...options, path: loose(3) }), TypeError, /path must/],
    [() => historyTree({ ...options, unit: loose(undefined) }), TypeError, /unit must/],
    [() => historyBudget("", { ...options, unit: WIDGETS }), TypeError, /id must/],
    [() => historyChange(loose(7), { ...options, unit: WIDGETS }), TypeError, /reference must/],
    [() => historyExport({ ...options, out: "" }), TypeError, /out must/],
    [() => historyExport({ ...options, out: "o", changes: loose("x") }), TypeError, /changes must/],
    [
      () => historyExport({ ...options, out: "o", changes: loose([[WIDGETS]]) }),
      TypeError,
      /changes\[0\]/,
    ],
    [
      () => historyExport({ ...options, out: "o", changes: loose([WIDGETS]) }),
      TypeError,
      /changes\[0\]/,
    ],
    [
      () => historyExport({ ...options, out: "o", changes: loose([[WIDGETS, 7]]) }),
      TypeError,
      /changes\[0\]/,
    ],
    // A hole in either list is read as `undefined`, never skipped.
    [
      () =>
        historyExport({
          ...options,
          out: "o",
          changes: loose(holed(2, { 1: [WIDGETS, "pull/7"] })),
        }),
      TypeError,
      /changes\[0\]/,
    ],
    [
      () =>
        historyExport({
          ...options,
          out: "o",
          changes: loose([holed(3, { 0: WIDGETS, 2: "abc" })]),
        }),
      TypeError,
      /changes\[0\]/,
    ],
    [
      () => historyExport({ ...options, out: "o", changes: [[WIDGETS, "a:b"]] }),
      TypeError,
      /without a colon/,
    ],
    [
      () => historyExport({ ...options, out: "o", changes: [[WIDGETS, "pull/7", " "]] }),
      TypeError,
      /changes\[0\]/,
    ],
    [() => configShow({ ...options, unit: loose(1) }), TypeError, /unit must/],
  ];
  for (const [call, kind, message] of cases) {
    let thrown: unknown;
    try {
      await call();
    } catch (error) {
      thrown = error;
    }
    expect(thrown).toBeInstanceOf(kind);
    expect(String(thrown)).toMatch(message);
  }
});

test("a history question and a refresh read the settings file and settings they are given", async () => {
  const reader = fixtureReader();
  const named = join(reader.cwd, "named.yaml");
  renameSync(join(reader.cwd, "onebudgetspec.yaml"), named);
  const listed = await historyList({ ...reader.options, ...WINDOW, config: named });
  expect(listed.units.map(({ unit }) => unit).toSorted()).toEqual([GADGETS, WIDGETS]);
  const refreshed = await historyRefresh({ ...reader.options, config: named, units: [WIDGETS] });
  expect(refreshed).toContain(WIDGETS);
  const missing = join(reader.cwd, "no-such-provider.mjs");
  await expect(
    historyRefresh({
      ...reader.options,
      config: named,
      set: { provider: ["node", missing] },
      units: [WIDGETS],
    }),
  ).rejects.toThrow(/provider/);
});

test("a run report gave, recorded in a folder, is read back with its value, time, link and samples", async () => {
  const cwd = scratch();
  const state = join(cwd, "provider");
  mkdirSync(state);
  isolate(cwd);
  const repository = "example.test/owner/quiet";
  const sha = "1234567890abcdef1234567890abcdef12345678";
  writeFileSync(
    join(state, "workspace.json"),
    JSON.stringify({ repository, head_sha: sha, head_ref: "main", clean: true }),
  );
  writeFileSync(
    join(state, "commits.json"),
    JSON.stringify([
      {
        sha,
        summary: "measure",
        author: "someone",
        committed_at: "2026-03-04T00:00:00Z",
        url: `https://${repository}/commit/${sha}`,
        parents: [],
      },
    ]),
  );
  writeFileSync(
    join(cwd, "onebudgetspec.yaml"),
    `provider: ${JSON.stringify(["node", PROVIDER, state])}\ncache: {from: host}\n` +
      `repositories:\n  - repository: ${repository}\n    measurements: {from: folder, path: runs}\n`,
  );
  const sdk = JSON.stringify(join(ROOT, "sdks", "typescript", "src", "index.ts"));
  const samples = [14, 10, 12, 13, 11];
  const link = { url: "https://dashboards.example.test/p95", label: "Dashboard" };
  writeFileSync(
    join(cwd, "measure.ts"),
    `import { report } from ${sdk};\nreport(16, "p95 of 5 runs", { samples: ${JSON.stringify(samples)}, ` +
      `measuredAt: "2026-03-04T05:06:07.250Z", link: ${JSON.stringify(link)} });\n`,
  );
  writeFileSync(
    join(cwd, "budgets.yaml"),
    "schema_version: 1\nbudgets:\n  - id: p95\n    measure: reported\n" +
      `    command: [${JSON.stringify(process.execPath)}, measure.ts]\n` +
      "    unit: ms\n    direction: max\n    threshold: 15\n",
  );
  // The binary's own `check --record` lands the run in the folder; the SDK's `check` has no
  // such option.
  const recorded = runCli(["check", "--record"], cwd);
  expect({ status: recorded.status, stderr: recorded.stderr }).toMatchObject({ status: 1 });
  expect(readdirSync(join(cwd, "runs"))).toHaveLength(1);
  const budget = await historyBudget("p95", {
    cwd,
    binary: builtBinary(),
    unit: repository,
    since: "2026-03-01T00:00:00Z",
    until: "2026-03-10T00:00:00Z",
  });
  expect(budget.points).toHaveLength(1);
  expect(budget.points[0]).toMatchObject({
    value: 16,
    measured_at: "2026-03-04T05:06:07.250Z",
    link,
    samples,
  });
});
