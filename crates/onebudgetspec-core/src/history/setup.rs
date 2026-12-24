//! Where history comes from, as the configuration states it: the `repositories` whose
//! history is read and where each one's measurements are saved, the `provider` program that
//! answers version control and CI questions, the `cache` every program of a host shares, and
//! the `checkpoints` a base branch's history is read from. Each default is declared here.

use std::num::NonZeroU32;
use std::path::PathBuf;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::Deserialize;
use serde_json::{Value, json};

use super::cache::Program;
use super::provider::DEFAULT_PROVIDER;

/// The base branch a repository's history follows when its entry names none.
pub const DEFAULT_BASE_REF: &str = "main";
/// The artifact holding the compact history, saved for each base commit.
pub const DEFAULT_HISTORY_ARTIFACT: &str = "budget-history";
/// The artifact holding each run's results and the 20-commit file.
pub const DEFAULT_RESULTS_ARTIFACT: &str = "budget-results";
/// How many base pushes apart a repository writes a checkpoint, `checkpoints.every`.
pub const DEFAULT_CHECKPOINT_EVERY: u32 = 20;
/// The most updates after its newest checkpoint a reader folds, `checkpoints.fold_limit`.
pub const DEFAULT_FOLD_LIMIT: u32 = 40;

/// How a base branch's history is saved and read as checkpoints and the updates after them.
/// Its `fold_limit` is never below its `every`, so a repository writing checkpoints at its
/// interval never has more updates after its newest checkpoint than its readers fold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointSetup {
    every: NonZeroU32,
    fold_limit: NonZeroU32,
}

impl CheckpointSetup {
    /// A checkpoint every `every` base pushes, read by folding at most `fold_limit` after the
    /// newest; `None` where `fold_limit` is below `every`.
    #[must_use]
    pub fn new(every: NonZeroU32, fold_limit: NonZeroU32) -> Option<Self> {
        (fold_limit >= every).then_some(Self { every, fold_limit })
    }

    /// How many base pushes apart a checkpoint is written; what the action decides by.
    #[must_use]
    pub fn every(&self) -> NonZeroU32 {
        self.every
    }

    /// The most updates after the newest checkpoint a reader folds; past it the unit's
    /// history is unavailable until the next checkpoint.
    #[must_use]
    pub fn fold_limit(&self) -> NonZeroU32 {
        self.fold_limit
    }
}

impl Default for CheckpointSetup {
    fn default() -> Self {
        Self {
            every: NonZeroU32::new(DEFAULT_CHECKPOINT_EVERY).unwrap_or(NonZeroU32::MIN),
            fold_limit: NonZeroU32::new(DEFAULT_FOLD_LIMIT).unwrap_or(NonZeroU32::MIN),
        }
    }
}

// llmlint: ignore-block[invalid_states_unrepresentable] A repository, a branch, an artifact and a folder are whatever the provider, the saved runs and the host name them, opaque to this library; the configuration refuses an empty one, and `refresh`, `held` and `change_result` refuse a unit naming one before asking anything.
/// Where a repository's measurements are saved.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Measurements {
    /// By its CI, as two artifacts the provider lists and downloads.
    Ci {
        /// The artifact of compact histories, one per base commit.
        history: String,
        /// The artifact of each run's results.
        artifact: String,
    },
    /// In a folder on one quiet host, which `check --record` appends to.
    Folder {
        /// The folder.
        path: PathBuf,
    },
}

impl Default for Measurements {
    fn default() -> Self {
        Self::Ci {
            history: DEFAULT_HISTORY_ARTIFACT.into(),
            artifact: DEFAULT_RESULTS_ARTIFACT.into(),
        }
    }
}

/// One repository whose history is read: a *unit*.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    /// The repository, as its saved runs name it.
    pub repository: String,
    /// Its base branch.
    pub base_ref: String,
    /// Where its measurements are saved.
    pub measurements: Measurements,
}
// llmlint: ignore-end[invalid_states_unrepresentable]

