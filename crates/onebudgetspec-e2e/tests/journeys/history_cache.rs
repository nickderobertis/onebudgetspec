//! What the cache holds, and what filling it costs a host none of whose base pushes saved a
//! rolling entry (`history_rolling.rs` reads those). `history refresh` on an empty cache
//! lists the rolling entries, the compact histories and the results once each and downloads the newest
//! compact history once, asking for no commits; a look when nothing is new hands back each
//! revision, is answered unchanged and fetches nothing; one after a new base commit lists them
//! and downloads one entry. Reading
//! what is held, from the binary's process or another, and after the host has expired every
//! entry, asks the provider nothing and gives what the entries themselves give. The derived
//! file, missing, damaged or behind, is rebuilt with no request into the same answer, carried
//! steps and counts of what was left out among it, and a directory the `testing` writer
//! filled gives what one filled through the provider gives. A change asked about before its
//! result was saved has it after the next refresh, which looks for it in one conditional
//! listing. A configured program cache is used in place of the host directory, and a run on
//! an empty disk beside a filled program cache downloads no entry. A repository that saves
//! only results costs five requests to load; a provider that cannot be started is named, and a
//! host cache that cannot be written is named by its directory. A
//! refresh of two repositories holds each one's own history and prints each one's cost.
//!
//! A history saved as checkpoints and the base pushes after them: a cold read downloads the
//! checkpoint and each push, a warm one with nothing new only lists conditionally, a new push
//! costs its own download and a push that wrote a checkpoint that checkpoint's alone, answering
//! as a cold read does. Past the fold limit, or from a listing cut short, nothing after the
//! checkpoint is downloaded and every document carries why with no rows, the library's `Held`
//! naming the same cause; a filled cache past its limit holds none of its rows, a saved change
//! judged against it none either, until a new checkpoint folds it again; a whole listing with a
//! commit missing folds past the gap. With no checkpoint every listed push is folded, warm and
//! cold alike and as `history::fold(None, …)` folds them. A download failing midway folds
//! nothing until a retry folds every push, and an old push listed first by key hides none.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use onebudgetspec_core::config;
use onebudgetspec_core::history::{
    self, AnalysisSettings, Base, HistoryPack, HistorySetup, PACK_FILE, ROLLING_ARTIFACT,
    ROLLING_FILE, RUN_FILE, SavedRuns, Unit,
};
use onebudgetspec_core::testing::{
    BudgetScenario, Generated, Scenario, derived_from_view, derived_view,
};
use onebudgetspec_e2e::history::{
    CacheKind, HISTORY, Host, REPOSITORY, RESULTS, Setup, generated, pack_at, pack_lacking,
    save_history, saved_at, unit,
};
use serde_json::{Value, json};
use sha2::Digest as _;

use crate::common::{Run, history_verbs, run_in};

pub(crate) fn refresh(setup: &Setup, args: &[&str]) -> Run {
    let environment = setup.environment();
    let environment: Vec<(&str, &str)> = environment
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let mut all = vec!["history", "refresh"];
    all.extend(args);
    run_in(setup.path(), all, &environment)
}

/// What analysing the compact history saved at commit `at` itself gives.
fn expected(history: &Generated, at: usize) -> history::History {
    let bytes = pack_at(history, at);
    let pack: HistoryPack = serde_json::from_slice(&bytes).expect("the pack reads");
    let mut commits = pack.earlier();
    commits.extend(pack.commits());
    commits.reverse();
    let mut saved = SavedRuns::new();
    saved.read(format!("h{at:04}/{PACK_FILE}"), &bytes);
    history::analyse(
        &Base::new(pack.repository(), pack.base_ref(), commits),
        &saved,
        None,
        &AnalysisSettings::default(),
    )
}

pub(crate) fn requests_since(host: &Host, from: usize) -> Vec<Value> {
    host.requests().into_iter().skip(from).collect()
}

fn ops(requests: &[Value]) -> Vec<String> {
    requests
        .iter()
        .map(|request| request["op"].as_str().unwrap_or_default().to_owned())
        .collect()
}

#[test]
fn each_look_costs_what_the_contract_says_and_a_filled_cache_asks_nothing() {
    let host = Host::new();
    let history = generated(11, 40);
    for at in 0..39 {
        save_history(&host, &history, at);
    }
    let setup = Setup::new(&host, CacheKind::Host, "");

    // The first load: the rolling entries' listing, which holds none, the compact histories',
    // the results', which holds no update after the newest, and one download, which holds every commit's details.
    let first = refresh(&setup, &["--unit", REPOSITORY]);
    first.expect_status(0);
    assert!(
        first.stdout.contains(&format!(
            "{REPOSITORY}: 39 base run(s) held; 4 request(s), 4 charged"
        )),
        "{}",
        first.stdout
    );
    let requests = host.requests();
    assert_eq!(
        ops(&requests),
        ["entries", "entries", "entries", "entry"],
        "{requests:#?}"
    );
    let artifacts = requests[..3].iter().map(|request| &request["artifact"]);
    assert!(artifacts.eq([ROLLING_ARTIFACT, HISTORY, RESULTS]));
    assert_eq!(requests[0]["newest"], 100);
    assert_eq!(requests[3]["key"], "h0038");
    let handed = requests
        .iter()
        .any(|request| request.get("revision").is_some());
    assert!(!handed, "a first look hands back no revision");

    // Nothing new: the three listings, each handed its revision, answered unchanged at no charge.
    let quiet = refresh(&setup, &["--unit", REPOSITORY]);
    quiet.expect_status(0);
    assert!(
        quiet.stdout.contains("3 request(s), 0 charged"),
        "{}",
        quiet.stdout
    );
    let look = requests_since(&host, 4);
    assert_eq!(ops(&look), ["entries", "entries", "entries"]);
    assert_eq!(look[1]["revision"], "h0038:39");
    assert_eq!(look[1]["after"], "h0038");
    assert!(look[0]["revision"].is_string(), "{look:#?}");
    assert!(look[2]["revision"].is_string(), "{look:#?}");
    assert!(host.log().iter().any(|line| line["answered"] == "entries"));

    // One new base commit: the listings and one download, and no commits asked for.
    save_history(&host, &history, 39);
    let after_new = refresh(&setup, &["--unit", REPOSITORY]);
    after_new.expect_status(0);
    let since = requests_since(&host, 7);
    assert_eq!(
        ops(&since),
        ["entries", "entries", "entries", "entry"],
        "{since:#?}"
    );
    assert_eq!(since[1]["after"], "h0038");
    assert_eq!(since[3]["key"], "h0039");
    assert!(
        after_new
            .stdout
            .contains("40 base run(s) held; 4 request(s), 2 charged"),
        "{}",
        after_new.stdout
    );
    assert_eq!(
        host.count("commits"),
        0,
        "a compact history holds its commits"
    );

    // A filled cache answers every query with no request, from this process and another,
    // also once the host has expired every entry.
    let asked = host.requests().len();
    host.expire_everything();
    let held = history::held(&setup.store(&host), &unit()).expect("held");
    let again = history::held(&setup.store(&host), &unit()).expect("held again");
    assert_eq!(
        host.requests().len(),
        asked,
        "{:#?}",
        requests_since(&host, asked)
    );
    assert_eq!(held, again);
    let settings = AnalysisSettings::default();
    assert_eq!(held.analyse(None, &settings), expected(&history, 39));
    let shas: Vec<&str> = held
        .commits()
        .iter()
        .map(|commit| commit.sha.as_str())
        .collect();
    let measured: Vec<&str> = history
        .measured
        .iter()
        .map(|at| history.commit(*at).sha.as_str())
        .collect();
    assert_eq!(shas, measured);
    let shifting = held
        .budget("budgets.yaml", "build-seconds")
        .expect("a budget held");
    let measurements = held.measurements(shifting);
    assert_eq!(measurements.len(), 40);
    assert!(
        measurements
            .iter()
            .all(|measurement| measurement.samples.is_some())
    );
}

/// A second repository, its history answered from its own host's state.
const GADGETS: &str = "example.test/owner/gadgets";

