//! Part 1: read real `budget-results` history through the installed `gh`, read-only.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Instant;

use onebudgetspec_core::comparison::{BudgetRun, RollingHistory};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const REPOSITORIES: [&str; 3] = ["onepipeline-ui", "onepipeline", "onetaskgraph"];
const OWNER: &str = "nickderobertis";

/// What a phase asked GitHub for. `requests` are calls charged to the REST limit; an
/// artifact download also follows one redirect to blob storage, which is not charged.
#[derive(Default, Clone, Copy, Serialize)]
struct Cost {
    requests: u32,
    blob_gets: u32,
    bytes: u64,
    seconds: f64,
}

impl Cost {
    fn add(&mut self, other: Cost) {
        self.requests += other.requests;
        self.blob_gets += other.blob_gets;
        self.bytes += other.bytes;
        self.seconds += other.seconds;
    }
}

#[derive(Clone)]
struct Artifact {
    id: u64,
    created_at: String,
    head_sha: String,
}

/// One base commit, newest first as the host lists them.
#[derive(Serialize, Deserialize, Clone)]
pub struct Commit {
    pub sha: String,
    pub summary: String,
    pub committed_at: String,
}

fn gh(path: &str) -> Result<(Vec<u8>, Cost), String> {
    let start = Instant::now();
    let output = Command::new("gh")
        .args(["api", path])
        .output()
        .map_err(|error| format!("cannot run gh: {error}"))?;
    if !output.status.success() {
        return Err(format!("gh api {path}: {}", String::from_utf8_lossy(&output.stderr)));
    }
    let cost = Cost {
        requests: 1,
        blob_gets: 0,
        bytes: output.stdout.len() as u64,
        seconds: start.elapsed().as_secs_f64(),
    };
    Ok((output.stdout, cost))
}

fn page(repo: &str, number: u32) -> Result<(Value, Cost), String> {
    let (body, cost) = gh(&format!(
        "repos/{OWNER}/{repo}/actions/artifacts?name=budget-results&per_page=100&page={number}"
    ))?;
    Ok((serde_json::from_slice(&body).map_err(|error| error.to_string())?, cost))
}

fn on_main(listing: &Value) -> Vec<Artifact> {
    listing["artifacts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| {
            let run = &item["workflow_run"];
            item["expired"] == false
                && run["head_branch"] == "main"
                && run["repository_id"] == run["head_repository_id"]
        })
        .map(|item| Artifact {
            id: item["id"].as_u64().unwrap_or(0),
            created_at: item["created_at"].as_str().unwrap_or("").into(),
            head_sha: item["workflow_run"]["head_sha"].as_str().unwrap_or("").into(),
        })
        .collect()
}

/// Download one archive and read members in memory: nothing from it is written by name.
fn download(repo: &str, id: u64, scratch: &Path) -> Result<(RollingHistory, Cost, u64), String> {
    let (zip, mut cost) = gh(&format!("repos/{OWNER}/{repo}/actions/artifacts/{id}/zip"))?;
    cost.blob_gets = 1;
    let archive = scratch.join(format!("{id}.zip"));
    fs::write(&archive, zip).map_err(|error| error.to_string())?;
    let member = |name: &str| {
        Command::new("unzip")
            .arg("-p")
            .arg(&archive)
            .arg(name)
            .output()
            .map(|output| output.stdout)
            .map_err(|error| error.to_string())
    };
    // The first artifacts of a repository hold only their own run.
    let rolling = member("rolling-history.json")?;
    if rolling.is_empty() {
        let body = member("budget-run.json")?;
        let run: BudgetRun = serde_json::from_slice(&body).map_err(|e| format!("{id}: {e}"))?;
        let bytes = body.len() as u64;
        let (repository, base_ref) = (run.repository.clone(), run.base_ref.clone());
        return Ok((RollingHistory { schema_version: 1, repository, base_ref, runs: vec![run] }, cost, bytes));
    }
    let history = serde_json::from_slice(&rolling).map_err(|error| format!("{id}: {error}"))?;
    Ok((history, cost, rolling.len() as u64))
}

fn commits(repo: &str, since: &str) -> Result<(Vec<Commit>, Cost), String> {
    let (mut all, mut cost) = (Vec::new(), Cost::default());
    for number in 1.. {
        let (body, one) = gh(&format!(
            "repos/{OWNER}/{repo}/commits?sha=main&since={since}&per_page=100&page={number}"
        ))?;
        cost.add(one);
        let items: Vec<Value> = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
        all.extend(items.iter().map(|item| Commit {
            sha: item["sha"].as_str().unwrap_or("").into(),
            summary: item["commit"]["message"].as_str().unwrap_or("").lines().next().unwrap_or("").into(),
            committed_at: item["commit"]["committer"]["date"].as_str().unwrap_or("").into(),
        }));
        if items.len() < 100 {
            break;
        }
    }
    Ok((all, cost))
}

