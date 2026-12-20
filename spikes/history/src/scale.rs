//! Part 3: the compact history file at ten times today's data. Each query is a fresh process.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use chrono::{DateTime, SecondsFormat, Utc};
use onebudgetspec_core::comparison::{BudgetRun, RollingHistory};
use onebudgetspec_core::report::ListedBudget;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::analysis::{DEFAULTS, EVIDENCE, Method, Sums, expected_range, level, shifts};
use crate::methods::{COMMITS, Random, percentile, ranked};

const REPOSITORIES: usize = 20;
const LARGEST: usize = 5_000;
const BUDGETS: usize = 10_000;
const PAGE: usize = 50;
const TREND: usize = 60;
const REPEATS: usize = 7;

/// `history-pack` exactly as the contract writes it: named members and RFC 3339 times.
#[derive(Serialize, Deserialize)]
struct Pack<'a> {
    schema_version: u32,
    #[serde(borrow)]
    repository: Cow<'a, str>,
    #[serde(borrow)]
    base_ref: Cow<'a, str>,
    catalogs: Vec<Vec<ListedBudget>>,
    #[serde(borrow)]
    reasons: Vec<Cow<'a, str>>,
    #[serde(borrow)]
    runs: Vec<PackRun<'a>>,
}

#[derive(Serialize, Deserialize)]
struct PackRun<'a> {
    #[serde(borrow)]
    head_sha: Cow<'a, str>,
    #[serde(borrow)]
    run_id: Cow<'a, str>,
    #[serde(borrow)]
    run_url: Cow<'a, str>,
    attempt: u32,
    #[serde(borrow)]
    completed_at: Cow<'a, str>,
    catalog: usize,
    #[serde(borrow)]
    results: Vec<PackResult<'a>>,
    unavailable: Vec<PackGap>,
}

#[derive(Serialize, Deserialize)]
struct PackResult<'a> {
    budget: usize,
    value: f64,
    #[serde(borrow)]
    started_at: Cow<'a, str>,
    #[serde(borrow)]
    ended_at: Cow<'a, str>,
}

#[derive(Serialize, Deserialize)]
struct PackGap {
    budget: usize,
    reason: usize,
}

/// One budget's measurements in memory, however they were stored.
#[derive(Default)]
struct Points {
    values: Vec<f64>,
    commit: Vec<u32>,
    replayed: u32,
}

struct Generated {
    catalog: Vec<ListedBudget>,
    /// Per commit, per budget: value, start and end in nanoseconds since the epoch.
    results: Vec<Vec<(f64, i64, i64)>>,
}

const START: i64 = 1_780_000_000_000_000_000;

fn generate(budgets: usize, commits: usize, templates: &[ListedBudget], seed: u64) -> Generated {
    let mut random = Random(seed);
    let catalog = (0..budgets)
        .map(|at| {
            let mut entry = templates[at % templates.len()].clone();
            entry.id = format!("{}-{at}", entry.id);
            entry.file = format!("apps/area-{}/team-{}/part-{}/{}", at % 7, at % 41, at % 211, entry.file);
            entry
        })
        .collect();
    let levels: Vec<(f64, f64, usize)> = (0..budgets)
        .map(|at| {
            let mean = 10f64.powf(random.unit() * 4.0 - 1.0);
            // A third are counts that never vary, and one in twenty shifts once.
            let cv = if at % 3 == 0 { 0.0 } else { 0.05 + 0.4 * random.unit() };
            let shift = if at % 20 == 0 { (random.next() % commits as u64) as usize } else { commits };
            (if cv == 0.0 { mean.ceil() } else { mean }, cv, shift)
        })
        .collect();
    let mut results: Vec<Vec<(f64, i64, i64)>> = Vec::new();
    for now in 0..commits {
        let row = (0..budgets)
            .map(|at| {
                let (mean, cv, shift) = levels[at];
                if now > 0 && now != shift && random.unit() < 0.3 {
                    return results[now - 1][at];
                }
                let moved = if now >= shift { mean * (1.0 + 6.0 * cv.max(0.1)) } else { mean };
                let value = if cv == 0.0 { moved.round() } else { (moved + mean * cv * random.normal()).max(mean * 0.01) };
                let start = START + now as i64 * 12_000_000_000_000 + (random.next() % 600_000_000_000) as i64;
                (value, start, start + (random.next() % 5_000_000_000) as i64)
            })
            .collect();
        results.push(row);
    }
    Generated { catalog, results }
}

