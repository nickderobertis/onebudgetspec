//! Layered settings: each key takes its value from the first layer that states it.
//!
//! 1. A flag, `--set PATH=VALUE`, repeatable, the later of two for one path winning.
//! 2. The environment: `ONEBUDGETSPEC_` and the path in capitals, its segments joined by
//!    two underscores, as `ONEBUDGETSPEC_ANALYSIS__MIN_NOISE_RATIO`. An empty variable is
//!    unset.
//! 3. The project file: the nearest `onebudgetspec.yaml` from the working directory up.
//! 4. The user file: `onebudgetspec/config.yaml` in the user's configuration directory.
//! 5. The default, declared in [`crate::history`].
//!
//! Beside `analysis`, the keys `repositories`, `provider` and `cache` say where history comes
//! from ([`crate::history::HistorySetup`]); each is replaced whole by the highest layer that
//! states it, and none is kept with a saved run. The `checkpoints` section's `every` and
//! `fold_limit` say how a base branch's history is written and read as checkpoints; each is
//! read as an `analysis` key is, is never kept with a saved run, and a `fold_limit` below
//! `every` is refused.
//!
//! Mappings merge key by key; a list or single value is replaced whole. A flag's or
//! variable's value is read as YAML. `--config FILE`, else `ONEBUDGETSPEC_CONFIG`, names one
//! file read in place of both files, as the project layer. An unknown key, a wrong type or a
//! value out of range is refused, naming the key and the layer that stated it.

use std::fmt;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use std::num::NonZeroU32;

use crate::history::{self, CheckpointSetup, HistorySetup, setup};
use crate::measured::SavedAnalysis;
use crate::model::SCHEMA_VERSION;

/// The prefix of every configuration variable.
pub const ENV_PREFIX: &str = "ONEBUDGETSPEC_";
/// The variable naming one file read in place of the project and user files.
pub const CONFIG_ENV: &str = "ONEBUDGETSPEC_CONFIG";
/// The project file's name, found from the working directory up.
pub const PROJECT_FILE: &str = "onebudgetspec.yaml";
/// The user file, relative to the user's configuration directory.
pub const USER_FILE: [&str; 2] = ["onebudgetspec", "config.yaml"];
/// The `ONEBUDGETSPEC_` variables that are not configuration and keep their own meaning.
pub const NOT_CONFIGURATION: [&str; 6] = [
    "ONEBUDGETSPEC_RESULT",
    "ONEBUDGETSPEC_BUDGET_ID",
    "ONEBUDGETSPEC_BIN",
    "ONEBUDGETSPEC_PYTHON",
    "ONEBUDGETSPEC_CACHE_DIR",
    CONFIG_ENV,
];

/// Where a setting's value came from.
#[non_exhaustive]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Layer {
    /// `--set PATH=VALUE`.
    Flag,
    /// An `ONEBUDGETSPEC_` variable.
    Environment,
    /// The project file, or the file `--config` or `ONEBUDGETSPEC_CONFIG` names.
    Project,
    /// The user file.
    User,
    /// No layer stated it.
    Default,
}

impl Layer {
    /// The spelling `config show` uses.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Flag => "flag",
            Self::Environment => "environment",
            Self::Project => "project",
            Self::User => "user",
            Self::Default => "default",
        }
    }
}

// llmlint: ignore-block[invalid_states_unrepresentable] `{value, layer, name?}` is the `config-show` wire shape both SDKs generate their models from and other repositories build against; a layer-tagged enum would change that schema and this public Rust API. `resolve` builds every setting in one place, naming a source for each layer but the default, and reading one back refuses a stated layer without a name and a default with one.
/// A resolved number: its value, its layer, and the flag's path, the variable or the file's
/// name that stated it.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
// The schema states what `SettingDocument::agreed` holds a read setting to: it is neither a
// default naming a source nor another layer naming none or an empty one.
#[schemars(extend("not" = {"anyOf": [
    {"type": "object", "required": ["layer", "name"],
     "properties": {"layer": {"const": "default"}, "name": {"type": "string"}}},
    {"type": "object", "required": ["layer"], "properties": {"layer": {"not": {"const": "default"}}},
     "not": {"type": "object", "required": ["name"], "properties": {"name": {"type": "string", "minLength": 1}}}}
]}))]
pub struct Setting {
    /// The value in force.
    pub value: f64,
    /// The layer it came from.
    pub layer: Layer,
    /// The flag's path, the variable or the file's name, never a directory; absent for a
    /// default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// A resolved count: its value, its layer, and what stated it, as a `Setting` holds them.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
// The schema states what `SettingDocument::agreed` holds a read setting to: it is neither a
// default naming a source nor another layer naming none or an empty one.
#[schemars(extend("not" = {"anyOf": [
    {"type": "object", "required": ["layer", "name"],
     "properties": {"layer": {"const": "default"}, "name": {"type": "string"}}},
    {"type": "object", "required": ["layer"], "properties": {"layer": {"not": {"const": "default"}}},
     "not": {"type": "object", "required": ["name"], "properties": {"name": {"type": "string", "minLength": 1}}}}
]}))]
pub struct CountSetting {
    /// The value in force.
    pub value: u32,
    /// The layer it came from.
    pub layer: Layer,
    /// The flag's path, the variable or the file's name, never a directory; absent for a
    /// default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// A resolved `repositories`, `provider` or `cache`: its value as a settings file states it,
/// every default written out, its layer, and what stated it, as a `Setting` holds them. Its
/// schema is [`ShownSetting`]'s for the key's document.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct SourceSetting {
    /// The value in force, as `repositories`, `provider` or `cache` is written in a settings
    /// file.
    value: Value,
    /// The layer it came from.
    layer: Layer,
    /// The flag's path, the variable or the file's name, never a directory; absent for a
    /// default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

// The schema of a `SourceSetting` whose value is read as `T`, the document `setup::check`
// reads that key's value as, so the schema and the reader share one source. Never built.
/// A resolved `repositories`, `provider` or `cache`: its value as a settings file states it,
/// every default written out, its layer, and what stated it.
#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
// The schema states what `SettingDocument::agreed` holds a read setting to: it is neither a
// default naming a source nor another layer naming none or an empty one.
#[schemars(extend("not" = {"anyOf": [
    {"type": "object", "required": ["layer", "name"],
     "properties": {"layer": {"const": "default"}, "name": {"type": "string"}}},
    {"type": "object", "required": ["layer"], "properties": {"layer": {"not": {"const": "default"}}},
     "not": {"type": "object", "required": ["name"], "properties": {"name": {"type": "string", "minLength": 1}}}}
]}))]
#[schemars(rename = "{T}Setting")]
#[expect(
    dead_code,
    reason = "only its schema is used; `SourceSetting` holds a shown setting"
)]
struct ShownSetting<T> {
    /// The value in force, as a settings file states it, every default written out.
    value: T,
    /// The layer it came from.
    layer: Layer,
    /// The flag's path, the variable or the file's name, never a directory; absent for a
    /// default.
    #[serde(default)]
    name: Option<String>,
}

