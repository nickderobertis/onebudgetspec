"""Which projects may depend on which, enforced over the Nx graph.

Every project carries one ``type:`` tag, and each type may depend only on the types listed
for it below, so an edge drawn back toward a contract or into a shipped package from a
test tier fails here. Rust crates must also declare, as Nx dependencies, every workspace
crate their Cargo manifest depends on, or affected selection would miss them; the one
exception, ``WITHOUT_EDGE``, must name sources of that crate as its inputs instead, which
Nx selects it by. Nx runs a target's command through cmd.exe on Windows, which expands no
glob, so a command with one runs it under ``bash -c``.
"""

import json
import tomllib
from dataclasses import dataclass
from pathlib import Path
from typing import Literal, NewType

from repo_checks.paths import ROOT

#: An Nx project's name, as project.json declares it and other projects depend on it.
ProjectName = NewType("ProjectName", str)
ProjectType = Literal[
    "contract", "sdk", "distribution", "binary", "e2e", "integration", "tooling", "workspace"
]
_EVERYTHING_BELOW_TOOLING: set[ProjectType] = {
    "binary",
    "contract",
    "distribution",
    "sdk",
    "e2e",
    "integration",
    "tooling",
}
#: For each project type, the types it may depend on.
ALLOWED: dict[ProjectType, set[ProjectType]] = {
    "contract": set(),
    # An SDK's models are generated from the binary's schema and its tests run the
    # conformance cases against the binary, so a change to either must select it.
    "sdk": {"binary", "contract"},
    "distribution": set(),
    "binary": {"contract"},
    "e2e": {"binary", "contract", "distribution", "sdk"},
    "integration": {"binary", "tooling"},
    "tooling": _EVERYTHING_BELOW_TOOLING,
    "workspace": _EVERYTHING_BELOW_TOOLING,
}


#: Cargo dependencies a crate holds without the Nx edge, each with why. The full-size compact
#: history case builds against the SDK, but an edge would run it for every change there; its
#: targets name as inputs the SDK sources the compact history is built from, so Nx selects it
#: for a change to one of those and for no other.
_SCALE_REASON = "selected by the compact history's own sources, named as its inputs"
WITHOUT_EDGE: dict[ProjectName, dict[ProjectName, str]] = {
    ProjectName("onebudgetspec-history-scale"): {ProjectName("onebudgetspec-core"): _SCALE_REASON},
    ProjectName("onebudgetspec-history-query"): {
        ProjectName(
            "onebudgetspec-e2e"
        ): "selected by the history query's own sources, named as its inputs"
    },
}


class InvalidProject(ValueError):
    """A project.json without the shape this check reads."""


@dataclass(frozen=True)
class Project:
    """What this check reads from one project.json."""

    name: ProjectName
    root: Path
    tags: tuple[str, ...]
    dependencies: tuple[ProjectName, ...]
    commands: tuple[str, ...] = ()
    #: Every input pattern its named inputs and targets state.
    inputs: tuple[str, ...] = ()

    @classmethod
    def read(cls, path: Path) -> "Project":
        """Parse ``path``, refusing a document without a name or with ill-typed lists."""
        document = json.loads(path.read_text())
        match document:
            case {"name": str(name), **rest}:
                tags = rest.get("tags", [])
                dependencies = rest.get("implicitDependencies", [])
            case _:
                raise InvalidProject(f"{path}: has no string `name`")
        for field, values in (("tags", tags), ("implicitDependencies", dependencies)):
            if not isinstance(values, list) or not all(isinstance(v, str) for v in values):
                raise InvalidProject(f"{path}: `{field}` is not a list of strings")
        return cls(
            ProjectName(name),
            path.parent,
            tuple(tags),
            tuple(ProjectName(dependency) for dependency in dependencies),
            _commands(path, rest.get("targets", {})),
            _inputs(rest.get("namedInputs", {}), rest.get("targets", {})),
        )

    def kinds(self) -> list[str]:
        """The values of this project's ``type:`` tags."""
        return [tag.removeprefix("type:") for tag in self.tags if tag.startswith("type:")]


