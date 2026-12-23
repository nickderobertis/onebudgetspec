//! Layered settings: for each `analysis` key, a value stated at one layer alone is the one
//! in force, and with every layer stating one the flag wins, then the environment, the
//! project file (found from the working directory up), the user file and the default as each
//! is removed. At every step the built binary's `config show` and the library's
//! `config::resolve` give the same value and name the same layer. A named file replaces both
//! files, from `--config` and from `ONEBUDGETSPEC_CONFIG`, the flag winning when both name
//! one; an unknown key, a wrong type and a value out of range are refused at every layer with
//! 2, naming the key and the layer, by `config show` and by a verb that would run something,
//! which then runs nothing; so is a settings file that cannot be read, naming it and its
//! layer, and a configuration variable that is not UTF-8, naming it. A real check and a real
//! record through the library, made into a saved run with the configuration's
//! `saved_analysis`, save and reload what the project file, or the file `--config` names,
//! states of `analysis`, never what a flag, a variable or the user file sets, and no
//! `analysis` member when that file states none. Read together from a directory whose
//! project file says otherwise, two repositories are each judged by the `analysis` their own
//! saved results state, a flag covering both and a result stating none falling to the user
//! file, then the default.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use onebudgetspec_core::comparison::BudgetRun;
use onebudgetspec_core::config::{self, Sources};
use onebudgetspec_core::measured::{Figure, MeasuredRun};
use onebudgetspec_core::{CommandOutput, load};
use serde_json::{Value, json};

use crate::common::{Fixture, Run, binary, file, output, reported, validate};

/// Each key, and the value each layer states for it, highest layer first, then its default.
const KEYS: [(&str, [&str; 4], f64); 5] = [
    ("min_noise_ratio", ["6", "5.5", "4.5", "3.5"], 3.0),
    ("confidence", ["0.9", "0.95", "0.98", "0.99"], 0.997),
    ("min_measurements", ["9", "8", "7", "6"], 5.0),
    ("min_measurements_after", ["8", "7", "6", "4"], 3.0),
    ("noise_floor_percent", ["5", "4", "3", "2"], 1.0),
];
const LAYERS: [&str; 4] = ["flag", "environment", "project", "user"];

/// A working directory below a project file, and a user configuration directory.
/// `relative`, split on `/`, joined under the fixture one segment at a time: on Windows a
/// single `join` would keep the `/` and name the file differently from the binary.
fn in_fixture(fixture: &Fixture, relative: &str) -> PathBuf {
    relative
        .split('/')
        .fold(fixture.path().to_path_buf(), |path, segment| {
            path.join(segment)
        })
}

struct Layers {
    fixture: Fixture,
    working: PathBuf,
    user_dir: PathBuf,
}

impl Layers {
    fn new() -> Self {
        let fixture = Fixture::new();
        // Joined a segment at a time, so each path carries the platform's separator, as
        // the paths the binary builds and names from them do.
        let working = in_fixture(&fixture, "repository/services/api");
        std::fs::create_dir_all(&working).unwrap();
        let user_dir = in_fixture(&fixture, "home/.config");
        std::fs::create_dir_all(&user_dir).unwrap();
        Self {
            fixture,
            working,
            user_dir,
        }
    }

    /// Write the project file at the repository's root, above the working directory.
    fn project(&self, text: &str) -> PathBuf {
        self.fixture.write("repository/onebudgetspec.yaml", text)
    }

    fn user(&self, text: &str) -> PathBuf {
        self.fixture
            .write("home/.config/onebudgetspec/config.yaml", text)
    }

    /// The environment every run here gets: only the user directory and `extra`.
    fn environment(&self, extra: &[(String, String)]) -> Vec<(String, String)> {
        let home = self.fixture.path().join("home");
        let mut environment = vec![
            (
                "XDG_CONFIG_HOME".to_owned(),
                self.user_dir.to_string_lossy().into_owned(),
            ),
            ("HOME".to_owned(), home.to_string_lossy().into_owned()),
        ];
        environment.extend_from_slice(extra);
        environment
    }

    /// Run the binary from the working directory with `args` and only that environment.
    fn run(&self, args: &[String], extra: &[(String, String)]) -> Run {
        let mut command = Command::new(binary());
        command.args(args).current_dir(&self.working).env_clear();
        for (name, value) in self.environment(extra) {
            command.env(name, value);
        }
        // Windows needs its system root to start a process at all, and a coverage run
        // collects the binary's profile where this variable names.
        for kept in ["SYSTEMROOT", "LLVM_PROFILE_FILE"] {
            if let Some(value) = std::env::var_os(kept) {
                command.env(kept, value);
            }
        }
        Run::from(output(&mut command))
    }

    /// `config show --json` from the binary and `config::resolve` from the library over the
    /// same flags, file and environment, asserted to agree; the binary's `analysis`.
    fn show(
        &self,
        sets: &[String],
        config_file: Option<&Path>,
        extra: &[(String, String)],
    ) -> Value {
        let mut args: Vec<String> = vec!["config".into(), "show".into(), "--json".into()];
        args.extend(sets.iter().map(|set| format!("--set={set}")));
        if let Some(file) = config_file {
            args.push(format!("--config={}", file.display()));
        }
        let run = self.run(&args, extra);
        run.expect_status(0);
        let shown = run.json();
        validate("config-show", &shown);
        let mut sources = Sources::new(&self.working);
        sources.sets = sets.to_vec();
        sources.config_file = config_file.map(Path::to_path_buf);
        sources.environment = self.environment(extra);
        let resolved = config::resolve(&sources).expect("the library resolves what the binary did");
        assert_eq!(
            serde_json::to_value(&resolved).unwrap(),
            shown,
            "the library and the binary disagree"
        );
        shown["analysis"].clone()
    }

