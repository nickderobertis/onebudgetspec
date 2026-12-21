"""Saved observations cross the real CLI boundary; no measurement command exists."""

import json
from pathlib import Path

import pytest
from conftest import ROOT, run_cli

from onebudgetspec_sdk import (
    ComparisonAnalysis,
    ComparisonInput,
    ComparisonReport,
    OnebudgetspecError,
    RollingHistory,
    Step,
    compare,
    render_markdown,
)

FIXTURES = ROOT / "crates/onebudgetspec-e2e/tests/fixtures"
#: The saved input the command line's comparison journey reads, made by ``from_history`` over
#: 60 base commits, and the ``history-change`` document of the same change.
HISTORY_INPUT = FIXTURES / "history-comparison.json"
HISTORY_CHANGE = FIXTURES / "history-comparison.change.json"
NOT_SAVED = (
    "Regression details were not saved with this comparison, so what it shows of them may be "
    "incomplete."
)


def test_saved_history_roundtrips_and_renders_through_the_binary(
    tmp_path: Path, built_binary: Path
) -> None:
    """All ordinary results survive, including report-only failures and delivery errors."""
    current = json.loads(
        (ROOT / "crates/onebudgetspec-core/tests/fixtures/budget-run.json").read_text()
    )
    runs = [{**current, "head_sha": f"base-{i}"} for i in range(5)]
    history = RollingHistory.model_validate(
        {"schema_version": 1, "repository": "owner/repo", "base_ref": "main", "runs": runs}
    )
    history = RollingHistory.model_validate_json(history.model_dump_json())
    saved = ComparisonInput.model_validate(
        {"schema_version": 1, "current": current, "baseline": history.runs}
    )
    path = tmp_path / "input.json"
    path.write_text(saved.model_dump_json())
    report = compare(path, binary=built_binary)
    assert report.rows[0].verdict == "over"
    assert report.rows[0].baseline_n == 5
    assert report.rows[0].sigma_change == 0
    assert not report.rows[0].flag
    markdown = render_markdown(path, binary=built_binary)
    assert (
        markdown
        == run_cli(
            built_binary, ["report", "--input", str(path), "--output", "markdown"], tmp_path
        ).stdout
    )
    # Five copies of one measurement are one distinct measurement: no expected range yet.
    assert (
        "| **latency** | 15.0 ms<br>+0.0% (+0.0 SD) vs last 5 commits<br>No expected range "
        "| Over limit (report-only) |"
    ) in markdown
    failed = compare(path, binary=built_binary, reporter=tmp_path / "missing")
    assert failed.rows == report.rows
    assert any("cannot start reporter" in diagnostic for diagnostic in failed.diagnostics)
    path.write_text("{}")
    with pytest.raises(OnebudgetspecError, match="missing field"):
        compare(path, binary=built_binary)
    with pytest.raises(OnebudgetspecError, match="missing field"):
        render_markdown(path, binary=built_binary)


def test_a_judged_input_compares_as_the_command_line_reports_it(
    tmp_path: Path, built_binary: Path
) -> None:
    """Flags, ranges, judgement, verdicts, order, figures and reasons, typed, as the CLI's."""
    report = compare(HISTORY_INPUT, binary=built_binary, cwd=tmp_path)
    printed = json.loads(
        run_cli(built_binary, ["report", "--input", str(HISTORY_INPUT), "--json"], tmp_path).stdout
    )
    assert report == ComparisonReport.model_validate(printed)
    assert isinstance(report.analysis, ComparisonAnalysis)
    assert report.analysis.regressions_saved
    assert [(row.id, row.verdict, row.flag, row.baseline_n) for row in report.rows] == [
        (row["id"], row.get("verdict"), row["flag"], row["baseline_n"]) for row in printed["rows"]
    ]
    judged = {budget.id: budget for budget in report.analysis.budgets}
    flagged = {row.id for row in report.rows if row.flag}
    assert {"build", "small", "loosened-short"} <= flagged
    for budget in flagged:
        step = judged[budget].baseline
        assert isinstance(step, Step)
        assert step.low < step.high and step.measurements >= 6
    # Its loosened limit accepts one, and one is measured differently: neither is flagged.
    assert judged["loosened"].accepted == [128.0, 160.0]
    assert judged["unit"].remeasured is not None and judged["unit"].baseline is None
    assert not {"loosened", "unit"} & flagged
    # Every regression, member for member, as history-change gave it from the whole history.
    change = json.loads(HISTORY_CHANGE.read_text())
    rows = {row["id"]: row for row in change["rows"]}
    printed_judged = {budget["id"]: budget for budget in printed["analysis"]["budgets"]}
    for budget in ("open-old", "fixed-old", "accepted-old", "build"):
        assert printed_judged[budget]["regression"] == rows[budget]["regression"]
        assert judged[budget].regression is not None
    assert printed["analysis"]["removed"] == change["removed"]
    markdown = render_markdown(HISTORY_INPUT, binary=built_binary, cwd=tmp_path)
    assert (
        markdown
        == run_cli(
            built_binary,
            ["report", "--input", str(HISTORY_INPUT), "--output", "markdown"],
            tmp_path,
        ).stdout
    )
    assert "Outside expected range" in markdown and "σ" in markdown


def test_an_input_an_earlier_release_saved_keeps_its_figures_and_gets_the_shared_flags(
    tmp_path: Path, built_binary: Path
) -> None:
    """v0.2.0's verdicts and figures, no flag, and a diagnostic saying what was not saved."""
    golden = json.loads((FIXTURES / "v0.2.0-outcomes.json").read_text())["onepipeline-ui-686.json"]
    report = compare(FIXTURES / "onepipeline-ui-686.json", binary=built_binary, cwd=tmp_path)
    for row, was in zip(report.rows, golden["rows"], strict=True):
        assert (row.id, row.verdict, row.baseline_n, row.mean, row.sd) == (
            was["id"],
            was["verdict"],
            was["baseline_n"],
            was["mean"],
            was["sd"],
        )
        assert (row.percent_change, row.sigma_change) == (
            was["percent_change"],
            was["sigma_change"],
        )
        # One SD from the 20-commit mean flagged a row; its expected range holds them all.
        assert not row.flag
    assert report.diagnostics.count(NOT_SAVED) == 1
    assert report.analysis is not None and not report.analysis.regressions_saved
    widgets = FIXTURES / "example-widgets-failed-check.json"
    assert NOT_SAVED in render_markdown(widgets, binary=built_binary, cwd=tmp_path)
    shared = compare(widgets, binary=built_binary, cwd=tmp_path)
    assert [row.id for row in shared.rows if row.flag] == ["example-cache-misses"]
