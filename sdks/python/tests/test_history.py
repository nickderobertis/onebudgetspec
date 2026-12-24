"""The ``history_*`` calls answer every shared question as the binary and the Rust library do.

Each call reads the committed fixture host in ``conformance/history/host`` through the
stand-in provider, with a fresh host cache and no user file, and its answer, less the times
it was observed and refreshed, is the one in ``conformance/history/answers/<question>.json``.
"""

import json
import shutil
import subprocess
import sys
from collections.abc import Callable
from dataclasses import asdict, dataclass
from datetime import UTC, datetime
from pathlib import Path
from typing import Literal, TypedDict, get_args

import pytest
from conftest import ROOT, printing, stand_in
from pydantic import BaseModel, ConfigDict, JsonValue, field_validator

from onebudgetspec_sdk import (
    BudgetRow,
    BudgetRun,
    BudgetState,
    ExportChange,
    HistoryBudget,
    HistoryIndex,
    HistoryList,
    HistoryUnavailableError,
    HistoryUpdate,
    OnebudgetspecError,
    Sort,
    config_show,
    history_budget,
    history_change,
    history_export,
    history_list,
    history_refresh,
    history_roll,
    history_shifts,
    history_tree,
)

HISTORY = ROOT / "conformance" / "history"
PROVIDER = ROOT / "crates" / "onebudgetspec-e2e" / "tests" / "fixtures" / "history" / "provider.mjs"
WIDGETS = "example.test/owner/widgets"
GADGETS = "example.test/owner/gadgets"
#: A window holding the whole fixture's history.
SINCE, UNTIL = "2026-01-01T00:00:00Z", "2026-01-04T00:00:00Z"
STATES: tuple[BudgetState, ...] = get_args(BudgetState.__value__)


@dataclass(frozen=True)
class HostCommit:
    """One base commit as the stand-in provider's ``commits.json`` holds it."""

    sha: str
    summary: str
    author: str
    committed_at: str
    url: str | None
    parents: list[str]


@dataclass(frozen=True)
class ListedEntry:
    """One entry as the stand-in provider's ``artifacts/<artifact>.json`` lists it."""

    key: str
    ref: str
    head_sha: str
    created_at: str
    expired: bool


@dataclass(frozen=True)
class Reader:
    """A working directory reading a fresh copy of a provider's host, its cache empty."""

    path: Path
    host: Path

    def requests(self) -> int:
        """Requests the provider has received so far; a filled cache adds none.

        The provider also logs a line on holding or answering a request, which names no op.
        """
        log = self.host / "requests.jsonl"
        lines = log.read_text().splitlines() if log.exists() else []
        entries = [json.loads(line) for line in lines]
        return sum(1 for entry in entries if isinstance(entry, dict) and "op" in entry)

    def user_file(self) -> Path:
        """The user settings file, under the ``XDG_CONFIG_HOME`` every call runs with."""
        return self.path / "xdg" / "onebudgetspec" / "config.yaml"


def _reader(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, repositories: str) -> Reader:
    """A reader of ``tmp_path/host`` under ``repositories``, with no user file read."""
    reader = Reader(tmp_path, tmp_path / "host")
    provider = ["node", str(PROVIDER), str(reader.host)]
    (tmp_path / "onebudgetspec.yaml").write_text(
        f"provider: {json.dumps(provider)}\ncache: {{from: host}}\nrepositories:\n{repositories}"
    )
    for name, directory in [
        ("ONEBUDGETSPEC_CACHE_DIR", "cache"),
        ("XDG_CONFIG_HOME", "xdg"),
        ("HOME", "home"),
        ("APPDATA", "xdg"),
        ("LOCALAPPDATA", "home"),
    ]:
        (tmp_path / directory).mkdir(exist_ok=True)
        monkeypatch.setenv(name, str(tmp_path / directory))
    monkeypatch.delenv("ONEBUDGETSPEC_CONFIG", raising=False)
    return reader