    /// [`Layers::show`]'s `checkpoints` section, the binary and the library agreeing on it.
    fn checkpoints(
        &self,
        sets: &[String],
        config_file: Option<&Path>,
        extra: &[(String, String)],
    ) -> Value {
        self.show(sets, config_file, extra);
        let mut args: Vec<String> = vec!["config".into(), "show".into(), "--json".into()];
        args.extend(sets.iter().map(|set| format!("--set={set}")));
        if let Some(file) = config_file {
            args.push(format!("--config={}", file.display()));
        }
        self.run(&args, extra).json()["checkpoints"].clone()
    }
}

fn variable(key: &str) -> String {
    format!("ONEBUDGETSPEC_ANALYSIS__{}", key.to_uppercase())
}

/// What each layer states for every key, as flags, variables and the two files' text.
fn stated(layer: usize) -> (Vec<String>, Vec<(String, String)>, String) {
    let mut sets = Vec::new();
    let mut variables = Vec::new();
    let mut text = String::from("analysis:\n");
    for (key, values, _) in KEYS {
        sets.push(format!("analysis.{key}={}", values[0]));
        variables.push((variable(key), values[1].to_owned()));
        let _ = writeln!(text, "  {key}: {}", values[layer]);
    }
    (sets, variables, text)
}

/// Assert every key in `analysis` holds the value `layer` (0..4, or 4 for the default)
/// states, naming that layer.
fn assert_from(analysis: &Value, layer: usize) {
    for (key, values, default) in KEYS {
        let setting = &analysis[key];
        let (expected, name) = match layer {
            0 => (
                values[0].parse::<f64>().unwrap(),
                Some(format!("analysis.{key}")),
            ),
            1 => (values[1].parse().unwrap(), Some(variable(key))),
            2 => (
                values[2].parse().unwrap(),
                Some("onebudgetspec.yaml".to_owned()),
            ),
            3 => (values[3].parse().unwrap(), Some("config.yaml".to_owned())),
            _ => (default, None),
        };
        assert_eq!(
            setting["value"].as_f64(),
            Some(expected),
            "{key}: {setting}"
        );
        let layer_name = LAYERS.get(layer).copied().unwrap_or("default");
        assert_eq!(setting["layer"], layer_name, "{key}: {setting}");
        assert_eq!(
            setting["name"].as_str(),
            name.as_deref(),
            "{key}: {setting}"
        );
    }
}

#[test]
fn each_layer_alone_is_the_one_in_force_for_every_key() {
    for layer in 0..4 {
        let layers = Layers::new();
        let (sets, variables, _) = stated(layer);
        let analysis = match layer {
            0 => layers.show(&sets, None, &[]),
            1 => layers.show(&[], None, &variables),
            2 => {
                layers.project(&stated(2).2);
                layers.show(&[], None, &[])
            }
            _ => {
                layers.user(&stated(3).2);
                layers.show(&[], None, &[])
            }
        };
        assert_from(&analysis, layer);
    }
    assert_from(&Layers::new().show(&[], None, &[]), 4);
}

#[test]
fn with_every_layer_set_each_wins_in_order_as_the_ones_above_it_are_removed() {
    let layers = Layers::new();
    let (sets, variables, _) = stated(0);
    let project = layers.project(&stated(2).2);
    let user = layers.user(&stated(3).2);
    assert_from(&layers.show(&sets, None, &variables), 0);
    assert_from(&layers.show(&[], None, &variables), 1);
    assert_from(&layers.show(&[], None, &[]), 2);
    std::fs::remove_file(project).unwrap();
    assert_from(&layers.show(&[], None, &[]), 3);
    std::fs::remove_file(user).unwrap();
    assert_from(&layers.show(&[], None, &[]), 4);
}

#[test]
fn an_empty_variable_is_unset_and_a_later_flag_wins_over_an_earlier_one() {
    let layers = Layers::new();
    layers.project("analysis:\n  confidence: 0.98\n");
    let analysis = layers.show(
        &[
            "analysis.min_measurements=4".into(),
            "analysis.min_measurements=11".into(),
        ],
        None,
        &[(variable("confidence"), String::new())],
    );
    assert_eq!(analysis["confidence"]["layer"], "project");
    assert_eq!(analysis["min_measurements"]["value"], 11);
    // A mapping merges key by key: one flag sets two keys and leaves the rest.
    let analysis = layers.show(
        &["analysis={min_noise_ratio: 4, min_measurements_after: 2}".into()],
        None,
        &[],
    );
    assert_eq!(analysis["min_noise_ratio"]["value"], 4.0);
    assert_eq!(analysis["min_measurements_after"]["layer"], "flag");
    assert_eq!(analysis["confidence"]["layer"], "project");
}

#[test]
fn a_named_file_replaces_both_files_from_its_flag_and_from_its_variable() {
    let layers = Layers::new();
    layers.project(&stated(2).2);
    layers.user(&stated(3).2);
    let named = layers
        .fixture
        .write("elsewhere/settings.yaml", "analysis:\n  confidence: 0.9\n");
    let check = |analysis: &Value| {
        assert_eq!(analysis["confidence"]["value"], 0.9);
        assert_eq!(analysis["confidence"]["layer"], "project");
        assert_eq!(analysis["confidence"]["name"], "settings.yaml");
        // Neither discovered file is read, so every other key is its default.
        assert_eq!(analysis["min_noise_ratio"]["layer"], "default");
        assert_eq!(analysis["min_measurements"]["layer"], "default");
    };
    check(&layers.show(&[], Some(&named), &[]));
    check(&layers.show(
        &[],
        None,
        &[(
            "ONEBUDGETSPEC_CONFIG".into(),
            named.to_string_lossy().into_owned(),
        )],
    ));
    // Given both, the flag's file is read and the variable's is not, not even merged in.
    let other = layers.fixture.write(
        "elsewhere/other.yaml",
        "analysis:\n  confidence: 0.8\n  min_noise_ratio: 7\n",
    );
    check(&layers.show(
        &[],
        Some(&named),
        &[(
            "ONEBUDGETSPEC_CONFIG".into(),
            other.to_string_lossy().into_owned(),
        )],
    ));
    let missing = layers.run(
        &[
            "config".into(),
            "show".into(),
            "--config=no-such.yaml".into(),
        ],
        &[],
    );
    missing.expect_status(2);
    assert!(
        missing.stderr.contains("no-such.yaml"),
        "{}",
        missing.stderr
    );
}