fn time(nanoseconds: i64) -> String {
    DateTime::<Utc>::from_timestamp_nanos(nanoseconds).to_rfc3339_opts(SecondsFormat::Nanos, true)
}

fn sha(repo: usize, now: usize) -> String {
    let mut random = Random((repo * 1_000_003 + now) as u64);
    format!("{:016x}{:016x}{:08x}", random.next(), random.next(), random.next() >> 32)
}

fn contract_pack(made: &Generated, repo: usize) -> Vec<u8> {
    let runs = made.results.iter().enumerate().map(|(now, row)| PackRun {
        head_sha: sha(repo, now).into(),
        run_id: format!("{}", 42_000_000_000_u64 + now as u64).into(),
        run_url: format!("https://github.com/example/repository-{repo}/actions/runs/{}", 42_000_000_000_u64 + now as u64).into(),
        attempt: 1,
        completed_at: time(START + now as i64 * 12_000_000_000_000 + 700_000_000_000).into(),
        catalog: 0,
        results: row.iter().enumerate().map(|(budget, (value, start, end))| PackResult { budget, value: *value, started_at: time(*start).into(), ended_at: time(*end).into() }).collect(),
        unavailable: Vec::new(),
    });
    let pack = Pack { schema_version: 1, repository: format!("example/repository-{repo}").into(), base_ref: "main".into(), catalogs: vec![made.catalog.clone()], reasons: Vec::new(), runs: runs.collect() };
    serde_json::to_vec(&pack).unwrap_or_default()
}

/// The same content with each result as `[budget, value, start, length]`, both in whole
/// nanoseconds and the start counted from the run's own completion.
fn array_pack(made: &Generated, repo: usize) -> Vec<u8> {
    let runs: Vec<Value> = made.results.iter().enumerate().map(|(now, row)| {
        let done = START + now as i64 * 12_000_000_000_000 + 700_000_000_000;
        let results: Vec<Value> = row.iter().enumerate().map(|(budget, (value, start, end))| json!([budget, value, done - start, end - start])).collect();
        json!({"head_sha": sha(repo, now), "run_id": "42000000000", "attempt": 1, "completed_at": time(done), "catalog": 0, "results": results, "unavailable": []})
    }).collect();
    serde_json::to_vec(&json!({"schema_version": 1, "repository": "example", "base_ref": "main", "catalogs": [made.catalog], "reasons": [], "runs": runs})).unwrap_or_default()
}

/// A derived per-budget copy in the host cache: settled numbers only, replays marked.
fn derived(made: &Generated) -> Vec<u8> {
    let head = serde_json::to_vec(&made.catalog).unwrap_or_default();
    let mut out = (head.len() as u64).to_le_bytes().to_vec();
    out.extend(head);
    for at in 0..made.catalog.len() {
        let mut kept: Vec<(u32, f64)> = Vec::new();
        let mut before = (0, 0);
        let mut replayed = 0u32;
        for (now, row) in made.results.iter().enumerate() {
            let (value, start, end) = row[at];
            if before == (start, end) { replayed += 1 } else { kept.push((now as u32, value)) }
            before = (start, end);
        }
        out.extend((kept.len() as u32).to_le_bytes());
        out.extend(replayed.to_le_bytes());
        for (now, value) in kept {
            out.extend(now.to_le_bytes());
            out.extend(value.to_le_bytes());
        }
    }
    out
}

fn gzip(bytes: &[u8]) -> Result<u64, String> {
    let mut child = Command::new("gzip").arg("-6").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    let mut input = child.stdin.take().ok_or("gzip took no input")?;
    std::thread::scope(|scope| {
        scope.spawn(move || input.write_all(bytes));
        child.wait_with_output().map(|output| output.stdout.len() as u64).map_err(|error| error.to_string())
    })
}