#[test]
fn a_refresh_of_several_repositories_holds_and_prints_each_one_s_own_history_and_cost() {
    let host = Host::new();
    let widgets = generated(13, 12);
    save_history(&host, &widgets, 11);
    let other = Host::new();
    let mut scenario = Scenario::new(17, 5);
    scenario.repository = GADGETS.into();
    scenario
        .budgets
        .push(BudgetScenario::new("startup-ms", 30.0, 1.0));
    let gadgets = scenario.generate();
    save_history(&other, &gadgets, 4);
    host.serve(GADGETS, &other);
    let setup = Setup::new(&host, CacheKind::Host, "");

    let both = refresh(&setup, &["--unit", REPOSITORY, "--unit", GADGETS]);
    both.expect_status(0);
    assert_eq!(
        both.stdout,
        format!(
            "{REPOSITORY}: 12 base run(s) held; 4 request(s), 4 charged\n\
             {GADGETS}: 5 base run(s) held; 4 request(s), 4 charged\n"
        )
    );
    let requests = host.requests();
    let asked: Vec<(&str, &str)> = requests
        .iter()
        .map(|request| {
            (
                request["repository"].as_str().unwrap_or_default(),
                request["op"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        asked,
        [
            (REPOSITORY, "entries"),
            (REPOSITORY, "entries"),
            (REPOSITORY, "entries"),
            (REPOSITORY, "entry"),
            (GADGETS, "entries"),
            (GADGETS, "entries"),
            (GADGETS, "entries"),
            (GADGETS, "entry"),
        ]
    );

    // Each repository holds its own history, read with no further request.
    let store = setup.store(&host);
    let settings = AnalysisSettings::default();
    for (repository, saved, at) in [(REPOSITORY, &widgets, 11), (GADGETS, &gadgets, 4)] {
        let held = history::held(&store, &Unit::new(repository)).expect("held");
        assert_eq!(held.commits().len(), at + 1, "{repository}");
        assert_eq!(
            held.analyse(None, &settings),
            expected(saved, at),
            "{repository}"
        );
    }
    assert_ne!(
        expected(&widgets, 11),
        expected(&gadgets, 4),
        "the two histories differ"
    );
    assert_eq!(
        host.requests().len(),
        8,
        "reading what is held asks nothing"
    );
}

/// The cache key of the derived file, as the host directory names its file.
fn derived_file(setup: &Setup) -> std::path::PathBuf {
    let values = setup.host_cache().join("layout-1").join("values");
    fs::read_dir(&values)
        .expect("the cache holds values")
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.to_string_lossy().contains("derived"))
        .expect("a derived file")
}

/// The bits of a NaN, as the derived file writes a figure.
const NAN_BITS: u64 = 0x7ff8_0000_0000_0000;

/// The derived file `current`, each time changed in one way that leaves it JSON of the
/// right shape but not one this cache could have written: another layout, runs or budgets
/// out of order, a run beyond the commits, a reading out of order, a limit that is not a
/// number, a declaration of another budget, a budget with nothing declared or read, a
/// declaration no reading uses, a reading of a declaration there is not, that
/// ended before it started or is not a number, samples out of order, empty or not numbers,
/// and a compact history of another repository or branch.
fn semantic_damages(current: &Value) -> Vec<Value> {
    let changed = |change: &dyn Fn(&mut Value)| {
        let mut damaged = current.clone();
        change(&mut damaged);
        assert_ne!(&damaged, current, "the damage changes the file");
        damaged
    };
    let reversed = |value: &mut Value| {
        value.as_array_mut().expect("an array").reverse();
    };
    let commits = current["commits"].as_array().expect("commits").len();
    vec![
        changed(&|file| file["layout"] = json!(2)),
        changed(&|file| {
            file["run_urls"]
                .as_array_mut()
                .expect("addresses")
                .push(Value::Null);
        }),
        changed(&|file| reversed(&mut file["positions"])),
        changed(&|file| file["positions"][0] = json!(commits)),
        changed(&|file| reversed(&mut file["budgets"])),
        changed(&|file| reversed(&mut file["budgets"][0]["reads"])),
        changed(&|file| {
            file["budgets"][0]["versions"][0]["threshold"] = json!(NAN_BITS);
        }),
        changed(&|file| file["budgets"][0]["versions"][0]["listed"]["id"] = json!("another")),
        // A reading of a declaration the budget does not have.
        changed(&|file| {
            let versions = file["budgets"][0]["versions"]
                .as_array()
                .expect("versions")
                .len();
            file["budgets"][0]["reads"][0]["version"] = json!(versions);
        }),
        // A budget with no declaration and no reading, held last in file and id order: a
        // phantom no run measured.
        changed(&|file| {
            file["budgets"]
                .as_array_mut()
                .expect("budgets")
                .push(json!({
                    "file": "~phantom.yaml",
                    "id": "phantom",
                    "versions": [],
                    "reads": [],
                }));
        }),
        // A budget's declaration no reading uses.
        changed(&|file| {
            let versions = file["budgets"][0]["versions"]
                .as_array_mut()
                .expect("versions");
            let unused = versions[0].clone();
            versions.push(unused);
        }),
        // A reading that ended before it started.
        changed(&|file| {
            let read = &mut file["budgets"][0]["reads"][0];
            read["started_at"] = json!("2026-01-02T00:00:00Z");
            read["ended_at"] = json!("2026-01-01T00:00:00Z");
        }),
        // A reading that is not a number.
        changed(&|file| {
            file["budgets"][0]["reads"][0]["reading"] = json!({"value": NAN_BITS});
        }),
        // Samples whose lowest is above their highest, none at all, and not a number.
        changed(&|file| {
            file["budgets"][0]["reads"][0]["samples"] =
                json!([3, 2.0_f64.to_bits(), 1.0_f64.to_bits()]);
        }),
        changed(&|file| {
            file["budgets"][0]["reads"][0]["samples"] =
                json!([0, 1.0_f64.to_bits(), 2.0_f64.to_bits()]);
        }),
        changed(&|file| {
            file["budgets"][0]["reads"][0]["samples"] = json!([3, 1.0_f64.to_bits(), NAN_BITS]);
        }),
        // The compact history it carries is of another repository, then another branch.
        changed(&|file| {
            assert!(file["pack"].is_object(), "it carries a compact history");
            file["repository"] = json!("another/repository");
        }),
        changed(&|file| file["base_ref"] = json!("another-branch")),
    ]
}

#[test]
fn a_derived_file_missing_damaged_or_behind_is_rebuilt_into_the_same_answer() {
    // 420 commits of a budget that steps every 10: its compact history carries its older
    // steps and counts the ones it left out.
    let host = Host::new();
    let history = generated(5, 420);
    save_history(&host, &history, 400);
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    let behind = fs::read(derived_file(&setup)).expect("the derived file");
    save_history(&host, &history, 419);
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    let store = setup.store(&host);
    let held = history::held(&store, &unit()).expect("held");
    let stepping = held.budget("budgets.yaml", "bundle-kib").expect("held");
    let carried = stepping.carried.expect("its older steps are carried");
    assert!(
        carried.steps > 0 && !carried.left_out.is_empty(),
        "{carried:?}"
    );
    let answer = held.analyse(None, &AnalysisSettings::default());
    assert_eq!(answer, expected(&history, 419));

    let asked = host.requests().len();
    let path = derived_file(&setup);
    let current: Value = derived_view(&fs::read(&path).expect("read")).expect("a derived file");
    let mut damages = vec![
        None,
        Some(b"{\"layout\": 1, \"built".to_vec()),
        Some(behind),
    ];
    // Whole JSON whose parts disagree, each read as no derived file at all.
    for damage in semantic_damages(&current) {
        damages.push(Some(derived_from_view(&damage).expect("written")));
    }
    for damage in damages {
        match damage {
            None => fs::remove_file(&path).expect("removed"),
            Some(bytes) => fs::write(&path, bytes).expect("written"),
        }
        let rebuilt = history::held(&store, &unit()).expect("rebuilt");
        assert_eq!(rebuilt, held);
        assert_eq!(rebuilt.analyse(None, &AnalysisSettings::default()), answer);
    }
    assert_eq!(
        host.requests().len(),
        asked,
        "a rebuild asks the provider nothing"
    );
}

#[test]
fn a_compact_history_naming_another_branch_is_left_out_though_listed_under_the_base() {
    let host = Host::new();
    let history = generated(37, 12);
    save_history(&host, &history, 10);
    // A newer entry the host lists under the base branch, whose compact history is of
    // another branch with commits of its own.
    let other = generated(38, 12);
    let mut stray: Value = serde_json::from_slice(&pack_at(&other, 11)).expect("JSON");
    assert_eq!(stray["base_ref"], json!(history.base.base_ref));
    stray["base_ref"] = json!("release");
    host.save(
        HISTORY,
        "h0011",
        &history.base.base_ref,
        &other.commit(11).sha,
        saved_at(&history, 11),
        &[(PACK_FILE, serde_json::to_vec(&stray).expect("JSON"))],
    );
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    let held = history::held(&setup.store(&host), &unit()).expect("held");
    assert_eq!(held.base.base_ref, history.base.base_ref);
    assert_eq!(held.base.commits.len(), 11, "the base branch's own commits");
    assert_eq!(
        held.analyse(None, &AnalysisSettings::default()),
        expected(&history, 10)
    );
}

#[test]
fn a_compact_history_of_another_branch_sharing_the_base_s_commits_hides_no_base_entry() {
    let host = Host::new();
    let history = generated(39, 12);
    save_history(&host, &history, 10);
    // A newer entry listed under the base branch whose compact history names another branch
    // yet holds the base's own commits and runs, the base entry's among them.
    let mut stray: Value = serde_json::from_slice(&pack_at(&history, 11)).expect("JSON");
    stray["base_ref"] = json!("release");
    host.save(
        HISTORY,
        "h0011",
        &history.base.base_ref,
        &history.commit(11).sha,
        saved_at(&history, 11),
        &[(PACK_FILE, serde_json::to_vec(&stray).expect("JSON"))],
    );
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    let held = history::held(&setup.store(&host), &unit()).expect("held");
    assert_eq!(held.base.base_ref, history.base.base_ref);
    assert_eq!(held.base.commits.len(), 11, "the base entry is read");
    assert_eq!(
        held.analyse(None, &AnalysisSettings::default()),
        expected(&history, 10)
    );
}

#[test]
fn a_cache_the_testing_writer_filled_gives_what_one_the_provider_filled_gives() {
    let history = generated(23, 90);
    let host = Host::new();
    host.save(
        HISTORY,
        "newest",
        "main",
        &history.commit(89).sha,
        saved_at(&history, 89),
        &[(PACK_FILE, history.pack().expect("packed"))],
    );
    let through_provider = Setup::new(&host, CacheKind::Host, "");
    refresh(&through_provider, &["--unit", REPOSITORY]).expect_status(0);
    let written = Setup::new(&host, CacheKind::Host, "");
    history.write_cache(&written.host_cache()).expect("written");

    let asked = host.requests().len();
    let from_writer = history::held(&written.store(&host), &unit()).expect("held");
    assert_eq!(
        host.requests().len(),
        asked,
        "a written cache is already filled"
    );
    let from_provider = history::held(&through_provider.store(&host), &unit()).expect("held");
    assert_eq!(from_writer, from_provider);
    assert_eq!(from_writer.commits().len(), 90);
}

#[test]
fn a_change_asked_about_before_its_result_is_found_by_a_later_refresh() {
    let host = Host::new();
    let history = generated(31, 12);
    for at in 0..12 {
        save_history(&host, &history, at);
    }
    let setup = Setup::new(
        &host,
        CacheKind::Host,
        &format!("  - repository: {REPOSITORY}\n"),
    );
    refresh(&setup, &[]).expect_status(0);
    let store = setup.store(&host);
    let change = "c0ffee0000000000000000000000000000000001";

    // Asked before CI saved it: one look at the results, and no answer kept.
    let asked = host.requests().len();
    let none = history::change_result(&store, &unit(), change).expect("asked");
    assert!(none.is_none());
    assert_eq!(ops(&requests_since(&host, asked)), ["entries"]);

    // A refresh that saves nothing new still looks once more for the change.
    let asked = host.requests().len();
    let waiting = refresh(&setup, &[]);
    waiting.expect_status(0);
    assert!(
        waiting
            .stdout
            .contains(&format!("still waiting for {change}")),
        "{}",
        waiting.stdout
    );
    let looks = requests_since(&host, asked);
    assert_eq!(ops(&looks), ["entries", "entries", "entries"], "{looks:#?}");
    assert_eq!(looks[2]["artifact"], RESULTS);
    assert!(
        looks[2]["revision"].is_string(),
        "the look is conditional: {looks:#?}"
    );

    // CI saves the change's result; the next refresh, naming nothing but the repository's
    // settings, finds it with one listing of results and one download.
    let mut run = history.runs[11].clone();
    run.run.head_sha = change.into();
    run.run.base_ref = "feature".into();
    host.save(
        RESULTS,
        "r-change",
        "feature",
        change,
        saved_at(&history, 11),
        &[(RUN_FILE, serde_json::to_vec(&run).expect("a run"))],
    );
    let asked = host.requests().len();
    let found = refresh(&setup, &[]);
    found.expect_status(0);
    assert!(
        found.stdout.contains(&format!("found results of {change}")),
        "{}",
        found.stdout
    );
    let looks = requests_since(&host, asked);
    assert_eq!(
        ops(&looks),
        ["entries", "entries", "entries", "entry"],
        "{looks:#?}"
    );
    assert_eq!(looks[3]["key"], "r-change");

    let asked = host.requests().len();
    let result = history::change_result(&store, &unit(), change)
        .expect("read")
        .expect("the change's result");
    assert_eq!(result, run);
    assert_eq!(host.requests().len(), asked, "it is held now");
    let quiet = refresh(&setup, &[]);
    assert!(
        quiet.stdout.contains("3 request(s), 0 charged"),
        "{}",
        quiet.stdout
    );

    // A damaged list of waiting changes, naming a blank commit or one commit twice, is read
    // as none: no refresh waits on it or looks for one change twice.
    let pending = pending_file(&setup);
    for damaged in [
        json!({"changes": ["", "  "]}),
        json!({"changes": [change, change]}),
    ] {
        fs::write(&pending, damaged.to_string()).expect("written");
        let asked = host.requests().len();
        let quiet = refresh(&setup, &[]);
        quiet.expect_status(0);
        assert!(
            !quiet.stdout.contains("waiting for") && !quiet.stdout.contains("found results"),
            "{damaged}: {}",
            quiet.stdout
        );
        assert_eq!(
            ops(&requests_since(&host, asked)),
            ["entries", "entries", "entries"],
            "{damaged}"
        );
    }
}

/// The host directory's file of the changes asked about that have no result yet.
fn pending_file(setup: &Setup) -> std::path::PathBuf {
    let values = setup.host_cache().join("layout-1").join("values");
    fs::read_dir(&values)
        .expect("the cache holds values")
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.to_string_lossy().contains("pending"))
        .expect("a list of waiting changes")
}

#[test]
fn a_program_cache_replaces_the_host_directory_and_spares_an_empty_disk_every_download() {
    let host = Host::new();
    let history = generated(41, 20);
    for at in 0..20 {
        save_history(&host, &history, at);
    }
    let first = Setup::new(&host, CacheKind::Program, "");
    refresh(&first, &["--unit", REPOSITORY]).expect_status(0);
    assert!(
        !first.host_cache().exists(),
        "the host directory is not used"
    );
    assert!(
        fs::read_dir(first.program_cache())
            .expect("the program cache")
            .count()
            > 0,
        "the program cache holds what was fetched"
    );

    // Another working directory on an empty disk, sharing only the program cache.
    let second = Setup::new(&host, CacheKind::Program, "");
    fs::remove_dir_all(second.program_cache()).ok();
    copy(&first.program_cache(), &second.program_cache());
    let asked = host.requests().len();
    refresh(&second, &["--unit", REPOSITORY]).expect_status(0);
    let looks = requests_since(&host, asked);
    assert_eq!(ops(&looks), ["entries", "entries", "entries"], "{looks:#?}");
    let held = history::held(&second.store(&host), &unit()).expect("held");
    assert_eq!(held.commits().len(), 20);
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("a directory");
    for entry in fs::read_dir(from).expect("readable").flatten() {
        fs::copy(entry.path(), to.join(entry.file_name())).expect("copied");
    }
}

#[test]
fn a_repository_saving_only_results_loads_with_five_requests() {
    let host = Host::new();
    let history = generated(53, 25);
    let runs: Vec<Value> = history.runs[5..]
        .iter()
        .map(|run| serde_json::to_value(run).expect("a run"))
        .collect();
    let rolling =
        json!({"schema_version": 1, "repository": REPOSITORY, "base_ref": "main", "runs": runs});
    host.save(
        RESULTS,
        "r-newest",
        "main",
        &history.commit(24).sha,
        saved_at(&history, 24),
        &[
            (ROLLING_FILE, serde_json::to_vec(&rolling).expect("rolling")),
            (
                RUN_FILE,
                serde_json::to_vec(&history.runs[24]).expect("a run"),
            ),
        ],
    );
    let mut commits = history.base.commits.clone();
    commits.truncate(25);
    host.set_commits(&commits);
    let setup = Setup::new(&host, CacheKind::Host, "");
    let loaded = refresh(&setup, &["--unit", REPOSITORY]);
    loaded.expect_status(0);
    let requests = host.requests();
    assert_eq!(
        ops(&requests),
        ["entries", "entries", "entries", "entry", "commits"],
        "{requests:#?}"
    );
    assert_eq!(requests[1]["artifact"], HISTORY);
    assert_eq!(requests[2]["artifact"], RESULTS);
    assert!(
        loaded
            .stdout
            .contains("20 base run(s) held; 5 request(s), 5 charged"),
        "{}",
        loaded.stdout
    );
    let store = setup.store(&host);
    let held = history::held(&store, &unit()).expect("held");
    assert_eq!(held.reach, history::Reach::Limited);
    assert_eq!(host.requests().len(), 5);

    // Its derived file carries no compact history, and still names its repository and
    // branch: one naming neither, or another branch, is rebuilt with no request. The file
    // compared against is this process's own build, whose figures parse to the same bits.
    let path = derived_file(&setup);
    fs::remove_file(&path).expect("removed");
    let held = history::held(&store, &unit()).expect("rebuilt");
    let current: Value = derived_view(&fs::read(&path).expect("read")).expect("a derived file");
    assert!(current["pack"].is_null(), "it carries no compact history");
    for (field, value) in [
        ("repository", ""),
        ("repository", " "),
        ("base_ref", ""),
        ("base_ref", "another-branch"),
    ] {
        let mut damaged = current.clone();
        damaged[field] = json!(value);
        fs::write(&path, derived_from_view(&damaged).expect("encoded")).expect("written");
        let rebuilt = history::held(&store, &unit()).expect("rebuilt");
        assert_eq!(rebuilt, held, "{field} {value:?}");
        let written: Value = derived_view(&fs::read(&path).expect("read")).expect("a derived file");
        assert_eq!(written, current, "{field} {value:?} is written again");
    }
    assert_eq!(
        host.requests().len(),
        5,
        "a rebuild asks the provider nothing"
    );
}

#[test]
fn a_provider_that_cannot_be_started_is_named_with_its_setting() {
    let host = Host::new();
    let setup = Setup::new(&host, CacheKind::Host, "");
    fs::write(
        setup.path().join("onebudgetspec.yaml"),
        "provider: [onebudgetspec-provider-that-is-not-installed]\n",
    )
    .expect("written");
    let failed = refresh(&setup, &["--unit", REPOSITORY]);
    failed.expect_status(3);
    assert!(
        failed
            .stderr
            .contains("onebudgetspec-provider-that-is-not-installed"),
        "{}",
        failed.stderr
    );
    assert!(failed.stderr.contains("`provider`"), "{}", failed.stderr);

    let refused = run_in(setup.path(), ["history", "refresh", "--json"], &[]);
    refused.expect_status(2);
    assert!(
        refused.stderr.contains("prints text only"),
        "{}",
        refused.stderr
    );

    // With no directory for the host cache in the environment, it is refused before asking.
    let mut command = std::process::Command::new(crate::common::binary());
    command
        .args(["history", "refresh", "--unit", REPOSITORY])
        .current_dir(setup.path());
    for name in [
        "ONEBUDGETSPEC_CACHE_DIR",
        "XDG_CACHE_HOME",
        "HOME",
        "LOCALAPPDATA",
    ] {
        command.env_remove(name);
    }
    let homeless = Run::from(crate::common::output(&mut command));
    homeless.expect_status(2);
    let blank = refresh(&setup, &["--unit", " "]);
    blank.expect_status(2);
    assert!(
        blank
            .stderr
            .contains("--unit: a unit names an empty repository"),
        "{}",
        blank.stderr
    );
    unreadable_cache_directory(&setup);
    assert!(
        homeless.stderr.contains("the host cache has no directory"),
        "{}",
        homeless.stderr
    );
}

#[test]
fn where_two_base_pushes_overlapped_one_more_download_fills_the_newest_file() {
    let host = Host::new();
    let history = generated(37, 20);
    for at in 0..18 {
        save_history(&host, &history, at);
    }
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);

    // Commits 18 and 19 were pushed together: 19's run saved first, before 18's finished,
    // and 18's saved last, knowing nothing of 19. The newest file lacks 19's result.
    host.save(
        HISTORY,
        "h0019",
        "main",
        &history.commit(19).sha,
        saved_at(&history, 19),
        &[(PACK_FILE, pack_lacking(&history, 19, &[18]))],
    );
    host.save(
        HISTORY,
        "h0018",
        "main",
        &history.commit(18).sha,
        saved_at(&history, 19),
        &[(PACK_FILE, pack_at(&history, 18))],
    );
    let asked = host.requests().len();
    let filled = refresh(&setup, &["--unit", REPOSITORY]);
    filled.expect_status(0);
    let since = requests_since(&host, asked);
    assert_eq!(
        ops(&since),
        ["entries", "entries", "entries", "entry", "entry"],
        "{since:#?}"
    );
    assert_eq!(
        (since[3]["key"].as_str(), since[4]["key"].as_str()),
        (Some("h0018"), Some("h0019"))
    );

    let held = history::held(&setup.store(&host), &unit()).expect("held");
    let shas: Vec<&str> = held
        .commits()
        .iter()
        .map(|commit| commit.sha.as_str())
        .collect();
    let every: Vec<&str> = (0..20).map(|at| history.commit(at).sha.as_str()).collect();
    assert_eq!(
        shas, every,
        "both commits' results are held, in branch order"
    );
    assert_eq!(held.base.commits[0].sha, history.commit(19).sha);
}

