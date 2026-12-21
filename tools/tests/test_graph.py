"""The project graph's edges follow the allowed directions, and Cargo's edges are in it."""

import json
import os
import subprocess
import tomllib
from pathlib import Path

import pytest
from conftest import copy_tree

from repo_checks import graph
from repo_checks.paths import ROOT


def test_the_graph_holds_to_its_boundaries() -> None:
    assert graph.problems() == []
    assert {"onebudgetspec-core", "onebudgetspec", "npm-cli", "repo-checks"} <= set(
        graph.projects()
    )


def _edit(root: Path, project: str, change: dict) -> None:
    path = root / project / "project.json"
    document = json.loads(path.read_text())
    document.update(change)
    path.write_text(json.dumps(document))


def test_an_edge_back_into_the_contract_is_refused(tmp_path: Path) -> None:
    root = copy_tree(
        tmp_path, "crates", "sdks/python/project.json", "npm", "conformance/project.json"
    )
    _edit(root, "crates/onebudgetspec-core", {"implicitDependencies": ["onebudgetspec"]})
    assert (
        "onebudgetspec-core (contract) may not depend on onebudgetspec (binary)"
        in graph.problems(root)
    )


def test_an_untyped_project_an_unknown_edge_and_a_missing_cargo_edge_are_refused(
    tmp_path: Path,
) -> None:
    root = copy_tree(
        tmp_path, "crates", "sdks/python/project.json", "npm", "conformance/project.json"
    )
    _edit(root, "sdks/python", {"tags": ["lang:python"], "implicitDependencies": ["nowhere"]})
    _edit(root, "crates/onebudgetspec", {"implicitDependencies": []})
    found = graph.problems(root)
    assert any(problem.startswith("sdk-python: needs exactly one type tag") for problem in found), (
        found
    )
    assert "sdk-python: depends on nowhere, which is not a project" in found
    assert (
        "onebudgetspec: Cargo depends on ['onebudgetspec-core'], which its project.json omits"
        in found
    )


def test_a_crate_depending_on_itself_is_no_missing_edge(tmp_path: Path) -> None:
    root = copy_tree(
        tmp_path, "crates", "sdks/python/project.json", "npm", "conformance/project.json"
    )
    manifest = tomllib.loads((root / "crates/onebudgetspec-core/Cargo.toml").read_text())
    assert manifest["dev-dependencies"]["onebudgetspec-core"]["path"] == "."
    assert not any(problem.startswith("onebudgetspec-core:") for problem in graph.problems(root))
    _edit(root, "crates/onebudgetspec", {"implicitDependencies": []})
    assert (
        "onebudgetspec: Cargo depends on ['onebudgetspec-core'], which its project.json omits"
        in graph.problems(root)
    )


def test_a_command_with_a_glob_outside_bash_is_refused(tmp_path: Path) -> None:
    root = copy_tree(tmp_path, "scripts/project.json", "npm/cli/project.json")
    _edit(
        root,
        "scripts",
        {"targets": {"lint": {"options": {"command": "shellcheck scripts/*.sh"}}}},
    )
    _edit(
        root,
        "npm/cli",
        {"targets": {"lint": {"options": {"commands": [{"command": 'bash -c "ls *.ts"'}]}}}},
    )
    found = graph.problems(root)
    assert (
        "scripts: `shellcheck scripts/*.sh` has a glob cmd.exe will not expand; "
        "run it under `bash -c`" in found
    )
    assert not any(problem.startswith("npm-cli:") and "glob" in problem for problem in found)