// llmlint: ignore-end[invalid_states_unrepresentable]

/// A setting as written, before its layer and name are held to agree.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingDocument<T> {
    value: T,
    layer: Layer,
    #[serde(default)]
    name: Option<String>,
}

impl<T> SettingDocument<T> {
    /// Its parts, when a default names nothing and every other layer names its source.
    fn agreed<E: serde::de::Error>(self) -> Result<(T, Layer, Option<String>), E> {
        match (self.layer, self.name) {
            (Layer::Default, Some(name)) => Err(E::custom(format!(
                "a default setting names no source, but this one names \"{name}\""
            ))),
            (Layer::Default, None) => Ok((self.value, Layer::Default, None)),
            (layer, Some(name)) if !name.is_empty() => Ok((self.value, layer, Some(name))),
            (layer, _) => Err(E::custom(format!(
                "a setting from the {} layer must name the flag, variable or file that stated it",
                layer.as_str()
            ))),
        }
    }
}

impl<'de> Deserialize<'de> for Setting {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (value, layer, name) = SettingDocument::<f64>::deserialize(deserializer)?.agreed()?;
        Ok(Self { value, layer, name })
    }
}

impl<'de> Deserialize<'de> for CountSetting {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (value, layer, name) = SettingDocument::<u32>::deserialize(deserializer)?.agreed()?;
        Ok(Self { value, layer, name })
    }
}

/// The `analysis` section, resolved: the numbers history is judged by. Read back only with
/// every value in its key's range.
// The schema states each key's range, as `out_of_range` holds a read value to it, beside the
// shared `Setting` and `CountSetting` shapes the SDKs generate their models from: each key is
// required, so its dependent schema always applies.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend("dependentSchemas" = {
    "min_noise_ratio": {"type": "object", "properties": {"min_noise_ratio": {"type": "object", "properties": {"value": {"type": "number", "exclusiveMinimum": 0}}}}},
    "confidence": {"type": "object", "properties": {"confidence": {"type": "object", "properties": {"value": {"type": "number", "exclusiveMinimum": 0, "exclusiveMaximum": 1}}}}},
    "min_measurements": {"type": "object", "properties": {"min_measurements": {"type": "object", "properties": {"value": {"type": "integer", "minimum": 2, "maximum": 4_294_967_295_u32}}}}},
    "min_measurements_after": {"type": "object", "properties": {"min_measurements_after": {"type": "object", "properties": {"value": {"type": "integer", "minimum": 2, "maximum": 4_294_967_295_u32}}}}},
    "noise_floor_percent": {"type": "object", "properties": {"noise_floor_percent": {"type": "object", "properties": {"value": {"type": "number", "exclusiveMinimum": 0}}}}}
}))]
pub struct Analysis {
    /// The smallest shift, in multiples of noise; above 0. Can move a rank, by where a step
    /// is found.
    pub min_noise_ratio: Setting,
    /// The confidence of the expected range; between 0 and 1. Moves no rank.
    pub confidence: Setting,
    /// Distinct measurements before a budget has a baseline; at least 2. Can move a rank,
    /// by where a step is found.
    pub min_measurements: CountSetting,
    /// Distinct measurements on the new side of a shift; at least 2. Can move a rank, by
    /// where a step is found.
    pub min_measurements_after: CountSetting,
    /// The least noise, as a percentage of the mean; above 0. Can move a rank: it divides
    /// the change of a budget at the floor.
    pub noise_floor_percent: Setting,
}

/// A resolved `analysis` section as written, before its values are held to their ranges.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnalysisDocument {
    min_noise_ratio: Setting,
    confidence: Setting,
    min_measurements: CountSetting,
    min_measurements_after: CountSetting,
    noise_floor_percent: Setting,
}

impl<'de> Deserialize<'de> for Analysis {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let document = AnalysisDocument::deserialize(deserializer)?;
        let analysis = Self {
            min_noise_ratio: document.min_noise_ratio,
            confidence: document.confidence,
            min_measurements: document.min_measurements,
            min_measurements_after: document.min_measurements_after,
            noise_floor_percent: document.noise_floor_percent,
        };
        let values = analysis.values();
        for (key, value) in [
            (Key::MinNoiseRatio, values.min_noise_ratio),
            (Key::Confidence, values.confidence),
            (Key::MinMeasurements, f64::from(values.min_measurements)),
            (
                Key::MinMeasurementsAfter,
                f64::from(values.min_measurements_after),
            ),
            (Key::NoiseFloorPercent, values.noise_floor_percent),
        ] {
            if let Some(reason) = out_of_range(key.kind(), value) {
                return Err(serde::de::Error::custom(format!(
                    "{SECTION}.{} {reason}",
                    key.name()
                )));
            }
        }
        Ok(analysis)
    }
}

impl Default for Analysis {
    /// Every default, as resolving with no layer stating anything gives.
    fn default() -> Self {
        let defaults = history::AnalysisSettings::default();
        let number = |value| Setting {
            value,
            layer: Layer::Default,
            name: None,
        };
        let count = |value| CountSetting {
            value,
            layer: Layer::Default,
            name: None,
        };
        Self {
            min_noise_ratio: number(defaults.min_noise_ratio),
            confidence: number(defaults.confidence),
            min_measurements: count(defaults.min_measurements),
            min_measurements_after: count(defaults.min_measurements_after),
            noise_floor_percent: number(defaults.noise_floor_percent),
        }
    }
}

impl Analysis {
    /// Each key, its value, and the layer and name that stated it, one line apiece as
    /// `config show` prints them, joined by `; `.
    #[must_use]
    pub fn describe(&self) -> String {
        self.lines().join("; ")
    }

    /// The values alone.
    #[must_use]
    pub fn values(&self) -> history::AnalysisSettings {
        history::AnalysisSettings {
            min_noise_ratio: self.min_noise_ratio.value,
            confidence: self.confidence.value,
            min_measurements: self.min_measurements.value,
            min_measurements_after: self.min_measurements_after.value,
            noise_floor_percent: self.noise_floor_percent.value,
        }
    }
}

// llmlint: ignore-block[invalid_states_unrepresentable] `{every, fold_limit}`, each `{value, layer, name?}`, is the `config-show` wire shape both SDKs generate their models from, and `Configuration` exposes each key as a `CountSetting` as every other section does; `resolve` and the deserializer below refuse a 0 and a `fold_limit` below `every`, naming key and layer, and what readers act on is `values()`, a `CheckpointSetup` that cannot hold either.
/// The `checkpoints` section, resolved: how a base branch's history is written and read as
/// checkpoints and the updates after them. Read back only with each value at least 1 and
/// `fold_limit` not below `every`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend("dependentSchemas" = {
    "every": {"type": "object", "properties": {"every": {"type": "object", "properties": {"value": {"type": "integer", "minimum": 1, "maximum": 4_294_967_295_u32}}}}},
    "fold_limit": {"type": "object", "properties": {"fold_limit": {"type": "object", "properties": {"value": {"type": "integer", "minimum": 1, "maximum": 4_294_967_295_u32}}}}}
}))]
pub struct Checkpoints {
    /// How many base pushes apart a checkpoint is written; at least 1. Only the action
    /// reads it.
    pub every: CountSetting,
    /// The most updates after the newest checkpoint a reader folds; at least 1, and never
    /// below `every`.
    pub fold_limit: CountSetting,
}
// llmlint: ignore-end[invalid_states_unrepresentable]