/// Today's 20-commit file, built with the released types from real saved results.
fn rolling(made: &Generated, template: &BudgetRun) -> Vec<u8> {
    let result = &template.results.results[0];
    let runs = made.results.iter().take(20).enumerate().map(|(now, row)| {
        let mut run = template.clone();
        run.head_sha = sha(0, now);
        run.catalog.clone_from(&made.catalog);
        run.unavailable.clear();
        run.result_notes.clear();
        run.results.results = row.iter().zip(&made.catalog).map(|((value, start, end), entry)| {
            let mut one = result.clone();
            (one.id, one.file, one.labels, one.unit) = (entry.id.clone(), entry.file.clone(), entry.labels.clone(), entry.unit.clone());
            (one.threshold, one.actual) = (entry.threshold, Some(*value));
            one.headroom = Some(entry.threshold - value);
            one.headroom_percent = Some((entry.threshold - value) / entry.threshold.max(1.0) * 100.0);
            (one.started_at, one.ended_at) = (DateTime::from_timestamp_nanos(*start), DateTime::from_timestamp_nanos(*end));
            one
        }).collect();
        run
    });
    let history = RollingHistory { schema_version: 1, repository: template.repository.clone(), base_ref: "main".into(), runs: runs.collect() };
    serde_json::to_vec_pretty(&history).unwrap_or_default()
}

fn memory() -> (f64, f64) {
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    let field = |name: &str| status.lines().find_map(|line| line.strip_prefix(name)).and_then(|rest| rest.split_whitespace().next()).and_then(|kb| kb.parse::<f64>().ok()).unwrap_or(0.0) / 1024.0;
    (field("VmHWM:").round(), field("VmRSS:").round())
}

fn from_pack(bytes: &[u8]) -> Result<(Vec<ListedBudget>, Vec<Points>), String> {
    let pack: Pack = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let mut place: HashMap<(&str, &str), usize> = HashMap::new();
    let mut index = Vec::new();
    for catalog in &pack.catalogs {
        index.push(catalog.iter().map(|entry| { let next = place.len(); *place.entry((&entry.file, &entry.id)).or_insert(next) }).collect::<Vec<_>>());
    }
    let mut points: Vec<Points> = (0..place.len()).map(|_| Points::default()).collect();
    let mut before = vec![("", ""); place.len()];
    for (now, run) in pack.runs.iter().enumerate() {
        for result in &run.results {
            let at = index[run.catalog][result.budget];
            let times = (result.started_at.as_ref(), result.ended_at.as_ref());
            if before[at] == times {
                points[at].replayed += 1;
                continue;
            }
            before[at] = times;
            points[at].values.push(result.value);
            points[at].commit.push(now as u32);
        }
    }
    Ok((pack.catalogs.into_iter().next_back().unwrap_or_default(), points))
}

fn from_derived(bytes: &[u8]) -> Result<(Vec<ListedBudget>, Vec<Points>), String> {
    let mut at = 0;
    let mut take = |count: usize| { at += count; bytes.get(at - count..at).ok_or_else(|| "short cache file".to_owned()) };
    let head = u64::from_le_bytes(take(8)?.try_into().map_err(|_| "head")?) as usize;
    let catalog: Vec<ListedBudget> = serde_json::from_slice(take(head)?).map_err(|error| error.to_string())?;
    let mut points = Vec::with_capacity(catalog.len());
    for _ in &catalog {
        let counts = take(8)?;
        let number = |part: &[u8]| part.iter().rev().fold(0u32, |sum, byte| sum << 8 | u32::from(*byte));
        let (count, replayed) = (number(&counts[..4]) as usize, number(&counts[4..]));
        let mut one = Points { values: Vec::with_capacity(count), commit: Vec::with_capacity(count), replayed };
        for record in take(count * 12)?.chunks_exact(12) {
            one.commit.push(number(&record[..4]));
            one.values.push(f64::from_le_bytes(record[4..].try_into().map_err(|_| "value")?));
        }
        points.push(one);
    }
    Ok((catalog, points))
}