def _commands(path: Path, targets: object) -> tuple[str, ...]:
    """Every ``nx:run-commands`` command line of ``targets``, refusing any other shape."""
    if not isinstance(targets, dict):
        raise InvalidProject(f"{path}: `targets` is not an object")
    found: list[str] = []
    for name, target in targets.items():
        match target:
            case {"options": {"command": str(command)}}:
                entries: list[object] = [command]
            case {"options": {"commands": list(entries)}}:
                pass
            case {"options": {"command": _}} | {"options": {"commands": _}}:
                raise InvalidProject(f"{path}: target {name}'s command(s) are malformed")
            case {"options": dict()}:
                entries = []
            case {"options": _}:
                raise InvalidProject(f"{path}: target {name}'s `options` is not an object")
            case dict():
                entries = []
            case _:
                raise InvalidProject(f"{path}: target {name} is not an object")
        for entry in entries:
            match entry:
                case str(command) | {"command": str(command)}:
                    found.append(command)
                case _:
                    raise InvalidProject(
                        f"{path}: target {name} has a command that is not a string"
                    )
    return tuple(found)


def _inputs(named: object, targets: object) -> tuple[str, ...]:
    """Every string input pattern of ``named`` inputs and of each target of ``targets``."""
    lists: list[object] = []
    if isinstance(named, dict):
        lists.extend(named.values())
    if isinstance(targets, dict):
        lists.extend(
            target.get("inputs") for target in targets.values() if isinstance(target, dict)
        )
    return tuple(
        pattern
        for entries in lists
        if isinstance(entries, list)
        for pattern in entries
        if isinstance(pattern, str)
    )


def projects(root: Path = ROOT) -> dict[ProjectName, Project]:
    """Every project under ``root``, by name.

    Raises:
        InvalidProject: a project.json is malformed, or two share a name.
    """
    found: dict[ProjectName, Project] = {}
    for path in sorted(root.glob("**/project.json")):
        if {"node_modules", "target"} & set(path.parts):
            continue
        project = Project.read(path)
        if project.name in found:
            raise InvalidProject(f"{path}: repeats the project name {project.name}")
        found[project.name] = project
    return found


_BY_TAG: dict[str, ProjectType] = {kind: kind for kind in ALLOWED}


def _kind(project: Project) -> ProjectType | None:
    match project.kinds():
        case [kind]:
            return _BY_TAG.get(kind)
        case _:
            return None


def problems(root: Path = ROOT) -> list[str]:
    """Every project without one known type, and every edge its type does not allow."""
    found = projects(root)
    issues: list[str] = []
    kinds: dict[ProjectName, ProjectType] = {}
    for name, project in found.items():
        kind = _kind(project)
        if kind is None:
            issues.append(
                f"{name}: needs exactly one type tag of {sorted(ALLOWED)}, has {project.kinds()}"
            )
        else:
            kinds[name] = kind
    for name, project in found.items():
        for dependency in project.dependencies:
            if dependency not in found:
                issues.append(f"{name}: depends on {dependency}, which is not a project")
            elif (
                name in kinds
                and dependency in kinds
                and kinds[dependency] not in ALLOWED[kinds[name]]
            ):
                issues.append(
                    f"{name} ({kinds[name]}) may not depend on {dependency} ({kinds[dependency]})"
                )
        issues.extend(
            f"{name}: `{command}` has a glob cmd.exe will not expand; run it under `bash -c`"
            for command in project.commands
            if any(c in command for c in "*?[") and not command.startswith("bash -c ")
        )
        manifest = project.root / "Cargo.toml"
        if manifest.is_file():
            cargo = tomllib.loads(manifest.read_text())
            crates = {
                ProjectName(dependency)
                for table in ("dependencies", "dev-dependencies", "build-dependencies")
                for dependency in cargo.get(table, {})
                # A crate's dev-dependency on itself turns on its own feature for its
                # integration tests; it is not an edge between projects.
                if dependency in found and dependency != name
            }
            exempt = WITHOUT_EDGE.get(name, {})
            missing = sorted(crates - set(project.dependencies) - set(exempt))
            if missing:
                issues.append(f"{name}: Cargo depends on {missing}, which its project.json omits")
            for dependency in sorted(crates & set(exempt) - set(project.dependencies)):
                held = found[dependency].root.relative_to(root).as_posix()
                sources = f"{{workspaceRoot}}/{held}/"
                if not any(pattern.startswith(sources) for pattern in project.inputs):
                    issues.append(
                        f"{name}: Cargo depends on {dependency} without an edge, so its inputs "
                        f"must name that crate's sources ({sources}...), and none does"
                    )
    return issues
