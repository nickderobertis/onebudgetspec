"""The onebudgetspec Python SDK: check, validate and list budgets through the binary.

``check_subjects`` checks one selection once per subject, each in its own directory and
environment. ``record`` turns figures measured elsewhere into the check report, running no
command; ``config_show`` reports every setting in force and where it came from. Every call
takes ``config`` and ``set``, the settings file and the flags it would pass.

The ``history_*`` calls ask the saved history of one or more repositories, read through the
configured ``provider`` into the host's cache: ``history_list``, ``history_tree``,
``history_budget``, ``history_shifts`` and ``history_change`` answer one question each,
``history_export`` writes it all as static files and ``history_refresh`` looks for newer
results. Unlike a check, any status but 0 raises.

Each call runs the ``onebudgetspec`` binary once and returns its JSON report as a model
generated from ``onebudgetspec schema``. ``report`` is the one call that runs no binary: a
``reported`` budget's command uses it to write its result.
"""

from ._client import (
    BINARY_ENV,
    CLI_DISTRIBUTION,
    ExportChange,
    HistoryUnavailableError,
    OnebudgetspecError,
    Sort,
    StrPath,
    check,
    check_subjects,
    compare,
    config_show,
    history_budget,
    history_change,
    history_export,
    history_list,
    history_refresh,
    history_roll,
    history_shifts,
    history_tree,
    list_budgets,
    record,
    render_markdown,
    resolve_binary,
    schema,
    validate,
)
from ._generated import SCHEMA_BUNDLE_VERSION
from ._generated.budget_run import BudgetRun, ResultNote, SavedAnalysis, UnavailableBudget
from ._generated.check_report import CheckReport, CheckResult, Direction, Host, Link, Verdict
from ._generated.comparison_input import ComparisonInput
from ._generated.comparison_report import (
    ComparisonAnalysis,
    ComparisonReport,
    ComparisonRow,
    JudgedBudget,
    Regression,
    RemovedBudget,
    Step,
)
from ._generated.config_show import Analysis, ConfigShow, CountSetting, Layer, Setting
from ._generated.delivery_result import DeliveryResult
from ._generated.figures import FigureDocument, Figures
from ._generated.history_budget import HistoryBudget
from ._generated.history_change import HistoryChange
from ._generated.history_index import HistoryIndex
from ._generated.history_list import BudgetRow, BudgetState, HistoryList, Totals
from ._generated.history_shifts import HistoryShifts, Shift
from ._generated.history_tree import HistoryTree, TreeChild
from ._generated.history_unavailable import (
    CheckpointCommit,
    HistoryUnavailable,
    ListingIncomplete,
    PastFoldLimit,
)
from ._generated.history_update import HistoryUpdate
from ._generated.list_report import ListedBudget, ListReport, Measure
from ._generated.publish_request import HistoricalFlag, PublishRequest
from ._generated.report_history import HistoryEntry, ReportHistory
from ._generated.rolling_history import RollingHistory
from ._generated.subjects import Subject, Subjects
from ._generated.subjects_report import SubjectReport, SubjectsReport, Unanswered
from ._report import report

__all__ = [
    "Analysis",
    "BudgetRow",
    "BudgetState",
    "ExportChange",
    "HistoryBudget",
    "HistoryChange",
    "HistoryIndex",
    "HistoryList",
    "HistoryShifts",
    "HistoryTree",
    "HistoryUnavailable",
    "HistoryUnavailableError",
    "HistoryUpdate",
    "CheckpointCommit",
    "ListingIncomplete",
    "PastFoldLimit",
    "Shift",
    "Sort",
    "Totals",
    "TreeChild",
    "BINARY_ENV",
    "ConfigShow",
    "CountSetting",
    "FigureDocument",
    "Figures",
    "Layer",
    "Link",
    "SavedAnalysis",
    "Setting",
    "BudgetRun",
    "UnavailableBudget",
    "ResultNote",
    "ComparisonRow",
    "ComparisonAnalysis",
    "JudgedBudget",
    "Regression",
    "RemovedBudget",
    "Step",
    "HistoricalFlag",
    "HistoryEntry",
    "ComparisonInput",
    "ComparisonReport",
    "RollingHistory",
    "PublishRequest",
    "DeliveryResult",
    "ReportHistory",
    "CLI_DISTRIBUTION",
    "SCHEMA_BUNDLE_VERSION",
    "CheckReport",
    "CheckResult",
    "Direction",
    "Host",
    "ListReport",
    "ListedBudget",
    "Measure",
    "OnebudgetspecError",
    "StrPath",
    "Subject",
    "SubjectReport",
    "Subjects",
    "SubjectsReport",
    "Unanswered",
    "Verdict",
    "__version__",
    "check",
    "check_subjects",
    "compare",
    "config_show",
    "history_budget",
    "history_change",
    "history_export",
    "history_list",
    "history_refresh",
    "history_roll",
    "history_shifts",
    "history_tree",
    "list_budgets",
    "record",
    "report",
    "resolve_binary",
    "render_markdown",
    "schema",
    "validate",
]

#: The version of this package, which releases in lock step with the ``onebudgetspec`` binary.
__version__ = "0.4.3"
