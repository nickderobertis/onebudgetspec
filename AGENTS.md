<!-- llmlint: ignore-file[agents_md_durable_and_terse] three sections here are required content rather than prose to trim: "Stack and composition" is read by create-repo's baseline checker, "Journeys" is held to the journey files by tools/tests/test_journeys.py, and the required-check statement is what the publishing provisioning step re-applies. -->
# AGENTS.md

Durable constraints for humans and agents working here. `CLAUDE.md` is a symlink to this
file; edit only this one.

## What this repo is

`onebudgetspec` registers measurable budgets in `budgets.yaml` files and gates on them:
a Rust SDK (`onebudgetspec-core`) and CLI (`onebudgetspec`), shipped on crates.io, PyPI
and npm, with Python and TypeScript SDKs, all released at one version.

## Two standing goals on every task

1. **Engineer the context for next time:** realistic journeys for what a user sees,
   scripts that shrink repetitive steps to signal, terse notes here.
2. **Engineer the codebase and environment:** a strict gate, `just bootstrap` from a
   clean clone, and the same pinned checks locally and in CI.

## Stack and composition

- **Product shape:** cli, built on a library published as the Rust SDK.
- **Language(s):** rust, python, typescript.
- **References composed:** base.md, project-graph.md, shapes/cli.md, languages/rust.md,
  languages/python.md, languages/typescript.md, intersections/rust-cli.md, ci.md,
  llmlint.md, releasing.md.
- **Excluded, and why:** the python-cli intersection (the CLI is Rust; its PyPI
  distribution is the compiled binary in a maturin `bin` wheel, with no Python console
  entry point, and the `cli_wheel.rs` journey installs and drives it); asdf/direnv (CI pins tools through setup actions and
  `rust-toolchain.toml`); GitHub Release archives (every install surface is a registry).
- **Platforms:** Linux and Windows, each on x86_64 and aarch64, and macOS on Apple Silicon
  (aarch64) only; the launcher refuses Intel macOS by name. A timeout ends a command's
  process group on Unix and its Job Object on Windows. Every measuring command in the
  journeys and conformance cases is Node (`node` on `PATH`), never a POSIX shell, so they
  run on all three; a test gated to Unix states why beside its gate. Windows checks
  out LF (`.gitattributes`), `just` exports `PYTHONUTF8=1`, and its gate lane holds no Rust
  coverage floor (`scripts/rust-coverage.sh` says why).
- **Modelled on onetaskgraph:** the crate split, the maturin `bin` wheel, the npm launcher
  with carriers, the schema emitted from the Rust types and the release flow.

## The contract

