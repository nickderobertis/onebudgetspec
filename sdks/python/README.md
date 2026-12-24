# onebudgetspec-sdk

The Python SDK for [onebudgetspec](https://github.com/nickderobertis/onebudgetspec), imported
as `onebudgetspec_sdk`. It releases at the same version as the `onebudgetspec` command line
and requires `onebudgetspec-cli` at that version, whose wheel installs the binary.

```sh
pip install onebudgetspec-sdk
```

Each call runs the `onebudgetspec` binary once, validates the JSON report it prints against
`onebudgetspec schema`, and returns it as a pydantic model generated from that schema:

```python
from onebudgetspec_sdk import check, list_budgets, schema, validate

report = check(
    paths=None, ids=None, labels=["api"], exclude_labels=["slow"], recursive=False, cwd="."
)
for result in report.results:
    print(result.id, result.verdict, result.actual, result.threshold, result.headroom)
    print(result.host.conditions)  # declared conditions, and any the command returned

listed = list_budgets(labels=["api"])  # ListReport; runs no command
validated = validate(recursive=True, paths=["."])  # ListReport of every budget; runs no command
bundle = schema()  # the JSON Schema bundle, as a dict
```

- `check(paths=None, ids=None, labels=None, exclude_labels=None, recursive=False, cwd=None, *, save_results=None) -> CheckReport`
- `check_subjects(subjects, ids=None, labels=None, exclude_labels=None, recursive=False, over_only=False, cwd=None) -> SubjectsReport`:
  the selection checked once per subject of a `Subjects` document (or the same as plain
  JSON data), each in its own directory and environment; see `check --subjects`
- `validate(paths=None, recursive=False, cwd=None) -> ListReport`
- `list_budgets(paths=None, ids=None, labels=None, exclude_labels=None, recursive=False, cwd=None) -> ListReport`
- `record(figures, paths=None, recursive=False, cwd=None, *, save_results=None) -> CheckReport`:
  figures measured elsewhere, `[{"id", "value", "samples"?, "measured_at"?, "link"?,
  "detail"?}]` or a `Figures` model, judged as `check` judges a value, running no command;
  a value or sample that is not finite raises `ValueError` naming the figure
- `config_show(cwd=None, *, unit=None) -> ConfigShow`: every setting in force, its value,
  its layer and what stated it; with `unit`, the `analysis` that repository's history is
  judged by
- `schema() -> dict`

The history calls ask the saved results of the configured `repositories`, read through the
`provider` program into the host's cache. Each takes `cwd=None`, `refresh=False` (look for
newer results first; not `history_refresh` or `history_roll`) and the options of its `onebudgetspec history`
verb as keywords. `since` and `until` are a timezone-aware `datetime` (a naive one raises
`ValueError`) or the CLI's text, `2026-12-01` or an RFC 3339 time:

```python
from onebudgetspec_sdk import history_budget, history_list

page = history_list(states=["worse"], sort="name", limit=20, since="2026-12-01")
for row in page.rows:
    print(row.unit, row.file, row.id, row.state)
more = history_list(states=["worse"], sort="name", limit=20, cursor=page.next_cursor)
story = history_budget("build-seconds", unit="github.com/owner/repo")
```

- `history_list(cwd=None, *, units=None, path=None, labels=None, search=None, states=None, sort=None, since=None, until=None, limit=None, cursor=None) -> HistoryList`:
  every budget's row, a page at a time, with the totals in each state
- `history_tree(cwd=None, *, unit, path=None, labels=None, search=None, since=None, until=None) -> HistoryTree`:
  one level of a repository's folders and budgets files, each with its totals
- `history_budget(id, cwd=None, *, unit, file=None, since=None, until=None) -> HistoryBudget`:
  one budget's row, measurements, steps, stretches, regressions and limits
- `history_shifts(cwd=None, *, units=None, since=None, until=None) -> HistoryShifts`:
  every lasting shift and gradual move that began in the window
- `history_change(reference, cwd=None, *, unit, head=None, commit=None, search=None, states=None, sort=None, limit=None, cursor=None) -> HistoryChange`:
  one change's result judged against its base
- `history_export(out, cwd=None, *, units=None, changes=None) -> HistoryIndex`: the history
  written as static files under `out`, holding each change `(unit, reference)` or
  `(unit, reference, head)`; returns the `index.json` it wrote
- `history_refresh(cwd=None, *, units=None) -> str`: looks for newer results and returns
  the text the binary printed, one line per repository
- `history_roll(run, out, cwd=None, *, unit, filled=None) -> HistoryUpdate`: writes a base
  push's rolling entry into `out` from its saved `run`, for its CI job to save as the
  artifact `budget-history-rolling`; `cwd` is the push's checkout

Every call above also takes `config=` (a settings file read in place of the project and
user files) and `set=` (settings by dotted path, as `{"analysis.min_noise_ratio": 4}`).

- `report(value: float, detail: str | None = None, *, samples=None, measured_at=None, link=None) -> bool`,
  which runs no binary: a
  `reported` budget's command calls it to write its result to the file
  `ONEBUDGETSPEC_RESULT` names, replacing it, and gets `True`. With that variable unset or
  empty it writes nothing and returns `False`, so a test that measures behaves the same
  outside a check. `samples` are every sample taken, in order, beside the one judged value;
  `measured_at` is when the figure was really taken, a timezone-aware `datetime` or RFC 3339
  string; `link` is `{"url": ..., "label": ...}`, an http or https address. A non-finite
  value or sample, a time without a timezone or a link that is not http or https raises
  `ValueError` and a failed write `OSError`, and none of them writes anything. It never reads a budgets file or judges the value; `onebudgetspec
  check` does. Every budget's command also gets its id in `ONEBUDGETSPEC_BUDGET_ID`.

Exit statuses `0` (within), `1` (over) and `3` (a measurement errored) all return the
report, since the verdicts are in it. Status `2`, an invalid invocation or budgets file,
raises `OnebudgetspecError` with the CLI's own message and `exit_code == 2`. A history call
and `config_show` measure nothing, so any status but `0` raises: `2` for an invalid question
or setting, `3` when the cache or the provider failed.

The binary is, in order: the `binary=` keyword every call takes, then `ONEBUDGETSPEC_BIN`,
then the `onebudgetspec` the `onebudgetspec-cli` wheel installed, then `onebudgetspec` on
`PATH`. `resolve_binary()` says which.

The models are generated by `generate.py` from the binary's own schema. In the
repository, `just generate` regenerates them and `just lint` fails while they and the
schema part.