def test_a_malformed_or_repeated_project_is_refused(tmp_path: Path) -> None:
    (tmp_path / "a").mkdir()
    (tmp_path / "a/project.json").write_text(json.dumps({"name": "x", "tags": "type:sdk"}))
    with pytest.raises(graph.InvalidProject, match="`tags` is not a list of strings"):
        graph.projects(tmp_path)
    (tmp_path / "a/project.json").write_text(json.dumps({"tags": []}))
    with pytest.raises(graph.InvalidProject, match="no string `name`"):
        graph.projects(tmp_path)
    for targets, refusal in (
        ([], "`targets` is not an object"),
        ({"lint": None}, "target lint is not an object"),
        ({"lint": {"options": "x"}}, "target lint's `options` is not an object"),
        ({"lint": {"options": {"commands": "ls *"}}}, "target lint's command\\(s\\) are malformed"),
        ({"lint": {"options": {"command": 1}}}, "target lint's command\\(s\\) are malformed"),
        ({"lint": {"options": {"commands": [{"command": 1}]}}}, "a command that is not a string"),
    ):
        (tmp_path / "a/project.json").write_text(json.dumps({"name": "x", "targets": targets}))
        with pytest.raises(graph.InvalidProject, match=refusal):
            graph.projects(tmp_path)
    (tmp_path / "a/project.json").write_text(json.dumps({"name": "x", "tags": ["type:sdk"]}))
    (tmp_path / "b").mkdir()
    (tmp_path / "b/project.json").write_text(json.dumps({"name": "x", "tags": ["type:sdk"]}))
    with pytest.raises(graph.InvalidProject, match="repeats the project name x"):
        graph.projects(tmp_path)


def test_an_sdk_may_depend_on_the_binary_and_the_contract_and_nothing_further(
    tmp_path: Path,
) -> None:
    assert graph.ALLOWED["sdk"] == {"binary", "contract"}
    sdks = {"sdk-python", "sdk-typescript"}
    for name in sdks:
        assert set(graph.projects()[graph.ProjectName(name)].dependencies) == {
            "onebudgetspec",
            "conformance",
        }
    root = copy_tree(
        tmp_path,
        "crates",
        "sdks/python/project.json",
        "sdks/typescript/project.json",
        "npm",
        "conformance/project.json",
    )
    assert graph.problems(root) == []
    _edit(root, "sdks/python", {"implicitDependencies": ["onebudgetspec", "npm-cli"]})
    assert graph.problems(root) == ["sdk-python (sdk) may not depend on npm-cli (distribution)"]
    _edit(root, "sdks/python", {"implicitDependencies": ["onebudgetspec-e2e"]})
    assert graph.problems(root) == ["sdk-python (sdk) may not depend on onebudgetspec-e2e (e2e)"]


@pytest.mark.parametrize(
    "changed",
    ["crates/onebudgetspec-core/src/report.rs", "conformance/cases/selection/case.json"],
)
def test_a_contract_or_case_change_selects_both_sdks(changed: str, tmp_path: Path) -> None:
    affected = subprocess.run(
        [
            "node",
            str(ROOT / "node_modules/nx/dist/bin/nx.js"),
            "show",
            "projects",
            "--affected",
            f"--files={changed}",
            "--json",
        ],
        cwd=ROOT,
        # This query runs inside Nx's test target; keep its graph database separate
        # from the parent runner's, including on Windows where open files lock.
        env={
            **os.environ,
            "NX_DAEMON": "false",
            "NX_WORKSPACE_DATA_DIRECTORY": str(tmp_path / "workspace-data"),
        },
        capture_output=True,
        text=True,
        check=False,
    )
    assert affected.returncode == 0, (affected.stdout, affected.stderr)
    assert {"sdk-python", "sdk-typescript"} <= set(json.loads(affected.stdout)), affected.stdout


def test_the_full_size_history_crate_skips_its_edge_only_while_it_names_the_sources(
    tmp_path: Path,
) -> None:
    root = copy_tree(
        tmp_path,
        "crates",
        "sdks/python/project.json",
        "sdks/typescript/project.json",
        "npm",
        "conformance/project.json",
    )
    assert graph.problems(root) == []
    scale = "crates/onebudgetspec-history-scale"
    project = json.loads((root / scale / "project.json").read_text())
    project["namedInputs"]["sources"] = ["{projectRoot}/**/*", "rust"]
    (root / scale / "project.json").write_text(json.dumps(project))
    assert graph.problems(root) == [
        "onebudgetspec-history-scale: Cargo depends on onebudgetspec-core without an edge, so "
        "its inputs must name that crate's sources ({workspaceRoot}/crates/onebudgetspec-core/...),"
        " and none does"
    ]


