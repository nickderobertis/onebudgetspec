//! One stretch's distinct measurements split into baseline steps, by the shift rule and the
//! gradual-move rule the module documentation states.
//!
//! Every index here is into the distinct measurements, replays already removed. A split may
//! resume inside a step whose earlier measurements a compact history keeps only as a
//! [`Block`]: they are the first indexes, counted in every mean and deviation, and in a line
//! where the block states how they lie along their order, but no split falls among them. Values are scaled by a power of two
//! first, so that sums of squares of figures near the largest finite number stay finite;
//! scaling by a power of two is exact, and every rule here is the same at any scale.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use super::{
    AnalysisSettings, GRADUAL_EVIDENCE, GRADUAL_MIN_MEASUREMENTS, GRADUAL_SHARE, LARGEST_RATIO,
    Noise, SHIFT_EVIDENCE,
};

/// Why a stretch's figures give no baseline: finite values whose statistics are not.
pub(super) const NOT_FINITE: &str =
    "the measurements' mean, deviation or change exceeds the largest finite number";

/// Distinct measurements a compact history no longer holds one by one: how many, their mean,
/// the deviation of them around it, and, where it states it, how they lie along their order:
/// the sum of each one's distance from their middle index times its distance from their mean.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Block {
    pub count: usize,
    pub mean: f64,
    pub sd: f64,
    pub line: Option<f64>,
}

impl Block {
    /// The measurements of `values`, worked out at a power of two's scale as [`segment`]'s
    /// are, so that figures near the largest finite number keep a finite mean and deviation;
    /// how they lie along their order is left unstated where it passes that number.
    pub(super) fn of(values: &[f64]) -> Self {
        let scale = scale_of(values, None);
        let count = values.len();
        let mean = values.iter().map(|value| value / scale).sum::<f64>() / real(count.max(1));
        let around: f64 = values
            .iter()
            .map(|value| (value / scale - mean).powi(2))
            .sum();
        let middle = real(count.saturating_sub(1)) / 2.0;
        let line: f64 = values
            .iter()
            .enumerate()
            .map(|(index, value)| (real(index) - middle) * (value / scale - mean))
            .sum();
        Self {
            count,
            mean,
            sd: if count > 1 {
                (around / real(count - 1)).sqrt()
            } else {
                0.0
            },
            line: Some(line),
        }
        .scaled_by(scale)
    }

    /// These figures times `scale`, a power of two.
    fn scaled_by(self, scale: f64) -> Self {
        Self {
            mean: self.mean * scale,
            sd: self.sd * scale,
            line: self
                .line
                .map(|line| line * scale)
                .filter(|line| line.is_finite()),
            ..self
        }
    }

    /// These measurements and `later`, the ones after them, together, worked out at a power
    /// of two's scale as [`Block::of`]'s are.
    pub(super) fn join(self, later: Self) -> Self {
        let scale = scale_of(&[self.mean, later.mean, self.sd, later.sd], None);
        let down = |block: Self| Self {
            mean: block.mean / scale,
            sd: block.sd / scale,
            line: block.line.map(|line| line / scale),
            ..block
        };
        down(self).join_at_scale(down(later)).scaled_by(scale)
    }

    fn join_at_scale(self, later: Self) -> Self {
        if self.count == 0 {
            return later;
        }
        if later.count == 0 {
            return self;
        }
        let (left, right) = (real(self.count), real(later.count));
        let count = self.count + later.count;
        let whole = real(count);
        let mean = self.mean + (later.mean - self.mean) * right / whole;
        let squares = self.sd.powi(2) * (left - 1.0)
            + later.sd.powi(2) * (right - 1.0)
            + (later.mean - self.mean).powi(2) * left * right / whole;
        // Each part's own sum, and each part's middle and mean against the whole's.
        let middle = (whole - 1.0) / 2.0;
        let (first, second) = ((left - 1.0) / 2.0, left + (right - 1.0) / 2.0);
        let line = self.line.zip(later.line).map(|(one, other)| {
            one + other
                + left * (first - middle) * (self.mean - mean)
                + right * (second - middle) * (later.mean - mean)
        });
        Self {
            count,
            mean,
            sd: if count > 1 {
                (squares.max(0.0) / (whole - 1.0)).sqrt()
            } else {
                0.0
            },
            line,
        }
    }
}

