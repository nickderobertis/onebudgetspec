//! Part 2: how often each method is wrong, over generated histories with known answers.

use serde_json::{Value, json};

use crate::analysis::{DEFAULTS, Method, Settings, expected_range, level, settle, shifts, Sums};

pub const COMMITS: usize = 200;
const SHIFT_AT: usize = 100;

/// `SplitMix64`: small, seeded, and the same on every machine.
pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    pub fn normal(&mut self) -> f64 {
        (-2.0 * (1.0 - self.unit()).ln()).sqrt() * (std::f64::consts::TAU * self.unit()).cos()
    }
}

#[derive(Clone)]
pub enum Noise {
    /// Independent and bell shaped.
    Normal,
    /// A right tail, as most timings have.
    Skewed,
    /// 8 percent of measurements about ten times slower, as `budget-report-command-seconds` is.
    Spiky,
    /// Each measurement keeps half of the last one's distance from the mean.
    Drifting,
    /// Two levels that alternate, as a feature commit and its release commit do.
    TwoLevels,
    /// A third of commits repeat the last value with fresh times, so no replay is visible.
    HiddenReplays,
    /// Resampled from one steady real timing budget each, named in the report.
    Real(Vec<Vec<f64>>),
}

pub struct History {
    pub values: Vec<f64>,
    /// The commit each distinct measurement first appeared on.
    pub commit: Vec<usize>,
}

/// One budget of `COMMITS` commits, mean 1000, deviation 50, replays already dropped. A shift of `size`
/// true deviations starts at commit `at`, which always measures: the change that moved a
/// figure also misses the cache.
fn history(noise: &Noise, replay: f64, size: f64, at: usize, random: &mut Random) -> History {
    let pool = match noise {
        Noise::Real(pools) => pools[(random.next() % pools.len() as u64) as usize].as_slice(),
        _ => &[],
    };
    let (mut values, mut commit, mut last, mut phase) = (Vec::new(), Vec::new(), 0.0, 0.0);
    for now in 0..COMMITS {
        if now > 0 && now != at && random.unit() < replay {
            continue;
        }
        phase = 1.0 - phase;
        // Each shape is scaled to mean 0 and deviation 1 before the level is added.
        let z = match noise {
            Noise::Normal => random.normal(),
            Noise::Skewed => {
                let sigma = 0.385_f64;
                let spread = (sigma * sigma).exp();
                ((sigma * random.normal()).exp() - spread.sqrt()) / (spread * (spread - 1.0)).sqrt()
            }
            Noise::Spiky => {
                let slow = if random.unit() < 0.08 { 9.0 } else { 0.0 };
                (slow + 0.2 * random.normal() - 0.72) / (81.0_f64 * 0.08 * 0.92 + 0.04).sqrt()
            }
            Noise::Drifting => 0.5 * last + 0.75_f64.sqrt() * random.normal(),
            Noise::TwoLevels => (if phase > 0.5 { 0.9 } else { -0.9 }) + 0.19_f64.sqrt() * random.normal(),
            Noise::HiddenReplays => {
                if now != at && now > 0 && random.unit() < 1.0 / 3.0 { last } else { random.normal() }
            }
            Noise::Real(_) => pool[(random.next() % pool.len() as u64) as usize],
        };
        last = z;
        values.push(1000.0 + 50.0 * (z + if now >= at { size } else { 0.0 }));
        commit.push(now);
    }
    History { values, commit }
}

/// Run `trials` seeded histories across every core and collect what each gives.
fn each<T: Send>(trials: usize, seed: u64, work: impl Fn(&mut Random) -> T + Sync) -> Vec<T> {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    std::thread::scope(|scope| {
        let work = &work;
        let threads: Vec<_> = (0..cores)
            .map(|core| {
                scope.spawn(move || {
                    (core..trials).step_by(cores).map(|trial| work(&mut Random(seed ^ (trial as u64).wrapping_mul(0xA24B_AED4_963E_E407)))).collect::<Vec<T>>()
                })
            })
            .collect();
        threads.into_iter().flat_map(|thread| thread.join().unwrap_or_default()).collect()
    })
}

