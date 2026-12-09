// Reads the figure the output_streams.rs journey recorded and reports it; runs no check.
import { readFileSync, writeFileSync } from "node:fs";

const resultFile = process.env.ONEBUDGETSPEC_RESULT;
if (!resultFile) {
  console.error("ONEBUDGETSPEC_RESULT is unset; run this through onebudgetspec check");
  process.exit(2);
}
const args = process.argv.slice(2);
if (args.length !== 2 || args[0] !== "--telemetry") {
  console.error("usage: node budgets/check-memory.mjs --telemetry JSON");
  process.exit(2);
}
let telemetry;
try {
  telemetry = JSON.parse(readFileSync(args[1], "utf8"));
} catch (error) {
  console.error(
    `missing or unreadable telemetry ${args[1]}: ${String(error)}; run onebudgetspec-e2e:test`,
  );
  process.exit(1);
}
const counts = ["stdout_bytes", "stderr_bytes", "failure_tail_chars"];
if (
  telemetry?.schema_version !== 1 ||
  !Number.isFinite(telemetry.peak_mib) ||
  telemetry.peak_mib <= 0 ||
  typeof telemetry.platform !== "string" ||
  typeof telemetry.reading !== "string" ||
  !counts.every((key) => Number.isInteger(telemetry[key]) && telemetry[key] >= 0)
) {
  console.error(`incomplete telemetry ${args[1]}; run onebudgetspec-e2e:test`);
  process.exit(1);
}
const detail = [
  `platform: ${telemetry.platform}`,
  `reading: ${telemetry.reading}`,
  `command printed: ${telemetry.stdout_bytes} bytes to stdout, ${telemetry.stderr_bytes} bytes to stderr`,
  `failure tail printed after the report: ${telemetry.failure_tail_chars} characters`,
].join("\n");
writeFileSync(
  resultFile,
  JSON.stringify({ value: Number(telemetry.peak_mib.toFixed(2)), detail }),
);
