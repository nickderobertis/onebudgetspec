"""Run the ``onebudgetspec`` binary once per call and read the JSON report it prints.

Nothing here measures, loads or selects a budget: the binary does all of it, and this
module turns a call into its argv and its stdout into the generated report type, after
validating it against the schema that type was generated from.
"""

import importlib.metadata
import json
import math
import os
import shutil
import subprocess
from collections.abc import Callable, Mapping, Sequence
from datetime import datetime
from pathlib import Path
from typing import Any, Literal, NamedTuple, TypeVar

from jsonschema import Draft202012Validator, FormatChecker
from pydantic import BaseModel, JsonValue, ValidationError

from ._generated import BUNDLE_ROOTS
from ._generated.check_report import CheckReport
from ._generated.comparison_report import ComparisonReport
from ._generated.config_show import ConfigShow
from ._generated.figures import FigureDocument, Figures
from ._generated.history_budget import HistoryBudget
from ._generated.history_change import HistoryChange
from ._generated.history_index import HistoryIndex
from ._generated.history_list import BudgetState, HistoryList
from ._generated.history_shifts import HistoryShifts
from ._generated.history_tree import HistoryTree
from ._generated.history_unavailable import HistoryUnavailable
from ._generated.history_update import HistoryUpdate
from ._generated.list_report import ListReport
from ._generated.schemas import REPORT_SCHEMAS
from ._generated.subjects import Subjects
from ._generated.subjects_report import SubjectsReport
from ._rfc3339 import date_time_problem

#: The environment variable naming the binary when no explicit one is passed.
BINARY_ENV = "ONEBUDGETSPEC_BIN"
#: The distribution whose wheel carries the binary.
CLI_DISTRIBUTION = "onebudgetspec-cli"
_EXECUTABLE = "onebudgetspec"
#: Where installing the cli wheel puts its binary, as the RECORD names it: the environment's
#: scripts directory, ``bin`` on Linux and macOS and ``Scripts`` on Windows, whose binary is
#: an ``.exe``.
_WHEEL_SCRIPTS = frozenset({("bin", _EXECUTABLE), ("Scripts", f"{_EXECUTABLE}.exe")})
#: The statuses whose stdout is a report: within, over and error. A verdict is in the
#: report, so none of them is an exception.
_REPORTED = frozenset({0, 1, 3})
#: The one status whose stdout is an answer to a question that measures nothing, such as
#: ``config show`` or a ``history`` question: 2 refuses the question and 3 is a cache or
#: provider that failed, each with only a message.
_ANSWERED = frozenset({0})

#: A filesystem path, as a string or a path object.
StrPath = str | os.PathLike[str]
_Report = TypeVar("_Report", bound=BaseModel)


class OnebudgetspecError(RuntimeError):
    """The binary refused the call, could not run, or printed no report.

    ``str(error)`` is the binary's own message when it gave one. ``exit_code`` is its exit
    status, ``2`` for an invalid invocation or budgets file, and ``None`` when no binary ran.
    """

    def __init__(self, message: str, *, exit_code: int | None) -> None:
        """Keep the message and the exit status, ``None`` when nothing ran."""
        super().__init__(message)
        self.exit_code = exit_code


class HistoryUnavailableError(OnebudgetspecError):
    """A repository's history is unavailable, so ``history_budget`` has no budget to tell.

    Raised with exit status ``2`` where the binary printed its ``history-unavailable``
    document: ``unavailable`` holds it, its ``past_fold_limit`` set where more base pushes
    follow the newest checkpoint than a reader folds, its ``listing_incomplete`` where the
    host's listing of base pushes stopped short. ``str(error)`` is the binary's message.
    """

    def __init__(self, message: str, *, unavailable: HistoryUnavailable) -> None:
        """Keep the message and the document, under exit status 2."""
        super().__init__(message, exit_code=2)
        self.unavailable = unavailable


def _unavailable(stdout: bytes) -> HistoryUnavailable | None:
    """The ``history-unavailable`` document ``stdout`` holds, when it holds one.

    Held to its schema root, every count's width among it, as a report is, then read strictly:
    anything else, a count past its width or a number written as a string, is no such
    document, and the refusal is the plain error.
    """
    try:
        document = json.loads(stdout)
    except ValueError:
        return None
    if not _VALIDATORS["history-unavailable"].is_valid(document):
        return None
    try:
        return HistoryUnavailable.model_validate_json(stdout, strict=True)
    except ValidationError:
        return None


def _bundled() -> Path | None:
    """The binary the ``onebudgetspec-cli`` wheel installed, when it is installed."""
    try:
        distribution = importlib.metadata.distribution(CLI_DISTRIBUTION)
    except importlib.metadata.PackageNotFoundError:
        return None
    for file in distribution.files or ():
        if (file.parent.name, file.name) in _WHEEL_SCRIPTS:
            path = Path(os.path.normpath(Path(str(distribution.locate_file(file)))))
            if path.is_file():
                return path
    return None