/// A resolved `checkpoints` section as written, before its values are held to their ranges.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckpointsDocument {
    every: CountSetting,
    fold_limit: CountSetting,
}

impl<'de> Deserialize<'de> for Checkpoints {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let document = CheckpointsDocument::deserialize(deserializer)?;
        let checkpoints = Self {
            every: document.every,
            fold_limit: document.fold_limit,
        };
        for key in CheckpointKey::ALL {
            if let Some(reason) =
                out_of_range(Kind::AtLeastOne, f64::from(checkpoints.get(key).value))
            {
                return Err(serde::de::Error::custom(format!(
                    "{CHECKPOINTS}.{} {reason}",
                    key.name()
                )));
            }
        }
        if checkpoints.fold_limit.value < checkpoints.every.value {
            return Err(serde::de::Error::custom(format!(
                "{CHECKPOINTS}.fold_limit {} is below {CHECKPOINTS}.every {}",
                checkpoints.fold_limit.value, checkpoints.every.value
            )));
        }
        Ok(checkpoints)
    }
}

impl Default for Checkpoints {
    /// Every default, as resolving with no layer stating anything gives.
    fn default() -> Self {
        let count = |value| CountSetting {
            value,
            layer: Layer::Default,
            name: None,
        };
        Self {
            every: count(history::DEFAULT_CHECKPOINT_EVERY),
            fold_limit: count(history::DEFAULT_FOLD_LIMIT),
        }
    }
}

impl Checkpoints {
    /// The values alone; the defaults where a caller changed them out of their ranges.
    #[must_use]
    pub fn values(&self) -> CheckpointSetup {
        NonZeroU32::new(self.every.value)
            .zip(NonZeroU32::new(self.fold_limit.value))
            .and_then(|(every, fold_limit)| CheckpointSetup::new(every, fold_limit))
            .unwrap_or_default()
    }

    fn get(&self, key: CheckpointKey) -> &CountSetting {
        match key {
            CheckpointKey::Every => &self.every,
            CheckpointKey::FoldLimit => &self.fold_limit,
        }
    }

    /// Each key's line, as `config show` prints it.
    fn lines(&self) -> Vec<String> {
        CheckpointKey::ALL
            .into_iter()
            .map(|key| {
                let setting = self.get(key);
                line(
                    &format!("{CHECKPOINTS}.{}", key.name()),
                    &setting.value.to_string(),
                    setting.layer,
                    setting.name.as_ref(),
                )
            })
            .collect()
    }
}

/// Every setting in force, as `config show` prints it.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "config-show")]
pub struct Configuration {
    /// Always `1`.
    #[schemars(schema_with = "crate::model::schema_version_schema")]
    pub schema_version: u32,
    /// The numbers history is judged by.
    pub analysis: Analysis,
    /// How a base branch's history is written and read as checkpoints.
    #[serde(default)]
    pub checkpoints: Checkpoints,
    /// The repositories whose history is read; empty for the repository of the working
    /// directory alone.
    #[serde(default = "SourceSetting::default_repositories")]
    #[schemars(with = "ShownSetting<setup::RepositoriesDocument>")]
    repositories: SourceSetting,
    /// The program that answers version control and CI questions.
    #[serde(default = "SourceSetting::default_provider")]
    #[schemars(with = "ShownSetting<setup::Argv>")]
    provider: SourceSetting,
    /// The cache every program of a host shares.
    #[serde(default = "SourceSetting::default_cache")]
    #[schemars(with = "ShownSetting<setup::CacheDocument>")]
    cache: SourceSetting,
    #[serde(skip)]
    saved: SavedAnalysis,
    #[serde(skip)]
    history: HistorySetup,
}

impl SourceSetting {
    /// `key`'s value `value`, from `origin`, else the default.
    fn new(value: &setup::Stated, origin: Option<&Origin>) -> Self {
        Self {
            value: value.shown(),
            layer: origin.map_or(Layer::Default, |origin| origin.layer),
            name: origin.map(|origin| origin.name.clone()),
        }
    }

    /// The default of the key at `index` of [`setup::KEYS`].
    fn default_at(index: usize) -> Self {
        Self::new(&HistorySetup::default().stated()[index], None)
    }

    fn default_repositories() -> Self {
        Self::default_at(0)
    }

    fn default_provider() -> Self {
        Self::default_at(1)
    }

    fn default_cache() -> Self {
        Self::default_at(2)
    }
}

impl<'de> Deserialize<'de> for SourceSetting {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (value, layer, name) = SettingDocument::<Value>::deserialize(deserializer)?.agreed()?;
        Ok(Self { value, layer, name })
    }
}

/// A `config-show` document as written, before its history settings are checked.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigurationDocument {
    #[serde(deserialize_with = "supported_schema_version")]
    schema_version: u32,
    analysis: Analysis,
    // A document an earlier release wrote shows none of these: each is then its default.
    #[serde(default)]
    checkpoints: Checkpoints,
    #[serde(default = "SourceSetting::default_repositories")]
    repositories: SourceSetting,
    #[serde(default = "SourceSetting::default_provider")]
    provider: SourceSetting,
    #[serde(default = "SourceSetting::default_cache")]
    cache: SourceSetting,
}

impl<'de> Deserialize<'de> for Configuration {
    /// A shown configuration, each history setting read as a settings file's would be, and
    /// a default holding the default value.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let document = ConfigurationDocument::deserialize(deserializer)?;
        let defaults = HistorySetup::default().stated();
        let mut stated = Vec::with_capacity(setup::KEYS.len());
        let mut shown = Vec::with_capacity(setup::KEYS.len());
        for ((key, setting), default) in setup::KEYS
            .into_iter()
            .zip([document.repositories, document.provider, document.cache])
            .zip(defaults)
        {
            let value = setup::check(key, setting.value)
                .map_err(|reason| serde::de::Error::custom(format!("{key} {reason}")))?;
            if setting.layer == Layer::Default && value != default {
                return Err(serde::de::Error::custom(format!(
                    "{key} is shown as the default but is not the default"
                )));
            }
            shown.push(SourceSetting {
                value: value.shown(),
                layer: setting.layer,
                name: setting.name,
            });
            stated.push(value);
        }
        let [repositories, provider, cache]: [SourceSetting; 3] = shown
            .try_into()
            .map_err(|_| serde::de::Error::custom("three history settings"))?;
        let mut history = setup::setup(stated);
        history.checkpoints = document.checkpoints.values();
        Ok(Self {
            schema_version: document.schema_version,
            analysis: document.analysis,
            checkpoints: document.checkpoints,
            repositories,
            provider,
            cache,
            saved: SavedAnalysis::default(),
            history,
        })
    }
}

