//! The cache every program of a host shares: [`Cache`], what a cache must do, the host
//! directory ([`HostCache`]) that is the default, and a program speaking the same thing
//! ([`ProgramCache`]).
//!
//! Keys and values mean nothing to a cache. A *claim* on a key says that one program is
//! fetching what belongs under it, so that every other one waits for it rather than asking
//! again; it lasts [`CLAIM_SECONDS`] unless its holder renews it. A cache that offers no
//! claims is used without them: every answer stays right, and two programs may fetch the
//! same thing twice.

use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How long a claim lasts unless its holder renews it.
pub const CLAIM_SECONDS: u64 = 15;
/// The variable naming the host cache's directory in place of the default.
pub const CACHE_DIR_ENV: &str = "ONEBUDGETSPEC_CACHE_DIR";
/// The version of the host directory's own layout, the name of its one subdirectory.
pub const HOST_LAYOUT: &str = "layout-1";

/// What a request for a claim was answered.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimState {
    /// The claim is the asker's, by this mark, which renews and releases it.
    Granted {
        /// The mark of the claim.
        claim: Mark,
    },
    /// Another holds it.
    Held,
    /// The cache offers no claims.
    Unsupported,
}

/// The mark a claim is granted by, which renews and releases it: never empty, also when
/// read back from a file or an answer.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Mark(String);

impl TryFrom<String> for Mark {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Self::new(text).ok_or("a claim's mark is never empty")
    }
}

impl From<Mark> for String {
    fn from(mark: Mark) -> Self {
        mark.0
    }
}

impl Mark {
    /// The mark `text`; `None` when it is empty.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Option<Self> {
        let text = text.into();
        (!text.is_empty()).then_some(Self(text))
    }

    /// The mark as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Why a cache could not answer.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheError {
    /// What went wrong, naming the cache.
    pub reason: String,
}

impl CacheError {
    /// An error saying `reason`.
    #[must_use]
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

impl fmt::Display for CacheError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.reason)
    }
}

impl std::error::Error for CacheError {}

/// A store of values by key, shared by the programs of a host.
///
/// Only [`Cache::get`] and [`Cache::put`] are required; unless a cache offers claims,
/// [`Cache::claim`] answers [`ClaimState::Unsupported`] and [`Cache::release`] does nothing.
pub trait Cache: Send + Sync {
    /// The value held under `key`, or `None` when it holds none.
    ///
    /// # Errors
    /// When the cache cannot be asked.
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, CacheError>;

    /// Hold `value` under `key`, in place of any value before.
    ///
    /// # Errors
    /// When the cache cannot be asked or cannot keep it.
    fn put(&self, key: &str, value: &[u8]) -> Result<(), CacheError>;

    /// Claim `key` for `seconds`; given the mark of a claim the asker holds, keep it for
    /// `seconds` more.
    ///
    /// # Errors
    /// When the cache cannot be asked; the claim is then gone without.
    fn claim(
        &self,
        key: &str,
        seconds: u64,
        claim: Option<&Mark>,
    ) -> Result<ClaimState, CacheError> {
        let _ = (key, seconds, claim);
        Ok(ClaimState::Unsupported)
    }

    /// Give up the claim `claim` on `key`.
    ///
    /// # Errors
    /// When the cache cannot be asked; the claim then runs out on its own.
    fn release(&self, key: &str, claim: &Mark) -> Result<(), CacheError> {
        let _ = (key, claim);
        Ok(())
    }

    /// The value held under `key`, opened to be read a part at a time, or `None` when it
    /// holds none. Every part read is of the value as it was opened, whatever is put
    /// under `key` meanwhile. Unless a cache reads parts of its own, the value is got
    /// whole with [`Cache::get`] and its parts read from memory.
    ///
    /// # Errors
    /// When the cache cannot be asked.
    fn open(&self, key: &str) -> Result<Option<Box<dyn CachedValue>>, CacheError> {
        Ok(self
            .get(key)?
            .map(|bytes| Box::new(InMemory(bytes)) as Box<dyn CachedValue>))
    }
}

/// A value [`Cache::open`] opened, read a part at a time.
pub trait CachedValue: Send + Sync {
    /// How many bytes it holds.
    fn size(&self) -> u64;

    /// Fill `buffer` with its bytes from `offset` on.
    ///
    /// # Errors
    /// When they cannot be read, or run past its end.
    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Result<(), CacheError>;
}

