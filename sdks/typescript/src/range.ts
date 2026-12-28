// The one part of the engine this SDK works out itself, so that a web page, which cannot run
// the binary, can ask for a step's expected range at another confidence. It follows
// `expected_range` in crates/onebudgetspec-core/src/history/steps.rs term for term;
// tests/range.test.ts holds the two together. It is its own entry, `@onebudgetspec/sdk/range`,
// and imports nothing, so it loads in a browser.

/**
 * The range one new measurement of `step` is expected to fall in with `confidence`, a
 * fraction strictly between 0 and 1, such as 0.95.
 *
 * `step` is a baseline step as a history document gives it, a `Step` or a `BudgetStep`. At the
 * confidence that document was made with, the answer is the step's own `low` and `high`, to
 * within floating-point rounding.
 *
 * @throws RangeError naming `confidence` when it is not a number between 0 and 1.
 */
export function expectedRange(
  step: { mean: number; sd: number; measurements: number },
  confidence: number,
): { low: number; high: number } {
  if (!(typeof confidence === "number" && confidence > 0 && confidence < 1)) {
    throw new RangeError(
      `confidence must be a number strictly between 0 and 1, such as 0.95, not ${String(confidence)}`,
    );
  }
  const { mean, sd, measurements } = step;
  const half =
    student(1 - confidence, Math.max(measurements - 1, 1)) * sd * Math.sqrt(1 + 1 / measurements);
  return { low: mean - half, high: mean + half };
}

/** The two-sided Student t quantile leaving `outside` in both tails together, with `freedom`
 * degrees of freedom. */
function student(outside: number, freedom: number): number {
  // P(|T| > t) = I(freedom / (freedom + t^2); freedom / 2, 1 / 2), solved for t by bisection.
  let low = 0;
  let high = 1e9;
  for (let halving = 0; halving < 80; halving += 1) {
    const middle = (low + high) / 2;
    if (beta(freedom / (freedom + middle * middle), freedom / 2, 0.5) > outside) low = middle;
    else high = middle;
  }
  return (low + high) / 2;
}

const LANCZOS = [
  76.18009172947146, -86.50532032941678, 24.01409824083091, -1.231739572450155,
  0.001208650973866179, -5.395239384953e-6,
];

function lnGamma(x: number): number {
  const tmp = x + 5.5 - (x + 0.5) * Math.log(x + 5.5);
  const series = LANCZOS.reduce((sum, c, at) => sum + c / (x + at + 1), 1.000000000190015);
  return -tmp + Math.log((2.5066282746310007 * series) / x);
}

/** The regularized incomplete beta function, by its continued fraction. */
function beta(x: number, a: number, b: number): number {
  if (x <= 0) return 0;
  if (x >= 1) return 1;
  const front = Math.exp(
    lnGamma(a + b) - lnGamma(a) - lnGamma(b) + a * Math.log(x) + b * Math.log(1 - x),
  );
  return x < (a + 1) / (a + b + 2)
    ? (front * fraction(x, a, b)) / a
    : 1 - (front * fraction(1 - x, b, a)) / b;
}

function fraction(x: number, a: number, b: number): number {
  const safe = (value: number) => (Math.abs(value) < 1e-300 ? 1e-300 : value);
  let upper = 1;
  let lower = 1 / safe(1 - ((a + b) * x) / (a + 1));
  let product = lower;
  for (let term = 1; term < 500; term += 1) {
    const even = (term * (b - term) * x) / ((a + 2 * term - 1) * (a + 2 * term));
    lower = 1 / safe(1 + even * lower);
    upper = safe(1 + even / upper);
    product *= lower * upper;
    const odd = (-(a + term) * (a + b + term) * x) / ((a + 2 * term) * (a + 2 * term + 1));
    lower = 1 / safe(1 + odd * lower);
    upper = safe(1 + odd / upper);
    product *= lower * upper;
    if (Math.abs(lower * upper - 1) < 1e-15) break;
  }
  return product;
}
