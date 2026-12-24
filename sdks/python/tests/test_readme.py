"""The READMEs state each Python call's parameters as the SDK has them.

Every call the root README's table and this SDK's README list with their parameters is held
to :func:`inspect.signature`: the same names, in order, with the same defaults, the
keyword-only ones after ``*``, and the return type named. The parameters each README states
once for every call rather than in each call's list are left out: ``config``, ``set`` and
``binary``, ``check``'s ``save_results`` in the root README, and ``refresh`` in this SDK's
for every history question but the one it says takes none.
"""

import inspect
import re
import subprocess
from collections.abc import Callable
from pathlib import Path
from typing import NamedTuple

from conftest import ROOT

import onebudgetspec_sdk

#: Parameters both READMEs state once for every call rather than in each call's list.
STATED_ONCE = {"config", "set", "binary"}
#: A call written with its parameters: ``name(parameters)``, then ``-> Returned`` if named.
CALL = re.compile(r"`(\w+)\(([^)`]*)\)(?: -> ([\w | ]+))?`")


class Call(NamedTuple):
    """A call as a README writes it."""

    name: str
    parameters: str
    #: The return type named after ``->``, or empty where none is.
    returned: str


class Parameter(NamedTuple):
    """One parameter of a call, as a README states it or a signature has it."""

    name: str
    #: The default as written, or ``None`` for a required parameter.
    default: str | None
    keyword_only: bool


def _root_calls() -> list[Call]:
    """Each call of the root README's Python column."""
    row = next(
        line
        for line in (ROOT / "README.md").read_text().splitlines()
        if line.startswith("| Calls |")
    )
    return [Call(*found) for found in CALL.findall(row.split(" | ")[2])]


def _sdk_readme() -> str:
    return (Path(__file__).resolve().parents[1] / "README.md").read_text()


def _sdk_calls() -> list[Call]:
    """Each call this SDK's README lists, one to a bullet."""
    readme = _sdk_readme()
    return [
        Call(*found)
        for line in readme.splitlines()
        if line.startswith("- `")
        for found in CALL.findall(line)
    ]


def _stated(parameters: str) -> list[Parameter]:
    stated: list[Parameter] = []
    keyword_only = False
    for part in filter(None, (part.strip() for part in parameters.split(","))):
        if part == "*":
            keyword_only = True
            continue
        named, _, default = part.partition("=")
        stated.append(Parameter(named.split(":")[0].strip(), default.strip() or None, keyword_only))
    return stated


def _actual(call: Callable[..., object], left_out: set[str]) -> list[Parameter]:
    """``call``'s parameters as :func:`_stated` reads them, less ``left_out``."""
    return [
        Parameter(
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


def _held(calls: list[Call], beside: Callable[[str], set[str]]) -> int:
    """Each listed call with its parameters held to its signature; how many were."""
    held = 0
    for listed in calls:
        if listed.parameters == "...":
            continue
        call = getattr(onebudgetspec_sdk, listed.name)
        left_out = STATED_ONCE | beside(listed.name)
        assert _stated(listed.parameters) == _actual(call, left_out), listed.name
        if listed.returned:
            assert _returned(call) == listed.returned.strip(), listed.name
        held += 1
    return held


def test_every_python_call_the_root_readme_lists_has_the_parameters_it_states() -> None:
    """Names, order, defaults, keyword-only parameters and return type agree."""
    assert _held(_root_calls(), lambda name: {"save_results"} if name == "check" else set()) >= 7


def test_every_call_this_sdk_s_readme_lists_has_the_parameters_it_states(
    built_binary: Path,
) -> None:
    """Every history question, with ``refresh`` stated once for all but the two named."""
    stated = re.search(
        r"`refresh=False` \(look for\s+newer results first; not `(\w+)` or `(\w+)`\)", _sdk_readme()
    )
    assert stated is not None, "the README names the history calls that take no refresh"
    without = stated.groups()
    assert without == ("history_refresh", "history_roll")
    for name in without:
        assert "refresh" not in inspect.signature(getattr(onebudgetspec_sdk, name)).parameters
    calls = _sdk_calls()
    names = {call.name for call in calls}
    # A history call for each question the binary asks, each one listed.
    asked = subprocess.run(
        [built_binary, "history", "--help"], capture_output=True, text=True, check=True
    ).stdout
    verbs = {
        line.split()[0]
        for line in asked.split("Commands:")[1].split("\n\n")[0].splitlines()
        if line.strip() and line.split()[0] != "help"
    }
    exported = {name for name in onebudgetspec_sdk.__all__ if name.startswith("history_")}
    assert exported == {f"history_{verb}" for verb in verbs}
    assert exported <= names
    assert (
        _held(
            calls,
            lambda name: (
                {"refresh"} if name.startswith("history_") and name not in without else set()
            ),
        )
        >= 9
    )


def _help_flags(binary: Path, *verb: str) -> set[str]:
    """The long flags ``onebudgetspec <verb> --help`` lists."""
    help_text = subprocess.run(
        [binary, *verb, "--help"], capture_output=True, text=True, check=True
    ).stdout
    return {
        found.group(1)
        for line in help_text.splitlines()
        if (found := re.match(r"\s+(?:-\w, )?--([\w-]+)", line))
    }


def test_each_history_call_s_parameters_are_its_question_s_flags(built_binary: Path) -> None:
    """Less what every call takes for the SDK, and what every verb takes, they agree."""
    own = {"cwd", "binary", "config", "set"}
    every_verb = _help_flags(built_binary, "schema")
    # A parameter listing several values is named by the flag it repeats; an operand is no flag.
    repeated = {"units": "unit", "labels": "label", "states": "state", "changes": "change"}
    operands = {"id", "reference"}
    for name in (name for name in onebudgetspec_sdk.__all__ if name.startswith("history_")):
        parameters = inspect.signature(getattr(onebudgetspec_sdk, name)).parameters
        flags = {
            repeated.get(parameter, parameter).replace("_", "-")
            for parameter in parameters
            if parameter not in own | operands
        }
        verb = name.removeprefix("history_")
        assert flags == _help_flags(built_binary, "history", verb) - every_verb, name
