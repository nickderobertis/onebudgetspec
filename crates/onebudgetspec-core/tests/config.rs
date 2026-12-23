//! `config::resolve` over `Sources` given in process: which variables are configuration,
//! what a project file saves, where the user's directory is, and each malformed input.

use std::fs;
use std::path::Path;

use onebudgetspec_core::config::{self, ConfigError, Layer, Sources};
use onebudgetspec_core::history;

fn sources(dir: &Path, environment: &[(&str, &str)]) -> Sources {
    let mut sources = Sources::new(dir);
    sources.environment = environment
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    sources
}

fn refused(sources: &Sources) -> ConfigError {
    config::resolve(sources).expect_err("refused")
}

#[test]
fn with_nothing_stated_every_value_is_history_s_default() {
    let dir = tempfile::tempdir().unwrap();
    let resolved = config::resolve(&sources(dir.path(), &[])).unwrap();
    assert_eq!(
        resolved.analysis.values(),
        history::AnalysisSettings::default()
    );
    assert_eq!(resolved.analysis.confidence.layer, Layer::Default);
    assert_eq!(resolved.saved_analysis(), None);
    assert_eq!(
        [
            Layer::Flag,
            Layer::Environment,
            Layer::Project,
            Layer::User,
            Layer::Default
        ]
        .map(Layer::as_str),
        ["flag", "environment", "project", "user", "default"]
    );
}

#[test]
fn only_variables_naming_a_setting_are_configuration() {
    let dir = tempfile::tempdir().unwrap();
    // None of these is configuration: not the prefix, a variable with its own meaning, or
    // one whose name holds no `__` and names no section.
    let resolved = config::resolve(&sources(
        dir.path(),
        &[
            ("ONEBUDGETSPEC_RESULT", "result.json"),
            ("ONEBUDGETSPEC_CACHE_DIR", "/tmp/cache"),
            ("ONEBUDGETSPEC_CONFORMANCE_COMMAND", "anything"),
            ("ONEBUDGETSPEC_", "x"),
            ("OTHER_ANALYSIS__CONFIDENCE", "2"),
        ],
    ))
    .unwrap();
    assert_eq!(
        resolved.analysis.values(),
        history::AnalysisSettings::default()
    );
    // A section variable sets a mapping, merged key by key.
    let resolved = config::resolve(&sources(
        dir.path(),
        &[(
            "ONEBUDGETSPEC_ANALYSIS",
            "{confidence: 0.9, min_measurements: 7}",
        )],
    ))
    .unwrap();
    assert!((resolved.analysis.confidence.value - 0.9).abs() < f64::EPSILON);
    assert_eq!(resolved.analysis.min_measurements.value, 7);
    assert_eq!(
        resolved.analysis.min_measurements.name.as_deref(),
        Some("ONEBUDGETSPEC_ANALYSIS")
    );
    let error = refused(&sources(dir.path(), &[("ONEBUDGETSPEC_OTHER__KEY", "1")]));
    assert_eq!(error.key, "other.key");
    assert!(error.to_string().contains("is not a setting"), "{error}");
    let error = refused(&sources(dir.path(), &[("ONEBUDGETSPEC_ANALYSIS", "3")]));
    assert!(error.reason.contains("rather than a mapping"), "{error}");
}