def resolve_binary(binary: StrPath | None = None) -> Path:
    """The binary a call runs.

    In order: ``binary`` when given, then ``ONEBUDGETSPEC_BIN`` when set and non-empty, then
    the binary the ``onebudgetspec-cli`` wheel installed, then ``onebudgetspec`` on ``PATH``.

    Raises:
        OnebudgetspecError: none of them names a binary.
    """
    if binary is not None:
        return Path(binary)
    from_environment = os.environ.get(BINARY_ENV)
    if from_environment:
        return Path(from_environment)
    bundled = _bundled()
    if bundled is not None:
        return bundled
    on_path = shutil.which(_EXECUTABLE)
    if on_path is not None:
        return Path(on_path)
    raise OnebudgetspecError(
        f"onebudgetspec: no binary found; install {CLI_DISTRIBUTION}, put {_EXECUTABLE} "
        f"on PATH, set {BINARY_ENV}, or pass binary=",
        exit_code=None,
    )


def _values(name: str, values: Sequence[str] | None) -> list[str]:
    """``values`` as a list, refusing a lone string, which would split into characters."""
    if values is None:
        return []
    if isinstance(values, str) or not all(isinstance(value, str) for value in values):
        raise TypeError(f"{name} must be a sequence of strings, not {values!r}")
    return list(values)


def _paths(paths: Sequence[StrPath] | None) -> list[str]:
    if paths is None:
        return []
    if isinstance(paths, (str, os.PathLike)):
        raise TypeError(f"paths must be a sequence of paths, not {paths!r}")
    return [os.fspath(path) for path in paths]


def _files(paths: Sequence[StrPath] | None, recursive: bool) -> list[str]:
    """The flags and operands naming the budgets files, after ``--`` so none reads as a flag."""
    if not isinstance(recursive, bool):
        raise TypeError(f"recursive must be True or False, not {recursive!r}")
    return [*(["--recursive"] if recursive else []), "--", *_paths(paths)]


def _selection(
    ids: Sequence[str] | None,
    labels: Sequence[str] | None,
    exclude_labels: Sequence[str] | None,
) -> list[str]:
    """The selection flags, each value joined to its flag so none can read as a flag."""
    return [
        f"{flag}={value}"
        for flag, name, values in (
            ("--id", "ids", ids),
            ("--label", "labels", labels),
            ("--exclude-label", "exclude_labels", exclude_labels),
        )
        for value in _values(name, values)
    ]


def _settings(config: StrPath | None, settings: Mapping[str, JsonValue] | None) -> list[str]:
    """``--config``, and one ``--set PATH=VALUE`` per setting.

    Each value is written as JSON, which the binary reads as the YAML it also is.
    """
    flags = [] if config is None else [f"--config={os.fspath(config)}"]
    if settings is None:
        return flags
    if not isinstance(settings, Mapping):
        raise TypeError(f"set must be a mapping of dotted paths to values, not {settings!r}")
    for path, value in settings.items():
        if not isinstance(path, str) or not path or "=" in path:
            raise TypeError(
                f"a setting's path must be a dotted name such as analysis.confidence, not {path!r}"
            )
        try:
            text = json.dumps(value, allow_nan=False)
        except (TypeError, ValueError) as error:
            raise TypeError(f"setting {path}: {value!r} is not a finite JSON value") from error
        flags.append(f"--set={path}={text}")
    return flags


def _run(
    binary: StrPath | None,
    args: list[str],
    cwd: StrPath | None,
    stdin: bytes | None = None,
    *,
    reported: frozenset[int] = _REPORTED,
) -> bytes:
    """Run the binary with ``args`` and return its stdout, or raise with its message.

    ``stdin`` is written to the binary's standard input; without it, the binary reads none.
    ``reported`` are the statuses whose stdout is the answer; any other raises.
    """
    program = resolve_binary(binary)
    try:
        completed = subprocess.run(
            [os.fspath(program), *args],
            cwd=cwd,
            input=stdin,
            stdin=subprocess.DEVNULL if stdin is None else None,
            capture_output=True,
            check=False,
        )
    except OSError as error:
        raise OnebudgetspecError(
            f"onebudgetspec: cannot run {program}: {error}", exit_code=None
        ) from error
    if completed.returncode in reported:
        return completed.stdout
    status = completed.returncode
    message = completed.stderr.decode(errors="replace").strip()
    if not message:
        ended = f"was terminated by signal {-status}" if status < 0 else f"exited {status}"
        message = f"onebudgetspec: {program} {ended} with no message"
    if status == 2 and (unavailable := _unavailable(completed.stdout)) is not None:
        raise HistoryUnavailableError(message, unavailable=unavailable)
    raise OnebudgetspecError(message, exit_code=status)


#: Every format the report schemas name, checked: the timestamps, and the numeric widths
#: the binary's Rust types carry. A format applies only to its own JSON type; the schema's
#: ``type`` refuses any other.
_FORMATS = FormatChecker(formats=())


@_FORMATS.checks("date-time")
def _is_date_time(value: object) -> bool:
    """An RFC 3339 time as the binary reads it: a day its month has, every field in range.

    A second of 60 and year 0 pass here, as the binary reads and writes them; the report's
    ``datetime`` models then refuse each, naming its field.
    """
    return not isinstance(value, str) or date_time_problem(value) is None


def _is_unsigned(bits: int) -> Callable[[object], bool]:
    """A check that an integer fits in ``bits`` unsigned bits."""

    def check(value: object) -> bool:
        if isinstance(value, bool) or not isinstance(value, int):
            return True
        return 0 <= value < 2**bits

    return check