/// A step, as indexes into the distinct measurements and its level.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Segment {
    pub from: usize,
    pub to: usize,
    pub level: Level,
}

/// A step's level: its mean, its noise and how the noise was found, and its expected range.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Level {
    pub mean: f64,
    pub sd: f64,
    pub noise: Noise,
    pub low: f64,
    pub high: f64,
}

/// A move's size. Inside `segment` its `amount` is in the scaled values until `unscale`
/// multiplies it back; `percent` and `noise_ratio` are ratios, which scaling leaves as
/// they are.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Size {
    pub amount: f64,
    pub percent: Option<f64>,
    pub noise_ratio: f64,
}

/// A substantial change from the step before `step` into it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Move {
    /// A lasting shift, its size over the whole of both steps; the new step's first
    /// measurement is its first at the new level.
    Shift { step: usize, size: Size },
    /// A gradual move over the distinct measurements `first..=last`, the deviation around
    /// its line `deviation`.
    Gradual {
        step: usize,
        first: usize,
        last: usize,
        size: Size,
        deviation: f64,
    },
}

impl Move {
    fn size_mut(&mut self) -> &mut Size {
        match self {
            Self::Shift { size, .. } | Self::Gradual { size, .. } => size,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct Segments {
    pub steps: Vec<Segment>,
    pub moves: Vec<Move>,
}

/// Split `values` into steps, after the measurements `block` summarises, which begin the
/// first step.
///
/// # Errors
/// [`NOT_FINITE`] when a mean, deviation, range or change of these finite values is not
/// finite.
pub(super) fn segment(
    block: Option<Block>,
    values: &[f64],
    settings: &AnalysisSettings,
) -> Result<Segments, String> {
    let block = block.filter(|block| block.count > 0);
    let scale = scale_of(values, block);
    let scaled: Vec<f64> = values.iter().map(|value| value / scale).collect();
    let held_from = block.map_or(0, |block| block.count);
    let sums = Sums::new(
        block.map(|block| Block {
            mean: block.mean / scale,
            sd: block.sd / scale,
            line: block.line.map(|line| line / scale),
            ..block
        }),
        &scaled,
    );
    let rules = Rules {
        values: &scaled,
        held_from,
        line_from: if block.is_some_and(|block| block.line.is_some()) {
            0
        } else {
            held_from
        },
        sums: &sums,
        settings,
        before: RefCell::new((usize::MAX, Vec::new())),
    };
    let total = held_from + scaled.len();
    let mut bounds = vec![0];
    // Each gradual move by the first measurement of the step it leads into.
    let mut gradual: Vec<(usize, Move)> = Vec::new();
    let mut start = 0;
    for end in held_from.max(1)..=total {
        if let Some(at) = rules.split(start, end) {
            bounds.push(at);
            start = at;
        } else if let Some((first, size, deviation)) = rules.gradual(start, end) {
            // A move whose line reaches into a block begins its new step after the block.
            let at = (end - (end - first) / 3).max(held_from);
            let found = Move::Gradual {
                step: bounds.len(),
                first,
                last: end - 1,
                size,
                deviation,
            };
            gradual.push((at, found));
            bounds.push(at);
            start = at;
        }
    }
    bounds.push(total);
    // Every bound is past the one before, so no step is empty.
    let steps: Vec<Segment> = bounds
        .windows(2)
        .map(|pair| Segment {
            from: pair[0],
            to: pair[1],
            level: rules.level(pair[0], pair[1]),
        })
        .collect();
    let moves = (1..steps.len())
        .filter_map(
            |step| match gradual.iter().find(|(at, _)| *at == steps[step].from) {
                Some((_, found)) => Some(*found),
                None => shift(&steps[step - 1].level, &steps[step].level, settings)
                    .map(|size| Move::Shift { step, size }),
            },
        )
        .collect();
    unscale(Segments { steps, moves }, scale)
}

/// The power of two every value is divided by: 1 unless the largest is so large that its
/// square would not be finite.
fn scale_of(values: &[f64], block: Option<Block>) -> f64 {
    let largest = values
        .iter()
        .chain(block.as_ref().map(|block| &block.mean))
        .fold(0.0_f64, |most, value| most.max(value.abs()));
    if largest < 2.0_f64.powi(400) {
        return 1.0;
    }
    // The largest finite value is under 2^1024, so its exponent is at most 1023.
    let exponent = largest.log2().floor().min(1023.0);
    let mut scale = 1.0;
    let mut reached = 0.0;
    while reached < exponent {
        scale *= 2.0;
        reached += 1.0;
    }
    scale
}

fn unscale(mut segments: Segments, scale: f64) -> Result<Segments, String> {
    for step in &mut segments.steps {
        let level = &mut step.level;
        for figure in [
            &mut level.mean,
            &mut level.sd,
            &mut level.low,
            &mut level.high,
        ] {
            *figure *= scale;
            if !figure.is_finite() {
                return Err(NOT_FINITE.into());
            }
        }
    }
    for found in &mut segments.moves {
        if let Move::Gradual { deviation, .. } = found {
            *deviation *= scale;
        }
        let size = found.size_mut();
        size.amount *= scale;
        if !size.amount.is_finite() {
            return Err(NOT_FINITE.into());
        }
    }
    Ok(segments)
}

/// A shift's size over the whole of both steps, when it is still a substantial change.
pub(super) fn shift(before: &Level, after: &Level, settings: &AnalysisSettings) -> Option<Size> {
    let amount = after.mean - before.mean;
    let noise_ratio = ratio(amount, moved_noise(before, after.mean, settings));
    (noise_ratio >= settings.min_noise_ratio).then(|| Size {
        amount,
        percent: percent(amount, before.mean),
        noise_ratio,
    })
}

/// The noise a move away from `before` is measured by: its own, or, from a step at exactly
/// 0 that never varied, the floor of the level it moved to.
pub(super) fn moved_noise(before: &Level, to: f64, settings: &AnalysisSettings) -> f64 {
    if before.noise == Noise::Zero {
        floor(to, settings)
    } else {
        before.sd
    }
}

/// `amount` in multiples of `noise`, capped so that it is always finite.
pub(super) fn ratio(amount: f64, noise: f64) -> f64 {
    if amount == 0.0 {
        0.0
    } else {
        (amount.abs() / noise).min(LARGEST_RATIO)
    }
}

/// `amount` as a percentage of `from`'s size; `None` from 0 or past the finite range.
pub(super) fn percent(amount: f64, from: f64) -> Option<f64> {
    (from != 0.0)
        .then(|| amount / from.abs() * 100.0)
        .filter(|percent| percent.is_finite())
}

pub(super) fn floor(mean: f64, settings: &AnalysisSettings) -> f64 {
    settings.noise_floor_percent / 100.0 * mean.abs()
}

/// The level of a step whose mean is `mean` and whose measured deviation is `sd` over
/// `count` distinct measurements, with its expected range.
pub(super) fn level_of(mean: f64, sd: f64, count: usize, settings: &AnalysisSettings) -> Level {
    let least = floor(mean, settings);
    let (noise, kind) = if sd > 0.0 && sd >= least {
        (sd, Noise::Measured)
    } else if least > 0.0 {
        (least, Noise::Floor)
    } else {
        (0.0, Noise::Zero)
    };
    let ExpectedRange { low, high } = expected_range(mean, noise, count, settings.confidence);
    Level {
        mean,
        sd: noise,
        noise: kind,
        low,
        high,
    }
}

/// Where one new measurement of a step is expected to fall.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExpectedRange {
    /// The lower end.
    pub low: f64,
    /// The upper end.
    pub high: f64,
}

/// The expected range of a step whose mean is `mean` and whose noise is `sd` over
/// `measurements` distinct measurements, as a [`Step`](super::Step) states them: the
/// prediction interval one new measurement falls in with `confidence`, a fraction strictly
/// between 0 and 1, as [`AnalysisSettings::problem`] holds the setting to.
///
/// This is the one calculation of it. The TypeScript SDK's `expectedRange` follows it for
/// browsers, and `sdks/typescript/tests/range.test.ts` fails when the two part.
#[must_use]
pub fn expected_range(mean: f64, sd: f64, measurements: usize, confidence: f64) -> ExpectedRange {
    let n = real(measurements);
    let half =
        student(1.0 - confidence, measurements.saturating_sub(1)) * sd * (1.0 + 1.0 / n).sqrt();
    ExpectedRange {
        low: mean - half,
        high: mean + half,
    }
}

thread_local! {
    /// Each whole number as a float, from 0, and the gains of a split's candidates: kept by
    /// each thread between splits so that neither is allocated for every one.
    static GAINS: RefCell<(Vec<f64>, Vec<f64>)> = const { RefCell::new((Vec::new(), Vec::new())) };
}

struct Rules<'a> {
    /// The measurements held one by one, from index `held_from` on.
    values: &'a [f64],
    held_from: usize,
    /// The first index a line may be fitted from: 0, or `held_from` where a block does not
    /// state how its measurements lie along their order.
    line_from: usize,
    sums: &'a Sums,
    settings: &'a AnalysisSettings,
    /// The start the last split was asked from, and each of its candidates' share of the
    /// gain before the split, which no later end of the same start changes.
    before: RefCell<(usize, Vec<f64>)>,
}

impl Rules<'_> {
    fn level(&self, from: usize, to: usize) -> Level {
        let (mean, around) = self.sums.spread(from, to);
        let count = to - from;
        let sd = if count > 1 {
            (around / real(count - 1)).sqrt()
        } else {
            0.0
        };
        level_of(mean, sd, count, self.settings)
    }