#[test]
fn the_project_file_s_statements_are_saved_and_nothing_else_is() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("onebudgetspec.yaml"),
        "analysis:\n  min_noise_ratio: 4\n  min_measurements: 6\n",
    )
    .unwrap();
    let user = dir.path().join("user");
    fs::create_dir_all(user.join("onebudgetspec")).unwrap();
    fs::write(
        user.join("onebudgetspec/config.yaml"),
        "analysis:\n  confidence: 0.99\n",
    )
    .unwrap();
    let mut sources = sources(
        dir.path(),
        &[
            ("XDG_CONFIG_HOME", user.to_str().unwrap()),
            ("ONEBUDGETSPEC_ANALYSIS__NOISE_FLOOR_PERCENT", "2"),
        ],
    );
    sources.sets = vec!["analysis.min_noise_ratio=5".into()];
    let resolved = config::resolve(&sources).unwrap();
    assert!((resolved.analysis.min_noise_ratio.value - 5.0).abs() < f64::EPSILON);
    assert_eq!(resolved.analysis.confidence.layer, Layer::User);
    let saved = resolved
        .saved_analysis()
        .expect("the project file states two keys");
    assert_eq!(saved.min_noise_ratio, Some(4.0));
    assert_eq!(saved.min_measurements, Some(6));
    assert_eq!(saved.confidence, None);
    assert_eq!(saved.noise_floor_percent, None);
    assert_eq!(saved.min_measurements_after, None);
    let text = resolved.render_text();
    assert!(
        text.contains("analysis.confidence = 0.99 (user: config.yaml)"),
        "{text}"
    );
}

#[test]
fn a_project_file_stating_every_key_saves_each_value_it_states() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("onebudgetspec.yaml"),
        "analysis:\n  min_noise_ratio: 4.5\n  confidence: 0.95\n  min_measurements: 6\n  \
         min_measurements_after: 4\n  noise_floor_percent: 2.5\n",
    )
    .unwrap();
    // A flag over one key changes what is in force, never what is saved.
    let mut sources = sources(dir.path(), &[]);
    sources.sets = vec!["analysis.confidence=0.9".into()];
    let resolved = config::resolve(&sources).unwrap();
    assert!((resolved.analysis.confidence.value - 0.9).abs() < f64::EPSILON);
    let saved = resolved
        .saved_analysis()
        .expect("the project file states every key");
    assert_eq!(saved.min_noise_ratio, Some(4.5));
    assert_eq!(saved.confidence, Some(0.95));
    assert_eq!(saved.min_measurements, Some(6));
    assert_eq!(saved.min_measurements_after, Some(4));
    assert_eq!(saved.noise_floor_percent, Some(2.5));
}

#[test]
fn the_user_directory_is_xdg_config_home_when_absolute_else_the_platform_s() {
    let dir = tempfile::tempdir().unwrap();
    let absolute = dir.path().to_str().unwrap();
    assert_eq!(
        config::user_config_directory(&sources(dir.path(), &[("XDG_CONFIG_HOME", absolute)])),
        Some(dir.path().to_path_buf())
    );
    let home = dir.path().join("home");
    let fallback = config::user_config_directory(&sources(
        dir.path(),
        &[
            ("XDG_CONFIG_HOME", "relative/dir"),
            ("HOME", home.to_str().unwrap()),
            ("APPDATA", home.to_str().unwrap()),
        ],
    ))
    .unwrap();
    if cfg!(windows) {
        assert_eq!(fallback, home);
    } else if cfg!(target_os = "macos") {
        assert_eq!(fallback, home.join("Library").join("Application Support"));
    } else {
        assert_eq!(fallback, home.join(".config"));
    }
    if !cfg!(windows) {
        assert_eq!(
            config::user_config_directory(&sources(dir.path(), &[])),
            None
        );
    }
}