fn share(part: usize, whole: usize) -> f64 {
    (part as f64 / whole.max(1) as f64 * 1e4).round() / 1e4
}

pub fn percentile(sorted: &[f64], at: f64) -> Option<f64> {
    let last = sorted.len().checked_sub(1)?;
    Some((sorted[(at * last as f64).round() as usize] * 100.0).round() / 100.0)
}

/// The shifts whose size, over the whole of both finished steps, still passes the size gate.
pub fn ranked(values: &[f64], found: &[crate::analysis::Shift], set: &Settings) -> Vec<crate::analysis::Shift> {
    settle(values, found, set).into_iter().filter(|shift| shift.noise_ratio >= set.min_noise_ratio).collect()
}

/// Shares of unchanged budgets called changed: at any moment of the history, and still at
/// its end once a shift must keep its size to stay a change.
pub fn false_share(noise: &Noise, method: Method, set: &Settings, trials: usize) -> (f64, f64) {
    let wrong = each(trials, 11, |random| {
        let one = history(noise, 0.3, 0.0, COMMITS, random);
        let found = shifts(&one.values, method, set);
        (!found.is_empty(), !ranked(&one.values, &found, set).is_empty())
    });
    let count = |pick: fn(&(bool, bool)) -> bool| share(wrong.iter().filter(|one| pick(one)).count(), trials);
    (count(|one| one.0), count(|one| one.1))
}

pub fn power(noise: &Noise, method: Method, set: &Settings, size: f64, at: usize, trials: usize) -> Value {
    let found = each(trials, 29, |random| {
        let one = history(noise, 0.3, size, at, random);
        let total = shifts(&one.values, method, set);
        let hit = *total.iter().find(|shift| one.commit[shift.seen] >= at && shift.amount > 0.0)?;
        let settled = settle(&one.values, &total, set);
        let ratio = settled.iter().find(|s| s.at == hit.at).map_or(hit.noise_ratio, |s| s.noise_ratio);
        Some((one.commit[hit.seen] - at + 1, one.commit[hit.at].abs_diff(at), ratio))
    });
    let hits: Vec<_> = found.iter().flatten().collect();
    let mut delay: Vec<f64> = hits.iter().map(|hit| hit.0 as f64).collect();
    let mut sizes: Vec<f64> = hits.iter().map(|hit| hit.2).collect();
    delay.sort_by(f64::total_cmp);
    sizes.sort_by(f64::total_cmp);
    json!({
        "found": share(hits.len(), trials),
        "still_a_change_at_the_end": share(hits.iter().filter(|hit| hit.2 >= set.min_noise_ratio).count(), trials),
        "commits_until_found": [percentile(&delay, 0.5), percentile(&delay, 0.9)],
        "right_commit": share(hits.iter().filter(|hit| hit.1 == 0).count(), hits.len()),
        "within_two": share(hits.iter().filter(|hit| hit.1 <= 2).count(), hits.len()),
        "reported_size": [percentile(&sizes, 0.1), percentile(&sizes, 0.5), percentile(&sizes, 0.9)],
    })
}

/// Share of single new results of an unchanged budget falling outside the expected range,
/// after `count` distinct measurements.
fn single_result(noise: &Noise, set: &Settings, count: usize, trials: usize) -> f64 {
    let outside = each(trials, 43, |random| {
        let one = history(noise, 0.0, 0.0, COMMITS, random);
        let sums = Sums::new(&one.values);
        let (low, high) = expected_range(&level(&sums, 0, count, set.noise_floor_percent), count, set.confidence);
        !(low..=high).contains(&one.values[count])
    });
    share(outside.iter().filter(|outside| **outside).count(), trials)
}

pub fn named_noises(real: Vec<Vec<f64>>) -> Vec<(&'static str, Noise)> {
    vec![
        ("normal", Noise::Normal),
        ("skewed", Noise::Skewed),
        ("spiky", Noise::Spiky),
        ("drifting", Noise::Drifting),
        ("two-levels", Noise::TwoLevels),
        ("hidden-replays", Noise::HiddenReplays),
        ("real", Noise::Real(real)),
    ]
}

