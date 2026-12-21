/** The onebudgetspec TypeScript SDK: check, validate and list budgets through the binary,
 * check one selection once per subject with `checkSubjects`, `record` figures measured
 * elsewhere as the check report, show the settings in force with `configShow`, and `report`
 * a `reported` budget's result from the command that measures it. Every call takes `config`
 * and `set`, the settings file and the flags it would pass. */

import type { CheckResult } from "./generated/check-report.ts";
import type { Setting } from "./generated/config-show.ts";
import type { ListedBudget } from "./generated/list-report.ts";

export {
  BINARY_ENV,
  type CheckOptions,
  CLI_PACKAGE,
  type CompareOptions,
  check,
  type CheckSubjectsOptions,
  checkSubjects,
  compare,
  type ConfigShowOptions,
  configShow,
  type FileOptions,
  type ListOptions,
  listBudgets,
  OnebudgetspecError,
  type Program,
  type RecordOptions,
  record,
  renderMarkdown,
  resolveBinary,
  type SchemaOptions,
  type SelectionOptions,
  type SettingsOptions,
  schema,
  type ValidateOptions,
  validate,
} from "./client.ts";
export type { CheckReport, CheckResult, Host, Link } from "./generated/check-report.ts";
export type { Analysis, ConfigShow, CountSetting, Setting } from "./generated/config-show.ts";
export type { FigureDocument, Figures } from "./generated/figures.ts";
export type { ListedBudget, ListReport } from "./generated/list-report.ts";
export { SCHEMA_BUNDLE_VERSION } from "./generated/schemas.ts";
export { type ReportOptions, report } from "./report.ts";

/** A result's verdict: `within`, `over` or `error`. */
export type Verdict = CheckResult["verdict"];
/** Which side of the threshold is within. */
export type Direction = CheckResult["direction"];
/** How a budget's value is measured. */
export type Measure = ListedBudget["measure"];
/** Where a setting's value came from: `flag`, `environment`, `project`, `user` or `default`. */
export type Layer = Setting["layer"];

/** The version of this package, which releases in lock step with the `onebudgetspec` binary. */
export const VERSION = "0.3.2";

export type {
  BudgetRun,
  ResultNote,
  SavedAnalysis,
  UnavailableBudget,
} from "./generated/budget-run.ts";
export type { ComparisonInput } from "./generated/comparison-input.ts";
export type {
  ComparisonAnalysis,
  ComparisonReport,
  ComparisonRow,
  JudgedBudget,
  Regression,
  RemovedBudget,
  Step,
} from "./generated/comparison-report.ts";
export type { DeliveryResult } from "./generated/delivery-result.ts";
export type { HistoricalFlag, PublishRequest } from "./generated/publish-request.ts";
export type { HistoryEntry, ReportHistory } from "./generated/report-history.ts";
export type { RollingHistory } from "./generated/rolling-history.ts";
export type { Subject, Subjects } from "./generated/subjects.ts";
export type {
  SubjectReport,
  SubjectsReport,
  Unanswered,
} from "./generated/subjects-report.ts";