#[test]
fn every_malformed_input_is_refused_naming_what_stated_it() {
    let dir = tempfile::tempdir().unwrap();
    let with_sets = |sets: &[&str]| {
        let mut sources = sources(dir.path(), &[]);
        sources.sets = sets.iter().map(|set| (*set).to_owned()).collect();
        sources
    };
    for (set, reason) in [
        ("analysis.confidence", "is not PATH=VALUE"),
        ("analysis..confidence=1", "is not a dotted path"),
        ("analysis.confidence=[1, 2", "is not a YAML value"),
        ("analysis.confidence=", "is null rather than a number"),
        ("analysis.min_measurements=99999999999", "too large"),
        ("analysis.min_measurements=-3", "rather than a whole number"),
        ("analysis.min_noise_ratio=.inf", "non-finite float"),
        ("analysis.confidence=.nan", "non-finite float"),
        ("analysis.min_noise_ratio=1e999", "non-finite float"),
        ("analysis.confidence.deeper=1", "is not a setting"),
        ("other=1", "is not a setting"),
    ] {
        let error = refused(&with_sets(&[set]));
        assert!(error.to_string().contains(reason), "{set}: {error}");
        assert!(error.to_string().contains("--set"), "{set}: {error}");
    }
    let error = refused(&with_sets(&[
        "analysis.confidence=0.9",
        "analysis.confidence=2",
    ]));
    assert!(error.stated_by.contains("the 2nd --set"), "{error}");

    for (text, reason) in [
        ("[1, 2]", "holds an array rather than a mapping of settings"),
        ("analysis: [", "is not valid YAML"),
        ("analysis: 3", "rather than a mapping of its keys"),
    ] {
        fs::write(dir.path().join("onebudgetspec.yaml"), text).unwrap();
        let error = refused(&sources(dir.path(), &[]));
        assert!(error.to_string().contains(reason), "{text}: {error}");
        assert!(
            error.to_string().contains("the project file"),
            "{text}: {error}"
        );
    }
    // An empty file states nothing.
    fs::write(dir.path().join("onebudgetspec.yaml"), "  \n").unwrap();
    assert!(config::resolve(&sources(dir.path(), &[])).is_ok());
    // A file named in place of both that is not there.
    let mut named = sources(dir.path(), &[]);
    named.config_file = Some("missing.yaml".into());
    let error = refused(&named);
    assert!(error.to_string().contains("does not exist"), "{error}");
}

#[test]
fn a_shown_configuration_reads_back_only_with_agreeing_sources_and_values_in_range() {
    let dir = tempfile::tempdir().unwrap();
    let mut sources = sources(dir.path(), &[]);
    sources.sets = vec!["analysis.min_measurements=7".to_owned()];
    let resolved = config::resolve(&sources).unwrap();
    let shown = serde_json::to_value(&resolved).unwrap();
    // The `config-show` schema the SDKs validate with states what the reader holds a shown
    // configuration to: it accepts this one and refuses every case refused below.
    let schema = serde_json::to_value(schemars::schema_for!(config::Configuration)).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(validator.is_valid(&shown), "{shown}");
    assert_eq!(
        serde_json::from_value::<config::Configuration>(shown.clone()).unwrap(),
        resolved
    );
    let mut versioned = shown.clone();
    versioned["schema_version"] = serde_json::json!(2);
    let error = serde_json::from_value::<config::Configuration>(versioned).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("schema_version 2 is not supported"),
        "{error}"
    );
    for (key, setting, reason) in [
        (
            "confidence",
            serde_json::json!({"value": 0.997, "layer": "default", "name": "x.yaml"}),
            "a default setting names no source",
        ),
        (
            "min_measurements",
            serde_json::json!({"value": 7, "layer": "flag"}),
            "from the flag layer must name",
        ),
        (
            "noise_floor_percent",
            serde_json::json!({"value": 2.0, "layer": "project", "name": ""}),
            "from the project layer must name",
        ),
        (
            "confidence",
            serde_json::json!({"value": 1.5, "layer": "flag", "name": "analysis.confidence"}),
            "analysis.confidence 1.5 is not between 0 and 1",
        ),
        (
            "min_measurements_after",
            serde_json::json!({"value": 1, "layer": "default"}),
            "analysis.min_measurements_after 1 is under 2",
        ),
        (
            "min_noise_ratio",
            serde_json::json!({"value": 0, "layer": "default"}),
            "analysis.min_noise_ratio 0 is not above 0",
        ),
        (
            "noise_floor_percent",
            serde_json::json!({"value": -1.0, "layer": "default"}),
            "analysis.noise_floor_percent -1 is not above 0",
        ),
        (
            "confidence",
            serde_json::json!({"value": 0.0, "layer": "default"}),
            "analysis.confidence 0 is not between 0 and 1",
        ),
        (
            "min_measurements",
            serde_json::json!({"value": 4_294_967_296_u64, "layer": "default"}),
            "u32",
        ),
        (
            "min_measurements",
            serde_json::json!({"value": 7, "layer": "default", "name": null, "extra": 1}),
            "unknown field",
        ),
    ] {
        let mut stated = shown.clone();
        stated["analysis"][key] = setting;
        assert!(!validator.is_valid(&stated), "the schema accepts {stated}");
        let error = serde_json::from_value::<config::Configuration>(stated).unwrap_err();
        assert!(error.to_string().contains(reason), "{key}: {error}");
    }
    let mut stated = shown;
    stated["analysis"]["confidence"] =
        serde_json::json!({"value": 0.5, "layer": "default", "name": null});
    assert!(validator.is_valid(&stated), "{stated}");
    assert!(serde_json::from_value::<config::Configuration>(stated).is_ok());
}

