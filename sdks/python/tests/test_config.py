"""``config_show`` names each setting's value and layer exactly as the binary's ``config show``.

For each ``analysis`` key a value stated at one layer alone is in force; with every layer
stating one the flag wins, then the environment, the project file, the user file and the
default as each is removed. A named file replaces both files; an unknown key, a wrong type
and a value out of range are refused naming the key and the layer.
"""

import json
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from typing import Literal

import pytest
from conftest import printing, run_cli
from pydantic import JsonValue

from onebudgetspec_sdk import (
    ConfigShow,
    OnebudgetspecError,
    check,
    check_subjects,
    compare,
    config_show,
    history_budget,
    history_change,
    history_export,
    history_list,
    history_refresh,
    history_shifts,
    history_tree,
    list_budgets,
    record,
    render_markdown,
    schema,
    validate,
)

Layer = Literal["flag", "environment", "project", "user", "default"]


@dataclass(frozen=True)
class Stated:
    """What each layer states for one key; the default's is the one in force alone."""

    flag: float
    environment: float
    project: float
    user: float
    default: float

    def at(self, layer: Layer) -> float:
        """The value ``layer`` states."""
        return getattr(self, layer)


#: Each key, and what each layer states for it.
KEYS: dict[str, Stated] = {
    "min_noise_ratio": Stated(flag=6, environment=5.5, project=4.5, user=3.5, default=3),
    "confidence": Stated(flag=0.9, environment=0.95, project=0.98, user=0.99, default=0.997),
    "min_measurements": Stated(flag=9, environment=8, project=7, user=6, default=5),
    "min_measurements_after": Stated(flag=8, environment=7, project=6, user=4, default=3),
    "noise_floor_percent": Stated(flag=5, environment=4, project=3, user=2, default=1),
}


def _variable(key: str) -> str:
    return f"ONEBUDGETSPEC_ANALYSIS__{key.upper()}"