/// A `schema_version` this release writes, refusing any other.
fn supported_schema_version<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u32, D::Error> {
    let version = u32::deserialize(deserializer)?;
    if version == SCHEMA_VERSION {
        Ok(version)
    } else {
        Err(serde::de::Error::custom(format!(
            "schema_version {version} is not supported; this release reads {SCHEMA_VERSION}"
        )))
    }
}

impl Configuration {
    /// What the project file, or the file `--config` names, states of `analysis`: what a
    /// saved run keeps. `None` when it states none; a flag, a variable and the user file
    /// are never in it.
    #[must_use]
    pub fn saved_analysis(&self) -> Option<SavedAnalysis> {
        (!self.saved.is_empty()).then(|| self.saved.clone())
    }

    /// Where history comes from: the `repositories`, `provider` and `cache` keys, and the
    /// `checkpoints` section's values.
    #[must_use]
    pub fn history(&self) -> &HistorySetup {
        &self.history
    }

    /// One line per key: its path, its value, and the layer and name that stated it; the
    /// history settings' values as a settings file states them, in JSON.
    #[must_use]
    pub fn render_text(&self) -> String {
        let sources = setup::KEYS
            .into_iter()
            .zip([&self.repositories, &self.provider, &self.cache])
            .map(|(key, setting)| {
                let value = serde_json::to_string(&setting.value).unwrap_or_default();
                line(key, &value, setting.layer, setting.name.as_ref())
            });
        self.analysis
            .lines()
            .into_iter()
            .chain(self.checkpoints.lines())
            .chain(sources)
            .map(|line| line + "\n")
            .collect()
    }
}

/// `key = value (layer: name)`, or `(layer)` for a default.
fn line(key: &str, value: &str, layer: Layer, name: Option<&String>) -> String {
    match name {
        Some(name) => format!("{key} = {value} ({}: {name})", layer.as_str()),
        None => format!("{key} = {value} ({})", layer.as_str()),
    }
}

impl Analysis {
    /// Each key's line, as `config show` prints it.
    fn lines(&self) -> Vec<String> {
        let analysis = self;
        let lines = [
            (
                "min_noise_ratio",
                analysis.min_noise_ratio.value.to_string(),
                analysis.min_noise_ratio.layer,
                &analysis.min_noise_ratio.name,
            ),
            (
                "confidence",
                analysis.confidence.value.to_string(),
                analysis.confidence.layer,
                &analysis.confidence.name,
            ),
            (
                "min_measurements",
                analysis.min_measurements.value.to_string(),
                analysis.min_measurements.layer,
                &analysis.min_measurements.name,
            ),
            (
                "min_measurements_after",
                analysis.min_measurements_after.value.to_string(),
                analysis.min_measurements_after.layer,
                &analysis.min_measurements_after.name,
            ),
            (
                "noise_floor_percent",
                analysis.noise_floor_percent.value.to_string(),
                analysis.noise_floor_percent.layer,
                &analysis.noise_floor_percent.name,
            ),
        ];
        lines
            .into_iter()
            .map(|(key, value, layer, name)| {
                line(&format!("{SECTION}.{key}"), &value, layer, name.as_ref())
            })
            .collect()
    }
}

/// What one resolution reads: the flags given, the file named in place of both files, the
/// environment, and the directory the project file is found from.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Sources {
    /// Each `--set PATH=VALUE`, in the order given.
    pub sets: Vec<String>,
    /// `--config FILE`; when `None`, `ONEBUDGETSPEC_CONFIG` in `environment` when non-empty.
    pub config_file: Option<PathBuf>,
    /// The environment: the configuration variables, `ONEBUDGETSPEC_CONFIG`, and the
    /// variables that locate the user's configuration directory.
    pub environment: Vec<(String, String)>,
    /// Where the search for the project file starts.
    pub working_directory: PathBuf,
}

impl Sources {
    /// Nothing given, read from `working_directory`.
    #[must_use]
    pub fn new(working_directory: impl Into<PathBuf>) -> Self {
        Self {
            working_directory: working_directory.into(),
            ..Self::default()
        }
    }

    /// `sets` and `config_file` as given, with this process's environment and working
    /// directory.
    ///
    /// # Errors
    ///
    /// [`ConfigError`] when the working directory cannot be read, or a configuration
    /// variable, `ONEBUDGETSPEC_CONFIG` among them, holds text that is not UTF-8.
    pub fn from_process(
        sets: Vec<String>,
        config_file: Option<PathBuf>,
    ) -> Result<Self, ConfigError> {
        let working_directory = std::env::current_dir().map_err(|error| ConfigError {
            key: String::new(),
            stated_by: "the working directory".into(),
            reason: format!("cannot be read: {error}"),
        })?;
        let mut environment = Vec::new();
        for (name, value) in std::env::vars_os() {
            // A variable whose name is not UTF-8 cannot be one of ours.
            let Ok(name) = name.into_string() else {
                continue;
            };
            if let Ok(value) = value.into_string() {
                environment.push((name, value));
                continue;
            }
            let path = configuration_path(&name);
            if path.is_some() || name == CONFIG_ENV {
                return Err(ConfigError {
                    key: path.unwrap_or_default(),
                    stated_by: format!("the environment variable {name}"),
                    reason: "holds text that is not UTF-8".into(),
                });
            }
        }
        Ok(Self {
            sets,
            config_file,
            environment,
            working_directory,
        })
    }

    fn variable(&self, name: &str) -> Option<&str> {
        self.environment
            .iter()
            .rev()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
            .filter(|value| !value.is_empty())
    }
}

/// Why the configuration was refused: the key, what stated it, and what is wrong.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    /// The key's dotted path, as `analysis.confidence`; empty for a whole file.
    pub key: String,
    /// The layer and what in it stated the key, as `the environment variable
    /// ONEBUDGETSPEC_ANALYSIS__CONFIDENCE`.
    pub stated_by: String,
    /// What is wrong.
    pub reason: String,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.key.is_empty() {
            write!(f, "configuration: {} {}", self.stated_by, self.reason)?;
        } else {
            write!(
                f,
                "configuration: {}: {}, set by {}",
                self.key, self.reason, self.stated_by
            )?;
        }
        write!(
            f,
            "\nnext: fix or remove that setting, then re-run; `onebudgetspec config show` prints what is in force"
        )
    }
}

impl std::error::Error for ConfigError {}

/// What a key's value must be.
#[derive(Clone, Copy)]
enum Kind {
    /// A number above 0.
    Positive,
    /// A number strictly between 0 and 1.
    Probability,
    /// A whole number of at least 2.
    Count,
    /// A whole number of at least 1.
    AtLeastOne,
}

/// The section every key below lives in.
const SECTION: &str = "analysis";
/// The section of how history is written and read as checkpoints.
const CHECKPOINTS: &str = "checkpoints";

#[derive(Clone, Copy, PartialEq, Eq)]
enum CheckpointKey {
    Every,
    FoldLimit,
}

impl CheckpointKey {
    /// Every key, in the order `config show` prints them.
    const ALL: [Self; 2] = [Self::Every, Self::FoldLimit];

    fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|key| key.name() == name)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Every => "every",
            Self::FoldLimit => "fold_limit",
        }
    }
}

/// A key of the section.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Key {
    MinNoiseRatio,
    Confidence,
    MinMeasurements,
    MinMeasurementsAfter,
    NoiseFloorPercent,
}

impl Key {
    /// Every key, in the order `config show` prints them.
    const ALL: [Self; 5] = [
        Self::MinNoiseRatio,
        Self::Confidence,
        Self::MinMeasurements,
        Self::MinMeasurementsAfter,
        Self::NoiseFloorPercent,
    ];

    fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|key| key.name() == name)
    }

    fn name(self) -> &'static str {
        match self {
            Self::MinNoiseRatio => "min_noise_ratio",
            Self::Confidence => "confidence",
            Self::MinMeasurements => "min_measurements",
            Self::MinMeasurementsAfter => "min_measurements_after",
            Self::NoiseFloorPercent => "noise_floor_percent",
        }
    }

    /// What its value must be.
    fn kind(self) -> Kind {
        match self {
            Self::MinNoiseRatio | Self::NoiseFloorPercent => Kind::Positive,
            Self::Confidence => Kind::Probability,
            Self::MinMeasurements | Self::MinMeasurementsAfter => Kind::Count,
        }
    }
}

/// Why `value` is outside what `kind` accepts, or `None` when it is inside.
fn out_of_range(kind: Kind, value: f64) -> Option<String> {
    match kind {
        Kind::Count => {
            (value < 2.0).then(|| format!("{value} is under 2; a count must be at least 2"))
        }
        Kind::AtLeastOne => {
            (value < 1.0).then(|| format!("{value} is under 1; a count must be at least 1"))
        }
        Kind::Positive => {
            (!(value.is_finite() && value > 0.0)).then(|| format!("{value} is not above 0"))
        }
        Kind::Probability => {
            (!(value > 0.0 && value < 1.0)).then(|| format!("{value} is not between 0 and 1"))
        }
    }
}

/// Why `value` is outside the range the `analysis` key `key` accepts, or `None` when it is
/// inside or `key` is no setting: how a saved or shown document is held to the ranges a
/// layer is.
pub(crate) fn analysis_range_problem(key: &str, value: f64) -> Option<String> {
    Key::named(key).and_then(|key| out_of_range(key.kind(), value))
}

/// One layer's source: what `config show` names it, and how an error describes it.
#[derive(Clone)]
struct Origin {
    layer: Layer,
    /// The flag's path, the variable or the file's name.
    name: String,
    /// How an error names it.
    stated_by: String,
}

/// A value a layer states for a key, checked.
#[derive(Clone, Copy)]
enum Stated {
    Number(f64),
    Count(u32),
}

/// Resolve every setting from `sources`.
///
/// # Errors
///
/// [`ConfigError`] naming the key and the layer of an unknown key, a wrong type or a value
/// out of range, of a malformed `--set`, or of a file that cannot be read or is not a
/// mapping; or naming the file `--config` or `ONEBUDGETSPEC_CONFIG` gives when it cannot be
/// read.
pub fn resolve(sources: &Sources) -> Result<Configuration, ConfigError> {
    resolve_layers(sources, Reading::Here)
}

/// Resolve the settings a repository's history is read by, wherever it is read: the
/// `analysis` its newest saved result states, `saved`, named `name`, stands as the project
/// layer, and the project file where the reader stands states no `analysis` (its
/// `repositories`, `provider` and `cache` still stand). A file `--config` or
/// `ONEBUDGETSPEC_CONFIG` names takes the user file's place for `analysis`. Flags and
/// variables stand as everywhere, covering every repository at once. A result stating no
/// `analysis` states nothing at the project layer, so the user file, then the default,
/// decide.
///
/// # Errors
///
/// As [`resolve`].
pub fn resolve_for_unit(
    sources: &Sources,
    saved: Option<&SavedAnalysis>,
    name: &str,
) -> Result<Configuration, ConfigError> {
    resolve_layers(
        sources,
        Reading::Unit(saved.cloned().unwrap_or_default(), name),
    )
}

/// Resolve every setting from `sources` with a saved result's `analysis` as the project
/// layer, named `name`, as a change's result is read wherever its comparison is made or
/// replayed: the flags, the variables and the user file stand as everywhere, and a file
/// `--config` or `ONEBUDGETSPEC_CONFIG` names still replaces both files, so the result's
/// `analysis` is then not read. A result stating no `analysis` states nothing at the
/// project layer.
///
/// # Errors
///
/// As [`resolve`].
pub fn resolve_for_result(
    sources: &Sources,
    result: Option<&SavedAnalysis>,
    name: &str,
) -> Result<Configuration, ConfigError> {
    resolve_layers(
        sources,
        Reading::Result(result.cloned().unwrap_or_default(), name),
    )
}