/// `bytes`, as a value opened to be read a part at a time.
#[cfg(any(test, feature = "testing"))]
pub(crate) fn in_memory(bytes: Vec<u8>) -> Box<dyn CachedValue> {
    Box::new(InMemory(bytes))
}

/// A value got whole, its parts read from memory.
struct InMemory(Vec<u8>);

impl CachedValue for InMemory {
    fn size(&self) -> u64 {
        self.0.len() as u64
    }

    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Result<(), CacheError> {
        let part = usize::try_from(offset)
            .ok()
            .and_then(|start| self.0.get(start..start.checked_add(buffer.len())?))
            .ok_or_else(|| CacheError::new("a part past the end of a cached value"))?;
        buffer.copy_from_slice(part);
        Ok(())
    }
}

/// A value of the host cache: its file, held open, so that a value put meanwhile, which
/// replaces the file, leaves what is read of this one whole.
struct OpenFile {
    file: File,
    size: u64,
    path: PathBuf,
}

impl CachedValue for OpenFile {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Result<(), CacheError> {
        let past = || CacheError::new(format!("{} is shorter than it was", self.path.display()));
        if offset
            .checked_add(buffer.len() as u64)
            .is_none_or(|end| end > self.size)
        {
            return Err(past());
        }
        read_exact_at(&self.file, buffer, offset).map_err(|error| {
            CacheError::new(format!("{} cannot be read: {error}", self.path.display()))
        })
    }
}

#[cfg(unix)]
fn read_exact_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buffer, offset)
}

#[cfg(windows)]
fn read_exact_at(file: &File, mut buffer: &mut [u8], mut offset: u64) -> io::Result<()> {
    while !buffer.is_empty() {
        match std::os::windows::fs::FileExt::seek_read(file, buffer, offset) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(read) => {
                buffer = &mut std::mem::take(&mut buffer)[read..];
                offset += read as u64;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// The default cache: one directory per host and user, shared by every program that uses
/// the library, its writes atomic. A claim is an operating system lock on a file beside the
/// value, so it ends the moment its holder ends, however it ends; a stamp beside the lock
/// says until when it holds, and a holder that stops renewing it loses it once that has
/// passed.
#[derive(Debug)]
pub struct HostCache {
    directory: PathBuf,
    locks: Mutex<HashMap<Mark, File>>,
}

/// The stamp beside a host claim's lock.
#[derive(Serialize, Deserialize)]
struct Stamp {
    claim: Mark,
    expires_at: DateTime<Utc>,
    /// Whether its holder holds the lock too; one that took a lapsed claim does not, so the
    /// stamp alone keeps the claim when the lock's first holder lets it go.
    #[serde(default = "holds_lock")]
    locked: bool,
}

/// A stamp written before it said is its lock holder's.
const fn holds_lock() -> bool {
    true
}

impl HostCache {
    /// The cache kept in `directory`, created when first written.
    #[must_use]
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            locks: Mutex::new(HashMap::new()),
        }
    }

    /// Its directory.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// The default directory under `environment`: [`CACHE_DIR_ENV`] when set, else
    /// `onebudgetspec` in the user's cache directory (`XDG_CACHE_HOME` when it is an
    /// absolute path; else `%LOCALAPPDATA%` on Windows, `$HOME/Library/Caches` on macOS and
    /// `$HOME/.cache` elsewhere). `None` when the environment names none of them.
    #[must_use]
    pub fn default_directory(environment: &[(String, String)]) -> Option<PathBuf> {
        let variable = |name: &str| {
            environment
                .iter()
                .rev()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
                .filter(|value| !value.is_empty())
        };
        if let Some(directory) = variable(CACHE_DIR_ENV) {
            return Some(PathBuf::from(directory));
        }
        let user = if let Some(xdg) = variable("XDG_CACHE_HOME").map(PathBuf::from)
            && xdg.is_absolute()
        {
            xdg
        } else if cfg!(windows) {
            PathBuf::from(variable("LOCALAPPDATA")?)
        } else if cfg!(target_os = "macos") {
            PathBuf::from(variable("HOME")?)
                .join("Library")
                .join("Caches")
        } else {
            PathBuf::from(variable("HOME")?).join(".cache")
        };
        Some(user.join("onebudgetspec"))
    }

    fn value_path(&self, key: &str) -> PathBuf {
        self.directory
            .join(HOST_LAYOUT)
            .join("values")
            .join(file_name(key))
    }

    fn claim_paths(&self, key: &str) -> (PathBuf, PathBuf) {
        let claims = self.directory.join(HOST_LAYOUT).join("claims");
        let name = file_name(key);
        (
            claims.join(format!("{name}.lock")),
            claims.join(format!("{name}.claim")),
        )
    }

    fn held(&self) -> std::sync::MutexGuard<'_, HashMap<Mark, File>> {
        self.locks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn stamp(path: &Path) -> Option<Stamp> {
        serde_json::from_slice(&fs::read(path).ok()?).ok()
    }

    /// Take the claim from a holder that is alive but stopped renewing it, once its stamp
    /// has run out; whether it was taken. Its holder keeps the claim while it renews the
    /// stamp, and a missing stamp is a holder that has only just taken the lock. Takers go
    /// one at a time, under a lock of their own, so two never both take it.
    fn take_lapsed(
        &self,
        lock_path: &Path,
        stamp_path: &Path,
        claim: &Mark,
        seconds: u64,
    ) -> Result<bool, CacheError> {
        let taking = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock_path.with_extension("take"))
            .map_err(|error| self.failed(&error))?;
        match taking.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Ok(false),
            Err(fs::TryLockError::Error(error)) => return Err(self.failed(&error)),
        }
        let lapsed = Self::stamp(stamp_path).is_some_and(|stamp| stamp.expires_at < Utc::now());
        if lapsed {
            self.write_stamp(stamp_path, claim, seconds, false)?;
        }
        Ok(lapsed)
    }

    fn write_stamp(
        &self,
        path: &Path,
        claim: &Mark,
        seconds: u64,
        locked: bool,
    ) -> Result<(), CacheError> {
        let expires_at = i64::try_from(seconds)
            .ok()
            .and_then(Duration::try_seconds)
            .and_then(|lasting| Utc::now().checked_add_signed(lasting))
            .ok_or_else(|| CacheError::new(format!("a claim of {seconds} seconds is too long")))?;
        let stamp = Stamp {
            claim: claim.clone(),
            expires_at,
            locked,
        };
        let bytes = serde_json::to_vec(&stamp).map_err(|error| self.failed(&error))?;
        write_atomically(path, &bytes).map_err(|error| self.failed(&error))
    }

    fn failed(&self, error: &dyn fmt::Display) -> CacheError {
        CacheError::new(format!(
            "the cache directory {} cannot be written: {error}",
            self.directory.display()
        ))
    }
}