impl Unit {
    /// Why this unit names nothing a provider can be asked about: an empty repository,
    /// branch, artifact or folder; `None` when it names each.
    #[must_use]
    pub fn problem(&self) -> Option<String> {
        let empty = |text: &str| text.trim().is_empty();
        if empty(&self.repository) {
            return Some("a unit names an empty repository".into());
        }
        if empty(&self.base_ref) {
            return Some(format!("{} names an empty base branch", self.repository));
        }
        match &self.measurements {
            Measurements::Ci { history, artifact } if empty(history) || empty(artifact) => {
                Some(format!("{} names an empty artifact", self.repository))
            }
            Measurements::Folder { path } if path.as_os_str().is_empty() => {
                Some(format!("{} names an empty folder", self.repository))
            }
            _ => None,
        }
    }

    /// `repository`, on [`DEFAULT_BASE_REF`], its measurements saved by its CI.
    #[must_use]
    pub fn new(repository: impl Into<String>) -> Self {
        Self {
            repository: repository.into(),
            base_ref: DEFAULT_BASE_REF.into(),
            measurements: Measurements::default(),
        }
    }

    /// This unit on `base_ref`.
    #[must_use]
    pub fn on(mut self, base_ref: impl Into<String>) -> Self {
        self.base_ref = base_ref.into();
        self
    }

    /// This unit with its measurements saved in `measurements`.
    #[must_use]
    pub fn measured(mut self, measurements: Measurements) -> Self {
        self.measurements = measurements;
        self
    }
}

/// Which cache the programs of a host share.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum CacheChoice {
    /// One directory per host and user.
    #[default]
    Host,
    /// A program speaking the cache protocol.
    Program {
        /// The program and its arguments.
        command: Program,
    },
}

/// Where history comes from.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistorySetup {
    /// The repositories read; empty for the repository of the working directory alone.
    pub repositories: Vec<Unit>,
    /// The program that answers version control and CI questions, and its arguments.
    pub provider: Program,
    /// The cache.
    pub cache: CacheChoice,
    /// How checkpoints are written and read.
    pub checkpoints: CheckpointSetup,
}

impl Default for HistorySetup {
    fn default() -> Self {
        Self {
            repositories: Vec::new(),
            provider: Program::named(DEFAULT_PROVIDER),
            cache: CacheChoice::Host,
            checkpoints: CheckpointSetup::default(),
        }
    }
}

// The documents below are what `check` reads each key's value as, and what the `config-show`
// schema states a shown value to be: one source for both. Beyond them `check` refuses a
// repository named twice, which a schema cannot state.

/// One repository whose history is read: `{repository, base_ref?, measurements?}`, no
/// repository named twice.
#[derive(Deserialize, JsonSchema)]
#[schemars(rename = "Repository")]
#[serde(deny_unknown_fields)]
pub(crate) struct UnitDocument {
    /// The repository, as the provider names it; never blank.
    #[schemars(schema_with = "non_blank")]
    repository: String,
    /// The base branch its history follows; never blank, `main` when absent.
    #[serde(default)]
    #[schemars(schema_with = "optional_non_blank")]
    base_ref: Option<String>,
    /// Where its measurements are saved; by CI when absent.
    #[serde(default)]
    measurements: Option<MeasurementsDocument>,
}

/// Where a repository's measurements are saved.
#[derive(Deserialize, JsonSchema)]
#[schemars(rename = "Measurements")]
#[serde(tag = "from", rename_all = "snake_case", deny_unknown_fields)]
enum MeasurementsDocument {
    /// By its CI, as two artifacts.
    Ci {
        /// The artifact of compact histories; never blank.
        #[serde(default)]
        #[schemars(schema_with = "optional_non_blank")]
        history: Option<String>,
        /// The artifact of each run's results; never blank.
        #[serde(default)]
        #[schemars(schema_with = "optional_non_blank")]
        artifact: Option<String>,
    },
    /// In a folder on one host.
    Folder {
        /// The folder; never empty.
        #[schemars(length(min = 1))]
        path: PathBuf,
    },
}

