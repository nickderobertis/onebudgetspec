"""``config_show`` names each setting's value and layer exactly as the binary's ``config show``.

For each ``analysis`` key a value stated at one layer alone is in force; with every layer
stating one the flag wins, then the environment, the project file, the user file and the
default as each is removed. A named file replaces both files; an unknown key, a wrong type
and a value out of range are refused naming the key and the layer.
"""

import json
from pathlib import Path

import pytest
from conftest import run_cli
from pydantic import JsonValue

from onebudgetspec_sdk import ConfigShow, OnebudgetspecError, check, config_show, schema

#: Each key, and what the flag, the environment, the project file and the user file state.
KEYS = {
    "min_noise_ratio": (6, 5.5, 4.5, 3.5, 3),
    "confidence": (0.9, 0.95, 0.98, 0.99, 0.997),
    "min_measurements": (9, 8, 7, 6, 5),
    "min_measurements_after": (8, 7, 6, 4, 3),
    "noise_floor_percent": (5, 4, 3, 2, 1),
}
LAYERS = ("flag", "environment", "project", "user", "default")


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


def _file(path: Path, layer: int) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        "analysis:\n" + "".join(f"  {key}: {values[layer]}\n" for key, values in KEYS.items())
    )
    return path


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
    assert shown.model_dump(mode="json", exclude_unset=True) == json.loads(cli.stdout)
    return shown


def _assert_from(shown: ConfigShow, layer: int) -> None:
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
            values[layer],
            LAYERS[layer],
            names[LAYERS[layer]](key),
        ), key


def _flags() -> dict[str, float]:
    return {f"analysis.{key}": values[0] for key, values in KEYS.items()}


def _environment(monkeypatch: pytest.MonkeyPatch) -> None:
    for key, values in KEYS.items():
        monkeypatch.setenv(_variable(key), str(values[1]))


def test_each_layer_alone_is_the_one_in_force(
    work: Path, built_binary: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The flag, the environment, the project file and the user file, each on its own."""
    _assert_from(_show(work, built_binary), 4)
    _assert_from(_show(work, built_binary, _flags()), 0)
    with monkeypatch.context() as variables:
        _environment(variables)
        _assert_from(_show(work, built_binary), 1)
    project = _file(_project(work), 2)
    _assert_from(_show(work, built_binary), 2)
    project.unlink()
    _file(_user(work), 3)
    _assert_from(_show(work, built_binary), 3)


def test_with_every_layer_set_each_wins_in_turn_as_those_above_it_are_removed(
    work: Path, built_binary: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Flag, then environment, project file, user file and default."""
    project, user = _file(_project(work), 2), _file(_user(work), 3)
    _environment(monkeypatch)
    _assert_from(_show(work, built_binary, _flags()), 0)
    _assert_from(_show(work, built_binary), 1)
    for key in KEYS:
        monkeypatch.delenv(_variable(key))
    _assert_from(_show(work, built_binary), 2)
    project.unlink()
    _assert_from(_show(work, built_binary), 3)
    user.unlink()
    _assert_from(_show(work, built_binary), 4)


def test_a_named_file_replaces_both_files_from_its_argument_and_its_variable(
    work: Path, built_binary: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Neither discovered file is read; the named one is the project layer."""
    _file(_project(work), 2)
    _file(_user(work), 3)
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
    layer: str,
    key: str,
    value: JsonValue,
    reason: str,
) -> None:
    """Exit status 2, the key and the layer named, by every call."""
    settings: dict[str, JsonValue] | None = None
    if layer == "flag":
        settings = {f"analysis.{key}": value}
    elif layer == "environment":
        monkeypatch.setenv(_variable(key), str(value))
    else:
        path = _project(work) if layer == "project" else _user(work)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"analysis:\n  {key}: {json.dumps(value)}\n")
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


def test_a_setting_the_sdk_cannot_pass_is_refused_before_anything_runs(tmp_path: Path) -> None:
    """A path with no name or an ``=``, or a value JSON cannot hold, never reaches a binary."""
    no_binary = tmp_path / "no-binary-runs"
    for settings in ({"": 1}, {"analysis.a=b": 1}, {"analysis.confidence": float("nan")}):
        with pytest.raises(TypeError):
            config_show(set=settings, binary=no_binary)
    with pytest.raises(TypeError, match="must be a mapping"):
        # The wrong type is the point: a caller with no type checker can pass it.
        config_show(set=["analysis.confidence=0.9"], binary=no_binary)  # ty: ignore[invalid-argument-type]
