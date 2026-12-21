// Write a `reported` budget's result from inside the command that measures it.
//
// Nothing here reads a budgets file or compares a value with a threshold: `onebudgetspec
// check` reads the result this writes and is the only judge.
import { writeFileSync } from "node:fs";
import { Ajv2020 } from "ajv/dist/2020.js";
import type { Link } from "./generated/check-report.ts";
import { reportSchemas } from "./generated/schemas.ts";

/** The environment variable naming the file a `reported` budget's command writes to. */
const RESULT_ENV = "ONEBUDGETSPEC_RESULT";

/** What a result may carry beside its value and detail. */
export type ReportOptions = {
  /** Every sample the measurement took, in order; the value stays the figure judged. */
  samples?: readonly number[] | undefined;
  /** When the figure was really taken, with a timezone: a command that reads recorded
   * telemetry states it, since its own start and end say only when it read. */
  measuredAt?: Date | string | undefined;
  /** An http or https address of the measurement's own, which wins over the budget's. */
  link?: Link | undefined;
};

/** A link's rules, as the binary's schema states them. */
const linkRules = (() => {
  const definitions = reportSchemas["check-report"].$defs;
  // The generated schema's definitions are plain JSON objects, read here by name.
  const link = (definitions as Record<string, unknown> | undefined)?.Link;
  if (typeof link !== "object" || link === null) {
    throw new Error(
      "the generated check-report schema defines no Link; run 'just generate', or install " +
        "the @onebudgetspec/sdk release that matches the binary",
    );
  }
  return new Ajv2020({ strict: false }).compile(link);
})();

function finite(value: unknown, what: string): number {
  if (typeof value !== "number") {
    throw new TypeError(`a reported ${what} must be a number, not ${typeof value}`);
  }
  if (!Number.isFinite(value)) {
    throw new RangeError(`a reported ${what} must be a finite number, not ${value}`);
  }
  return value;
}

/** RFC 3339's date-time: a date, a time with optional fraction, and an optional offset. */
const RFC_3339 =
  /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.\d+)?(Z|[+-](\d{2}):(\d{2}))?$/i;

function measuredAtText(measuredAt: unknown): string {
  if (measuredAt instanceof Date) {
    if (Number.isNaN(measuredAt.getTime())) throw new RangeError("measuredAt is an invalid Date");
    const text = measuredAt.toISOString();
    // A year outside 0 to 9999 is written with a sign and six digits, which RFC 3339 has not.
    if (!RFC_3339.test(text)) {
      throw new RangeError(`measuredAt ${text} is outside the years RFC 3339 can state, 0 to 9999`);
    }
    return text;
  }
  if (typeof measuredAt !== "string") {
    throw new TypeError(`measuredAt must be a Date or a string, not ${typeof measuredAt}`);
  }
  const parts = RFC_3339.exec(measuredAt);
  if (parts === null) {
    throw new RangeError(`measuredAt ${JSON.stringify(measuredAt)} is not an RFC 3339 time`);
  }
  if (parts[7] === undefined) {
    throw new RangeError(`measuredAt ${measuredAt} has no timezone; give it one, such as Z`);
  }
  // Each of the six groups matched digits, so none of these defaults is ever taken.
  const [year = 0, month = 0, day = 0, hour = 0, minute = 0, second = 0] = parts
    .slice(1, 7)
    .map(Number);
  // A day past its month's end, such as February 30th, is no date on the calendar.
  const lastDay = new Date(Date.UTC(year, month, 0)).getUTCDate();
  const offsetHours = Number(parts[8] ?? 0);
  const offsetMinutes = Number(parts[9] ?? 0);
  if (
    month < 1 ||
    month > 12 ||
    day < 1 ||
    day > lastDay ||
    hour > 23 ||
    minute > 59 ||
    second > 60 ||
    offsetHours > 23 ||
    offsetMinutes > 59
  ) {
    throw new RangeError(`measuredAt ${measuredAt} is not a time on the calendar`);
  }
  return measuredAt;
}

function checkedLink(link: unknown): Link {
  if (typeof link !== "object" || link === null || Array.isArray(link)) {
    throw new TypeError(`link must be an object of url and label, not ${JSON.stringify(link)}`);
  }
  // Read before the schema's guard narrows a refused link to nothing; only a message uses it.
  const given = "url" in link ? link.url : undefined;
  if (!linkRules(link)) {
    const scheme =
      typeof given === "string" && given.includes("://") ? given.split("://")[0] : undefined;
    if (scheme !== undefined && !["http", "https"].includes(scheme.toLowerCase())) {
      throw new RangeError(
        `the link ${JSON.stringify(given)} has the scheme ${scheme}; a link must be http or https`,
      );
    }
    const problems = (linkRules.errors ?? []).map((error) => error.message).join("; ");
    throw new RangeError(`the link ${JSON.stringify(link)} is invalid: ${problems}`);
  }
  // Validated against the schema the Link type was generated from just above.
  const { url, label } = link as Link;
  return { url, label };
}

/**
 * Report `value`, and what else is given, as the running budget's result.
 *
 * When `ONEBUDGETSPEC_RESULT` is set and non-empty, the file it names is replaced by one
 * JSON object, `{"value": value}` with `"detail"`, `"samples"`, `"measured_at"` and `"link"`
 * beside it for each one given, and this returns `true`. When it is unset or empty, nothing
 * is written and this returns `false`, so a test that measures behaves the same outside a
 * check. Everything given is checked either way.
 *
 * @throws {TypeError} an argument is of the wrong type; nothing is written.
 * @throws {RangeError} the value or a sample is not finite, the time has no timezone, or the
 *   link is not http or https or too long; nothing is written.
 * @throws the error writing the file, when it cannot be written.
 */
export function report(value: number, detail?: string, options: ReportOptions = {}): boolean {
  // A JavaScript caller is held to the signature too: anything else writes a result the
  // check would refuse.
  if (typeof value !== "number") {
    throw new TypeError(`a reported value must be a number, not ${typeof value}`);
  }
  if (detail !== undefined && typeof detail !== "string") {
    throw new TypeError(`a reported detail must be a string, not ${typeof detail}`);
  }
  if (typeof options !== "object" || options === null || Array.isArray(options)) {
    throw new TypeError(
      `report's options must be an object of samples, measuredAt and link, not ${JSON.stringify(options)}`,
    );
  }
  finite(value, "value");
  const { samples, measuredAt, link } = options;
  const result: Record<string, unknown> = { value };
  if (detail !== undefined) result.detail = detail;
  if (samples !== undefined) {
    if (!Array.isArray(samples)) {
      throw new TypeError(`samples must be an array of numbers, not ${JSON.stringify(samples)}`);
    }
    const checked = Array.from(samples, (sample, index) =>
      finite(sample, `sample (samples[${index}])`),
    );
    if (checked.length > 0) result.samples = checked;
  }
  if (measuredAt !== undefined) result.measured_at = measuredAtText(measuredAt);
  if (link !== undefined) result.link = checkedLink(link);
  const path = process.env[RESULT_ENV];
  if (!path) {
    return false;
  }
  writeFileSync(path, JSON.stringify(result), "utf8");
  return true;
}