_FORMATS.checks("uint32")(_is_unsigned(32))
_FORMATS.checks("uint64")(_is_unsigned(64))
# Rust's `usize`, 64 bits on every platform the binary is built for.
_FORMATS.checks("uint")(_is_unsigned(64))


@_FORMATS.checks("double")
def _is_double(value: object) -> bool:
    """A finite number; JSON holds no infinity, but a literal too large reads as one."""
    return not isinstance(value, float) or math.isfinite(value)


def _formats_named(schema: object) -> set[str]:
    """Every ``format`` a JSON Schema names, at any depth."""
    match schema:
        case {"format": str(name), **rest}:
            return {name}.union(*(_formats_named(value) for value in rest.values()))
        case dict():
            return set().union(*(_formats_named(value) for value in schema.values()))
        case list():
            return set().union(*(_formats_named(item) for item in schema))
        case _:
            return set()


def _require_validators(schemas: object) -> None:
    """Refuse report schemas naming a format no validator here checks.

    ``FormatChecker`` passes a format it has no check for, so a report schema naming one would
    let its values through unchecked; this makes that a failure at import instead.

    Raises:
        OnebudgetspecError: a format the schemas name has no validator in this module.
    """
    unchecked = sorted(_formats_named(schemas) - set(_FORMATS.checkers))
    if unchecked:
        raise OnebudgetspecError(
            f"onebudgetspec: the report schemas name the format(s) {unchecked}, which this SDK "
            "has no validator for, so it cannot check the binary's reports; install the "
            "onebudgetspec-sdk release that matches the binary, or, developing this SDK, add a "
            "validator for each to onebudgetspec_sdk/_client.py",
            exit_code=None,
        )


_require_validators(REPORT_SCHEMAS)
_VALIDATORS = {
    root: Draft202012Validator(schema, format_checker=_FORMATS)
    for root, schema in REPORT_SCHEMAS.items()
}


def _report(model: type[_Report], root: str, stdout: bytes) -> _Report:
    """``stdout`` as ``model``, once it is valid against the schema root ``root``."""
    try:
        document = json.loads(stdout)
    except ValueError as error:
        raise OnebudgetspecError(
            f"onebudgetspec: the binary printed no JSON: {error}", exit_code=None
        ) from error
    problems = [
        f"{'/'.join(str(part) for part in error.absolute_path) or '(report)'}: {error.message}"
        for error in _VALIDATORS[root].iter_errors(document)
    ]
    if problems:
        raise OnebudgetspecError(
            f"onebudgetspec: the binary printed no valid {root}: {'; '.join(sorted(problems))}",
            exit_code=None,
        )
    try:
        # Strict: a report field of the wrong JSON type is refused, never coerced.
        return model.model_validate_json(stdout, strict=True)
    except ValidationError as error:
        raise OnebudgetspecError(
            f"onebudgetspec: the binary printed no valid {root}: {error}", exit_code=None
        ) from error


def check(
    paths: Sequence[StrPath] | None = None,
    ids: Sequence[str] | None = None,
    labels: Sequence[str] | None = None,
    exclude_labels: Sequence[str] | None = None,
    recursive: bool = False,
    cwd: StrPath | None = None,
    *,
    save_results: StrPath | None = None,
    config: StrPath | None = None,
    set: Mapping[str, JsonValue] | None = None,
    binary: StrPath | None = None,
) -> CheckReport:
    """Measure every selected budget once: ``onebudgetspec check``.

    Args:
        paths: budgets files, or directories with ``recursive``; ``./budgets.yaml`` when
            omitted. Relative paths are read from ``cwd``.
        ids: keep only these budgets; an id no file registers is refused.
        labels: keep budgets carrying at least one of these labels.
        exclude_labels: drop budgets carrying any of these labels.
        recursive: search directories for files named ``budgets.yaml``.
        cwd: the directory to run from; the current one when omitted.
        save_results: also save the report to this file, as ``--save-results``.
        config: read this settings file in place of the project and user files.
        set: settings by dotted path, as ``{"analysis.min_noise_ratio": 4}``; a flag wins
            over every other layer.
        binary: the binary to run; see :func:`resolve_binary`.

    Returns:
        The report, whatever its verdicts: within, over and error are all in it. Each
        result carries the ``samples``, ``measured_at`` and ``link`` its command reported.

    Raises:
        OnebudgetspecError: the invocation, a setting or a budgets file is invalid (exit
            status 2), with the binary's message, or the binary could not run.
    """
    args = [
        "check",
        "--json",
        *_saved(save_results),
        *_settings(config, set),
        *_selection(ids, labels, exclude_labels),
        *_files(paths, recursive),
    ]
    return _report(CheckReport, "check-report", _run(binary, args, cwd))


def _saved(save_results: StrPath | None) -> list[str]:
    return [] if save_results is None else [f"--save-results={os.fspath(save_results)}"]


def _figure(index: int, figure: FigureDocument | Mapping[str, Any]) -> dict[str, Any]:
    """One figure as plain JSON data, its value and samples held finite and named if not.

    JSON holds no infinity or NaN, so only this side can refuse one; every other rule is
    the binary's, which names the figure too.
    """
    match figure:
        case FigureDocument():
            data = figure.model_dump(mode="json", exclude_none=True)
        case Mapping():
            data = dict(figure)
        case _:
            raise TypeError(
                f"figures[{index}] must be a FigureDocument or a mapping, not {figure!r}"
            )
    numbers = [("value", data.get("value"))]
    samples = data.get("samples")
    if isinstance(samples, list):
        numbers += [(f"samples[{at}]", sample) for at, sample in enumerate(samples)]
    for name, number in numbers:
        if isinstance(number, float) and not math.isfinite(number):
            raise ValueError(
                f"figures[{index}] ({data.get('id')!r}): its {name} {number} is not a finite number"
            )
    return data