def _affected(changed: str, tmp_path: Path) -> set[graph.ProjectName]:
    """The projects Nx selects for a change to ``changed``."""
    affected = subprocess.run(
        [
            "node",
            str(ROOT / "node_modules/nx/dist/bin/nx.js"),
            "show",
            "projects",
            "--affected",
            f"--files={changed}",
            "--json",
        ],
        cwd=ROOT,
        # This query runs inside Nx's test target; keep its graph database separate
        # from the parent runner's, including on Windows where open files lock.
        env={
            **os.environ,
            "NX_DAEMON": "false",
            "NX_WORKSPACE_DATA_DIRECTORY": str(tmp_path / "workspace-data"),
        },
        capture_output=True,
        text=True,
        check=False,
    )
    assert affected.returncode == 0, (affected.stdout, affected.stderr)
    return {graph.ProjectName(name) for name in json.loads(affected.stdout)}


CORE = "crates/onebudgetspec-core"


@pytest.mark.parametrize(
    "changed",
    [
        f"{CORE}/src/history/pack.rs",
        f"{CORE}/src/history/pack/wire.rs",
        f"{CORE}/src/history/carried.rs",
        f"{CORE}/src/history/steps.rs",
        f"{CORE}/src/history/regressions.rs",
        f"{CORE}/src/history.rs",
        f"{CORE}/src/measured.rs",
        f"{CORE}/src/measured/wire.rs",
        f"{CORE}/src/comparison.rs",
        f"{CORE}/src/report.rs",
        f"{CORE}/src/model.rs",
        f"{CORE}/src/testing.rs",
        "crates/onebudgetspec-history-scale/tests/full_size.rs",
    ],
)
def test_a_change_to_the_compact_history_or_its_sources_selects_the_full_size_case(
    changed: str, tmp_path: Path
) -> None:
    assert "onebudgetspec-history-scale" in _affected(changed, tmp_path)


@pytest.mark.parametrize(
    "changed",
    [
        f"{CORE}/src/config.rs",
        f"{CORE}/src/history/rows.rs",
        f"{CORE}/src/text.rs",
        f"{CORE}/src/load.rs",
        f"{CORE}/tests/pack.rs",
    ],
)
def test_no_other_change_to_the_sdk_selects_the_full_size_case(
    changed: str, tmp_path: Path
) -> None:
    selected = _affected(changed, tmp_path)
    assert "onebudgetspec-core" in selected
    assert "onebudgetspec-history-scale" not in selected


@pytest.mark.parametrize(
    "changed",
    [
        f"{CORE}/src/history/query.rs",
        f"{CORE}/src/history/derived.rs",
        f"{CORE}/src/config.rs",
        "crates/onebudgetspec/src/cli.rs",
        "crates/onebudgetspec-e2e/src/history.rs",
        "crates/onebudgetspec-e2e/src/bin/onebudgetspec-e2e-scale.rs",
        "crates/onebudgetspec-history-query/tests/history_query.rs",
    ],
)
def test_a_change_to_the_history_query_or_its_sources_selects_the_query_at_scale(
    changed: str, tmp_path: Path
) -> None:
    assert "onebudgetspec-history-query" in _affected(changed, tmp_path)


@pytest.mark.parametrize(
    "changed",
    [
        f"{CORE}/src/load.rs",
        f"{CORE}/src/text.rs",
        "crates/onebudgetspec-e2e/tests/journeys/history.rs",
        "crates/onebudgetspec-e2e/tests/journeys/output_streams.rs",
    ],
)
def test_no_other_change_selects_the_query_at_scale(changed: str, tmp_path: Path) -> None:
    selected = _affected(changed, tmp_path)
    assert "onebudgetspec-history-query" not in selected