impl Cache for HostCache {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, CacheError> {
        // A file that cannot be read is fetched again, never an error.
        Ok(fs::read(self.value_path(key)).ok())
    }

    fn put(&self, key: &str, value: &[u8]) -> Result<(), CacheError> {
        write_atomically(&self.value_path(key), value).map_err(|error| self.failed(&error))
    }

    fn open(&self, key: &str) -> Result<Option<Box<dyn CachedValue>>, CacheError> {
        // A file that cannot be opened is fetched again, never an error, as for `get`.
        let path = self.value_path(key);
        let Ok(file) = File::open(&path) else {
            return Ok(None);
        };
        let Ok(metadata) = file.metadata() else {
            return Ok(None);
        };
        Ok(Some(Box::new(OpenFile {
            file,
            size: metadata.len(),
            path,
        })))
    }

    fn claim(
        &self,
        key: &str,
        seconds: u64,
        claim: Option<&Mark>,
    ) -> Result<ClaimState, CacheError> {
        let (lock_path, stamp_path) = self.claim_paths(key);
        if let Some(claim) = claim {
            // A renewal: kept only while the stamp is still this holder's.
            let ours = Self::stamp(&stamp_path).is_some_and(|stamp| stamp.claim == *claim);
            if !ours {
                return Ok(ClaimState::Held);
            }
            let locked = self.held().contains_key(claim);
            self.write_stamp(&stamp_path, claim, seconds, locked)?;
            return Ok(ClaimState::Granted {
                claim: claim.clone(),
            });
        }
        if let Some(parent) = lock_path.parent() {
            fs::create_dir_all(parent).map_err(|error| self.failed(&error))?;
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .map_err(|error| self.failed(&error))?;
        let taken = match file.try_lock() {
            Ok(()) => true,
            Err(fs::TryLockError::WouldBlock) => false,
            Err(fs::TryLockError::Error(error)) => return Err(self.failed(&error)),
        };
        let claim = new_mark();
        if taken
            && Self::stamp(&stamp_path)
                .is_some_and(|stamp| !stamp.locked && stamp.expires_at >= Utc::now())
        {
            // The lock's first holder let it go after another took its lapsed claim, which
            // the stamp alone keeps until it is released or runs out.
            return Ok(ClaimState::Held);
        }
        if taken {
            self.write_stamp(&stamp_path, &claim, seconds, true)?;
        } else if !self.take_lapsed(&lock_path, &stamp_path, &claim, seconds)? {
            return Ok(ClaimState::Held);
        }
        if taken {
            self.held().insert(claim.clone(), file);
        }
        Ok(ClaimState::Granted { claim })
    }

    fn release(&self, key: &str, claim: &Mark) -> Result<(), CacheError> {
        let (_, stamp_path) = self.claim_paths(key);
        if Self::stamp(&stamp_path).is_some_and(|stamp| stamp.claim == *claim) {
            // Gone already is released all the same.
            let _ = fs::remove_file(&stamp_path);
        }
        // Closing the file ends its lock.
        self.held().remove(claim);
        Ok(())
    }
}

/// A unique mark for a claim: this process, the time and a count.
fn new_mark() -> Mark {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    Mark(format!(
        "{}-{}-{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or_default(),
        COUNT.fetch_add(1, Ordering::Relaxed)
    ))
}

/// A key as one file name: lowercase letters, digits, `_` and `-` as they are, every other
/// byte as `%` and its two lowercase hex digits; a name too long for a file system keeps its
/// start and adds a hash of the whole key.
fn file_name(key: &str) -> String {
    // So a name is all lowercase and holds no dot: a disk that folds letter case, or drops
    // a trailing dot or space as Windows does, still gives distinct keys distinct files,
    // and no name is hidden or `..`.
    let mut name = String::with_capacity(key.len());
    for byte in key.bytes() {
        if byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-') {
            name.push(char::from(byte));
        } else {
            let _ = write!(name, "%{byte:02x}");
        }
    }
    // Windows refuses a device's name, such as `con` or `nul`, as a file's.
    if is_device_name(&name) {
        let first = name.remove(0);
        name.insert_str(0, &format!("%{:02x}", u32::from(first)));
    }
    if name.len() > 180 {
        let hash = key.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
        // The name is ASCII, so any cut falls between characters.
        name = format!("{}~{hash:016x}", &name[..150]);
    }
    name
}

