//! Where history comes from, as the configuration states it: the `repositories` whose
//! history is read and where each one's measurements are saved, the `provider` program that
//! answers version control and CI questions, and the `cache` every program of a host shares.
//!
//! ```yaml
//! repositories:                       # default: the repository of the working directory
//!   - repository: github.com/owner/name
//!     base_ref: main                  # default main
//!     measurements: {from: ci, history: budget-history, artifact: budget-results}   # the default
//!   # measurements: {from: folder, path: /srv/budget-results} # a single quiet host
//! provider: [onebudgetspec-provider]
//! cache: {from: host}                 # the default; or {command: [my-cache, --flag]}
//! ```

use std::path::PathBuf;

use serde::Deserialize;
use serde_json::Value;

use super::provider::DEFAULT_PROVIDER;

/// The base branch a repository's history follows when its entry names none.
pub const DEFAULT_BASE_REF: &str = "main";
/// The artifact holding the compact history, saved for each base commit.
pub const DEFAULT_HISTORY_ARTIFACT: &str = "budget-history";
/// The artifact holding each run's results and the 20-commit file.
pub const DEFAULT_RESULTS_ARTIFACT: &str = "budget-results";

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

impl Unit {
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
        command: Vec<String>,
    },
}

/// Where history comes from.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistorySetup {
    /// The repositories read; empty for the repository of the working directory alone.
    pub repositories: Vec<Unit>,
    /// The program that answers version control and CI questions, and its arguments.
    pub provider: Vec<String>,
    /// The cache.
    pub cache: CacheChoice,
}

impl Default for HistorySetup {
    fn default() -> Self {
        Self {
            repositories: Vec::new(),
            provider: vec![DEFAULT_PROVIDER.into()],
            cache: CacheChoice::Host,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UnitDocument {
    repository: String,
    #[serde(default)]
    base_ref: Option<String>,
    #[serde(default)]
    measurements: Option<MeasurementsDocument>,
}

#[derive(Deserialize)]
#[serde(tag = "from", rename_all = "snake_case", deny_unknown_fields)]
enum MeasurementsDocument {
    Ci {
        #[serde(default)]
        history: Option<String>,
        #[serde(default)]
        artifact: Option<String>,
    },
    Folder {
        path: PathBuf,
    },
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CacheDocument {
    From { from: HostOnly },
    Command { command: Vec<String> },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum HostOnly {
    Host,
}

/// One checked value of a key of this section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Stated {
    Repositories(Vec<Unit>),
    Provider(Vec<String>),
    Cache(CacheChoice),
}

/// Check `value`, stated for the top-level key `key`; why it is refused otherwise.
pub(crate) fn check(key: &str, value: Value) -> Result<Stated, String> {
    let non_empty = |text: &str| !text.trim().is_empty();
    match key {
        "repositories" => {
            let documents: Vec<UnitDocument> = serde_json::from_value(value).map_err(|error| {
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
            let command: Vec<String> = serde_json::from_value(value).map_err(|error| {
                format!("is not a list of a program and its arguments: {error}")
            })?;
            if command.first().is_none_or(|program| !non_empty(program)) {
                return Err(
                    "names no program; give a list such as [onebudgetspec-provider]".into(),
                );
            }
            Ok(Stated::Provider(command))
        }
        "cache" => {
            let document: CacheDocument = serde_json::from_value(value)
                .map_err(|_| "is neither {from: host} nor {command: [program, ...]}".to_owned())?;
            Ok(Stated::Cache(match document {
                CacheDocument::From {
                    from: HostOnly::Host,
                } => CacheChoice::Host,
                CacheDocument::Command { command } => {
                    if command.first().is_none_or(|program| !non_empty(program)) {
                        return Err("names no program in its command".into());
                    }
                    CacheChoice::Program { command }
                }
            }))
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