fn read(repo: &str, data: &Path) -> Result<(Value, u32), String> {
    let scratch = data.join("archives");
    fs::create_dir_all(&scratch).map_err(|error| error.to_string())?;

    // First read: every listing page, then the fewest downloads.
    let mut listing = Cost::default();
    let (mut artifacts, mut total, mut main_per_page) = (Vec::new(), 0, Vec::new());
    for number in 1.. {
        let (body, cost) = page(repo, number)?;
        listing.add(cost);
        total = body["total_count"].as_u64().unwrap_or(0);
        let found = on_main(&body);
        main_per_page.push(found.len());
        artifacts.extend(found);
        if u64::from(number) * 100 >= total {
            break;
        }
    }
    artifacts.sort_by_key(|artifact| std::cmp::Reverse(artifact.id));
    artifacts.dedup_by_key(|artifact| artifact.id);
    let listed_out_of_time_order = artifacts
        .windows(2)
        .filter(|pair| pair[0].created_at < pair[1].created_at)
        .count();

    let mut downloads = Cost::default();
    let mut unpacked = 0;
    let mut runs: BTreeMap<String, BudgetRun> = BTreeMap::new();
    let mut covered = HashSet::new();
    let mut taken = Vec::new();
    for artifact in &artifacts {
        // Newest first: an artifact is needed only when no newer file holds its commit.
        if covered.contains(&artifact.head_sha) {
            continue;
        }
        let (history, cost, bytes) = download(repo, artifact.id, &scratch)?;
        downloads.add(cost);
        unpacked += bytes;
        taken.push(json!({"id": artifact.id, "runs": history.runs.len()}));
        for run in history.runs {
            covered.insert(run.head_sha.clone());
            let newer = runs.get(&run.head_sha).is_none_or(|held| held.attempt < run.attempt);
            if newer {
                runs.insert(run.head_sha.clone(), run);
            }
        }
        covered.insert(artifact.head_sha.clone());
    }
    let mut ordered: Vec<BudgetRun> = runs.into_values().collect();
    ordered.sort_by(|a, b| a.completed_at.cmp(&b.completed_at));
    let (first, last) = match (ordered.first(), ordered.last()) {
        (Some(first), Some(last)) => (first.completed_at.clone(), last.completed_at.clone()),
        _ => return Err(format!("{repo}: no saved runs")),
    };
    let day = |at: &str| chrono::DateTime::parse_from_rfc3339(at).map(|at| at.timestamp()).unwrap_or(0);
    let days = (day(&last) - day(&first)) as f64 / 86400.0;
    let since = chrono::DateTime::from_timestamp(day(&first) - 2 * 86400, 0)
        .map(|at| at.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_default();
    let (log, commit_cost) = commits(repo, &since)?;

    // Second read, after one new commit: one listing page, one download, one commit page.
    let mut second = page(repo, 1)?.1;
    if let Some(newest) = artifacts.first() {
        second.add(download(repo, newest.id, &scratch)?.1);
    }
    second.add(commits(repo, &last)?.1);

    let on_log: BTreeSet<&str> = log.iter().map(|commit| commit.sha.as_str()).collect();
    let position: BTreeMap<&str, usize> =
        log.iter().rev().enumerate().map(|(at, commit)| (commit.sha.as_str(), at)).collect();
    let order: Vec<usize> =
        ordered.iter().filter_map(|run| position.get(run.head_sha.as_str()).copied()).collect();
    let out_of_commit_order = order.windows(2).filter(|pair| pair[0] > pair[1]).count();
    let off_log = ordered.iter().filter(|run| !on_log.contains(run.head_sha.as_str())).count();
    let mut sum = listing;
    sum.add(downloads);
    sum.add(commit_cost);
    let spent = sum.requests + second.requests;

    fs::write(data.join(format!("{repo}.runs.json")), serde_json::to_vec(&ordered).unwrap_or_default())
        .and_then(|()| fs::write(data.join(format!("{repo}.commits.json")), serde_json::to_vec(&log).unwrap_or_default()))
        .map_err(|error| error.to_string())?;
    Ok((
        json!({
            "artifacts_listed": total, "main_unexpired": artifacts.len(),
            "main_per_listing_page": main_per_page,
            "listed_out_of_time_order": listed_out_of_time_order,
            "downloaded": taken, "rolling_bytes_unpacked": unpacked,
            "measured_commits": ordered.len(), "first": first, "last": last, "days": days,
            "base_commits_in_span": log.len(), "runs_not_on_the_base_log": off_log,
            "completion_order_differs_from_commit_order": out_of_commit_order,
            "cost": {"listing": listing, "downloads": downloads, "commits": commit_cost, "total": sum},
            "second_read": second,
        }),
        spent,
    ))
}

/// Read the named repositories (all three when none is named), keeping what an earlier
/// read of the others measured, so one can be repeated without spending the rest again.
pub fn main(data: &Path, named: &[String]) -> Result<Value, String> {
    let kept = data.join("fetch.json");
    let mut answer: serde_json::Map<String, Value> =
        fs::read(&kept).ok().and_then(|body| serde_json::from_slice(&body).ok()).unwrap_or_default();
    for repo in REPOSITORIES {
        if !named.is_empty() && !named.iter().any(|name| name == repo) {
            continue;
        }
        let (mut one, requests) = read(repo, data)?;
        one["requests_spent_measuring"] = requests.into();
        answer.insert(repo.into(), one);
        let body = serde_json::to_vec_pretty(&answer).map_err(|error| error.to_string())?;
        fs::write(&kept, body).map_err(|error| error.to_string())?;
    }
    Ok(Value::Object(answer))
}