/// Refuse `problem` at `layer`: exit 2, the key and the layer named, nothing on stdout.
fn assert_refused(layer: &str, key: &str, problem: &str, words: &[&str]) {
    let layers = Layers::new();
    let mut args: Vec<String> = vec!["config".into(), "show".into()];
    let mut extra = Vec::new();
    let path = format!("analysis.{key}");
    match layer {
        "flag" => args.push(format!("--set={path}={problem}")),
        "environment" => extra.push((variable(key), problem.to_owned())),
        "project" => drop(layers.project(&format!("analysis:\n  {key}: {problem}\n"))),
        _ => drop(layers.user(&format!("analysis:\n  {key}: {problem}\n"))),
    }
    let run = layers.run(&args, &extra);
    run.expect_status(2);
    assert!(run.stdout.is_empty(), "{}", run.stdout);
    assert!(run.stderr.contains(&path), "{layer} {key}: {}", run.stderr);
    let named = match layer {
        "flag" => "the flag --set".to_owned(),
        "environment" => format!("the environment variable {}", variable(key)),
        "project" => "the project file".to_owned(),
        _ => "the user file".to_owned(),
    };
    assert!(run.stderr.contains(&named), "{layer} {key}: {}", run.stderr);
    for word in words {
        assert!(run.stderr.contains(word), "{layer} {key}: {}", run.stderr);
    }
}

#[test]
fn an_unknown_key_a_wrong_type_and_a_value_out_of_range_are_refused_naming_key_and_layer() {
    for layer in LAYERS {
        assert_refused(layer, "min_noise_ratios", "4", &["is not a setting"]);
        assert_refused(layer, "confidence", "high", &["rather than a number"]);
        assert_refused(layer, "min_measurements", "2.5", &["whole number"]);
        assert_refused(layer, "confidence", "1.5", &["not between 0 and 1"]);
        assert_refused(layer, "min_measurements_after", "1", &["under 2"]);
        assert_refused(layer, "noise_floor_percent", "0", &["not above 0"]);
        assert_refused(layer, "min_noise_ratio", "-1", &["not above 0"]);
    }
}

#[test]
fn a_refused_setting_stops_a_check_before_anything_runs() {
    let layers = Layers::new();
    let log = layers.fixture.path().join("ran.log");
    let marker = layers.fixture.script(
        "repository/services/api/marks.js",
        &format!(
            "require(\"fs\").writeFileSync({}, \"ran\");\nrequire(\"fs\").writeFileSync(process.env.ONEBUDGETSPEC_RESULT, \"{{\\\"value\\\": 1}}\");",
            serde_json::to_string(&log.to_string_lossy()).unwrap()
        ),
    );
    let mut budget = reported("marks", 1.0, "max", 5.0);
    budget["command"] = json!(["node", marker.file_name().unwrap().to_str().unwrap()]);
    layers
        .fixture
        .budgets("repository/services/api/budgets.yaml", &file(&[budget]));
    let mut extra = vec![(variable("confidence"), "2".to_owned())];
    if let Some(path) = std::env::var_os("PATH") {
        extra.push(("PATH".to_owned(), path.to_string_lossy().into_owned()));
    }
    let run = layers.run(&["check".into()], &extra);
    run.expect_status(2);
    assert!(run.stderr.contains("analysis.confidence"), "{}", run.stderr);
    assert!(
        !log.exists(),
        "a budget's command ran under a refused setting"
    );
    // The same check under valid settings does run it, so the marker is a real one.
    extra.remove(0);
    layers.run(&["check".into()], &extra).expect_status(0);
    assert!(log.exists());
}

#[test]
fn config_show_text_names_each_key_its_value_and_where_it_came_from() {
    let layers = Layers::new();
    layers.user("analysis:\n  min_measurements: 6\n");
    let run = layers.run(
        &[
            "config".into(),
            "show".into(),
            "--set=analysis.confidence=0.95".into(),
        ],
        &[(variable("noise_floor_percent"), "2".into())],
    );
    run.expect_status(0);
    assert_eq!(
        run.stdout,
        "analysis.min_noise_ratio = 3 (default)\n\
         analysis.confidence = 0.95 (flag: analysis.confidence)\n\
         analysis.min_measurements = 6 (user: config.yaml)\n\
         analysis.min_measurements_after = 3 (default)\n\
         analysis.noise_floor_percent = 2 (environment: ONEBUDGETSPEC_ANALYSIS__NOISE_FLOOR_PERCENT)\n\
         checkpoints.every = 10 (default)\n\
         checkpoints.fold_limit = 20 (default)\n\
         repositories = [] (default)\n\
         provider = [\"onebudgetspec-provider\"] (default)\n\
         cache = {\"from\":\"host\"} (default)\n"
    );
}

