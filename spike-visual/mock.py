"""Throwaway mock of the proposed views, rendered from the v0.2.2 binary's own JSON.

`check.json` is `check --save-results`; `report.json` is `report --json` over the saved
comparison. Every figure the after-views show is read from those, never typed by hand.
"""

import re

import data

DETAIL_LINES = 6  # a failing result's detail is cut to this many lines...
DETAIL_CHARS = 100  # ...of at most this many characters each
TAIL_LINES = 8  # the bounded tail of a failing budget's command output


def figure(x):
    """The Markdown report's `figure` rule, with a whole value printed whole."""
    a = abs(x)
    if a >= 100:
        return f"{x:,.0f}"
    if float(x).is_integer():
        return f"{x:.0f}"
    if a >= 10:
        return f"{x:.1f}"
    return f"{x:.2f}"


def limit(row):
    return f"{row['direction']} {figure(row['threshold'])} {row['unit']}"


def distance(row, value):
    gap = abs(value - row["threshold"])
    if row["verdict"] == "over":
        word = "short" if row["direction"] == "min" else "over"
    else:
        word = "to spare"
    return f"{figure(gap)} {word}"


def value_limit(row, value):
    return f"{figure(value)} {row['unit']}, {limit(row)}, {distance(row, value)}"


def split_error(error):
    """`<exit status>; its stderr: <tail>` -> (exit status, tail)."""
    head, _, tail = error.partition("; its stderr: ")
    return head, tail


def short_error(error):
    head, tail = split_error(error)
    last = tail.split(" | ")[-1] if tail else ""
    text = f"{head}: {last}" if last else head
    return text if len(text) <= 110 else text[:109] + "…"


# ----------------------------------------------------------------- 1. check text


def host_line(h):
    load = f"{h['load1']:.2f}" if h.get("load1") is not None else "unknown"
    mem = f"{h['mem_available_mib']:,} MiB" if h.get("mem_available_mib") is not None else "unknown"
    extra = "".join(f" · {k} {v}" for k, v in sorted(h.get("conditions", {}).items()))
    return f"host: load {load} of {h['cpus']} CPUs · memory available {mem}{extra}"


def check_text(check):
    results = check["results"]
    over = [r for r in results if r["verdict"] == "over"]
    error = [r for r in results if r["verdict"] == "error"]
    within = [r for r in results if r["verdict"] == "within"]
    width = max(len(r["id"]) for r in results)
    out = []
    if over or error:
        out.append(f"Budget check FAILED: {len(over)} over, {len(error)} error, {len(within)} within")
    else:
        out.append(f"Budget check passed: all {len(within)} within")
    for r in over:
        out.append(f"  over   {r['id']:<{width}}  {value_limit(r, r['actual'])}")
    for r in error:
        out.append(f"  error  {r['id']:<{width}}  measurement failed: {short_error(r['error'])}")
    out.append("")
    out.append("Results, in file order:")
    for r in results:
        pad = " " * 9
        if r["verdict"] == "error":
            head, tail = split_error(r["error"])
            out.append(f"  error  {r['id']:<{width}}  measurement failed: {head}")
        else:
            out.append(f"  {r['verdict']:<6} {r['id']:<{width}}  {value_limit(r, r['actual'])}")
        out.append(f"{pad}{host_line(r['host'])}")
        if r["verdict"] == "error" and tail:
            for line in tail.split(" | "):
                cut = line if len(line) <= DETAIL_CHARS else line[: DETAIL_CHARS - 1] + "…"
                out.append(f"{pad}stderr: {cut}")
        if r["verdict"] != "within" and r.get("detail"):
            lines = r["detail"].split("\n")
            shown = lines[:DETAIL_LINES]
            for line in shown:
                cut = line if len(line) <= DETAIL_CHARS else line[: DETAIL_CHARS - 1] + "…"
                out.append(f"{pad}  {cut}")
            left = lines[DETAIL_LINES:]
            if left:
                chars = sum(len(x) + 1 for x in left)
                out.append(
                    f"{pad}  … {len(left)} more lines ({chars:,} characters) not shown; "
                    "--json and --save-results hold all of it"
                )
    return "\n".join(out) + "\n"


def progress_lines(check):
    total = len(check["results"])
    out = []
    for i, r in enumerate(check["results"], 1):
        out.append(f"measuring {r['id']} ({i}/{total})")
    return out


def command_output(budget_id):
    if budget_id == "example-audit":
        return [
            "example-audit: running example-audit-tool --json",
            "example-audit: example-audit-tool is not installed (ENOENT); install it with npm install -g example-audit-tool",
        ]
    return data.current_values()[budget_id].get("noise", [])


