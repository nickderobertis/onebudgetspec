//! The candidate ways to split one budget's distinct measurements into baseline steps.
//!
//! All of them read the same five settings. A step is a half-open range of indexes into the
//! distinct measurements; replays are removed before any of this runs.

use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub min_noise_ratio: f64,
    pub confidence: f64,
    pub min_measurements: usize,
    pub min_measurements_after: usize,
    pub noise_floor_percent: f64,
}

pub const DEFAULTS: Settings = Settings {
    min_noise_ratio: 3.0,
    confidence: 0.997,
    min_measurements: 5,
    min_measurements_after: 3,
    noise_floor_percent: 1.0,
};

/// How sure the split methods must be that two levels differ at all, beside the size gate.
pub const EVIDENCE: f64 = 1e-6;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Method {
    /// Every one of the newest `min_measurements_after` lies outside the expected range.
    Run,
    /// The mean of the newest `min_measurements_after` is `min_noise_ratio` noises away.
    Window,
    /// The best-fitting split so far, once `min_measurements_after` lie past it, the newest
    /// of them all sit nearer the new level than the old, the size gate passes, and a t test
    /// at the given evidence says the levels differ (skipped where neither ever varied). A
    /// step, once found, is never moved.
    Split(f64),
}

#[derive(Clone, Copy, Debug)]
pub struct Shift {
    /// Index of the first measurement of the new step.
    pub at: usize,
    /// Index of the measurement that made the shift visible.
    pub seen: usize,
    pub amount: f64,
    pub noise_ratio: f64,
}

/// Running sums, so any range's mean and deviation is constant time. Values are centred on
/// the first one to keep the subtraction exact enough for long histories.
pub struct Sums {
    origin: f64,
    sum: Vec<f64>,
    square: Vec<f64>,
}

impl Sums {
    pub fn new(values: &[f64]) -> Self {
        let origin = values.first().copied().unwrap_or(0.0);
        let (mut sum, mut square) = (vec![0.0], vec![0.0]);
        let (mut a, mut b) = (0.0, 0.0);
        for value in values {
            let offset = value - origin;
            a += offset;
            b += offset * offset;
            sum.push(a);
            square.push(b);
        }
        Self { origin, sum, square }
    }

    /// Mean and the sum of squared distances from it, over `from..to`.
    fn spread(&self, from: usize, to: usize) -> (f64, f64) {
        let count = (to - from) as f64;
        let mean = (self.sum[to] - self.sum[from]) / count;
        let around = (self.square[to] - self.square[from] - count * mean * mean).max(0.0);
        // Rounding residue of a constant series is not noise.
        let around = if around < 1e-18 * (self.square[to] + mean * mean) { 0.0 } else { around };
        (self.origin + mean, around)
    }
}

pub struct Level {
    pub mean: f64,
    pub noise: f64,
}

pub fn level(sums: &Sums, from: usize, to: usize, floor_percent: f64) -> Level {
    let (mean, around) = sums.spread(from, to);
    let sd = if to - from > 1 { (around / (to - from - 1) as f64).sqrt() } else { 0.0 };
    Level { mean, noise: sd.max(floor_percent / 100.0 * mean.abs()) }
}

/// A finite ratio for every change: a step at exactly zero has no percentage to floor, so
/// its first move is as large as a ratio can be reported.
pub const LARGEST_RATIO: f64 = 1e6;

pub fn ratio(amount: f64, noise: f64) -> f64 {
    if amount == 0.0 { 0.0 } else { (amount.abs() / noise).min(LARGEST_RATIO) }
}

/// The interval one new measurement falls in with the stated confidence.
pub fn expected_range(level: &Level, count: usize, confidence: f64) -> (f64, f64) {
    let n = count as f64;
    let half = quantile(confidence, count - 1) * level.noise * (1.0 + 1.0 / n).sqrt();
    (level.mean - half, level.mean + half)
}

pub fn shifts(values: &[f64], method: Method, set: &Settings) -> Vec<Shift> {
    let sums = Sums::new(values);
    match method {
        Method::Run => run(values, &sums, set),
        Method::Window => window(values, &sums, set),
        Method::Split(evidence) => split(values, &sums, set, evidence),
    }
}

fn measured(sums: &Sums, from: usize, at: usize, to: usize, seen: usize, set: &Settings) -> Shift {
    let before = level(sums, from, at, set.noise_floor_percent);
    let after = level(sums, at, to, set.noise_floor_percent);
    let amount = after.mean - before.mean;
    Shift { at, seen, amount, noise_ratio: ratio(amount, before.noise) }
}

