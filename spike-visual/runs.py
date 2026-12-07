"""Run the released v0.2.2 binary over the synthetic data: the before views' source."""

import json
import os
import re
import shutil
import subprocess
from pathlib import Path

import data

HERE = Path(__file__).resolve().parent
BIN = os.environ.get("ONEBUDGETSPEC_BIN", "onebudgetspec")

# Fixed synthetic host readings: never show a reading taken on the capturing machine.
HOST = dict(load1=0.5, cpus=4, mem_available_mib=8000)
HOST_TEXT = re.compile(r"host: load=\S+ mem_available=\S+")


def synthetic_host_text(text):
    """The v0.2.2 text line's host readings, replaced by the fixed synthetic ones."""
    return HOST_TEXT.sub(
        f"host: load={HOST['load1']}/{HOST['cpus']} mem_available={HOST['mem_available_mib']}MiB", text
    )


def synthetic_host_json(check):
    for r in check["results"]:
        r["host"].update(HOST)
    return check


def write_workspace(ws: Path):
    ws.mkdir(parents=True, exist_ok=True)
    shutil.copy(HERE / "measure.mjs", ws / "measure.mjs")
    (ws / "current.json").write_text(json.dumps(data.current_values()))
    lines = ["schema_version: 1", "budgets:"]
    for b in data.budgets():
        lines += [
            f"  - id: {b['id']}",
            f"    labels: {json.dumps(b['labels'])}",
            "    measure: reported",
            '    command: ["node", "measure.mjs"]',
            f"    unit: {b['unit']}",
            f"    direction: {b['direction']}",
            f"    threshold: {b['threshold']}",
        ]
    (ws / "budgets.yaml").write_text("\n".join(lines) + "\n")


def run_check(ws: Path):
    """`check` as a terminal shows it (stderr and stdout interleaved), and its saved JSON."""
    proc = subprocess.run(
        [BIN, "check", "--save-results", "check.json"],
        cwd=ws,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    stderr_only = subprocess.run(
        [BIN, "check"], cwd=ws, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True
    ).stderr
    check = synthetic_host_json(json.loads((ws / "check.json").read_text()))
    return synthetic_host_text(proc.stdout), proc.returncode, check, synthetic_host_text(stderr_only)


def catalog():
    return [
        dict(
            id=b["id"],
            file="budgets.yaml",
            description=None,
            labels=b["labels"],
            measure="reported",
            command=["node", "measure.mjs"],
            unit=b["unit"],
            direction=b["direction"],
            threshold=float(b["threshold"]),
            timeout_seconds=None,
        )
        for b in data.budgets()
    ]


def _result(b, value, when):
    threshold = float(b["threshold"])
    if b["direction"] == "max":
        headroom = threshold - value
    else:
        headroom = value - threshold
    return dict(
        id=b["id"],
        file="budgets.yaml",
        labels=b["labels"],
        unit=b["unit"],
        direction=b["direction"],
        threshold=threshold,
        verdict="within" if headroom >= 0 else "over",
        actual=value,
        headroom=headroom,
        headroom_percent=headroom / threshold * 100 if threshold else None,
        detail=None,
        error=None,
        started_at=when,
        ended_at=when,
        host=dict(HOST, conditions={}),
    )


def comparison_input(check_json):
    base = []
    for i in range(20):
        values = data.baseline_values(i)
        when = f"2026-12-{(i % 6) + 1:02d}T1{i % 10}:00:00Z"
        results, unavailable = [], []
        for b in data.budgets():
            v = values[b["id"]]
            if v is None:
                unavailable.append(dict(file="budgets.yaml", id=b["id"], reason=data.CACHE_MISSING))
            else:
                results.append(_result(b, v, when))
        base.append(
            dict(
                schema_version=1,
                repository=data.REPOSITORY,
                head_sha=f"{i:02d}" + "a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8a9",
                base_ref="main",
                run_id=str(1000000 + i),
                run_url=data.RUN_URL.format(1000000 + i),
                attempt=1,
                completed_at=when,
                catalog=catalog(),
                results=dict(schema_version=1, results=results),
                unavailable=unavailable,
                enforcement_exclude_labels=["report-only"],
            )
        )
    current = dict(
        schema_version=1,
        repository=data.REPOSITORY,
        head_sha="9f8e7d6c5b4a39281706f5e4d3c2b1a098765432",
        base_ref="main",
        run_id="1000020",
        run_url=data.RUN_URL.format(1000020),
        attempt=1,
        completed_at="2026-12-07T15:00:00Z",
        catalog=catalog(),
        results=check_json,
        unavailable=[],
        enforcement_exclude_labels=["report-only"],
    )
    return dict(schema_version=1, current=current, baseline=base)


def run_report(input_path: Path, *args):
    proc = subprocess.run(
        [BIN, "report", "--input", str(input_path), *args], stdout=subprocess.PIPE, text=True
    )
    return proc.stdout, proc.returncode
