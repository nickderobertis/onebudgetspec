//! Layered settings: for each `analysis` key, a value stated at one layer alone is the one
//! in force, and with every layer stating one the flag wins, then the environment, the
//! project file (found from the working directory up), the user file and the default as each
//! is removed. At every step the built binary's `config show` and the library's
//! `config::resolve` give the same value and name the same layer. A named file replaces both
//! files, from `--config` and from `ONEBUDGETSPEC_CONFIG`, the flag winning when both name
//! one; an unknown key, a wrong type and a value out of range are refused at every layer with
//! 2, naming the key and the layer, by `config show` and by a verb that would run something,
//! which then runs nothing; so is a settings file that cannot be read, naming it and its
//! layer, and a configuration variable that is not UTF-8, naming it.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use onebudgetspec_core::config::{self, Sources};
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
struct Layers {
    fixture: Fixture,
    working: PathBuf,
    user_dir: PathBuf,
}

impl Layers {
    fn new() -> Self {
        let fixture = Fixture::new();
        let working = fixture.path().join("repository/services/api");
        std::fs::create_dir_all(&working).unwrap();
        let user_dir = fixture.path().join("home/.config");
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
         analysis.noise_floor_percent = 2 (environment: ONEBUDGETSPEC_ANALYSIS__NOISE_FLOOR_PERCENT)\n"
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
        let path = layers.fixture.write(relative, "");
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