def tails(check):
    out = []
    # an error already carries its stderr tail in its result; an over result gets one here
    failing = [r for r in check["results"] if r["verdict"] == "over"]
    for r in failing:
        lines = command_output(r["id"])
        if not lines:
            continue
        shown = lines[-TAIL_LINES:]
        cut = len(lines) - len(shown)
        note = f"last {len(shown)} of {len(lines)} lines" if cut else f"{len(lines)} lines"
        out.append(f"── {r['id']}: its command's output ({note}) ──")
        out += [f"  {x}" for x in shown]
    return out


def check_terminal(check):
    """What a terminal shows: progress on stderr, the report on stdout, then the tails."""
    return (
        "$ onebudgetspec check\n"
        + "\n".join(progress_lines(check))
        + "\n\n"
        + check_text(check)
        + "\n"
        + "\n".join(tails(check))
        + "\n"
    )


# -------------------------------------------------------- 2 and 4. saved comparison


def split_rows(report):
    excluded = set(report["current"]["enforcement_exclude_labels"])
    labels = {c["id"]: c["labels"] for c in report["current"]["catalog"]}
    enforced = lambda r: not excluded.intersection(labels[r["id"]])  # noqa: E731
    fails = [r for r in report["rows"] if enforced(r) and r["verdict"] in ("over", "error")]
    report_only = [r for r in report["rows"] if not enforced(r) and r["verdict"] in ("over", "error")]
    taken = {r["id"] for r in fails + report_only}
    flags = [r for r in report["rows"] if r["id"] not in taken and r.get("flag")]
    taken |= {r["id"] for r in flags}
    within = [r for r in report["rows"] if r["id"] not in taken and r.get("current") is not None]
    taken |= {r["id"] for r in within}
    unmeasured = [r for r in report["rows"] if r["id"] not in taken]
    return fails, report_only, flags, within, unmeasured


def base(row):
    if row.get("mean") is None:
        return "no base"
    sd = figure(row["sd"])
    mean = row["mean"]
    if abs(mean) < 100 and "." in sd:
        # the mean at the SD's precision, so 88.05 ± 0.22 never reads as 88.1
        places = len(sd.split(".")[1])
        return f"{mean:,.{places}f} ± {sd} {row['unit']}"
    return f"{figure(mean)} ± {sd} {row['unit']}"


def move(row):
    if row.get("sigma_change") is None:
        return "—"
    sd = f"{row['sigma_change']:+.1f} SD"
    if abs(row["mean"]) <= row["sd"]:
        return sd
    return f"{sd}, {row['percent_change']:+.1f}%"


def baseline_note(row):
    """A measured row's `unavailable` text, which is about its baseline, not this run."""
    text = row.get("unavailable")
    if not text or row.get("current") is None:
        return ""
    m = re.fullmatch(r"(.*) \((\d+) of (\d+) baseline samples\)", text)
    if m:
        return f"missing from {m[2]} of {m[3]} base runs: {m[1]}"
    return text


def headline(report, fails, report_only, flags, md):
    code = (lambda s: f"`{s}`") if md else (lambda s: s)
    if fails:
        named = "; ".join(
            f"{code(r['id'])} {short_error(r['unavailable'])}"
            if r["verdict"] == "error"
            else f"{code(r['id'])} is {figure(r['current'])} {r['unit']}, "
            f"{'below' if r['direction'] == 'min' else 'above'} its {r['direction']} of "
            f"{figure(r['threshold'])} {r['unit']} ({distance(r, r['current'])})"
            for r in fails
        )
        verdict = f"Budget check failed: {named}."
    else:
        verdict = "Budget check passed."
    info = []
    if report_only:
        info.append(f"{len(report_only)} report-only failure{'s' if len(report_only) != 1 else ''}")
    if flags:
        info.append(f"{len(flags)} informational flags")
    if info:
        verdict += f" {' and '.join(info)} do not fail the check."
    return verdict


