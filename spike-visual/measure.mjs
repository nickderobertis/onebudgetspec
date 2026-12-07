// Synthetic measuring runner for the spike: one generic runner serves every budget.
import { writeFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";

const id = process.env.ONEBUDGETSPEC_BUDGET_ID;
const data = JSON.parse(readFileSync(new URL("./current.json", import.meta.url), "utf8"));
const entry = data[id];
const say = (line) => process.stderr.write(`${line}\n`);

if (id === "example-audit") {
  say("example-audit: running example-audit-tool --json");
  const r = spawnSync("example-audit-tool", ["--json"]);
  if (r.error) {
    say(`example-audit: example-audit-tool is not installed (${r.error.code}); install it with npm install -g example-audit-tool`);
    process.exit(127);
  }
}
for (const line of entry.noise ?? []) say(line);
const result = { value: entry.value };
if (entry.detail) result.detail = entry.detail;
writeFileSync(process.env.ONEBUDGETSPEC_RESULT, JSON.stringify(result));