#[test]
fn the_readme_s_history_settings_state_the_defaults_they_say_they_do() {
    let readme = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../README.md"))
        .expect("the README");
    let section = readme
        .split("\n## History\n")
        .nth(1)
        .expect("a History section");
    let example = section
        .split("```yaml title=\"onebudgetspec.yaml\"\n")
        .nth(1)
        .and_then(|rest| rest.split("\n```").next())
        .expect("its settings example");
    let dir = tempfile::tempdir().expect("a directory");
    fs::write(dir.path().join("onebudgetspec.yaml"), example).expect("written");
    let resolved = config::resolve(&config::Sources::new(dir.path())).expect("it resolves");
    let setup = resolved.history();
    let defaults = HistorySetup::default();
    assert_eq!(setup.repositories, [Unit::new("github.com/owner/name")]);
    assert_eq!(setup.provider, defaults.provider);
    assert_eq!(setup.cache, defaults.cache);
    assert!(
        defaults.repositories.is_empty(),
        "by default, the working directory's repository"
    );
}

#[test]
fn a_cached_entry_that_cannot_be_read_is_fetched_again_never_an_error() {
    let host = Host::new();
    let history = generated(43, 8);
    for at in 0..8 {
        save_history(&host, &history, at);
    }
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    let store = setup.store(&host);
    let held = history::held(&store, &unit()).expect("held");
    let values = setup.host_cache().join("layout-1").join("values");
    let entry = fs::read_dir(&values)
        .expect("the cache holds values")
        .flatten()
        .map(|found| found.path())
        .find(|path| path.to_string_lossy().contains("entry"))
        .expect("an entry");

    // A damaged entry is read again from the provider, once, and gives the same history:
    // a length cut short, another magic, a file name that is not UTF-8, a file name cut
    // short, a file's content cut short, a file no entry holds and a file named twice.
    let whole = fs::read(&entry).expect("the entry");
    let magic = b"onebudgetspec-entry-3\n";
    assert!(whole.starts_with(magic), "an entry opens with its magic");
    let length = |count: u64| count.to_le_bytes().to_vec();
    // Each file's name is followed by the 32-byte digest of its content.
    let digest = [0u8; 32];
    let mut other_magic = whole.clone();
    other_magic[0] = b'O';
    let damages = [
        ("a length cut short", [&magic[..], b"\x07\x00"].concat()),
        ("another magic", other_magic),
        (
            "a name not UTF-8",
            [&magic[..], &length(1), b"\xff", &length(0)].concat(),
        ),
        (
            "a name cut short",
            [&magic[..], &length(10), b"ab"].concat(),
        ),
        (
            "content cut short",
            [&magic[..], &length(1), b"a", &digest, &length(10), b"xy"].concat(),
        ),
        (
            "a file no entry holds",
            [&magic[..], &length(1), b"a", &digest, &length(0)].concat(),
        ),
        (
            "a file named twice",
            [&whole[..], &whole[magic.len()..]].concat(),
        ),
    ];
    for (what, damage) in damages {
        fs::write(&entry, &damage).expect("damaged");
        let asked = host.count("entry");
        assert_eq!(
            history::held(&store, &unit()).expect("held"),
            held,
            "{what}"
        );
        assert_eq!(host.count("entry"), asked + 1, "{what}");
        assert_eq!(history::held(&store, &unit()).expect("held"), held);
        assert_eq!(host.count("entry"), asked + 1, "and is held again");
    }
}

/// The cached entry of `setup` whose key names `part`.
fn cached_entry(setup: &Setup, part: &str) -> std::path::PathBuf {
    fs::read_dir(setup.host_cache().join("layout-1").join("values"))
        .expect("the cache holds values")
        .flatten()
        .map(|found| found.path())
        .find(|path| {
            let name = path.to_string_lossy();
            name.contains("entry") && name.contains(part)
        })
        .expect("the entry is cached")
}

/// The entry at `path` with one digit in the middle of its first file changed to another,
/// its length and that file's JSON kept: damage its frame cannot show. Its first file must be
/// larger than 128 KiB, so the change is past both ends a fingerprint reads.
fn damage_middle_digit(path: &Path) {
    let mut bytes = fs::read(path).expect("the entry");
    let magic = b"onebudgetspec-entry-3\n".len();
    let word = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8 bytes"));
    let name = usize::try_from(word(magic)).expect("a length");
    let start = magic + 8 + name + 32 + 8;
    let length = usize::try_from(word(magic + 8 + name + 32)).expect("a length");
    assert!(length > 128 * 1024, "the first file is {length} bytes");
    // A digit after another, so the number stays a number.
    let at = (start + length / 2..start + length)
        .find(|at| bytes[*at].is_ascii_digit() && bytes[*at - 1].is_ascii_digit())
        .expect("a digit inside a number");
    bytes[at] ^= 1;
    let file: &[u8] = &bytes[start..start + length];
    serde_json::from_slice::<Value>(file).expect("still JSON");
    fs::write(path, bytes).expect("damaged");
}

/// A compact history damaged in its middle, its length and JSON kept, is never read: a
/// query answered from a current derived file asks nothing and answers as before, and a
/// rebuild finds the damage by the file's whole digest and fetches the entry again, once,
/// into the same answer.
#[test]
fn an_entry_damaged_in_its_middle_is_fetched_again_before_its_contents_are_read() {
    let host = Host::new();
    // Ten budgets over 150 commits: a compact history larger than 128 KiB.
    let mut scenario = Scenario::new(71, 150);
    scenario.repository = REPOSITORY.into();
    scenario.budgets = (0..10)
        .map(|budget| BudgetScenario::new(format!("budget-{budget}"), 100.0, 2.0))
        .collect();
    let history = scenario.generate();
    save_history(&host, &history, 149);
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    let store = setup.store(&host);
    // This process's own build, whose figures parse to the same bits as every rebuild here.
    fs::remove_file(derived_file(&setup)).expect("removed");
    let held = history::held(&store, &unit()).expect("held");
    damage_middle_digit(&cached_entry(&setup, "h0149"));
    let asked = host.requests().len();
    assert_eq!(history::held(&store, &unit()).expect("held"), held);
    assert_eq!(
        host.requests().len(),
        asked,
        "a current derived file reads no entry"
    );
    fs::remove_file(derived_file(&setup)).expect("removed");
    let entries = host.count("entry");
    assert_eq!(history::held(&store, &unit()).expect("rebuilt"), held);
    assert_eq!(host.count("entry"), entries + 1, "fetched again once");
    fs::remove_file(derived_file(&setup)).expect("removed");
    assert_eq!(history::held(&store, &unit()).expect("rebuilt"), held);
    assert_eq!(host.count("entry"), entries + 1, "and held whole since");
}

/// The same damage in a repository that saves only results is found before its 20-commit
/// file is read, which every read of it does: the entry is fetched again, once, and every
/// answer is the one before.
#[test]
fn a_results_entry_damaged_in_its_middle_is_fetched_again_before_it_is_read() {
    let host = Host::new();
    let history = generated(73, 120);
    let runs: Vec<Value> = history.runs[20..]
        .iter()
        .map(|run| serde_json::to_value(run).expect("a run"))
        .collect();
    let rolling =
        json!({"schema_version": 1, "repository": REPOSITORY, "base_ref": "main", "runs": runs});
    host.save(
        RESULTS,
        "r-newest",
        "main",
        &history.commit(119).sha,
        saved_at(&history, 119),
        &[(ROLLING_FILE, serde_json::to_vec(&rolling).expect("rolling"))],
    );
    host.set_commits(&history.base.commits);
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    let store = setup.store(&host);
    // This process's own build, whose figures parse to the same bits as every rebuild here.
    fs::remove_file(derived_file(&setup)).expect("removed");
    let held = history::held(&store, &unit()).expect("held");
    assert_eq!(held.reach, history::Reach::Limited);
    damage_middle_digit(&cached_entry(&setup, "r-newest"));
    let entries = host.count("entry");
    assert_eq!(history::held(&store, &unit()).expect("held"), held);
    assert_eq!(host.count("entry"), entries + 1, "fetched again once");
    fs::remove_file(derived_file(&setup)).expect("removed");
    assert_eq!(history::held(&store, &unit()).expect("rebuilt"), held);
    assert_eq!(host.count("entry"), entries + 1, "and held whole since");
}

#[test]
fn the_readme_states_the_wait_and_claim_this_library_keeps() {
    let readme = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../README.md"))
        .expect("the README");
    let wait = format!(
        "for at most {} seconds by default",
        history::QUIET_WAIT_DEFAULT.as_secs()
    );
    let claim = format!("A claim lasts {} seconds", history::cache::CLAIM_SECONDS);
    assert!(readme.contains(&wait), "the README says {wait:?}");
    assert!(readme.contains(&claim), "the README says {claim:?}");
}