def comment_markdown(report):
    fails, report_only, flags, within, unmeasured = split_rows(report)
    cur = report["current"]
    out = ["## Budget report", ""]
    icon = "❌ " if fails else "✅ "
    out.append(f"**{icon}{headline(report, fails, report_only, flags, md=True)}**")
    out.append("")
    if fails:
        out += [
            f"### Fails the check ({len(fails)})",
            "",
            "| Budget | Value | Limit | Off by | Base mean ± SD |",
            "| --- | --- | --- | --- | --- |",
        ]
        for r in fails:
            if r["verdict"] == "error":
                out.append(f"| **{r['id']}** | measurement failed: {short_error(r['unavailable'])} | {limit(r)} | — | {base(r)} |")
            else:
                out.append(
                    f"| **{r['id']}** | {figure(r['current'])} {r['unit']} | {limit(r)} | "
                    f"{distance(r, r['current'])} | {base(r)} |"
                )
        out.append("")
    if report_only:
        out += [f"### Report-only: does not fail the check ({len(report_only)})", ""]
        failed = [r for r in report_only if r["verdict"] == "error"]
        over = [r for r in report_only if r["verdict"] == "over"]
        if over:
            out += ["**Over its limit**", ""]
            out += [f"- **{r['id']}**: {value_limit(r, r['current'])}" for r in over]
            out.append("")
        if failed:
            out += ["**Failed measurement**", ""]
            out += [f"- **{r['id']}**: {short_error(r['unavailable'])}" for r in failed]
            out.append("")
    if flags:
        out += [
            f"<details><summary><b>Informational: {len(flags)} moved against the base</b> · do not fail the check</summary>",
            "",
            "| Budget | Value | Base mean ± SD | Move | Limit |",
            "| --- | --- | --- | --- | --- |",
        ]
        for r in flags:
            out.append(f"| {r['id']} | {figure(r['current'])} {r['unit']} | {base(r)} | {move(r)} | {limit(r)} |")
        out += ["", "</details>", ""]
    if within:
        out += [
            f"<details><summary><b>Within budget ({len(within)})</b></summary>",
            "",
            "| Budget | Value | Limit | Base mean ± SD | Baseline note |",
            "| --- | --- | --- | --- | --- |",
        ]
        for r in within:
            note = baseline_note(r)
            out.append(f"| {r['id']} | {figure(r['current'])} {r['unit']} | {limit(r)} | {base(r)} | {note} |")
        out += ["", "</details>", ""]
    if unmeasured:
        out += [f"<details><summary><b>Not measured on this run ({len(unmeasured)})</b></summary>", ""]
        out += [f"- {r['id']}: {r.get('unavailable', 'no result')}" for r in unmeasured]
        out += ["", "</details>", ""]
    out += [
        "<details><summary>Details</summary>",
        "",
        f"Repository: {cur['repository']} · head: {cur['head_sha'][:7]} · [run {cur['run_id']}]({cur['run_url']}) · attempt: {cur['attempt']}",
        "",
    ]
    for r in report_only + fails:
        if r["verdict"] == "error":
            out.append(f"- {r['id']} failed measurement, in full: {r['unavailable']}")
    out += [f"- {d}" for d in report["diagnostics"]]
    out += ["", "</details>"]
    return "\n".join(out) + "\n"


def report_text(report):
    """The proposed `render_text`: plain text, verdict first."""
    fails, report_only, flags, within, unmeasured = split_rows(report)
    width = max(len(r["id"]) for r in report["rows"])
    out = [headline(report, fails, report_only, flags, md=False)]
    if fails:
        out += ["", f"Fails the check ({len(fails)}):"]
        for r in fails:
            if r["verdict"] == "error":
                out.append(f"  {r['id']:<{width}}  measurement failed: {short_error(r['unavailable'])}")
            else:
                out.append(f"  {r['id']:<{width}}  {value_limit(r, r['current'])}; base {base(r)}")
    if report_only:
        out += ["", f"Report-only, does not fail the check ({len(report_only)}):"]
        for r in report_only:
            if r["verdict"] == "error":
                out.append(f"  {r['id']:<{width}}  measurement failed: {short_error(r['unavailable'])}")
            else:
                out.append(f"  {r['id']:<{width}}  {value_limit(r, r['current'])}")
    if flags:
        out += ["", f"Informational, moved against the base; does not fail the check ({len(flags)}):"]
        for r in flags:
            out.append(f"  {r['id']:<{width}}  {figure(r['current'])} {r['unit']}; base {base(r)} ({move(r)})")
    if within:
        out += ["", f"Within budget ({len(within)}): " + ", ".join(r["id"] for r in within)]
        notes = [r for r in within if baseline_note(r)]
        for r in notes:
            out.append(f"  baseline note, {r['id']}: {baseline_note(r)}")
    if unmeasured:
        out += ["", f"Not measured on this run ({len(unmeasured)}): " + ", ".join(r["id"] for r in unmeasured)]
    out += ["", "Diagnostics:"] + [f"  {d}" for d in report["diagnostics"]]
    out.append(f"  run: {report['current']['run_url']}")
    return "\n".join(out) + "\n"


# --------------------------------------------------------------- 3. the job log


def annotations(report):
    fails, *_ = split_rows(report)
    out = []
    for r in fails:
        if r["verdict"] == "error":
            out.append(f"{r['id']}: measurement failed: {short_error(r['unavailable'])}")
        else:
            out.append(
                f"{r['id']}: {figure(r['current'])} {r['unit']}, "
                f"{'below' if r['direction'] == 'min' else 'above'} its {r['direction']} of "
                f"{figure(r['threshold'])} {r['unit']} ({distance(r, r['current'])})"
            )
    return out