def record(
    figures: Figures | Sequence[FigureDocument | Mapping[str, Any]],
    paths: Sequence[StrPath] | None = None,
    recursive: bool = False,
    cwd: StrPath | None = None,
    *,
    save_results: StrPath | None = None,
    config: StrPath | None = None,
    set: Mapping[str, JsonValue] | None = None,
    binary: StrPath | None = None,
) -> CheckReport:
    """Turn figures measured elsewhere into the check report: ``onebudgetspec record``.

    No budget's command runs. Each figure, ``{"id", "value", "samples"?, "measured_at"?,
    "link"?, "detail"?}``, is judged against the budget with its id as :func:`check` judges
    a measured value.

    Args:
        figures: the figures, as the generated models or as plain JSON data.
        paths: as for :func:`check`.
        recursive: as for :func:`check`.
        cwd: as for :func:`check`.
        save_results: as for :func:`check`.
        config: as for :func:`check`.
        set: as for :func:`check`.
        binary: as for :func:`check`.

    Returns:
        The report, one result per figure, in file order.

    Raises:
        ValueError: a figure's value or sample is not finite; nothing ran.
        OnebudgetspecError: a figure names no budget or repeats one, holds a member that is
            not of its type or a link that is not http or https, or a setting or budgets
            file is invalid (exit status 2), with the binary's message naming the figure;
            nothing was recorded.
    """
    items = figures.figures if isinstance(figures, Figures) else figures
    if isinstance(items, str | bytes | Mapping) or not isinstance(items, Sequence):
        raise TypeError(f"figures must be a Figures or a sequence of figures, not {figures!r}")
    document = {"figures": [_figure(index, figure) for index, figure in enumerate(items)]}
    stdin = json.dumps(document, allow_nan=False).encode()
    args = [
        "record",
        "--json",
        "--figures",
        "-",
        *_saved(save_results),
        *_settings(config, set),
        *_files(paths, recursive),
    ]
    return _report(CheckReport, "check-report", _run(binary, args, cwd, stdin))


def config_show(
    cwd: StrPath | None = None,
    *,
    unit: str | None = None,
    config: StrPath | None = None,
    set: Mapping[str, JsonValue] | None = None,
    binary: StrPath | None = None,
) -> ConfigShow:
    """Every setting in force, and where it came from: ``onebudgetspec config show``.

    Args:
        cwd: the directory the project file is found from; the current one when omitted.
        unit: show instead the ``analysis`` this repository's history is judged by, its
            newest saved result's at the project layer, as every ``history_*`` call reads it.
        config: as for :func:`check`.
        set: as for :func:`check`.
        binary: as for :func:`check`.

    Returns:
        Each setting's value, its layer (``flag``, ``environment``, ``project``, ``user`` or
        ``default``) and the flag's path, variable or file's name that stated it.

    Raises:
        OnebudgetspecError: a setting is unknown, of the wrong type or out of range (exit
            status 2), with the binary's message naming the key and its layer, or with
            ``unit`` the history could not be read (exit status 3).
    """
    args = ["config", "show", "--json", *_options(unit=unit), *_settings(config, set)]
    return _report(ConfigShow, "config-show", _run(binary, args, cwd, reported=_ANSWERED))


#: How a page of rows is ordered: by the change in standard deviations, largest first, or
#: alphabetically.
Sort = Literal["change", "name"]
#: A window's end: a timezone-aware time, or the binary's own ``2026-12-01`` or RFC 3339 text.
When = datetime | str


def _text(name: str, value: object) -> str:
    if not isinstance(value, str):
        raise TypeError(f"{name} must be a string, not {value!r}")
    return value


def _options(**options: str | None) -> list[str]:
    """One ``--name=value`` flag per option given, each value joined so none reads as a flag."""
    return [
        f"--{name}={_text(name, value)}" for name, value in options.items() if value is not None
    ]


def _repeated(name: str, flag: str, values: Sequence[str] | None) -> list[str]:
    return [f"--{flag}={value}" for value in _values(name, values)]


def _when(name: str, value: When | None) -> list[str]:
    """``--since`` or ``--until``, refusing a time with no timezone, which names no instant."""
    match value:
        case None:
            return []
        case datetime() if value.utcoffset() is None:
            raise ValueError(f"{name} must carry a timezone, not {value!r}")
        case datetime():
            return [f"--{name}={value.isoformat()}"]
        case str():
            return [f"--{name}={value}"]
        case _:
            raise TypeError(f"{name} must be a datetime or a string, not {value!r}")


def _window(since: When | None, until: When | None) -> list[str]:
    return [*_when("since", since), *_when("until", until)]


def _flag(name: str, value: bool) -> list[str]:
    if not isinstance(value, bool):
        raise TypeError(f"{name} must be True or False, not {value!r}")
    return [f"--{name}"] if value else []


