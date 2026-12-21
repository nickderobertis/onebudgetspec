"""The READMEs state each Python call's parameters as the SDK has them.

Every call the root README's table and this SDK's README list with their parameters is held
to :func:`inspect.signature`: the same names, in order, with the same defaults, the
keyword-only ones after ``*``, and the return type named. The parameters each README states
once for every call rather than in each call's list are left out: ``config``, ``set`` and
``binary``, ``check``'s ``save_results`` in the root README, and every history question's
``refresh`` in this SDK's.
"""

import inspect
import re
from collections.abc import Callable
from pathlib import Path

from conftest import ROOT

import onebudgetspec_sdk

#: Parameters both READMEs state once for every call rather than in each call's list.
STATED_ONCE = {"config", "set", "binary"}
#: A call written with its parameters: ``name(parameters)``, then ``-> Returned`` if named.
CALL = re.compile(r"`(\w+)\(([^)`]*)\)(?: -> ([\w | ]+))?`")


def _root_calls() -> list[tuple[str, str, str]]:
    """Each call of the root README's Python column."""
    row = next(
        line
        for line in (ROOT / "README.md").read_text().splitlines()
        if line.startswith("| Calls |")
    )
    return CALL.findall(row.split(" | ")[2])


def _sdk_calls() -> list[tuple[str, str, str]]:
    """Each call this SDK's README lists, one to a bullet."""
    readme = (Path(__file__).resolve().parents[1] / "README.md").read_text()
    return [
        call
        for line in readme.splitlines()
        if line.startswith("- `")
        for call in CALL.findall(line)
    ]


def _stated(parameters: str) -> list[tuple[str, str | None, bool]]:
    """Each stated parameter's name, default as written, and whether it is keyword-only."""
    stated: list[tuple[str, str | None, bool]] = []
    keyword_only = False
    for part in filter(None, (part.strip() for part in parameters.split(","))):
        if part == "*":
            keyword_only = True
            continue
        named, _, default = part.partition("=")
        stated.append((named.split(":")[0].strip(), default.strip() or None, keyword_only))
    return stated


def _actual(call: Callable[..., object], left_out: set[str]) -> list[tuple[str, str | None, bool]]:
    """``call``'s parameters as :func:`_stated` reads them, less ``left_out``."""
    return [
        (
            parameter.name,
            None if parameter.default is inspect.Parameter.empty else repr(parameter.default),
            parameter.kind is inspect.Parameter.KEYWORD_ONLY,
        )
        for parameter in inspect.signature(call).parameters.values()
        if parameter.name not in left_out
    ]


def _returned(call: Callable[..., object]) -> str:
    annotation = inspect.signature(call).return_annotation
    return getattr(annotation, "__name__", str(annotation))


def _held(calls: list[tuple[str, str, str]], beside: Callable[[str], set[str]]) -> int:
    """Each listed call with its parameters held to its signature; how many were."""
    held = 0
    for name, parameters, returned in calls:
        if parameters == "...":
            continue
        call = getattr(onebudgetspec_sdk, name)
        assert _stated(parameters) == _actual(call, STATED_ONCE | beside(name)), name
        if returned:
            assert _returned(call) == returned.strip(), name
        held += 1
    return held


def test_every_python_call_the_root_readme_lists_has_the_parameters_it_states() -> None:
    """Names, order, defaults, keyword-only parameters and return type agree."""
    assert _held(_root_calls(), lambda name: {"save_results"} if name == "check" else set()) >= 7


def test_every_call_this_sdk_s_readme_lists_has_the_parameters_it_states() -> None:
    """Every history question, with ``refresh`` stated once for all but ``history_refresh``."""
    calls = _sdk_calls()
    names = {name for name, _, _ in calls}
    assert {
        "history_list",
        "history_tree",
        "history_budget",
        "history_shifts",
        "history_change",
        "history_export",
        "history_refresh",
    } <= names
    assert _held(calls, lambda name: {"refresh"} if name.startswith("history_") else set()) >= 8