/// What one row of a page needs, kept for every budget so a page is only sorted and written.
struct Judged {
    ratio: f64,
    step: usize,
    previous: usize,
    shift: Option<(usize, f64)>,
}

struct Unit {
    catalog: Vec<ListedBudget>,
    points: Vec<Points>,
    judged: Vec<Judged>,
}

fn judge(points: &[Points]) -> Vec<Judged> {
    points
        .iter()
        .map(|one| {
            let found = shifts(&one.values, Method::Split(EVIDENCE), &DEFAULTS);
            let largest = ranked(&one.values, &found, &DEFAULTS).into_iter().max_by(|a, b| a.noise_ratio.total_cmp(&b.noise_ratio));
            let starts: Vec<usize> = found.iter().map(|shift| shift.at).collect();
            Judged {
                ratio: largest.map_or(0.0, |shift| shift.noise_ratio),
                step: starts.last().copied().unwrap_or(0),
                previous: starts.iter().rev().nth(1).copied().unwrap_or(0),
                shift: largest.map(|shift| (shift.at, shift.amount)),
            }
        })
        .collect()
}

/// One `history-list` answer: rank or search every budget, then write `PAGE` rows.
fn page(units: &[Unit], from: usize, search: Option<&str>) -> Vec<u8> {
    let mut order: Vec<(usize, usize)> = units
        .iter()
        .enumerate()
        .flat_map(|(unit, held)| (0..held.catalog.len()).map(move |at| (unit, at)))
        .filter(|(unit, at)| search.is_none_or(|text| units[*unit].catalog[*at].id.contains(text) || units[*unit].catalog[*at].file.contains(text)))
        .collect();
    order.sort_by(|a, b| {
        let (x, y) = (&units[a.0], &units[b.0]);
        y.judged[b.1].ratio.total_cmp(&x.judged[a.1].ratio).then_with(|| a.0.cmp(&b.0)).then_with(|| x.catalog[a.1].id.cmp(&y.catalog[b.1].id))
    });
    let commit = |unit: usize, at: usize| json!({"sha": sha(unit, at), "summary": "feat: a commit summary of an ordinary length for a page", "author": "An Author", "committed_at": time(START + at as i64 * 12_000_000_000_000), "url": format!("https://github.com/example/repository-{unit}/commit/{}", sha(unit, at))});
    let rows: Vec<Value> = order.iter().skip(from).take(PAGE).map(|&(unit, at)| {
        let held = &units[unit];
        let (entry, points, judged) = (&held.catalog[at], &held.points[at], &held.judged[at]);
        let sums = Sums::new(&points.values);
        let step = |from: usize, to: usize| {
            let base = level(&sums, from, to, DEFAULTS.noise_floor_percent);
            let (low, high) = expected_range(&base, to - from, DEFAULTS.confidence);
            json!({"first": commit(unit, points.commit[from] as usize), "last": commit(unit, points.commit[to - 1] as usize), "mean": base.mean, "low": low, "high": high, "sd": base.noise, "noise": "measured", "measurements": to - from})
        };
        let last = points.values.len();
        let skip = last.saturating_sub(TREND);
        json!({
            "unit": format!("github.com/example/repository-{unit}"), "file": entry.file, "id": entry.id, "path": entry.file.split('/').collect::<Vec<_>>(), "labels": entry.labels,
            "description": entry.description, "measure_unit": entry.unit, "direction": entry.direction, "limit": entry.threshold, "state": if judged.shift.is_some() { "worse" } else { "normal" },
            "current": points.values[last - 1], "over_limit": false,
            "baseline": (last - judged.step > 1).then(|| step(judged.step, last)), "previous": (judged.step - judged.previous > 1).then(|| step(judged.previous, judged.step)),
            "change": judged.shift.map(|(_, amount)| json!({"amount": amount, "noise_ratio": judged.ratio, "kind": "shift"})),
            "suspects": judged.shift.map(|(shift, _)| json!({"commits": [commit(unit, points.commit[shift] as usize)], "total": 1})),
            "trend": (skip..last).map(|i| json!({"at": time(START + i64::from(points.commit[i]) * 12_000_000_000_000), "value": points.values[i], "step": usize::from(i >= judged.step)})).collect::<Vec<_>>(),
        })
    }).collect();
    serde_json::to_vec(&json!({"rows": rows, "next_cursor": from + PAGE})).unwrap_or_default()
}