def _rows(
    states: Sequence[BudgetState] | None, sort: Sort | None, limit: int | None, cursor: str | None
) -> list[str]:
    """The flags choosing a page of rows."""
    if limit is not None and (isinstance(limit, bool) or not isinstance(limit, int)):
        raise TypeError(f"limit must be an integer, not {limit!r}")
    return [
        *_repeated("states", "state", states),
        *_options(sort=sort, cursor=cursor),
        *([] if limit is None else [f"--limit={limit}"]),
    ]


def _history(
    model: type[_Report],
    root: str,
    verb: str,
    flags: list[str],
    cwd: StrPath | None,
    binary: StrPath | None,
    operands: Sequence[str] = (),
) -> _Report:
    args = ["history", verb, "--json", *flags, "--", *operands]
    return _report(model, root, _run(binary, args, cwd, reported=_ANSWERED))


def history_list(
    cwd: StrPath | None = None,
    *,
    units: Sequence[str] | None = None,
    path: str | None = None,
    labels: Sequence[str] | None = None,
    search: str | None = None,
    states: Sequence[BudgetState] | None = None,
    sort: Sort | None = None,
    since: When | None = None,
    until: When | None = None,
    limit: int | None = None,
    cursor: str | None = None,
    refresh: bool = False,
    config: StrPath | None = None,
    set: Mapping[str, JsonValue] | None = None,
    binary: StrPath | None = None,
) -> HistoryList:
    """Every budget's row across the repositories, a page at a time: ``history list``.

    Args:
        cwd: the directory the settings are found from; the current one when omitted.
        units: only these repositories; the configured ones, else this checkout's.
        path: keep budgets whose budgets file is this file or under this folder.
        labels: keep budgets carrying at least one of these labels.
        search: keep budgets whose id, budgets file or description contains this,
            ignoring case.
        states: keep only rows in these states; the totals still count every state.
        sort: ``change`` (the binary's default), by the change in standard deviations,
            largest first, or ``name``.
        since: the window's start; 7 days before its end by default. A ``datetime`` must
            carry a timezone; a string is ``2026-12-01`` or an RFC 3339 time.
        until: the window's end, as ``since``; now by default.
        limit: the rows a page holds; 50 by default.
        cursor: where the page starts: the ``next_cursor`` of the page before.
        refresh: look for newer results before answering.
        config: as for :func:`check`.
        set: as for :func:`check`.
        binary: as for :func:`check`.

    Returns:
        The page of rows, the totals in each state and notes on each saved run left out.

    Raises:
        ValueError: ``since`` or ``until`` is a ``datetime`` with no timezone; nothing ran.
        OnebudgetspecError: the question or a setting is invalid (exit status 2), or the
            cache or provider failed (exit status 3), with the binary's message.
    """
    flags = [
        *_repeated("units", "unit", units),
        *_options(path=path, search=search),
        *_repeated("labels", "label", labels),
        *_rows(states, sort, limit, cursor),
        *_window(since, until),
        *_flag("refresh", refresh),
        *_settings(config, set),
    ]
    return _history(HistoryList, "history-list", "list", flags, cwd, binary)


def history_tree(
    cwd: StrPath | None = None,
    *,
    unit: str,
    path: str | None = None,
    labels: Sequence[str] | None = None,
    search: str | None = None,
    since: When | None = None,
    until: When | None = None,
    refresh: bool = False,
    config: StrPath | None = None,
    set: Mapping[str, JsonValue] | None = None,
    binary: StrPath | None = None,
) -> HistoryTree:
    """One level of a repository's folders and budgets files under ``path``: ``history tree``.

    Args:
        cwd: as for :func:`history_list`.
        unit: the repository.
        path: the folder whose level is shown; the repository's root when omitted.
        labels: as for :func:`history_list`.
        search: as for :func:`history_list`.
        since: as for :func:`history_list`.
        until: as for :func:`history_list`.
        refresh: as for :func:`history_list`.
        config: as for :func:`check`.
        set: as for :func:`check`.
        binary: as for :func:`check`.

    Returns:
        Each folder and budgets file at that level, with its totals in each state.

    Raises:
        ValueError: as for :func:`history_list`.
        OnebudgetspecError: as for :func:`history_list`.
    """
    flags = [
        *_options(unit=_text("unit", unit), path=path, search=search),
        *_repeated("labels", "label", labels),
        *_window(since, until),
        *_flag("refresh", refresh),
        *_settings(config, set),
    ]
    return _history(HistoryTree, "history-tree", "tree", flags, cwd, binary)


def history_budget(
    id: str,
    cwd: StrPath | None = None,
    *,
    unit: str,
    file: str | None = None,
    since: When | None = None,
    until: When | None = None,
    refresh: bool = False,
    config: StrPath | None = None,
    set: Mapping[str, JsonValue] | None = None,
    binary: StrPath | None = None,
) -> HistoryBudget:
    """One budget's story: ``history budget``.

    Args:
        id: the budget's id.
        cwd: as for :func:`history_list`.
        unit: the repository.
        file: its budgets file, where the id is in several.
        since: as for :func:`history_list`.
        until: as for :func:`history_list`.
        refresh: as for :func:`history_list`.
        config: as for :func:`check`.
        set: as for :func:`check`.
        binary: as for :func:`check`.

    Returns:
        Its row, measurements, baseline steps, stretches, regressions and limits.

    Raises:
        ValueError: as for :func:`history_list`.
        HistoryUnavailableError: the repository's history is unavailable, past its fold
            limit or while its listing of base pushes is incomplete; exit status 2.
        OnebudgetspecError: as for :func:`history_list`; an id the repository's history
            never held is exit status 2.
    """
    flags = [
        *_options(unit=_text("unit", unit), file=file),
        *_window(since, until),
        *_flag("refresh", refresh),
        *_settings(config, set),
    ]
    operands = [_text("id", id)]
    return _history(HistoryBudget, "history-budget", "budget", flags, cwd, binary, operands)