    /// The split of `from..to` that leaves the least squared spread, when the shift rule
    /// accepts it.
    fn split(&self, from: usize, to: usize) -> Option<usize> {
        let settings = self.settings;
        let (least, after) = (
            settings.min_measurements as usize,
            settings.min_measurements_after as usize,
        );
        let count = to - from;
        if count < least + after {
            return None;
        }
        let sums = self.sums;
        let start = sums.total(from);
        let total = sums.total(to) - start;
        let first = (from + least).max(self.held_from);
        if first >= to {
            return None;
        }
        // Every candidate is held one by one, so their sums are consecutive entries. Each
        // candidate's share of the gain before it is kept for the later ends of this start;
        // the gains are worked out apart from each other, so the divisions run side by side,
        // then the first largest is taken.
        let totals = &sums.sum[sums.at(first)..sums.at(to)];
        let mut before = self.before.borrow_mut();
        let (asked_from, shares) = &mut *before;
        if *asked_from != from {
            *asked_from = from;
            shares.clear();
        }
        let at = GAINS.with_borrow_mut(|(counts, gains)| {
            while counts.len() <= count {
                counts.push(real(counts.len()));
            }
            let on_left = &counts[first - from..count];
            let on_right = &counts[1..=to - first];
            let known = shares.len();
            if known < totals.len() {
                shares.extend(totals[known..].iter().zip(&on_left[known..]).map(
                    |(prefix, on_left)| {
                        let left = prefix - start;
                        left * left / on_left
                    },
                ));
            }
            gains.clear();
            gains.extend(
                totals
                    .iter()
                    .zip(shares.iter())
                    .zip(on_right.iter().rev())
                    .map(|((prefix, share), on_right)| {
                        let right = total - (prefix - start);
                        share + right * right / on_right
                    }),
            );
            first_largest(gains).map(|index| first + index)
        })?;
        // A best split nearer the end means the new level is still too young to place.
        if to - at < after {
            return None;
        }
        let before = self.level(from, at);
        let new = self.level(at, to);
        let amount = new.mean - before.mean;
        if ratio(amount, moved_noise(&before, new.mean, settings)) < settings.min_noise_ratio {
            return None;
        }
        let middle = f64::midpoint(before.mean, new.mean);
        // `to - after` is at or past the split, so these are all held one by one.
        if self.values[to - after - self.held_from..to - self.held_from]
            .iter()
            .any(|value| (*value > middle) != (new.mean > before.mean))
        {
            return None;
        }
        let (_, left) = sums.spread(from, at);
        let (_, right) = sums.spread(at, to);
        // Two levels that never varied have no noise to test against: the size gate decides.
        if left + right == 0.0 {
            return Some(at);
        }
        let (pooled, width) = {
            let pooled = ((left + right) / real(count - 2))
                .sqrt()
                .max(floor(before.mean, settings));
            (pooled, (1.0 / real(at - from) + 1.0 / real(to - at)).sqrt())
        };
        (amount.abs() >= student(SHIFT_EVIDENCE, count - 2) * pooled * width).then_some(at)
    }