pub const METHODS: [(&str, Method); 3] = [
    ("run", Method::Run),
    ("window", Method::Window),
    ("split", Method::Split(crate::analysis::EVIDENCE)),
];

pub fn compare(real: &[Vec<f64>], trials: usize) -> Value {
    let noises = named_noises(real.to_vec());
    let mut answer = serde_json::Map::new();
    for (name, method) in METHODS {
        let mut one = serde_json::Map::new();
        let wrong: serde_json::Map<_, _> =
            noises.iter().map(|(shape, noise)| ((*shape).into(), json!(false_share(noise, method, &DEFAULTS, trials)))).collect();
        one.insert("unchanged_called_changed".into(), wrong.into());
        for (shape, noise) in &noises {
            for at in if *shape == "normal" { vec![SHIFT_AT, 20] } else { vec![SHIFT_AT] } {
                let sizes: serde_json::Map<_, _> = [2.0, 3.0, 4.0, 6.0]
                    .iter()
                    .map(|size| (format!("{size}"), power(noise, method, &DEFAULTS, *size, at, trials / 4)))
                    .collect();
                one.insert(format!("shift_at_{at}_{shape}"), sizes.into());
            }
        }
        answer.insert(name.into(), one.into());
    }
    let single: serde_json::Map<_, _> = noises
        .iter()
        .map(|(shape, noise)| {
            ((*shape).into(), json!({"after_5": single_result(noise, &DEFAULTS, 5, trials), "after_20": single_result(noise, &DEFAULTS, 20, trials), "after_100": single_result(noise, &DEFAULTS, 100, trials)}))
        })
        .collect();
    answer.insert("one_result_outside_expected_range".into(), single.into());
    Value::Object(answer)
}

/// The evidence level, which the five settings do not hold: what each level costs and buys.
pub fn evidence(real: &[Vec<f64>], trials: usize) -> Value {
    let noises = named_noises(real.to_vec());
    let levels = [1e-3, 1e-4, 1e-5, 1e-6, 1e-7].map(|level| {
        let wrong: serde_json::Map<_, _> = noises.iter().map(|(shape, noise)| ((*shape).into(), json!(false_share(noise, Method::Split(level), &DEFAULTS, trials)))).collect();
        let finds: serde_json::Map<_, _> = [(20, 3.0), (20, 4.0), (20, 6.0), (100, 3.0), (100, 4.0), (100, 6.0)]
            .iter()
            .map(|(at, size)| (format!("{size}x_at_{at}"), power(&Noise::Normal, Method::Split(level), &DEFAULTS, *size, *at, trials / 2)))
            .collect();
        (format!("{level:e}"), json!({"unchanged_called_changed": wrong, "shifts": finds}))
    });
    Value::Object(levels.into_iter().collect())
}

/// Each setting alone, lower and higher, under the recommended method.
pub fn settings(real: &[Vec<f64>], trials: usize) -> Value {
    let noises = named_noises(real.to_vec());
    let method = Method::Split(crate::analysis::EVIDENCE);
    let mut rows = serde_json::Map::new();
    for (name, set) in std::iter::once(("defaults".to_owned(), DEFAULTS)).chain(crate::real::variants()) {
        let wrong: serde_json::Map<_, _> = noises.iter().map(|(shape, noise)| ((*shape).into(), json!(false_share(noise, method, &set, trials)))).collect();
        let finds: serde_json::Map<_, _> = [(20, 4.0), (100, 2.0), (100, 3.0), (100, 4.0), (100, 6.0)]
            .iter()
            .map(|(at, size)| (format!("{size}x_at_{at}"), power(&Noise::Normal, method, &set, *size, *at, trials / 2)))
            .collect();
        let single = json!({"normal_after_5": single_result(&Noise::Normal, &set, 5, trials), "normal_after_100": single_result(&Noise::Normal, &set, 100, trials), "real_after_5": single_result(&noises[6].1, &set, 5, trials), "real_after_100": single_result(&noises[6].1, &set, 100, trials)});
        rows.insert(name, json!({"unchanged_called_changed": wrong, "shifts": finds, "one_result_outside": single}));
    }
    Value::Object(rows)
}
