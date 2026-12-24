//! A base branch's history kept as one rolling entry per base push. Each push of a branch runs
//! `history roll` in its own checkout, its cache empty, and its CI saves the directory written
//! as an entry of `budget-history-rolling`; a reader answers every question from the newest
//! one, a first load costing one listing and at most two downloads and a look after each new
//! push one listing and one download, a new checkpoint's included, as the README charges them,
//! each document the one the same pushes give saved as results and compact histories. The
//! writer prints what it wrote, removes an earlier push's files from its directory, reads
//! `checkpoints.every` from the settings, takes a filled run in, says on stderr that a due
//! checkpoint was put off where the one before cannot be downloaded, and refuses a file that
//! is no valid run with 2 and a host that fails, a checkout too shallow to hold the checkpoint and a
//! directory it cannot make with 3, writing nothing. After a force push that abandoned a
//! checkpoint, a rolling one or an earlier release's compact history, the next one is built on
//! the newest still on the branch, or on the results saved where there is none, and read as the
//! current branch's saved runs are.

use std::fs;
use std::path::Path;

use onebudgetspec_core::history::{
    Commit, HistoryPack, PACK_FILE, ROLLING_ARTIFACT, RUN_FILE, UPDATE_FILE,
};
use onebudgetspec_core::testing::Generated;
use onebudgetspec_e2e::history::{
    CacheKind, Host, REPOSITORY, Setup, generated, save_history, saved_at,
};
use serde_json::{Value, json};

use super::history_cache::{branch_through, documents, refresh, requests_since, save_push};
use crate::common::{Run, run_in, validate};

const EVERY: usize = 6;

/// `history roll` of commit `at` from `setup`, `filled` those it filled in, writing into the
/// checkout's `rolling`.
fn roll(setup: &Setup, history: &Generated, at: usize, filled: &[usize], more: &[&str]) -> Run {
    let write = |name: &str, at: usize| {
        let run = history.run_at(at).expect("a measured commit");
        fs::write(
            setup.path().join(name),
            serde_json::to_vec(run).expect("a run"),
        )
        .expect("written");
    };
    write(RUN_FILE, at);
    let mut args: Vec<String> = ["history", "roll", "--unit", REPOSITORY, "--run", RUN_FILE]
        .map(str::to_owned)
        .into();
    for at in filled {
        let name = format!("filled-{at}.json");
        write(&name, *at);
        args.extend(["--filled".to_owned(), name]);
    }
    args.extend(["--out", "rolling", "--set"].map(str::to_owned));
    args.push(format!("checkpoints.every={EVERY}"));
    args.extend(more.iter().map(|arg| (*arg).to_owned()));
    let environment = setup.environment();
    let environment: Vec<(&str, &str)> = environment
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    run_in(setup.path(), args, &environment)
}