    /// Where a gradual move over `from..to` begins, its size and the deviation around its
    /// line, when the gradual-move rule finds one.
    fn gradual(&self, from: usize, to: usize) -> Option<(usize, Size, f64)> {
        let from = from.max(self.line_from);
        let count = to.saturating_sub(from);
        if count < GRADUAL_MIN_MEASUREMENTS {
            return None;
        }
        let line = self.sums.line(from, to);
        let noise = line.residual.max(floor(line.mean, self.settings));
        let change = line.slope * line.length;
        let size = GRADUAL_SHARE * self.settings.min_noise_ratio * noise;
        if change.abs() < size || change == 0.0 {
            return None;
        }
        if noise > 0.0
            && line.slope.abs() < student(GRADUAL_EVIDENCE, count - 2) * noise / line.spread
        {
            return None;
        }
        Some((
            from,
            Size {
                amount: change,
                percent: percent(change, line.start),
                noise_ratio: ratio(change, noise),
            },
            line.residual,
        ))
    }
}

/// The index of the first of `gains` no later one exceeds, as a scan keeping the first
/// and taking each one greater finds it: the first when it is not a number, which nothing
/// exceeds, else the first equal to the largest of those that are numbers.
fn first_largest(gains: &[f64]) -> Option<usize> {
    let &first = gains.first()?;
    if first.is_nan() {
        return Some(0);
    }
    // Four running maxima side by side, each skipping what is not a number as the scan does.
    let larger = |most: f64, gain: f64| if gain > most { gain } else { most };
    let mut lanes = [first; 4];
    let chunks = gains.chunks_exact(4);
    let rest = chunks.remainder();
    for chunk in chunks {
        for (lane, gain) in lanes.iter_mut().zip(chunk) {
            *lane = larger(*lane, *gain);
        }
    }
    let most = rest
        .iter()
        .chain(&lanes)
        .fold(first, |most, gain| larger(most, *gain));
    // A gain is a sum of squares over positive counts, never -0.0, so ordering every float
    // totally finds the first exactly equal to the largest.
    gains.iter().position(|gain| gain.total_cmp(&most).is_eq())
}