/// Whether Windows takes `name` for a device rather than a file.
fn is_device_name(name: &str) -> bool {
    matches!(
        name,
        "con" | "prn" | "aux" | "nul" | "conin%24" | "conout%24"
    ) || ((name.starts_with("com") || name.starts_with("lpt"))
        && name.len() == 4
        && name.as_bytes()[3].is_ascii_digit())
}

/// Write `bytes` to `path` whole or not at all, creating its directory.
pub(crate) fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let directory = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    fs::create_dir_all(directory)?;
    // The cache is the user's own, so its files are too.
    let mut file = tempfile::Builder::new()
        .prefix(".onebudgetspec-")
        .tempfile_in(directory)?;
    file.write_all(bytes)?;
    // Windows refuses for a moment to replace a file another process has open, as a
    // reader of this cache may; the replacement is tried again until it is let go.
    let mut tries = 1;
    loop {
        match file.persist(path) {
            Ok(_) => return Ok(()),
            Err(error) if cfg!(windows) && tries < 100 && refused_while_open(&error.error) => {
                file = error.file;
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(error) => return Err(error.error),
        }
    }
}

/// Whether Windows refused to replace a file because another process has it open.
fn refused_while_open(error: &io::Error) -> bool {
    // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION and ERROR_LOCK_VIOLATION.
    error.kind() == io::ErrorKind::PermissionDenied
        || matches!(error.raw_os_error(), Some(5 | 32 | 33))
}

/// A cache that is a program: one JSON request on its stdin, one JSON answer on its stdout,
/// values in base64.
///
/// ```text
/// {"op":"get", "key"}                    -> {"value"?}
/// {"op":"put", "key", "value"}           -> {}
/// {"op":"claim", "key", "seconds", "claim"?} -> {"state":"granted","claim"} | {"state":"held"} | {"state":"unsupported"}
/// {"op":"release", "key", "claim"}       -> {}
/// ```
#[derive(Debug, Clone)]
pub struct ProgramCache {
    command: Program,
}

