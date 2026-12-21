"""The onebudgetspec Python SDK: check, validate and list budgets through the binary.

``check_subjects`` checks one selection once per subject, each in its own directory and
environment. ``record`` turns figures measured elsewhere into the check report, running no
command; ``config_show`` reports every setting in force and where it came from. Every call
takes ``config`` and ``set``, the settings file and the flags it would pass.

Each call runs the ``onebudgetspec`` binary once and returns its JSON report as a model
generated from ``onebudgetspec schema``. ``report`` is the one call that runs no binary: a
``reported`` budget's command uses it to write its result.
"""

from ._client import (
    BINARY_ENV,
    CLI_DISTRIBUTION,
    OnebudgetspecError,
    StrPath,
    check,
    check_subjects,
    compare,
    config_show,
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
from ._generated.list_report import ListedBudget, ListReport, Measure
from ._generated.publish_request import HistoricalFlag, PublishRequest
from ._generated.report_history import HistoryEntry, ReportHistory
from ._generated.rolling_history import RollingHistory
from ._generated.subjects import Subject, Subjects
from ._generated.subjects_report import SubjectReport, SubjectsReport, Unanswered
from ._report import report

__all__ = [
    "Analysis",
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
    "list_budgets",
    "record",
    "report",
    "resolve_binary",
    "render_markdown",
    "schema",
    "validate",
]

#: The version of this package, which releases in lock step with the ``onebudgetspec`` binary.
__version__ = "0.3.2"