def history_shifts(
    cwd: StrPath | None = None,
    *,
    units: Sequence[str] | None = None,
    since: When | None = None,
    until: When | None = None,
    refresh: bool = False,
    config: StrPath | None = None,
    set: Mapping[str, JsonValue] | None = None,
    binary: StrPath | None = None,
) -> HistoryShifts:
    """Every substantial lasting shift and gradual move that began in the window.

    ``onebudgetspec history shifts``, largest first.

    Args:
        cwd: as for :func:`history_list`.
        units: as for :func:`history_list`.
        since: as for :func:`history_list`.
        until: as for :func:`history_list`.
        refresh: as for :func:`history_list`.
        config: as for :func:`check`.
        set: as for :func:`check`.
        binary: as for :func:`check`.

    Raises:
        ValueError: as for :func:`history_list`.
        OnebudgetspecError: as for :func:`history_list`.
    """
    flags = [
        *_repeated("units", "unit", units),
        *_window(since, until),
        *_flag("refresh", refresh),
        *_settings(config, set),
    ]
    return _history(HistoryShifts, "history-shifts", "shifts", flags, cwd, binary)


def history_change(
    reference: str,
    cwd: StrPath | None = None,
    *,
    unit: str,
    head: str | None = None,
    commit: str | None = None,
    search: str | None = None,
    states: Sequence[BudgetState] | None = None,
    sort: Sort | None = None,
    limit: int | None = None,
    cursor: str | None = None,
    refresh: bool = False,
    config: StrPath | None = None,
    set: Mapping[str, JsonValue] | None = None,
    binary: StrPath | None = None,
) -> HistoryChange:
    """One change's result judged against its base: ``history change``.

    Args:
        reference: what the change is known by, such as its pull request (``pull/7``).
        cwd: as for :func:`history_list`.
        unit: the repository.
        head: its head commit, whose newest result is judged.
        commit: the base commit it landed as, to follow it after landing.
        search: keep rows whose id, budgets file or description contains this, ignoring
            case.
        states: as for :func:`history_list`.
        sort: as for :func:`history_list`.
        limit: as for :func:`history_list`.
        cursor: as for :func:`history_list`.
        refresh: as for :func:`history_list`.
        config: as for :func:`check`.
        set: as for :func:`check`.
        binary: as for :func:`check`.

    Returns:
        The change's rows, a page at a time, and its totals, the whole change's.

    Raises:
        OnebudgetspecError: as for :func:`history_list`.
    """
    flags = [
        *_options(unit=_text("unit", unit), head=head, commit=commit, search=search),
        *_rows(states, sort, limit, cursor),
        *_flag("refresh", refresh),
        *_settings(config, set),
    ]
    operands = [_text("reference", reference)]
    return _history(HistoryChange, "history-change", "change", flags, cwd, binary, operands)


def history_refresh(
    cwd: StrPath | None = None,
    *,
    units: Sequence[str] | None = None,
    config: StrPath | None = None,
    set: Mapping[str, JsonValue] | None = None,
    binary: StrPath | None = None,
) -> str:
    """Look for newer results of each repository and store them: ``history refresh``.

    Args:
        cwd: as for :func:`history_list`.
        units: only these repositories; the configured ones, else this checkout's.
        config: as for :func:`check`.
        set: as for :func:`check`.
        binary: as for :func:`check`.

    Returns:
        The text the binary printed: one line per repository, with the runs held, the
        requests made, and the changes found and still waiting. It has no JSON form.

    Raises:
        OnebudgetspecError: as for :func:`history_list`.
    """
    args = [
        "history",
        "refresh",
        *_repeated("units", "unit", units),
        *_settings(config, set),
    ]
    return _run(binary, args, cwd, reported=_ANSWERED).decode("utf-8")


def history_roll(
    run: StrPath,
    out: StrPath,
    cwd: StrPath | None = None,
    *,
    unit: str,
    filled: Sequence[StrPath] | None = None,
    config: StrPath | None = None,
    set: Mapping[str, JsonValue] | None = None,
    binary: StrPath | None = None,
) -> HistoryUpdate:
    """Write a base push's rolling entry into ``out``: ``history roll``.

    ``out`` gets ``budget-run.json``, ``history-update.json`` and, once
    ``checkpoints.every`` base commits follow the newest checkpoint, a new one,
    ``budget-history.json``. The push's CI job saves them as one entry of the artifact
    ``budget-history-rolling``.

    Args:
        run: the push's own saved run, a ``budget-run.json``; relative to ``cwd``.
        out: the directory written; relative to ``cwd``.
        cwd: the push's checkout, whose commits the provider lists.
        unit: the repository.
        filled: saved runs the push measured for base commits that had none, oldest first.
        config: as for :func:`check`.
        set: as for :func:`check`.
        binary: as for :func:`check`.

    Returns:
        The update it wrote to ``out/history-update.json``.

    Raises:
        OnebudgetspecError: as for :func:`history_list`; a run that does not read is exit
            status 2.
    """
    if filled is not None and (isinstance(filled, str) or not isinstance(filled, Sequence)):
        raise TypeError(f"filled must be a sequence of paths, not {filled!r}")
    flags = [
        *_options(unit=_text("unit", unit)),
        f"--run={os.fspath(run)}",
        *(f"--filled={os.fspath(path)}" for path in filled or ()),
        f"--out={os.fspath(out)}",
        *_settings(config, set),
    ]
    return _history(HistoryUpdate, "history-update", "roll", flags, cwd, binary)


