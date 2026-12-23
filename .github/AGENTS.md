# Workflow tooling

`github-workflows:test` resolves the actual workflows and records ignored telemetry;
its `budgets` target consumes that recording without running scenarios again. Keep
numeric cost limits in budgets.yaml. Unsupported routing must fail explicitly.

## Routing

`.github/macos-policy.mjs classify` verifies same-repository `release-plz-` branches
by parsed version/changelog content; authors never authorize omission. Unknown CI
names and unreadable PRs require Mac coverage. The one PR Mac lane and one Apple
Silicon Darwin release job (no Intel macOS target) are the automatic locations; manual
CI diagnostics default off.

## Budget history

`budget-sources.yaml` names each budget's one system (Linux x86_64), the Nx target that measures
it, the report its `--save-results` writes under `budget-reports/` and the upload `budget-results`
collects; `budget-wiring.mjs` audits it, from `tests/policy.test.mjs`. A new budgets file or
budget, a new measuring target or job, or a renamed upload is listed there in the same change.