fn run(values: &[f64], sums: &Sums, set: &Settings) -> Vec<Shift> {
    let (mut found, mut start, after) = (Vec::new(), 0, set.min_measurements_after);
    for end in 1..=values.len() {
        if end < start + set.min_measurements + after {
            continue;
        }
        let at = end - after;
        let before = level(sums, start, at, set.noise_floor_percent);
        let (low, high) = expected_range(&before, at - start, set.confidence);
        let new = &values[at..end];
        if new.iter().all(|v| *v > high) || new.iter().all(|v| *v < low) {
            let shift = measured(sums, start, at, end, end - 1, set);
            if shift.noise_ratio >= set.min_noise_ratio {
                found.push(shift);
                start = at;
            }
        }
    }
    found
}

fn window(values: &[f64], sums: &Sums, set: &Settings) -> Vec<Shift> {
    let (mut found, mut start, after) = (Vec::new(), 0, set.min_measurements_after);
    for end in 1..=values.len() {
        if end < start + set.min_measurements + after {
            continue;
        }
        let shift = measured(sums, start, end - after, end, end - 1, set);
        if shift.noise_ratio >= set.min_noise_ratio {
            found.push(shift);
            start = end - after;
        }
    }
    found
}

/// The split of `from..to` that leaves the least spread, as `at`, when it passes every gate.
fn best(values: &[f64], sums: &Sums, from: usize, to: usize, set: &Settings, evidence: f64) -> Option<usize> {
    let count = to - from;
    let after = set.min_measurements_after;
    if count < set.min_measurements + after {
        return None;
    }
    let total = sums.sum[to] - sums.sum[from];
    let whole = total * total / count as f64;
    let (mut at, mut gain) = (0, 0.0);
    for split in from + set.min_measurements..to {
        let left = sums.sum[split] - sums.sum[from];
        let right = total - left;
        let between = left * left / (split - from) as f64 + right * right / (to - split) as f64 - whole;
        if between > gain {
            (at, gain) = (split, between);
        }
    }
    // A better split nearer the end means the new level is still too young to place.
    if at == 0 || to - at < after {
        return None;
    }
    let shift = measured(sums, from, at, to, to - 1, set);
    if shift.noise_ratio < set.min_noise_ratio {
        return None;
    }
    let (before, left) = sums.spread(from, at);
    let (new, right) = sums.spread(at, to);
    let middle = f64::midpoint(before, new);
    if values[to - after..to].iter().any(|value| (*value > middle) != (new > before)) {
        return None;
    }
    // Two levels that never varied have no noise to test against: the size gate decides.
    if left + right == 0.0 {
        return Some(at);
    }
    let pooled = ((left + right) / (count - 2) as f64).sqrt().max(set.noise_floor_percent / 100.0 * before.abs());
    let width = pooled * (1.0 / (at - from) as f64 + 1.0 / (to - at) as f64).sqrt();
    (shift.amount.abs() >= quantile(1.0 - evidence, count - 2) * width).then_some(at)
}

fn split(values: &[f64], sums: &Sums, set: &Settings, evidence: f64) -> Vec<Shift> {
    let (mut found, mut start) = (Vec::new(), 0);
    for end in 1..=values.len() {
        if let Some(at) = best(values, sums, start, end, set, evidence) {
            found.push(measured(sums, start, at, end, end - 1, set));
            start = at;
        }
    }
    found
}

/// Sizes as the finished steps give them: each step's whole range, not its first few.
pub fn settle(values: &[f64], found: &[Shift], set: &Settings) -> Vec<Shift> {
    let sums = Sums::new(values);
    let mut bounds = vec![0];
    bounds.extend(found.iter().map(|shift| shift.at));
    bounds.push(values.len());
    found
        .iter()
        .zip(bounds.windows(3))
        .map(|(shift, three)| measured(&sums, three[0], three[1], three[2], shift.seen, set))
        .collect()
}