/// A least-squares line over a range of distinct measurements, by their order.
struct Line {
    mean: f64,
    slope: f64,
    /// The fitted value at the first measurement.
    start: f64,
    /// From the first measurement's position to the last's.
    length: f64,
    /// The deviation around the line.
    residual: f64,
    /// The square root of the positions' summed squared distance from their mean.
    spread: f64,
}

/// Running sums, so that any range's mean, deviation and line is constant time. Values are
/// centred on the first one, or on a block's mean, so a long history's subtraction stays
/// exact enough. A block is one entry: its sums are reached at index 0 and at its count.
struct Sums {
    origin: f64,
    /// The measurements a block holds, whose own indexes have no entry.
    block: usize,
    sum: Vec<f64>,
    square: Vec<f64>,
    /// Each value times its index.
    weighted: Vec<f64>,
}

impl Sums {
    fn new(block: Option<Block>, values: &[f64]) -> Self {
        let origin = block.map_or_else(|| values.first().copied().unwrap_or(0.0), |b| b.mean);
        let (mut sum, mut square, mut weighted) = (vec![0.0], vec![0.0], vec![0.0]);
        let (mut a, mut b, mut c) = (0.0, 0.0, 0.0);
        let held_from = block.map_or(0, |block| block.count);
        if let Some(block) = block {
            // Centred on its own mean, a block adds nothing to the sum, its spread to the
            // squares and how it lies along its order to the weighted sum.
            b += block.sd * block.sd * real(block.count.saturating_sub(1));
            c += block.line.unwrap_or(0.0);
            sum.push(a);
            square.push(b);
            weighted.push(c);
        }
        for (index, value) in values.iter().enumerate() {
            let offset = value - origin;
            a += offset;
            b += offset * offset;
            let index = real(held_from + index);
            c += index * offset;
            sum.push(a);
            square.push(b);
            weighted.push(c);
        }
        Self {
            origin,
            block: held_from,
            sum,
            square,
            weighted,
        }
    }

