// RFC 3339 date-times as the binary reads them: `T`, `t` or a space between date and time,
// any number of fraction digits, a second of 60, and years 0 to 9999 of the proleptic
// Gregorian calendar. The reporter and the client both hold a time to this one reading,
// and the reporter's tests hold it to the binary's own cases
// (crates/onebudgetspec-core/tests/fixtures/measured-values.json).

/** A date, a time with an optional fraction, and an optional offset whose seconds are
 * matched only so a time stating them is refused by name. */
const DATE_TIME =
  /^(\d{4})-(\d{2})-(\d{2})[Tt ](\d{2}):(\d{2}):(\d{2})(?:\.\d+)?(?:([Zz])|[+-](\d{2}):(\d{2})(:\d{2}(?:\.\d+)?)?)?$/;

/** Why `text` is not a time the binary reads, or `undefined` when it is one. */
export type DateTimeProblem = "format" | "no offset" | "offset seconds" | "calendar";

/** The days of `month` in `year`, year 0 a leap year. `Date.UTC` cannot say, since it reads
 * years 0 to 99 as 1900 to 1999. */
function daysIn(year: number, month: number): number {
  if (month === 2) return year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0) ? 29 : 28;
  return [4, 6, 9, 11].includes(month) ? 30 : 31;
}

/** Why `text` is not an RFC 3339 time as the binary reads it, or `undefined`. */
export function dateTimeProblem(text: string): DateTimeProblem | undefined {
  const parts = DATE_TIME.exec(text);
  if (parts === null) return "format";
  if (parts[7] === undefined && parts[8] === undefined) return "no offset";
  if (parts[10] !== undefined) return "offset seconds";
  const field = (group: number) => Number(parts[group] ?? 0);
  const [year, month, day] = [field(1), field(2), field(3)];
  const inRange =
    month >= 1 &&
    month <= 12 &&
    day >= 1 &&
    day <= daysIn(year, month) &&
    field(4) <= 23 &&
    field(5) <= 59 &&
    field(6) <= 60 &&
    field(8) <= 23 &&
    field(9) <= 59;
  return inRange ? undefined : "calendar";
}