/// A cache directory named in text that is not UTF-8 is refused by name, not passed over.
#[cfg(unix)]
fn unreadable_cache_directory(setup: &Setup) {
    use std::os::unix::ffi::OsStringExt as _;

    let mut command = std::process::Command::new(crate::common::binary());
    command
        .args(["history", "refresh", "--unit", REPOSITORY])
        .current_dir(setup.path())
        .env(
            "ONEBUDGETSPEC_CACHE_DIR",
            std::ffi::OsString::from_vec(vec![b'/', 0xff, b'x']),
        );
    let refused = Run::from(crate::common::output(&mut command));
    refused.expect_status(2);
    assert!(
        refused
            .stderr
            .contains("ONEBUDGETSPEC_CACHE_DIR holds text that is not UTF-8"),
        "{}",
        refused.stderr
    );
}

// Windows keeps its environment as UTF-16, where no such value can be set to test with.
#[cfg(not(unix))]
fn unreadable_cache_directory(_: &Setup) {}

/// Asserts `run` failed naming the host cache's directory as one that cannot be written,
/// having stored nothing of what it asked for.
fn names_the_unwritable_cache(setup: &Setup, run: &Run) {
    run.expect_status(3);
    let named = format!(
        "the cache directory {} cannot be written",
        setup.host_cache().display()
    );
    assert!(run.stderr.contains(&named), "{}", run.stderr);
}

#[test]
fn a_host_cache_that_cannot_be_written_is_named_by_its_directory() {
    let host = Host::new();
    let history = generated(23, 6);
    for at in 0..5 {
        save_history(&host, &history, at);
    }

    // A directory where a claim's stamp should be: the claim cannot be recorded, and a
    // cache that fails when asked for a claim is used without one, every answer kept.
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    let layout = fs::read_dir(setup.host_cache())
        .expect("the host cache")
        .next()
        .expect("its layout's directory")
        .expect("an entry")
        .file_name();
    let claims = setup.host_cache().join(&layout).join("claims");
    let mut blocked = 0;
    for lock in fs::read_dir(&claims).expect("the claims directory") {
        let lock = lock.expect("an entry").path();
        if lock
            .extension()
            .is_some_and(|extension| extension == "lock")
        {
            fs::create_dir(lock.with_extension("claim")).expect("created");
            blocked += 1;
        }
    }
    assert!(blocked > 0, "a refresh leaves its claims' lock files");
    save_history(&host, &history, 5);
    let before = host.requests().len();
    let unclaimed = refresh(&setup, &["--unit", REPOSITORY]);
    unclaimed.expect_status(0);
    assert!(
        unclaimed
            .stdout
            .contains(&format!("{REPOSITORY}: 6 base run(s) held")),
        "{}",
        unclaimed.stdout
    );
    assert_eq!(
        ops(&requests_since(&host, before)),
        ["entries", "entries", "entries", "entry"]
    );

    // A file where the values should be: the claim is made, the answer cannot be kept.
    let setup = Setup::new(&host, CacheKind::Host, "");
    fs::create_dir_all(setup.host_cache().join(&layout)).expect("created");
    fs::write(setup.host_cache().join(&layout).join("values"), "").expect("written");
    let before = host.requests().len();
    names_the_unwritable_cache(&setup, &refresh(&setup, &["--unit", REPOSITORY]));
    assert_eq!(
        ops(&requests_since(&host, before)),
        ["entries"],
        "it stops at the first answer it cannot keep"
    );

    // A file where the directory should be: no claim can be made in it, so the listing is
    // asked for without one, and then cannot be kept.
    let setup = Setup::new(&host, CacheKind::Host, "");
    fs::write(setup.host_cache(), "not a directory").expect("written");
    let before = host.requests().len();
    names_the_unwritable_cache(&setup, &refresh(&setup, &["--unit", REPOSITORY]));
    assert_eq!(ops(&requests_since(&host, before)), ["entries"]);
}

/// Save a results entry of the fixture's widgets under `key`, holding `run`, newest first.
fn save_result(fixture: &onebudgetspec_e2e::history::FixtureReader, key: &str, run: &Value) {
    let state = fixture.host().join("widgets");
    let directory = state.join("files").join(key);
    fs::create_dir_all(&directory).expect("the entry's directory");
    fs::write(
        directory.join(RUN_FILE),
        serde_json::to_vec(run).expect("JSON"),
    )
    .expect("written");
    let listing = state.join("artifacts").join(format!("{RESULTS}.json"));
    let mut entries: Vec<Value> =
        serde_json::from_slice(&fs::read(&listing).expect("a listing")).expect("JSON");
    entries.insert(
        0,
        json!({"key": key, "ref": "feature/later", "head_sha": run["head_sha"],
               "created_at": "2026-01-04T00:00:00Z", "expired": false}),
    );
    fs::write(listing, serde_json::to_vec(&entries).expect("JSON")).expect("written");
}

fn ask_fixture(fixture: &onebudgetspec_e2e::history::FixtureReader, args: &[&str]) -> Run {
    let environment = fixture.environment();
    let environment: Vec<(&str, &str)> = environment
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let run = run_in(fixture.path(), args, &environment);
    assert_eq!(run.status, 0, "{args:?}: {}", run.stderr);
    run
}

/// On a filled cache no question sends a provider request, from the binary or from another
/// program reading the same cache through the library.
#[test]
fn a_filled_cache_answers_every_question_asking_nothing_from_any_program() {
    use onebudgetspec_core::config::Sources;
    use onebudgetspec_e2e::history::{FixtureReader, PULL_HEAD, WIDGETS};
    let fixture = FixtureReader::new();
    ask_fixture(&fixture, &["history", "refresh"]);
    ask_fixture(
        &fixture,
        &[
            "history", "change", "pull/7", "--unit", WIDGETS, "--head", PULL_HEAD,
        ],
    );
    let filled = fixture.requests();
    let out = fixture.path().join("export");
    let out = out.to_string_lossy();
    let change = format!("{WIDGETS}:pull/7:{PULL_HEAD}");
    let window = ["--since", "2026-01-01", "--until", "2026-01-04"];
    let questions = [
        vec!["history", "list"],
        vec!["history", "tree", "--unit", WIDGETS],
        vec!["history", "budget", "build-seconds", "--unit", WIDGETS],
        vec!["history", "shifts"],
        vec![
            "history", "change", "pull/7", "--unit", WIDGETS, "--head", PULL_HEAD,
        ],
        vec!["history", "export", "--out", &out, "--change", &change],
        vec!["config", "show", "--unit", WIDGETS],
    ];
    // Every history question but `refresh`, whose asking is the point, and `roll`, which
    // writes a push's entry.
    let mut asked_each: std::collections::BTreeSet<String> = questions
        .iter()
        .filter(|question| question[0] == "history")
        .map(|question| question[1].to_owned())
        .collect();
    asked_each.insert("refresh".into());
    asked_each.insert("roll".into());
    assert_eq!(asked_each, history_verbs());
    for question in questions {
        let mut args = question.clone();
        if question[0] == "history" && !["change", "export"].contains(&question[1]) {
            args.extend(window);
        }
        ask_fixture(&fixture, &args);
        assert_eq!(
            fixture.requests(),
            filled,
            "{question:?} asked the provider"
        );
    }
    let mut sources = Sources::new(fixture.path());
    sources.environment = fixture.environment();
    let configuration = config::resolve(&sources).expect("resolved");
    let store = history::Store::open(
        configuration.history(),
        &sources.environment,
        fixture.path(),
    )
    .expect("a store");
    let reader = history::Reader::new(&store, &sources, configuration.history());
    history::list(&reader, &history::ListQuery::new()).expect("listed");
    history::tree(&reader, &history::TreeQuery::new(WIDGETS)).expect("a tree");
    history::budget(
        &reader,
        &history::BudgetQuery::new(WIDGETS, "build-seconds"),
    )
    .expect("a budget");
    history::shifts(&reader, &history::ShiftsQuery::new()).expect("shifts");
    let change = history::ChangeQuery::new("pull/7").head(PULL_HEAD);
    history::query::change(&reader, &history::ChangeRowsQuery::new(WIDGETS, change))
        .expect("a change");
    assert_eq!(
        fixture.requests(),
        filled,
        "another program asked the provider"
    );
}

/// A change first answered `pending`, then `unmeasured`, is answered with its result after a
/// refresh that follows each result's arrival, and not before.
#[test]
fn a_pending_or_unmeasured_change_has_its_result_after_a_refresh_that_follows_it() {
    use onebudgetspec_e2e::history::{FixtureReader, PULL_HEAD, WIDGETS};
    let fixture = FixtureReader::new();
    let head = "5555555555555555555555555555555555555555";
    let ask_change = || {
        ask_fixture(
            &fixture,
            &[
                "history", "change", "pull/5", "--unit", WIDGETS, "--head", head, "--json",
            ],
        )
        .json()
    };
    assert_eq!(ask_change()["state"], "pending");
    // Its first result measured nothing.
    save_result(
        &fixture,
        "results-pull-5-first",
        &pull_result(&fixture, head, "pull-5-first", false),
    );
    assert_eq!(ask_change()["state"], "pending", "not before a refresh");
    ask_fixture(&fixture, &["history", "refresh"]);
    assert_eq!(ask_change()["state"], "unmeasured");
    // A second attempt measured it.
    save_result(
        &fixture,
        "results-pull-5-second",
        &pull_result(&fixture, head, "pull-5-second", true),
    );
    assert_eq!(ask_change()["state"], "unmeasured", "not before a refresh");
    ask_fixture(&fixture, &["history", "refresh"]);
    let answered = ask_change();
    assert_eq!(answered["state"], "measured", "{answered}");
    let pulled = ask_fixture(
        &fixture,
        &[
            "history", "change", "pull/7", "--unit", WIDGETS, "--head", PULL_HEAD, "--json",
        ],
    )
    .json();
    assert_eq!(
        answered["rows"], pulled["rows"],
        "the same result judged alike"
    );
}

/// A change whose first result, already saved when it is first asked about on an empty
/// cache, measured nothing is looked for again by the refresh after its retry, with no
/// question asked between them.
#[test]
fn a_change_first_asked_about_once_its_unmeasured_result_is_saved_has_its_retry_after_a_refresh() {
    use onebudgetspec_e2e::history::{FixtureReader, WIDGETS};
    let fixture = FixtureReader::new();
    let head = "9999999999999999999999999999999999999999";
    save_result(
        &fixture,
        "results-pull-9-first",
        &pull_result(&fixture, head, "pull-9-first", false),
    );
    let ask_change = || {
        ask_fixture(
            &fixture,
            &[
                "history", "change", "pull/9", "--unit", WIDGETS, "--head", head, "--json",
            ],
        )
        .json()
    };
    assert_eq!(ask_change()["state"], "unmeasured");
    save_result(
        &fixture,
        "results-pull-9-second",
        &pull_result(&fixture, head, "pull-9-second", true),
    );
    ask_fixture(&fixture, &["history", "refresh"]);
    let answered = ask_change();
    assert_eq!(answered["state"], "measured", "{answered}");
}

/// The fixture's saved pull request result, as the result of a run `run_id` at `head`,
/// measuring each budget as it did when `measured`, else losing its runner before any.
fn pull_result(
    fixture: &onebudgetspec_e2e::history::FixtureReader,
    head: &str,
    run_id: &str,
    measured: bool,
) -> Value {
    let mut run: Value = serde_json::from_slice(
        &fs::read(
            fixture
                .host()
                .join("widgets/files/results-pull-7")
                .join(RUN_FILE),
        )
        .expect("the pull request's result"),
    )
    .expect("JSON");
    run["head_sha"] = json!(head);
    run["run_id"] = json!(run_id);
    run["attempt"] = json!(if measured { 2 } else { 1 });
    if !measured {
        for result in run["results"]["results"].as_array_mut().expect("results") {
            result["actual"] = Value::Null;
            result["headroom"] = Value::Null;
            result["headroom_percent"] = Value::Null;
            result["verdict"] = json!("error");
            result["error"] = json!("the runner was lost");
        }
    }
    run
}

/// The window every document of these journeys is asked over, which holds every commit.
const ALL_TIME: [&str; 4] = [
    "--since",
    "2025-01-01T00:00:00Z",
    "--until",
    "2027-01-01T00:00:00Z",
];

/// Save on `host` the base push of commit `at` as its results entry `r<at>`: its own run, and
/// beside it, when it filled in `filled`, the `history-update.json` naming their runs.
pub(crate) fn save_push(host: &Host, history: &Generated, at: usize, filled: &[usize]) {
    let run = history.run_at(at).expect("a measured commit");
    let mut files = vec![(RUN_FILE, serde_json::to_vec(run).expect("a run"))];
    if !filled.is_empty() {
        let update = history::HistoryUpdate::new(
            REPOSITORY,
            history.base.base_ref.clone(),
            history.commit(at).sha.clone(),
            filled
                .iter()
                .map(|at| history.run_at(*at).expect("measured").clone())
                .collect(),
        );
        files.push((
            history::UPDATE_FILE,
            serde_json::to_vec(&update).expect("an update"),
        ));
    }
    host.save(
        RESULTS,
        &format!("r{at:04}"),
        &history.base.base_ref,
        &history.commit(at).sha,
        saved_at(history, at),
        &files,
    );
}