/// The names of the files `setup`'s push wrote.
fn written(setup: &Setup) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(setup.path().join("rolling"))
        .into_iter()
        .flatten()
        .map(|file| {
            file.expect("a file")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

/// Save what `setup`'s push of commit `at` wrote as rolling entry `b<at>`.
fn publish(host: &Host, setup: &Setup, history: &Generated, at: usize) {
    let names = written(setup);
    let files: Vec<(&str, Vec<u8>)> = names
        .iter()
        .map(|name| {
            let path = setup.path().join("rolling").join(name);
            (name.as_str(), fs::read(path).expect("a file written"))
        })
        .collect();
    host.save(
        ROLLING_ARTIFACT,
        &format!("b{at:04}"),
        &history.base.base_ref,
        &history.commit(at).sha,
        saved_at(history, at),
        &files,
    );
}

/// Commit `at` pushed on both hosts: its results, then its rolling entry on `host` and, where
/// that holds a checkpoint, the same history on `earlier` as an earlier release saves it.
fn push(host: &Host, earlier: &Host, history: &Generated, at: usize, filled: &[usize]) -> Run {
    for each in [host, earlier] {
        save_push(each, history, at, filled);
        branch_through(each, history, at);
    }
    let checkout = Setup::new(host, CacheKind::Host, "");
    let rolled = roll(&checkout, history, at, filled, &["--json"]);
    rolled.expect_status(0);
    validate("history-update", &rolled.json());
    let update = fs::read(checkout.path().join("rolling").join(UPDATE_FILE)).expect("the update");
    let update: Value = serde_json::from_slice(&update).expect("JSON");
    assert_eq!(rolled.json(), update, "it prints the update it wrote");
    if written(&checkout).contains(&PACK_FILE.to_owned()) {
        save_history(earlier, history, at);
    }
    publish(host, &checkout, history, at);
    rolled
}

/// `<op> <artifact or entry>` of each request since `from`.
fn asked_since(host: &Host, from: usize) -> Vec<String> {
    requests_since(host, from)
        .iter()
        .map(|request| {
            let of = request.get("artifact").or(request.get("key"));
            format!(
                "{} {}",
                request["op"].as_str().unwrap_or_default(),
                of.and_then(Value::as_str).unwrap_or_default()
            )
        })
        .collect()
}

#[test]
fn a_history_rolled_by_each_base_push_is_read_from_the_newest_entry_as_the_readme_charges_it() {
    let (host, earlier) = (Host::new(), Host::new());
    let history = generated(113, 17);
    for at in 0..9 {
        push(&host, &earlier, &history, at, &[]);
    }
    let readme = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../README.md"))
        .expect("the README");
    for row in [
        "| A look when nothing is new | 0: one listing, answered as unchanged |",
        "| A look after new base pushes, however many and whether or not one wrote a checkpoint | 2: ",
        "| The first load | 3: that listing, the newest rolling entry and the checkpoint it names,",
    ] {
        assert!(readme.contains(row), "the README states {row:?}");
    }
    let listing = format!("entries {ROLLING_ARTIFACT}");
    let look = |setup: &Setup, cost: &str, expected: &[&str]| {
        let from = host.requests().len();
        let looked = refresh(setup, &["--unit", REPOSITORY]);
        looked.expect_status(0);
        assert!(looked.stdout.contains(cost), "{}", looked.stdout);
        let expected: Vec<String> = std::iter::once(listing.clone())
            .chain(expected.iter().map(|key| format!("entry {key}")))
            .collect();
        assert_eq!(asked_since(&host, from), expected);
    };
    let same = |setup: &Setup, landed: usize| {
        let whole = Setup::new(&earlier, CacheKind::Host, "");
        refresh(&whole, &["--unit", REPOSITORY]).expect_status(0);
        let landed = &history.commit(landed).sha;
        assert_eq!(
            documents(setup, "build-seconds", landed),
            documents(&whole, "build-seconds", landed)
        );
    };
    let reader = Setup::new(&host, CacheKind::Host, "");
    look(
        &reader,
        "9 base run(s) held; 3 request(s), 3 charged",
        &["b0008", "b0005"],
    );
    same(&reader, 4);
    look(&reader, "1 request(s), 0 charged", &[]);
    for at in 9..13 {
        // Commit 10's job saved nothing; the next push measured it too.
        if at == 10 {
            continue;
        }
        let filled: &[usize] = if at == 11 { &[10] } else { &[] };
        let rolled = push(&host, &earlier, &history, at, filled);
        assert_eq!(
            rolled.json()["filled"].as_array().map(Vec::len),
            Some(filled.len())
        );
        let checkpoint = &rolled.json()["rolled"]["checkpoint"]["in"];
        assert_eq!(checkpoint, if at == 11 { "this_bundle" } else { "entry" });
        look(&reader, "2 request(s), 2 charged", &[&format!("b{at:04}")]);
        same(&reader, 7);
    }
    // Several pushes at once cost what one does, and a checkpoint between them one more.
    for at in 13..17 {
        push(&host, &earlier, &history, at, &[]);
    }
    look(
        &reader,
        "17 base run(s) held; 2 request(s), 2 charged",
        &["b0016"],
    );
    same(&reader, 12);
}

/// A base branch force-pushed over, a checkpoint due every four commits.
struct Rewritten {
    host: Host,
    history: Generated,
    /// The commits on the branch now, oldest first.
    branch: Vec<usize>,
}

impl Rewritten {
    fn new() -> Self {
        Self {
            host: Host::new(),
            history: generated(131, 11),
            branch: Vec::new(),
        }
    }

    fn commits(&self) -> Vec<Commit> {
        let commit = |at: &usize| self.history.commit(*at).clone();
        self.branch.iter().map(commit).collect()
    }

    fn list_commits(&self, host: &Host) {
        let newest_first: Vec<Commit> = self.commits().into_iter().rev().collect();
        host.set_commits(&newest_first);
    }

    /// Commit `at` pushed by a job that saves its results alone, as an earlier release's.
    fn save(&mut self, at: usize) {
        self.branch.push(at);
        save_push(&self.host, &self.history, at, &[]);
        self.list_commits(&self.host);
    }

    /// Commit `at` pushed and rolled: the checkpoint written, if any, and what was asked.
    fn push(&mut self, at: usize) -> (Option<HistoryPack>, Vec<String>) {
        self.save(at);
        let from = self.host.requests().len();
        let checkout = Setup::new(&self.host, CacheKind::Host, "");
        let every = ["--json", "--set", "checkpoints.every=4"];
        roll(&checkout, &self.history, at, &[], &every).expect_status(0);
        let asked = asked_since(&self.host, from);
        publish(&self.host, &checkout, &self.history, at);
        let checkpoint = fs::read(checkout.path().join("rolling").join(PACK_FILE)).ok();
        let read = |bytes: Vec<u8>| serde_json::from_slice(&bytes).expect("a checkpoint");
        (checkpoint.map(read), asked)
    }

    /// `checkpoint` holds the current branch's commits and their runs, and no other.
    fn assert_holds_the_branch(&self, checkpoint: &HistoryPack) {
        let held: Vec<Commit> = checkpoint
            .earlier()
            .into_iter()
            .chain(checkpoint.commits())
            .collect();
        assert_eq!(held, self.commits());
        let measured: Vec<String> = checkpoint
            .runs()
            .into_iter()
            .map(|run| run.run.head_sha)
            .collect();
        let shas: Vec<String> = held.into_iter().map(|commit| commit.sha).collect();
        assert_eq!(measured, shas);
    }

    /// A first load costs the rolling listing and the downloads of `entries`, and
    /// answers as a host holding only the current branch's saved runs does.
    fn assert_read(&self, entries: &[&str]) {
        // The same repository had it never seen the abandoned pushes.
        let current = Host::new();
        for at in &self.branch {
            save_push(&current, &self.history, *at, &[]);
        }
        self.list_commits(&current);
        let landed = &self.history.commit(self.branch[self.branch.len() - 2]).sha;
        let runs = format!("{} base run(s) held", self.branch.len());
        let read = |host: &Host, said: &str| {
            let reader = Setup::new(host, CacheKind::Host, "");
            let refreshed = refresh(&reader, &["--unit", REPOSITORY]);
            refreshed.expect_status(0);
            assert!(refreshed.stdout.contains(said), "{}", refreshed.stdout);
            documents(&reader, "build-seconds", landed)
        };
        let from = self.host.requests().len();
        let requests = entries.len() + 1;
        let cost = format!("{runs}; {requests} request(s), {requests} charged");
        let rolled = read(&self.host, &cost);
        let expected: Vec<String> = std::iter::once(format!("entries {ROLLING_ARTIFACT}"))
            .chain(entries.iter().map(|key| format!("entry {key}")))
            .collect();
        assert_eq!(asked_since(&self.host, from)[..requests], expected);
        for marker in ["past_fold_limit", "listing_incomplete"] {
            assert_eq!(rolled[0]["units"][0].get(marker), None, "{marker}");
        }
        assert_eq!(rolled, read(&current, &runs));
    }
}

#[test]
fn a_checkpoint_after_a_force_push_holds_only_the_current_branch() {
    let mut rewritten = Rewritten::new();
    let checkpoints: Vec<usize> = (0..9)
        .filter(|at| rewritten.push(*at).0.is_some())
        .collect();
    assert_eq!(checkpoints, [3, 7]);

    // Reset to the seventh push's commit, abandoning the second checkpoint's.
    rewritten.branch.truncate(7);
    let (checkpoint, _) = rewritten.push(9);
    let checkpoint = checkpoint.expect("the fourth commit after the kept checkpoint");
    rewritten.assert_holds_the_branch(&checkpoint);
    assert!(rewritten.push(10).0.is_none());
    rewritten.assert_read(&["b0010", "b0009"]);
}

#[test]
fn a_force_push_that_abandoned_every_checkpoint_starts_from_the_saved_results() {
    let mut rewritten = Rewritten::new();
    let checkpoints: Vec<usize> = (0..5)
        .filter(|at| rewritten.push(*at).0.is_some())
        .collect();
    assert_eq!(checkpoints, [3]);

    rewritten.branch.truncate(2);
    // Three commits are too few for a checkpoint; the fourth's holds the branch from its start.
    assert!(rewritten.push(5).0.is_none());
    let (checkpoint, _) = rewritten.push(6);
    rewritten.assert_holds_the_branch(&checkpoint.expect("the branch's fourth commit"));
    rewritten.assert_read(&["b0006"]);
}

#[test]
fn a_kept_checkpoint_past_the_newest_page_is_built_on_after_a_force_push() {
    let mut rewritten = Rewritten::new();
    for at in 0..9 {
        rewritten.push(at);
    }
    // A page of other branches' entries, all newer than the base branch's.
    for other in 0..100 {
        rewritten.host.save(
            ROLLING_ARTIFACT,
            &format!("other-{other}"),
            "feature/other",
            &format!("{other:040}"),
            saved_at(&rewritten.history, 8),
            &[],
        );
    }
    rewritten.branch.truncate(7);
    let (checkpoint, asked) = rewritten.push(9);
    assert!(asked.contains(&"entry b0003".to_owned()), "{asked:?}");
    rewritten.assert_holds_the_branch(&checkpoint.expect("a history read whole is saved as one"));
    rewritten.assert_read(&["b0009"]);
}

#[test]
fn a_compact_history_a_force_push_abandoned_is_never_built_on() {
    for kept in [Some(3), None] {
        let mut rewritten = Rewritten::new();
        for at in 0..9 {
            rewritten.save(at);
        }
        // An earlier release's, the newest of a commit the force push abandons.
        for at in kept.into_iter().chain([7]) {
            save_history(&rewritten.host, &rewritten.history, at);
        }
        rewritten.branch.truncate(7);
        let (checkpoint, asked) = rewritten.push(9);
        let checkpoint = checkpoint.expect("a history read whole is saved as one");
        rewritten.assert_holds_the_branch(&checkpoint);
        // What the kept one covers is read from it, and from the results where none is kept.
        let from = |key: &str| asked.contains(&format!("entry {key}"));
        assert_eq!(from("h0003"), kept.is_some(), "{asked:?}");
        assert_eq!(from("r0000"), kept.is_none(), "{asked:?}");
        rewritten.assert_read(&["b0009"]);
        assert!(rewritten.push(10).0.is_none());
        rewritten.assert_read(&["b0010", "b0009"]);
    }
}

#[test]
fn history_roll_says_what_it_wrote_and_writes_nothing_where_it_cannot() {
    let (host, earlier) = (Host::new(), Host::new());
    let history = generated(127, 9);
    for at in 0..EVERY - 1 {
        push(&host, &earlier, &history, at, &[]);
    }
    let at = EVERY - 1;
    branch_through(&host, &history, at);
    let checkout = Setup::new(&host, CacheKind::Host, "");
    let from = host.requests().len();
    let rolled = roll(&checkout, &history, at, &[], &[]);
    rolled.expect_status(0);
    let sha = &history.commit(at).sha[..12];
    assert_eq!(
        rolled.stdout,
        format!("{REPOSITORY}: a new checkpoint at {sha}\n")
    );
    assert_eq!(written(&checkout), [PACK_FILE, RUN_FILE, UPDATE_FILE]);
    // The commits are the checkout's own.
    let requests = requests_since(&host, from);
    assert_eq!(requests[0]["op"], "commits");
    let directory = requests[0]["directory"].as_str().expect("a directory");
    assert_eq!(
        fs::canonicalize(directory).expect("it is there"),
        fs::canonicalize(checkout.path()).expect("it is there")
    );
    publish(&host, &checkout, &history, at);

    // The same directory again: the checkpoint of the push before is not left in it.
    branch_through(&host, &history, at + 2);
    let rolled = roll(&checkout, &history, at + 2, &[], &[]);
    rolled.expect_status(0);
    let sha = &history.commit(at + 2).sha[..12];
    assert_eq!(
        rolled.stdout,
        format!(
            "{REPOSITORY}: 2 base commit(s) since the newest checkpoint, through {sha}, 1 with saved results\n"
        )
    );
    assert_eq!(written(&checkout), [RUN_FILE, UPDATE_FILE]);

    // A host that fails: exit 3, naming what failed and what follows from it.
    let failing = Setup::new(&host, CacheKind::Host, "");
    host.fail("entries");
    let failed = roll(&failing, &history, at + 2, &[], &["--json"]);
    failed.expect_status(3);
    assert!(failed.stdout.is_empty(), "{}", failed.stdout);
    for said in [
        "the host refused entries",
        "the next base push takes this one in",
    ] {
        assert!(failed.stderr.contains(said), "{}", failed.stderr);
    }
    assert_eq!(written(&failing), Vec::<String>::new());

    // A run that is none, or a file that is missing, is refused before anything is asked.
    let from = host.requests().len();
    fs::write(failing.path().join("not-a-run.json"), "{}").expect("written");
    // It reads as a run, of a version this release does not know.
    let mut unknown = json!(history.run_at(at).expect("a measured commit"));
    unknown["schema_version"] = json!(99);
    fs::write(failing.path().join("unknown.json"), unknown.to_string()).expect("written");
    for (file, reason) in [
        ("not-a-run.json", "it is not a saved run"),
        (
            "unknown.json",
            "it is not a valid run: unsupported schema_version",
        ),
        ("missing.json", "missing.json"),
    ] {
        let refused = roll(&failing, &history, at, &[], &["--filled", file]);
        refused.expect_status(2);
        assert!(
            refused.stderr.contains("cannot read the saved run"),
            "{}",
            refused.stderr
        );
        assert!(refused.stderr.contains(reason), "{}", refused.stderr);
    }
    // A push of a commit its checkout does not hold rolls nothing forward.
    branch_through(&host, &history, at - 1);
    let elsewhere = roll(&failing, &history, at, &[], &[]);
    elsewhere.expect_status(3);
    assert!(
        elsewhere.stderr.contains("commits do not list"),
        "{}",
        elsewhere.stderr
    );
    assert_eq!(requests_since(&host, from).len(), 1, "the commits alone");
    assert_eq!(written(&failing), Vec::<String>::new());

    // An interval above the fold limit is refused, as in every other verb.
    let refused = roll(
        &failing,
        &history,
        at,
        &[],
        &["--set", "checkpoints.fold_limit=5"],
    );
    refused.expect_status(2);
    assert!(
        refused.stderr.contains("5 is below checkpoints.every, 6"),
        "{}",
        refused.stderr
    );
    assert_eq!(json!(written(&failing)), json!([]));
}

#[test]
fn history_roll_refuses_a_checkout_too_shallow_and_a_directory_it_cannot_make() {
    let (host, earlier) = (Host::new(), Host::new());
    let history = generated(127, EVERY + 2);
    for at in 0..=EVERY {
        push(&host, &earlier, &history, at, &[]);
    }
    let at = EVERY + 1;
    branch_through(&host, &history, at);
    let update = |shallow: Option<usize>| {
        if let Some(count) = shallow {
            host.shallow(count);
        }
        let checkout = Setup::new(&host, CacheKind::Host, "");
        let rolled = roll(&checkout, &history, at, &[], &[]);
        let update = fs::read(checkout.path().join("rolling").join(UPDATE_FILE));
        (rolled, update.ok())
    };
    let (rolled, whole) = update(None);
    rolled.expect_status(0);
    assert!(whole.is_some());
    // A checkpoint is due, and the one before it cannot be downloaded: the push is saved without
    // one, which is said beside the JSON and not in it.
    host.fail_entry("b0005");
    let checkout = Setup::new(&host, CacheKind::Host, "");
    let put_off = roll(
        &checkout,
        &history,
        at,
        &[],
        &["--json", "--set", "checkpoints.every=2"],
    );
    put_off.expect_status(0);
    assert!(
        put_off.stderr.contains(
            "onebudgetspec: No checkpoint was written, though 2 base commits follow the last one"
        ),
        "{}",
        put_off.stderr
    );
    assert_eq!(put_off.json()["rolled"]["checkpoint"]["entry"], "b0005");
    assert_eq!(written(&checkout), [RUN_FILE, UPDATE_FILE]);
    // The checkpoint's commit is the third newest: with it, what a whole checkout writes.
    let (rolled, saved) = update(Some(3));
    rolled.expect_status(0);
    assert_eq!(saved, whole);
    let (refused, saved) = update(Some(2));
    refused.expect_status(3);
    assert!(
        refused
            .stderr
            .contains("lists only the newest 2 commits of main"),
        "{}",
        refused.stderr
    );
    assert_eq!(saved, None);

    // A file is where the directory would be: it is named, and left as it is.
    host.shallow(3);
    let checkout = Setup::new(&host, CacheKind::Host, "");
    let out = checkout.path().join("rolling");
    fs::write(&out, "mine").expect("written");
    let refused = roll(&checkout, &history, at, &[], &[]);
    refused.expect_status(3);
    assert!(
        refused.stderr.contains("cannot write rolling"),
        "{}",
        refused.stderr
    );
    assert_eq!(fs::read(&out).expect("still a file"), b"mine");

    // An earlier push's checkpoint that cannot be removed, a directory being there: it is
    // named, and nothing of this push is written beside it.
    fs::remove_file(&out).expect("removed");
    fs::create_dir_all(out.join(PACK_FILE)).expect("a directory");
    let refused = roll(&checkout, &history, at, &[], &[]);
    refused.expect_status(3);
    assert!(refused.stderr.contains(PACK_FILE), "{}", refused.stderr);
    assert_eq!(written(&checkout), [PACK_FILE]);
}

// Unix only: a directory's mode is what keeps a file from being made in it.
#[cfg(unix)]
#[test]
fn history_roll_into_a_directory_it_cannot_write_to_exits_3() {
    use std::os::unix::fs::PermissionsExt;

    let (host, earlier) = (Host::new(), Host::new());
    let history = generated(127, 2);
    push(&host, &earlier, &history, 0, &[]);
    branch_through(&host, &history, 1);
    let checkout = Setup::new(&host, CacheKind::Host, "");
    let out = checkout.path().join("rolling");
    fs::create_dir(&out).expect("a directory");
    fs::set_permissions(&out, fs::Permissions::from_mode(0o555)).expect("read-only");
    let refused = roll(&checkout, &history, 1, &[], &["--json"]);
    fs::set_permissions(&out, fs::Permissions::from_mode(0o755)).expect("writable");
    refused.expect_status(3);
    assert!(refused.stdout.is_empty(), "{}", refused.stdout);
    assert!(
        refused.stderr.contains("cannot write") && refused.stderr.contains(RUN_FILE),
        "{}",
        refused.stderr
    );
    assert_eq!(written(&checkout), Vec::<String>::new());
    // Writable again, the same push is saved.
    roll(&checkout, &history, 1, &[], &[]).expect_status(0);
    assert_eq!(written(&checkout), [RUN_FILE, UPDATE_FILE]);
}