#[test]
fn config_show_names_where_history_comes_from_its_value_and_its_layer() {
    let layers = Layers::new();
    layers.project(
        "repositories:\n  - repository: example.test/owner/widgets\n  - repository: example.test/owner/quiet\n    base_ref: trunk\n    measurements: {from: folder, path: results}\n",
    );
    layers.user("cache: {command: [user-cache]}\n");
    let sets = vec!["provider=[my-provider, --verbose]".to_owned()];
    let extra = [(
        "ONEBUDGETSPEC_CACHE".to_owned(),
        "{command: [shared-cache, --flag]}".to_owned(),
    )];
    // The JSON, which the library resolves alike, holds each with its layer and source.
    layers.show(&sets, None, &extra);
    let mut args: Vec<String> = vec!["config".into(), "show".into(), "--json".into()];
    args.extend(sets.iter().map(|set| format!("--set={set}")));
    let shown = layers.run(&args, &extra).json();
    assert_eq!(
        shown["repositories"],
        json!({
            "value": [
                {"repository": "example.test/owner/widgets", "base_ref": "main",
                 "measurements": {"from": "ci", "history": "budget-history", "artifact": "budget-results"}},
                {"repository": "example.test/owner/quiet", "base_ref": "trunk",
                 "measurements": {"from": "folder", "path": "results"}},
            ],
            "layer": "project",
            "name": "onebudgetspec.yaml",
        })
    );
    assert_eq!(
        shown["provider"],
        json!({"value": ["my-provider", "--verbose"], "layer": "flag", "name": "provider"})
    );
    assert_eq!(
        shown["cache"],
        json!({"value": {"command": ["shared-cache", "--flag"]}, "layer": "environment", "name": "ONEBUDGETSPEC_CACHE"})
    );

    // The text says the same, one line apiece; with the variable gone, the user file's
    // cache is the one in force.
    let mut args: Vec<String> = vec!["config".into(), "show".into()];
    args.extend(sets.iter().map(|set| format!("--set={set}")));
    let run = layers.run(&args, &[]);
    run.expect_status(0);
    let lines: Vec<&str> = run.stdout.lines().skip(7).collect();
    assert_eq!(
        lines,
        [
            "repositories = [{\"base_ref\":\"main\",\"measurements\":{\"artifact\":\"budget-results\",\"from\":\"ci\",\"history\":\"budget-history\"},\"repository\":\"example.test/owner/widgets\"},{\"base_ref\":\"trunk\",\"measurements\":{\"from\":\"folder\",\"path\":\"results\"},\"repository\":\"example.test/owner/quiet\"}] (project: onebudgetspec.yaml)",
            "provider = [\"my-provider\",\"--verbose\"] (flag: provider)",
            "cache = {\"command\":[\"user-cache\"]} (user: config.yaml)",
        ]
    );
}

#[test]
fn a_settings_file_that_cannot_be_read_is_refused_naming_it_and_its_layer() {
    for (layer, relative) in [
        ("project", "repository/onebudgetspec.yaml"),
        ("user", "home/.config/onebudgetspec/config.yaml"),
    ] {
        let layers = Layers::new();
        // Bytes that are not UTF-8: the file is found, then cannot be read as text.
        layers.fixture.write(relative, "");
        let path = in_fixture(&layers.fixture, relative);
        std::fs::write(&path, b"analysis:\n  confidence: \xff\xfe\n").unwrap();
        for args in [&["config", "show"][..], &["check"][..]] {
            let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
            let run = layers.run(&args, &[]);
            run.expect_status(2);
            assert!(run.stdout.is_empty(), "{layer} {args:?}: {}", run.stdout);
            assert!(
                run.stderr.contains(&format!("the {layer} file"))
                    && run.stderr.contains(&path.display().to_string())
                    && run.stderr.contains("cannot be read"),
                "{layer} {args:?}: {}",
                run.stderr
            );
        }
    }
}

// Unix only: a variable's value there is any bytes, so one can hold text that is not UTF-8;
// Windows stores variables as UTF-16.
#[cfg(unix)]
#[test]
fn a_variable_that_is_not_utf_8_is_refused_naming_it() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let layers = Layers::new();
    for name in [variable("confidence"), "ONEBUDGETSPEC_CONFIG".to_owned()] {
        let mut command = Command::new(binary());
        command
            .args(["config", "show"])
            .current_dir(&layers.working)
            .env_clear()
            .env(&name, OsStr::from_bytes(b"0.9\xff"));
        for (kept, value) in layers.environment(&[]) {
            command.env(kept, value);
        }
        if let Some(value) = std::env::var_os("LLVM_PROFILE_FILE") {
            command.env("LLVM_PROFILE_FILE", value);
        }
        let run = Run::from(output(&mut command));
        run.expect_status(2);
        assert!(run.stdout.is_empty(), "{name}: {}", run.stdout);
        assert!(
            run.stderr
                .contains(&format!("the environment variable {name}"))
                && run.stderr.contains("not UTF-8"),
            "{name}: {}",
            run.stderr
        );
    }
    // A variable that is not configuration may hold any bytes.
    let mut command = Command::new(binary());
    command
        .args(["config", "show"])
        .current_dir(&layers.working)
        .env_clear()
        .env("ONEBUDGETSPEC_RESULT", OsStr::from_bytes(b"\xff"));
    for (kept, value) in layers.environment(&[]) {
        command.env(kept, value);
    }
    Run::from(output(&mut command)).expect_status(0);
}