/// The branch's commits up to `at`, as the host lists them, newest first.
pub(crate) fn branch_through(host: &Host, history: &Generated, at: usize) {
    let commits: Vec<_> = (0..=at)
        .rev()
        .map(|at| history.commit(at).clone())
        .collect();
    host.set_commits(&commits);
}

/// A branch that wrote a checkpoint at `checkpoint` and saved each base push after it up to
/// `newest`, but those in `skipped`, whose runs the next push filled in.
fn checkpointed(
    host: &Host,
    history: &Generated,
    checkpoint: Option<usize>,
    newest: usize,
    skipped: &[usize],
) {
    if let Some(at) = checkpoint {
        save_history(host, history, at);
    }
    let mut waiting = Vec::new();
    for at in checkpoint.map_or(0, |at| at + 1)..=newest {
        if skipped.contains(&at) {
            waiting.push(at);
            continue;
        }
        save_push(host, history, at, &std::mem::take(&mut waiting));
    }
    branch_through(host, history, newest);
}

/// The keys of the entries downloaded since request `from`.
fn downloaded(host: &Host, from: usize) -> Vec<String> {
    requests_since(host, from)
        .iter()
        .filter(|request| request["op"] == "entry")
        .map(|request| request["key"].as_str().unwrap_or_default().to_owned())
        .collect()
}

/// `history <args> --json` from `setup`, its status asserted and its document validated
/// against `root`.
pub(crate) fn asked(setup: &Setup, args: &[&str], status: i32, root: &str) -> Value {
    let environment = setup.environment();
    let environment: Vec<(&str, &str)> = environment
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let mut all = vec!["history"];
    all.extend(args);
    all.push("--json");
    let run = run_in(setup.path(), all, &environment);
    run.expect_status(status);
    let document = run.json();
    crate::common::validate(root, &document);
    document
}

/// Every history document of the repository from `setup`, as it is the same whenever it is
/// asked: its list, tree, the story of `budget`, its shifts, base commit `landed` judged as
/// a change, and its export.
pub(crate) fn documents(setup: &Setup, budget: &str, landed: &str) -> Vec<Value> {
    fn with<'a>(verb: &[&'a str]) -> Vec<&'a str> {
        verb.iter().copied().chain(ALL_TIME).collect()
    }
    let out = tempfile::tempdir().expect("a directory");
    let out_path = out.path().to_string_lossy().into_owned();
    let export = asked(
        setup,
        &["export", "--unit", REPOSITORY, "--out", &out_path],
        0,
        "history-index",
    );
    let shifts = fs::read(out.path().join("shifts.json")).expect("shifts written");
    [
        asked(
            setup,
            &with(&["list", "--unit", REPOSITORY]),
            0,
            "history-list",
        ),
        asked(
            setup,
            &with(&["tree", "--unit", REPOSITORY]),
            0,
            "history-tree",
        ),
        asked(
            setup,
            &with(&["budget", "--unit", REPOSITORY, budget]),
            0,
            "history-budget",
        ),
        asked(
            setup,
            &with(&["shifts", "--unit", REPOSITORY]),
            0,
            "history-shifts",
        ),
        asked(
            setup,
            &["change", "--unit", REPOSITORY, "main", "--commit", landed],
            0,
            "history-change",
        ),
        export,
        serde_json::from_slice(&shifts).expect("JSON"),
    ]
    .into_iter()
    .map(|document| onebudgetspec_e2e::history::steady(document, true))
    .collect()
}