/// A program and its arguments, as a setting names one: never without a program.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    program: String,
    arguments: Vec<String>,
}

impl Program {
    /// The program `argv` names first, run with the rest as its arguments; `None` when it
    /// names no program.
    #[must_use]
    pub fn new(argv: Vec<String>) -> Option<Self> {
        let mut argv = argv.into_iter();
        let program = argv.next().filter(|program| !program.trim().is_empty())?;
        Some(Self {
            program,
            arguments: argv.collect(),
        })
    }

    /// `program`, run with no arguments.
    pub(crate) fn named(program: &str) -> Self {
        Self {
            program: program.to_owned(),
            arguments: Vec::new(),
        }
    }

    /// The program.
    #[must_use]
    pub fn program(&self) -> &str {
        &self.program
    }

    /// Its arguments.
    #[must_use]
    pub fn arguments(&self) -> &[String] {
        &self.arguments
    }
}

/// One request of the cache protocol, as a cache program reads it on stdin: each
/// operation with exactly its own members, `claim`'s mark sent only when renewing.
#[derive(Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum CacheRequest<'a> {
    Get {
        key: &'a str,
    },
    Put {
        key: &'a str,
        value: String,
    },
    Claim {
        key: &'a str,
        seconds: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        claim: Option<&'a Mark>,
    },
    Release {
        key: &'a str,
        claim: &'a Mark,
    },
}

#[derive(Deserialize)]
struct GetAnswer {
    #[serde(default)]
    value: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum ClaimAnswer {
    Granted { claim: Mark },
    Held,
    Unsupported,
}

impl ProgramCache {
    /// The cache that is `command`.
    #[must_use]
    pub fn new(command: Program) -> Self {
        Self { command }
    }

    /// The program and its arguments.
    #[must_use]
    pub fn command(&self) -> &Program {
        &self.command
    }

    fn ask(&self, request: &CacheRequest<'_>) -> Result<Value, CacheError> {
        let program = self.command.program();
        let answer = run_program(&self.command, request).map_err(|reason| {
            CacheError::new(format!(
                "the cache program {program} {reason}; fix it or the `cache` setting"
            ))
        })?;
        Ok(answer)
    }
}

impl Cache for ProgramCache {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, CacheError> {
        let answer = self.ask(&CacheRequest::Get { key })?;
        let answer: GetAnswer = serde_json::from_value(answer).map_err(|error| {
            CacheError::new(format!(
                "the cache program {} answered get with {error}",
                self.command.program()
            ))
        })?;
        answer
            .value
            .map(|text| {
                base64_decode(&text).ok_or_else(|| {
                    CacheError::new(format!(
                        "the cache program {} answered get with a value that is not base64",
                        self.command.program()
                    ))
                })
            })
            .transpose()
    }

    fn put(&self, key: &str, value: &[u8]) -> Result<(), CacheError> {
        self.ask(&CacheRequest::Put {
            key,
            value: base64_encode(value),
        })
        .map(|_| ())
    }

    fn claim(
        &self,
        key: &str,
        seconds: u64,
        claim: Option<&Mark>,
    ) -> Result<ClaimState, CacheError> {
        let request = CacheRequest::Claim {
            key,
            seconds,
            claim,
        };
        let answer: ClaimAnswer = serde_json::from_value(self.ask(&request)?).map_err(|error| {
            CacheError::new(format!(
                "the cache program {} answered claim with {error}",
                self.command.program()
            ))
        })?;
        Ok(match answer {
            ClaimAnswer::Granted { claim } => ClaimState::Granted { claim },
            ClaimAnswer::Held => ClaimState::Held,
            ClaimAnswer::Unsupported => ClaimState::Unsupported,
        })
    }