/// Two-sided Student t quantile, tabulated per degree of freedom for the few confidences in use.
pub fn quantile(confidence: f64, freedom: usize) -> f64 {
    static TABLES: OnceLock<std::sync::RwLock<Vec<(u64, &'static [f64])>>> = OnceLock::new();
    const LONGEST: usize = 256;
    thread_local!(static NEAR: std::cell::RefCell<Vec<(u64, &'static [f64])>> = const { std::cell::RefCell::new(Vec::new()) });
    let key = confidence.to_bits();
    let pick = |held: &[(u64, &'static [f64])]| held.iter().find(|(at, _)| *at == key).map(|(_, row)| *row);
    let row = NEAR.with_borrow_mut(|near| {
        pick(near).unwrap_or_else(|| {
            let tables = TABLES.get_or_init(Default::default);
            let mut held = tables.write().unwrap_or_else(std::sync::PoisonError::into_inner);
            let row = pick(&held).unwrap_or_else(|| {
                let row: Vec<f64> = (0..LONGEST).map(|df| student(confidence, df.max(1) as f64)).collect();
                let row: &'static [f64] = Box::leak(row.into_boxed_slice());
                held.push((key, row));
                row
            });
            near.push((key, row));
            row
        })
    });
    row[freedom.clamp(1, LONGEST - 1)]
}

fn student(confidence: f64, freedom: f64) -> f64 {
    // P(|T| > t) = I(df / (df + t^2); df/2, 1/2), solved for t by bisection.
    let (mut low, mut high) = (0.0_f64, 1e9_f64);
    for _ in 0..200 {
        let middle = f64::midpoint(low, high);
        let outside = beta(freedom / (freedom + middle * middle), freedom / 2.0, 0.5);
        if outside > 1.0 - confidence { low = middle } else { high = middle }
    }
    f64::midpoint(low, high)
}

fn ln_gamma(x: f64) -> f64 {
    const C: [f64; 6] = [76.180_091_729_471_46, -86.505_320_329_416_77, 24.014_098_240_830_91, -1.231_739_572_450_155, 0.001_208_650_973_866_179, -5.395_239_384_953e-6];
    let tmp = x + 5.5 - (x + 0.5) * (x + 5.5).ln();
    let series = C.iter().enumerate().fold(1.000_000_000_190_015, |sum, (at, c)| sum + c / (x + at as f64 + 1.0));
    -tmp + (2.506_628_274_631_000_5 * series / x).ln()
}

/// Regularized incomplete beta, by its continued fraction.
fn beta(x: f64, a: f64, b: f64) -> f64 {
    if x <= 0.0 { return 0.0 }
    if x >= 1.0 { return 1.0 }
    let front = (ln_gamma(a + b) - ln_gamma(a) - ln_gamma(b) + a * x.ln() + b * (1.0 - x).ln()).exp();
    if x < (a + 1.0) / (a + b + 2.0) { front * fraction(x, a, b) / a } else { 1.0 - front * fraction(1.0 - x, b, a) / b }
}

fn fraction(x: f64, a: f64, b: f64) -> f64 {
    let safe = |v: f64| if v.abs() < 1e-300 { 1e-300 } else { v };
    let (mut c, mut d) = (1.0, 1.0 / safe(1.0 - (a + b) * x / (a + 1.0)));
    let mut h = d;
    for m in 1..500 {
        let m = f64::from(m);
        let even = m * (b - m) * x / ((a + 2.0 * m - 1.0) * (a + 2.0 * m));
        d = 1.0 / safe(1.0 + even * d);
        c = safe(1.0 + even / c);
        h *= d * c;
        let odd = -(a + m) * (a + b + m) * x / ((a + 2.0 * m) * (a + 2.0 * m + 1.0));
        d = 1.0 / safe(1.0 + odd * d);
        c = safe(1.0 + odd / c);
        h *= d * c;
        if (d * c - 1.0).abs() < 1e-15 { break }
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantiles_match_published_tables() {
        for (confidence, freedom, expected) in [(0.95, 4, 2.776), (0.99, 10, 3.169), (0.95, 120, 1.980), (0.999, 4, 8.610)] {
            assert!((quantile(confidence, freedom) - expected).abs() < 2e-3, "{confidence} {freedom}");
        }
    }

    #[test]
    fn a_clean_step_is_found_at_its_commit_by_run_and_split() {
        let values: Vec<f64> = (0..40).map(|at| if at < 20 { 10.0 } else { 14.0 } + f64::from(at % 3) * 0.6).collect();
        for method in [Method::Run, Method::Split(EVIDENCE)] {
            let found = shifts(&values, method, &DEFAULTS);
            assert_eq!(found.iter().map(|shift| shift.at).collect::<Vec<_>>(), [20], "{method:?}");
        }
    }
}
