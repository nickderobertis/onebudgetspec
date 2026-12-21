"""``report`` writes a ``reported`` budget's result, and ``onebudgetspec check`` reads it."""

import json
import math
import sys
from datetime import UTC, datetime, timedelta, timezone
from pathlib import Path

import pytest

from onebudgetspec_sdk import CheckReport, check, report

RESULT_ENV = "ONEBUDGETSPEC_RESULT"


def test_with_the_variable_set_the_file_is_replaced_by_the_value_and_detail(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The result file holds exactly the value, and the detail when one is given."""
    result = tmp_path / "result.json"
    result.write_text("what an earlier write left behind")
    monkeypatch.setenv(RESULT_ENV, str(result))
    assert report(2.5, "two and a half") is True
    assert json.loads(result.read_text()) == {"value": 2.5, "detail": "two and a half"}
    assert report(3) is True
    assert json.loads(result.read_text()) == {"value": 3}


@pytest.mark.parametrize("variable", [None, ""])
def test_outside_a_check_nothing_is_written_and_report_returns_false(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, variable: str | None
) -> None:
    """Unset or empty, the variable names no file, so nothing is written."""
    if variable is None:
        monkeypatch.delenv(RESULT_ENV, raising=False)
    else:
        monkeypatch.setenv(RESULT_ENV, variable)
    monkeypatch.chdir(tmp_path)
    assert report(7, "detail") is False
    assert list(tmp_path.iterdir()) == []


@pytest.mark.parametrize("value", [math.nan, math.inf, -math.inf])
def test_a_non_finite_value_is_refused_without_writing(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, value: float
) -> None:
    """NaN and the infinities are no measurement; the file is left as it was."""
    result = tmp_path / "result.json"
    result.write_text("untouched")
    monkeypatch.setenv(RESULT_ENV, str(result))
    with pytest.raises(ValueError, match="finite"):
        report(value)
    assert result.read_text() == "untouched"


@pytest.mark.parametrize(
    ("value", "detail"), [(True, None), ("3", None), (None, None), (3, 7), (3, b"bytes")]
)
def test_a_value_or_detail_of_the_wrong_type_is_refused_without_writing(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, value: object, detail: object
) -> None:
    """Only a number is a value and only a string a detail; anything else writes nothing."""
    result = tmp_path / "result.json"
    result.write_text("untouched")
    monkeypatch.setenv(RESULT_ENV, str(result))
    with pytest.raises(TypeError, match="must be a"):
        # The wrong types are the point: a caller with no type checker can pass them.
        report(value, detail)  # ty: ignore[invalid-argument-type]
    assert result.read_text() == "untouched"


def test_a_failed_write_raises(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """A file that cannot be written raises the OSError writing it."""
    result = tmp_path / "no-such-directory" / "result.json"
    monkeypatch.setenv(RESULT_ENV, str(result))
    with pytest.raises(OSError):
        report(1)
    assert not result.exists()


def test_a_check_reports_what_a_python_measurement_reported(
    tmp_path: Path, built_binary: Path
) -> None:
    """Under the binary, what ``report`` wrote is the result's ``actual`` and ``detail``."""
    measure = tmp_path / "measure.py"
    measure.write_text(
        "import sys\n"
        "from onebudgetspec_sdk import report\n"
        "report(float(sys.argv[1]), *sys.argv[2:])\n"
    )
    (tmp_path / "budgets.yaml").write_text(
        "schema_version: 1\n"
        "budgets:\n"
        "  - id: p95\n"
        "    measure: reported\n"
        f"    command: [{json.dumps(sys.executable)}, measure.py, '1395.5', p95 of 200 requests]\n"
        "    unit: ms\n"
        "    direction: max\n"
        "    threshold: 1500\n"
        "  - id: bare\n"
        "    measure: reported\n"
        f"    command: [{json.dumps(sys.executable)}, measure.py, '1600']\n"
        "    unit: ms\n"
        "    direction: max\n"
        "    threshold: 1500\n"
    )
    checked = check(cwd=tmp_path, binary=built_binary)
    results = {result.id: result for result in checked.results}
    assert (results["p95"].actual, results["p95"].detail) == (1395.5, "p95 of 200 requests")
    assert results["p95"].verdict == "within"
    assert (results["bare"].actual, results["bare"].detail) == (1600, None)
    assert results["bare"].verdict == "over"


#: The samples a measurement took: mean and median 12, all within a max limit of 15.
SAMPLES = [14.0, 10.0, 12.0, 13.0, 11.0]


def _budgets(directory: Path, args: list[str]) -> None:
    (directory / "budgets.yaml").write_text(
        "schema_version: 1\n"
        "budgets:\n"
        "  - id: p95\n"
        "    measure: reported\n"
        f"    command: {json.dumps([sys.executable, 'measure.py', *args])}\n"
        "    unit: ms\n"
        "    direction: max\n"
        "    threshold: 15\n"
    )


def test_samples_a_measured_time_and_a_link_reach_the_saved_report_with_the_value_judged(
    tmp_path: Path, built_binary: Path
) -> None:
    """The value, above a limit every sample is within, is judged; the extras are kept."""
    (tmp_path / "measure.py").write_text(
        "import json, sys\n"
        "from onebudgetspec_sdk import report\n"
        "report(16, 'p95 of 5 runs', samples=json.loads(sys.argv[1]),\n"
        "       measured_at='2026-03-04T05:06:07.250+00:00',\n"
        "       link={'url': 'https://dashboards.example.test/p95', 'label': 'Dashboard'})\n"
    )
    _budgets(tmp_path, [json.dumps(SAMPLES)])
    checked = check(cwd=tmp_path, save_results="out/check.json", binary=built_binary)
    saved_text = (tmp_path / "out" / "check.json").read_text()
    assert CheckReport.model_validate_json(saved_text) == checked
    saved = json.loads(saved_text)
    (result,) = checked.results
    assert (result.actual, result.verdict, result.headroom) == (16, "over", -1)
    assert sum(SAMPLES) / len(SAMPLES) == sorted(SAMPLES)[2] == 12
    assert result.samples == SAMPLES
    assert saved["results"][0]["samples"] == SAMPLES
    assert saved["results"][0]["measured_at"] == "2026-03-04T05:06:07.250Z"
    assert result.link is not None
    assert (result.link.url, result.link.label) == (
        "https://dashboards.example.test/p95",
        "Dashboard",
    )
    assert result.detail == "p95 of 5 runs"


def test_today_s_call_writes_the_result_and_report_earlier_releases_wrote(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, built_binary: Path
) -> None:
    """Called as before, the file and the saved result carry no new member."""
    result_file = tmp_path / "result.json"
    monkeypatch.setenv(RESULT_ENV, str(result_file))
    assert report(3, "d", samples=[]) is True
    assert result_file.read_text() == '{"value": 3, "detail": "d"}'
    monkeypatch.delenv(RESULT_ENV)
    (tmp_path / "measure.py").write_text(
        "from onebudgetspec_sdk import report\nreport(12.5, 'today')\n"
    )
    _budgets(tmp_path, [])
    check(cwd=tmp_path, save_results="check.json", binary=built_binary)
    saved = json.loads((tmp_path / "check.json").read_text())["results"][0]
    assert not {"samples", "measured_at", "link"} & set(saved), saved


@pytest.mark.parametrize(
    ("extras", "error", "match"),
    [
        ({"link": {"url": "ftp://files.example.test/r", "label": "R"}}, ValueError, "scheme ftp"),
        ({"link": {"url": "javascript://x", "label": "R"}}, ValueError, "scheme javascript"),
        ({"link": {"url": "https://x.test", "label": "a" * 41}}, ValueError, "is invalid"),
        ({"link": {"url": "https://x.test"}}, ValueError, "is invalid"),
        ({"link": {"url": "https://[foo[bar]/", "label": "R"}}, ValueError, "is invalid"),
        ({"link": "https://x.test"}, TypeError, "mapping of url and label"),
        ({"samples": [1, math.nan]}, ValueError, r"samples\[1\]"),
        ({"samples": [1, "2"]}, TypeError, "must be a number"),
        ({"samples": "12"}, TypeError, "sequence of numbers"),
        ({"measured_at": "yesterday"}, ValueError, "not an RFC 3339 time"),
        ({"measured_at": "2026-03-04T05:06:07"}, ValueError, "no timezone"),
        ({"measured_at": "20260304T050607+0000"}, ValueError, "not an RFC 3339 time"),
        ({"measured_at": "2026-W10-3T05:06:07+00:00"}, ValueError, "not an RFC 3339 time"),
        ({"measured_at": "2026-03-04T05:06+00:00"}, ValueError, "not an RFC 3339 time"),
        ({"measured_at": "2026-03-04"}, ValueError, "not an RFC 3339 time"),
        ({"measured_at": "2026-03-04T05:06:07+00:00:01"}, ValueError, "in whole minutes"),
        (
            {"measured_at": datetime(2026, 3, 4, tzinfo=timezone(timedelta(seconds=-30)))},
            ValueError,
            "in whole minutes",
        ),
        ({"measured_at": 1700000000}, TypeError, "must be a datetime"),
    ],
)
def test_an_invalid_extra_is_refused_by_name_without_writing(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    extras: dict[str, object],
    error: type[Exception],
    match: str,
) -> None:
    """A link that is not http or https, a non-finite sample or a time with no zone."""
    result_file = tmp_path / "result.json"
    result_file.write_text("untouched")
    monkeypatch.setenv(RESULT_ENV, str(result_file))
    with pytest.raises(error, match=match):
        # The wrong types are the point: a caller with no type checker can pass them.
        report(1, **extras)  # ty: ignore[invalid-argument-type]
    assert result_file.read_text() == "untouched"


def test_a_measured_time_as_a_datetime_is_written_as_rfc_3339(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """An aware datetime is written with its offset."""
    result_file = tmp_path / "result.json"
    monkeypatch.setenv(RESULT_ENV, str(result_file))
    report(1, measured_at=datetime(2026, 3, 4, 5, 6, 7, tzinfo=UTC))
    assert json.loads(result_file.read_text())["measured_at"] == "2026-03-04T05:06:07+00:00"


#: The cases the binary's own tests hold its link and ``measured_at`` readers to.
MEASURED_VALUES = json.loads(
    (
        Path(__file__).resolve().parents[3]
        / "crates/onebudgetspec-core/tests/fixtures/measured-values.json"
    ).read_text(encoding="utf-8")
)


@pytest.mark.parametrize(
    "case", MEASURED_VALUES["links"], ids=lambda case: f"{case['url']!r} {case['label']!r}"
)
def test_a_link_is_accepted_exactly_as_the_binary_accepts_it(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, case: dict[str, object]
) -> None:
    """Every shared link case is written as given where the binary reads it, else refused."""
    result_file = tmp_path / "result.json"
    result_file.write_text("untouched")
    monkeypatch.setenv(RESULT_ENV, str(result_file))
    link = {"url": case["url"], "label": case["label"]}
    if case["valid"]:
        report(1, link=link)  # ty: ignore[invalid-argument-type]
        assert json.loads(result_file.read_text())["link"] == link
    else:
        with pytest.raises(ValueError, match="link"):
            report(1, link=link)  # ty: ignore[invalid-argument-type]
        assert result_file.read_text() == "untouched"


@pytest.mark.parametrize(
    "case", MEASURED_VALUES["measured_at"], ids=lambda case: repr(case["text"])
)
def test_a_measured_time_is_accepted_exactly_as_the_binary_accepts_it_and_kept_as_given(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, case: dict[str, object]
) -> None:
    """A time the binary reads is written character for character, fraction and all.

    Any other is refused, nothing written.
    """
    result_file = tmp_path / "result.json"
    result_file.write_text("untouched")
    monkeypatch.setenv(RESULT_ENV, str(result_file))
    text = case["text"]
    assert isinstance(text, str)
    if case["valid"]:
        report(1, measured_at=text)
        assert json.loads(result_file.read_text())["measured_at"] == text
    else:
        with pytest.raises(ValueError, match="measured_at"):
            report(1, measured_at=text)
        assert result_file.read_text() == "untouched"