/// What the project layer is.
enum Reading<'a> {
    /// The project file where the reader stands, or the file named in place of both.
    Here,
    /// A change's saved result, unless a file is named in place of both.
    Result(SavedAnalysis, &'a str),
    /// A repository's newest saved result; a named file takes the user file's place.
    Unit(SavedAnalysis, &'a str),
}

fn resolve_layers(sources: &Sources, reading: Reading<'_>) -> Result<Configuration, ConfigError> {
    // Highest layer first, so the first to state a key wins.
    let mut stated = StatedKeys::default();
    stated_by_flags(sources, &mut stated)?;
    stated_by_environment(sources, &mut stated)?;
    let saved = stated_by_files(sources, &mut stated, reading)?;
    let pick = |key: Key| stated.analysis.iter().find(|(stated, _, _)| *stated == key);
    let number = |key: Key, default: f64| match pick(key) {
        Some((_, Stated::Number(value), origin)) => setting(*value, origin),
        _ => Setting {
            value: default,
            layer: Layer::Default,
            name: None,
        },
    };
    let count = |key: Key, default: u32| match pick(key) {
        Some((_, Stated::Count(value), origin)) => CountSetting {
            value: *value,
            layer: origin.layer,
            name: Some(origin.name.clone()),
        },
        _ => CountSetting {
            value: default,
            layer: Layer::Default,
            name: None,
        },
    };
    let defaults = history::AnalysisSettings::default();
    let checkpoints = checkpoints_of(&stated)?;
    // Each history key as the layer that stated it gives it, else its default.
    let shown = |index: usize| {
        let key = setup::KEYS[index];
        stated
            .sources
            .iter()
            .find(|(value, _)| value.key() == key)
            .map_or_else(
                || SourceSetting::default_at(index),
                |(value, origin)| SourceSetting::new(value, Some(origin)),
            )
    };
    Ok(Configuration {
        schema_version: SCHEMA_VERSION,
        analysis: Analysis {
            min_noise_ratio: number(Key::MinNoiseRatio, defaults.min_noise_ratio),
            confidence: number(Key::Confidence, defaults.confidence),
            min_measurements: count(Key::MinMeasurements, defaults.min_measurements),
            min_measurements_after: count(
                Key::MinMeasurementsAfter,
                defaults.min_measurements_after,
            ),
            noise_floor_percent: number(Key::NoiseFloorPercent, defaults.noise_floor_percent),
        },
        repositories: shown(0),
        provider: shown(1),
        cache: shown(2),
        saved,
        history: {
            let mut history = setup::setup(stated.sources.into_iter().map(|(value, _)| value));
            history.checkpoints = checkpoints.values();
            history
        },
        checkpoints,
    })
}

/// The `checkpoints` section the layers state, each key not stated at its default.
///
/// # Errors
///
/// [`ConfigError`] when `fold_limit` is below `every`, naming both keys and what stated each.
fn checkpoints_of(stated: &StatedKeys) -> Result<Checkpoints, ConfigError> {
    let mut checkpoints = Checkpoints::default();
    let mut stated_by = [None, None];
    for (key, value, origin) in &stated.checkpoints {
        let setting = CountSetting {
            value: *value,
            layer: origin.layer,
            name: Some(origin.name.clone()),
        };
        match key {
            CheckpointKey::Every => {
                checkpoints.every = setting;
                stated_by[0] = Some(origin.stated_by.clone());
            }
            CheckpointKey::FoldLimit => {
                checkpoints.fold_limit = setting;
                stated_by[1] = Some(origin.stated_by.clone());
            }
        }
    }
    if checkpoints.fold_limit.value < checkpoints.every.value {
        let [every_by, fold_limit_by] =
            stated_by.map(|by| by.unwrap_or_else(|| "the default".to_owned()));
        return Err(ConfigError {
            key: format!("{CHECKPOINTS}.fold_limit"),
            stated_by: format!(
                "{fold_limit_by} for {CHECKPOINTS}.fold_limit, and {every_by} for {CHECKPOINTS}.every"
            ),
            reason: format!(
                "{} is below {CHECKPOINTS}.every, {}; a reader folds at least the updates a repository writing a checkpoint every {} base pushes leaves after one",
                checkpoints.fold_limit.value, checkpoints.every.value, checkpoints.every.value
            ),
        });
    }
    Ok(checkpoints)
}

/// What the layers stated: each key, its checked value, and where it came from, the highest
/// layer's first.
#[derive(Default)]
struct StatedKeys {
    analysis: Vec<(Key, Stated, Origin)>,
    /// Each `checkpoints` key's count.
    checkpoints: Vec<(CheckpointKey, u32, Origin)>,
    /// Each source key's value, which names its own key.
    sources: Vec<(setup::Stated, Origin)>,
}

impl StatedKeys {
    /// What a lower layer, `lower`, states of the keys no saved run keeps (`checkpoints`,
    /// `repositories`, `provider` and `cache`), each key not already stated.
    fn add_unsaved(&mut self, lower: Self) {
        for (key, value, origin) in lower.checkpoints {
            if !self.checkpoints.iter().any(|(stated, _, _)| *stated == key) {
                self.checkpoints.push((key, value, origin));
            }
        }
        for (value, origin) in lower.sources {
            if !self
                .sources
                .iter()
                .any(|(stated, _)| stated.key() == value.key())
            {
                self.sources.push((value, origin));
            }
        }
    }
}

fn stated_by_flags(sources: &Sources, stated: &mut StatedKeys) -> Result<(), ConfigError> {
    // The last --set of a path wins, so the flags are read from the last.
    for (index, set) in sources.sets.iter().enumerate().rev() {
        let (path, text) = set.split_once('=').ok_or_else(|| ConfigError {
            key: set.clone(),
            stated_by: format!("the flag --set {set}"),
            reason: "is not PATH=VALUE".into(),
        })?;
        let origin = Origin {
            layer: Layer::Flag,
            name: path.to_owned(),
            stated_by: format!("the flag --set {path} (the {} --set)", ordinal(index + 1)),
        };
        let value = yaml_value(text, path, &origin)?;
        collect(&segments(path, &origin)?, value, &origin, stated)?;
    }
    Ok(())
}

fn stated_by_environment(sources: &Sources, stated: &mut StatedKeys) -> Result<(), ConfigError> {
    let mut variables: Vec<&(String, String)> = sources.environment.iter().collect();
    variables.sort();
    for (name, text) in variables {
        let Some(path) = configuration_path(name) else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        let origin = Origin {
            layer: Layer::Environment,
            name: name.clone(),
            stated_by: format!("the environment variable {name}"),
        };
        let value = yaml_value(text, &path, &origin)?;
        collect(&segments(&path, &origin)?, value, &origin, stated)?;
    }
    Ok(())
}

/// The keys the project and user files state, or the file named in place of both; and
/// what the project layer's file states, which a saved run keeps.
fn stated_by_files(
    sources: &Sources,
    stated: &mut StatedKeys,
    reading: Reading<'_>,
) -> Result<SavedAnalysis, ConfigError> {
    let named = sources
        .config_file
        .clone()
        .or_else(|| sources.variable(CONFIG_ENV).map(PathBuf::from));
    let named = match named {
        Some(path) => {
            let path = sources.working_directory.join(path);
            if !path.is_file() {
                return Err(ConfigError {
                    key: String::new(),
                    stated_by: format!("the configuration file {}", path.display()),
                    reason: "does not exist; name an existing file with --config or ONEBUDGETSPEC_CONFIG".into(),
                });
            }
            Some(path)
        }
        None => None,
    };
    let (result, files) = files_read(sources, reading, named);
    if let Some((analysis, name)) = &result {
        stated_by_result(analysis, name, stated);
    }
    let mut saved = result.map(|(analysis, _)| analysis).unwrap_or_default();
    for (analysis_layer, layer, path) in files {
        let origin = Origin {
            layer,
            name: path
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned()),
            stated_by: format!(
                "the {} file {}",
                if layer == Layer::Project {
                    "project"
                } else {
                    "user"
                },
                path.display()
            ),
        };
        let text = std::fs::read_to_string(&path).map_err(|error| ConfigError {
            key: String::new(),
            stated_by: origin.stated_by.clone(),
            reason: format!("cannot be read: {error}"),
        })?;
        let value = if text.trim().is_empty() {
            Value::Null
        } else {
            read_yaml(&text).map_err(|error| ConfigError {
                key: String::new(),
                stated_by: origin.stated_by.clone(),
                reason: format!("is not valid YAML: {error}"),
            })?
        };
        // Collected apart, so the project file's saved settings are all it states even
        // where a higher layer wins.
        let mut own = StatedKeys::default();
        match value {
            Value::Null => {}
            Value::Object(_) => collect(&[], value, &origin, &mut own)?,
            other => {
                return Err(ConfigError {
                    key: String::new(),
                    stated_by: origin.stated_by,
                    reason: format!("holds {} rather than a mapping of settings", kind(&other)),
                });
            }
        }
        let Some(analysis_layer) = analysis_layer else {
            own.analysis.clear();
            stated.add_unsaved(own);
            continue;
        };
        for (key, value, mut origin) in std::mem::take(&mut own.analysis) {
            if analysis_layer == Layer::Project && layer == Layer::Project {
                save(&mut saved, key, value);
            }
            origin.layer = analysis_layer;
            if !stated.analysis.iter().any(|(stated, _, _)| *stated == key) {
                stated.analysis.push((key, value, origin));
            }
        }
        stated.add_unsaved(own);
    }

    Ok(saved)
}

