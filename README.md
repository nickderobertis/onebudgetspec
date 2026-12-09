# onebudgetspec

Register measurable budgets in YAML and gate on them. Each budget names a command that
performs the measurement, a unit, a direction and a threshold; `onebudgetspec check` runs
every selected command once and reports the actual value, the budget and the headroom.

It ships as a Rust SDK (`onebudgetspec-core`) and a command line (`onebudgetspec`), with
Python and TypeScript SDKs released beside them at the same version (see [SDKs](#sdks)).

## Principles

- **Measure once.** Each selected budget's command runs exactly once per check. There is
  no retry, repeat or sampling.
- **Report actual, budget and headroom.** Every result carries all three, so even a result
  within budget shows how close it came.
- **Record host conditions beside each result.** The load average, CPU count, available
  memory and any conditions the file declares are recorded with every measurement, so a
  person can judge an extreme circumstance from the result itself.
- **Over budget is a defect, never re-sampled.** An over-budget result fails the check on
  any host. It is never re-run until it passes.
- **No baselines.** A budget is the threshold written in the file, not a comparison with an
  earlier run.

## Install

```sh
pip install onebudgetspec-cli         # or: uvx --from onebudgetspec-cli onebudgetspec
npm install --save-dev @onebudgetspec/cli
cargo install onebudgetspec
```

Each installs a native binary for Linux and Windows, on x86_64 and aarch64, and for macOS on
Apple Silicon (aarch64). Intel macOS is no longer supported; `cargo install` still builds there.

## The budgets file

A file named `budgets.yaml`:

```yaml
schema_version: 1
conditions:            # optional; recorded beside every result measured from this file
  - name: dispatches   # ^[a-z][a-z0-9_]*$, unique, never load1, cpus or mem_available_mib
    command: ["bash", "scripts/count-dispatches.sh"]  # run once per file per check; trimmed stdout recorded
budgets:
  - id: gate-time      # ^[a-z][a-z0-9-]*$, unique across every file one discovery finds
    description: "Wall clock of the full gate"  # optional
    labels: [ci]       # optional free tags, for selecting a subset
    measure: reported  # elapsed | reported
    command: ["bash", "scripts/budget-gate-time.sh"]  # argv, no shell, run from this file's directory
    unit: seconds      # a free label; `elapsed` requires seconds
    direction: max     # max: within when actual <= threshold; min: within when actual >= threshold
    threshold: 1800    # finite and non-negative
    timeout_seconds: 3600  # optional; past it the measurement is an error
```

Unknown keys are refused at every level, naming the key and the file.

A `command` is an argv run with no shell, from the directory holding its file; a program
named by a relative path with more than one component is found from that directory too. On
Linux and macOS an executable script may be named directly, by its `#!` line. Windows reads
no `#!` line, and a bare name there resolves only to `<name>.exe`, so a script measured
on Windows names its interpreter in the command, as in
`["bash", "scripts/budget-gate-time.sh"]`, `["node", "measure.js"]` or
`["python", "measure.py"]`; that form runs on every platform. A `timeout_seconds` ends
everything the command started: its process group on Linux and macOS, its Job Object on
Windows. A failed command is described by its exit status, which on Windows is the exit code
(in hexadecimal, such as `0xC0000005`, when it is a crash's NTSTATUS); on Linux and macOS a
command ended by a signal is described by that signal. `load1` is unknown (`null`) on
Windows, which has no load average, and `mem_available_mib` is unknown on macOS.

**`elapsed`** times the command's wall clock; a non-zero exit is an error. **`reported`**
sets `ONEBUDGETSPEC_RESULT` to the path of a fresh, empty file, and the command writes one
JSON object there and exits 0:

```json
{"value": 1395.0, "detail": "optional text", "conditions": {"runner": "large"}}
```

`detail` and `conditions` are optional. A `reported` command that exits 0 having written
nothing, only whitespace, text that is not JSON, or an object without a numeric `value` gets
verdict `error`, and that result's `id` names the budget, so a measurement need not check
that it wrote its result. Returned conditions are recorded in that result's
host conditions only; a returned name equal to a declared condition, `load1`, `cpus` or
`mem_available_mib` makes the measurement an error rather than replacing a sampled value.
A command's own stdout and stderr never go into a report on stdout, with one exception:
when a budget's command exits non-zero, is ended by a signal or its timeout, or exits 0
with a result that cannot be read, its result's `error` states that (for an unreadable
result, why it could not be read and then the exit status), followed by `; its stderr: `
and the tail of what the command wrote there. That tail is decoded lossily, each line
trimmed, blank lines dropped, the rest joined by ` | ` and other control characters made
spaces, and it is bounded to at most the last 1000 characters, after a leading `…` when
anything was cut. A command that wrote nothing but whitespace there gets no such suffix;
a command that succeeds is reported without its stderr. A failing condition command is
still recorded as `unknown`, and the same reason appears on the line onebudgetspec prints
to stderr for it.

By default `check` captures every command's output, conditions' included, rather than
printing it, and keeps only the last 4000 bytes of each stream, so a command printing
without end costs no more memory than a quiet one. While it measures, stderr gets one line
per budget, `onebudgetspec: measuring <id> (<n>/<total>)`, and every 30 seconds
(`--still-measuring-every SECONDS`) `onebudgetspec: still measuring <id> after <s>s` while
a measurement runs, so a slow one never looks hung. After the report, stderr gets, for each
`over` or `error` budget only, `onebudgetspec: output of <verdict> budget <id> (<file>):`
and the last 20 lines of each stream its command wrote, under a line saying how many earlier
bytes were left out when any were. `--stream-output` instead copies every command's stdout
and stderr to stderr live as it arrives, for every budget, and prints no progress lines or
tails.

Every budget's command, `elapsed` and `reported` alike, runs with `ONEBUDGETSPEC_BUDGET_ID`
set to its budget's `id`; a condition's command, which belongs to no budget, runs without
it. One generic runner can therefore serve every budget of a file, choosing what to measure
by that variable, with no list of ids of its own.

Each SDK writes a `reported` result for a measurement written in its language:

| SDK | Reporter |
| --- | --- |
| Rust | `onebudgetspec_core::report(value: f64, detail: Option<&str>) -> std::io::Result<bool>` |
| Python | `onebudgetspec_sdk.report(value: float, detail: str \| None = None) -> bool` |
| TypeScript | `report(value: number, detail?: string): boolean` from `@onebudgetspec/sdk`, synchronous |

When `ONEBUDGETSPEC_RESULT` is set and non-empty, each replaces the contents of the file it
names with one JSON object, `{"value": value}` plus `"detail": detail` when a detail is
given, and returns true. When it is unset or empty, each writes nothing and returns false,
so a test that measures behaves the same outside a check. A non-finite value is refused
without writing anything: Rust returns an `Err` of kind `InvalidInput`, Python raises
`ValueError` and TypeScript throws `RangeError`. A failed write is Rust's `Err`, Python's
`OSError` or a thrown error in TypeScript. No reporter reads a budgets file or compares the
value with a threshold: `onebudgetspec check` is the only judge. A command that returns
`conditions` writes its result itself, as above.

```python
from onebudgetspec_sdk import report

report(len(recorded_requests), detail="one sync of the recorded fixture")
```

## The command line

```sh
onebudgetspec check [PATH]... [--id ID]... [--label LABEL]... [--exclude-label LABEL]... [--recursive] [--save-results FILE] [--stream-output | --still-measuring-every SECONDS]
onebudgetspec check --subjects FILE|- [--id ID]... [--label LABEL]... [--exclude-label LABEL]... [--recursive] [--over-only] [--stream-output | --still-measuring-every SECONDS]
onebudgetspec report --input FILE [--reporter PROGRAM --destination D --key K]
onebudgetspec validate [PATH]... [--recursive]
onebudgetspec list [PATH]... [--id ID]... [--label LABEL]... [--exclude-label LABEL]... [--recursive]
onebudgetspec schema
```

With no PATH, `./budgets.yaml` is read. `--recursive` searches a directory for files named
`budgets.yaml`, honouring `.gitignore`. Every verb takes `--output text|json` (`--json` for
short). `schema` prints the JSON Schema bundle for the budgets file, the reports, the
subjects document and its answer.

Text output opens with the verdict, then every `over` and `error` budget with its value, its
limit with direction and how far over it is, or its error, before anything else. One block
per result follows, in file order: a line opening with its verdict, then the budget, its
value, its limit and the distance from it in the budget's unit; then its host readings
(load, CPUs, available memory and conditions); then, for an `over` or `error` result only,
its `detail`, indented by four spaces and cut to its first 10 lines of at most 200
characters, with one line saying how much was left out when anything was. `--json` and
`--save-results` hold every result's whole detail.

```text
check failed: 2 of 3 budgets fail it (1 over, 1 error)
  over   example-score: 87 score, min 88 score, 1 score short
  error  broken: node exited with status 127; its stderr: hyperfine: command not found

within gate-time: 1,395 seconds, max 1,800 seconds, 405 seconds under
  host: load 2.10 on 8 CPUs, 5,120 MiB available; dispatches=3

over   example-score: 87 score, min 88 score, 1 score short
  host: load 2.10 on 8 CPUs, 5,120 MiB available; dispatches=3
    reviewer score: 87 of 88
    lowest section: install, 61

error  broken: node exited with status 127; its stderr: hyperfine: command not found
  host: load 2.10 on 8 CPUs, 5,120 MiB available; dispatches=3
```

Every text output, `check`'s, `check --subjects`' and `report`'s, writes a figure the same
way: a whole value whole (`87`, `1`), any other with thousands separators from 100, one
decimal from 10 and two below.

`check --save-results FILE` also writes the JSON document `--output json` prints to `FILE`,
whichever output format is chosen and whatever the verdict, measurement errors included;
what `check` prints and its exit status stay the same. Missing parent directories are
created and the write is atomic (a temporary file beside `FILE`, then a rename). An invalid
invocation or budgets file writes nothing.

### Checking each subject apart

`check --subjects FILE` checks one selection once per **subject** — a change, a commit, a
deployment, anything measured separately — each in its own directory and environment, and
answers per subject in one document. `--subjects -` reads the document from stdin. The
subjects document (the `subjects` root of `onebudgetspec schema`, `schema_version` `1`):

```json
{
  "schema_version": 1,
  "subjects": [
    {
      "id": "change-1842",
      "directory": "checkouts/change-1842",
      "env": { "DELIVERY_RUN": "run-7" },
      "files": ["budgets.yaml"],
      "context": { "title": "anything, echoed back" }
    }
  ]
}
```

For each subject, in order, the budgets files `files` names (`["budgets.yaml"]` when
omitted; with `--recursive`, a directory is searched) are read relative to its
`directory` (itself relative to the working directory), the selection is applied, and
each selected budget is measured exactly as `check` measures one, except that every
command, conditions included, runs from the subject's `directory` (a nested
`files: ["nested/budgets.yaml"]` still runs from the subject's directory, and a relative
program is found from it), with the subject's `env` added to the inherited environment. `id` is the caller's key, non-empty and unique in the
document; `context` is any JSON, echoed back (null when omitted). Each subject names its
own files, so no PATH is given beside `--subjects`, and `--save-results` is refused with it.

The answer (`--json`; the `subjects-report` root, `schema_version` `1`):

```json
{
  "schema_version": 1,
  "subjects": [{ "id": "change-1842", "context": { "title": "anything, echoed back" }, "report": { "schema_version": 1, "results": [] } }],
  "unanswered": [{ "id": "change-1850", "context": null, "reason": "checkouts/change-1850/budgets.yaml: no such file or directory" }]
}
```

Each `report` is the check report `check --json` prints, unchanged. A subject whose
directory or a budgets file cannot be read or is invalid, or whose selection keeps none of
its budgets (an `--id` it does not register included), is not checked: it goes under
`unanswered` with its `reason`, and every other subject is still checked. `--over-only`
keeps only the results whose verdict is `over`. The text output opens as `check`'s does,
over every subject: the verdict, then every `over` and `error` budget with its subject,
value and limit (`  over   gate-runs in subject change-b: 7 runs, max 5 runs, 2 runs
over`). Then each subject prints `subject <id>: <counts>` and its results as `check` prints
them, indented by two spaces, and each unanswered subject `subject <id>: unanswered —
<reason>`. `--output markdown` opens the same way, under a `# Budget check failed` or
`# Budget check passed` heading, then renders one section per subject, each a table of its
results (verdict, budget, value, limit, and distance from it or the error), then one
listing the unanswered subjects.

The exit status is the table's below over every subject's results, taken before
`--over-only` filters them: `0` when every result is within, `1` when any is over and none
errored, `3` when any errored, and `2`, with nothing run, for an invalid or unreadable
document. An unanswered subject holds no result, so it changes none of them.

A saved `BudgetRun` may carry `result_notes`, a list of `{file, id, note}` with at most one
note per catalog budget. A note naming no catalog budget or holding only whitespace makes
the run invalid.

`onebudgetspec report --input FILE` prints a saved comparison as plain text for a log, with
no Markdown, HTML or terminal escapes (`onebudgetspec_core::render_text` gives the same
text). Its first line says whether the check failed or passed, by the same rule as the exit
status: a budget carrying a label in the saved `enforcement_exclude_labels` is report-only
and never fails it. The next lines name each enforced budget failing it, with its value
against its limit or its measurement error. Under a heading saying none of them fails the
check come the report-only failures, the budgets that moved against the base by at least
one SD (each its current value against the base mean and SD, then the move in its unit and
in SDs, and in percent only where the mean is further than one SD from zero), the budgets
not measured this run, and the baseline notes of measured budgets, such as baseline samples
missing. The run and the diagnostics close it.

```text
Budget check failed: 1 of 3 enforced budgets fails it.
  example-score: 87 score, min 88 score, 1 score short

2 enforced and 20 report-only budgets within their limits.

Report-only and informational; none of these fails the check:
  Report-only failures (1):
    example-lint-seconds: measurement failed: cannot run hyperfine: No such file or directory (os error 2)
  Moved against the base by at least one SD (20):
    example-cache-misses: 1 misses against base mean 0.05 misses, SD 0.22 misses: +0.95 misses, +4.25 SD
    example-step-01-seconds: 12.3 seconds against base mean 11.1 seconds, SD 0.74 seconds: +1.18 seconds, +1.59 SD, +10.6%
    ...
  Baseline notes (2):
    example-coverage-percent: 84.2 percent, min 80 percent, 4.20 percent above; baseline note: coverage input coverage/lcov.info missing (2 of 20 baseline samples)
    ...

Run: example/widgets head ccccccc, run run-200 attempt 1, https://ci.example.test/example/widgets/runs/200
Diagnostics:
  baseline: 20 base commits, 01bbbbb … 20bbbbb
```

`onebudgetspec report --input FILE --output markdown` renders a saved comparison for a
narrow screen, as the pull-request comment. A summary line comes first: how many rows need attention, how many are
within budget and how many were not measured, then the head and the run. Below it are
three sections. *Needs attention* is open and holds every `over` row, every `error` on an
enforced budget and every flagged row, with a Reason such as `Over limit`, `Error` or
`Flagged +2.5 SD`. *Within budget* is collapsed. *Details* is collapsed too, and holds the
rows that were not measured, why figures are missing, each row's note and every
diagnostic. No row carries a pass or fail mark; the section it sits in says which. A
standing comment adds a collapsed *Flags on earlier heads* section after Details.

| Exit | Meaning |
| ---- | ------- |
| 0 | every selected budget is within |
| 1 | at least one is over, and none errored |
| 2 | the invocation or a file is invalid; nothing was run (the reason is on stderr) |
| 3 | at least one measurement errored (its reason is that result's `error`, in the report), or the report could not be written or the `--save-results` file could not be saved (that reason is on stderr) |

The npm launcher adds three of its own, each with the reason on stderr: `64` on a platform
no carrier is published for (Intel macOS among them, said so by name), `69` when the carrier package is missing or its binary
cannot run, and `70` when the binary was ended by a signal.

## SDKs

Three SDKs, released at the binary's version. The Rust SDK is the engine itself; the Python
and TypeScript SDKs run the `onebudgetspec` binary once per call, parse the JSON it prints,
and return the reports as types generated from `onebudgetspec schema`, so they never drift
from it.

| | Rust | Python | TypeScript |
| --- | --- | --- | --- |
| Package | `onebudgetspec-core` (crates.io) | `onebudgetspec-sdk` (PyPI), imported as `onebudgetspec_sdk` | `@onebudgetspec/sdk` (npm) |
| Install | `cargo add onebudgetspec-core` | `pip install onebudgetspec-sdk`, which installs `onebudgetspec-cli` at the same version | `npm install @onebudgetspec/sdk`, which installs its optional dependency `@onebudgetspec/cli` at the same version |
| Calls | `load(paths, recursive)`, then `.select(&Selection)` and `.check()` or `.list_report()`, or `.all().list_report()` to validate; `Subjects::from_json(bytes)`, then `check_subjects(&subjects, &Selection, recursive) -> SubjectsReport`; `.check_with(CommandOutput)` and `check_subjects_with(..., CommandOutput)` to capture commands' output as the CLI does, returning the tails kept beside the report (`.check()` and `check_subjects` stream it); `compare`, `render_text` and `render_markdown` over saved comparisons; `schema_bundle()`; `report(value, detail)` | `check(paths=None, ids=None, labels=None, exclude_labels=None, recursive=False, cwd=None) -> CheckReport`, `check_subjects(subjects, ids=None, labels=None, exclude_labels=None, recursive=False, over_only=False, cwd=None) -> SubjectsReport`, `validate(paths=None, recursive=False, cwd=None) -> ListReport`, `list_budgets(...)` with `check`'s arguments `-> ListReport`, `schema() -> dict`; `report(value, detail=None) -> bool`, which runs no binary | `check({paths, ids, labels, excludeLabels, recursive, cwd})`, `checkSubjects({subjects, ids, labels, excludeLabels, recursive, overOnly, cwd})`, `validate({paths, recursive, cwd})`, `listBudgets({paths, ids, labels, excludeLabels, recursive, cwd})`, `schema()`, each a promise of the generated type; `report(value, detail)`, synchronous, which runs no binary |
| Binary | none: it measures in process | the `binary=` argument, then `ONEBUDGETSPEC_BIN`, then the `onebudgetspec` the `onebudgetspec-cli` wheel installed (`Scripts\onebudgetspec.exe` on Windows), then `onebudgetspec` on `PATH` (`onebudgetspec.exe` on Windows) | the `binary` option, then `ONEBUDGETSPEC_BIN`, then the launcher of the resolved `@onebudgetspec/cli` package |
| Tests and journeys it owes | `crates/onebudgetspec-core/tests/api.rs`, `crates/onebudgetspec-core/tests/schema.rs`, `crates/onebudgetspec-core/tests/subjects.rs` (`check_subjects`), `crates/onebudgetspec-core/tests/render_text.rs` (`render_text`), and every CLI journey and conformance case, which drive it through the binary; `crates/onebudgetspec-e2e/tests/journeys/rust_report.rs` (`report`) | `sdks/python/tests/test_conformance.py` (every conformance case through `check`, `list_budgets` and `validate`), `sdks/python/tests/test_binary.py` (resolution order and refusals), `sdks/python/tests/test_generate.py` (the model generator), `sdks/python/tests/test_report.py` (`report`), `sdks/python/tests/test_subjects.py` (`check_subjects`), and the packaging journey `crates/onebudgetspec-packaging-e2e/tests/packaging/sdk_python.rs` | `sdks/typescript/tests/conformance.test.ts`, `sdks/typescript/tests/binary.test.ts`, `sdks/typescript/tests/errors.test.ts`, `sdks/typescript/tests/generator.test.ts`, `sdks/typescript/tests/report.test.ts` and `sdks/typescript/tests/subjects.test.ts` (the same concerns), and the packaging journey `crates/onebudgetspec-packaging-e2e/tests/packaging/sdk_typescript.rs` |

In Python and TypeScript, exit statuses `0`, `1` and `3` return the report, since the
verdicts are in it; status `2` (an invalid invocation or budgets file) raises
`OnebudgetspecError` (Python) or rejects with it (TypeScript), carrying the CLI's own
message and `exit_code`/`exitCode` `2`.

```python
from onebudgetspec_sdk import check

report = check(labels=["api"], exclude_labels=["slow"], cwd="services")
for result in report.results:
    print(result.id, result.verdict, result.actual, result.headroom, result.host.conditions)
```

```ts
import { check } from "@onebudgetspec/sdk";

const report = await check({ labels: ["api"], excludeLabels: ["slow"], cwd: "services" });
for (const result of report.results) {
  console.log(result.id, result.verdict, result.actual, result.headroom, result.host.conditions);
}
```

## Nesting budgets files

Each project registers its own budgets beside its code, and only the budgets a change can
affect run; the budgets that must always be checked go in the root file. With Nx as the
worked example, a repository lays them out as:

```text
budgets.yaml                         # always checked
services/api/budgets.yaml            # checked when services/api is affected
services/api/budgets/measure.mjs     # the one runner of the file's reported budgets
services/api/budgets/fixtures/       # seeded pages only one budget reads
services/api/tests/sync.test.mjs     # an existing test that also records telemetry
services/api/project.json
```

A `budgets.yaml` sits at the root of the smallest tree that holds everything specific to
its measurements: the commands it names, the tests they run, and fixtures only its budgets
use. Its measurements may call shared code anywhere else, such as a common test harness,
the code under measurement, or a fixture other tests use too; only something that exists
solely to serve one of its budgets must not live outside that tree. Here
`services/api/budgets/fixtures/pages.json`, which only the API's budgets read, belongs under
`services/api`, while the `libs/http-client` they measure and the `tools/test-harness` every
project's tests share stay where they are.

Prefer measuring where a test already exercises the behaviour. An existing test records the
budget's figure as temporary telemetry during its normal run, written to a test output that
is never committed, and the budget's command only analyses that data and reports it. A
standalone measurement is for a behaviour no existing test exercises, or one whose
recording there would cost more than measuring it on its own. Here the API's sync test
already replays recorded traffic, so it records each upstream request it makes, and
`api-requests-per-sync` counts them; no test pages through results, so
`api-queries-per-page` measures on its own.

A budget's `command` runs its measurement or analysis directly, or through one generic
runner that reads `ONEBUDGETSPEC_BUDGET_ID`, never through a wrapper script per budget:

```yaml title="services/api/budgets.yaml"
schema_version: 1
budgets:
  - id: api-cold-start
    description: "Seconds from process start to the first healthy response"
    labels: [host]
    measure: elapsed
    command: ["node", "budgets/start-and-probe.mjs"]
    unit: seconds
    direction: max
    threshold: 2
    timeout_seconds: 30
  - id: api-requests-per-sync
    description: "Upstream requests one sync of the recorded fixture makes"
    measure: reported
    command: ["node", "budgets/measure.mjs"]
    unit: requests
    direction: max
    threshold: 40
  - id: api-queries-per-page
    description: "Database queries one page of results makes"
    measure: reported
    command: ["node", "budgets/measure.mjs"]
    unit: queries
    direction: max
    threshold: 3
```

```js title="services/api/budgets/measure.mjs"
import { readFile } from "node:fs/promises";
import { report } from "@onebudgetspec/sdk";
import { queriesPerPage } from "./queries-per-page.mjs";

const measurements = {
  // Analyses what tests/sync.test.mjs recorded; a missing recording fails the budget.
  "api-requests-per-sync": async () => {
    const requests = JSON.parse(await readFile("dist/telemetry/sync-requests.json", "utf8"));
    if (!Array.isArray(requests)) throw new Error("sync-requests.json is not an array");
    return { value: requests.length, detail: "upstream requests one sync made" };
  },
  // No existing test pages through results, so this one measures on its own.
  "api-queries-per-page": queriesPerPage,
};
const id = process.env.ONEBUDGETSPEC_BUDGET_ID;
if (!Object.hasOwn(measurements, id)) throw new Error(`no measurement for budget ${id}`);
const { value, detail } = await measurements[id]();
report(value, detail);
```

Whether a budget's check can be cached depends on how it is measured:

- **A deterministic `reported` budget is cacheable**: one whose figure depends only on code
  and fixtures, such as requests counted against recorded traffic. Its cache key covers its
  budgets file's tree (the project root), the production sources of the code it measures
  (in Nx, `^production`, or the named dependency's inputs), and the onebudgetspec version
  (the lockfile entry that pins it). One that analyses a test's telemetry depends on that
  test and takes the telemetry it wrote as an input too.
- **An `elapsed` budget is not cacheable**, and neither is any budget that reads the host:
  its load, the clock, the network or a credential. Label those budgets, here `host`, and
  check them in a target that is never cached.

So `services/api/project.json` checks its deterministic budgets in a cached `budgets`
target, after the test that records their telemetry, and the rest in an uncached one:

```json
{
  "targets": {
    "test": {
      "command": "node --test services/api/tests",
      "outputs": ["{projectRoot}/dist/telemetry"]
    },
    "budgets": {
      "command": "onebudgetspec check services/api/budgets.yaml --exclude-label host",
      "dependsOn": ["test"],
      "cache": true,
      "inputs": [
        "{projectRoot}/**/*",
        "^production",
        { "dependentTasksOutputFiles": "**/telemetry/*.json" },
        { "externalDependencies": ["@onebudgetspec/cli"] }
      ]
    },
    "budgets-host": {
      "command": "onebudgetspec check services/api/budgets.yaml --label host",
      "cache": false
    }
  }
}
```

and runs them for the affected projects only:

```sh
nx affected -t budgets budgets-host
```

The root file holds what every change must stay within:

```yaml title="budgets.yaml"
schema_version: 1
conditions:
  - name: runner
    command: ["node", "-p", "process.arch"]
budgets:
  - id: gate-time
    description: "Wall clock of the full gate"
    measure: elapsed
    command: ["just", "check"]
    unit: seconds
    direction: max
    threshold: 1800
    timeout_seconds: 3600
```

checked on every change with `onebudgetspec check budgets.yaml`. To check every file at
once, `onebudgetspec check --recursive .` discovers both.

## Licence

MIT
