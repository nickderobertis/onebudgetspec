# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.4.7](https://github.com/nickderobertis/onebudgetspec/compare/v0.4.6...v0.4.7) - 2026-12-28

### Added

- *(sdk)* work out a step's expected range at any confidence in the browser ([#141](https://github.com/nickderobertis/onebudgetspec/pull/141))

## [0.4.6](https://github.com/nickderobertis/onebudgetspec/compare/v0.4.5...v0.4.6) - 2026-12-27

### Fixed

- *(core)* write a compact history that reads back when older runs are folded in ([#137](https://github.com/nickderobertis/onebudgetspec/pull/137))

## [0.4.5](https://github.com/nickderobertis/onebudgetspec/compare/v0.4.4...v0.4.5) - 2026-12-25

### Performance

- *(core)* look up each result's budget by key when validating a run ([#135](https://github.com/nickderobertis/onebudgetspec/pull/135))

### Performance

- *(history)* checking a saved run finds each result's budget in constant time, so it grows linearly with the run's budgets

## [0.4.4](https://github.com/nickderobertis/onebudgetspec/compare/v0.4.3...v0.4.4) - 2026-12-25

### Fixed

- *(history)* sign change positions by direction and end a removed budget's regression ([#132](https://github.com/nickderobertis/onebudgetspec/pull/132))

### Fixed

- *(history)* a `history-change` row's `position` is positive when worse under `min` too, as in `history-list`; so is `Standing::Judged`'s
- *(history)* a budget that was worse and is then removed reads as removed in every history document: `normal` with `removed` set and no open regression. The Rust `history::row` still gives its state as it stood before the removal

## [0.4.3](https://github.com/nickderobertis/onebudgetspec/compare/v0.4.2...v0.4.3) - 2026-12-24

### Fixed

- *(history)* roll only onto a checkpoint whose commit is on the push's branch ([#128](https://github.com/nickderobertis/onebudgetspec/pull/128))

## [0.4.2](https://github.com/nickderobertis/onebudgetspec/compare/v0.4.1...v0.4.2) - 2026-12-24

### Added

- *(history)* roll each base push's update forward from the previous one, read from one file ([#124](https://github.com/nickderobertis/onebudgetspec/pull/124))

## [0.4.1](https://github.com/nickderobertis/onebudgetspec/compare/v0.4.0...v0.4.1) - 2026-12-23

### Added

- *(history)* read budget history as a checkpoint plus the base pushes after it ([#121](https://github.com/nickderobertis/onebudgetspec/pull/121))

## [0.4.0](https://github.com/nickderobertis/onebudgetspec/compare/v0.3.5...v0.4.0) - 2026-12-23

### Performance

- *(history)* analyse shifts one budget at a time and bound what a cross-unit list holds ([#116](https://github.com/nickderobertis/onebudgetspec/pull/116))

## [0.3.5](https://github.com/nickderobertis/onebudgetspec/compare/v0.3.4...v0.3.5) - 2026-12-23

### Performance

- *(history)* load only the budgets a tree, budget or change query answers for ([#113](https://github.com/nickderobertis/onebudgetspec/pull/113))

## [0.3.4](https://github.com/nickderobertis/onebudgetspec/compare/v0.3.3...v0.3.4) - 2026-12-22

### Added

- *(history)* export every change's suspected commits, each point's position and its own link ([#110](https://github.com/nickderobertis/onebudgetspec/pull/110))

## [0.3.3](https://github.com/nickderobertis/onebudgetspec/compare/v0.3.2...v0.3.3) - 2026-12-21

### Added

- query budget history, baseline steps, ranked changes and suspected commits, with optional samples ([#108](https://github.com/nickderobertis/onebudgetspec/pull/108))
- read saved results through a provider and share one cache per host ([#107](https://github.com/nickderobertis/onebudgetspec/pull/107))
- judge a pull request's budgets against their whole history ([#106](https://github.com/nickderobertis/onebudgetspec/pull/106))
- save 200 commits of budget history in one compact file ([#105](https://github.com/nickderobertis/onebudgetspec/pull/105))
- follow a budget's regression until it is fixed, accepted or measured differently ([#103](https://github.com/nickderobertis/onebudgetspec/pull/103))

## [0.3.2](https://github.com/nickderobertis/onebudgetspec/compare/v0.3.1...v0.3.2) - 2026-12-21

### Added

- find lasting shifts and gradual moves in a budget's saved results ([#101](https://github.com/nickderobertis/onebudgetspec/pull/101))

## [0.3.1](https://github.com/nickderobertis/onebudgetspec/compare/v0.3.0...v0.3.1) - 2026-12-21

### Added

- carry samples, measured times, links and settings with budget results ([#99](https://github.com/nickderobertis/onebudgetspec/pull/99))

## [0.3.0](https://github.com/nickderobertis/onebudgetspec/compare/v0.2.2...v0.3.0) - 2026-12-09

### Added

- *(output)* [**breaking**] lead check and report text with the verdict and each failing budget's limit; machines read --json ([#76](https://github.com/nickderobertis/onebudgetspec/pull/76))

## [0.2.2](https://github.com/nickderobertis/onebudgetspec/compare/v0.2.1...v0.2.2) - 2026-11-10

### Added

- check a budget selection once per given subject, each in its own directory and environment ([#69](https://github.com/nickderobertis/onebudgetspec/pull/69))

## [0.2.1](https://github.com/nickderobertis/onebudgetspec/compare/v0.2.0...v0.2.1) - 2026-11-08

### Added

- *(report)* lead the budget report with what needs attention ([#62](https://github.com/nickderobertis/onebudgetspec/pull/62))

## [0.2.0](https://github.com/nickderobertis/onebudgetspec/compare/v0.1.6...v0.2.0) - 2026-11-07

### Added

- *(check)* save a check's results to a file ([#54](https://github.com/nickderobertis/onebudgetspec/pull/54))

## [0.1.6](https://github.com/nickderobertis/onebudgetspec/compare/v0.1.5...v0.1.6) - 2026-11-05

### Added

- *(report)* compare budget observations with recent base runs ([#43](https://github.com/nickderobertis/onebudgetspec/pull/43))

### Fixed

- *(core)* format the saved budget run fixture ([#46](https://github.com/nickderobertis/onebudgetspec/pull/46))

## [0.1.5](https://github.com/nickderobertis/onebudgetspec/compare/v0.1.4...v0.1.5) - 2026-10-13

### Fixed

- *(deps)* read budgets files with serde-saphyr in place of serde_norway ([#35](https://github.com/nickderobertis/onebudgetspec/pull/35))

## [0.1.4](https://github.com/nickderobertis/onebudgetspec/compare/v0.1.3...v0.1.4) - 2026-10-08

### Added

- *(check)* print each result's detail under its line in text output ([#26](https://github.com/nickderobertis/onebudgetspec/pull/26))

## [0.1.3](https://github.com/nickderobertis/onebudgetspec/compare/v0.1.2...v0.1.3) - 2026-10-06

### Added

- tell a budget's command its id and give each SDK an in-process reporter ([#22](https://github.com/nickderobertis/onebudgetspec/pull/22))

## [0.1.2](https://github.com/nickderobertis/onebudgetspec/compare/v0.1.1...v0.1.2) - 2026-10-06

### Added

- build, test and release onebudgetspec for Windows on x86_64 and aarch64 ([#15](https://github.com/nickderobertis/onebudgetspec/pull/15))

## [0.1.1](https://github.com/nickderobertis/onebudgetspec/compare/v0.1.0...v0.1.1) - 2026-10-06

### Fixed

- report why a budget's command failed, with its stderr, in the result's error ([#8](https://github.com/nickderobertis/onebudgetspec/pull/8))

## [0.1.0](https://github.com/nickderobertis/onebudgetspec/releases/tag/v0.1.0) - 2026-10-05

### Added

- *(sdk)* check budgets from Python and TypeScript at parity with the CLI ([#4](https://github.com/nickderobertis/onebudgetspec/pull/4))
- register budgets in nested YAML files and gate on them from a Rust SDK and CLI ([#3](https://github.com/nickderobertis/onebudgetspec/pull/3))