@pytest.fixture
def work(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """A working directory below the project root, with a user directory of its own."""
    for key in KEYS:
        monkeypatch.delenv(_variable(key), raising=False)
    monkeypatch.delenv("ONEBUDGETSPEC_CONFIG", raising=False)
    monkeypatch.setenv("XDG_CONFIG_HOME", str(tmp_path / "home" / ".config"))
    work = tmp_path / "repository" / "services" / "api"
    work.mkdir(parents=True)
    return work


def _write(path: Path, text: str) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    return path


def _file(path: Path, layer: Layer) -> Path:
    return _write(
        path,
        "analysis:\n" + "".join(f"  {key}: {values.at(layer)}\n" for key, values in KEYS.items()),
    )


def _project(work: Path) -> Path:
    return work.parents[1] / "onebudgetspec.yaml"


def _user(work: Path) -> Path:
    return work.parents[2] / "home" / ".config" / "onebudgetspec" / "config.yaml"


def _show(work: Path, built_binary: Path, settings: dict | None = None) -> ConfigShow:
    """The SDK's answer, asserted equal to the binary's own."""
    flags = [f"--set={path}={json.dumps(value)}" for path, value in (settings or {}).items()]
    cli = run_cli(built_binary, ["config", "show", "--json", *flags], work)
    assert cli.returncode == 0, cli.stderr
    shown = config_show(cwd=work, set=settings, binary=built_binary)
    assert shown.model_dump(mode="json", by_alias=True, exclude_unset=True) == json.loads(
        cli.stdout
    )
    return shown


def _assert_from(shown: ConfigShow, layer: Layer) -> None:
    names = {
        "flag": lambda key: f"analysis.{key}",
        "environment": _variable,
        "project": lambda _: "onebudgetspec.yaml",
        "user": lambda _: "config.yaml",
        "default": lambda _: None,
    }
    for key, values in KEYS.items():
        setting = getattr(shown.analysis, key)
        assert (setting.value, setting.layer, setting.name) == (
            values.at(layer),
            layer,
            names[layer](key),
        ), key


def _flags() -> dict[str, float]:
    return {f"analysis.{key}": values.flag for key, values in KEYS.items()}


def _environment(monkeypatch: pytest.MonkeyPatch) -> None:
    for key, values in KEYS.items():
        monkeypatch.setenv(_variable(key), str(values.environment))


def test_each_layer_alone_is_the_one_in_force(
    work: Path, built_binary: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The flag, the environment, the project file and the user file, each on its own."""
    _assert_from(_show(work, built_binary), "default")
    _assert_from(_show(work, built_binary, _flags()), "flag")
    with monkeypatch.context() as variables:
        _environment(variables)
        _assert_from(_show(work, built_binary), "environment")
    project = _file(_project(work), "project")
    _assert_from(_show(work, built_binary), "project")
    project.unlink()
    _file(_user(work), "user")
    _assert_from(_show(work, built_binary), "user")


def test_with_every_layer_set_each_wins_in_turn_as_those_above_it_are_removed(
    work: Path, built_binary: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Flag, then environment, project file, user file and default."""
    project, user = _file(_project(work), "project"), _file(_user(work), "user")
    _environment(monkeypatch)
    _assert_from(_show(work, built_binary, _flags()), "flag")
    _assert_from(_show(work, built_binary), "environment")
    for key in KEYS:
        monkeypatch.delenv(_variable(key))
    _assert_from(_show(work, built_binary), "project")
    project.unlink()
    _assert_from(_show(work, built_binary), "user")
    user.unlink()
    _assert_from(_show(work, built_binary), "default")


def test_a_named_file_replaces_both_files_from_its_argument_and_its_variable(
    work: Path, built_binary: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Neither discovered file is read; the named one is the project layer."""
    _file(_project(work), "project")
    _file(_user(work), "user")
    named = work.parents[2] / "elsewhere" / "settings.yaml"
    named.parent.mkdir()
    named.write_text("analysis:\n  confidence: 0.9\n")
    from_argument = config_show(cwd=work, config=named, binary=built_binary)
    monkeypatch.setenv("ONEBUDGETSPEC_CONFIG", str(named))
    from_variable = config_show(cwd=work, binary=built_binary)
    for shown in (from_argument, from_variable):
        confidence = shown.analysis.confidence
        assert (confidence.value, confidence.layer, confidence.name) == (
            0.9,
            "project",
            "settings.yaml",
        )
        assert shown.analysis.min_noise_ratio.layer == "default"


@pytest.mark.parametrize("layer", ["flag", "environment", "project", "user"])
@pytest.mark.parametrize(
    ("key", "value", "reason"),
    [
        ("min_noise_ratios", 4, "is not a setting"),
        ("confidence", "high", "rather than a number"),
        ("confidence", 1.5, "not between 0 and 1"),
        ("min_measurements_after", 1, "under 2"),
    ],
)
def test_an_unknown_key_a_wrong_type_and_a_value_out_of_range_are_refused_by_name(
    work: Path,
    built_binary: Path,
    monkeypatch: pytest.MonkeyPatch,
    layer: Layer,
    key: str,
    value: JsonValue,
    reason: str,
) -> None:
    """Exit status 2, the key and the layer named, by every call."""
    settings: dict[str, JsonValue] | None = None
    match layer:
        case "flag":
            settings = {f"analysis.{key}": value}
        case "environment":
            monkeypatch.setenv(_variable(key), str(value))
        case "project":
            _write(_project(work), f"analysis:\n  {key}: {json.dumps(value)}\n")
        case "user":
            _write(_user(work), f"analysis:\n  {key}: {json.dumps(value)}\n")
    stated_by = {
        "flag": "the flag --set",
        "environment": f"the environment variable {_variable(key)}",
        "project": "the project file",
        "user": "the user file",
    }[layer]
    calls = [
        lambda: config_show(cwd=work, set=settings, binary=built_binary),
        lambda: check(cwd=work, set=settings, binary=built_binary),
    ]
    # `schema` takes no working directory, so it finds no project file below this test's.
    if layer != "project":
        calls.append(lambda: schema(set=settings, binary=built_binary))
    for call in calls:
        with pytest.raises(OnebudgetspecError) as refused:
            call()
        message = str(refused.value)
        assert refused.value.exit_code == 2
        assert f"analysis.{key}" in message and stated_by in message and reason in message


def _shown_with(count: str, confidence: str = '{"value": 0.997, "layer": "default"}') -> str:
    """A ``config show`` document with ``min_measurements`` and ``confidence`` verbatim."""
    return (
        '{"schema_version": 1, "analysis": {'
        '"min_noise_ratio": {"value": 3.0, "layer": "default"}, '
        f'"confidence": {confidence}, '
        f'"min_measurements": {{"value": {count}, "layer": "flag", '
        '"name": "analysis.min_measurements"}, '
        '"min_measurements_after": {"value": 3, "layer": "default"}, '
        '"noise_floor_percent": {"value": 1.0, "layer": "default"}}}\n'
    )


@pytest.mark.parametrize(
    "printed",
    [
        _shown_with("4294967296"),
        _shown_with("1"),
        _shown_with("7", '{"value": 1.5, "layer": "default"}'),
        _shown_with("7", '{"value": 0.0, "layer": "default"}'),
        _shown_with("7", '{"value": 0.9, "layer": "default", "name": "x.yaml"}'),
        _shown_with("7", '{"value": 0.9, "layer": "flag"}'),
        _shown_with("7", '{"value": 0.9, "layer": "project", "name": ""}'),
    ],
    ids=[
        "oversized",
        "under",
        "confidence-above",
        "confidence-zero",
        "named-default",
        "unnamed-flag",
        "empty-name",
    ],
)
def test_a_shown_configuration_the_binary_s_own_reader_refuses_is_rejected(
    tmp_path: Path, printed: str
) -> None:
    """Out-of-range values and a layer disagreeing with its name are no ``config show``."""
    assert (
        config_show(
            binary=printing(tmp_path / "fine", _shown_with("7"))
        ).analysis.min_measurements.value
        == 7
    )
    with pytest.raises(OnebudgetspecError, match="no valid config-show"):
        config_show(binary=printing(tmp_path / "bad", printed))


def test_a_setting_the_sdk_cannot_pass_is_refused_before_anything_runs(tmp_path: Path) -> None:
    """A path with no name or an ``=``, or a value JSON cannot hold, never reaches a binary."""
    no_binary = tmp_path / "no-binary-runs"
    for settings in ({"": 1}, {"analysis.a=b": 1}, {"analysis.confidence": float("nan")}):
        with pytest.raises(TypeError):
            config_show(set=settings, binary=no_binary)
    with pytest.raises(TypeError, match="must be a mapping"):
        # The wrong type is the point: a caller with no type checker can pass it.
        config_show(set=["analysis.confidence=0.9"], binary=no_binary)  # ty: ignore[invalid-argument-type]


def test_every_call_passes_its_config_and_set_to_the_binary(work: Path, built_binary: Path) -> None:
    """A refused setting from either argument fails each call before anything runs.

    Settings are resolved before any verb, so a call that dropped ``config`` or ``set``
    would answer rather than raise.
    """
    named = _write(work / "named.yaml", "analysis:\n  confidence: 2\n")
    calls: dict[str, Callable[[Path | None, dict[str, JsonValue] | None], object]] = {
        "check": lambda config, set: check(cwd=work, config=config, set=set, binary=built_binary),
        "record": lambda config, set: record(
            [], cwd=work, config=config, set=set, binary=built_binary
        ),
        "check_subjects": lambda config, set: check_subjects(
            {"schema_version": 1, "subjects": []},
            cwd=work,
            config=config,
            set=set,
            binary=built_binary,
        ),
        "validate": lambda config, set: validate(
            cwd=work, config=config, set=set, binary=built_binary
        ),
        "list_budgets": lambda config, set: list_budgets(
            cwd=work, config=config, set=set, binary=built_binary
        ),
        "config_show": lambda config, set: config_show(
            cwd=work, config=config, set=set, binary=built_binary
        ),
        "schema": lambda config, set: schema(config=config, set=set, binary=built_binary),
        "compare": lambda config, set: compare(
            "saved.json", cwd=work, config=config, set=set, binary=built_binary
        ),
        "render_markdown": lambda config, set: render_markdown(
            "saved.json", cwd=work, config=config, set=set, binary=built_binary
        ),
        "config_show(unit)": lambda config, set: config_show(
            cwd=work, unit="example.test/o/r", config=config, set=set, binary=built_binary
        ),
        "history_list": lambda config, set: history_list(
            work, config=config, set=set, binary=built_binary
        ),
        "history_tree": lambda config, set: history_tree(
            work, unit="example.test/o/r", config=config, set=set, binary=built_binary
        ),
        "history_budget": lambda config, set: history_budget(
            "b", work, unit="example.test/o/r", config=config, set=set, binary=built_binary
        ),
        "history_shifts": lambda config, set: history_shifts(
            work, config=config, set=set, binary=built_binary
        ),
        "history_change": lambda config, set: history_change(
            "pull/1", work, unit="example.test/o/r", config=config, set=set, binary=built_binary
        ),
        "history_refresh": lambda config, set: history_refresh(
            work, config=config, set=set, binary=built_binary
        ),
        "history_export": lambda config, set: history_export(
            "out", work, config=config, set=set, binary=built_binary
        ),
    }
    for name, call in calls.items():
        refusing: dict[str, JsonValue] = {"analysis.confidence": 1.5}
        for config, settings, stated_by in [
            (None, refusing, "the flag --set"),
            (named, None, "named.yaml"),
        ]:
            with pytest.raises(OnebudgetspecError) as refused:
                call(config, settings)
            message = str(refused.value)
            assert refused.value.exit_code == 2, name
            assert "analysis.confidence" in message and stated_by in message, (name, message)
            assert "not between 0 and 1" in message, (name, message)
