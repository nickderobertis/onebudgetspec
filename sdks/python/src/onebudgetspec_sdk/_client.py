"""Run the ``onebudgetspec`` binary once per call and read the JSON report it prints.

Nothing here measures, loads or selects a budget: the binary does all of it, and this
module turns a call into its argv and its stdout into the generated report type, after
validating it against the schema that type was generated from.
"""

import importlib.metadata
import json
import math
import os
import re
import shutil
import subprocess
from collections.abc import Callable, Mapping, Sequence
from pathlib import Path
from typing import Any, TypeVar

from jsonschema import Draft202012Validator, FormatChecker
from pydantic import BaseModel, JsonValue, ValidationError

from ._generated import BUNDLE_ROOTS
from ._generated.check_report import CheckReport
from ._generated.comparison_report import ComparisonReport
from ._generated.config_show import ConfigShow
from ._generated.figures import FigureDocument, Figures
from ._generated.list_report import ListReport
from ._generated.schemas import REPORT_SCHEMAS
from ._generated.subjects import Subjects
from ._generated.subjects_report import SubjectsReport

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
    binary: StrPath | None, args: list[str], cwd: StrPath | None, stdin: bytes | None = None
) -> bytes:
    """Run the binary with ``args`` and return its stdout, or raise with its message.

    ``stdin`` is written to the binary's standard input; without it, the binary reads none.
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
    if completed.returncode in _REPORTED:
        return completed.stdout
    status = completed.returncode
    message = completed.stderr.decode(errors="replace").strip()
    if not message:
        ended = f"was terminated by signal {-status}" if status < 0 else f"exited {status}"
        message = f"onebudgetspec: {program} {ended} with no message"
    raise OnebudgetspecError(message, exit_code=status)


#: An RFC 3339 timestamp, as the reports' ``date-time`` fields carry.
_RFC3339 = re.compile(
    r"(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.\d+)?(?:Z|[+-](\d{2}):(\d{2}))",
    re.IGNORECASE,
)
_DAYS_IN_MONTH = (31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31)
#: Every format the report schemas name, checked: the timestamps, and the numeric widths
#: the binary's Rust types carry. A format applies only to its own JSON type; the schema's
#: ``type`` refuses any other.
_FORMATS = FormatChecker(formats=())


@_FORMATS.checks("date-time")
def _is_date_time(value: object) -> bool:
    """An RFC 3339 instant: a day its month has, and every field in range.

    A second of 60 is refused: a leap second cannot be told from a nonexistent one here.
    """
    if not isinstance(value, str):
        return True
    match = _RFC3339.fullmatch(value)
    if match is None:
        return False
    year, month, day, hour, minute, second = (int(part) for part in match.groups()[:6])
    offset_hours, offset_minutes = (int(part or 0) for part in match.groups()[6:])
    if not 1 <= month <= 12:
        return False
    leap = year % 4 == 0 and (year % 100 != 0 or year % 400 == 0)
    days = _DAYS_IN_MONTH[month - 1] + (1 if month == 2 and leap else 0)
    return (
        1 <= day <= days
        and hour <= 23
        and minute <= 59
        and second <= 59
        and offset_hours <= 23
        and offset_minutes <= 59
    )


def _is_unsigned(bits: int) -> Callable[[object], bool]:
    """A check that an integer fits in ``bits`` unsigned bits."""

    def check(value: object) -> bool:
        if isinstance(value, bool) or not isinstance(value, int):
            return True
        return 0 <= value < 2**bits

    return check


_FORMATS.checks("uint32")(_is_unsigned(32))
_FORMATS.checks("uint64")(_is_unsigned(64))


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
    config: StrPath | None = None,
    set: Mapping[str, JsonValue] | None = None,
    binary: StrPath | None = None,
) -> ConfigShow:
    """Every setting in force, and where it came from: ``onebudgetspec config show``.

    Args:
        cwd: the directory the project file is found from; the current one when omitted.
        config: as for :func:`check`.
        set: as for :func:`check`.
        binary: as for :func:`check`.

    Returns:
        Each setting's value, its layer (``flag``, ``environment``, ``project``, ``user`` or
        ``default``) and the flag's path, variable or file's name that stated it.

    Raises:
        OnebudgetspecError: a setting is unknown, of the wrong type or out of range (exit
            status 2), with the binary's message naming the key and its layer.
    """
    args = ["config", "show", "--json", *_settings(config, set)]
    return _report(ConfigShow, "config-show", _run(binary, args, cwd))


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