The Rust types in `crates/onebudgetspec-core` are the one source of the budgets file, both
reports, and `check --subjects`'s subjects document and answer (`subjects.rs`, the
`subjects` and `subjects-report` roots, each `schema_version` 1; a subject's `report` is the
`CheckReport` unchanged, which `tests/schema.rs` reconciles), `record`'s `figures`,
`config show`'s `config-show` and the compact saved history `history-pack`
(`history/pack.rs`, results and carried steps as arrays whose schemas `tests/pack.rs` holds
written files to) and one change's `history-change` (`history/change.rs`, its rows the
history's `BudgetRow`s), and the history questions' `history-list`, `history-tree`,
`history-budget`, `history-shifts`, the export's `history-index` and a refused budget's
`history-unavailable` (`history/documents.rs`), and a base push's `history-update`
(`history/checkpoint.rs`, which `fold` and `updates_after` read beside the compact file, its
`rolled` part `history/rolling.rs`'s: every base commit since the newest checkpoint);
`onebudgetspec schema` emits them. 0.3.0's public structs and
enums are frozen (`compatibility.rs` builds a 0.3.0 program against this tree): what a
result, budget or run adds lives in `measured.rs`'s `#[non_exhaustive]` types, whose one
wire struct per document (`measured/wire.rs`) writes today's bytes when nothing is added and
lets today's types read a document that carries additions; the `budgets-file`,
`check-report`, `list-report` and `budget-run` roots are emitted from it, and the
`comparison-input` and `comparison-report` roots from `measured/comparison.rs`'s, whose
optional `analysis` is the saved judgement a replay writes back byte for byte, and
`tests/schema.rs` holds each, less its optional additions, to today's type's schema. Never hand-write a copy: generate it or
reconcile it with a test. A schema change bumps `SCHEMA_BUNDLE_VERSION` and re-records
`schema.golden` in the same change. Other repositories build against this contract, so
changing it is its owner's decision. The CLI parses, calls the SDK and renders; behaviour
lives in the SDK.

What ships names none of the sibling libraries it is used beside, depends on none, and
mentions no plans, design documents or approvals; `tools/src/repo_checks/boundary.py`
enforces it. A judged-lint suppression directive is the one exempt occurrence.

## SDKs

<!-- llmlint: ignore-block[instruction_layer_localized] The three SDKs are documented here side by side by requirement: one place states each SDK's package, install, calls, binary order and owed tests so they can be compared, and nesting them would split that comparison across three files. -->
Three, side by side; the Python and TypeScript SDKs run the binary and parse its JSON, and
never reimplement or link the engine. The one exception is `expectedRange`
(`sdks/typescript/src/range.ts`, the browser entry `@onebudgetspec/sdk/range`): a web page
cannot run the binary, and a copy kept elsewhere could disagree with the check. It follows
Rust's `history::expected_range`, the authority, and `sdks/typescript/tests/range.test.ts`
holds it to the built binary's ranges; change the two together. Their models are generated
from `onebudgetspec schema` (`sdks/python/generate.py`,
`sdks/typescript/scripts/generate.ts`): `just generate` regenerates them, and each
generator's `--check` runs under its project's `lint`. Statuses 0, 1 and 3 return the
report; 2 raises or rejects `OnebudgetspecError` with the CLI's message, as its
`HistoryUnavailableError` where `history budget --json` printed `history-unavailable`.

- **Rust** — `onebudgetspec-core` (`cargo add onebudgetspec-core`): `load`, `select`,
  `check` (and `check_with`, which captures commands' output), `check_subjects` (and
  `check_subjects_with`), `list_report`, `schema_bundle`, `report`, `compare`, `render_markdown`,
  `render_text` and `merge_standing_report`, in process; beside them `check_measured`,
  `list_measured`, `record_measured` and `Report` (`measured`), `config::resolve`, and
  `measured::compare`, `render_markdown` and `render_text` (the report's flag by the
  history's expected range, over a `MeasuredInput` that `from_history` saves with its
  judgement), `config::resolve_for_result`, `history::change` (one change's result judged
  before it lands and followed after), and
  `history::analyse` (steps, shifts, gradual moves, suspects and regressions followed to
  their end over saved runs, no I/O) with `history::overview` and `row` (each budget's one
  row and state over a window, ranked, with totals) and `history::pack_append` (the compact
  saved history, up to 200 runs and the older steps a reader needs, kept under 64 MB; handed to
  `analyse` as a `HistoryPack`, and more than 200 runs are folded the same way), with
  `history::updates_after` and `fold` (the base pushes after a checkpoint, folded into the file
  the newest would have saved per push; `pack.rs` holds it byte for byte), and
  `history::roll` and `roll_listed` (a base push's entry of `budget-history-rolling`, rolled
  forward from the one before it, with a new checkpoint every `checkpoints.every` commits;
  `history roll` in the CLI), and
  `history::refresh`, `held` and `change_result` (saved results read through a `Provider`
  program into one `Cache` per host, each thing fetched once under a renewed claim: the newest
  rolling entry and the checkpoint it names, or, where it does not account for every other
  listed, the newest checkpoint and at most `checkpoints.fold_limit` pushes after it folded,
  else the unit unavailable, a derived file per repository that `Held::analyse` reads as `analyse` would;
  `history refresh`, `--record` and `--when-load-below` in the CLI), and the questions asked of the cache
  through a `history::Reader`: `history::{list, tree, budget, shifts, export}` and
  `history::query::change`, each repository judged by the `analysis` its newest saved result
  states (`config::resolve_for_unit`); whose tests build histories with the `testing` feature's seeded generator. Owes
  `crates/onebudgetspec-core/tests/` (`subjects.rs` for `check_subjects`, `render_text.rs` for
  `render_text`, `measured.rs`, `config.rs`, and `history.rs`, `comparable_results.rs` and
  `regressions.rs` for `history`, `pack.rs` for `pack_append`, `rolling.rs` for `roll` and the reads of what it writes, each
  held byte for byte to the whole read of the same pushes, `history_change.rs` for `change`,
  `measured_comparison.rs` for `measured::compare`, `sources.rs` for the history keys, the
  provider and cache programs and `Held`, `query_memory.rs` for the heap `tree`, `budget` and
  `change` hold, one budget analysed at a time, `query_units_memory.rs` for the heap `shifts`
  and a list across repositories hold, a few repositories and a page of rows at once,
  `query_derived_memory.rs` for the heap a question of one budget holds, the same however
  large the derived file it reads) and
  `crates/onebudgetspec-history-scale` (5,000 budgets over 200 commits, release build, selected
  only by the compact history's sources, which its targets name as inputs) and, through the binary, every journey and
  conformance case; `measured::compare` and `change` the `comparison.rs` journey, `report` the `rust_report.rs` journey, `Report` `sample_reporting.rs`,
  `record_measured` `record.rs`.
- **Python** — `onebudgetspec-sdk` (`pip install onebudgetspec-sdk`, requiring
  `onebudgetspec-cli==` the workspace version): `check`, `check_subjects`, `record`,
  `validate`, `list_budgets`, `config_show` (and its `unit`), `schema`, `compare`,
  `render_markdown`, `history_list`, `history_tree`, `history_budget`, `history_shifts`,
  `history_change`, `history_refresh`, `history_roll` and `history_export`, each taking `config` and `set`,
  and `report`, which runs no binary. Binary: `binary=`, `ONEBUDGETSPEC_BIN`, the cli wheel's (`bin/onebudgetspec`,
  or `Scripts/onebudgetspec.exe` on Windows), `PATH`. Owes
  `sdks/python/tests/test_conformance.py` (every case), `test_binary.py` (resolution,
  refusals), `test_generate.py` (the generator), `test_report.py` (`report`), `test_comparison.py` (saved reports), `test_subjects.py` (`check_subjects`),
  `test_record.py` (`record`), `test_config.py` (`config_show`, `set`), `test_history.py`
  (every history call over `conformance/history`), `test_readme.py` (the README's Python
  signatures) and the `sdk_python.rs` journey.
- **TypeScript** — `@onebudgetspec/sdk` (`npm install @onebudgetspec/sdk`, with
  `@onebudgetspec/cli` optional, `workspace:*` packed as the workspace version): `check`,
  `checkSubjects`, `record`, `validate`, `listBudgets`, `configShow` (and its `unit`),
  `schema`, `compare`, `renderMarkdown`, `historyList`, `historyTree`, `historyBudget`,
  `historyShifts`, `historyChange`, `historyRefresh`, `historyRoll` and `historyExport`, each taking `config`
  and `set`, and `report`, which runs no binary. Binary: `binary`, `ONEBUDGETSPEC_BIN`, the resolved
  `@onebudgetspec/cli` launcher. Owes `sdks/typescript/tests/conformance.test.ts`,
  `binary.test.ts`, `errors.test.ts`, `generator.test.ts`, `report.test.ts`, `comparison.test.ts`, `subjects.test.ts`, `record.test.ts`, `config.test.ts`, `history.test.ts` (every history call over `conformance/history`), `range.test.ts` (`expectedRange` against the binary's ranges), `readme.test.ts` (the README's TypeScript options), `build.test.ts` (a rebuild never empties `dist`; the range entry holds no Node import) and the
  `sdk_typescript.rs` journey.

A new conformance case must use only flags both SDK runners parse; each fails on any other.
`conformance/history` holds a host, the history questions every layer asks of it and the
answers each is held to, one file a question under `answers/`; the `history.rs` journey writes
host and answers again with `ONEBUDGETSPEC_WRITE_FIXTURES=1`, as biome formats them, but for
each entry's files under `host/*/files`, which stay the bytes CI saved and `biome.json` skips.
<!-- llmlint: ignore-end[instruction_layer_localized] -->

## Journeys

`tools/tests/test_journeys.py` fails when this list and the journey files differ.

<!-- llmlint: ignore-block[instruction_layer_localized] tools/tests/test_journeys.py reads this list from the root AGENTS.md and fails when it and the journey files differ, so every journey's line belongs here, whichever project holds the journey. -->
- `crates/onebudgetspec-e2e/tests/journeys/verdicts.rs` — within and over under both directions, equality within, the figures, exits 0, 1 and 3.
- `crates/onebudgetspec-e2e/tests/journeys/elapsed.rs` — `elapsed` times a short wait; a non-zero exit is an error.
- `crates/onebudgetspec-e2e/tests/journeys/errors.rs` — every failed measurement is an error, and an error wins over over-budget; a timeout ends the command's whole process tree; a failure names its exit status (an NTSTATUS in hex on Windows).
- `crates/onebudgetspec-e2e/tests/journeys/detail.rs` — `detail` is the command's, or null.
- `crates/onebudgetspec-e2e/tests/journeys/measurement_order.rs` — once each, one at a time, in file order; unselected never run.
- `crates/onebudgetspec-e2e/tests/journeys/conditions.rs` — declared conditions run once per file and reach only that file's results.
- `crates/onebudgetspec-e2e/tests/journeys/configuration.rs` — each `analysis` key and both `checkpoints` keys from one layer alone, and `repositories`, `provider` and `cache` shown with their value and layer in JSON and text, then flag, environment, project file (found upward), user file and default winning in turn, the binary's `config show` and `config::resolve` agreeing at every step; a named file replacing both from `--config` and `ONEBUDGETSPEC_CONFIG`, the flag winning over the variable; an unknown key, a wrong type and a value out of range refused at every layer naming key and layer, before anything runs; a `checkpoints.fold_limit` below `checkpoints.every` refused naming both keys and their layers; an unreadable settings file and a variable that is not UTF-8 refused naming them; a real check and record saved as a run keep and reload only the project file's (or `--config`'s) `analysis`, none when it states none; two repositories read from a third directory whose project file says otherwise are each judged by their own saved `analysis`, a flag covering both, one that saved none falling to the user file then the default, `config show --unit` naming the same layer, and a budget between the two values changes state when they are swapped.
- `crates/onebudgetspec-e2e/tests/journeys/record.rs` — `record --figures` and a Rust program calling `record_measured` give the same results over four budgets on both sides of a limit in both directions, save the same report and start no command; every refused figure, an unreadable figures document and a destination naming no file are refused, nothing written; a report that cannot be saved or printed exits 3; recorded at two commits, saved as a CI result and as folder entries, `history budget` reads each figure back alike with its value, time, link and samples.
- `crates/onebudgetspec-e2e/tests/journeys/returned_conditions.rs` — returned conditions stay in their result; collisions and malformed ones are errors.
- `crates/onebudgetspec-e2e/tests/journeys/budget_id.rs` — `ONEBUDGETSPEC_BUDGET_ID` reaches every budget's command and no condition's; one generic runner serves two budgets.
- `crates/onebudgetspec-e2e/tests/journeys/command_environment.rs` — working directory, a relative program found from the file's directory, inherited environment, empty result file, no shell.
- `crates/onebudgetspec-e2e/tests/journeys/compatibility.rs` — a program written against the published 0.3.0 and kept as written builds against it and this tree: every public struct by literal and taken apart, every enum matched, `Reporter` implemented; both builds answer the same over saved comparisons, a saved history and a check through `report`; documents carrying every addition load into 0.3.0's types with the same values.
- `crates/onebudgetspec-e2e/tests/journeys/command_stderr.rs` — a failed or unreadable measurement's `error` keeps its exit status and bounded stderr tail, in JSON and text, captured or streamed; a failing condition's diagnostic line too; success unchanged; a long measurement prints a still-measuring line before it ends.
- `crates/onebudgetspec-e2e/tests/journeys/saved_report.rs` — saved comparisons reproduce offline with all catalog rows, ordinary exits and real external reporter diagnostics; a row's result note is a Details bullet, never in a table, and a document without notes renders with no Notes block; standing history deduplicates and bounds reports; base runs of another timeout or measurement give the figures and reasons 0.3.0 recorded, the expected range counting every base run of another timeout; an input saved by `from_history` replays with nothing but its own file, every regression as `history::change` gave it and every output as before saving; other settings, by a flag, a variable or a user file, change nothing in a replay, which then names the settings it was judged with; an input saved without regression details, by an earlier release or not, shows its saved flags and says so once in Markdown, text and diagnostics, and one saved with them does not.
- `crates/onebudgetspec-e2e/tests/journeys/comparison.rs` — over base histories longer than 20 commits, the `report` command's flag is `history::change`'s state: an adverse result outside its step's expected range, whose range, commits, move and σ every flagged row states beside labelled 20-commit figures; a loosened limit that takes the result in accepts it, over it still worse; a change of measurement and a removed budget say what they end; after landing a row follows the base to worse, fixed, accepted, unconfirmed (replays not counted), measured differently or removed; only sound runs count; non-finite figures flag nothing; each value states its time and link; a regression older than 200 runs is stated whole from a compact file, a folder or every run; the committed `history-comparison` fixtures are what `from_history` and `change` give.
- `crates/onebudgetspec-e2e/tests/journeys/report_text.rs` — `report --output text`, the default, over the synthetic observed failed check: plain text, the verdict first, then each failing enforced budget, then report-only failures, flags with their expected range beside the last commits' mean and SD, and baseline notes under a heading saying they do not fail the check; an excluded label keeps an over budget report-only exactly as the exit status does; `--output markdown` and `--json` print what they printed.
- `crates/onebudgetspec-e2e/tests/journeys/report_layout.rs` — over real saved inputs (onepipeline-ui #676, #686, and #686 with a row 0.2.0 flagged and an enforced `error` row), every row in exactly one of Needs attention (open), Within budget and Not measured (collapsed), each reason and diagnostic once inside Details, no row marked, and v0.2.0's verdicts, statistics and exits, its flags now the expected range's.
- `crates/onebudgetspec-e2e/tests/journeys/standing_report.rs` — across successive heads, earlier heads' flags sit in one collapsed section after Details, never the current head's; the section is absent with no earlier flag and no omission, holds only the capacity line when heads were left out; a v0.2.0 body is read and its hidden block round-trips byte-for-byte.
- `crates/onebudgetspec-e2e/tests/journeys/subjects.rs` — `check --subjects` checks each subject from its own directory with its own environment, echoes each `context`, puts an unreadable or empty-selection subject under `unanswered` with its reason, keeps only over results under `--over-only`, opens its text and markdown with the verdict and every over budget by subject before a section per subject, exits 0, 1, 3 and 2 as `check` does, and answers as the library and a plain `check` do.
- `crates/onebudgetspec-e2e/tests/journeys/sample_reporting.rs` — Rust's `Report` with samples, a measured time and a link, run by `check --save-results`, leaves a saved report and run holding them, the reported value the one judged; today's `report` saves 0.3.0's bytes; a non-http(s) link is refused from the budgets file, the reporter and a result file; a budget's own link and `commit_related` reach `list`; saved as CI saves them, `history budget` and `history list` read samples, time and link back, from the export too, a result's link winning over its budget's and a repeated stated time read as a replay.
- `crates/onebudgetspec-e2e/tests/journeys/save_results.rs` — `check --save-results` leaves the JSON document under every verdict with stdout and status unchanged, creates parents, replaces atomically, writes nothing on a refusal, and exits 3 when it cannot write.
- `crates/onebudgetspec-e2e/tests/journeys/rust_report.rs` — a Rust measurement's `report` under a check gives `actual` and `detail`; outside one it writes nothing; a non-finite value or a failed write is an error.
- `crates/onebudgetspec-e2e/tests/journeys/output_streams.rs` — stdout carries only the report; by default commands' output is captured, stderr getting a progress line per budget and, after the report, the bounded tail of each failing budget's output; `--stream-output` streams it live; a command printing 128 MiB to each stream is captured in bounded memory, recording `check`'s peak for its budget; an unwritable report exits 3.
- `crates/onebudgetspec-e2e/tests/journeys/history.rs` — the binary answers every shared history question as the Rust library does, each valid against its root, over a program provider and a real cache, and as `conformance/history/answers` holds it; so does a checkpointed copy of that host, its history a checkpoint and the base pushes after it, one filling in another's run; at every level the tree gives what the list holds under it with its counts, under each filter, a search in any case alike; each state's count is the rows `--state` lists; paging gives every match once in its order, `history change`'s too, its totals the whole change's; the default 7 days shows each latest and every open regression; with no configuration file a checkout's own repository is answered.
- `crates/onebudgetspec-e2e/tests/journeys/history_judged.rs` — the library's own hard cases served as CI entries answer `list`, `tree`, `budget`, `shifts` and `change` as `history::analyse` judges them, on a host holding every entry, after the derived file is deleted, from the newest compact file alone and from a folder that names each unsound run, under the repository's settings and with each one changed by a reader; a change's row has the list's `position`, positive when worse in either direction; a budget worse from the commit a change landed as and then removed reads removed, worse in no answer.
- `crates/onebudgetspec-e2e/tests/journeys/history_rolling.rs` — each base push runs `history roll` in its own checkout with an empty cache and its CI saves what it wrote; a first load is one listing and the newest entry with its checkpoint, a look after new pushes one listing and one download, a new checkpoint's included, as the README charges them, every document the one the same pushes give saved as results and compact histories; it prints its update or one line, reads `checkpoints.every` from the settings, takes a filled run in, leaves no earlier push's checkpoint in its directory, says on stderr that a due checkpoint was put off where the one before cannot be downloaded, and refuses a file that is no valid run with 2 and a host that fails, a checkout too shallow to hold the checkpoint and a directory it cannot make with 3, writing nothing; after a force push that abandoned a checkpoint, a rolling one or an earlier release's compact history, the next one holds only the current branch's commits, built on the newest checkpoint still on it, past the newest page of entries too, or on the results saved where there is none, and is read as its saved runs are.
- `crates/onebudgetspec-e2e/tests/journeys/history_text.rs` — text writes a change by amount, relative change (one decimal under 1%) and σ in both directions, "From 0 to", every value dated, never `× noise`; a regression on steps only the repository's settings found says so; what compact files left out is given by repository in `notes` and by budget in `left_out`, none where nothing was; a settled shift is a step and no shift; a budget not commit related names no suspect, and the commit that loosened its limit is named.
- `crates/onebudgetspec-e2e/tests/journeys/history_export.rs` — `history export` read with plain GETs: every row, budget and shift is the query's answer, a 1, 7 and 60 day window is answered from the files alone as `history list` does, a removed, renamed or moved budget is read by its old file and id, and each change told is its own answer with every row, one named by its branch alone its newest result, pending where it has no result, none without the option; the files are the ones the README names, a later export removes an earlier one's and one that cannot write exits 3; `tree`, `shifts`, `change` and `export` read as dated text; a page no question gives is refused with 2.
- `crates/onebudgetspec-history-query/tests/history_query.rs` — run alone, selected only by the history query's sources: the release binary lists ranked budgets of 20 repositories and 10,000 budgets over 200 commits from a filled cache asking nothing, recording the median for `history-query-seconds`.
- `crates/onebudgetspec-e2e/tests/journeys/history_cache.rs` — over a host with no rolling entry, `history refresh` loads with three listings and one download and no commits, a quiet look is the three listings handed their revisions, a new base commit the listings and one download; a filled cache, read from another process and after the host expired every entry, asks the provider nothing and gives what the entries give; a missing, damaged or behind derived file is rebuilt with no request into the same answer, carried steps and left-out counts among it, and a damaged entry is fetched again once; where two base pushes overlapped, one more download fills the newest file; a compact history of another branch listed under the base hides no base entry; the `testing` writer's directory gives what the provider's does; a change asked about before its result has it after a later refresh; a program cache replaces the host directory and spares an empty disk every download; an entry damaged in its middle, its length and JSON kept, is never read: a current derived file answers asking nothing, and a rebuild fetches it again once, results-only entries too; every question over a filled cache asks nothing, from the binary or another program; a change first `pending` or `unmeasured` has its result after a refresh that follows it; a results-only repository loads with five requests; a checkpointed history costs one download a base push and one at a new checkpoint, answering as a cold read, each as the README charges it; past `checkpoints.fold_limit` or from a listing cut short nothing after the checkpoint is downloaded and every document carries `past_fold_limit` or `listing_incomplete` with no rows, `history budget` refusing with 2, a filled cache and a saved change against it keeping no row until a new checkpoint; a whole listing folds past a gap; with no checkpoint every listed push is folded as `history::fold(None, …)` folds it; a download failing midway folds nothing until a retry; an old push listed first hides no update; an update naming another commit, filling in runs that cannot fold, not reading or of another version, folds its own run alone, and a push whose own run is not its commit's is left out; a listing cut short that holds a push for every commit after the checkpoint is folded; a cached fold damaged, altered under its digest or of another checkpoint or updates is folded again asking nothing; a newest checkpoint that does not read is named and the one before it read with the pushes after; a push of a commit no longer of the branch sends for the commits once; a results entry an earlier release cached without its `history-update.json` is fetched again once and its filled runs folded, as a cold read gives; a refresh of two repositories holds and prints each one's own history and cost; a provider that cannot start is named with its setting; a host cache that cannot be written is named by its directory, and one that cannot record a claim is used without it; the README's settings example states the defaults it says it does, and its wait and claim the library's; with no directory for the host cache, refresh is refused with 2.
- `crates/onebudgetspec-e2e/tests/journeys/history_claims.rs` — two processes started together fetch each listing and entry once between them, the other seen waiting first, on an empty cache, after a new entry and when nothing is new, with the host directory and the README's cache program, two binaries and the binary beside a Rust SDK program; a claim held past 15 seconds is renewed and never granted to the one waiting; a holder killed mid-listing or mid-download leaves the one waiting to repeat only that request; a failed request leaves it to ask itself; a get/put-only cache still leaves both the full history; eight takers of a lapsed claim in the README's cache get it once, which refuses malformed requests, keeps a claim to its holder's mark and clears a dead taker's directory.
- `crates/onebudgetspec-e2e/tests/journeys/folder.rs` — `check --record` and `record --record` fill a folder under the provider's repository, commit and branch that is then read as a history, each run named safely inside it and keeping only the project file's `analysis`; a checkout the provider cannot name or in a directory not named in UTF-8, uncommitted changes, a repository with no folder and `--subjects` beside `--record` or `--when-load-below` are refused with 2, nothing measured or recorded; a run that cannot be recorded exits 3 and is still printed.
- `crates/onebudgetspec-e2e/tests/journeys/quiet_host.rs` — `--when-load-below` waits and measures once the load falls, exits 4 having measured and recorded nothing when `--wait-at-most` passes, and refuses with 2 where no load is reported or `--wait-at-most` has none to wait for.
- `crates/onebudgetspec-e2e/tests/journeys/readme.rs` — what the README and AGENTS.md restate is the binary's: each synopsis names every flag its verb's `--help` lists, and every order `--sort` has, the history questions and each SDK's and Rust's calls named are `history --help`'s, the history roots named are the bundle's, a row's states and paging defaults are `--help`'s, the artifacts and files a repository provides are the ones the library reads, the folder example is settings `config show` accepts, and the defaults the settings section states are the library's.
- `crates/onebudgetspec-e2e/tests/journeys/host.rs` — host values each platform supplies (load on Linux and macOS, available memory on Linux and Windows), `unknown` conditions, the file path and ordered times.
- `crates/onebudgetspec-e2e/tests/journeys/files.rs` — the default file, several files, a missing file refused.
- `crates/onebudgetspec-e2e/tests/journeys/selection.rs` — id, label and excluded-label filters together; unknown ids refused.
- `crates/onebudgetspec-e2e/tests/journeys/discovery.rs` — recursive discovery in path order, `.gitignore`, cross-file ids, invalid nested files.
- `crates/onebudgetspec-e2e/tests/journeys/invalid_files.rs` — every invalid shape refused with 2, naming file and key, running nothing.
- `crates/onebudgetspec-e2e/tests/journeys/text_output.rs` — the verdict and every over and errored budget first, then one block per result opening with its verdict, host readings on their own line, only a failing result's detail, cut to a stated bound; the JSON keeps it whole.
- `crates/onebudgetspec-e2e/tests/journeys/json_flag.rs` — `--json` equals `--output json` on every verb but `history refresh`, which refuses both as the README says.
- `crates/onebudgetspec-e2e/tests/journeys/list.rs` — `list` under every selection, running nothing.
- `crates/onebudgetspec-e2e/tests/journeys/validate.rs` — `validate` accepts a good file, running nothing.
- `crates/onebudgetspec-packaging-e2e/tests/packaging/cli_wheel.rs` — the wheel's binary checks a case exactly as the cargo build does; the sequential native release builder installs wheel, npm and Cargo products, drives a real check, and proves payload reuse.
- `crates/onebudgetspec-packaging-e2e/tests/packaging/npm_launcher.rs` — the launcher runs its carrier like the cargo build, and refuses a missing, broken or killed one.
- `crates/onebudgetspec-packaging-e2e/tests/packaging/sdk_python.rs` — the SDK wheel pins `onebudgetspec-cli` at the workspace version, and installed beside it answers a conformance case through every call, `check_subjects` included, typed; a Python runner's `report` reaches that binary's check, and its samples, measured time and link a saved report and run; every history call answers the shared history questions as the binary does.
- `crates/onebudgetspec-packaging-e2e/tests/packaging/sdk_typescript.rs` — the SDK tarball takes `@onebudgetspec/cli` as an optional dependency at the workspace version, answers a conformance case through every call beside the launcher, and type-checks a consumer; a JavaScript runner's `report` reaches the launcher's check, and its samples, measured time and link a saved report and run; every history call answers the shared history questions as the binary does; `@onebudgetspec/sdk/range` gives the launcher's ranges.
<!-- llmlint: ignore-end[instruction_layer_localized] -->

## Commits, releases, and merging

- **Squash-merge only, via PR, with auto-merge**; head branches auto-delete; admins may
  override. `just governance` applies it; `just governance --verify` reads it back.
- **Required checks: exactly `check` and `pr-title`.** llmlint becomes required when
  publishing is provisioned; until then there is no harness credential and its job is
  skipped. Provisioning re-runs `just governance` with `llmlint` added and
  `--allow-missing-llmlint` dropped.
- **Tiers:** pull requests and merges run `just check` (affected); the release pull
  request release-plz opens runs `just check-all` once, since merging it releases; the
  release workflows only build, publish and then install what they published.
- **Releases:** Conventional Commits drive release-plz (pre-1.0: `feat` bumps minor,
  `fix`/`perf` patch). Merging its release PR tags and cuts the GitHub Release that
  publishes. The five target names in `release-targets.toml` are a contract with other
  repositories; never rename one.
- **Secrets and variables** are the user's to provision; never create one, or a registry
  package, from here. Jobs needing one are skipped by a guard until it exists.

## Invariants

- No warnings-only mode; a suppression carries its reason at its site.
- Journeys drive the built binary and installed packages over real files and commands;
  never double the layer under test.
- A budgets file is untrusted input, validated at the boundary.
- Scripts are quiet on success and name the error and a next step on failure.

## Keeping the allowlist current

Add a routine command to `.claude/settings.json` rather than re-approving it; keep it narrow.