    fn release(&self, key: &str, claim: &Mark) -> Result<(), CacheError> {
        self.ask(&CacheRequest::Release { key, claim }).map(|_| ())
    }
}

/// Run `command` with `request` on its stdin and read one JSON object from its stdout.
/// The error says why, with the end of its stderr; a request that cannot be written as
/// JSON is refused before the program starts.
pub(crate) fn run_program(command: &Program, request: &impl Serialize) -> Result<Value, String> {
    let body = serde_json::to_vec(request)
        .map_err(|error| format!("could not be sent its request: {error}"))?;
    let mut child = Command::new(command.program())
        .args(command.arguments())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("could not be started: {error}"))?;
    let mut stdin = child.stdin.take().ok_or("took no input")?;
    // A program that answers without reading closes its input early; its answer still
    // counts.
    let written = stdin.write_all(&body);
    drop(stdin);
    let output = child
        .wait_with_output()
        .map_err(|error| format!("could not be waited for: {error}"))?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    let tail: String = stderr
        .trim_end()
        .chars()
        .rev()
        .take(2000)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if !output.status.success() {
        return Err(format!("failed ({}): {tail}", output.status));
    }
    if let Err(error) = written
        && error.kind() != io::ErrorKind::BrokenPipe
    {
        return Err(format!("could not be sent its request: {error}"));
    }
    match serde_json::from_slice::<Value>(&output.stdout) {
        Ok(answer @ Value::Object(_)) => Ok(answer),
        Ok(_) => Err("answered with something other than a JSON object".into()),
        Err(error) => Err(format!("answered with text that is not JSON ({error})")),
    }
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// `bytes` in standard base64, padded.
pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let triple = chunk.iter().enumerate().fold(0u32, |sum, (at, byte)| {
            sum | u32::from(*byte) << (16 - 8 * at)
        });
        for at in 0..4 {
            if at <= chunk.len() {
                text.push(char::from(
                    ALPHABET[(triple >> (18 - 6 * at) & 63) as usize],
                ));
            } else {
                text.push('=');
            }
        }
    }
    text
}

/// Standard base64, padded or not, as bytes; `None` when it is not base64: a digit outside
/// the alphabet, more padding than a last group takes, or bits left over that are not zero.
pub(crate) fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let digits = text.trim_end_matches('=').as_bytes();
    let padding = text.len() - digits.len();
    // Padding, where given, fills the last group to four exactly.
    if padding > 0 && (padding != (4 - digits.len() % 4) % 4 || !text.len().is_multiple_of(4)) {
        return None;
    }
    let mut bytes = Vec::with_capacity(digits.len() * 3 / 4);
    for chunk in digits.chunks(4) {
        if chunk.len() == 1 {
            return None;
        }
        let mut quad = 0u32;
        for (at, digit) in chunk.iter().enumerate() {
            let value = ALPHABET.iter().position(|letter| letter == digit)?;
            quad |= u32::try_from(value).ok()? << (18 - 6 * at);
        }
        let kept = chunk.len() - 1;
        if quad & (0x00FF_FFFF >> (8 * kept)) != 0 {
            return None;
        }
        for at in 0..kept {
            bytes.push(u8::try_from(quad >> (16 - 8 * at) & 0xFF).ok()?);
        }
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::{base64_decode, base64_encode, file_name};

    #[test]
    fn base64_round_trips_every_length() {
        for length in 0..10 {
            let bytes: Vec<u8> = (0..length)
                .map(|at: u8| at.wrapping_mul(37).wrapping_add(250))
                .collect();
            assert_eq!(base64_decode(&base64_encode(&bytes)), Some(bytes));
        }
        assert_eq!(base64_encode(b"Man"), "TWFu");
        assert_eq!(base64_encode(b"Ma"), "TWE=");
        assert_eq!(base64_decode("TWE"), Some(b"Ma".to_vec()));
        assert_eq!(base64_decode("T"), None);
        assert_eq!(base64_decode("T*=="), None);
        assert_eq!(base64_decode("===="), None);
        assert_eq!(base64_decode("TWE===="), None);
        assert_eq!(base64_decode("TWF="), None, "bits left over");
        assert_eq!(base64_decode("TWFu===="), None);
        assert_eq!(base64_decode("TQ=="), Some(b"M".to_vec()));
        assert_eq!(base64_decode("TWE="), Some(b"Ma".to_vec()));
        assert_eq!(base64_decode("TQ="), None);
    }

    #[test]
    fn a_key_is_one_safe_file_name() {
        assert_eq!(file_name("v1/entry/a b"), "v1%2fentry%2fa%20b");
        assert_eq!(file_name(".."), "%2e%2e");
        assert_eq!(file_name("A"), "%41");
        assert_eq!(file_name("nul"), "%6eul");
        assert_eq!(file_name("com1"), "%63om1");
        let long = file_name(&"x/".repeat(200));
        assert!(long.len() < 200 && long.contains('~'), "{long}");
        assert_ne!(long, file_name(&"x/".repeat(201)));
    }
}
