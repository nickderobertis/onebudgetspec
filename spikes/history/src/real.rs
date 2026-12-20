//! Part 2, over the saved history `fetch` read: what each method calls changed, and why a
//! reader might agree.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

use onebudgetspec_core::comparison::BudgetRun;
use onebudgetspec_core::{Direction, report::CheckResult};
use serde_json::{Value, json};

use crate::analysis::{DEFAULTS, EVIDENCE, LARGEST_RATIO, Method, Settings, Shift, Sums, expected_range, level, settle, shifts};
use crate::fetch::{Commit, REPOSITORIES};
use crate::methods::{METHODS, ranked};

pub struct Series {
    pub repo: &'static str,
    pub id: String,
    pub unit: String,
    pub direction: Direction,
    pub values: Vec<f64>,
    /// Index into the base log of the commit each distinct measurement first appeared on.
    pub commit: Vec<usize>,
    pub points: usize,
    /// Distinct by time yet equal to the one before: a constant, or a replay nobody can see.
    pub equal_to_previous: usize,
}

type Logs = BTreeMap<&'static str, Vec<Commit>>;

pub fn load(data: &Path) -> Result<(Vec<Series>, Logs), String> {
    let (mut all, mut logs) = (Vec::new(), Logs::new());
    for repo in REPOSITORIES {
        let read = |kind: &str| fs::read(data.join(format!("{repo}.{kind}.json"))).map_err(|e| format!("{repo}: {e}; run `fetch` first"));
        let mut log: Vec<Commit> = serde_json::from_slice(&read("commits")?).map_err(|e| e.to_string())?;
        log.reverse();
        let place: HashMap<&str, usize> = log.iter().enumerate().map(|(at, commit)| (commit.sha.as_str(), at)).collect();
        let mut runs: Vec<BudgetRun> = serde_json::from_slice(&read("runs")?).map_err(|e| e.to_string())?;
        runs.sort_by_key(|run| place.get(run.head_sha.as_str()).copied());
        let mut held: BTreeMap<(String, String), Vec<(usize, CheckResult)>> = BTreeMap::new();
        for run in runs {
            let Some(at) = place.get(run.head_sha.as_str()) else { continue };
            for result in run.results.results {
                if result.actual.is_some() {
                    held.entry((result.file.clone(), result.id.clone())).or_default().push((*at, result));
                }
            }
        }
        for ((_, id), points) in held {
            let Some((_, last)) = points.last() else { continue };
            let (unit, direction, count) = (last.unit.clone(), last.direction, points.len());
            let (mut values, mut commit, mut before, mut equal) = (Vec::new(), Vec::new(), None, 0);
            for (at, result) in &points {
                let times = (result.started_at, result.ended_at);
                let Some(actual) = result.actual.filter(|_| before != Some(times)) else { continue };
                equal += usize::from(values.last() == Some(&actual));
                values.push(actual);
                commit.push(*at);
                before = Some(times);
            }
            all.push(Series { repo, id, unit, direction, values, commit, points: count, equal_to_previous: equal });
        }
        logs.insert(repo, log);
    }
    Ok((all, logs))
}

fn varies(series: &Series) -> bool {
    let mut seen: Vec<u64> = series.values.iter().map(|value| value.to_bits()).collect();
    seen.sort_unstable();
    seen.dedup();
    seen.len() >= 15 && series.values.len() >= 40
}

/// Real noise to resample: budgets that vary and in which no method sees any change, each
/// scaled to mean 0 and deviation 1.
pub fn steady(all: &[Series]) -> Vec<(String, Vec<f64>)> {
    all.iter()
        .filter(|one| varies(one) && METHODS.iter().all(|(name, method)| *name == "window" || shifts(&one.values, *method, &DEFAULTS).is_empty()))
        .map(|one| (one.id.clone(), scaled(&one.values)))
        .collect()
}

fn scaled(values: &[f64]) -> Vec<f64> {
    let whole = level(&Sums::new(values), 0, values.len(), 0.0);
    values.iter().map(|value| (value - whole.mean) / whole.noise).collect()
}

/// How strongly each measurement follows the one before it.
fn follows(values: &[f64]) -> f64 {
    let z = scaled(values);
    z.windows(2).map(|pair| pair[0] * pair[1]).sum::<f64>() / (z.len() - 1) as f64
}

fn round(value: f64) -> f64 {
    format!("{value:.3e}").parse().unwrap_or(value)
}

