Real saved comparison inputs, read by `tests/journeys/report_layout.rs`.

- `onepipeline-ui-676.json` is the `comparison-input.json` of the `budget-results` artifact
  of nickderobertis/onepipeline-ui run 42384341444 (pull request #676): 7 rows and 5
  baseline runs, nothing over or flagged.
- `onepipeline-ui-686.json` is the same file from run 42421538096 (#686): 9 rows, 10
  baseline runs, two report-only `over` rows.
- `onepipeline-ui-686-flagged-error.json` is a copy of the second with two budgets added:
  `onepipeline-ui-budget-render-seconds`, a twin of the budget-report command's budget in the
  current run and every baseline run, whose current value is set 2.5 SD above its baseline
  mean, which 0.2.0 flagged and the expected range of its ten base commits holds, and `onepipeline-ui-docs-build-seconds`, an enforced budget
  whose current result is an `error` and which no baseline run catalogs.

Each was downloaded with `gh run download <run> -R nickderobertis/onepipeline-ui -n
budget-results`. One change was made to the downloaded files: a result `detail` longer than
4096 bytes is replaced by `null`. The two affected results are the macOS budgets in #676, at
about 172 KB each. A comparison never reads `detail`.

`v0.2.0-outcomes.json` holds what the v0.2.0 `onebudgetspec report --json` gave for each
fixture: its exit code and, per row, `verdict`, `flag`, `baseline_n`, `mean`, `sd`,
`percent_change` and `sigma_change`.

`example-widgets-failed-check.json`, read by `tests/journeys/report_text.rs`, is synthetic: its
repository, ids, commits, URLs and figures are made up to reproduce one observed failed check.
Over 20 baseline runs of `example/widgets` it holds an enforced `min` budget, `example-score`,
measured at 87 against a limit of 88 on a baseline of 88s with one 89; twenty report-only
(`report-only` label, excluded from enforcement) budgets that are flagged, among them
`example-cache-misses`, moved from 0 to 1 on a baseline of 0s with one 1, and
`example-step-19-seconds`, moved off a constant baseline; `example-coverage-percent`,
measured, whose input was missing from 2 of its 20 baseline samples; and
`example-lint-seconds`, a report-only budget whose command failed because its tool was not
installed.

`scope-differences.json`, read by `tests/journeys/saved_report.rs`, is synthetic: one current
run and 8 base runs of `owner/repo`, with seven budgets whose base runs differ from the current
run in nothing (`same`), in the timeout of every base run (`timeout-all`) and of three
(`timeout-some`), and in the unit, the direction, the way of measuring and the command.
`scope-differences.v0.3.0.json` holds the published 0.3.0's answer to it: its exit code and the
whole report `onebudgetspec report --input scope-differences.json --json` printed, recorded
with that release installed by `cargo install onebudgetspec --version =0.3.0 --locked`.
