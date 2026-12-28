# onebudgetspec

Register measurable budgets in YAML and gate on them. Each budget names a command that
performs the measurement, a unit, a direction and a threshold; `onebudgetspec check` runs
every selected command once and reports the actual value, the budget and the headroom.

It ships as a Rust SDK (`onebudgetspec-core`) and a command line (`onebudgetspec`), with
Python and TypeScript SDKs released beside them at the same version (see [SDKs](#sdks)).

## Principles

- **Measure once.** Each selected budget's command runs exactly once per check. There is
  no retry or repeat. A measurement that takes several samples itself hands them over beside
  its one judged value (see [Samples, times and links](#samples-times-and-links)). The
  [history](#history) only reads results already saved; it never measures again.
- **Report actual, budget and headroom.** Every result carries all three, so even a result
  within budget shows how close it came.
- **Record host conditions beside each result.** The load average, CPU count, available
  memory and any conditions the file declares are recorded with every measurement, so a
  person can judge an extreme circumstance from the result itself.
- **Over budget is a defect, never re-sampled.** An over-budget result fails the check on
  any host. It is never re-run until it passes.
- **No baselines.** A budget is the threshold written in the file, not a comparison with an
  earlier run. A budget's [history](#history) informs: it flags, ranks and follows
  regressions, and never decides a verdict or an exit status.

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
    link: {url: "https://ci.example.test/gate", label: Gate runs}  # optional; http or https
  - id: free-cache-gib
    measure: reported
    command: ["node", "scripts/free-cache.mjs"]
    unit: gib
    direction: min
    threshold: 20
    commit_related: false  # optional, default true: no commit causes this figure
```

Unknown keys are refused at every level, naming the key and the file. A budget's `link`
opens something other than its commit and time, such as a dashboard or a report: an http or
https `url` of at most 2,048 characters and a `label` of at most 40. Any other address is
refused, naming the budget and the scheme. `commit_related: false` marks a figure that no
commit causes, such as the free cache space of the host it runs on. Earlier releases refuse both
keys.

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
{"value": 1395.0, "detail": "optional text", "conditions": {"runner": "large"},
 "samples": [1410.0, 1380.0, 1395.0], "measured_at": "2026-03-04T05:06:07Z",
 "link": {"url": "https://dashboards.example.test/p95", "label": "Dashboard"}}
```

`detail`, `conditions`, `samples`, `measured_at` and `link` are optional (see
[Samples, times and links](#samples-times-and-links)). A `reported` command that exits 0 having written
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
| Rust | `onebudgetspec_core::report(value: f64, detail: Option<&str>) -> std::io::Result<bool>`, or `Report::new(value).detail(..).samples(..).measured_at(..).link(url, label).send()` |
| Python | `onebudgetspec_sdk.report(value: float, detail: str \| None = None, *, samples=None, measured_at=None, link=None) -> bool` |
| TypeScript | `report(value: number, detail?: string, {samples?, measuredAt?, link?}): boolean` from `@onebudgetspec/sdk`, synchronous |

When `ONEBUDGETSPEC_RESULT` is set and non-empty, each replaces the contents of the file it
names with one JSON object, `{"value": value}` plus `"detail": detail` when a detail is
given and each of `samples`, `measured_at` and `link` that is given, and returns true. Called
with a value and a detail alone, each writes exactly what earlier releases wrote. When it is unset or empty, each writes nothing and returns false,
so a test that measures behaves the same outside a check. A non-finite value is refused
without writing anything, and so are a non-finite sample, a time without a timezone and a
link that is not http or https, named by its scheme: Rust returns an `Err` of kind
`InvalidInput`, Python raises `ValueError` and TypeScript throws `RangeError`. A failed write is Rust's `Err`, Python's
`OSError` or a thrown error in TypeScript. No reporter reads a budgets file or compares the
value with a threshold: `onebudgetspec check` is the only judge. A command that returns
`conditions` writes its result itself, as above.

```python
from onebudgetspec_sdk import report

report(len(recorded_requests), detail="one sync of the recorded fixture")
```

### Samples, times and links

A `reported` result may carry `samples`, every sample the measurement took, in its order,
such as the repeated runs a benchmark already makes. `value` stays the one figure judged,
whatever the samples say; it is the command's to choose, as a median or a best run. Every
sample is kept in the report, so another summary of them can be drawn later without
measuring again. onebudgetspec itself still runs each command once. A measurement's *sample
range* is its smallest to its largest sample; it says nothing about how the samples are
distributed.

A command that reads recorded telemetry, such as an analysis of what a test wrote, starts and
ends when it reads, and a build cache that replays the test replays the telemetry too, so its
`started_at` and `ended_at` cannot show when the figure was really taken. Such a command
states `measured_at`, the RFC 3339 time the figure was taken.

`link` is `{"url", "label"}`, an http or https address of this measurement's own, such as
the run of a tool that measured it; it wins over the budget's `link`. Where neither gives
one, there is none. A result without any of them is written exactly as earlier releases
wrote it. Earlier releases refuse a result that has them; in this one, the Rust SDK's
`CheckReport` reads it and leaves them out, and `onebudgetspec_core::measured` keeps them.

### Figures measured elsewhere

`onebudgetspec record [PATH]... --figures FILE|- [--save-results OUT]` turns figures taken
by another tool into the ordinary check report against the budgets file, running no command,
so a custom measurement enters a saved report the same way a checked one does:

```json
{"figures": [{"id": "lighthouse-score", "value": 91, "samples": [90, 93, 91],
  "measured_at": "2026-03-04T05:06:07Z",
  "link": {"url": "https://lighthouse.example.test/run/1", "label": "Lighthouse"},
  "detail": "median of 3"}]}
```

Each figure is judged against the budget with its `id` exactly as `check` judges a measured
value, and printed and saved as `check`'s report is, in file order, with its exit status. A
figure naming no budget, a second figure for one budget, a value or sample that is not a
finite number, a time that is not RFC 3339 and a link that is not http or https are each
refused with `2`, naming the figure, and nothing is recorded. The Rust SDK records the same
with `SelectedBudgets::record_measured`, the SDKs with `record`. The document is the
`figures` root of `onebudgetspec schema`.
## The command line

```sh
onebudgetspec check [PATH]... [--id ID]... [--label LABEL]... [--exclude-label LABEL]... [--recursive] [--save-results FILE] [--stream-output | --still-measuring-every SECONDS] [--record] [--when-load-below LOAD [--wait-at-most SECONDS]]
onebudgetspec check --subjects FILE|- [--id ID]... [--label LABEL]... [--exclude-label LABEL]... [--recursive] [--over-only] [--stream-output | --still-measuring-every SECONDS]
onebudgetspec report --input FILE [--reporter PROGRAM --destination D --key K]
onebudgetspec record [PATH]... [--recursive] --figures FILE|- [--save-results FILE] [--record]
onebudgetspec history refresh [--unit REPOSITORY]...
onebudgetspec history roll --unit REPOSITORY --run FILE [--filled FILE]... --out DIR
onebudgetspec history list [--unit REPOSITORY]... [--path PATH] [--label LABEL]... [--search TEXT] [--state STATE]... [--sort change|name] [--limit N] [--cursor C] [--since DATE] [--until DATE] [--refresh]
onebudgetspec history tree --unit REPOSITORY [--path PATH] [--label LABEL]... [--search TEXT] [--since DATE] [--until DATE] [--refresh]
onebudgetspec history budget --unit REPOSITORY ID [--file FILE] [--since DATE] [--until DATE] [--refresh]
onebudgetspec history shifts [--unit REPOSITORY]... [--since DATE] [--until DATE] [--refresh]
onebudgetspec history change --unit REPOSITORY REF [--head SHA] [--commit SHA] [--search TEXT] [--state STATE]... [--sort change|name] [--limit N] [--cursor C] [--refresh]
onebudgetspec history export --out DIR [--unit REPOSITORY]... [--change UNIT:REF[:HEAD]]... [--refresh]
onebudgetspec validate [PATH]... [--recursive]
onebudgetspec list [PATH]... [--id ID]... [--label LABEL]... [--exclude-label LABEL]... [--recursive]
onebudgetspec config show [--unit REPOSITORY]
onebudgetspec schema
```

Every verb also takes `--set PATH=VALUE` (repeatable) and `--config FILE` (see
[Settings](#settings)).

With no PATH, `./budgets.yaml` is read. `--recursive` searches a directory for files named
`budgets.yaml`, honouring `.gitignore`. Every verb but `history refresh` takes
`--output text|json` (`--json` for short); `history refresh` prints text only and refuses
`--json` and `--output json` with exit 2. `schema` prints the JSON Schema bundle for the budgets file, the reports, the
subjects document and its answer, the figures document, `config show`'s answer, the update a base push
saves (`history-update`, which `history roll --json` prints) and the history's answers (`history-list`, `history-tree`, `history-budget`, `history-shifts`,
`history-change`, `history-index` and `history-unavailable`, which `history budget --json`
prints, exiting 2, for a repository whose history is unavailable).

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
the run invalid. It may also carry `analysis`, the [settings](#settings) its project file
stated when it measured (the file `--config` names, where one is given); a flag, a variable
and the user file are never saved in it. Its catalog's budgets carry their `commit_related`
and `link`, and its results their `samples`, `measured_at` and `link`, each only where given.

`onebudgetspec report --input FILE` prints a saved comparison as plain text for a log, with
no Markdown, HTML or terminal escapes (`onebudgetspec_core::render_text` gives the same
text). Its first line says whether the check failed or passed, by the same rule as the exit
status: a budget carrying a label in the saved `enforcement_exclude_labels` is report-only
and never fails it. The next lines name each enforced budget failing it, with its value
against its limit or its measurement error. Under a heading saying none of them fails the
check come the report-only failures, the flagged budgets, the budgets not measured this run,
and the baseline notes of measured budgets, such as baseline samples missing; then those a
loosened limit accepted, those measured differently from the base or with no expected range,
the regressions open on the base, and the results that state their own time or a link. The
run, with when it measured, and the diagnostics close it.

A row is *flagged* when its result is adverse and outside the expected range of its budget's
newest baseline step, judged by the whole saved history and the [settings](#settings), as
the history judges every new result: not one standard deviation from the last 20 commits.
Each flag states the range it was judged against, in the budget's unit, and how many commits
it came from, and its change from that step as its amount, its relative change (to one
decimal under 1%) and its size in standard deviations, written with σ. The mean, percentage
and deviation of the last commits beside it are labelled with how many commits they cover. A
result its own change's loosened limit takes in, one measured differently from the base, and
a budget whose figure commits do not cause (`commit_related: false`) are never flagged.
Verdicts and the exit status never depend on a flag.

A comparison input saved by `MeasuredInput::from_history` carries its judgement in
`analysis`: the settings in force and, for each budget, the step it was judged against, the
limits a loosening accepted it under, what it measures differently, and its regression,
whole; and the budgets the change no longer declares while they were worse. A replay shows
that judgement and never judges again: where the settings in force differ, the report says
so and names the ones it was made with. An input saved without regression details, as every
earlier release wrote, is judged where it is replayed from the runs it holds, and the report
says once that those details were not saved.

```text
Budget check failed: 1 of 3 enforced budgets fails it.
  example-score: 87 score, min 88 score, 1 score short

2 enforced and 20 report-only budgets within their limits.

Report-only and informational; none of these fails the check:
  Report-only failures (1):
    example-lint-seconds: measurement failed: cannot run hyperfine: No such file or directory (os error 2)
  Outside the expected range (1):
    example-cache-misses: 1 misses; expected -0.73 to 0.83 misses, from 20 commits · +0.95 misses (+1900%), 4.2σ; vs last 20 commits: mean 0.05 misses, SD 0.22 misses, +4.25 SD, +1,900%
  Baseline notes (2):
    example-coverage-percent: 84.2 percent, min 80 percent, 4.20 percent above; baseline note: coverage input coverage/lcov.info missing (2 of 20 baseline samples)
    ...

Run: example/widgets head ccccccc, run run-200 attempt 1, measured 2026-11-30 12:00 UTC, https://ci.example.test/example/widgets/runs/200
Diagnostics:
  baseline: 20 base commits, 01bbbbb … 20bbbbb
  Regression details were not saved with this comparison, so what it shows of them may be incomplete.
```

`onebudgetspec report --input FILE --output markdown` renders a saved comparison for a
narrow screen, as the pull-request comment. A summary line comes first: how many rows need attention, how many are
within budget and how many were not measured, then the head, the run and when it measured.
Below it are three sections. *Needs attention* is open and holds every `over` row, every
`error` on an enforced budget and every flagged row, with a Reason such as `Over limit`,
`Error` or `Outside expected range`; each row shows its own time and link where it has them,
and each flagged one its expected range, move and σ. *Within budget* is collapsed. The
regressions open on the base follow, as `worse since abc1234, by +2.1 s (+18%), 4.4σ`, with
those a change of measurement or a removed budget ends. *Details* is collapsed too, and holds the
rows that were not measured, why figures are missing, each row's note and every
diagnostic. No row carries a pass or fail mark; the section it sits in says which. A
standing comment adds a collapsed *Flags on earlier heads* section after Details.

| Exit | Meaning |
| ---- | ------- |
| 0 | every selected budget is within |
| 1 | at least one is over, and none errored |
| 2 | the invocation or a file is invalid; nothing was run (the reason is on stderr) |
| 3 | at least one measurement errored (its reason is that result's `error`, in the report), or the report could not be written, the `--save-results` file could not be saved or the `--record` run could not be recorded, `history roll` could not list, fetch or write, or `history refresh` or a `history` question could not fetch (that reason is on stderr) |
| 4 | `--when-load-below` waited as long as `--wait-at-most` allows and the load never fell; nothing was measured or recorded (the load is on stderr) |

The npm launcher adds three of its own, each with the reason on stderr: `64` on a platform
no carrier is published for (Intel macOS among them, said so by name), `69` when the carrier package is missing or its binary
cannot run, and `70` when the binary was ended by a signal.

## Settings

Each setting takes its value from the first layer that states it:

1. **A flag**: `--set PATH=VALUE`, repeatable, as `--set analysis.min_noise_ratio=4`; the
   later of two for one path wins.
2. **The environment**: `ONEBUDGETSPEC_` and the path in capitals, its segments joined by two
   underscores, as `ONEBUDGETSPEC_ANALYSIS__MIN_NOISE_RATIO=4`. An empty variable counts as
   unset.
3. **The project file**: the nearest `onebudgetspec.yaml` from the working directory up.
4. **The user file**: `onebudgetspec/config.yaml` in the user's configuration directory:
   `$XDG_CONFIG_HOME` where it is set to an absolute path, else `%APPDATA%` on Windows,
   `~/Library/Application Support` on macOS and `~/.config` elsewhere.
5. **The default.**

```yaml title="onebudgetspec.yaml"
analysis:
  min_noise_ratio: 4
  min_measurements: 8
```

Mappings merge key by key; a list or single value is replaced whole. A flag's or variable's
value is read as YAML, so `--set 'analysis={confidence: 0.99, min_measurements: 8}'` sets
two keys. `--config FILE`, else `ONEBUDGETSPEC_CONFIG`, names one file read in place of both
files, as the project layer. Every verb resolves the settings before it does anything else,
and an unknown key, a wrong type or a value out of range is refused with `2`, naming the key
and the flag, variable or file that set it. `ONEBUDGETSPEC_RESULT`, `_BUDGET_ID`, `_BIN`,
`_PYTHON` and `ONEBUDGETSPEC_CACHE_DIR` are not settings and keep their own meaning, and an
`ONEBUDGETSPEC_` variable whose name holds no `__` and names no section is not read as one.

`onebudgetspec config show` prints every key, its value and where it came from (`--json`:
the `config-show` root, each key `{value, layer, name?}`, `layer` one of `flag`,
`environment`, `project`, `user` and `default`, and `name` the flag's path, the variable or
the file's name). `config show --unit REPOSITORY` prints the `analysis` that repository's
history is judged by (see [Whose settings](#whose-settings)). `repositories`, `provider`
and `cache` are shown as a settings file states them, every default written out, in JSON:

```text
analysis.min_noise_ratio = 4 (project: onebudgetspec.yaml)
analysis.confidence = 0.997 (default)
analysis.min_measurements = 8 (flag: analysis.min_measurements)
analysis.min_measurements_after = 3 (default)
analysis.noise_floor_percent = 1 (default)
checkpoints.every = 20 (default)
checkpoints.fold_limit = 40 (default)
repositories = [] (default)
provider = ["onebudgetspec-provider"] (default)
cache = {"from":"host"} (default)
```

The `analysis` section holds the numbers a repository's budget history is judged by. They
apply to every budget of the repository; no budget overrides them.

| Key | Default | Meaning | Can it move a rank? |
| --- | --- | --- | --- |
| `min_noise_ratio` | 3 | smallest shift, in multiples of noise; above 0 | yes, by where a step is found |
| `confidence` | 0.997 | of the expected range; between 0 and 1 | no |
| `min_measurements` | 5 | distinct measurements before a budget has a baseline; at least 2 | yes, by where a step is found |
| `min_measurements_after` | 3 | distinct measurements on the new side of a shift; at least 2 | yes, by where a step is found |
| `noise_floor_percent` | 1 | least noise, as a percentage of the mean; above 0 | yes, it divides the change of a budget at the floor |

The `checkpoints` section says how a base branch's history is saved and read as a
checkpoint, the compact history saved now and then, and the base pushes saved after it (see
[Checkpoints](#checkpoints)). A `fold_limit` below `every` is refused, naming both keys and
what set them.

| Key | Default | Meaning |
| --- | --- | --- |
| `every` | 20 | how many base commits apart a checkpoint is written; at least 1; `history roll` reads it |
| `fold_limit` | 40 | the most base pushes after the newest checkpoint a reader folds; at least 1 and never below `every` |

## History

A budget's history is its saved results over its repository's base branch. Measure them on
a consistent system, such as a pinned CI runner: every measurement has its own noise, and a
steady machine keeps it small, so a real change stands out from it sooner. There are two
places to keep them.

- **CI**, the default: every run saves its own results (`budget-run.json`, beside the
  20-commit `rolling-history.json`) as one artifact, and each base push's saves what the
  branch's history has gained since its last checkpoint as another,
  `budget-history-rolling` (see [Checkpoints](#checkpoints)).
- **A folder on one quiet host**, for somebody with no CI: `check --record` (or
  `record --record`) appends each finished run to the folder, and `--when-load-below N`
  measures only once the host's 1-minute load is under `N`.

```yaml title="onebudgetspec.yaml"
repositories:                       # default: the repository of the working directory
  - repository: github.com/owner/name
    base_ref: main                  # default main
    measurements: {from: ci, history: budget-history, artifact: budget-results}   # the default
  # measurements: {from: folder, path: /srv/budget-results} # a single quiet host
provider: [onebudgetspec-provider]  # the program that answers version control and CI questions
cache: {from: host}                 # the default; or {command: [my-cache, --flag]}
```

Each of the three keys is a [setting](#settings), replaced whole by the highest layer that
states it. onebudgetspec starts no version control or CI tool itself and calls no host's
API: every such question goes to the `provider` program, which answers one JSON request on
stdin with one JSON answer on stdout (`onebudgetspec_core::history::provider` gives the
shapes, and `Provider` is the same thing as a Rust trait). Its error, when it cannot be
started, names the program and the `provider` key.

`onebudgetspec history refresh [--unit REPOSITORY]...` (`history::refresh` in Rust) looks
for newer results of each repository and stores them; a program reads what is held through
`onebudgetspec_core::history`, which fetches a repository once first when nothing of it is
held. What it asks of a host, for each repository, however many programs ask at once:

| Moment | Charged requests |
| --- | --- |
| Any query on a filled cache | 0 |
| A look when nothing is new | 0: one listing, answered as unchanged |
| A look after new base pushes, however many and whether or not one wrote a checkpoint | 2: the listing of the newest 100 rolling entries and the newest one's download; one more download where a push between them wrote the checkpoint |
| The first load | 3: that listing, the newest rolling entry and the checkpoint it names, which holds up to 200 commits and their details; 2 where the entry holds the checkpoint itself |
| A change asked about, held already or not | 2 more at most: the results listing and its result's download |

A repository whose base pushes save no rolling entry is read whole instead, at one more
listing, the empty rolling one, than its other artifacts cost:

| Moment | Charged requests |
| --- | --- |
| A look when nothing is new | 0: the three listings, each answered as unchanged |
| The same, after one new base push that wrote no checkpoint | 3: the results listing, one commit listing and the download of that push's results |
| The same, after base pushes the last of which wrote a checkpoint | 3: those two listings and the checkpoint's one download; no push it covers is downloaded |
| The first load | 4: the three listings and the checkpoint's download; with base pushes after the checkpoint, one commit listing and one download each, at most `checkpoints.fold_limit` of them |
| The first load of a repository saving only results | 5: the empty rolling and history listings, the results listing, the newest file, one commit listing |

A change asked about before it has a result is remembered, and every refresh of its
repository looks for it again, so a result saved long after is found; "no result" is never
kept as an answer. Nothing looks on a timer.

### Checkpoints

A base branch's history is a *checkpoint*, the compact history of up to 200 commits
(`budget-history.json`), and what each base push after it added. Every base push saves one
entry of the artifact `budget-history-rolling`, holding its own run (`budget-run.json`) and
`history-update.json` (the `history-update` root, `schema_version` 2): which checkpoint it
rolls forward from, then every base commit after it through the push's own, oldest first, each
with its details and its saved run or none. So a reader needs the newest entry and its
checkpoint alone, whatever was pushed since it last looked.

`history roll` writes that entry. Run it in the push's checkout once its results are saved,
then save the directory it writes as the entry:

```sh
onebudgetspec history roll --unit github.com/owner/name --run budget-run.json --out rolling
```

It takes the entry the push before saved, adds this push, and takes in every base push that
entry misses: one saved by a push racing it, or one whose results were saved and whose rolling
entry was not. `--filled FILE` adds a run the push measured for a base commit that had none.
Once `checkpoints.every` base commits follow the checkpoint, the entry holds a new checkpoint
instead, and the ones after it name that; where the one before cannot be downloaded, or cannot
take this push's run, the entry is written without one, saying so on stderr. With a repository's first entry it starts from the
history already saved. A checkpoint whose newest commit the push's checkout does not list, as
one a force push abandoned, is never built on: the push starts from the newest one it does
list, or from the results saved where it lists none. It downloads the entry before it, the checkpoint where it writes the
next one, and each entry it takes in. Its `provider` lists the checkout's commits, which must
go back to the checkpoint's, or for a first entry to the branch's start: a shallower checkout
is refused with 3. Rust's `history::roll` is the same over a `Push`, and
`history::roll_listed` over listings a program already has.

A base commit whose job saved nothing, or whose rolling entry failed to upload, is not seen
until a later base push saves one: that one records the commit as a gap, or holds the run its
results entry saved.

A reader looks at the newest 100 rolling entries. Where the newest one does not account for
every other there, names a checkpoint no longer found, or is an earlier release's, the reader
takes nothing from it alone and reads the repository whole: every compact history and results
entry listed. That is also how a repository with no rolling entry is read, one whose base
pushes save only their results, with `history-update.json` of `schema_version` 1 beside them
where they filled in other commits' runs (its `filled`, oldest first). Such a reader holds
the newest checkpoint and folds onto it, oldest first, each base push saved after it
(`history::updates_after` chooses them, `history::fold` folds them). Either way it holds
exactly the compact file the newest of those pushes would have saved writing one per push. A
compact file an earlier release saved on every push is a checkpoint like any other, and a
repository with no compact file and a 20-commit file is read from that file as before; one
with neither folds every base push listed.

A reader folds at most `checkpoints.fold_limit` pushes. With more after the newest
checkpoint, or while the host's listing of base pushes stops short of them, it downloads none
of them but a newest rolling entry that says how many there are, and the repository's history is unavailable rather than partial: every history
document holds no rows of it and carries `past_fold_limit` (`{after_checkpoint, fold_limit,
checkpoint}`) or `listing_incomplete` (`{checkpoint}`), the checkpoint as its newest commit's
`{sha, committed_at}` or `null`; text says so in one line, and `history budget` refuses with 2,
`--json` printing the `history-unavailable` document. The next base push that writes a
checkpoint makes it available again. A base commit with no saved push in a whole listing is a
gap in the history, never a reason it is unavailable.

### What a repository has to provide

- **A budgets file**, as in [The budgets file](#the-budgets-file).
- **One CI job** that checks it and saves the standard artifacts on pull requests and on
  pushes to the base branch: on the base, the directory `history roll` writes (artifact
  `budget-history-rolling`; a compact history, `budget-history.json`, that an earlier release
  saved as artifact `budget-history` is still read); on every run, its own results
  (`budget-run.json` beside `rolling-history.json`, artifact `budget-results`). The GitHub action's example workflow
  is such a job; any CI that saves those artifacts under those names, or under the names
  `measurements` states, serves.

A repository with no CI keeps its results in a folder on one quiet host instead: its
`repositories` entry names the folder, as `repositories: [{repository: github.com/owner/name,
measurements: {from: folder, path: /srv/budget-results}}]`, and that host runs
`check --record`, with `--when-load-below N` so it measures only while it is quiet (see
[A single quiet host](#a-single-quiet-host)).

### Asking the history

Every question but `refresh` and `roll` answers from the cache every program of the host
shares and asks nothing remote, except that a repository the cache never held is fetched once first.
`--refresh` looks for newer results before answering. `list`, `tree`, `budget` and
`shifts` answer over a window, the last 7 days unless `--since` and `--until` (`2026-12-01`
or `2026-12-01T09:00:00Z`) say otherwise; the window limits what is shown and counted,
never what is analysed. Each takes `--json`, whose document is the root of `onebudgetspec
schema` named after the verb (`history-index` for `export`), and exits `0` with its answer, `2` for a refusal such as an id no history holds, and `3` when
it could not fetch.

| Question | What it answers |
| --- | --- |
| `history list` | every budget's row across the repositories, with the totals in each state |
| `history tree --unit R` | one level of a repository's folders and budgets files under `--path`, each with its totals |
| `history budget --unit R ID` | one budget's story: its row, measurements, baseline steps, stretches, regressions and limits |
| `history shifts` | every substantial lasting shift and gradual move that began in the window, largest first |
| `history change --unit R REF` | one change's result judged against its base, and followed after it lands |
| `history export --out DIR` | every answer above as static files |
| `history refresh` | nothing: it looks for newer results and stores them |
| `history roll --unit R --run FILE --out DIR` | nothing: it writes a base push's rolling entry (see [Checkpoints](#checkpoints)) |

A row's state is the first of `worse`, `fixed`, `accepted`, `better`, `normal`,
`learning` and `unmeasured` that holds. Rows are ranked by their change in standard
deviations, largest first (`--sort name` for alphabetical), `--limit` (default 50) to a
page; a page's `next_cursor` is the `--cursor` of the next.

`list` and `tree` take the same filters, and a budget has to pass each one given: `--path`
keeps a budgets file or the files under a folder, `--label` (repeatable) keeps budgets
carrying at least one of the labels, and `--search` keeps budgets whose id, budgets file
path or description contains the text, ignoring case. The totals count every budget that
passes `--unit`, `--path`, `--label` and `--search`; `--state` narrows the rows alone. A
tree answers one level at a time: ask again with a folder as `--path` to open it.

Text leads with the answer. It writes a change as its amount and relative change, as
`+46 ms (+24%) worse`, and its size in standard deviations, as `4.4σ`; a change from 0,
which has no percentage, as `From 0 to 3 requests worse`. Every value carries the date and
time it stands for.

```text
$ onebudgetspec history list --label api
history: 1 worse, 2 normal of 3 budgets in 1 repository, 2026-12-14 09:00 UTC to 2026-12-21 09:00 UTC
  github.com/owner/name: 1 worse, 2 normal of 3 budgets; 200 base runs held, refreshed 2026-12-21 08:55 UTC

worse     api-p95-ms (github.com/owner/name, services/api/budgets.yaml)
          +46 ms (+24%) worse, 4.4σ since 2026-12-18 14:02 UTC; suspected: 3b18c4b "Batch the sync" by A. Author at 2026-12-18 13:40 UTC
          238 ms at 2026-12-21 08:10 UTC, max 300 ms
          baseline 238 ms ± 10.4 (206 to 270 expected) from 2026-12-18 14:10 UTC to 2026-12-21 08:10 UTC
...

$ onebudgetspec history tree --unit github.com/owner/name --path services
github.com/owner/name services/: 1 worse, 2 normal of 3 budgets, 2026-12-14 09:00 UTC to 2026-12-21 09:00 UTC
  api/: 1 worse, 1 normal of 2 budgets
  queue/: 1 normal of 1 budget

$ onebudgetspec history budget --unit github.com/owner/name api-p95-ms
$ onebudgetspec history shifts --since 2026-12-01
$ onebudgetspec history change --unit github.com/owner/name pull/7 --head "$HEAD_SHA"
$ onebudgetspec history export --out site --change "github.com/owner/name:pull/7:$HEAD_SHA"
```

`history change` judges the newest result of the change's `--head`, its whole commit SHA,
or with no `--head` the newest result saved by a run of the branch `REF` names, against the
base as it stood before the change landed, so that reading never moves later; its totals are
the whole change's, whatever `--search` and `--state` keep. A row reads `worse` where the result is
adverse and outside its step's expected range; `accepted` where the change's own limit is
looser than the base's and takes the result in (over it, still `worse`); `learning` where it
measures something else than the base. A budget the base declares with a regression open
and the change no longer declares is listed under `removed`. With `--commit`, the base
commit it landed as, each row then follows the base: `worse` while the regression it opened
stays open, `fixed` or `accepted` once it closes so, and `normal` once later base results
do not confirm it or the budget is measured differently or removed. A change with no result
yet is `pending`, and every refresh looks for it again. A repository keeping its results in
a folder has no changes to ask about.

`history export --out DIR` writes `index.json` (a `history-index`: every row, the totals
and `removed`), `budgets/<key>.json` (each budget's `history-budget` over the whole
analysed history), `shifts.json`, and `changes/<key>.json` for each `--change UNIT:REF` or
`UNIT:REF:HEAD`; the `.json` files an earlier export left in `budgets` and `changes` are
removed first. A static reader, such as a page served from `DIR`, answers any window inside
the analysed history from those files alone. `removed` lists the budgets the history holds
that the newest base run no longer declares. Each row's `changes` state their `suspects` as
a row showing that change does, `null` for a budget that is not commit related; an export
by 0.3.3 or earlier leaves the key out. Each point states its `position` from its newest
stretch's baseline, as a row whose latest it is does, and `result_link`, its result's own
link, apart from `link`, which falls back to its budget's.

The SDKs ask the same questions: Python's `history_list`, `history_tree`,
`history_budget`, `history_shifts`, `history_change`, `history_export`,
`history_refresh` and `history_roll`, TypeScript's `historyList`, `historyTree`, `historyBudget`,
`historyShifts`, `historyChange`, `historyExport`, `historyRefresh` and `historyRoll`, and in Rust `onebudgetspec_core::history::{list, tree, budget, shifts,
export}`, `history::query::change`, `history::refresh` and `history::roll`.

### Whose settings

A repository's history is judged by that repository's own settings wherever it is read.
The `analysis` its newest saved base result states stands as the project layer, and
`history change` takes the change's own result's. The project file where the reader stands
is not read for `analysis`, even in a checkout of that repository; `--set` is how to try
another value. A file `--config` names takes the user file's place when reading. A result
that states no `analysis` leaves the user file, then the default, to decide. A flag or a
variable covers every repository at once. Changing a setting recomputes the answer from the
cache and fetches nothing. `config show --unit REPOSITORY` prints what a repository is
judged by, the project layer named by its run.

### What one history holds

A budget is its budgets file and its id. Two of its results are *comparable* when they
measure the same thing: the same unit, direction, way of measuring and command. A limit, a
timeout, labels, a description or a link never separates them, since none changes what a
figure means. A change of what is measured starts a new history, a *stretch*, which learns
from its own first measurements like a new budget; undoing the change starts a third.

Within a stretch, a *baseline step* is a run of commits whose measurements share one level;
its *noise* is their standard deviation, never under `noise_floor_percent` of its mean, and
its *expected range* is where one new measurement falls with the stated `confidence`. A
*substantial change* is a lasting shift of at least `min_noise_ratio` times the noise, a
gradual move, or one new result outside the expected range. A budget with
`commit_related: false` names no suspect commit, and none of its results is called worse
or better.

A budget that is removed, renamed or moved leaves every row and count. It is answered by its
old file and id, `history budget --unit R ID --file FILE`, and listed in an export's
`removed`. One that was worse is then `normal`, with no regression open. A rename or a move
is a new budget, whose history starts fresh.

### Regressions

A regression opens where the baseline becomes worse than the budget's normal level by at
least `min_noise_ratio` times its noise, or at a gradual move for the worse, and names the
commits suspected of it. Further worsening belongs to it, and it stays open however old it
is until it closes:

- **fixed**, at a later step back within `min_noise_ratio` times the noise of the normal
  level;
- **accepted**, when the limit is loosened (higher under `max`, lower under `min`) in the
  commit that opened it or later, with the baseline within the new limit, which becomes the
  normal level;
- **measured differently**, when its stretch ends, naming the commits that changed what is
  measured.

Only sound runs count: a saved run that does not parse or validate is left out alone and
named, a run counts only on a commit of the base branch, and a failed or missing
measurement gives no value and is never filled in.

### A single quiet host

`check --record` takes the repository, commit and branch from the provider and appends the
finished run to the folder the repository's `measurements` names; a checkout with
uncommitted changes is refused with `2` before anything is measured, and nothing is
recorded. `check --when-load-below N [--wait-at-most SECONDS]` waits until the 1-minute
load is under `N`, for at most 3600 seconds by default; when the limit passes it measures
and records nothing, says what the load was and exits `4`. Where the platform reports no
load, as on Windows, it is refused with `2` before anything is measured.
`ONEBUDGETSPEC_LOAD_FROM` names a file whose first number is read as the load in place of
the platform's, for a host whose own figure is kept elsewhere.

### The cache

Every program on a host shares one cache, so what was fetched once is never fetched again
on that host. By default it is a directory per host and user: `ONEBUDGETSPEC_CACHE_DIR`,
else `onebudgetspec` in the user's cache directory, its writes atomic and its layout
versioned. Fetched entries are kept after the host expires them, and a cache file that
cannot be read is fetched again. Beside the entries it keeps one derived file per
repository, which a query reads instead of every entry and which is rebuilt from them, with
no request, whenever it is missing, damaged or behind.

Each thing is fetched once, also when several programs want it at the same moment: a
program fetching something holds a claim on it, and every other one waits, saying so once
on stderr, and then uses what the first stored. A claim lasts 15 seconds, and its holder
renews it while it fetches, so one left by a program that died runs out; the host
directory's claim also ends the moment its holder ends.

### Writing a cache program

`cache: {command: [program, args...]}` replaces the directory with a program of your own,
such as one over a shared disk or a key-value store. It answers one JSON request on stdin
with one JSON answer on stdout; keys and values mean nothing to it, and values come and go
in base64.

```text
{op:"get", key}                     -> {value?}       // absent when it holds none
{op:"put", key, value}              -> {}
{op:"claim", key, seconds, claim?}  -> {state: "granted", claim} | {state: "held"} | {state: "unsupported"}
{op:"release", key, claim}          -> {}
```

A `claim` with no `claim` asks for a new one; with the `claim` it was granted, its holder
keeps it for `seconds` more. A cache that offers no claims still works: one that answers
`unsupported`, or fails when asked for a claim, is used without them, every answer stays
right, and two programs may fetch the same result twice. In Rust, `history::Cache` needs
only `get` and `put`. This one keeps values in a directory and offers claims:

<!-- cache-program -->
```js
// budget-cache.mjs DIRECTORY: a cache in DIRECTORY, shared by every machine that mounts it.
// cache: {command: [node, budget-cache.mjs, /mnt/shared/budget-cache]}
import { existsSync, mkdirSync, readFileSync, renameSync, rmSync, statSync, unlinkSync, writeFileSync } from "node:fs";
import { createHash, randomUUID } from "node:crypto";
import { join } from "node:path";

const root = process.argv[2];
const request = JSON.parse(readFileSync(0, "utf8"));
const text = (value) => typeof value === "string" && value !== "";
const checks = {
  get: true,
  put: typeof request.value === "string",
  claim: Number.isFinite(request.seconds) && request.seconds >= 0 && (request.claim === undefined || text(request.claim)),
  release: text(request.claim),
};
const valid = text(request.key) && Object.hasOwn(checks, request.op) && checks[request.op];
if (!valid) {
  process.stderr.write(`budget-cache: not a request: ${JSON.stringify(request)}\n`);
  process.exit(1);
}
mkdirSync(root, { recursive: true });
const file = join(root, createHash("sha256").update(request.key).digest("hex"));
// Windows refuses for a moment to replace a file another process is reading; try again.
const replace = (from, to) => {
  for (let tries = 1; ; tries += 1) {
    try {
      return renameSync(from, to);
    } catch (error) {
      if (tries === 100 || !["EPERM", "EACCES", "EBUSY"].includes(error.code)) throw error;
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 20);
    }
  }
};
const write = (path, text) => {
  writeFileSync(`${path}.${process.pid}`, text);
  replace(`${path}.${process.pid}`, path); // whole or not at all
};
const holder = () => {
  try {
    return JSON.parse(readFileSync(`${file}.claim`, "utf8"));
  } catch (error) {
    // None, or one only just being written, which counts as held.
    return error.code === "ENOENT" ? null : { until: Number.POSITIVE_INFINITY };
  }
};
const until = () => Date.now() + request.seconds * 1000;
// Takers go one at a time: only one can make the `.taking` directory. One left by a taker
// that died is cleared once it is older than any claim.
const taking = () => {
  try {
    mkdirSync(`${file}.taking`);
    return true;
  } catch {
    if (Date.now() - statSync(`${file}.taking`, { throwIfNoEntry: false })?.mtimeMs > 60_000) {
      rmSync(`${file}.taking`, { recursive: true, force: true });
    }
    return false;
  }
};

let answer = {};
if (request.op === "get" && existsSync(file)) {
  answer = { value: readFileSync(file, "utf8") }; // base64, kept as it came
} else if (request.op === "put") {
  write(file, request.value);
} else if (request.op === "claim" && request.claim) {
  // A renewal: the holder keeps its claim for `seconds` more, if it is still its own.
  const mine = holder()?.claim === request.claim;
  if (mine) write(`${file}.claim`, JSON.stringify({ claim: request.claim, until: until() }));
  answer = mine ? { state: "granted", claim: request.claim } : { state: "held" };
} else if (request.op === "claim") {
  answer = { state: "held" };
  if (!(holder()?.until > Date.now()) && taking()) {
    // Looked at again by the one taker: none, or one that ran out, its holder gone.
    const held = holder();
    if (!(held?.until > Date.now())) {
      if (held) unlinkSync(`${file}.claim`);
      const claim = randomUUID();
      writeFileSync(`${file}.claim`, JSON.stringify({ claim, until: until() }));
      answer = { state: "granted", claim };
    }
    rmSync(`${file}.taking`, { recursive: true });
  }
} else if (request.op === "release" && holder()?.claim === request.claim) {
  unlinkSync(`${file}.claim`);
}
process.stdout.write(JSON.stringify(answer));
```

## SDKs

Three SDKs, released at the binary's version. The Rust SDK is the engine itself; the Python
and TypeScript SDKs run the `onebudgetspec` binary once per call, parse the JSON it prints,
and return the reports as types generated from `onebudgetspec schema`, so they never drift
from it. The one figure worked out without the binary is `expectedRange` from
`@onebudgetspec/sdk/range`, which a web page calls to draw a step's expected range at any
confidence; a test holds it to the engine's own, which Rust calls as
`history::expected_range(mean, sd, measurements, confidence)`.

| | Rust | Python | TypeScript |
| --- | --- | --- | --- |
| Package | `onebudgetspec-core` (crates.io) | `onebudgetspec-sdk` (PyPI), imported as `onebudgetspec_sdk` | `@onebudgetspec/sdk` (npm) |
| Install | `cargo add onebudgetspec-core` | `pip install onebudgetspec-sdk`, which installs `onebudgetspec-cli` at the same version | `npm install @onebudgetspec/sdk`, which installs its optional dependency `@onebudgetspec/cli` at the same version |
| Calls | `load(paths, recursive)`, then `.select(&Selection)` and `.check()` or `.list_report()`, or `.all().list_report()` to validate; `Subjects::from_json(bytes)`, then `check_subjects(&subjects, &Selection, recursive) -> SubjectsReport`; `.check_with(CommandOutput)` and `check_subjects_with(..., CommandOutput)` to capture commands' output as the CLI does, returning the tails kept beside the report (`.check()` and `check_subjects` stream it); `.check_measured(CommandOutput)` and `.list_measured()`, which keep what results and budgets carry beyond today's types (`onebudgetspec_core::measured`: `MeasuredReport`, `MeasuredList`, `MeasuredRun`), and `.record_measured(&[Figure])`; `config::resolve(&Sources)`; `compare`, `render_text` and `render_markdown` over saved comparisons, flagging one SD from the last 20 commits as 0.3.0 did, and `measured::compare`, `measured::render_markdown` and `measured::render_text`, which flag by the history's expected range as the command line does, over a `MeasuredInput` saved by `MeasuredInput::from_history`; `history::change`, one change's `history-change` document; `history::{list, tree, budget, shifts, export}`, `history::query::change`, `history::refresh` and `history::roll` (see [Asking the history](#asking-the-history)); `schema_bundle()`; `report(value, detail)` and `Report` | `check(paths=None, ids=None, labels=None, exclude_labels=None, recursive=False, cwd=None) -> CheckReport`, `check_subjects(subjects, ids=None, labels=None, exclude_labels=None, recursive=False, over_only=False, cwd=None) -> SubjectsReport`, `validate(paths=None, recursive=False, cwd=None) -> ListReport`, `list_budgets(...)` with `check`'s arguments `-> ListReport`, `record(figures, paths=None, recursive=False, cwd=None, *, save_results=None) -> CheckReport`, `config_show(cwd=None, *, unit=None) -> ConfigShow`, `history_list`, `history_tree`, `history_budget`, `history_shifts`, `history_change`, `history_export`, `history_refresh` and `history_roll` (see [Asking the history](#asking-the-history)), `schema() -> dict`, each also taking `config=` and `set=` (a mapping of dotted paths to values), and `check` `save_results=`; `report(value, detail=None, *, samples=None, measured_at=None, link=None) -> bool`, which runs no binary | `check({paths, ids, labels, excludeLabels, recursive, cwd})`, `checkSubjects({subjects, ids, labels, excludeLabels, recursive, overOnly, cwd})`, `validate({paths, recursive, cwd})`, `listBudgets({paths, ids, labels, excludeLabels, recursive, cwd})`, `record({figures, paths, recursive, cwd, saveResults})`, `configShow({cwd, unit})`, `historyList`, `historyTree`, `historyBudget`, `historyShifts`, `historyChange`, `historyExport`, `historyRefresh` and `historyRoll`, `schema()`, each a promise of the generated type and each also taking `config` and `set`, and `check` `saveResults`; `report(value, detail, {samples, measuredAt, link})`, synchronous, which runs no binary; and from `@onebudgetspec/sdk/range`, for browsers, `expectedRange(step, confidence)` |
| Binary | none: it measures in process | the `binary=` argument, then `ONEBUDGETSPEC_BIN`, then the `onebudgetspec` the `onebudgetspec-cli` wheel installed (`Scripts\onebudgetspec.exe` on Windows), then `onebudgetspec` on `PATH` (`onebudgetspec.exe` on Windows) | the `binary` option, then `ONEBUDGETSPEC_BIN`, then the launcher of the resolved `@onebudgetspec/cli` package |
| Tests and journeys it owes | `crates/onebudgetspec-core/tests/api.rs`, `crates/onebudgetspec-core/tests/schema.rs`, `crates/onebudgetspec-core/tests/subjects.rs` (`check_subjects`), `crates/onebudgetspec-core/tests/render_text.rs` (`render_text`), `crates/onebudgetspec-core/tests/measured.rs`, `crates/onebudgetspec-core/tests/config.rs`, `crates/onebudgetspec-core/tests/history_change.rs` (`history::change`) and `crates/onebudgetspec-core/tests/measured_comparison.rs` (`measured::compare`), and every CLI journey and conformance case, which drive it through the binary; `crates/onebudgetspec-e2e/tests/journeys/rust_report.rs` (`report`), `sample_reporting.rs` (`Report`), `record.rs` (`record_measured`), `configuration.rs` (`config::resolve`), `comparison.rs` (`measured::compare`, `MeasuredInput::from_history` and `history::change`) and `compatibility.rs` (a 0.3.0 program built against this tree) | `sdks/python/tests/test_conformance.py` (every conformance case through `check`, `list_budgets` and `validate`), `sdks/python/tests/test_binary.py` (resolution order and refusals), `sdks/python/tests/test_generate.py` (the model generator), `sdks/python/tests/test_report.py` (`report`), `sdks/python/tests/test_subjects.py` (`check_subjects`), `sdks/python/tests/test_record.py` (`record`), `sdks/python/tests/test_config.py` (`config_show`), `sdks/python/tests/test_comparison.py` (`compare` and `render_markdown` over saved comparisons), and the packaging journey `crates/onebudgetspec-packaging-e2e/tests/packaging/sdk_python.rs` | `sdks/typescript/tests/conformance.test.ts`, `sdks/typescript/tests/binary.test.ts`, `sdks/typescript/tests/errors.test.ts`, `sdks/typescript/tests/generator.test.ts`, `sdks/typescript/tests/report.test.ts`, `sdks/typescript/tests/subjects.test.ts`, `sdks/typescript/tests/record.test.ts`, `sdks/typescript/tests/config.test.ts` and `sdks/typescript/tests/comparison.test.ts` (the same concerns), `sdks/typescript/tests/range.test.ts` (`expectedRange` against the engine), and the packaging journey `crates/onebudgetspec-packaging-e2e/tests/packaging/sdk_typescript.rs` |

In Python and TypeScript, exit statuses `0`, `1` and `3` return the report, since the
verdicts are in it; status `2` (an invalid invocation or budgets file) raises
`OnebudgetspecError` (Python) or rejects with it (TypeScript), carrying the CLI's own
message and `exit_code`/`exitCode` `2`. A budget asked of a repository whose history is unavailable (see
[Checkpoints](#checkpoints)) raises or rejects with `HistoryUnavailableError`, an
`OnebudgetspecError` whose `unavailable` holds the `history-unavailable` document, its
`past_fold_limit` or `listing_incomplete` saying why.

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