@pytest.fixture
def fixture(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Reader:
    """A reader of the committed fixture host, as every layer's suite reads it."""
    shutil.copytree(HISTORY / "host", tmp_path / "host")
    return _reader(
        tmp_path,
        monkeypatch,
        f"  - repository: {WIDGETS}\n  - repository: {GADGETS}\n",
    )


def _steady(value: JsonValue, windows: bool) -> JsonValue:
    """``value`` without what differs whenever it is asked: when observed and refreshed."""
    dropped = {"observed_at", "refreshed_at", *(["window"] if windows else [])}
    match value:
        case dict():
            return {k: _steady(v, windows) for k, v in value.items() if k not in dropped}
        case list():
            return [_steady(item, windows) for item in value]
        case _:
            return value


def _json(model: BaseModel) -> JsonValue:
    """``model`` as the JSON the binary printed."""
    return model.model_dump(mode="json", by_alias=True, exclude_unset=True)


def _exported(out: Path) -> dict[str, JsonValue]:
    return {
        path.relative_to(out).as_posix(): json.loads(path.read_text())
        for path in sorted(out.rglob("*"))
        if path.is_file()
    }


class Question(BaseModel):
    """One question of ``conformance/history/questions.json``, as every layer asks it."""

    model_config = ConfigDict(extra="forbid")

    name: str
    verb: Literal["list", "tree", "budget", "shifts", "change", "config", "export"]
    unit: str | None = None
    units: list[str] | None = None
    path: str | None = None
    labels: list[str] | None = None
    search: str | None = None
    states: list[BudgetState] | None = None
    sort: Sort | None = None
    limit: int | None = None
    cursor: str | None = None
    id: str | None = None
    file: str | None = None
    reference: str | None = None
    head: str | None = None
    commit: str | None = None
    since: str | None = None
    until: str | None = None
    set: dict[str, JsonValue] | None = None
    user_file: str | None = None
    changes: list[ExportChange] = []

    @field_validator("changes", mode="before")
    @classmethod
    def _named(cls, changes: list[list[str]]) -> list[ExportChange]:
        return [ExportChange(*change) for change in changes]

    def needed(self, value: str | None, key: str) -> str:
        """``value``, which this question's verb cannot be asked without."""
        assert value is not None, f"{self.name} asks {self.verb} with no {key}"
        return value


class Common(TypedDict):
    """What every call is given: where it runs, the binary and the question's settings."""

    cwd: Path
    binary: Path
    set: dict[str, JsonValue] | None


class Window(TypedDict):
    """A question's own ``since`` and ``until``, as it states them."""

    since: str | None
    until: str | None


def _ask(question: Question, reader: Reader, binary: Path) -> JsonValue:
    common = Common(cwd=reader.path, binary=binary, set=question.set)
    window = Window(since=question.since, until=question.until)
    unit = question.unit
    match question.verb:
        case "list":
            return _json(
                history_list(
                    **common,
                    **window,
                    units=question.units,
                    path=question.path,
                    labels=question.labels,
                    search=question.search,
                    states=question.states,
                    sort=question.sort,
                    limit=question.limit,
                    cursor=question.cursor,
                )
            )
        case "tree":
            return _json(
                history_tree(
                    **common,
                    **window,
                    unit=question.needed(unit, "unit"),
                    path=question.path,
                    labels=question.labels,
                    search=question.search,
                )
            )
        case "budget":
            return _json(
                history_budget(
                    question.needed(question.id, "id"),
                    **common,
                    **window,
                    unit=question.needed(unit, "unit"),
                    file=question.file,
                )
            )
        case "shifts":
            return _json(history_shifts(**common, **window, units=question.units))
        case "change":
            return _json(
                history_change(
                    question.needed(question.reference, "reference"),
                    **common,
                    unit=question.needed(unit, "unit"),
                    head=question.head,
                    commit=question.commit,
                    search=question.search,
                    states=question.states,
                    sort=question.sort,
                    limit=question.limit,
                    cursor=question.cursor,
                )
            )
        case "config":
            return _json(config_show(**common, unit=question.needed(unit, "unit")).analysis)
        case "export":
            out = reader.path / f"export-{question.name}"
            index = history_export(out, **common, units=question.units, changes=question.changes)
            files = _exported(out)
            assert _steady(_json(index), True) == _steady(files["index.json"], True)
            return files


def test_every_shared_question_is_answered_as_the_binary_and_library_answer_it(
    fixture: Reader, built_binary: Path
) -> None:
    """Each answer is the committed one; asked again over the cache it fills, it is the same.

    Asked again, it sends the provider no request.
    """
    listed = json.loads((HISTORY / "questions.json").read_text())["questions"]
    questions = [Question.model_validate(question) for question in listed]
    answers = {
        path.stem: json.loads(path.read_text(encoding="utf-8"))
        for path in (HISTORY / "answers").glob("*.json")
    }
    assert {question.name for question in questions} == set(answers)
    for question in questions:
        name, windows = question.name, question.verb == "export"
        if question.user_file is not None:
            fixture.user_file().parent.mkdir(parents=True, exist_ok=True)
            fixture.user_file().write_text(question.user_file)
        try:
            answer = _steady(_ask(question, fixture, built_binary), windows)
            filled = fixture.requests()
            again = _steady(_ask(question, fixture, built_binary), windows)
        finally:
            fixture.user_file().unlink(missing_ok=True)
        assert answer == answers[name], name
        assert fixture.requests() == filled, f"{name} asked the provider over a filled cache"
        assert again == answer, name


def test_the_totals_count_the_rows_each_state_keeps(fixture: Reader, built_binary: Path) -> None:
    """The states' totals sum to every budget, and each is what ``states=[state]`` lists."""

    def rows(states: list[BudgetState] | None) -> HistoryList:
        return history_list(
            fixture.path, states=states, since=SINCE, until=UNTIL, limit=1000, binary=built_binary
        )

    whole = rows(None)
    totals = whole.totals.model_dump()
    assert sum(totals[state] for state in STATES) == totals["budgets"] == len(whole.rows) > 0
    for state in STATES:
        kept = rows([state])
        assert {row.state for row in kept.rows} <= {state}
        assert len(kept.rows) == totals[state], state


def test_paging_by_name_gives_every_row_once_in_order(fixture: Reader, built_binary: Path) -> None:
    """Following ``next_cursor`` three rows at a time reaches every row once, alphabetically."""

    def page(limit: int, cursor: str | None) -> HistoryList:
        return history_list(
            fixture.path,
            sort="name",
            since=datetime(2026, 1, 1, tzinfo=UTC),
            until=datetime(2026, 1, 4, tzinfo=UTC),
            limit=limit,
            cursor=cursor,
            binary=built_binary,
        )

    whole = page(1000, None)
    paged: list[BudgetRow] = []
    cursor = None
    for _ in range(len(whole.rows)):
        three = page(3, cursor)
        assert 0 < len(three.rows) <= 3
        paged += three.rows
        cursor = three.next_cursor
        if cursor is None:
            break
    assert cursor is None, "the pages never ended"
    assert len(paged) > 3
    assert paged == whole.rows
    names = [(row.id.lower(), row.unit, row.file) for row in paged]
    assert names == sorted(set(names))


#: What 0.3.3, the release before an export's changes stated their suspects and its points
#: their position and own link, wrote over the fixture host.
RELEASED = HISTORY / "released" / "0.3.3"


def _suspects_stated(index: HistoryIndex) -> list[bool]:
    """Whether each change of ``index`` states its suspects, ``null`` among them."""
    return ["suspects" in change.model_fields_set for row in index.rows for change in row.changes]


def test_an_export_the_previous_release_wrote_reads_apart_from_one_stating_no_suspects(
    fixture: Reader, built_binary: Path, tmp_path: Path
) -> None:
    """0.3.3's export reads, no change stating suspects and no point a position or own link.

    A change stated as ``suspects: null`` reads as stated with none, a change left without
    the key as not stated; and every change this binary exports states them.
    """
    written = (RELEASED / "index.json").read_text()
    old = history_export(tmp_path / "old", binary=printing(tmp_path / "index", written))
    assert len(_suspects_stated(old)) == 9
    assert not any(_suspects_stated(old))
    budget = history_budget(
        "bundle-kib",
        unit=WIDGETS,
        binary=printing(
            tmp_path / "budget", (RELEASED / "budgets" / "5d30202a3b5f78296df7.json").read_text()
        ),
    )
    assert len(budget.points) == 60
    assert all(point.position is None and point.result_link is None for point in budget.points)
    assert not any({"position", "result_link"} & point.model_fields_set for point in budget.points)

    stated = json.loads(written)
    at = next(at for at, row in enumerate(stated["rows"]) if row["id"] == "bundle-kib")
    commits = budget.limits[0].commits.model_dump(mode="json", exclude_unset=True)
    stated["rows"][at]["changes"][0]["suspects"] = None
    stated["rows"][at]["changes"][1]["suspects"] = commits
    new = history_export(tmp_path / "new", binary=printing(tmp_path / "stated", json.dumps(stated)))
    none, named = new.rows[at].changes
    assert "suspects" in none.model_fields_set and none.suspects is None
    assert named.suspects is not None and named.suspects.total == commits["total"]
    assert none.model_dump(mode="json", exclude_unset=True)["suspects"] is None
    assert "suspects" not in new.rows[0].changes[0].model_dump(mode="json", exclude_unset=True)

    exported = history_export(fixture.path / "export", fixture.path, binary=built_binary)
    assert _suspects_stated(exported) and all(_suspects_stated(exported))
    files = _exported(fixture.path / "export")
    points = [
        point
        for path, file in files.items()
        if path.startswith("budgets/")
        for point in HistoryBudget.model_validate(file).points
    ]
    assert any(point.position is not None for point in points)


def test_an_export_holds_each_change_it_is_told_to_as_history_change_answers_it(
    fixture: Reader, built_binary: Path
) -> None:
    """Two unlanded changes, one named by its head and one by its branch, and one pending.

    Each ``changes/<key>.json`` is the whole answer ``history_change`` gives; without the
    option there is no such file.
    """
    asked = [
        ExportChange(WIDGETS, "pull/7", "7" * 40),
        ExportChange(WIDGETS, "feature/six"),
        ExportChange(WIDGETS, "pull/8", "8" * 40),
    ]
    out = fixture.path / "export"
    index = history_export(out, fixture.path, changes=asked, binary=built_binary)
    files = _exported(out)
    named = [ExportChange(entry.unit, entry.ref, entry.head) for entry in index.exported_changes]
    assert named == asked
    answers = []
    for entry, (unit, reference, head) in zip(index.exported_changes, asked, strict=True):
        answer = history_change(
            reference, fixture.path, unit=unit, head=head, limit=1000, binary=built_binary
        )
        assert files[f"changes/{entry.key}.json"] == _json(answer), reference
        answers.append(answer)
    assert [answer.state for answer in answers] == ["measured", "measured", "pending"]
    six = answers[1]
    assert six.head == "6" * 40, "the branch's newest result is judged"
    assert [removed.id for removed in six.removed] == ["build-seconds"]
    assert six.totals.worse == 1

    plain = fixture.path / "plain"
    assert history_export(plain, fixture.path, binary=built_binary).exported_changes == []
    assert not [path for path in _exported(plain) if path.startswith("changes/")]


@pytest.mark.parametrize("verb", ["list", "change"])
def test_the_sorts_typed_here_are_the_binary_s_own(built_binary: Path, verb: str) -> None:
    """``Sort`` names exactly the values the binary's ``--sort`` lists, in its order."""
    shown = subprocess.run(
        [str(built_binary), "history", verb, "--help"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    ).stdout
    after = shown[shown.index("--sort") :]
    lines = after[after.index("Possible values:") :].splitlines()[1:]
    listed: list[str] = []
    for line in lines:
        entry = line.strip()
        if not entry.startswith("- ") or ":" not in entry:
            break
        listed.append(entry[2:].split(":", 1)[0])
    assert list(get_args(Sort)) == listed


def test_a_budget_no_history_holds_is_refused_with_the_binary_s_message(
    fixture: Reader, built_binary: Path
) -> None:
    """Exit status 2, raised with the message, where a check's 3 would be a report."""
    with pytest.raises(OnebudgetspecError) as refused:
        history_budget("no-such-budget", fixture.path, unit=WIDGETS, binary=built_binary)
    assert refused.value.exit_code == 2
    assert "no-such-budget" in str(refused.value)


def test_a_provider_that_cannot_start_is_raised_with_status_3(
    fixture: Reader, built_binary: Path
) -> None:
    """A failed provider prints no answer, so its status 3 raises too."""
    with pytest.raises(OnebudgetspecError) as failed:
        history_list(
            fixture.path, binary=built_binary, set={"provider": [str(fixture.path / "missing")]}
        )
    assert failed.value.exit_code == 3, failed.value
    assert "missing" in str(failed.value)


def test_refresh_names_each_repository_and_fills_the_cache(
    fixture: Reader, built_binary: Path
) -> None:
    """Its text names both repositories; a question after it asks the provider nothing."""
    printed = history_refresh(fixture.path, binary=built_binary)
    assert WIDGETS in printed and GADGETS in printed
    filled = fixture.requests()
    assert filled > 0
    one = history_refresh(fixture.path, units=[GADGETS], binary=built_binary)
    assert GADGETS in one and WIDGETS not in one
    asked = fixture.requests()
    history_shifts(fixture.path, since=SINCE, until=UNTIL, binary=built_binary)
    assert fixture.requests() == asked
    history_shifts(fixture.path, since=SINCE, until=UNTIL, refresh=True, binary=built_binary)
    assert fixture.requests() > asked


PULL_7 = "7777777777777777777777777777777777777777"
PULL_7_RUN = HISTORY / "host" / "widgets" / "files" / "results-pull-7" / "budget-run.json"
ROLLED = "example.test/owner/rolled"


class Pushes:
    """A base branch of ``ROLLED`` whose each push rolls its history forward."""

    def __init__(self, reader: Reader, binary: Path) -> None:
        """A branch with no commit yet, on ``reader``'s host."""
        self.reader, self.binary = reader, binary
        self.entries: list[ListedEntry] = []
        self.commits: list[HostCommit] = []

    def run(self, at: int) -> Path:
        """Commit ``at``'s saved run, written beside the others."""
        run = BudgetRun.model_validate_json(PULL_7_RUN.read_text()).model_copy(
            update={
                "repository": ROLLED,
                "head_sha": f"{at:040x}",
                "run_id": f"run-{at}",
                "completed_at": datetime(2026, 1, 3, at, 30, tzinfo=UTC),
            }
        )
        path = self.reader.path / f"run-{at}.json"
        path.write_text(json.dumps(_json(run)))
        return path

    def commit(self, at: int) -> None:
        """Commit ``at`` to the branch, as the provider lists it."""
        self.commits.insert(
            0,
            HostCommit(
                sha=f"{at:040x}",
                summary=f"commit {at}",
                author="An Author",
                committed_at=f"2026-01-03T{at:02}:00:00Z",
                url=None,
                parents=[],
            ),
        )
        (self.reader.host / "commits.json").write_text(
            json.dumps([asdict(commit) for commit in self.commits])
        )

    def push(self, at: int, every: int, filled: list[int] | None = None) -> HistoryUpdate:
        """Commit ``at`` pushed: what its call returned, its entry saved on the host."""
        self.commit(at)
        out = self.reader.host / "files" / f"b{at}"
        update = history_roll(
            self.run(at),
            out,
            self.reader.path,
            unit=ROLLED,
            filled=[self.run(earlier) for earlier in filled or []],
            set={"checkpoints.every": every},
            binary=self.binary,
        )
        self.entries.insert(
            0,
            ListedEntry(
                key=f"b{at}",
                ref="main",
                head_sha=f"{at:040x}",
                created_at=f"2026-01-03T{at:02}:40:00Z",
                expired=False,
            ),
        )
        listing = self.reader.host / "artifacts" / "budget-history-rolling.json"
        listing.parent.mkdir(exist_ok=True)
        listing.write_text(json.dumps([asdict(entry) for entry in self.entries]))
        return update


@pytest.fixture
def pushes(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, built_binary: Path) -> Pushes:
    """A branch of a host with nothing saved."""
    (tmp_path / "host").mkdir()
    return Pushes(_reader(tmp_path, monkeypatch, f"  - repository: {ROLLED}\n"), built_binary)


def test_each_push_rolls_the_history_forward_and_a_configured_interval_starts_it_again(
    pushes: Pushes,
) -> None:
    """Every update is the file it wrote, round-trips, and the newest gives the history."""
    for at in range(5):
        # Commit 3's job saved nothing; the next push measured it too.
        if at == 3:
            pushes.commit(at)
            continue
        update = pushes.push(at, every=3, filled=[3] if at == 4 else None)
        out = pushes.reader.host / "files" / f"b{at}"
        written = json.loads((out / "history-update.json").read_text())
        assert update.schema_version == 2
        assert _json(update) == written
        assert HistoryUpdate.model_validate(written) == update
        assert [run.head_sha for run in update.filled] == ([f"{3:040x}"] if at == 4 else [])
        rolled = update.rolled
        assert rolled is not None
        names = sorted(path.name for path in out.iterdir())
        if at == 2:
            assert names == ["budget-history.json", "budget-run.json", "history-update.json"]
            assert rolled.checkpoint is not None and rolled.checkpoint.in_ == "this_bundle"
            assert rolled.commits == []
        else:
            assert names == ["budget-run.json", "history-update.json"]
            first = 3 if at > 2 else 0
            assert [commit.sha for commit in rolled.commits] == [
                f"{sha:040x}" for sha in range(first, at + 1)
            ]
    assert rolled.checkpoint is not None and rolled.checkpoint.in_ == "entry"
    assert [commit.push is None for commit in rolled.commits] == [True, False]
    asked = pushes.reader.requests()
    listed = history_list(pushes.reader.path, since=SINCE, until=UNTIL, binary=pushes.binary)
    assert listed.units[0].runs == 5
    assert pushes.reader.requests() - asked == 2, "one listing and the entry no push yet read"


def test_an_update_an_earlier_release_saved_still_reads() -> None:
    """Of ``schema_version`` 1: the runs filled in, and nothing rolled forward."""
    document = {
        "schema_version": 1,
        "repository": ROLLED,
        "base_ref": "main",
        "head_sha": PULL_7,
        "filled": [json.loads(PULL_7_RUN.read_text())],
    }
    update = HistoryUpdate.model_validate(document)
    assert (update.schema_version, update.rolled) == (1, None)
    assert "rolled" not in update.model_dump(mode="json", exclude_unset=True)


def test_a_checkpoint_s_interval_is_20_by_default_and_never_above_the_40_folded(
    pushes: Pushes,
) -> None:
    """Both defaults, and the refusal of a limit below the interval, with status 2."""
    shown = config_show(pushes.reader.path, binary=pushes.binary).checkpoints
    assert shown is not None
    assert (shown.every.value, shown.fold_limit.value) == (20, 40)
    with pytest.raises(OnebudgetspecError, match="40 is below checkpoints.every, 41") as refused:
        pushes.push(0, every=41)
    assert refused.value.exit_code == 2


def test_a_file_that_is_no_saved_run_is_refused_before_anything_is_written(
    pushes: Pushes,
) -> None:
    """The binary's message, naming the file, with status 2."""
    pushes.commit(0)
    (pushes.reader.path / "not-a-run.json").write_text("{}")
    with pytest.raises(OnebudgetspecError, match=r"not-a-run\.json: it is not") as refused:
        history_roll(
            "not-a-run.json", "rolling", pushes.reader.path, unit=ROLLED, binary=pushes.binary
        )
    assert refused.value.exit_code == 2
    assert not (pushes.reader.path / "rolling").exists()


def test_each_question_with_refresh_looks_again_and_without_it_asks_nothing(
    fixture: Reader, built_binary: Path
) -> None:
    """With ``refresh=True`` a question asks the provider; without it, nothing.

    Each is asked once first, so the cache holds what it reads.
    """
    history_refresh(fixture.path, binary=built_binary)
    common = Common(cwd=fixture.path, binary=built_binary, set=None)
    calls: dict[str, Callable[[bool], object]] = {
        "history_list": lambda refresh: history_list(**common, refresh=refresh),
        "history_tree": lambda refresh: history_tree(**common, unit=WIDGETS, refresh=refresh),
        "history_budget": lambda refresh: history_budget(
            "build-seconds", **common, unit=WIDGETS, refresh=refresh
        ),
        "history_shifts": lambda refresh: history_shifts(**common, refresh=refresh),
        "history_change": lambda refresh: history_change(
            "pull/7", **common, unit=WIDGETS, head=PULL_7, refresh=refresh
        ),
        "history_export": lambda refresh: history_export(
            fixture.path / f"out-{refresh}", **common, refresh=refresh
        ),
    }
    for name, call in calls.items():
        call(False)
        asked = fixture.requests()
        call(False)
        assert fixture.requests() == asked, f"{name} asked over a filled cache"
        call(True)
        assert fixture.requests() > asked, f"{name} did not look again"


def test_a_change_s_states_narrow_its_rows_and_leave_its_totals(
    fixture: Reader, built_binary: Path
) -> None:
    """Each state keeps only its rows, as many as its total; the totals stay the change's."""
    whole = history_change("pull/7", fixture.path, unit=WIDGETS, head=PULL_7, binary=built_binary)
    totals = whole.totals.model_dump()
    assert totals["budgets"] == len(whole.rows) > 0
    for state in STATES:
        kept = history_change(
            "pull/7",
            fixture.path,
            unit=WIDGETS,
            head=PULL_7,
            states=[state],
            binary=built_binary,
        )
        assert {row.state for row in kept.rows} <= {state}
        assert len(kept.rows) == totals[state], state
        assert kept.totals == whole.totals, state


def test_a_provider_that_cannot_start_fails_settings_and_refresh_with_status_3(
    fixture: Reader, built_binary: Path
) -> None:
    """``config_show`` for an unheld repository and ``history_refresh`` raise with status 3.

    The message is the binary's, naming the provider.
    """
    missing: dict[str, JsonValue] = {"provider": [str(fixture.path / "missing")]}
    calls: dict[str, Callable[[], object]] = {
        "config_show": lambda: config_show(
            cwd=fixture.path, unit=WIDGETS, set=missing, binary=built_binary
        ),
        "history_refresh": lambda: history_refresh(fixture.path, set=missing, binary=built_binary),
        "history_roll": lambda: history_roll(
            PULL_7_RUN, "rolling", fixture.path, unit=WIDGETS, set=missing, binary=built_binary
        ),
    }
    for name, call in calls.items():
        with pytest.raises(OnebudgetspecError) as failed:
            call()
        assert failed.value.exit_code == 3, (name, failed.value)
        assert "missing" in str(failed.value), name


def test_an_export_change_with_a_blank_part_is_the_binary_s_refusal(
    fixture: Reader, built_binary: Path
) -> None:
    """A part left blank is refused with status 2 before anything is written."""
    for change in [(WIDGETS, " "), (" ", "pull/7"), (WIDGETS, "pull/7", "")]:
        out = fixture.path / "refused"
        with pytest.raises(OnebudgetspecError) as refused:
            history_export(out, fixture.path, changes=[change], binary=built_binary)
        assert refused.value.exit_code == 2, change
        assert "is not UNIT:REF or UNIT:REF:HEAD" in str(refused.value), change
        assert not out.exists(), change


@pytest.mark.parametrize(
    ("call", "error", "match"),
    # The wrong types are the point: a caller with no type checker can pass them.
    [
        (lambda: history_list(units="a/b"), TypeError, "units must be a sequence"),
        (lambda: history_list(labels="web"), TypeError, "labels must be a sequence"),
        (lambda: history_list(states="worse"), TypeError, "states must be a sequence"),  # ty: ignore[invalid-argument-type]
        (lambda: history_list(limit=True), TypeError, "limit must be an integer"),
        (lambda: history_list(limit="3"), TypeError, "limit must be an integer"),  # ty: ignore[invalid-argument-type]
        (lambda: history_list(path=3), TypeError, "path must be a string"),  # ty: ignore[invalid-argument-type]
        (lambda: history_list(refresh="yes"), TypeError, "refresh must be True or False"),  # ty: ignore[invalid-argument-type]
        (lambda: history_list(since=datetime(2026, 1, 1)), ValueError, "since must carry"),
        (lambda: history_list(until=20260101), TypeError, "until must be a datetime"),  # ty: ignore[invalid-argument-type]
        (lambda: history_tree(unit=None), TypeError, "unit must be a string"),  # ty: ignore[invalid-argument-type]
        (lambda: history_budget(3, unit="a/b"), TypeError, "id must be a string"),  # ty: ignore[invalid-argument-type]
        (lambda: history_change(None, unit="a/b"), TypeError, "reference must be a string"),  # ty: ignore[invalid-argument-type]
        (lambda: history_refresh(units="a/b"), TypeError, "units must be a sequence"),
        (lambda: history_roll("r", "o", unit="a/b", filled="f"), TypeError, "filled must be"),
        (lambda: history_export("out", changes="a/b:pull/1"), TypeError, "changes must be"),  # ty: ignore[invalid-argument-type]
        (lambda: history_export("out", changes=[("a/b",)]), TypeError, r"changes\[0\]"),  # ty: ignore[invalid-argument-type]
        (lambda: history_export("out", changes=[("a/b", 3)]), TypeError, r"changes\[0\]"),  # ty: ignore[invalid-argument-type]
        (lambda: history_export("out", changes=[("a/b", "r:x")]), ValueError, "':'"),
        (lambda: config_show(unit=["a/b"]), TypeError, "unit must be a string"),  # ty: ignore[invalid-argument-type]
    ],
)
def test_an_argument_the_binary_would_misread_is_refused_before_anything_runs(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    call: Callable[[], object],
    error: type[Exception],
    match: str,
) -> None:
    """A lone string for a sequence, a naive time or a part with ``:`` never reaches a binary."""
    monkeypatch.setenv("ONEBUDGETSPEC_BIN", str(tmp_path / "no-binary-runs"))
    with pytest.raises(error, match=match):
        call()


def test_a_python_report_is_read_back_from_a_folder_history_as_it_was_reported(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, built_binary: Path
) -> None:
    """``report``'s value, samples, time and link, recorded by ``check --record``, come back."""
    repository = "example.test/owner/quiet"
    sha = "a" * 40
    host = tmp_path / "host"
    host.mkdir()
    (host / "workspace.json").write_text(
        json.dumps({"repository": repository, "head_sha": sha, "head_ref": "main", "clean": True})
    )
    (host / "commits.json").write_text(
        json.dumps(
            [
                {
                    "author": "An Author",
                    "committed_at": "2026-03-04T00:00:00Z",
                    "parents": [],
                    "sha": sha,
                    "summary": "one",
                    "url": f"https://example.test/{repository}/commit/{sha}",
                }
            ]
        )
    )
    reader = _reader(
        tmp_path,
        monkeypatch,
        f"  - repository: {repository}\n    measurements: {{from: folder, path: runs}}\n",
    )
    samples = [14.0, 10.0, 12.0, 13.0, 11.0]
    link = {"url": "https://dashboards.example.test/p95", "label": "Dashboard"}
    (tmp_path / "measure.py").write_text(
        "from onebudgetspec_sdk import report\n"
        f"report(16, samples={samples!r}, measured_at='2026-03-04T05:06:07.250+00:00',\n"
        f"       link={link!r})\n"
    )
    (tmp_path / "budgets.yaml").write_text(
        "schema_version: 1\nbudgets:\n  - id: p95\n    measure: reported\n"
        f"    command: {json.dumps([sys.executable, 'measure.py'])}\n"
        "    unit: ms\n    direction: max\n    threshold: 15\n"
    )
    recorded = subprocess.run(
        [str(built_binary), "check", "--record"],
        cwd=reader.path,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        check=False,
    )
    assert recorded.returncode == 1, recorded.stderr
    assert len(list((tmp_path / "runs").rglob("*.json"))) == 1
    told = history_budget(
        "p95",
        reader.path,
        unit=repository,
        since="2026-03-01",
        until=datetime(2026, 3, 5, tzinfo=UTC),
        binary=built_binary,
    )
    (point,) = told.points
    assert point.value == 16
    assert point.samples == samples
    assert point.measured_at == datetime(2026, 3, 4, 5, 6, 7, 250000, tzinfo=UTC)
    assert point.link is not None
    assert (point.link.url, point.link.label) == (link["url"], link["label"])


def _past_its_checkpoint(reader: Reader, pushes: int) -> str:
    """Add ``pushes`` base pushes of widgets after its compact history; its newest commit."""
    widgets = reader.host / "widgets"
    commits = [
        HostCommit(**commit) for commit in json.loads((widgets / "commits.json").read_text())
    ]
    checkpoint = commits[0].sha
    results = widgets / "artifacts" / "budget-results.json"
    listed = [ListedEntry(**entry) for entry in json.loads(results.read_text())]
    for at in range(pushes):
        sha = f"{at + 1:040x}"
        commits.insert(
            0,
            HostCommit(
                sha=sha,
                summary=f"push {at}",
                author="A Person",
                committed_at=f"2026-01-03T2{at}:00:00Z",
                url=None,
                parents=[commits[0].sha],
            ),
        )
        listed.insert(
            0,
            ListedEntry(
                key=f"base-push-{at}",
                ref="main",
                head_sha=sha,
                created_at=f"2026-01-03T2{at}:30:00Z",
                expired=False,
            ),
        )
    (widgets / "commits.json").write_text(json.dumps([asdict(commit) for commit in commits]))
    results.write_text(json.dumps([asdict(entry) for entry in listed]))
    return checkpoint


def test_a_budget_of_a_history_past_its_fold_limit_raises_a_typed_unavailable_error(
    fixture: Reader, built_binary: Path
) -> None:
    """More base pushes after the checkpoint than are folded: typed, with the binary's facts."""
    checkpoint = _past_its_checkpoint(fixture, 3)
    folding = {"checkpoints.every": 1, "checkpoints.fold_limit": 2}
    with pytest.raises(HistoryUnavailableError) as refused:
        history_budget(
            "build-seconds", fixture.path, unit=WIDGETS, set=folding, binary=built_binary
        )
    assert refused.value.exit_code == 2
    assert isinstance(refused.value, OnebudgetspecError)
    past = refused.value.unavailable.past_fold_limit
    assert past is not None and refused.value.unavailable.listing_incomplete is None
    assert (past.after_checkpoint, past.fold_limit) == (3, 2)
    assert past.checkpoint is not None and past.checkpoint.sha == checkpoint
    assert "3 base commits follow" in str(refused.value)
    listed = history_list(fixture.path, units=[WIDGETS], set=folding, binary=built_binary)
    assert listed.rows == []
    shown = listed.units[0].past_fold_limit
    assert shown is not None and shown.model_dump() == past.model_dump()
    # A budget no history holds is still the plain refusal.
    with pytest.raises(OnebudgetspecError) as plain:
        history_budget("no-such-budget", fixture.path, unit=GADGETS, binary=built_binary)
    assert not isinstance(plain.value, HistoryUnavailableError)


def test_a_budget_of_a_history_whose_listing_stopped_short_raises_a_typed_unavailable_error(
    fixture: Reader, built_binary: Path
) -> None:
    """The host's listing of base pushes stops before every push after the checkpoint."""
    checkpoint = _past_its_checkpoint(fixture, 3)
    # The first results listing answers only the newest push, as incomplete.
    (fixture.host / "cuts.json").write_text(
        json.dumps([{"artifact": "budget-results", "count": 1}])
    )
    with pytest.raises(HistoryUnavailableError) as refused:
        history_budget("build-seconds", fixture.path, unit=WIDGETS, binary=built_binary)
    assert refused.value.exit_code == 2
    cut = refused.value.unavailable.listing_incomplete
    assert cut is not None and refused.value.unavailable.past_fold_limit is None
    assert cut.checkpoint is not None and cut.checkpoint.sha == checkpoint
    assert cut.checkpoint.committed_at.tzinfo is not None
    assert "incomplete" in str(refused.value)
    listed = history_list(fixture.path, units=[WIDGETS], binary=built_binary)
    assert listed.rows == []
    shown = listed.units[0].listing_incomplete
    assert shown is not None and shown.model_dump() == cut.model_dump()


def _refusing(directory: Path, document: JsonValue) -> Path:
    """A stand-in that prints ``document``, says it is unavailable and exits 2."""
    return stand_in(
        directory,
        "import sys\n"
        f"sys.stdout.write({json.dumps(document)!r})\n"
        "sys.stderr.write('onebudgetspec: unavailable\\n')\n"
        "sys.exit(2)\n",
    )


def test_a_status_2_document_out_of_its_schema_is_the_plain_refusal(tmp_path: Path) -> None:
    """A count past its width or written as a string makes no typed unavailable error."""
    past: dict[str, JsonValue] = {"after_checkpoint": 3, "fold_limit": 2, "checkpoint": None}
    unavailable: dict[str, JsonValue] = {
        "schema_version": 1,
        "unit": WIDGETS,
        "reason": "unavailable",
        "past_fold_limit": past,
    }
    for name, wrong in (("wide", 2**64), ("string", "3")):
        document = {**unavailable, "past_fold_limit": {**past, "after_checkpoint": wrong}}
        with pytest.raises(OnebudgetspecError) as refused:
            history_budget(
                "build-seconds", unit=WIDGETS, binary=_refusing(tmp_path / name, document)
            )
        assert not isinstance(refused.value, HistoryUnavailableError), name
        assert refused.value.exit_code == 2
        assert str(refused.value) == "onebudgetspec: unavailable"
    # The same document within its schema is typed.
    with pytest.raises(HistoryUnavailableError) as typed:
        history_budget(
            "build-seconds", unit=WIDGETS, binary=_refusing(tmp_path / "valid", unavailable)
        )
    assert typed.value.unavailable.past_fold_limit is not None