/// What a cold read of `host`'s history gives: its held history and every document, from a
/// working directory of its own, its cache empty.
fn cold(host: &Host, budget: &str, landed: &str) -> (history::Held, Vec<Value>) {
    let setup = Setup::new(host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    let held = history::held(&setup.store(host), &unit()).expect("held");
    (held, documents(&setup, budget, landed))
}

#[test]
fn a_checkpointed_unit_costs_one_download_a_push_and_one_more_at_a_new_checkpoint() {
    let host = Host::new();
    let history = generated(83, 45);
    checkpointed(&host, &history, Some(29), 35, &[]);
    let setup = Setup::new(&host, CacheKind::Host, "");
    let settings = AnalysisSettings::default();

    // Cold: the checkpoint and each of the 6 pushes after it, at most the fold limit.
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    assert_eq!(
        downloaded(&host, 0),
        [
            "h0029", "r0030", "r0031", "r0032", "r0033", "r0034", "r0035"
        ]
    );
    let store = setup.store(&host);
    let held = history::held(&store, &unit()).expect("held");
    assert_eq!(held.analyse(None, &settings), expected(&history, 35));
    assert!(held.past_fold_limit().is_none() && held.listing_incomplete().is_none());

    // Warm, nothing new: conditional listings alone, charged nothing, nothing downloaded.
    let asked_before = host.requests().len();
    let quiet = refresh(&setup, &["--unit", REPOSITORY]);
    quiet.expect_status(0);
    assert!(
        quiet.stdout.contains("3 request(s), 0 charged"),
        "{}",
        quiet.stdout
    );
    let looks = requests_since(&host, asked_before);
    assert_eq!(ops(&looks), ["entries", "entries", "entries"], "{looks:#?}");
    assert!(
        looks.iter().all(|look| look["revision"].is_string()),
        "{looks:#?}"
    );

    // One new push that writes no checkpoint: its own results entry, downloaded once.
    save_push(&host, &history, 36, &[]);
    branch_through(&host, &history, 36);
    let asked_before = host.requests().len();
    let pushed = refresh(&setup, &["--unit", REPOSITORY]);
    pushed.expect_status(0);
    // The README's row: the results listing, one commit listing and that push's download,
    // charged; the rolling and history listings answered unchanged.
    assert!(
        pushed.stdout.contains("5 request(s), 3 charged"),
        "{}",
        pushed.stdout
    );
    assert_eq!(downloaded(&host, asked_before), ["r0036"]);
    let held = history::held(&store, &unit()).expect("held");
    assert_eq!(held.analyse(None, &settings), expected(&history, 36));

    // Pushes up to 39, the last of which wrote a checkpoint: that checkpoint, downloaded
    // once, and none of the pushes it covers.
    for at in 37..=39 {
        save_push(&host, &history, at, &[]);
    }
    save_history(&host, &history, 39);
    branch_through(&host, &history, 39);
    let asked_before = host.requests().len();
    let crossed = refresh(&setup, &["--unit", REPOSITORY]);
    crossed.expect_status(0);
    // The README's row: the two listings and the checkpoint's download, and no commit
    // listing, since the checkpoint covers every push listed.
    assert!(
        crossed.stdout.contains("4 request(s), 3 charged"),
        "{}",
        crossed.stdout
    );
    assert_eq!(
        ops(&requests_since(&host, asked_before)),
        ["entries", "entries", "entries", "entry"]
    );
    let readme = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../README.md"))
        .expect("the README");
    for row in [
        "| The same, after one new base push that wrote no checkpoint | 3: the results listing, one commit listing and the download of that push's results |",
        "| The same, after base pushes the last of which wrote a checkpoint | 3: those two listings and the checkpoint's one download; no push it covers is downloaded |",
    ] {
        assert!(readme.contains(row), "the README states {row:?}");
    }
    assert_eq!(downloaded(&host, asked_before), ["h0039"]);
    let warm = history::held(&store, &unit()).expect("held");
    assert_eq!(warm.analyse(None, &settings), expected(&history, 39));
    let landed = history.commit(38).sha.clone();
    let (cold_held, cold_documents) = cold(&host, "build-seconds", &landed);
    assert_eq!(
        warm, cold_held,
        "a warm read past a checkpoint is a cold read"
    );
    assert_eq!(
        documents(&setup, "build-seconds", &landed),
        cold_documents,
        "every document is a cold read's"
    );
    // Asking what is held asks nothing.
    let asked_before = host.requests().len();
    history::held(&setup.store(&host), &unit()).expect("held");
    assert_eq!(host.requests().len(), asked_before);
}

/// Assert every document of `setup` holds no rows of the repository and carries `marker`
/// whose value is `expected`, `history budget` refusing with 2 and the same marker, and the
/// text of the list, tree, shifts, change and export saying so in `line`.
fn assert_unavailable(setup: &Setup, marker: &str, expected: &Value, line: &str) {
    let list = asked(
        setup,
        &[&["list", "--unit", REPOSITORY][..], &ALL_TIME].concat(),
        0,
        "history-list",
    );
    assert_eq!(list["units"][0][marker], *expected, "{list:#}");
    assert_eq!(list["rows"], json!([]));
    assert_eq!(list["totals"]["budgets"], 0);
    let tree = asked(setup, &["tree", "--unit", REPOSITORY], 0, "history-tree");
    assert_eq!(tree[marker], *expected);
    assert_eq!(tree["children"], json!([]));
    let shifts = asked(
        setup,
        &["shifts", "--unit", REPOSITORY],
        0,
        "history-shifts",
    );
    assert_eq!(shifts["units"][0][marker], *expected);
    assert_eq!(shifts["shifts"], json!([]));
    let change = asked(
        setup,
        &[
            "change",
            "--unit",
            REPOSITORY,
            "main",
            "--commit",
            &"c".repeat(40),
        ],
        0,
        "history-change",
    );
    assert_eq!(change[marker], *expected);
    assert_eq!(change["rows"], json!([]));
    assert_eq!(change["state"], "unavailable");
    let out = tempfile::tempdir().expect("a directory");
    let out_path = out.path().to_string_lossy().into_owned();
    let index = asked(
        setup,
        &["export", "--unit", REPOSITORY, "--out", &out_path],
        0,
        "history-index",
    );
    assert_eq!(index["units"][0][marker], *expected);
    assert_eq!(index["rows"], json!([]));
    let budget = asked(
        setup,
        &["budget", "--unit", REPOSITORY, "build-seconds"],
        2,
        "history-unavailable",
    );
    assert_eq!(budget[marker], *expected);
    assert_eq!(budget["unit"], REPOSITORY);
    let whole = format!("{REPOSITORY}: history unavailable: {line}");
    let text_out = tempfile::tempdir().expect("a directory");
    let text_out = text_out.path().to_string_lossy().into_owned();
    for verb in [
        &["export", "--unit", REPOSITORY, "--out", &text_out][..],
        &["list", "--unit", REPOSITORY][..],
        &["tree", "--unit", REPOSITORY],
        &["shifts", "--unit", REPOSITORY],
        &[
            "change",
            "--unit",
            REPOSITORY,
            "main",
            "--commit",
            &"c".repeat(40),
        ],
    ] {
        let text = refresh_free_text(setup, verb);
        let said: Vec<&str> = text
            .lines()
            .filter(|said| said.contains("history unavailable"))
            .collect();
        assert_eq!(said, [format!("  {whole}")], "{verb:?}: {text}");
    }
}

/// `history <args>` as text from `setup`.
fn refresh_free_text(setup: &Setup, args: &[&str]) -> String {
    let environment = setup.environment();
    let environment: Vec<(&str, &str)> = environment
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let mut all = vec!["history"];
    all.extend(args);
    let run = run_in(setup.path(), all, &environment);
    run.expect_status(0);
    run.stdout
}

/// The `marker` `history list --json` states of the repository from `setup`.
fn listed_marker(setup: &Setup, marker: &str) -> Value {
    let list = asked(
        setup,
        &[&["list", "--unit", REPOSITORY][..], &ALL_TIME].concat(),
        0,
        "history-list",
    );
    list["units"][0][marker].clone()
}

/// A checkpoint as a document names it: its hash and time, all a marker read back holds.
fn named(checkpoint: Option<&history::Commit>) -> Option<(&str, chrono::DateTime<chrono::Utc>)> {
    checkpoint.map(|commit| (commit.sha.as_str(), commit.committed_at))
}

/// What `store` holds is past its fold limit as `expected` says, `(after_checkpoint,
/// fold_limit, checkpoint)`, its listing not cut short, and the marker `setup`'s list states
/// reads back as the same.
fn assert_held_past(
    setup: &Setup,
    store: &history::Store,
    expected: (usize, usize, Option<&history::Commit>),
) {
    let held = history::held(store, &unit()).expect("held");
    let past = held.past_fold_limit().expect("held past its fold limit");
    let read: history::PastFoldLimit =
        serde_json::from_value(listed_marker(setup, "past_fold_limit")).expect("it reads");
    for said in [past, &read] {
        assert_eq!(
            (
                said.after_checkpoint,
                said.fold_limit,
                named(said.checkpoint.as_ref())
            ),
            (expected.0, expected.1, named(expected.2))
        );
    }
    assert!(held.listing_incomplete().is_none());
}

/// What `store` holds has its listing cut short after `checkpoint`, not past its fold limit,
/// and the marker `setup`'s list states reads back as the same.
fn assert_held_incomplete(
    setup: &Setup,
    store: &history::Store,
    checkpoint: Option<&history::Commit>,
) {
    let held = history::held(store, &unit()).expect("held");
    let incomplete = held
        .listing_incomplete()
        .expect("held with its listing cut short");
    let read: history::ListingIncomplete =
        serde_json::from_value(listed_marker(setup, "listing_incomplete")).expect("it reads");
    for said in [incomplete, &read] {
        assert_eq!(named(said.checkpoint.as_ref()), named(checkpoint));
    }
    assert!(held.past_fold_limit().is_none());
}

/// An unavailable history's `--json` document nobody received exits 3 naming the write,
/// never 2 as though it had been read.
// Linux only: /dev/full, a device that refuses every write, exists only there.
#[cfg(target_os = "linux")]
fn unwritable_unavailable_exits_3(setup: &Setup) {
    let full = fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .expect("/dev/full opens for writing");
    let output = crate::common::spawn(
        std::process::Command::new(crate::common::binary())
            .args([
                "history",
                "budget",
                "--unit",
                REPOSITORY,
                "build-seconds",
                "--json",
            ])
            .envs(setup.environment())
            .current_dir(setup.path())
            .stdin(std::process::Stdio::null())
            .stdout(full)
            .stderr(std::process::Stdio::piped()),
    )
    .wait_with_output()
    .expect("onebudgetspec's output is read");
    let stderr = String::from_utf8(output.stderr).expect("UTF-8");
    assert_eq!(output.status.code(), Some(3), "{stderr}");
    for named in [
        "history unavailable",
        "onebudgetspec: cannot write the report: No space left on device",
    ] {
        assert!(stderr.contains(named), "{named}: {stderr}");
    }
}

#[test]
fn past_the_fold_limit_no_update_is_downloaded_and_every_document_says_why() {
    let host = Host::new();
    let history = generated(89, 60);
    checkpointed(&host, &history, Some(10), 55, &[]);
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    assert_eq!(downloaded(&host, 0), ["h0010"], "the checkpoint alone");
    let checkpoint = history.commit(10);
    let marker = json!({
        "after_checkpoint": 45,
        "fold_limit": 40,
        "checkpoint": {"sha": checkpoint.sha, "committed_at": checkpoint.committed_at},
    });
    assert_unavailable(
        &setup,
        "past_fold_limit",
        &marker,
        &format!(
            "45 base commits follow its newest checkpoint, {}, more than the 40 a reader folds; the next base push writes a checkpoint",
            &checkpoint.sha[..12]
        ),
    );
    let refused = run_in(
        setup.path(),
        ["history", "budget", "--unit", REPOSITORY, "build-seconds"],
        &[(
            "ONEBUDGETSPEC_CACHE_DIR",
            &setup.host_cache().to_string_lossy(),
        )],
    );
    refused.expect_status(2);
    assert!(refused.stdout.is_empty(), "{}", refused.stdout);
    for named in [
        "45 base commits",
        &checkpoint.sha[..12],
        "the 40 a reader folds",
        "next base push",
    ] {
        assert!(
            refused.stderr.contains(named),
            "{named}: {}",
            refused.stderr
        );
    }
    #[cfg(target_os = "linux")]
    unwritable_unavailable_exits_3(&setup);
    // The library's reader holds the same cause, and nothing of the base's.
    assert_held_past(&setup, &setup.store(&host), (45, 40, Some(checkpoint)));
    assert_eq!(
        downloaded(&host, 0),
        ["h0010"],
        "no question downloads an update"
    );

    // A reader folding more folds every one, and answers as the per-push file would.
    let asked_before = host.requests().len();
    refresh(
        &setup,
        &["--unit", REPOSITORY, "--set", "checkpoints.fold_limit=50"],
    )
    .expect_status(0);
    assert_eq!(downloaded(&host, asked_before).len(), 45);
    let mut store = setup.store(&host);
    store = store.with_fold_limit(std::num::NonZeroU32::new(50).expect("50"));
    let held = history::held(&store, &unit()).expect("held");
    assert_eq!(
        held.analyse(None, &AnalysisSettings::default()),
        expected(&history, 55)
    );
}

/// `history change <reference> --head <head> --json` of the repository from `setup`, and the
/// same change as `history export --change` writes it.
fn saved_change(setup: &Setup, reference: &str, head: &str) -> (Value, Value) {
    let change = asked(
        setup,
        &["change", "--unit", REPOSITORY, reference, "--head", head],
        0,
        "history-change",
    );
    let out = tempfile::tempdir().expect("a directory");
    let out_path = out.path().to_string_lossy().into_owned();
    let wanted = format!("{REPOSITORY}:{reference}:{head}");
    asked(
        setup,
        &[
            "export", "--unit", REPOSITORY, "--out", &out_path, "--change", &wanted,
        ],
        0,
        "history-index",
    );
    let written: Vec<_> = fs::read_dir(out.path().join("changes"))
        .expect("the changes written")
        .map(|entry| entry.expect("an entry").path())
        .collect();
    assert_eq!(written.len(), 1, "{written:?}");
    let exported = serde_json::from_slice(&fs::read(&written[0]).expect("read")).expect("JSON");
    (change, exported)
}

#[test]
fn a_filled_cache_past_its_fold_limit_holds_no_row_until_a_new_checkpoint_folds_it_again() {
    let host = Host::new();
    let history = generated(101, 60);
    checkpointed(&host, &history, Some(10), 15, &[]);
    // A change CI measured, saved on its own branch.
    let change_head = "c0ffee0000000000000000000000000000000101";
    let mut run = history.run_at(15).expect("a measured commit").clone();
    run.run.head_sha = change_head.into();
    run.run.base_ref = "feature".into();
    host.save(
        RESULTS,
        "r-change",
        "feature",
        change_head,
        saved_at(&history, 15),
        &[(RUN_FILE, serde_json::to_vec(&run).expect("a run"))],
    );
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    let held = history::held(&setup.store(&host), &unit()).expect("held");
    assert_eq!(
        held.analyse(None, &AnalysisSettings::default()),
        expected(&history, 15)
    );
    let (change, exported) = saved_change(&setup, "feature", change_head);
    for answered in [&change, &exported] {
        assert_eq!(answered["state"], "measured", "{answered:#}");
        assert_ne!(answered["rows"], json!([]), "{answered:#}");
        assert_ne!(answered["totals"]["budgets"], 0, "{answered:#}");
    }

    // Forty more pushes and no checkpoint: 45 follow it, past the 40 a reader folds. The
    // filled cache's rows are held no longer, and no update is downloaded.
    for at in 16..=55 {
        save_push(&host, &history, at, &[]);
    }
    branch_through(&host, &history, 55);
    let asked_before = host.requests().len();
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    assert_eq!(downloaded(&host, asked_before), Vec::<String>::new());
    let checkpoint = history.commit(10);
    assert_unavailable(
        &setup,
        "past_fold_limit",
        &json!({
            "after_checkpoint": 45,
            "fold_limit": 40,
            "checkpoint": {"sha": checkpoint.sha, "committed_at": checkpoint.committed_at},
        }),
        &format!(
            "45 base commits follow its newest checkpoint, {}, more than the 40 a reader folds; the next base push writes a checkpoint",
            &checkpoint.sha[..12]
        ),
    );
    let held = history::held(&setup.store(&host), &unit()).expect("held");
    assert!(held.past_fold_limit().is_some());
    assert_eq!(
        held.analyse(None, &AnalysisSettings::default()).budgets,
        Vec::new()
    );
    // The saved change is judged against nothing: no row, no count, here and exported.
    let (change, exported) = saved_change(&setup, "feature", change_head);
    for answered in [&change, &exported] {
        assert_eq!(answered["state"], "unavailable", "{answered:#}");
        assert_eq!(answered["rows"], json!([]), "{answered:#}");
        assert_eq!(answered["removed"], json!([]), "{answered:#}");
        let totals = answered["totals"].as_object().expect("totals");
        assert!(totals.values().all(|count| count == 0), "{answered:#}");
        assert_eq!(answered["past_fold_limit"]["after_checkpoint"], 45);
    }

    // The next push writes a checkpoint: it alone is downloaded, and every answer is a cold
    // read's again.
    save_push(&host, &history, 56, &[]);
    save_history(&host, &history, 56);
    branch_through(&host, &history, 56);
    let asked_before = host.requests().len();
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    assert_eq!(downloaded(&host, asked_before), ["h0056"]);
    let held = history::held(&setup.store(&host), &unit()).expect("held");
    assert!(held.past_fold_limit().is_none() && held.listing_incomplete().is_none());
    assert_eq!(
        held.analyse(None, &AnalysisSettings::default()),
        expected(&history, 56)
    );
    let landed = history.commit(30).sha.clone();
    let (cold_held, cold_documents) = cold(&host, "build-seconds", &landed);
    assert_eq!(held, cold_held);
    assert_eq!(documents(&setup, "build-seconds", &landed), cold_documents);
    let (change, _) = saved_change(&setup, "feature", change_head);
    assert_eq!(change["state"], "measured", "{change:#}");
    assert_ne!(change["rows"], json!([]));
}

#[test]
fn a_listing_cut_short_folds_nothing_and_a_whole_one_folds_past_a_gap() {
    let host = Host::new();
    let history = generated(97, 20);
    checkpointed(&host, &history, Some(10), 15, &[]);
    // Listed by key: the newest two first, so the cut leaves out pushes 11 to 13.
    host.order(RESULTS, &["r0015", "r0014", "r0011", "r0012", "r0013"]);
    host.cut(RESULTS, 2);
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    assert_eq!(
        downloaded(&host, 0),
        ["h0010"],
        "no update from a listing cut short"
    );
    let checkpoint = history.commit(10);
    assert_unavailable(
        &setup,
        "listing_incomplete",
        &json!({"checkpoint": {"sha": checkpoint.sha, "committed_at": checkpoint.committed_at}}),
        &format!(
            "its listing of base pushes after its newest checkpoint, {}, is incomplete",
            &checkpoint.sha[..12]
        ),
    );
    // The library's reader holds the same cause, and nothing of the base's.
    assert_held_incomplete(&setup, &setup.store(&host), Some(checkpoint));
    assert_eq!(
        downloaded(&host, 0),
        ["h0010"],
        "holding it downloads nothing"
    );
    // The next listing is whole: every push is folded.
    let asked_before = host.requests().len();
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    assert_eq!(downloaded(&host, asked_before).len(), 5);
    let held = history::held(&setup.store(&host), &unit()).expect("held");
    assert_eq!(
        held.analyse(None, &AnalysisSettings::default()),
        expected(&history, 15)
    );

    // A whole listing in which commit 13 has no push folds the rest, 13 a gap.
    let with_gap = Host::new();
    save_history(&with_gap, &history, 10);
    for at in [11, 12, 14, 15] {
        save_push(&with_gap, &history, at, &[]);
    }
    branch_through(&with_gap, &history, 15);
    let setup = Setup::new(&with_gap, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    let held = history::held(&setup.store(&with_gap), &unit()).expect("held");
    assert!(held.listing_incomplete().is_none() && held.past_fold_limit().is_none());
    let bytes = pack_lacking(&history, 15, &[13]);
    let pack: HistoryPack = serde_json::from_slice(&bytes).expect("the pack reads");
    let mut commits = pack.earlier();
    commits.extend(pack.commits());
    commits.reverse();
    let mut saved = SavedRuns::new();
    saved.read("lacking", &bytes);
    let lacking = history::analyse(
        &Base::new(pack.repository(), pack.base_ref(), commits),
        &saved,
        None,
        &AnalysisSettings::default(),
    );
    assert_eq!(held.analyse(None, &AnalysisSettings::default()), lacking);
    assert!(
        !held
            .commits()
            .iter()
            .any(|commit| commit.sha == history.commit(13).sha)
    );
}

/// The updates of pushes `0..=newest` but `skipped`, each of the others filling in the
/// skipped runs before it, as `fold` takes them; and the compact file `fold(None, …)` builds of
/// them, as the plugin folds.
fn folded_from_nothing(history: &Generated, newest: usize, skipped: &[usize]) -> Vec<u8> {
    let mut updates = Vec::new();
    let mut waiting = Vec::new();
    for at in 0..=newest {
        let run = history.run_at(at).expect("measured").clone();
        if skipped.contains(&at) {
            waiting.push(run);
            continue;
        }
        updates.push(history::Update::new(run, std::mem::take(&mut waiting)));
    }
    let mut oldest_first = history.base.commits.clone();
    oldest_first.reverse();
    let folded = history::fold(None, &updates, &oldest_first).expect("folded");
    serde_json::to_vec(&folded.packed.history).expect("JSON")
}

/// A unit with no checkpoint whose listing is cut short before it lists any base push is
/// unavailable, never a history begun and empty, and the next whole listing folds every push.
#[test]
fn a_listing_cut_short_before_any_base_push_is_unavailable_never_empty() {
    let history = generated(101, 12);
    let skipped = [2, 5];
    let landed = history.commit(8).sha.clone();
    let before_any = Host::new();
    checkpointed(&before_any, &history, None, 9, &skipped);
    before_any.cut(RESULTS, 0);
    let before_any_setup = Setup::new(&before_any, CacheKind::Host, "");
    refresh(&before_any_setup, &["--unit", REPOSITORY]).expect_status(0);
    assert_eq!(downloaded(&before_any, 0), Vec::<String>::new());
    assert_unavailable(
        &before_any_setup,
        "listing_incomplete",
        &json!({"checkpoint": null}),
        "its listing of base pushes is incomplete, and it has no checkpoint",
    );
    assert_held_incomplete(
        &before_any_setup,
        &before_any_setup.store(&before_any),
        None,
    );
    refresh(&before_any_setup, &["--unit", REPOSITORY]).expect_status(0);
    let held = history::held(&before_any_setup.store(&before_any), &unit()).expect("held");
    assert!(held.listing_incomplete().is_none() && held.past_fold_limit().is_none());
    assert_eq!(
        held,
        cold(&before_any, "build-seconds", &landed).0,
        "the whole listing folds as a cold read does"
    );
}

#[test]
fn a_unit_with_no_checkpoint_folds_every_listed_push_warm_and_cold_as_fold_does() {
    let history = generated(101, 12);
    let skipped = [2, 5];
    let host = Host::new();
    checkpointed(&host, &history, None, 9, &skipped);
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    assert_eq!(downloaded(&host, 0).len(), 8, "every push, once");
    let landed = history.commit(8).sha.clone();
    let first = documents(&setup, "build-seconds", &landed);

    // The plugin's fold of the same pushes, saved as a compact history beside them.
    let plugin = Host::new();
    checkpointed(&plugin, &history, None, 9, &skipped);
    plugin.save(
        HISTORY,
        "folded",
        "main",
        &history.commit(9).sha,
        saved_at(&history, 9),
        &[(PACK_FILE, folded_from_nothing(&history, 9, &skipped))],
    );
    let (_, from_plugin) = cold(&plugin, "build-seconds", &landed);
    assert_eq!(first, from_plugin, "every document is the plugin's fold's");
    assert_eq!(first[0]["units"][0].get("past_fold_limit"), None);

    // Warm, a new push folds onto what is held, downloading it alone, as a cold read does.
    save_push(&host, &history, 10, &[]);
    branch_through(&host, &history, 10);
    let asked_before = host.requests().len();
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    assert_eq!(downloaded(&host, asked_before), ["r0010"]);
    let (cold_held, cold_documents) = cold(&host, "build-seconds", &landed);
    assert_eq!(
        history::held(&setup.store(&host), &unit()).expect("held"),
        cold_held
    );
    assert_eq!(documents(&setup, "build-seconds", &landed), cold_documents);

    // Past a fold limit of 3, cold and with no compact file: exactly one download, the
    // newest base results entry, which tells a unit holding a rolling file from one that
    // folds from no checkpoint (as a read with no compact file always has). It holds none,
    // so no update is downloaded past it, nothing is folded, and the unit says why with a
    // null checkpoint. With a checkpoint, past the limit nothing beyond it is downloaded
    // (`past_the_fold_limit_no_update_is_downloaded_and_every_document_says_why`).
    let limited = Setup::new(&host, CacheKind::Host, "");
    fs::write(
        limited.path().join("onebudgetspec.yaml"),
        format!(
            "{}checkpoints: {{every: 2, fold_limit: 3}}\n",
            fs::read_to_string(setup.path().join("onebudgetspec.yaml")).expect("settings")
        ),
    )
    .expect("written");
    let asked_before = host.requests().len();
    refresh(&limited, &["--unit", REPOSITORY]).expect_status(0);
    assert_eq!(downloaded(&host, asked_before), ["r0010"]);
    assert_unavailable(
        &limited,
        "past_fold_limit",
        &json!({"after_checkpoint": 9, "fold_limit": 3, "checkpoint": null}),
        "9 base commits and no checkpoint, more than the 3 a reader folds; the next base push writes a checkpoint",
    );
    assert_held_past(
        &limited,
        &limited
            .store(&host)
            .with_fold_limit(std::num::NonZeroU32::new(3).expect("3")),
        (9, 3, None),
    );
    assert_eq!(downloaded(&host, asked_before), ["r0010"]);

    // A listing cut short downloads nothing at all.
    let cut = Host::new();
    checkpointed(&cut, &history, None, 9, &skipped);
    cut.cut(RESULTS, 3);
    let cut_setup = Setup::new(&cut, CacheKind::Host, "");
    refresh(&cut_setup, &["--unit", REPOSITORY]).expect_status(0);
    assert_eq!(downloaded(&cut, 0), Vec::<String>::new());
    assert_unavailable(
        &cut_setup,
        "listing_incomplete",
        &json!({"checkpoint": null}),
        "its listing of base pushes is incomplete, and it has no checkpoint",
    );
    assert_held_incomplete(&cut_setup, &cut_setup.store(&cut), None);

    // A whole listing with no push is a history begun: complete and empty.
    let fresh = Host::new();
    branch_through(&fresh, &history, 3);
    let fresh_setup = Setup::new(&fresh, CacheKind::Host, "");
    refresh(&fresh_setup, &["--unit", REPOSITORY]).expect_status(0);
    let list = asked(
        &fresh_setup,
        &[&["list", "--unit", REPOSITORY][..], &ALL_TIME].concat(),
        0,
        "history-list",
    );
    let listed = &list["units"][0];
    assert!(
        listed.get("past_fold_limit").is_none() && listed.get("listing_incomplete").is_none(),
        "{list:#}"
    );
    assert_eq!(listed["runs"], 0);
    assert_eq!(list["rows"], json!([]));
}

/// The derived file's bytes, if the cache holds one.
fn derived_bytes(setup: &Setup) -> Option<Vec<u8>> {
    let values = setup.host_cache().join("layout-1").join("values");
    fs::read_dir(&values)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.to_string_lossy().contains("derived"))
        .and_then(|path| fs::read(path).ok())
}

/// A refresh whose second download fails reports it as the store reports any failed
/// download, writes no history folded from part of the updates, and a retry answers as a
/// cold read.
fn assert_failed_download_folds_nothing(host: &Host, setup: &Setup, failing: &str, landed: &str) {
    let before = derived_bytes(setup);
    host.fail_entry(failing);
    let failed = refresh(setup, &["--unit", REPOSITORY]);
    failed.expect_status(3);
    assert!(
        failed.stderr.contains("history refresh failed")
            && failed.stderr.contains("the host refused entry"),
        "{}",
        failed.stderr
    );
    assert_eq!(
        derived_bytes(setup),
        before,
        "no derived file from a partial fold"
    );
    refresh(setup, &["--unit", REPOSITORY]).expect_status(0);
    let (cold_held, cold_documents) = cold(host, "build-seconds", landed);
    assert_eq!(
        history::held(&setup.store(host), &unit()).expect("held"),
        cold_held
    );
    assert_eq!(documents(setup, "build-seconds", landed), cold_documents);
}

#[test]
fn a_download_failing_after_another_succeeded_folds_nothing_until_a_retry_folds_all() {
    let history = generated(103, 20);
    let landed = history.commit(8).sha.clone();
    for checkpoint in [Some(4), None] {
        // Cold: of the pushes after the checkpoint, the second's download fails.
        let host = Host::new();
        checkpointed(&host, &history, checkpoint, 9, &[]);
        let setup = Setup::new(&host, CacheKind::Host, "");
        let second = checkpoint.map_or(1, |at| at + 2);
        assert_failed_download_folds_nothing(&host, &setup, &format!("r{second:04}"), &landed);
        // Warm over that fold: two new pushes, the second's download failing.
        for at in 10..=11 {
            save_push(&host, &history, at, &[]);
        }
        branch_through(&host, &history, 11);
        assert!(derived_bytes(&setup).is_some(), "a fold is held");
        assert_failed_download_folds_nothing(&host, &setup, "r0011", &landed);
    }
}

#[test]
fn an_entry_older_than_the_checkpoint_listed_before_an_update_hides_no_update() {
    let history = generated(107, 20);
    let host = Host::new();
    checkpointed(&host, &history, Some(10), 12, &[]);
    // A push older than the checkpoint, listed first by its key.
    save_push(&host, &history, 6, &[]);
    host.order(RESULTS, &["r0006", "r0012", "r0011"]);
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    let store = setup.store(&host);
    let settings = AnalysisSettings::default();
    assert_eq!(
        history::held(&store, &unit())
            .expect("held")
            .analyse(None, &settings),
        expected(&history, 12)
    );
    // Warm, each look asks only after the newest key held, and the host lists another old
    // push before each new one.
    for (old, new) in [(7, 13), (8, 14)] {
        save_push(&host, &history, new, &[]);
        save_push(&host, &history, old, &[]);
        branch_through(&host, &history, new);
        let asked_before = host.requests().len();
        refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
        let looks = requests_since(&host, asked_before);
        assert!(
            looks
                .iter()
                .any(|look| look["artifact"] == RESULTS && look["after"].is_string()),
            "{looks:#?}"
        );
        assert_eq!(downloaded(&host, asked_before), [format!("r{new:04}")]);
        let held = history::held(&store, &unit()).expect("held");
        assert_eq!(held.analyse(None, &settings), expected(&history, new));
    }
}

#[test]
fn an_update_naming_another_head_or_runs_that_cannot_fold_folds_its_own_run_alone() {
    let history = generated(109, 16);
    let host = Host::new();
    save_history(&host, &history, 8);
    for at in [9, 10, 12] {
        save_push(&host, &history, at, &[]);
    }
    // Push 11 saved nothing. Push 13's update fills it in but names another commit, and push
    // 14's fills in a run of another repository: each folds its own run alone, 11 a gap.
    let mut elsewhere = history.run_at(11).expect("measured").clone();
    elsewhere.run.repository = "example.test/owner/elsewhere".into();
    let filled = |head: usize, runs| {
        history::HistoryUpdate::new(REPOSITORY, "main", history.commit(head).sha.clone(), runs)
    };
    for (at, update) in [
        (
            13,
            filled(12, vec![history.run_at(11).expect("measured").clone()]),
        ),
        (14, filled(14, vec![elsewhere])),
    ] {
        host.save(
            RESULTS,
            &format!("r{at:04}"),
            "main",
            &history.commit(at).sha,
            saved_at(&history, at),
            &[
                (
                    RUN_FILE,
                    serde_json::to_vec(history.run_at(at).expect("measured")).expect("a run"),
                ),
                (
                    history::UPDATE_FILE,
                    serde_json::to_vec(&update).expect("an update"),
                ),
            ],
        );
    }
    branch_through(&host, &history, 14);
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    let held = history::held(&setup.store(&host), &unit()).expect("held");
    let bytes = pack_lacking(&history, 14, &[11]);
    let pack: HistoryPack = serde_json::from_slice(&bytes).expect("the pack reads");
    let mut commits = pack.earlier();
    commits.extend(pack.commits());
    commits.reverse();
    let mut saved = SavedRuns::new();
    saved.read("lacking", &bytes);
    let lacking = history::analyse(
        &Base::new(pack.repository(), pack.base_ref(), commits),
        &saved,
        None,
        &AnalysisSettings::default(),
    );
    assert_eq!(held.analyse(None, &AnalysisSettings::default()), lacking);
}

#[test]
fn a_push_of_a_commit_no_longer_of_the_branch_sends_for_the_commits_once() {
    let history = generated(113, 12);
    let host = Host::new();
    checkpointed(&host, &history, Some(6), 9, &[]);
    // A push whose commit was force-pushed away: no listing of the branch names it.
    let mut stray = history.run_at(9).expect("measured").clone();
    stray.run.head_sha = "f".repeat(40);
    host.save(
        RESULTS,
        "r-stray",
        "main",
        &"f".repeat(40),
        saved_at(&history, 9),
        &[(RUN_FILE, serde_json::to_vec(&stray).expect("a run"))],
    );
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    assert_eq!(host.count("commits"), 1);
    let held = history::held(&setup.store(&host), &unit()).expect("held");
    assert_eq!(
        held.analyse(None, &AnalysisSettings::default()),
        expected(&history, 9)
    );
    for _ in 0..2 {
        let quiet = refresh(&setup, &["--unit", REPOSITORY]);
        quiet.expect_status(0);
        assert!(quiet.stdout.contains("0 charged"), "{}", quiet.stdout);
    }
    assert_eq!(
        host.count("commits"),
        1,
        "the stray commit is not looked for again"
    );
}

/// The cache's value whose path names `kind` and `key`.
fn cached_value(setup: &Setup, kind: &str, key: &str) -> std::path::PathBuf {
    let values = setup.host_cache().join("layout-1").join("values");
    // A value's file is named by its key, `<layout>/<kind>/…`, with each `/` written `%2f`;
    // only that name is matched, as the directory above it may hold either word (macOS's
    // temporary directories sit under `/var/folders`).
    let prefix = format!("{}%2f{kind}%2f", history::KEY_LAYOUT);
    fs::read_dir(&values)
        .expect("the cache holds values")
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(&prefix) && name.contains(key))
        })
        .unwrap_or_else(|| panic!("a cached {kind} {key}"))
}