    /// The entry of the sums up to measurement `index`, which is never inside a block.
    fn at(&self, index: usize) -> usize {
        if self.block == 0 || index == 0 {
            index
        } else {
            index - self.block + 1
        }
    }

    /// Mean and the sum of squared distances from it, over `from..to`.
    fn spread(&self, from: usize, to: usize) -> (f64, f64) {
        let count = real(to - from);
        let (from, to) = (self.at(from), self.at(to));
        let mean = (self.sum[to] - self.sum[from]) / count;
        let around = (self.square[to] - self.square[from] - count * mean * mean).max(0.0);
        // Rounding residue of a constant series is not noise.
        let around = if around < 1e-18 * (self.square[to] - self.square[from] + count * mean * mean)
        {
            0.0
        } else {
            around
        };
        (self.origin + mean, around)
    }

    /// The prefix sum of offsets up to measurement `index`.
    fn total(&self, index: usize) -> f64 {
        self.sum[self.at(index)]
    }

    fn line(&self, from: usize, to: usize) -> Line {
        let (mean, around) = self.spread(from, to);
        let (count, first) = (real(to - from), real(from));
        let offset_mean = mean - self.origin;
        // Positions counted from the range's first measurement: 0 to count - 1.
        let middle = (count - 1.0) / 2.0;
        let positions = count * (count * count - 1.0) / 12.0;
        let (start, end) = (self.at(from), self.at(to));
        let weighted =
            self.weighted[end] - self.weighted[start] - first * (self.sum[end] - self.sum[start]);
        let cross = weighted - count * middle * offset_mean;
        let slope = cross / positions;
        let left = (around - slope * cross).max(0.0);
        Line {
            mean,
            slope,
            start: mean - slope * middle,
            length: count - 1.0,
            residual: (left / (count - 2.0)).sqrt(),
            spread: positions.sqrt(),
        }
    }
}

/// A count or index as a float: exact, since every one here is far under 2^32.
pub(super) fn real(count: usize) -> f64 {
    f64::from(u32::try_from(count).unwrap_or(u32::MAX))
}

/// The two-sided Student t quantile leaving `outside` in both tails together, with
/// `freedom` degrees of freedom (at least 1).
pub(super) fn student(outside: f64, freedom: usize) -> f64 {
    // Budgets are worked out side by side on threads that live for one query, and a quantile
    // is the same wherever it is found: each solved is kept for the process, and each thread
    // keeps those it asked for in a table by tail, then by freedom. Two threads missing the
    // same one at once may each solve it, which is harmless, as both find the same value.
    thread_local! {
        static FOUND: RefCell<Vec<(u64, Vec<f64>)>> = const { RefCell::new(Vec::new()) };
    }
    static SOLVED: Mutex<BTreeMap<(u64, usize), f64>> = Mutex::new(BTreeMap::new());
    let freedom = freedom.max(1);
    let tail = outside.to_bits();
    let known = FOUND.with_borrow(|found| {
        found
            .iter()
            .find(|(bits, _)| *bits == tail)
            .and_then(|(_, table)| table.get(freedom).copied())
            .filter(|quantile| !quantile.is_nan())
    });
    if let Some(quantile) = known {
        return quantile;
    }
    let solved = SOLVED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&(tail, freedom))
        .copied();
    let quantile = solved.unwrap_or_else(|| {
        let quantile = solve_student(outside, freedom);
        SOLVED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((tail, freedom), quantile);
        quantile
    });
    FOUND.with_borrow_mut(|found| {
        let at = found
            .iter()
            .position(|(bits, _)| *bits == tail)
            .unwrap_or_else(|| {
                found.push((tail, Vec::new()));
                found.len() - 1
            });
        let table = &mut found[at].1;
        if table.len() <= freedom {
            table.resize(freedom + 1, f64::NAN);
        }
        table[freedom] = quantile;
    });
    quantile
}