/// Every shift found, largest first. With `kept`, only those still passing the size gate
/// over the whole of both steps, which is what the recommended rule calls a change.
fn changes(all: &[Series], method: Method, set: &Settings, kept: bool) -> Vec<(usize, Shift)> {
    let mut rows: Vec<(usize, Shift)> = all
        .iter()
        .enumerate()
        .flat_map(|(at, one)| {
            let found = shifts(&one.values, method, set);
            let sized = if kept { ranked(&one.values, &found, set) } else { settle(&one.values, &found, set) };
            sized.into_iter().map(move |shift| (at, shift))
        })
        .collect();
    rows.sort_by(|a, b| b.1.noise_ratio.total_cmp(&a.1.noise_ratio).then_with(|| all[a.0].id.cmp(&all[b.0].id)));
    rows
}

pub fn main(data: &Path) -> Result<Value, String> {
    let (all, logs) = load(data)?;
    let split = Method::Split(EVIDENCE);
    let found = changes(&all, split, &DEFAULTS, false);
    let listed: Vec<Value> = found
        .iter()
        .map(|(at, shift)| {
            let (one, log) = (&all[*at], &logs[all[*at].repo]);
            let (first, last) = (one.commit[shift.at - 1] + 1, one.commit[shift.at]);
            let worse = matches!(one.direction, Direction::Max) == (shift.amount > 0.0);
            let before = one.values[..shift.at].iter().rev().take(4).rev().copied().map(round).collect::<Vec<_>>();
            let after = one.values[shift.at..].iter().take(5).copied().map(round).collect::<Vec<_>>();
            json!({
                "repository": one.repo, "budget": one.id, "unit": one.unit, "state": if worse { "worse" } else { "better" },
                "amount": round(shift.amount), "noise_ratio": round(shift.noise_ratio), "still_a_change": shift.noise_ratio >= DEFAULTS.min_noise_ratio,
                "around": [before, after],
                "suspects": log[first..=last].iter().rev().take(4).map(|commit| format!("{} {}", &commit.sha[..8], commit.summary)).collect::<Vec<_>>(),
                "suspects_total": last - first + 1,
                "seen_after_commits": one.commit[shift.seen] - last + 1,
            })
        })
        .collect();
    let by_method: BTreeMap<&str, Vec<String>> = METHODS
        .iter()
        .map(|(name, method)| {
            let rows = changes(&all, *method, &DEFAULTS, true).iter().map(|(at, s)| format!("{} {} x{:.1}", all[*at].id, &logs[all[*at].repo][all[*at].commit[s.at]].sha[..8], s.noise_ratio)).collect();
            (*name, rows)
        })
        .collect();

    // Every base result judged as if it were a pull request's newest one.
    let mut single = json!({});
    for (name, kept) in [("timings_and_other_varying", true), ("never_or_rarely_varying", false)] {
        let (mut judged, mut outside, mut adverse, mut today) = (0, 0, 0, 0);
        for one in all.iter().filter(|one| varies(one) == kept) {
            let steps = shifts(&one.values, split, &DEFAULTS);
            let sums = Sums::new(&one.values);
            for now in 0..one.values.len() {
                let start = steps.iter().take_while(|shift| shift.seen < now).last().map_or(0, |shift| shift.at);
                if now - start < DEFAULTS.min_measurements { continue }
                let sign = if matches!(one.direction, Direction::Max) { 1.0 } else { -1.0 };
                let base = level(&sums, start, now, DEFAULTS.noise_floor_percent);
                let (low, high) = expected_range(&base, now - start, DEFAULTS.confidence);
                let recent = level(&sums, now.saturating_sub(20), now, 0.0);
                let value = one.values[now];
                judged += 1;
                outside += usize::from(value < low || value > high);
                adverse += usize::from((value > high && sign > 0.0) || (value < low && sign < 0.0));
                today += usize::from(sign * (value - recent.mean) >= recent.noise && sign * (value - recent.mean) > 0.0);
            }
        }
        single[name] = json!({"results_judged": judged, "outside_expected_range": outside, "flagged_adverse": adverse, "flagged_by_todays_one_deviation": today});
    }

    // The same newest history, begun later: does the current baseline start elsewhere?
    let mut windows = serde_json::Map::new();
    for keep in [100, 50, 20] {
        let (mut compared, mut differ) = (0, Vec::new());
        for one in all.iter().filter(|one| one.values.len() > keep) {
            let cut = one.values.len() - keep;
            let whole = shifts(&one.values, split, &DEFAULTS).last().map_or(0, |shift| shift.at);
            let part = shifts(&one.values[cut..], split, &DEFAULTS).last().map_or(0, |shift| shift.at) + cut;
            compared += 1;
            if whole.max(cut) != part { differ.push(one.id.clone()) }
        }
        windows.insert(format!("newest_{keep}"), json!({"budgets": compared, "current_step_starts_elsewhere": differ}));
    }

    let mut settings = serde_json::Map::new();
    let base: BTreeMap<(usize, usize), f64> = found.iter().filter(|(_, s)| s.noise_ratio >= DEFAULTS.min_noise_ratio).map(|(at, s)| ((*at, s.at), s.noise_ratio)).collect();
    for (name, set) in variants() {
        let now = changes(&all, split, &set, true);
        let same: Vec<_> = now.iter().filter(|(at, s)| base.contains_key(&(*at, s.at))).collect();
        let resized = same.iter().filter(|(at, s)| (base[&(*at, s.at)] / s.noise_ratio - 1.0).abs() > 1e-9).count();
        let was: Vec<f64> = same.iter().map(|(at, s)| base[&(*at, s.at)]).collect();
        let swapped = was.windows(2).filter(|pair| pair[0] < pair[1]).count();
        settings.insert(name, json!({
            "changes": now.len(), "same_as_default": same.len(), "of_those_with_another_size": resized, "of_those_out_of_default_order": swapped,
            "only_here": now.iter().filter(|(at, s)| !base.contains_key(&(*at, s.at))).map(|(at, s)| format!("{} {:.2}", all[*at].id, s.noise_ratio)).collect::<Vec<_>>(),
            "lost": base.keys().filter(|(at, s)| !now.iter().any(|(a, b)| a == at && b.at == *s)).map(|(at, _)| all[*at].id.clone()).collect::<Vec<_>>(),
        }));
    }

    let varying: Vec<&Series> = all.iter().filter(|one| varies(one)).collect();
    let follow: BTreeMap<&str, f64> = varying.iter().map(|one| (one.id.as_str(), round(follows(&one.values)))).collect();
    let fractional = |one: &&&Series| one.values.iter().any(|value| value.fract() != 0.0);
    Ok(json!({
        "budgets": all.len(), "varying": varying.len(),
        "points": all.iter().map(|one| one.points).sum::<usize>(),
        "replays_with_the_same_times": all.iter().map(|one| one.points - one.values.len()).sum::<usize>(),
        "budgets_with_such_replays": all.iter().filter(|one| one.points > one.values.len()).map(|one| one.id.clone()).collect::<Vec<_>>(),
        "fractional_budgets_repeating_a_value_under_new_times": varying.iter().filter(fractional).filter(|one| one.equal_to_previous > 0)
            .map(|one| (one.id.clone(), format!("{} of {}", one.equal_to_previous, one.values.len()))).collect::<BTreeMap<_, _>>(),
        "baselines_at_exactly_zero": all.iter().filter(|one| one.values.iter().all(|v| *v == 0.0)).map(|one| one.id.clone()).collect::<Vec<_>>(),
        "largest_ratio_reported": LARGEST_RATIO,
        "each_measurement_follows_the_last": follow,
        "noise_resampled_from": steady(&all).into_iter().map(|(id, _)| id).collect::<Vec<_>>(),
        "changes": listed, "changes_by_method": by_method, "one_result": single, "begun_later": windows, "settings": settings,
    }))
}

/// Each setting alone, lower and higher than its default.
pub fn variants() -> Vec<(String, Settings)> {
    let d = DEFAULTS;
    vec![
        ("min_noise_ratio=2".into(), Settings { min_noise_ratio: 2.0, ..d }),
        ("min_noise_ratio=4".into(), Settings { min_noise_ratio: 4.0, ..d }),
        ("confidence=0.95".into(), Settings { confidence: 0.95, ..d }),
        ("confidence=0.999".into(), Settings { confidence: 0.999, ..d }),
        ("min_measurements=3".into(), Settings { min_measurements: 3, ..d }),
        ("min_measurements=10".into(), Settings { min_measurements: 10, ..d }),
        ("min_measurements_after=2".into(), Settings { min_measurements_after: 2, ..d }),
        ("min_measurements_after=5".into(), Settings { min_measurements_after: 5, ..d }),
        ("noise_floor_percent=0.5".into(), Settings { noise_floor_percent: 0.5, ..d }),
        ("noise_floor_percent=3".into(), Settings { noise_floor_percent: 3.0, ..d }),
    ]
}