class ExportChange(NamedTuple):
    """A change an export holds, as :func:`history_change` is asked about it."""

    unit: str
    """Its repository."""
    reference: str
    """What it is known by: with no ``head``, the branch whose newest result is judged."""
    head: str | None = None
    """Its head commit, whose newest result is judged."""


def _export_change(
    index: int, change: ExportChange | tuple[str, str] | tuple[str, str, str]
) -> str:
    """``--change=UNIT:REF[:HEAD]``, refusing a part the binary would split differently."""
    match change:
        case ExportChange(str(), str(), str() | None):
            named = change
        case (str() as unit, str() as reference):
            named = ExportChange(unit, reference)
        case (str() as unit, str() as reference, str() as head):
            named = ExportChange(unit, reference, head)
        case _:
            raise TypeError(
                f"changes[{index}] must be an ExportChange, or a (unit, reference) or "
                f"(unit, reference, head) tuple of strings, not {change!r}"
            )
    parts = [named.unit, named.reference, *([] if named.head is None else [named.head])]
    if any(":" in part for part in parts):
        raise ValueError(f"changes[{index}]: no part of {change!r} may contain ':'")
    return f"--change={':'.join(parts)}"


def history_export(
    out: StrPath,
    cwd: StrPath | None = None,
    *,
    units: Sequence[str] | None = None,
    changes: Sequence[ExportChange | tuple[str, str] | tuple[str, str, str]] | None = None,
    refresh: bool = False,
    config: StrPath | None = None,
    set: Mapping[str, JsonValue] | None = None,
    binary: StrPath | None = None,
) -> HistoryIndex:
    """Write the history as static files under ``out``: ``history export``.

    ``out`` gets ``index.json``, ``budgets/<key>.json``, ``shifts.json`` and
    ``changes/<key>.json`` for each change held.

    Args:
        out: the directory written; relative to ``cwd``.
        cwd: as for :func:`history_list`.
        units: as for :func:`history_list`.
        changes: the changes to hold, each an :class:`ExportChange`, or a
            ``(unit, reference)`` or ``(unit, reference, head)`` tuple.
        refresh: as for :func:`history_list`.
        config: as for :func:`check`.
        set: as for :func:`check`.
        binary: as for :func:`check`.

    Returns:
        The index it wrote to ``out/index.json``.

    Raises:
        TypeError: a change is no ExportChange of strings, nor a tuple of two or three
            strings; nothing ran.
        ValueError: a change's part contains ``:``; nothing ran.
        OnebudgetspecError: as for :func:`history_list`.
    """
    if changes is not None and (isinstance(changes, str) or not isinstance(changes, Sequence)):
        raise TypeError(f"changes must be a sequence of tuples, not {changes!r}")
    flags = [
        f"--out={os.fspath(out)}",
        *_repeated("units", "unit", units),
        *(_export_change(index, change) for index, change in enumerate(changes or ())),
        *_flag("refresh", refresh),
        *_settings(config, set),
    ]
    return _history(HistoryIndex, "history-index", "export", flags, cwd, binary)


def check_subjects(
    subjects: Subjects | Mapping[str, Any],
    ids: Sequence[str] | None = None,
    labels: Sequence[str] | None = None,
    exclude_labels: Sequence[str] | None = None,
    recursive: bool = False,
    over_only: bool = False,
    cwd: StrPath | None = None,
    *,
    config: StrPath | None = None,
    set: Mapping[str, JsonValue] | None = None,
    binary: StrPath | None = None,
) -> SubjectsReport:
    """Check the selection once per subject: ``onebudgetspec check --subjects -``.

    Each subject's budgets files are read from its ``directory`` and its commands run there,
    with its ``env`` added to the inherited environment.

    Args:
        subjects: the subjects document, as the generated model or as plain JSON data,
            which the binary validates.
        ids: as for :func:`check`, applied to every subject.
        labels: as for :func:`check`, applied to every subject.
        exclude_labels: as for :func:`check`, applied to every subject.
        recursive: let a subject's ``files`` name directories to search.
        over_only: keep only the results whose verdict is ``over``.
        cwd: the directory a relative subject ``directory`` is read from.
        config: as for :func:`check`.
        set: as for :func:`check`.
        binary: as for :func:`check`.

    Returns:
        Each checked subject's report, with its ``id`` and ``context``, and every subject
        that could not be checked under ``unanswered``, with its reason.

    Raises:
        OnebudgetspecError: the document or the invocation is invalid (exit status 2), with
            the binary's message, or the binary could not run.
    """
    if not isinstance(recursive, bool) or not isinstance(over_only, bool):
        raise TypeError(
            f"recursive and over_only must be True or False, not {recursive!r}, {over_only!r}"
        )
    match subjects:
        case Subjects():
            document = subjects.model_dump_json(exclude_none=True).encode()
        case Mapping():
            document = json.dumps(subjects).encode()
        case _:
            raise TypeError(f"subjects must be a Subjects or a mapping, not {subjects!r}")
    args = [
        "check",
        "--json",
        "--subjects",
        "-",
        *_settings(config, set),
        *(["--over-only"] if over_only else []),
        *(["--recursive"] if recursive else []),
        *_selection(ids, labels, exclude_labels),
    ]
    return _report(SubjectsReport, "subjects-report", _run(binary, args, cwd, document))