/// The saved result standing as the project layer, if any, and each file read: the layer
/// its `analysis` stands at (`None` where it is not read for `analysis`), the layer it is
/// named by, and its path.
fn files_read<'a>(
    sources: &Sources,
    reading: Reading<'a>,
    named: Option<PathBuf>,
) -> (Option<(SavedAnalysis, &'a str)>, Vec<FileLayer>) {
    let user_file = || {
        user_config_directory(sources)
            .map(|directory| directory.join(USER_FILE[0]).join(USER_FILE[1]))
            .filter(|path| path.is_file())
    };
    match reading {
        Reading::Here => (
            None,
            match named {
                Some(path) => vec![(Some(Layer::Project), Layer::Project, path)],
                None => [
                    project_file(&sources.working_directory)
                        .map(|path| (Some(Layer::Project), Layer::Project, path)),
                    user_file().map(|path| (Some(Layer::User), Layer::User, path)),
                ]
                .into_iter()
                .flatten()
                .collect(),
            },
        ),
        Reading::Result(analysis, name) => match named {
            Some(path) => (None, vec![(Some(Layer::Project), Layer::Project, path)]),
            None => (
                Some((analysis, name)),
                user_file()
                    .map(|path| (Some(Layer::User), Layer::User, path))
                    .into_iter()
                    .collect(),
            ),
        },
        Reading::Unit(analysis, name) => (
            Some((analysis, name)),
            match named {
                Some(path) => vec![(Some(Layer::User), Layer::Project, path)],
                None => [
                    project_file(&sources.working_directory)
                        .map(|path| (None, Layer::Project, path)),
                    user_file().map(|path| (Some(Layer::User), Layer::User, path)),
                ]
                .into_iter()
                .flatten()
                .collect(),
            },
        ),
    }
}

/// A file read for settings: the layer its `analysis` stands at, `None` where its
/// `analysis` is not read; the layer it is named by; and its path.
type FileLayer = (Option<Layer>, Layer, PathBuf);

/// The keys a saved result's `analysis`, named `name`, states at the project layer.
fn stated_by_result(analysis: &SavedAnalysis, name: &str, stated: &mut StatedKeys) {
    let origin = Origin {
        layer: Layer::Project,
        name: name.to_owned(),
        stated_by: format!("the saved result {name}"),
    };
    for (key, value) in saved_values(analysis) {
        if !stated.analysis.iter().any(|(stated, _, _)| *stated == key) {
            stated.analysis.push((key, value, origin.clone()));
        }
    }
}

/// Each key `analysis` states, with its value.
fn saved_values(analysis: &SavedAnalysis) -> Vec<(Key, Stated)> {
    [
        (
            Key::MinNoiseRatio,
            analysis.min_noise_ratio.map(Stated::Number),
        ),
        (Key::Confidence, analysis.confidence.map(Stated::Number)),
        (
            Key::MinMeasurements,
            analysis.min_measurements.map(Stated::Count),
        ),
        (
            Key::MinMeasurementsAfter,
            analysis.min_measurements_after.map(Stated::Count),
        ),
        (
            Key::NoiseFloorPercent,
            analysis.noise_floor_percent.map(Stated::Number),
        ),
    ]
    .into_iter()
    .filter_map(|(key, value)| value.map(|value| (key, value)))
    .collect()
}

fn setting(value: f64, origin: &Origin) -> Setting {
    Setting {
        value,
        layer: origin.layer,
        name: Some(origin.name.clone()),
    }
}

fn save(saved: &mut SavedAnalysis, key: Key, value: Stated) {
    let number = match value {
        Stated::Number(number) => Some(number),
        Stated::Count(_) => None,
    };
    let count = match value {
        Stated::Count(count) => Some(count),
        Stated::Number(_) => None,
    };
    match key {
        Key::MinNoiseRatio => saved.min_noise_ratio = number,
        Key::Confidence => saved.confidence = number,
        Key::MinMeasurements => saved.min_measurements = count,
        Key::MinMeasurementsAfter => saved.min_measurements_after = count,
        Key::NoiseFloorPercent => saved.noise_floor_percent = number,
    }
}

fn ordinal(position: usize) -> String {
    let suffix = match (position % 10, position % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{position}{suffix}")
}

/// The dotted path a variable encodes, or `None` for a variable that is not configuration:
/// one outside the prefix, one of [`NOT_CONFIGURATION`], or one whose name holds no `__`
/// and names no section.
fn configuration_path(name: &str) -> Option<String> {
    let rest = name.strip_prefix(ENV_PREFIX)?;
    if NOT_CONFIGURATION.contains(&name) || rest.is_empty() {
        return None;
    }
    let path = rest
        .split("__")
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(".");
    (rest.contains("__")
        || path == SECTION
        || path == CHECKPOINTS
        || setup::KEYS.contains(&path.as_str()))
    .then_some(path)
}

fn segments(path: &str, origin: &Origin) -> Result<Vec<String>, ConfigError> {
    let segments: Vec<String> = path.split('.').map(str::to_owned).collect();
    if segments.iter().any(String::is_empty) {
        return Err(ConfigError {
            key: path.to_owned(),
            stated_by: origin.stated_by.clone(),
            reason: "is not a dotted path of keys, such as analysis.min_noise_ratio".into(),
        });
    }
    Ok(segments)
}

fn yaml_value(text: &str, path: &str, origin: &Origin) -> Result<Value, ConfigError> {
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    read_yaml(text).map_err(|error| ConfigError {
        key: path.to_owned(),
        stated_by: origin.stated_by.clone(),
        reason: format!("{text:?} is not a YAML value: {error}"),
    })
}

/// Check `value`, stated at `path`, and add each key it states to `stated`, unless a higher
/// layer already stated it. A mapping merges key by key.
fn collect(
    path: &[String],
    value: Value,
    origin: &Origin,
    stated: &mut StatedKeys,
) -> Result<(), ConfigError> {
    let shown = path.join(".");
    let refuse = |reason: String| ConfigError {
        key: shown.clone(),
        stated_by: origin.stated_by.clone(),
        reason,
    };
    let nested = |key: String| {
        let mut nested = path.to_vec();
        nested.push(key);
        nested
    };
    match path {
        [] => {
            let Value::Object(fields) = value else {
                return Err(refuse(format!(
                    "holds {} rather than a mapping",
                    kind(&value)
                )));
            };
            fields
                .into_iter()
                .try_for_each(|(key, inner)| collect(&nested(key), inner, origin, stated))
        }
        [section] if section == SECTION || section == CHECKPOINTS => {
            let Value::Object(fields) = value else {
                return Err(refuse(format!(
                    "is {} rather than a mapping of its keys",
                    kind(&value)
                )));
            };
            fields
                .into_iter()
                .try_for_each(|(key, inner)| collect(&nested(key), inner, origin, stated))
        }
        [section, key] if section == SECTION => {
            let Some(key) = Key::named(key) else {
                return Err(unknown(&shown, origin));
            };
            let checked = check(&value, key.kind()).map_err(refuse)?;
            if !stated.analysis.iter().any(|(stated, _, _)| *stated == key) {
                stated.analysis.push((key, checked, origin.clone()));
            }
            Ok(())
        }
        [section, key] if section == CHECKPOINTS => {
            let Some(key) = CheckpointKey::named(key) else {
                return Err(unknown(&shown, origin));
            };
            let Stated::Count(count) = check(&value, Kind::AtLeastOne).map_err(refuse)? else {
                return Err(refuse("is not a whole number".into()));
            };
            if !stated
                .checkpoints
                .iter()
                .any(|(stated, _, _)| *stated == key)
            {
                stated.checkpoints.push((key, count, origin.clone()));
            }
            Ok(())
        }
        [key] if setup::KEYS.contains(&key.as_str()) => {
            let checked = setup::check(key, value).map_err(refuse)?;
            if !stated.sources.iter().any(|(stated, _)| stated.key() == key) {
                stated.sources.push((checked, origin.clone()));
            }
            Ok(())
        }
        _ => Err(unknown(&shown, origin)),
    }
}

fn unknown(path: &str, origin: &Origin) -> ConfigError {
    let keys: Vec<String> = Key::ALL
        .iter()
        .map(|key| format!("{SECTION}.{}", key.name()))
        .chain(
            CheckpointKey::ALL
                .iter()
                .map(|key| format!("{CHECKPOINTS}.{}", key.name())),
        )
        .chain(setup::KEYS.iter().map(|key| (*key).to_owned()))
        .collect();
    ConfigError {
        key: path.to_owned(),
        stated_by: origin.stated_by.clone(),
        reason: format!("is not a setting; the settings are {}", keys.join(", ")),
    }
}

fn check(value: &Value, rule: Kind) -> Result<Stated, String> {
    let Value::Number(number) = value else {
        return Err(format!(
            "is {} rather than {}",
            kind(value),
            match rule {
                Kind::Count | Kind::AtLeastOne => "a whole number",
                Kind::Positive | Kind::Probability => "a number",
            }
        ));
    };
    match rule {
        Kind::Count | Kind::AtLeastOne => {
            let count = number
                .as_u64()
                .ok_or_else(|| format!("is {number} rather than a whole number"))?;
            let count = u32::try_from(count).map_err(|_| format!("{count} is too large"))?;
            out_of_range(rule, f64::from(count)).map_or(Ok(Stated::Count(count)), Err)
        }
        // The YAML reader refuses a non-finite number, so every one here is finite.
        Kind::Positive | Kind::Probability => {
            let value = number.as_f64().unwrap_or(f64::NAN);
            out_of_range(rule, value).map_or(Ok(Stated::Number(value)), Err)
        }
    }
}

/// `text` as YAML, its errors on one line with no snippet of the input.
fn read_yaml(text: &str) -> Result<Value, serde_saphyr::Error> {
    let options = serde_saphyr::options! { with_snippet: false };
    serde_saphyr::from_str_with_options(text, options)
}

fn kind(value: &Value) -> &'static str {
    crate::measured::kind(value)
}

/// The nearest `onebudgetspec.yaml` from `directory` up.
fn project_file(directory: &Path) -> Option<PathBuf> {
    let directory = std::path::absolute(directory).unwrap_or_else(|_| directory.to_path_buf());
    directory
        .ancestors()
        .map(|ancestor| ancestor.join(PROJECT_FILE))
        .find(|path| path.is_file())
}

/// The user's configuration directory: `XDG_CONFIG_HOME` when it is an absolute path, on
/// every platform; else `%APPDATA%` on Windows, `$HOME/Library/Application Support` on
/// macOS and `$HOME/.config` elsewhere.
#[must_use]
pub fn user_config_directory(sources: &Sources) -> Option<PathBuf> {
    if let Some(xdg) = sources.variable("XDG_CONFIG_HOME").map(PathBuf::from)
        && xdg.is_absolute()
    {
        return Some(xdg);
    }
    if cfg!(windows) {
        return sources.variable("APPDATA").map(PathBuf::from);
    }
    let home = PathBuf::from(sources.variable("HOME")?);
    Some(if cfg!(target_os = "macos") {
        home.join("Library").join("Application Support")
    } else {
        home.join(".config")
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::Value;

    use super::{CHECKPOINTS, CheckpointKey, Configuration, Key, SECTION, Sources, resolve, setup};
    use crate::history::HistorySetup;

    /// Every key `resolve` accepts, by its dotted path.
    fn accepted() -> BTreeSet<String> {
        Key::ALL
            .iter()
            .map(|key| format!("{SECTION}.{}", key.name()))
            .chain(
                CheckpointKey::ALL
                    .iter()
                    .map(|key| format!("{CHECKPOINTS}.{}", key.name())),
            )
            .chain(setup::KEYS.iter().map(|key| (*key).to_owned()))
            .collect()
    }

    /// `config show` prints every setting the configuration accepts, in its JSON and its
    /// text, each with its value and where it came from, and nothing else: a key added to
    /// what is accepted and left out of what is shown fails here.
    #[test]
    fn config_show_shows_every_setting_the_configuration_accepts() {
        let directory = std::env::temp_dir();
        let shown = resolve(&Sources::new(&directory)).expect("resolved");
        let json = serde_json::to_value(&shown).expect("JSON");
        let mut in_json = BTreeSet::new();
        for (key, value) in json.as_object().expect("an object") {
            match (key.as_str(), value) {
                ("schema_version", _) => {}
                (SECTION | CHECKPOINTS, Value::Object(section)) => {
                    for (inner, setting) in section {
                        assert!(setting.get("layer").is_some(), "{inner} names its layer");
                        in_json.insert(format!("{key}.{inner}"));
                    }
                }
                (key, setting) => {
                    assert!(
                        setting.get("value").is_some() && setting.get("layer").is_some(),
                        "{key} shows its value and layer: {setting}"
                    );
                    in_json.insert(key.to_owned());
                }
            }
        }
        assert_eq!(in_json, accepted(), "the JSON shows every setting");
        let in_text: BTreeSet<String> = shown
            .render_text()
            .lines()
            .map(|line| line.split(" = ").next().unwrap_or_default().to_owned())
            .collect();
        assert_eq!(in_text, accepted(), "the text shows every setting");
        // Every history setting is one of the keys, in their order.
        let keys: Vec<&str> = HistorySetup::default()
            .stated()
            .iter()
            .map(setup::Stated::key)
            .collect();
        assert_eq!(keys, setup::KEYS);
        // What is shown reads back as what was resolved.
        let read: Configuration = serde_json::from_value(json).expect("read back");
        assert_eq!(read.history(), shown.history());
    }
}