/// Each shown history setting the reader refuses, and why: every one the schema refuses but
/// the last three, which no schema can state.
fn refused_history_settings() -> Vec<(&'static str, serde_json::Value, &'static str)> {
    vec![
        (
            "repositories",
            serde_json::json!({"value": "example.test/owner/quiet", "layer": "flag", "name": "repositories"}),
            "repositories is not a list",
        ),
        (
            "repositories",
            serde_json::json!({"value": [{"repository": " "}], "layer": "project", "name": "onebudgetspec.yaml"}),
            "repositories names a repository that is empty",
        ),
        (
            "provider",
            serde_json::json!({"value": [], "layer": "flag", "name": "provider"}),
            "provider names no program",
        ),
        (
            "cache",
            serde_json::json!({"value": {"from": "elsewhere"}, "layer": "user", "name": "config.yaml"}),
            "cache is neither",
        ),
        (
            "cache",
            serde_json::json!({"value": {"from": "host"}, "layer": "flag"}),
            "from the flag layer must name",
        ),
        (
            "repositories",
            serde_json::json!({"value": [{"repository": "example.test/owner/a", "base_ref": " "}], "layer": "flag", "name": "repositories"}),
            "names an empty base_ref",
        ),
        (
            "repositories",
            serde_json::json!({"value": [{"repository": "example.test/owner/a", "measurements": {"from": "ci", "artifact": ""}}], "layer": "flag", "name": "repositories"}),
            "names an empty artifact",
        ),
        (
            "repositories",
            serde_json::json!({"value": [{"repository": "example.test/owner/a", "measurements": {"from": "folder", "path": ""}}], "layer": "flag", "name": "repositories"}),
            "names an empty folder",
        ),
        (
            "repositories",
            serde_json::json!({"value": [{"repository": "example.test/owner/a", "extra": 1}], "layer": "flag", "name": "repositories"}),
            "repositories is not a list",
        ),
        (
            "provider",
            serde_json::json!({"value": [" ", "--flag"], "layer": "flag", "name": "provider"}),
            "provider names no program",
        ),
        (
            "cache",
            serde_json::json!({"value": {"command": []}, "layer": "flag", "name": "cache"}),
            "cache names no program",
        ),
        (
            "cache",
            serde_json::json!({"value": {"from": "host", "command": ["x"]}, "layer": "flag", "name": "cache"}),
            "cache is neither",
        ),
        (
            "provider",
            serde_json::json!({"value": ["another-provider"], "layer": "default"}),
            "provider is shown as the default but is not the default",
        ),
        (
            "repositories",
            serde_json::json!({"value": [{"repository": "example.test/owner/widgets"}], "layer": "default"}),
            "repositories is shown as the default but is not the default",
        ),
        (
            "repositories",
            serde_json::json!({"value": [{"repository": "example.test/owner/a"}, {"repository": "example.test/owner/a"}], "layer": "flag", "name": "repositories"}),
            "names example.test/owner/a twice",
        ),
    ]
}