/// The child: fill memory from the cache, analyse, answer, and say what each part took.
pub fn query(directory: &Path, kind: &str, threads: usize) -> Result<Value, String> {
    let begun = Instant::now();
    let mut files: Vec<PathBuf> = fs::read_dir(directory).map_err(|e| e.to_string())?.filter_map(|entry| entry.ok().map(|entry| entry.path())).filter(|path| path.extension().is_some_and(|ext| ext == kind)).collect();
    files.sort();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let work = || {
        let (mut done, mut spent) = (Vec::new(), [0.0; 3]);
        loop {
            let at = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let Some(file) = files.get(at) else { return Ok((done, spent)) };
            let clock = Instant::now();
            let bytes = fs::read(file).map_err(|error| error.to_string())?;
            spent[0] += clock.elapsed().as_secs_f64();
            let clock = Instant::now();
            let (catalog, points) = if kind == "pack" { from_pack(&bytes)? } else { from_derived(&bytes)? };
            drop(bytes);
            spent[1] += clock.elapsed().as_secs_f64();
            let clock = Instant::now();
            let judged = judge(&points);
            spent[2] += clock.elapsed().as_secs_f64();
            done.push((at, Unit { catalog, points, judged }));
        }
    };
    let parts: Vec<Result<_, String>> = std::thread::scope(|scope| {
        let held: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        held.into_iter().map(|thread| thread.join().unwrap_or_else(|_| Err("a reader stopped".into()))).collect()
    });
    let (mut units, mut spent) = (Vec::new(), [0.0; 3]);
    for part in parts {
        let (done, took) = part?;
        units.extend(done);
        spent.iter_mut().zip(took).for_each(|(sum, one)| *sum += one);
    }
    units.sort_by_key(|(at, _)| *at);
    let units: Vec<Unit> = units.into_iter().map(|(_, unit)| unit).collect();
    let loaded = begun.elapsed().as_secs_f64();
    let clock = Instant::now();
    let first = page(&units, 0, None);
    let answered = clock.elapsed().as_secs_f64();
    let total = begun.elapsed().as_secs_f64();
    let clock = Instant::now();
    let later = page(&units, 5_000, None);
    let deep = clock.elapsed().as_secs_f64();
    let clock = Instant::now();
    let searched = page(&units, 0, Some("area-3/team-1"));
    let search = clock.elapsed().as_secs_f64();
    let (peak, held) = memory();
    Ok(json!({
        "total_seconds": total, "loaded_seconds": loaded, "read_cpu_seconds": spent[0], "parse_cpu_seconds": spent[1], "analyse_cpu_seconds": spent[2],
        "page_seconds": answered, "page_at_5000_seconds": deep, "search_page_seconds": search, "page_bytes": first.len(), "other_pages_bytes": [later.len(), searched.len()],
        "budgets": units.iter().map(|unit| unit.catalog.len()).sum::<usize>(), "measurements": units.iter().flat_map(|unit| &unit.points).map(|one| one.values.len()).sum::<usize>(),
        "replays": units.iter().flat_map(|unit| &unit.points).map(|one| one.replayed as usize).sum::<usize>(),
        "changed": units.iter().flat_map(|unit| &unit.judged).filter(|one| one.shift.is_some()).count(),
        "peak_mib": peak, "held_mib": held,
    }))
}