/// `{from: host}` or `{command: [...]}`, and nothing else.
#[derive(Deserialize, JsonSchema)]
#[schemars(rename = "Cache")]
#[serde(untagged)]
pub(crate) enum CacheDocument {
    /// The directory every program of the host shares.
    Host(HostDocument),
    /// A program speaking the cache protocol.
    Program(ProgramDocument),
}

/// `{from: host}`.
#[derive(Deserialize, JsonSchema)]
#[schemars(rename = "HostCache")]
#[serde(deny_unknown_fields)]
pub(crate) struct HostDocument {
    #[serde(rename = "from")]
    _from: HostOnly,
}

/// `{command: [program, ...]}`.
#[derive(Deserialize, JsonSchema)]
#[schemars(rename = "ProgramCache")]
#[serde(deny_unknown_fields)]
pub(crate) struct ProgramDocument {
    command: Argv,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum HostOnly {
    Host,
}

/// A program and its arguments: a list whose first item names the program.
#[derive(Deserialize, JsonSchema)]
#[schemars(rename = "Command")]
#[serde(transparent)]
pub(crate) struct Argv(#[schemars(schema_with = "argv")] Vec<String>);

/// What `repositories` is read as.
#[derive(Deserialize, JsonSchema)]
#[schemars(rename = "Repositories")]
#[serde(transparent)]
pub(crate) struct RepositoriesDocument(Vec<UnitDocument>);

fn non_blank(_: &mut SchemaGenerator) -> Schema {
    json_schema!({"type": "string", "pattern": "\\S"})
}

fn optional_non_blank(_: &mut SchemaGenerator) -> Schema {
    json_schema!({"type": ["string", "null"], "pattern": "\\S"})
}

fn argv(_: &mut SchemaGenerator) -> Schema {
    json_schema!({
        "type": "array",
        "items": {"type": "string"},
        "prefixItems": [{"type": "string", "pattern": "\\S"}],
        "minItems": 1
    })
}

/// One checked value of a key of this section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Stated {
    Repositories(Vec<Unit>),
    Provider(Program),
    Cache(CacheChoice),
}

impl Stated {
    /// The top-level key this value is stated for, one of [`KEYS`].
    pub(crate) const fn key(&self) -> &'static str {
        match self {
            Self::Repositories(_) => "repositories",
            Self::Provider(_) => "provider",
            Self::Cache(_) => "cache",
        }
    }
}

impl Stated {
    /// This value as a settings file states it, every default written out: what `config
    /// show` prints, and what [`check`] reads back as this value.
    pub(crate) fn shown(&self) -> Value {
        let program = |command: &Program| {
            std::iter::once(command.program())
                .chain(command.arguments().iter().map(String::as_str))
                .map(str::to_owned)
                .collect::<Vec<String>>()
        };
        match self {
            Self::Repositories(units) => Value::Array(
                units
                    .iter()
                    .map(|unit| {
                        let measurements = match &unit.measurements {
                            Measurements::Ci { history, artifact } => {
                                json!({"from": "ci", "history": history, "artifact": artifact})
                            }
                            Measurements::Folder { path } => {
                                json!({"from": "folder", "path": path.to_string_lossy()})
                            }
                        };
                        json!({
                            "repository": unit.repository,
                            "base_ref": unit.base_ref,
                            "measurements": measurements,
                        })
                    })
                    .collect(),
            ),
            Self::Provider(command) => json!(program(command)),
            Self::Cache(CacheChoice::Host) => json!({"from": "host"}),
            Self::Cache(CacheChoice::Program { command }) => json!({"command": program(command)}),
        }
    }
}