def validate(
    paths: Sequence[StrPath] | None = None,
    recursive: bool = False,
    cwd: StrPath | None = None,
    *,
    config: StrPath | None = None,
    set: Mapping[str, JsonValue] | None = None,
    binary: StrPath | None = None,
) -> ListReport:
    """Check the files' shape and id uniqueness, running no command: ``onebudgetspec validate``.

    Args:
        paths: as for :func:`check`.
        recursive: as for :func:`check`.
        cwd: as for :func:`check`.
        config: as for :func:`check`.
        set: as for :func:`check`.
        binary: as for :func:`check`.

    Returns:
        Every budget the valid files register, as ``list`` reports them, each with its
        ``commit_related`` and ``link`` where its file gives them.

    Raises:
        OnebudgetspecError: a file is invalid (exit status 2), with the binary's message.
    """
    args = ["validate", "--json", *_settings(config, set), *_files(paths, recursive)]
    return _report(ListReport, "list-report", _run(binary, args, cwd))


def list_budgets(
    paths: Sequence[StrPath] | None = None,
    ids: Sequence[str] | None = None,
    labels: Sequence[str] | None = None,
    exclude_labels: Sequence[str] | None = None,
    recursive: bool = False,
    cwd: StrPath | None = None,
    *,
    config: StrPath | None = None,
    set: Mapping[str, JsonValue] | None = None,
    binary: StrPath | None = None,
) -> ListReport:
    """Report the selected budgets, running no command: ``onebudgetspec list``.

    Takes the arguments of :func:`check` but ``save_results``.

    Raises:
        OnebudgetspecError: the invocation or a budgets file is invalid (exit status 2).
    """
    args = [
        "list",
        "--json",
        *_settings(config, set),
        *_selection(ids, labels, exclude_labels),
        *_files(paths, recursive),
    ]
    return _report(ListReport, "list-report", _run(binary, args, cwd))


def schema(
    *,
    config: StrPath | None = None,
    set: Mapping[str, JsonValue] | None = None,
    binary: StrPath | None = None,
) -> dict[str, JsonValue]:
    """The JSON Schema bundle the binary prints: ``onebudgetspec schema``.

    ``config`` and ``set`` are as for :func:`check`: every call resolves the settings, and
    refuses an invalid one.

    Raises:
        OnebudgetspecError: the binary could not run, or printed no schema bundle.
    """
    stdout = _run(binary, ["schema", *_settings(config, set)], None)
    try:
        bundle = json.loads(stdout)
    except ValueError as error:
        raise OnebudgetspecError(
            f"onebudgetspec: the schema is not JSON: {error}", exit_code=None
        ) from error
    if not isinstance(bundle, dict):
        raise OnebudgetspecError("onebudgetspec: the schema is not a JSON object", exit_code=None)
    version, roots = bundle.get("version"), bundle.get("roots")
    if (
        isinstance(version, bool)
        or not isinstance(version, int)
        or not isinstance(roots, dict)
        or not all(isinstance(roots.get(root), dict) for root in BUNDLE_ROOTS)
    ):
        raise OnebudgetspecError(
            "onebudgetspec: the binary's output is not a schema bundle: it needs an integer "
            f"`version` and the `roots` {list(BUNDLE_ROOTS)}, each an object; point "
            f"{BINARY_ENV} at an onebudgetspec binary, or reinstall {CLI_DISTRIBUTION}",
            exit_code=None,
        )
    return bundle


def compare(
    input_path: StrPath,
    *,
    reporter: StrPath | None = None,
    destination: str = "",
    key: str = "",
    config: StrPath | None = None,
    set: Mapping[str, JsonValue] | None = None,
    binary: StrPath | None = None,
    cwd: StrPath | None = None,
) -> ComparisonReport:
    """Reproduce saved observations through the binary, without measuring again.

    An optional reporter executable receives the same PublishRequest as the CLI.
    Delivery diagnostics remain in the returned report, independently of verdicts.
    """
    args = ["report", "--input", os.fspath(input_path), "--json", *_settings(config, set)]
    if reporter is not None:
        args += ["--reporter", os.fspath(reporter), "--destination", destination, "--key", key]
    return _report(ComparisonReport, "comparison-report", _run(binary, args, cwd))


def render_markdown(
    input_path: StrPath,
    *,
    config: StrPath | None = None,
    set: Mapping[str, JsonValue] | None = None,
    binary: StrPath | None = None,
    cwd: StrPath | None = None,
) -> str:
    """Render saved observations through the installed report command, without measuring."""
    args = ["report", "--input", os.fspath(input_path), "--output", "markdown"]
    return _run(binary, [*args, *_settings(config, set)], cwd).decode("utf-8")
