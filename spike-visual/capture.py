"""Re-capture every image of the spike: `uv run --no-project --with markdown --with playwright
python spike-visual/capture.py <out dir>`. Before-views come from the released v0.2.2
binary (`onebudgetspec` on PATH, or ONEBUDGETSPEC_BIN); after-views from `mock.py`."""

import glob
import html
import json
import os
import re
import sys
from pathlib import Path

import markdown
from playwright.sync_api import sync_playwright

import mock
import runs

TERMINAL_CSS = """
body{margin:0;background:#1e1e1e}
.cap{padding:6px 14px;background:#333;color:#ddd;font:13px sans-serif}
pre{margin:0;padding:12px 14px;color:#d4d4d4;font:12.5px/1.45 'DejaVu Sans Mono',monospace;white-space:pre-wrap;overflow-wrap:anywhere}
"""

COMMENT_CSS = """
body{margin:0;padding:16px;background:#fff;font:14px/1.5 -apple-system,'Segoe UI','Noto Sans',Helvetica,Arial,sans-serif;color:#1f2328}
.cap{font-size:13px;color:#59636e;margin-bottom:8px}
.box{border:1px solid #d1d9e0;border-radius:6px}
.hdr{background:#f6f8fa;border-bottom:1px solid #d1d9e0;padding:8px 16px;font-size:14px;color:#59636e;border-radius:6px 6px 0 0}
.hdr b{color:#1f2328}
.md{padding:16px}
.md h2{font-size:1.5em;border-bottom:1px solid #d1d9e0;padding-bottom:.3em;margin:0 0 16px}
.md h3{font-size:1.25em;margin:24px 0 16px}
.md table{border-collapse:collapse;margin:0 0 16px;display:block;overflow:auto}
.md th,.md td{border:1px solid #d1d9e0;padding:6px 13px}
.md th{font-weight:600}
.md tr:nth-child(2n){background:#f6f8fa}
.md details{margin:0 0 16px}
.md summary{cursor:pointer}
.md code{background:#eff1f3;border-radius:6px;padding:.2em .4em;font-size:85%}
.md p,.md ul{margin:0 0 16px}
"""

LOG_CSS = """
body{margin:0;background:#0d1117;color:#e6edf3;font:13px -apple-system,'Segoe UI',Helvetica,Arial,sans-serif}
.cap{padding:8px 16px;color:#9198a1;border-bottom:1px solid #30363d}
.step{padding:7px 16px;border-top:1px solid #21262d;font-weight:600}
.step .x{color:#f85149}.step .ok{color:#3fb950}
.l{display:flex;font:12px/1.5 'DejaVu Sans Mono',monospace;white-space:pre-wrap;overflow-wrap:anywhere;padding-left:16px}
.l .n{color:#6e7681;width:44px;text-align:right;padding-right:14px;flex:none}
.err{color:#f85149}.err b{font-weight:600}
.grp{color:#e6edf3}.grp .t{color:#9198a1}
"""


def page(css, body):
    return f"<!doctype html><meta charset=utf-8><style>{css}</style>{body}"


def terminal(caption, text):
    return page(TERMINAL_CSS, f"<div class=cap>{html.escape(caption)}</div><pre>{html.escape(text)}</pre>")


def comment(caption, md_text):
    md_text = re.sub(r"<details( open)?>", lambda m: f'<details{m[1] or ""} markdown="1">', md_text)
    body = markdown.markdown(md_text, extensions=["tables", "md_in_html"])
    return page(
        COMMENT_CSS,
        f"<div class=cap>{html.escape(caption)}</div><div class=box><div class=hdr><b>github-actions</b> bot commented</div>"
        f"<div class=md>{body}</div></div>",
    )


def log_lines(lines, start=1):
    """Each item: plain text, ("error", text) or ("group", title)."""
    out = []
    for i, item in enumerate(lines, start):
        if isinstance(item, tuple) and item[0] == "error":
            cell = f"<span class=err><b>Error: </b>{html.escape(item[1])}</span>"
        elif isinstance(item, tuple) and item[0] == "group":
            cell = f"<span class=grp>▸ <span class=t>{html.escape(item[1])}</span></span>"
        else:
            cell = html.escape(item)
        out.append(f"<div class=l><span class=n>{i}</span>{cell}</div>")
    return "".join(out)


def job_log(caption, steps):
    body = f"<div class=cap>{html.escape(caption)}</div>"
    for icon, name, lines in steps:
        mark = "<span class=x>✕</span>" if icon == "x" else "<span class=ok>✓</span>"
        body += f"<div class=step>▾ {mark} {html.escape(name)}</div>{log_lines(lines)}"
    return page(LOG_CSS, body)


def main(out: Path):
    work = out / "work"
    ws = work / "ws"
    runs.write_workspace(ws)
    before_check, _, check_json, check_stderr = runs.run_check(ws)
    (work / "comparison-input.json").write_text(json.dumps(runs.comparison_input(check_json)))
    before_md, _ = runs.run_report(work / "comparison-input.json", "--output", "markdown")
    report = json.loads(runs.run_report(work / "comparison-input.json", "--json")[0])

    after_text = mock.report_text(report)
    pages = {
        "1-check-before": terminal(
            "Before: capture of onebudgetspec check on the released v0.2.2 binary (unchanged base); host readings set to fixed synthetic values",
            "$ onebudgetspec check\n" + before_check,
        ),
        "1-check-after": terminal("After (mock): onebudgetspec check", mock.check_terminal(check_json)),
        "2-comment-before": comment(
            "Before: capture of report --output markdown on the released v0.2.2 binary (unchanged base). "
            "Its Within budget and Details sections are collapsed in the comment; opened here to show their contents.",
            before_md.replace("<details>", "<details open>"),
        ),
        "2-comment-after": comment(
            "After (mock): report --output markdown. The Informational, Within budget and Details sections "
            "are collapsed in the comment; opened here to show their contents.",
            mock.comment_markdown(report).replace("<details>", "<details open>"),
        ),
        "3-joblog-before": job_log(
            "Before: budgets job log as it reads today, captured on the unchanged base: the Check and compare "
            "lines are the released v0.2.2 binary's stderr over the same budgets",
            [
                ("ok", "Check and compare", check_stderr.rstrip("\n").split("\n")),
                ("x", "Conclude with the ordinary budget verdict", [("error", "Process completed with exit code 1.")]),
            ],
        ),
        "3-joblog-after": job_log(
            "After (mock): budgets job log",
            [
                (
                    "ok",
                    "Check and compare",
                    [
                        ("group", f"Measure budgets.yaml ({len(check_json['results'])} budgets)"),
                        ("group", "Compare with 20 base runs of main"),
                    ],
                ),
                (
                    "x",
                    "Conclude with the ordinary budget verdict",
                    after_text.rstrip("\n").split("\n")
                    + [("error", a) for a in mock.annotations(report)]
                    + [("error", "Process completed with exit code 1.")],
                ),
            ],
        ),
        "4-report-text": terminal(
            "After (mock): onebudgetspec report --input comparison-input.json (--output text, the default)",
            f"$ onebudgetspec report --input comparison-input.json\n{after_text}",
        ),
    }
    exe = sorted(glob.glob(os.path.expanduser("~/.cache/ms-playwright/chromium-*/chrome-linux*/chrome")))[-1]
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path=exe)
        tab = browser.new_page(viewport={"width": 1100, "height": 600})
        for name, content in pages.items():
            (work / f"{name}.html").write_text(content)
            tab.goto((work / f"{name}.html").as_uri())
            tab.screenshot(path=str(out / f"{name}.png"), full_page=True)
        browser.close()


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