#[test]
fn a_results_entry_an_earlier_release_cached_without_its_update_is_fetched_again_once() {
    let history = generated(127, 16);
    let host = Host::new();
    // Push 13 saved nothing, and push 14 filled its run in.
    checkpointed(&host, &history, Some(10), 15, &[13]);
    let update = host
        .state()
        .join("files")
        .join("r0014")
        .join(history::UPDATE_FILE);
    let saved = fs::read(&update).expect("push 14's update");

    // An earlier release fetched push 14's entry, keeping its run and no update file, and
    // stored it under its own entry magic; it kept no fold and no derived file of this one.
    fs::remove_file(&update).expect("removed");
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    let entry = cached_value(&setup, "entry", "r0014");
    let mut bytes = fs::read(&entry).expect("the cached entry");
    let magic = b"onebudgetspec-entry-3\n";
    assert!(bytes.starts_with(magic), "this release's magic");
    bytes[..magic.len()].copy_from_slice(b"onebudgetspec-entry-2\n");
    fs::write(&entry, bytes).expect("written");
    for kind in ["derived", "fold"] {
        fs::remove_file(cached_value(&setup, kind, "main")).expect("removed");
    }
    fs::write(&update, saved).expect("restored");

    // A refresh fetches that entry once more, whole, and folds the run it filled in.
    let asked_before = host.requests().len();
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    assert_eq!(downloaded(&host, asked_before), ["r0014"]);
    let held = history::held(&setup.store(&host), &unit()).expect("held");
    assert!(
        held.commits()
            .iter()
            .any(|commit| commit.sha == history.commit(13).sha),
        "the filled run is folded"
    );
    assert_eq!(
        held.analyse(None, &AnalysisSettings::default()),
        expected(&history, 15)
    );
    let landed = history.commit(14).sha.clone();
    let (cold_held, cold_documents) = cold(&host, "build-seconds", &landed);
    assert_eq!(held, cold_held);
    assert_eq!(documents(&setup, "build-seconds", &landed), cold_documents);
    // Once fetched again it is this release's, and never fetched a third time.
    let asked_before = host.requests().len();
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    assert_eq!(downloaded(&host, asked_before), Vec::<String>::new());
}