/// Ask the kernel to forget the cache files, so the next read comes from the disk.
fn forget(directory: &Path) -> Result<(), String> {
    for entry in fs::read_dir(directory).map_err(|error| error.to_string())?.flatten() {
        Command::new("dd").arg(format!("of={}", entry.path().display())).args(["oflag=nocache", "conv=notrunc,fdatasync", "count=0", "status=none"]).status().map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn repeat(directory: &Path, kind: &str, threads: usize, cold: bool) -> Result<Value, String> {
    let program = std::env::current_exe().map_err(|error| error.to_string())?;
    let (mut walls, mut last) = (Vec::new(), Value::Null);
    for _ in 0..REPEATS {
        if cold { forget(directory)? }
        let clock = Instant::now();
        let output = Command::new(&program).arg("query").arg(directory).args([kind, &threads.to_string()]).stderr(Stdio::inherit()).output().map_err(|error| error.to_string())?;
        walls.push(clock.elapsed().as_secs_f64());
        last = serde_json::from_slice(&output.stdout).map_err(|error| error.to_string())?;
    }
    walls.sort_by(f64::total_cmp);
    Ok(json!({"process_seconds": {"fastest": percentile(&walls, 0.0), "median": percentile(&walls, 0.5), "slowest": percentile(&walls, 1.0)}, "last_run": last}))
}

pub fn main(data: &Path) -> Result<Value, String> {
    let body = fs::read(data.join("onepipeline-ui.runs.json")).map_err(|error| format!("{error}; run `fetch` first"))?;
    let saved: Vec<BudgetRun> = serde_json::from_slice(&body).map_err(|error| error.to_string())?;
    let template = saved.last().ok_or("no saved run")?;
    let mut sizes = serde_json::Map::new();
    for budgets in [100, 1_000, 5_000] {
        let made = generate(budgets, COMMITS, &template.catalog, 7);
        let (today, contract, array, small) = (rolling(&made, template), contract_pack(&made, 0), array_pack(&made, 0), derived(&made));
        sizes.insert(budgets.to_string(), json!({
            "rolling_20_commits": today.len(), "rolling_zipped": gzip(&today)?,
            "pack_200_commits": contract.len(), "pack_zipped": gzip(&contract)?, "pack_bytes_per_result": contract.len() / budgets / COMMITS,
            "pack_as_arrays": array.len(), "arrays_zipped": gzip(&array)?, "derived": small.len(),
        }));
    }
    let directory = data.join("scale");
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    for repo in 0..REPOSITORIES {
        let rest = BUDGETS - LARGEST;
        let others = REPOSITORIES - 1;
        let budgets = if repo == 0 { LARGEST } else { rest / others + usize::from(repo <= rest % others) };
        let made = generate(budgets, COMMITS, &template.catalog, repo as u64 + 100);
        fs::write(directory.join(format!("{repo:02}.pack")), contract_pack(&made, repo))
            .and_then(|()| fs::write(directory.join(format!("{repo:02}.derived")), derived(&made)))
            .map_err(|error| error.to_string())?;
    }
    let held = |kind: &str| fs::read_dir(&directory).map(|all| all.flatten().filter(|entry| entry.path().extension().is_some_and(|ext| ext == kind)).filter_map(|entry| entry.metadata().ok()).map(|meta| meta.len()).sum::<u64>()).unwrap_or(0);
    let load = fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let answer = json!({
        "file_sizes": sizes, "cache_bytes": {"pack": held("pack"), "derived": held("derived")}, "load_before": load.trim(),
        "cores": std::thread::available_parallelism().map_or(1, usize::from),
        "pack_one_thread": repeat(&directory, "pack", 1, false)?, "pack_four_threads": repeat(&directory, "pack", 4, false)?, "pack_one_thread_cold_disk": repeat(&directory, "pack", 1, true)?,
        "derived_one_thread": repeat(&directory, "derived", 1, false)?, "derived_four_threads": repeat(&directory, "derived", 4, false)?, "derived_one_thread_cold_disk": repeat(&directory, "derived", 1, true)?,
    });
    fs::remove_dir_all(&directory).map_err(|error| error.to_string())?;
    Ok(answer)
}
