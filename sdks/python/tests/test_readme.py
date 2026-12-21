"""The README's table of Python calls states each call's parameters as the SDK has them.

Every call it lists with its parameters is held to :func:`inspect.signature`: the same
names, in order, with the same defaults, the keyword-only ones after ``*``, and the return
type it names. ``config``, ``set`` and ``binary``, which the README states once for every
call, and ``check``'s ``save_results``, which it states beside the call, are left out.
"""

import inspect
import re

from conftest import ROOT

import onebudgetspec_sdk

#: Parameters the README states once for every call rather than in each call's list.
STATED_ONCE = {"config", "set", "binary"}
#: Parameters the README states beside a call rather than in its list.
STATED_BESIDE = {"check": {"save_results"}}


def _python_calls() -> list[tuple[str, str, str]]:
    """Each ``name(parameters) -> Returned`` of the README's Python column."""
    row = next(
        line
        for line in (ROOT / "README.md").read_text().splitlines()
        if line.startswith("| Calls |")
    )
    python = row.split(" | ")[2]
    return [
        call
        for call in re.findall(r"`(\w+)\(([^)`]*)\)(?: -> (\w+))?`", python)
        if call[1] != "..."
    ]


def _stated(parameters: str) -> list[tuple[str, str | None, bool]]:
    """Each stated parameter's name, default as written, and whether it is keyword-only."""
    stated: list[tuple[str, str | None, bool]] = []
    keyword_only = False
    for part in filter(None, (part.strip() for part in parameters.split(","))):
        if part == "*":
            keyword_only = True
            continue
        name, _, default = part.partition("=")
        stated.append((name, default or None, keyword_only))
    return stated


def test_every_python_call_the_readme_lists_has_the_parameters_it_states() -> None:
    """Names, order, defaults, keyword-only parameters and return type agree."""
    calls = _python_calls()
    assert {name for name, _, _ in calls} >= {"check", "config_show", "record", "report"}
    for name, parameters, returned in calls:
        signature = inspect.signature(getattr(onebudgetspec_sdk, name))
        left_out = STATED_ONCE | STATED_BESIDE.get(name, set())
        actual = [
            (
                parameter.name,
                None if parameter.default is inspect.Parameter.empty else repr(parameter.default),
                parameter.kind is inspect.Parameter.KEYWORD_ONLY,
            )
            for parameter in signature.parameters.values()
            if parameter.name not in left_out
        ]
        assert _stated(parameters) == actual, name
        if returned:
            annotation = signature.return_annotation
            shown = getattr(annotation, "__name__", str(annotation))
            assert shown == returned, name