/// What analysing pushes `0..=at` but `lacking` packed per push gives, as `expected` does of
/// every push.
fn expected_lacking(history: &Generated, at: usize, lacking: &[usize]) -> history::History {
    let bytes = pack_lacking(history, at, lacking);
    let pack: HistoryPack = serde_json::from_slice(&bytes).expect("the pack reads");
    let mut commits = pack.earlier();
    commits.extend(pack.commits());
    commits.reverse();
    let mut saved = SavedRuns::new();
    saved.read("lacking", &bytes);
    history::analyse(
        &Base::new(pack.repository(), pack.base_ref(), commits),
        &saved,
        None,
        &AnalysisSettings::default(),
    )
}

/// Save on `host` the base push of commit `at` as its results entry `r<at>`, holding `files`.
fn save_files(host: &Host, history: &Generated, at: usize, files: &[(&str, Vec<u8>)]) {
    host.save(
        RESULTS,
        &format!("r{at:04}"),
        "main",
        &history.commit(at).sha,
        saved_at(history, at),
        files,
    );
}

#[test]
fn a_listing_cut_short_that_holds_a_push_for_every_commit_after_the_checkpoint_is_folded() {
    let history = generated(131, 16);
    let host = Host::new();
    // A push older than the checkpoint is listed last, past where the listing stops.
    save_push(&host, &history, 5, &[]);
    checkpointed(&host, &history, Some(10), 13, &[]);
    host.order(RESULTS, &["r0013", "r0012", "r0011", "r0005"]);
    host.cut(RESULTS, 3);
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    assert_eq!(
        downloaded(&host, 0),
        ["h0010", "r0011", "r0012", "r0013"],
        "every push after the checkpoint, from a listing that stopped after them"
    );
    let held = history::held(&setup.store(&host), &unit()).expect("held");
    assert!(held.listing_incomplete().is_none() && held.past_fold_limit().is_none());
    assert_eq!(
        held.analyse(None, &AnalysisSettings::default()),
        expected(&history, 13)
    );
}

#[test]
fn an_update_file_that_does_not_read_or_is_of_another_version_folds_its_push_s_run_alone() {
    let history = generated(137, 16);
    let host = Host::new();
    save_history(&host, &history, 8);
    save_push(&host, &history, 9, &[]);
    // Push 10's update does not read, push 11 saved nothing, and push 12's update, filling 11
    // in, is of a version this release does not know: each folds its own run alone, 11 a gap.
    let run = |at: usize| serde_json::to_vec(history.run_at(at).expect("measured")).expect("a run");
    save_files(
        &host,
        &history,
        10,
        &[
            (RUN_FILE, run(10)),
            (history::UPDATE_FILE, b"{\"schema_version\": 1,".to_vec()),
        ],
    );
    let mut unknown = serde_json::to_value(history::HistoryUpdate::new(
        REPOSITORY,
        "main",
        history.commit(12).sha.clone(),
        vec![history.run_at(11).expect("measured").clone()],
    ))
    .expect("an update");
    unknown["schema_version"] = json!(2);
    save_files(
        &host,
        &history,
        12,
        &[
            (RUN_FILE, run(12)),
            (
                history::UPDATE_FILE,
                serde_json::to_vec(&unknown).expect("JSON"),
            ),
        ],
    );
    branch_through(&host, &history, 12);
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    let held = history::held(&setup.store(&host), &unit()).expect("held");
    assert_eq!(
        held.analyse(None, &AnalysisSettings::default()),
        expected_lacking(&history, 12, &[11])
    );
    for at in [10, 12] {
        assert!(
            held.commits()
                .iter()
                .any(|commit| commit.sha == history.commit(at).sha),
            "push {at}'s own run is folded"
        );
    }
    assert!(
        !held
            .commits()
            .iter()
            .any(|commit| commit.sha == history.commit(11).sha),
        "the run of another version's update is not folded"
    );
}

#[test]
fn an_update_naming_another_repository_or_branch_than_its_push_s_run_folds_that_run_alone() {
    let history = generated(138, 16);
    let host = Host::new();
    save_history(&host, &history, 8);
    for at in 9..=10 {
        save_push(&host, &history, at, &[]);
    }
    // Push 12 fills 11 in under another repository's name, push 14 fills 13 in under another
    // branch's: neither filled run is folded, so 11 and 13 are gaps, and 12 and 14 are not.
    let run = |at: usize| serde_json::to_vec(history.run_at(at).expect("measured")).expect("a run");
    for (at, repository, base_ref) in [
        (
            12,
            "example.test/other/widgets",
            history.base.base_ref.as_str(),
        ),
        (14, REPOSITORY, "release"),
    ] {
        let foreign = history::HistoryUpdate::new(
            repository,
            base_ref,
            history.commit(at).sha.clone(),
            vec![history.run_at(at - 1).expect("measured").clone()],
        );
        save_files(
            &host,
            &history,
            at,
            &[
                (RUN_FILE, run(at)),
                (
                    history::UPDATE_FILE,
                    serde_json::to_vec(&foreign).expect("JSON"),
                ),
            ],
        );
    }
    branch_through(&host, &history, 14);
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    let held = history::held(&setup.store(&host), &unit()).expect("held");
    assert_eq!(
        held.analyse(None, &AnalysisSettings::default()),
        expected_lacking(&history, 14, &[11, 13])
    );
    let folded = |at: usize| {
        held.commits()
            .iter()
            .any(|commit| commit.sha == history.commit(at).sha)
    };
    assert!(folded(12) && folded(14), "each push's own run is folded");
    assert!(!folded(11) && !folded(13), "no foreign update's run is");
}

#[test]
fn a_push_whose_own_run_is_not_a_run_of_its_commit_is_left_out_of_the_fold() {
    let history = generated(139, 16);
    let host = Host::new();
    save_history(&host, &history, 8);
    save_push(&host, &history, 9, &[]);
    // Push 10's run is push 9's, of another commit, and push 11's is no run at all: neither
    // is folded, and the pushes after them are.
    let run = |at: usize| serde_json::to_vec(history.run_at(at).expect("measured")).expect("a run");
    save_files(&host, &history, 10, &[(RUN_FILE, run(9))]);
    save_files(
        &host,
        &history,
        11,
        &[(RUN_FILE, b"{\"not\": \"a run\"}".to_vec())],
    );
    save_push(&host, &history, 12, &[]);
    branch_through(&host, &history, 12);
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    let held = history::held(&setup.store(&host), &unit()).expect("held");
    assert!(held.listing_incomplete().is_none() && held.past_fold_limit().is_none());
    assert_eq!(
        held.analyse(None, &AnalysisSettings::default()),
        expected_lacking(&history, 12, &[10, 11])
    );
}

#[test]
fn a_cached_fold_damaged_altered_or_of_another_checkpoint_or_updates_is_folded_again_asking_nothing()
 {
    let history = generated(149, 18);
    let host = Host::new();
    checkpointed(&host, &history, Some(10), 14, &[12]);
    let landed = history.commit(13).sha.clone();
    let (cold_held, cold_documents) = cold(&host, "build-seconds", &landed);
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    let fold = cached_value(&setup, "fold", "main");
    let stored = fs::read(&fold).expect("the cached fold");
    let magic = b"onebudgetspec-fold-2\n";
    let rest = stored.strip_prefix(magic).expect("this release's fold");
    let end = rest
        .iter()
        .position(|byte| *byte == b'\n')
        .expect("a header");
    let header: Value = serde_json::from_slice(&rest[..end]).expect("a header");
    // Another repository's history, which no fold of this checkpoint and these updates holds.
    let foreign = pack_at(&generated(151, 18), 10);
    // Framed as the store frames a fold, `sealed` naming the foreign file's digest.
    let framed = |header: &Value, sealed: bool| {
        let mut header = header.clone();
        if sealed {
            let digest = sha2::Sha256::digest(&foreign);
            let hex = digest.iter().fold(String::new(), |mut hex, byte| {
                let _ = write!(hex, "{byte:02x}");
                hex
            });
            header["pack_sha256"] = json!(hex);
        }
        let mut bytes = magic.to_vec();
        bytes.extend(serde_json::to_vec(&header).expect("JSON"));
        bytes.push(b'\n');
        bytes.extend(&foreign);
        bytes
    };
    let mut of_another_checkpoint = header.clone();
    of_another_checkpoint["checkpoint"] = json!("another-checkpoint");
    of_another_checkpoint["updates"] = json!([]);
    let mut of_other_updates = header.clone();
    of_other_updates["updates"] = json!(["r9999"]);
    for (name, bytes) in [
        ("damaged", b"onebudgetspec-fold-2\nnot a header".to_vec()),
        ("not a fold", b"no fold at all".to_vec()),
        ("of an earlier build", {
            let mut earlier = b"onebudgetspec-fold-1\n".to_vec();
            earlier.extend(&stored[magic.len()..]);
            earlier
        }),
        ("another file under its header", framed(&header, false)),
        (
            "of another checkpoint",
            framed(&of_another_checkpoint, true),
        ),
        ("of other updates", framed(&of_other_updates, true)),
    ] {
        fs::write(&fold, bytes).expect("written");
        fs::remove_file(cached_value(&setup, "derived", "main")).expect("removed");
        let asked_before = host.requests().len();
        let held = history::held(&setup.store(&host), &unit()).expect("held");
        assert_eq!(held, cold_held, "{name}: folded again into a cold read");
        assert_eq!(
            host.requests().len(),
            asked_before,
            "{name}: every entry it folds is held"
        );
        assert_eq!(
            documents(&setup, "build-seconds", &landed),
            cold_documents,
            "{name}"
        );
        assert_eq!(
            fs::read(&fold).expect("stored again"),
            stored,
            "{name}: the fold is stored again"
        );
    }
}

#[test]
fn a_newest_checkpoint_that_does_not_read_is_named_and_the_one_before_it_read_with_the_pushes_after()
 {
    let history = generated(157, 16);
    // The checkpoint at 5 reads; the newest, at 10, does not, and pushes 11 to 13 follow it.
    let host = Host::new();
    save_history(&host, &history, 5);
    host.save(
        HISTORY,
        "h0010",
        "main",
        &history.commit(10).sha,
        saved_at(&history, 10),
        &[(PACK_FILE, b"{\"not\": \"a compact history\"}".to_vec())],
    );
    for at in 11..=13 {
        save_push(&host, &history, at, &[]);
    }
    branch_through(&host, &history, 13);
    let landed = history.commit(12).sha.clone();
    let (cold_held, cold_documents) = cold(&host, "build-seconds", &landed);
    assert!(cold_held.listing_incomplete().is_none() && cold_held.past_fold_limit().is_none());
    assert!(
        !cold_held.rejected.is_empty(),
        "the checkpoint that does not read is named"
    );
    let read = cold_held.analyse(None, &AnalysisSettings::default());
    for at in [5, 11, 12, 13] {
        assert!(
            read.commits
                .iter()
                .any(|commit| commit.sha == history.commit(at).sha),
            "commit {at} is read"
        );
    }
    // A warm cache reading it again, its derived file gone, asks nothing and answers alike.
    let setup = Setup::new(&host, CacheKind::Host, "");
    refresh(&setup, &["--unit", REPOSITORY]).expect_status(0);
    fs::remove_file(cached_value(&setup, "derived", "main")).expect("removed");
    let asked_before = host.requests().len();
    let warm = history::held(&setup.store(&host), &unit()).expect("held");
    assert_eq!(host.requests().len(), asked_before);
    assert_eq!(warm, cold_held);
    assert_eq!(documents(&setup, "build-seconds", &landed), cold_documents);
}