#[test]
fn a_shown_configuration_reads_back_where_history_comes_from_and_refuses_what_no_layer_states() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("onebudgetspec.yaml"),
        "repositories:\n  - repository: example.test/owner/quiet\n    measurements: {from: folder, path: results}\ncache: {command: [my-cache, --flag]}\n",
    )
    .unwrap();
    let mut sources = sources(dir.path(), &[]);
    sources.sets = vec!["provider=[my-provider]".to_owned()];
    let resolved = config::resolve(&sources).unwrap();
    let shown = serde_json::to_value(&resolved).unwrap();
    // The `config-show` schema the SDKs validate with states what the reader holds each
    // history setting to: it accepts what is shown and refuses what is refused below.
    let schema = serde_json::to_value(schemars::schema_for!(config::Configuration)).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(validator.is_valid(&shown), "{shown}");
    let read = serde_json::from_value::<config::Configuration>(shown.clone()).unwrap();
    assert_eq!(read, resolved);
    assert_eq!(read.history(), resolved.history());
    assert_eq!(read.history().repositories.len(), 1);

    // A document an earlier release wrote shows none of the three: each reads as its
    // default, and is shown so again.
    let mut earlier = shown.clone();
    for key in ["repositories", "provider", "cache"] {
        earlier.as_object_mut().unwrap().remove(key);
    }
    assert!(validator.is_valid(&earlier), "{earlier}");
    let read = serde_json::from_value::<config::Configuration>(earlier).unwrap();
    assert_eq!(read.history(), &history::HistorySetup::default());
    let again = serde_json::to_value(&read).unwrap();
    assert!(validator.is_valid(&again), "{again}");
    assert_eq!(
        again["repositories"],
        serde_json::json!({"value": [], "layer": "default"})
    );
    assert_eq!(
        again["provider"],
        serde_json::json!({"value": ["onebudgetspec-provider"], "layer": "default"})
    );
    assert_eq!(
        again["cache"],
        serde_json::json!({"value": {"from": "host"}, "layer": "default"})
    );

    // Each is read as a settings file's would be, and a default holds the default value. The
    // schema refuses every case but the last three: a default that is not the default and a
    // repository named twice, which no schema can state.
    let cases = refused_history_settings();
    let beyond_the_schema = cases.len() - 3;
    for (index, (key, setting, reason)) in cases.into_iter().enumerate() {
        let mut stated = shown.clone();
        stated[key] = setting;
        assert_eq!(
            validator.is_valid(&stated),
            index >= beyond_the_schema,
            "the schema and the reader disagree on {stated}"
        );
        let error = serde_json::from_value::<config::Configuration>(stated).unwrap_err();
        assert!(error.to_string().contains(reason), "{key}: {error}");
    }
}