/// A saved run as the action composes one: a real check, or a real record of `figure`, of
/// the working directory's budgets file through the library, made into a run by
/// `MeasuredRun::from_parts` with the configuration's `saved_analysis`, written to
/// `budget-run.json` and read back. The settings in force, the written document and the
/// reloaded run.
fn saved_run(
    layers: &Layers,
    resolve: &Sources,
    figure: Option<f64>,
) -> (config::Configuration, Value, MeasuredRun) {
    let configuration = config::resolve(resolve).expect("the settings resolve");
    let budgets = load(&[layers.working.join("budgets.yaml")], false).unwrap();
    let all = budgets.all();
    let report = match figure {
        None => all.check_measured(CommandOutput::Streamed).report,
        Some(value) => all.record_measured(&[Figure::new("speed", value)]).unwrap(),
    };
    let identity = BudgetRun {
        schema_version: 1,
        repository: "example/widgets".into(),
        head_sha: "cccc".into(),
        base_ref: "main".into(),
        run_id: "run-7".into(),
        run_url: "https://ci.example.test/run-7".into(),
        attempt: 1,
        completed_at: "2026-03-04T05:10:00Z".into(),
        catalog: Vec::new(),
        results: report.report.clone(),
        unavailable: Vec::new(),
        enforcement_exclude_labels: Vec::new(),
        result_notes: Vec::new(),
    };
    let mut run = MeasuredRun::from_parts(identity, report, all.list_measured());
    run.analysis = configuration.saved_analysis();
    let path = layers.fixture.write(
        "out/budget-run.json",
        &serde_json::to_string_pretty(&run).unwrap(),
    );
    let written: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    validate("budget-run", &written);
    let loaded: MeasuredRun = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(loaded, run, "the saved run reloads as it was written");
    (configuration, written, loaded)
}

/// A budgets file in the working directory whose one budget reports `4` against a limit of 5.
fn speed_budget(layers: &Layers) {
    layers.fixture.budgets(
        "repository/services/api/budgets.yaml",
        &file(&[reported("speed", 4.0, "max", 5.0)]),
    );
}

#[test]
fn a_check_and_a_record_save_the_project_files_analysis_and_never_a_flag_variable_or_user_file() {
    let layers = Layers::new();
    speed_budget(&layers);
    layers.project("analysis:\n  min_noise_ratio: 4.5\n  min_measurements: 7\n");
    layers.user("analysis:\n  confidence: 0.99\n");
    let sets = vec![
        "analysis.min_measurements=9".to_owned(),
        "analysis.min_measurements_after=6".to_owned(),
    ];
    let variables = vec![(variable("noise_floor_percent"), "4".to_owned())];
    // The binary agrees with the library on what is in force, and where each came from.
    let shown = layers.show(&sets, None, &variables);
    let mut sources = Sources::new(&layers.working);
    sources.sets.clone_from(&sets);
    sources.environment = layers.environment(&variables);
    for (figure, actual, verdict) in [(None, 4.0, "within"), (Some(6.0), 6.0, "over")] {
        let (configuration, written, loaded) = saved_run(&layers, &sources, figure);
        assert_eq!(
            serde_json::to_value(&configuration).unwrap()["analysis"],
            shown
        );
        let analysis = configuration.analysis.values();
        // Each of the other layers changed the settings in force for this run ...
        assert_eq!(analysis.min_measurements, 9);
        assert_eq!(analysis.min_measurements_after, 6);
        assert!((analysis.confidence - 0.99).abs() < f64::EPSILON);
        assert!((analysis.noise_floor_percent - 4.0).abs() < f64::EPSILON);
        assert!((analysis.min_noise_ratio - 4.5).abs() < f64::EPSILON);
        // ... and only what the project file states is saved, the flag's 9 not among it.
        assert_eq!(
            written["analysis"],
            json!({"min_noise_ratio": 4.5, "min_measurements": 7}),
            "{figure:?}"
        );
        let saved = loaded
            .analysis
            .expect("the reloaded run keeps the settings");
        assert_eq!(saved.min_noise_ratio, Some(4.5));
        assert_eq!(saved.min_measurements, Some(7));
        assert_eq!(saved.confidence, None);
        assert_eq!(saved.min_measurements_after, None);
        assert_eq!(saved.noise_floor_percent, None);
        // The run holds this check's or this record's own result.
        let result = &written["results"]["results"][0];
        assert_eq!(result["actual"].as_f64(), Some(actual), "{result}");
        assert_eq!(result["verdict"], verdict, "{result}");
    }
}

#[test]
fn a_file_named_by_config_is_the_one_saved_and_a_project_file_stating_no_analysis_saves_none() {
    let layers = Layers::new();
    speed_budget(&layers);
    layers.project("analysis:\n  min_noise_ratio: 4.5\n");
    layers.user("analysis:\n  confidence: 0.99\n");
    let named = layers.fixture.write(
        "elsewhere/settings.yaml",
        "analysis:\n  confidence: 0.95\n  noise_floor_percent: 2.5\n",
    );
    let mut sources = Sources::new(&layers.working);
    sources.config_file = Some(named.clone());
    sources.environment = layers.environment(&[]);
    layers.show(&[], Some(&named), &[]);
    for figure in [None, Some(3.0)] {
        let (configuration, written, loaded) = saved_run(&layers, &sources, figure);
        assert!((configuration.analysis.values().confidence - 0.95).abs() < f64::EPSILON);
        // The named file replaces both: neither the project's ratio nor the user's
        // confidence is in force or saved.
        assert!((configuration.analysis.values().min_noise_ratio - 3.0).abs() < f64::EPSILON);
        assert_eq!(
            written["analysis"],
            json!({"confidence": 0.95, "noise_floor_percent": 2.5}),
            "{figure:?}"
        );
        let saved = loaded
            .analysis
            .expect("the reloaded run keeps the settings");
        assert_eq!(saved.confidence, Some(0.95));
        assert_eq!(saved.noise_floor_percent, Some(2.5));
        assert_eq!(saved.min_noise_ratio, None);
    }

    // A project file that states no `analysis`, under a user file, a variable and a flag
    // that each change what is in force, saves a run with no `analysis` member at all.
    layers.project("analysis: {}\n");
    let mut sources = Sources::new(&layers.working);
    sources.sets = vec!["analysis.min_measurements=9".into()];
    sources.environment = layers.environment(&[(variable("noise_floor_percent"), "4".into())]);
    for figure in [None, Some(3.0)] {
        let (configuration, written, loaded) = saved_run(&layers, &sources, figure);
        let analysis = configuration.analysis.values();
        assert_eq!(analysis.min_measurements, 9);
        assert!((analysis.confidence - 0.99).abs() < f64::EPSILON);
        assert!((analysis.noise_floor_percent - 4.0).abs() < f64::EPSILON);
        assert!(written.get("analysis").is_none(), "{written:#}");
        assert_eq!(loaded.analysis, None);
    }
}

