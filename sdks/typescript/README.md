# @onebudgetspec/sdk

The TypeScript SDK for [onebudgetspec](https://github.com/nickderobertis/onebudgetspec).
It releases at the same version as the `onebudgetspec` command line and takes
`@onebudgetspec/cli` at that version as an optional dependency, whose launcher runs the
binary for the host it is installed on.

```sh
npm install @onebudgetspec/sdk
```

Each call runs the `onebudgetspec` binary once and resolves with its JSON report, validated
against and typed by `onebudgetspec schema`:

```ts
import { check, listBudgets, schema, validate } from "@onebudgetspec/sdk";

const report = await check({ labels: ["api"], excludeLabels: ["slow"], cwd: "." });
for (const result of report.results) {
  console.log(result.id, result.verdict, result.actual, result.threshold, result.headroom);
  console.log(result.host.conditions); // declared conditions, and any the command returned
}

const listed = await listBudgets({ labels: ["api"] }); // ListReport; runs no command
const validated = await validate({ paths: ["."], recursive: true }); // runs no command
const bundle = await schema(); // the JSON Schema bundle
```

- `check({paths, ids, labels, excludeLabels, recursive, cwd, saveResults})` → `Promise<CheckReport>`
- `checkSubjects({subjects, ids, labels, excludeLabels, recursive, overOnly, cwd})` →
  `Promise<SubjectsReport>`: the selection checked once per subject of a `Subjects`
  document, each in its own directory and environment; see `check --subjects`
- `validate({paths, recursive, cwd})` → `Promise<ListReport>`
- `listBudgets({paths, ids, labels, excludeLabels, recursive, cwd})` → `Promise<ListReport>`
- `record({figures, paths, recursive, cwd, saveResults})` → `Promise<CheckReport>`: figures
  measured elsewhere, `[{id, value, samples?, measured_at?, link?, detail?}]` or a `Figures`
  document, judged as `check` judges a value, running no command; a value or sample that is
  not finite rejects with a `RangeError` naming the figure
- `configShow({cwd, unit})` → `Promise<ConfigShow>`: every setting in force, its value, its
  layer and what stated it; with `unit`, `analysis` is the one that repository's history is
  judged by
- `schema()` → `Promise<Record<string, unknown>>`

The history calls ask the saved history the `provider` and `cache` settings read, as
`onebudgetspec history` does. Each also takes `cwd` and `refresh` (look for newer results
first; not `historyRefresh` or `historyRoll`); `since` and `until` are a `Date`, an RFC 3339
date-time with an offset, or a date such as `2026-12-01`:

- `historyList({units, path, labels, search, states, sort, limit, cursor, since, until})` →
  `Promise<HistoryList>`: every budget's row, ranked, a page at a time; pass `next_cursor`
  as `cursor` for the next page
- `historyTree({unit, path, labels, search, since, until})` → `Promise<HistoryTree>`
- `historyBudget(id, {unit, file, since, until})` → `Promise<HistoryBudget>`: one budget's
  points (value, `measured_at`, link and samples as reported), steps and regressions
- `historyShifts({units, since, until})` → `Promise<HistoryShifts>`
- `historyChange(reference, {unit, head, commit, search, states, sort, limit, cursor})` →
  `Promise<HistoryChange>`
- `historyRefresh({units})` → `Promise<string>`: the text it printed, a line per repository
- `historyRoll({unit, run, out, filled})` → `Promise<HistoryUpdate>`: writes a base push's
  rolling entry into `out` from its saved `run`, for its CI job to save as the artifact
  `budget-history-rolling`; `cwd` is the push's checkout
- `historyExport({out, units, changes})` → `Promise<HistoryIndex>`: writes the static files
  under `out`, each of `changes` a `[unit, reference]` or `[unit, reference, head]` held as
  `historyChange` answers it (with no head, the newest result of the branch `reference`
  names)

Every call above also takes `config` (a settings file read in place of the project and user
files) and `set` (settings by dotted path, as `{"analysis.min_noise_ratio": 4}`).

- `report(value: number, detail?: string, {samples?, measuredAt?, link?})` → `boolean`,
  synchronous, which runs no binary: a
  `reported` budget's command calls it to write its result to the file
  `ONEBUDGETSPEC_RESULT` names, replacing it, and gets `true`. With that variable unset or
  empty it writes nothing and returns `false`, so a test that measures behaves the same
  outside a check. `samples` are every sample taken, in order, beside the one judged value;
  `measuredAt` is when the figure was really taken, a `Date` or an RFC 3339 string with a
  timezone; `link` is `{url, label}`, an http or https address. A non-finite value or
  sample, a time without a timezone or a link that is not http or https throws `RangeError`
  and a failed write throws, and none of them writes anything. It never reads a budgets file or judges the value; `onebudgetspec
  check` does. Every budget's command also gets its id in `ONEBUDGETSPEC_BUDGET_ID`.

## The expected range, in a browser

`@onebudgetspec/sdk/range` is a second entry that loads in a browser: it imports no Node
module, reads no file and starts no process. A page that holds a budget's history can draw a
step's expected range at any confidence:

```ts
import { expectedRange } from "@onebudgetspec/sdk/range";

const { low, high } = expectedRange(budget.steps[0], 0.95);
```

- `expectedRange(step: {mean, sd, measurements}, confidence: number)` → `{low, high}`: the
  range one new measurement falls in with that confidence. `step` is any baseline step a
  history document holds, passed as it is. At the confidence the document was made with, the
  answer is the step's own `low` and `high`, to within floating-point rounding. `confidence`
  is a fraction strictly between 0 and 1; anything else throws a `RangeError` naming it.

It is the calculation `onebudgetspec` itself judges by, and the SDK's tests hold the two to
the same answers.

## Statuses, binary and types

Exit statuses `0` (within), `1` (over) and `3` (a measurement errored) all resolve with the
report, since the verdicts are in it. Status `2`, an invalid invocation or budgets file,
rejects with an `OnebudgetspecError` carrying the CLI's own message and `exitCode` `2`. A
history call, and `configShow`, resolve only on `0`: `2` (an invalid question or setting) and
`3` (a history that cannot be read) reject the same way.

The binary is, in order: the `binary` option every call takes, then `ONEBUDGETSPEC_BIN`,
then the launcher of the resolved `@onebudgetspec/cli` package. `resolveBinary()` says
which.

The types are generated by `scripts/generate.ts` from the binary's own schema. In the
repository, `just generate` regenerates them and `just lint` fails while they and the
schema part.
