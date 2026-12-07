"""Synthetic data for the spike: repository example/widgets, the same in every view."""

import random

REPOSITORY = "example/widgets"
RUN_URL = "https://github.com/example/widgets/actions/runs/{}"

SCORE_DETAIL = "\n".join(
    [
        "page /                 score 87  perf 79  a11y 96  best-practices 92  seo 81",
        "page /pricing          score 88  perf 82  a11y 95  best-practices 92  seo 83",
        "page /docs             score 90  perf 86  a11y 97  best-practices 92  seo 85",
        "page /docs/install     score 89  perf 85  a11y 96  best-practices 92  seo 83",
        "page /blog             score 86  perf 77  a11y 95  best-practices 92  seo 80",
        "page /blog/widgets-2   score 85  perf 74  a11y 95  best-practices 92  seo 79",
        "page /signup           score 88  perf 83  a11y 94  best-practices 92  seo 83",
        "page /login            score 89  perf 84  a11y 96  best-practices 92  seo 84",
        "page /account          score 87  perf 80  a11y 95  best-practices 92  seo 81",
        "page /status           score 86  perf 78  a11y 94  best-practices 92  seo 80",
        "slowest: /blog/widgets-2 largest-contentful-paint 2.9 s; /blog 2.6 s; / 2.4 s",
        "score is the median of 10 pages over 3 runs each; runs 3 of 3 complete",
    ]
)

# (id, unit, direction, threshold, base mean, base sd, sigma of the current move)
REPORT_ONLY = [
    ("example-lint-ms", "ms", "max", 30000, 18200, 600, 2.4),
    ("example-test-ms", "ms", "max", 240000, 152000, 4100, 1.8),
    ("example-bundle-bytes", "bytes", "max", 900000, 612000, 3200, 3.1),
    ("example-startup-ms", "ms", "max", 1500, 820, 35, 1.6),
    ("example-memory-mib", "mib", "max", 1024, 412, 9, 2.2),
    ("example-deps-count", "packages", "max", 600, 412, 2, 2.5),
    ("example-retries", "count", "max", 3, None, None, None),
    ("example-warnings", "warnings", "max", 50, 12, 1.5, 2.7),
    ("example-docs-ms", "ms", "max", 90000, 41000, 1900, 1.4),
    ("example-install-ms", "ms", "max", 120000, 61000, 2600, 1.9),
    ("example-image-bytes", "bytes", "max", 250000000, 182000000, 900000, 2.0),
    ("example-cold-start-ms", "ms", "max", 3000, 1720, 80, 1.3),
    ("example-api-p95-ms", "ms", "max", 400, 212, 11, 2.6),
    ("example-queue-depth", "jobs", "max", 40, 9.4, 1.1, 1.7),
    ("example-log-lines", "lines", "max", 20000, 8800, 310, 1.5),
    ("example-fixtures-bytes", "bytes", "max", 5000000, 2410000, 12000, 3.4),
    ("example-typecheck-ms", "ms", "max", 60000, 28400, 900, 2.1),
    ("example-format-ms", "ms", "max", 10000, 3100, 140, 1.6),
    ("example-migrations-ms", "ms", "max", 20000, 6900, 310, 2.3),
    ("example-wasm-bytes", "bytes", "max", 3000000, 1480000, 6100, 1.2),
]

CACHE_MISSING = "its command reads .cache/stats.json, which is not available on this run"
AUDIT_FAILURE = "example-audit-tool is not installed"


def _series(mean, sd, n, seed):
    rng = random.Random(seed)
    raw = [rng.gauss(0, 1) for _ in range(n)]
    m = sum(raw) / n
    s = (sum((x - m) ** 2 for x in raw) / (n - 1)) ** 0.5
    return [mean + sd * (x - m) / s for x in raw]


def _clean(value, unit):
    return float(round(value, 1) if unit == "jobs" else round(value))


def budgets():
    """Every budget in file order; `example-build-ms` before `example-score`."""
    rows = [
        dict(id="example-build-ms", unit="ms", direction="max", threshold=2000, labels=[]),
        dict(id="example-score", unit="score", direction="min", threshold=88, labels=[]),
        dict(id="example-cache-bytes", unit="bytes", direction="max", threshold=524288000, labels=[]),
    ]
    for bid, unit, direction, threshold, *_ in REPORT_ONLY:
        rows.append(dict(id=bid, unit=unit, direction=direction, threshold=threshold, labels=["report-only"]))
    rows.append(dict(id="example-audit", unit="findings", direction="max", threshold=5, labels=["report-only"]))
    return rows


def current_values():
    """What each budget's command reports on the pull request's run."""
    values = {
        "example-build-ms": dict(
            value=1240.0,
            detail="compile 910 ms; link 330 ms",
            noise=["build: compiling 214 modules", "build: done in 1240 ms"],
        ),
        "example-score": dict(
            value=87.0,
            detail=SCORE_DETAIL,
            noise=["score: auditing 10 pages, 3 runs each"] + SCORE_DETAIL.split("\n"),
        ),
        "example-cache-bytes": dict(value=312456192.0, noise=["cache: reading .cache/stats.json"]),
        "example-retries": dict(value=1.0, noise=["retries: 1 job retried (test-windows, attempt 2)"]),
    }
    for i, (bid, unit, _d, _t, mean, sd, k) in enumerate(REPORT_ONLY):
        if bid in values:
            continue
        values[bid] = dict(value=_clean(mean + k * sd, unit), noise=[f"{bid.removeprefix('example-')}: measuring"])
    values["example-audit"] = dict(value=0.0)
    return values


def baseline_values(run_index):
    """One base run's values; a budget whose value is None was not available that run."""
    out = {}
    build = _series(1251, 28, 20, 1)
    out["example-build-ms"] = float(round(build[run_index]))
    out["example-score"] = 89.0 if run_index == 6 else 88.0
    cache = _series(311800000, 2100000, 20, 2)
    out["example-cache-bytes"] = None if run_index in (4, 13) else float(round(cache[run_index]))
    for i, (bid, unit, _d, _t, mean, sd, _k) in enumerate(REPORT_ONLY):
        if bid == "example-retries":
            out[bid] = 1.0 if run_index == 11 else 0.0
        else:
            out[bid] = _clean(_series(mean, sd, 20, 10 + i)[run_index], unit)
    out["example-audit"] = 0.0
    return out