/// Two repositories and one that states no settings, each served from a host of its own,
/// read from a directory whose own project file says something else.
struct Repositories {
    host: onebudgetspec_e2e::history::Host,
    _served: Vec<onebudgetspec_e2e::history::Host>,
    setup: onebudgetspec_e2e::history::Setup,
}

/// The repositories of [`Repositories`]; the `min_noise_ratio` each one's runs state is
/// given to [`Repositories::new`].
const READ: [&str; 3] = [
    "example.test/owner/first",
    "example.test/owner/second",
    "example.test/owner/unstated",
];

impl Repositories {
    /// Each repository's one budget shifts up by 5 noises at commit 30 of 50, its runs
    /// stating `ratios` (the third none); the reading directory's project file states 9.
    fn new(ratios: [f64; 2]) -> Self {
        use onebudgetspec_core::testing::{BudgetScenario, Event, Scenario};
        use onebudgetspec_e2e::history::{CacheKind, Host, Setup, save_history};
        let host = Host::new();
        let mut served = Vec::new();
        let mut listed = String::new();
        for (index, repository) in READ.iter().enumerate() {
            let mut scenario = Scenario::new(101 + index as u64, 50);
            scenario.repository = (*repository).into();
            let mut budget = BudgetScenario::new("between", 100.0, 1.0);
            budget.events.push(Event::Shift { at: 30, by: 5.0 });
            scenario.budgets = vec![budget];
            let mut history = scenario.generate();
            if let Some(ratio) = ratios.get(index) {
                let mut stated = onebudgetspec_core::measured::SavedAnalysis::default();
                stated.min_noise_ratio = Some(*ratio);
                for run in &mut history.runs {
                    run.analysis = Some(stated.clone());
                }
            }
            let own = Host::new();
            own.set_commits(&history.base.commits);
            save_history(&own, &history, 49);
            host.serve(repository, &own);
            served.push(own);
            let _ = writeln!(listed, "  - repository: {repository}");
        }
        let setup = Setup::new(&host, CacheKind::Host, &listed);
        let project = setup.path().join("onebudgetspec.yaml");
        let mut text = std::fs::read_to_string(&project).expect("the settings file");
        text.push_str("analysis:\n  min_noise_ratio: 9\n");
        std::fs::write(&project, text).expect("written");
        std::fs::create_dir_all(setup.path().join("xdg/onebudgetspec")).expect("a directory");
        Self {
            host,
            _served: served,
            setup,
        }
    }

    fn ask(&self, args: &[&str]) -> Value {
        let environment = self.setup.environment();
        let xdg = self.setup.path().join("xdg").to_string_lossy().into_owned();
        let mut command = Command::new(binary());
        command
            .args(args)
            .arg("--json")
            .current_dir(self.setup.path())
            .env("XDG_CONFIG_HOME", &xdg)
            .env("APPDATA", &xdg);
        for (name, value) in environment {
            command.env(name, value);
        }
        let run = Run::from(output(&mut command));
        assert_eq!(run.status, 0, "{args:?}: {}", run.stderr);
        run.json()
    }