impl HistorySetup {
    /// Each key's value, in [`KEYS`] order.
    pub(crate) fn stated(&self) -> [Stated; 3] {
        [
            Stated::Repositories(self.repositories.clone()),
            Stated::Provider(self.provider.clone()),
            Stated::Cache(self.cache.clone()),
        ]
    }
}

/// Check `value`, stated for the top-level key `key`; why it is refused otherwise.
pub(crate) fn check(key: &str, value: Value) -> Result<Stated, String> {
    let non_empty = |text: &str| !text.trim().is_empty();
    match key {
        "repositories" => {
            let RepositoriesDocument(documents) =
                serde_json::from_value(value).map_err(|error| {
                    format!("is not a list of {{repository, base_ref?, measurements?}}: {error}")
                })?;
            let mut units = Vec::with_capacity(documents.len());
            for document in documents {
                if !non_empty(&document.repository) {
                    return Err("names a repository that is empty".into());
                }
                let measurements = match document.measurements {
                    None => Measurements::default(),
                    Some(MeasurementsDocument::Ci { history, artifact }) => {
                        let history = history.unwrap_or_else(|| DEFAULT_HISTORY_ARTIFACT.into());
                        let artifact = artifact.unwrap_or_else(|| DEFAULT_RESULTS_ARTIFACT.into());
                        if !non_empty(&history) || !non_empty(&artifact) {
                            return Err(format!(
                                "names an empty artifact for {}",
                                document.repository
                            ));
                        }
                        Measurements::Ci { history, artifact }
                    }
                    Some(MeasurementsDocument::Folder { path }) => {
                        if path.as_os_str().is_empty() {
                            return Err(format!(
                                "names an empty folder for {}",
                                document.repository
                            ));
                        }
                        Measurements::Folder { path }
                    }
                };
                let base_ref = document.base_ref.unwrap_or_else(|| DEFAULT_BASE_REF.into());
                if !non_empty(&base_ref) {
                    return Err(format!(
                        "names an empty base_ref for {}",
                        document.repository
                    ));
                }
                if units
                    .iter()
                    .any(|unit: &Unit| unit.repository == document.repository)
                {
                    return Err(format!("names {} twice", document.repository));
                }
                units.push(Unit {
                    repository: document.repository,
                    base_ref,
                    measurements,
                });
            }
            Ok(Stated::Repositories(units))
        }
        "provider" => {
            let Argv(command) = serde_json::from_value(value).map_err(|error| {
                format!("is not a list of a program and its arguments: {error}")
            })?;
            Program::new(command).map(Stated::Provider).ok_or_else(|| {
                "names no program; give a list such as [onebudgetspec-provider]".into()
            })
        }
        "cache" => {
            let neither = || "is neither {from: host} nor {command: [program, ...]}".to_owned();
            let document: CacheDocument = serde_json::from_value(value).map_err(|_| neither())?;
            match document {
                CacheDocument::Host(_) => Ok(Stated::Cache(CacheChoice::Host)),
                CacheDocument::Program(ProgramDocument {
                    command: Argv(command),
                }) => Program::new(command)
                    .map(|command| Stated::Cache(CacheChoice::Program { command }))
                    .ok_or_else(|| "names no program in its command".into()),
            }
        }
        _ => Err("is not a setting".into()),
    }
}

/// The section's keys, in the order `config show` would print them.
pub(crate) const KEYS: [&str; 3] = ["repositories", "provider", "cache"];

/// The setup the stated values give, each key not stated at its default.
pub(crate) fn setup(stated: impl IntoIterator<Item = Stated>) -> HistorySetup {
    let mut setup = HistorySetup::default();
    for value in stated {
        match value {
            Stated::Repositories(units) => setup.repositories = units,
            Stated::Provider(command) => setup.provider = command,
            Stated::Cache(cache) => setup.cache = cache,
        }
    }
    setup
}
