# spike-visual (throwaway; this branch is kept, never landed)

Mock of the readable budget-check output, over synthetic data (`example/widgets`).

Re-capture every image into `<out>`:

    uv run --no-project --with markdown --with playwright python spike-visual/capture.py <out>

- Before views: the released v0.2.2 `onebudgetspec` on `PATH` (or `ONEBUDGETSPEC_BIN`)
  run over the synthetic `budgets.yaml` and saved comparison that `runs.py` writes.
- After views: `mock.py`, rendering the same run's `check --save-results` JSON and
  `report --json` output in the proposed layouts.
- Images: `1-check-{before,after}.png`, `2-comment-{before,after}.png`,
  `3-joblog-{before,after}.png`, `4-report-text.png`, captured in Chromium (Playwright).
