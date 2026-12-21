// Reads the figure crates/onebudgetspec-history-query/tests/history_query.rs recorded and reports it; runs no query.
import { readFileSync, writeFileSync } from "node:fs";

const resultFile = process.env.ONEBUDGETSPEC_RESULT;
if (!resultFile) {
  console.error("ONEBUDGETSPEC_RESULT is unset; run this through onebudgetspec check");
  process.exit(2);
}
const args = process.argv.slice(2);
if (args.length !== 2 || args[0] !== "--telemetry") {
  console.error("usage: node budgets/history-query.mjs --telemetry JSON");
  process.exit(2);
}
let telemetry;
try {
  telemetry = JSON.parse(readFileSync(args[1], "utf8"));
} catch (error) {
  console.error(
    `missing or unreadable telemetry ${args[1]}: ${String(error)}; run onebudgetspec-history-query:test`,
  );
  process.exit(1);
}
const positive = ["seconds", "read_seconds", "peak_mib", "cache_mib"];
const counts = ["repositories", "budgets", "commits", "rows", "cpus"];
if (
  telemetry?.schema_version !== 1 ||
  !positive.every((key) => Number.isFinite(telemetry[key]) && telemetry[key] > 0) ||
  !Number.isFinite(telemetry.beyond_reading_seconds) ||
  telemetry.beyond_reading_seconds < 0 ||
  !Array.isArray(telemetry.runs) ||
  telemetry.runs.length === 0 ||
  !telemetry.runs.every((run) => Number.isFinite(run) && run > 0) ||
  !counts.every((key) => Number.isInteger(telemetry[key]) && telemetry[key] > 0) ||
  typeof telemetry.platform !== "string"
) {
  console.error(`incomplete telemetry ${args[1]}; run onebudgetspec-history-query:test`);
  process.exit(1);
}
const fixed = (value) => value.toFixed(3);
const detail = [
  `workload: ${telemetry.repositories} repositories, ${telemetry.budgets} budgets, ${telemetry.commits} commits each, first ${telemetry.rows} rows`,
  `median of ${telemetry.runs.length} runs: ${telemetry.runs.map(fixed).join(", ")} s`,
  `reading the cache's files alone: ${fixed(telemetry.read_seconds)} s; the rest of the run, starting, analysing and writing the answer: ${fixed(telemetry.beyond_reading_seconds)} s`,
  `peak resident memory: ${telemetry.peak_mib.toFixed(1)} MiB; cache on disk: ${telemetry.cache_mib.toFixed(1)} MiB`,
  `platform: ${telemetry.platform}, ${telemetry.cpus} CPUs`,
].join("\n");
writeFileSync(resultFile, JSON.stringify({ value: Number(telemetry.seconds.toFixed(3)), detail }));