fn solve_student(outside: f64, freedom: usize) -> f64 {
    let df = real(freedom);
    // P(|T| > t) = I(df / (df + t^2); df / 2, 1 / 2), solved for t by bisection.
    let (mut low, mut high) = (0.0_f64, 1e9_f64);
    for _ in 0..80 {
        let middle = f64::midpoint(low, high);
        if beta(df / (df + middle * middle), df / 2.0, 0.5) > outside {
            low = middle;
        } else {
            high = middle;
        }
    }
    f64::midpoint(low, high)
}

fn ln_gamma(x: f64) -> f64 {
    const C: [f64; 6] = [
        76.180_091_729_471_46,
        -86.505_320_329_416_77,
        24.014_098_240_830_91,
        -1.231_739_572_450_155,
        0.001_208_650_973_866_179,
        -5.395_239_384_953e-6,
    ];
    let tmp = x + 5.5 - (x + 0.5) * (x + 5.5).ln();
    let series = C
        .iter()
        .zip(1..)
        .fold(1.000_000_000_190_015, |sum, (c, at)| {
            sum + c / (x + f64::from(at))
        });
    -tmp + (2.506_628_274_631_000_5 * series / x).ln()
}

/// The regularized incomplete beta function, by its continued fraction.
fn beta(x: f64, a: f64, b: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let front =
        (ln_gamma(a + b) - ln_gamma(a) - ln_gamma(b) + a * x.ln() + b * (1.0 - x).ln()).exp();
    if x < (a + 1.0) / (a + b + 2.0) {
        front * fraction(x, a, b) / a
    } else {
        1.0 - front * fraction(1.0 - x, b, a) / b
    }
}

fn fraction(x: f64, a: f64, b: f64) -> f64 {
    let safe = |value: f64| if value.abs() < 1e-300 { 1e-300 } else { value };
    let (mut upper, mut lower) = (1.0, 1.0 / safe(1.0 - (a + b) * x / (a + 1.0)));
    let mut product = lower;
    for term in 1..500 {
        let term = f64::from(term);
        let even = term * (b - term) * x / ((a + 2.0 * term - 1.0) * (a + 2.0 * term));
        lower = 1.0 / safe(1.0 + even * lower);
        upper = safe(1.0 + even / upper);
        product *= lower * upper;
        let odd = -(a + term) * (a + b + term) * x / ((a + 2.0 * term) * (a + 2.0 * term + 1.0));
        lower = 1.0 / safe(1.0 + odd * lower);
        upper = safe(1.0 + odd / upper);
        product *= lower * upper;
        if (lower * upper - 1.0).abs() < 1e-15 {
            break;
        }
    }
    product
}

#[cfg(test)]
mod tests {
    use super::student;

    #[test]
    fn quantiles_match_published_tables() {
        for (confidence, freedom, expected) in [
            (0.95, 4, 2.776),
            (0.99, 10, 3.169),
            (0.95, 120, 1.980),
            (0.999, 4, 8.610),
        ] {
            assert!(
                (student(1.0 - confidence, freedom) - expected).abs() < 2e-3,
                "{confidence} {freedom}"
            );
        }
    }
}