    fn user_file(&self, text: Option<&str>) {
        let path = self.setup.path().join("xdg/onebudgetspec/config.yaml");
        match text {
            Some(text) => std::fs::write(path, text).expect("written"),
            None => {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    /// Each repository's row of the one budget, and the analysis it names, by repository.
    fn judged(&self, extra: &[&str]) -> (Value, Vec<(String, Value, Value)>) {
        let mut args = vec![
            "history",
            "list",
            "--since",
            "2026-01-01",
            "--until",
            "2026-02-01",
        ];
        args.extend(extra);
        let list = self.ask(&args);
        validate("history-list", &list);
        let rows = READ
            .iter()
            .map(|repository| {
                let row = list["rows"]
                    .as_array()
                    .expect("rows")
                    .iter()
                    .find(|row| row["unit"] == *repository)
                    .expect("its row")
                    .clone();
                let unit = list["units"]
                    .as_array()
                    .expect("units")
                    .iter()
                    .find(|unit| unit["unit"] == *repository)
                    .expect("its unit");
                ((*repository).to_owned(), row, unit["analysis"].clone())
            })
            .collect();
        (list, rows)
    }
}

/// Two repositories measured under different project files are each judged by their own
/// saved values when read together from a third directory whose project file says
/// something else, asking no provider once the cache is filled, their rows ranked by
/// `noise_ratio`; a flag covers both; a result that saved no values falls to the user file,
/// then the default; `config show --unit` names the layer each document names; and a budget
/// placed between the two values changes state when they are swapped.
#[test]
fn each_repository_is_judged_by_its_own_saved_settings_wherever_it_is_read() {
    let read = Repositories::new([4.0, 20.0]);
    read.judged(&[]);
    let asked = read.host.requests().len();
    let (list, rows) = read.judged(&[]);
    assert_eq!(
        read.host.requests().len(),
        asked,
        "a filled cache asks nothing"
    );
    let layer = |analysis: &Value| {
        (
            analysis["min_noise_ratio"]["value"].clone(),
            analysis["min_noise_ratio"]["layer"].clone(),
        )
    };
    assert_eq!(layer(&rows[0].2), (json!(4.0), json!("project")));
    assert_eq!(layer(&rows[1].2), (json!(20.0), json!("project")));
    assert_eq!(
        layer(&rows[2].2),
        (json!(3.0), json!("default")),
        "nothing saved"
    );
    // A 5-noise shift is worse under 4, and no change under 20.
    assert_eq!(rows[0].1["state"], "worse", "{}", rows[0].1);
    assert_ne!(rows[1].1["state"], "worse", "{}", rows[1].1);
    let ratios: Vec<f64> = list["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .filter_map(|row| row["change"]["noise_ratio"].as_f64())
        .collect();
    let mut ranked = ratios.clone();
    ranked.sort_by(|left, right| right.total_cmp(left));
    assert_eq!(ratios, ranked, "ranked by noise_ratio across repositories");
    for (repository, _, analysis) in &rows {
        let shown = read.ask(&["config", "show", "--unit", repository]);
        validate("config-show", &shown);
        assert_eq!(&shown["analysis"], analysis, "{repository}");
    }

    // A flag covers every repository.
    let (_, flagged) = read.judged(&["--set", "analysis.min_noise_ratio=5.5"]);
    for (repository, _, analysis) in &flagged {
        assert_eq!(layer(analysis), (json!(5.5), json!("flag")), "{repository}");
    }
    // A result that saved no values falls to the user file, then the default; one that saved
    // values keeps them.
    read.user_file(Some("analysis:\n  min_noise_ratio: 4.5\n"));
    let (_, with_user) = read.judged(&[]);
    assert_eq!(layer(&with_user[2].2), (json!(4.5), json!("user")));
    assert_eq!(layer(&with_user[0].2), (json!(4.0), json!("project")));
    let shown = read.ask(&["config", "show", "--unit", READ[2]]);
    assert_eq!(shown["analysis"], with_user[2].2);
    // A file named by `--config` takes the user file's place, and a saved value still wins.
    let project = read.setup.path().join("onebudgetspec.yaml");
    let named = read.setup.path().join("named.yaml");
    let text = std::fs::read_to_string(&project).expect("the settings file");
    std::fs::write(
        &named,
        text.replace("min_noise_ratio: 9", "min_noise_ratio: 6.5"),
    )
    .expect("written");
    let config = format!("--config={}", named.display());
    let (_, from_named) = read.judged(&[config.as_str()]);
    assert_eq!(layer(&from_named[2].2), (json!(6.5), json!("user")));
    assert_eq!(layer(&from_named[0].2), (json!(4.0), json!("project")));
    let shown = read.ask(&["config", "show", "--unit", READ[2], config.as_str()]);
    assert_eq!(shown["analysis"], from_named[2].2);
    read.user_file(None);
    let (_, without) = read.judged(&[]);
    assert_eq!(layer(&without[2].2), (json!(3.0), json!("default")));

    // Swapped, the budget between them changes state.
    let swapped = Repositories::new([20.0, 4.0]);
    let (_, rows) = swapped.judged(&[]);
    assert_ne!(rows[0].1["state"], "worse", "{}", rows[0].1);
    assert_eq!(rows[1].1["state"], "worse", "{}", rows[1].1);
}

/// Each `checkpoints` key, and the value each layer states for it, highest layer first, then
/// its default: every layer keeps `fold_limit` at or above `every`.
const CHECKPOINT_KEYS: [(&str, [u32; 4], u32); 2] = [
    ("every", [5, 4, 3, 2], 10),
    ("fold_limit", [25, 24, 23, 22], 20),
];

fn checkpoint_variable(key: &str) -> String {
    format!("ONEBUDGETSPEC_CHECKPOINTS__{}", key.to_uppercase())
}

/// What `layer` (0..4) states for both `checkpoints` keys, as flags, variables and a file.
fn checkpoints_stated(layer: usize) -> (Vec<String>, Vec<(String, String)>, String) {
    let mut sets = Vec::new();
    let mut variables = Vec::new();
    let mut text = String::from("checkpoints:\n");
    for (key, values, _) in CHECKPOINT_KEYS {
        sets.push(format!("checkpoints.{key}={}", values[0]));
        variables.push((checkpoint_variable(key), values[1].to_string()));
        let _ = writeln!(text, "  {key}: {}", values[layer]);
    }
    (sets, variables, text)
}

/// Assert both `checkpoints` keys hold what `layer` (0..4, or 4 for the default) states,
/// naming it, in the JSON and in the text `config show` prints from the same layers.
fn assert_checkpoints_from(checkpoints: &Value, text: &str, layer: usize) {
    for (key, values, default) in CHECKPOINT_KEYS {
        let setting = &checkpoints[key];
        let (expected, name) = match layer {
            0 => (values[0], Some(format!("checkpoints.{key}"))),
            1 => (values[1], Some(checkpoint_variable(key))),
            2 => (values[2], Some("onebudgetspec.yaml".to_owned())),
            3 => (values[3], Some("config.yaml".to_owned())),
            _ => (default, None),
        };
        let layer_name = LAYERS.get(layer).copied().unwrap_or("default");
        assert_eq!(setting["value"], expected, "{key}: {setting}");
        assert_eq!(setting["layer"], layer_name, "{key}: {setting}");
        assert_eq!(
            setting["name"].as_str(),
            name.as_deref(),
            "{key}: {setting}"
        );
        let line = match &name {
            Some(name) => format!("checkpoints.{key} = {expected} ({layer_name}: {name})"),
            None => format!("checkpoints.{key} = {expected} (default)"),
        };
        assert!(
            text.lines().any(|shown| shown == line),
            "{line} in:\n{text}"
        );
    }
}

impl Layers {
    /// `config show`'s text over `sets` and `extra`.
    fn text(&self, sets: &[String], extra: &[(String, String)]) -> String {
        let mut args: Vec<String> = vec!["config".into(), "show".into()];
        args.extend(sets.iter().map(|set| format!("--set={set}")));
        let run = self.run(&args, extra);
        run.expect_status(0);
        run.stdout
    }
}

#[test]
fn each_checkpoints_key_resolves_from_each_layer_and_in_turn_as_the_ones_above_go() {
    for layer in 0..4 {
        let layers = Layers::new();
        let (sets, variables, text) = checkpoints_stated(layer);
        let (sets, variables) = match layer {
            0 => (sets, Vec::new()),
            1 => (Vec::new(), variables),
            2 => {
                layers.project(&text);
                (Vec::new(), Vec::new())
            }
            _ => {
                layers.user(&text);
                (Vec::new(), Vec::new())
            }
        };
        let shown = layers.checkpoints(&sets, None, &variables);
        assert_checkpoints_from(&shown, &layers.text(&sets, &variables), layer);
    }
    let layers = Layers::new();
    let (sets, variables, _) = checkpoints_stated(0);
    let project = layers.project(&checkpoints_stated(2).2);
    let user = layers.user(&checkpoints_stated(3).2);
    let at = |sets: &[String], variables: &[(String, String)], layer| {
        let shown = layers.checkpoints(sets, None, variables);
        assert_checkpoints_from(&shown, &layers.text(sets, variables), layer);
    };
    at(&sets, &variables, 0);
    at(&[], &variables, 1);
    at(&[], &[], 2);
    std::fs::remove_file(project).unwrap();
    at(&[], &[], 3);
    std::fs::remove_file(user).unwrap();
    at(&[], &[], 4);
}

/// Refuse `problem` for `checkpoints.<key>` at `layer`: exit 2, nothing on stdout, the key,
/// the layer and each of `words` named.
fn assert_checkpoint_refused(layer: &str, key: &str, problem: &str, words: &[&str]) {
    let layers = Layers::new();
    let mut args: Vec<String> = vec!["config".into(), "show".into()];
    let mut extra = Vec::new();
    let path = format!("checkpoints.{key}");
    match layer {
        "flag" => args.push(format!("--set={path}={problem}")),
        "environment" => extra.push((checkpoint_variable(key), problem.to_owned())),
        "project" => drop(layers.project(&format!("checkpoints:\n  {key}: {problem}\n"))),
        _ => drop(layers.user(&format!("checkpoints:\n  {key}: {problem}\n"))),
    }
    let run = layers.run(&args, &extra);
    run.expect_status(2);
    assert!(run.stdout.is_empty(), "{}", run.stdout);
    assert!(run.stderr.contains(&path), "{layer} {key}: {}", run.stderr);
    let named = match layer {
        "flag" => "the flag --set".to_owned(),
        "environment" => format!("the environment variable {}", checkpoint_variable(key)),
        "project" => "the project file".to_owned(),
        _ => "the user file".to_owned(),
    };
    assert!(run.stderr.contains(&named), "{layer} {key}: {}", run.stderr);
    for word in words {
        assert!(run.stderr.contains(word), "{layer} {key}: {}", run.stderr);
    }
}

#[test]
fn a_zero_negative_or_fractional_checkpoints_count_is_refused_at_every_layer() {
    for layer in LAYERS {
        for key in ["every", "fold_limit"] {
            assert_checkpoint_refused(layer, key, "0", &["under 1"]);
            assert_checkpoint_refused(layer, key, "-3", &["whole number"]);
            assert_checkpoint_refused(layer, key, "2.5", &["whole number"]);
            assert_checkpoint_refused(layer, key, "often", &["whole number"]);
        }
        assert_checkpoint_refused(layer, "fold_limits", "4", &["is not a setting"]);
    }
}

#[test]
fn a_fold_limit_below_every_is_refused_naming_both_keys_and_their_layers() {
    let layers = Layers::new();
    layers.user("checkpoints:\n  every: 12\n");
    let run = layers.run(
        &[
            "config".into(),
            "show".into(),
            "--set=checkpoints.fold_limit=8".into(),
        ],
        &[],
    );
    run.expect_status(2);
    assert!(run.stdout.is_empty(), "{}", run.stdout);
    for named in [
        "checkpoints.fold_limit",
        "checkpoints.every",
        "the flag --set checkpoints.fold_limit",
        "the user file",
        "8 is below checkpoints.every, 12",
    ] {
        assert!(run.stderr.contains(named), "{named}: {}", run.stderr);
    }
    // Under the defaults alone, a fold limit below the default interval names the default.
    let run = layers.run(
        &["config".into(), "show".into()],
        &[(checkpoint_variable("fold_limit"), "3".into())],
    );
    run.expect_status(2);
    for named in [
        "the environment variable ONEBUDGETSPEC_CHECKPOINTS__FOLD_LIMIT",
        "the user file",
    ] {
        assert!(run.stderr.contains(named), "{named}: {}", run.stderr);
    }
    let mut sources = Sources::new(&layers.working);
    sources.environment = layers.environment(&[(checkpoint_variable("fold_limit"), "3".into())]);
    let refused = config::resolve(&sources).expect_err("the library refuses it too");
    assert_eq!(refused.key, "checkpoints.fold_limit");
    // A check that would read history is refused before it runs anything.
    let check = layers.run(
        &["check".into(), "--set=checkpoints.fold_limit=1".into()],
        &[],
    );
    check.expect_status(2);
    assert!(
        check.stderr.contains("checkpoints.every"),
        "{}",
        check.stderr
    );
    // At or above it is accepted.
    let shown = layers.checkpoints(&["checkpoints.fold_limit=12".into()], None, &[]);
    assert_eq!(shown["fold_limit"]["value"], 12);
    assert_eq!(shown["every"]["layer"], "user");
}