#[test]
fn a_shown_configuration_reads_back_checkpoints_only_in_range_and_as_the_default_when_absent() {
    let dir = tempfile::tempdir().unwrap();
    let mut sources = sources(dir.path(), &[]);
    sources.sets = vec!["checkpoints.every=5".to_owned()];
    let resolved = config::resolve(&sources).unwrap();
    let shown = serde_json::to_value(&resolved).unwrap();
    let schema = serde_json::to_value(schemars::schema_for!(config::Configuration)).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(validator.is_valid(&shown), "{shown}");
    let read = serde_json::from_value::<config::Configuration>(shown.clone()).unwrap();
    assert_eq!(read, resolved);
    assert_eq!(read.history().checkpoints.every().get(), 5);
    assert_eq!(
        read.history().checkpoints.fold_limit().get(),
        history::DEFAULT_FOLD_LIMIT
    );

    // A document an earlier release wrote shows no `checkpoints`: each key reads as its
    // default, and is shown so again.
    let mut earlier = shown.clone();
    earlier.as_object_mut().unwrap().remove("checkpoints");
    assert!(validator.is_valid(&earlier), "{earlier}");
    let read = serde_json::from_value::<config::Configuration>(earlier).unwrap();
    assert_eq!(
        read.history().checkpoints,
        history::CheckpointSetup::default()
    );
    let again = serde_json::to_value(&read).unwrap();
    assert!(validator.is_valid(&again), "{again}");
    assert_eq!(
        again["checkpoints"],
        serde_json::json!({
            "every": {"value": history::DEFAULT_CHECKPOINT_EVERY, "layer": "default"},
            "fold_limit": {"value": history::DEFAULT_FOLD_LIMIT, "layer": "default"},
        })
    );

    // The schema refuses every case the reader does but the last, a `fold_limit` below
    // `every`, which relates two keys as no schema of one states.
    let flag = |key: &str, value: serde_json::Value| serde_json::json!({"value": value, "layer": "flag", "name": format!("checkpoints.{key}")});
    let cases = [
        (
            "every",
            flag("every", serde_json::json!(0)),
            "checkpoints.every 0",
        ),
        (
            "fold_limit",
            flag("fold_limit", serde_json::json!(0)),
            "checkpoints.fold_limit 0",
        ),
        (
            "every",
            flag("every", serde_json::json!(-1)),
            "invalid value",
        ),
        (
            "fold_limit",
            flag("fold_limit", serde_json::json!(2.5)),
            "invalid type",
        ),
        (
            "every",
            flag("every", serde_json::json!(4_294_967_296_u64)),
            "u32",
        ),
        (
            "every",
            flag("every", serde_json::json!(30)),
            "checkpoints.fold_limit 20 is below checkpoints.every 30",
        ),
    ];
    let beyond_the_schema = cases.len() - 1;
    for (index, (key, setting, reason)) in cases.into_iter().enumerate() {
        let mut stated = shown.clone();
        stated["checkpoints"][key] = setting;
        assert_eq!(
            validator.is_valid(&stated),
            index >= beyond_the_schema,
            "the schema and the reader disagree on {stated}"
        );
        let error = serde_json::from_value::<config::Configuration>(stated).unwrap_err();
        assert!(error.to_string().contains(reason), "{key}: {error}");
    }
}

#[test]
fn checkpoint_counts_a_caller_changed_out_of_range_read_as_the_defaults() {
    use std::num::NonZeroU32;
    let count = |value: u32| NonZeroU32::new(value).expect("not zero");
    let setup = history::CheckpointSetup::new(count(5), count(7)).expect("in range");
    assert_eq!((setup.every().get(), setup.fold_limit().get()), (5, 7));
    assert!(history::CheckpointSetup::new(count(5), count(5)).is_some());
    assert_eq!(
        history::CheckpointSetup::new(count(8), count(7)),
        None,
        "a fold limit below the interval"
    );

    let dir = tempfile::tempdir().unwrap();
    let resolved = config::resolve(&sources(dir.path(), &[])).unwrap();
    let with = |every: u32, fold_limit: u32| {
        let mut changed = resolved.clone();
        changed.checkpoints.every.value = every;
        changed.checkpoints.fold_limit.value = fold_limit;
        changed.checkpoints.values()
    };
    assert_eq!(with(5, 7), setup, "values in range are the caller's");
    for (every, fold_limit) in [(0, 20), (10, 0), (30, 20)] {
        assert_eq!(
            with(every, fold_limit),
            history::CheckpointSetup::default(),
            "every {every}, fold_limit {fold_limit}"
        );
    }
    let defaults = history::CheckpointSetup::default();
    assert_eq!(
        (defaults.every().get(), defaults.fold_limit().get()),
        (
            history::DEFAULT_CHECKPOINT_EVERY,
            history::DEFAULT_FOLD_LIMIT
        )
    );
}
