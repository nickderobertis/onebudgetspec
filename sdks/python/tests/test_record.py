"""``record`` turns figures measured elsewhere into the check report, as the binary does."""

import json
import math
from pathlib import Path

import pytest
from conftest import run_cli

from onebudgetspec_sdk import CheckReport, FigureDocument, Figures, OnebudgetspecError, record

IDS = ("max-within", "max-over", "min-within", "min-over")
FIGURES = [
    {
        "id": "min-over",
        "value": 88,
        "samples": [91, 87, 88],
        "measured_at": "2026-02-03T04:05:06Z",
        "link": {"url": "https://lighthouse.example.test/run/1", "label": "Lighthouse"},
        "detail": "median of 3",
    },
    {"id": "max-within", "value": 9.5, "samples": [9, 10, 9.5]},
    {"id": "max-over", "value": 12, "measured_at": "2026-02-03T04:05:06+01:00"},
    {"id": "min-within", "value": 95, "detail": "one run"},
]


def _budgets(directory: Path) -> None:
    """Four budgets, one each side of a limit in each direction, each leaving a marker."""
    lines = ["schema_version: 1", "budgets:"]
    for id_ in IDS:
        direction, threshold = ("max", 10) if id_.startswith("max") else ("min", 90)
        marker = json.dumps(str(directory / f"{id_}.ran"))
        command = ["node", "-e", f"require('fs').writeFileSync({marker}, 'ran')"]
        lines += [
            f"  - id: {id_}",
            "    measure: reported",
            f"    command: {json.dumps(command)}",
            "    unit: score",
            f"    direction: {direction}",
            f"    threshold: {threshold}",
        ]
    (directory / "budgets.yaml").write_text("\n".join(lines) + "\n")


def _no_command_ran(directory: Path) -> None:
    assert not [id_ for id_ in IDS if (directory / f"{id_}.ran").exists()]


def _figures(report: dict) -> list[dict]:
    """Each result without when and where it was recorded."""
    return [
        {
            key: value
            for key, value in result.items()
            if key not in ("started_at", "ended_at", "host")
        }
        for result in report["results"]
    ]


def test_the_sdk_records_what_the_binary_records_running_nothing(
    tmp_path: Path, built_binary: Path
) -> None:
    """Same values, verdicts, headroom, samples, times, links and details; same saved report."""
    _budgets(tmp_path)
    (tmp_path / "figures.json").write_text(json.dumps({"figures": FIGURES}))
    cli = run_cli(
        built_binary,
        ["record", "--figures", "figures.json", "--json", "--save-results", "cli.json"],
        tmp_path,
    )
    assert cli.returncode == 1, cli.stderr
    recorded = record(FIGURES, cwd=tmp_path, save_results="sdk.json", binary=built_binary)
    _no_command_ran(tmp_path)
    assert _figures(recorded.model_dump(mode="json", exclude_unset=True)) == _figures(
        json.loads(cli.stdout)
    )
    assert [result.verdict for result in recorded.results] == ["within", "over", "within", "over"]
    min_over = recorded.results[3]
    assert (min_over.actual, min_over.headroom, min_over.samples) == (88, -2, [91, 87, 88])
    assert min_over.link is not None and min_over.link.label == "Lighthouse"
    saved = {
        name: CheckReport.model_validate_json((tmp_path / f"{name}.json").read_text())
        for name in ("cli", "sdk")
    }
    assert _figures(saved["cli"].model_dump(mode="json", exclude_unset=True)) == _figures(
        saved["sdk"].model_dump(mode="json", exclude_unset=True)
    )


def test_the_generated_models_record_and_a_figure_without_extras_is_today_s_result(
    tmp_path: Path, built_binary: Path
) -> None:
    """A ``Figures`` model or a list of ``FigureDocument`` is a document too."""
    _budgets(tmp_path)
    as_model = record(
        Figures(figures=[FigureDocument(id="max-within", value=3)]),
        cwd=tmp_path,
        binary=built_binary,
    )
    as_list = record([FigureDocument(id="max-within", value=3)], cwd=tmp_path, binary=built_binary)
    for report in (as_model, as_list):
        (only,) = report.results
        assert only.verdict == "within"
        dumped = only.model_dump(mode="json", exclude_unset=True)
        assert not {"samples", "measured_at", "link"} & set(dumped), dumped
    _no_command_ran(tmp_path)


@pytest.mark.parametrize(
    ("figure", "reason"),
    [
        ({"id": "no-such-budget", "value": 1}, "no selected budget has this id"),
        ({"id": "max-over", "value": 1, "samples": [1, "two"]}, "samples[1] is a string"),
        ({"id": "max-over", "value": "1"}, '"value" is a string'),
        (
            {"id": "max-over", "value": 1, "link": {"url": "ftp://x.test", "label": "R"}},
            "scheme ftp",
        ),
    ],
)
def test_a_refused_figure_is_named_by_the_binary_and_nothing_is_saved(
    tmp_path: Path, built_binary: Path, figure: dict, reason: str
) -> None:
    """The binary's refusal, naming the figure, is the SDK's."""
    _budgets(tmp_path)
    with pytest.raises(OnebudgetspecError) as refused:
        record(
            [{"id": "max-within", "value": 1}, figure],
            cwd=tmp_path,
            save_results="saved.json",
            binary=built_binary,
        )
    assert refused.value.exit_code == 2
    assert "figures[1]" in str(refused.value) and reason in str(refused.value)
    assert not (tmp_path / "saved.json").exists()
    _no_command_ran(tmp_path)


@pytest.mark.parametrize(
    "figure",
    [
        {"id": "max-over", "value": math.nan},
        {"id": "max-over", "value": math.inf},
        {"id": "max-over", "value": 1, "samples": [1, -math.inf]},
    ],
)
def test_a_value_or_sample_that_is_not_finite_is_refused_by_name_before_anything_runs(
    tmp_path: Path, figure: dict
) -> None:
    """JSON holds no NaN or infinity, so the SDK names the figure; no binary is needed."""
    with pytest.raises(ValueError, match=r"figures\[0\] \('max-over'\).*not a finite number"):
        record([figure], cwd=tmp_path, binary=tmp_path / "no-binary-runs")


def test_figures_of_the_wrong_shape_are_refused_before_anything_runs(tmp_path: Path) -> None:
    """A string, a mapping or a list of other things is no figures document."""
    no_binary = tmp_path / "no-binary-runs"
    for figures in ("figures", {"figures": []}):
        with pytest.raises(TypeError, match="figures must be"):
            # The wrong types are the point: a caller with no type checker can pass them.
            record(figures, binary=no_binary)  # ty: ignore[invalid-argument-type]
    with pytest.raises(TypeError, match=r"figures\[0\] must be"):
        record([3], binary=no_binary)  # ty: ignore[invalid-argument-type]
