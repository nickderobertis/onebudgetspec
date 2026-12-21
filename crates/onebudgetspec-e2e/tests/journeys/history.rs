//! Asking history questions of the built binary over a program provider and a real cache.

use std::fs;
use std::path::{Path, PathBuf};

use onebudgetspec_e2e::history::{conformance_history, write_fixture_host};

/// Every file under `directory`, by its path from it, with its bytes.
fn files(directory: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    let mut pending = vec![directory.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(&next).expect("a readable directory") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let bytes = fs::read(&path).expect("a readable file");
                found.push((
                    path.strip_prefix(directory).expect("under").to_path_buf(),
                    bytes,
                ));
            }
        }
    }
    found.sort();
    found
}

/// The committed fixture host every layer asks its questions of is what the generator
/// writes; `ONEBUDGETSPEC_WRITE_FIXTURES=1` writes it again.
#[test]
fn the_fixture_host_is_what_the_generator_writes() {
    let committed = conformance_history().join("host");
    let written = tempfile::tempdir().expect("a directory");
    write_fixture_host(written.path());
    if std::env::var_os("ONEBUDGETSPEC_WRITE_FIXTURES").is_some() {
        let _ = fs::remove_dir_all(&committed);
        for (path, bytes) in files(written.path()) {
            let target = committed.join(path);
            fs::create_dir_all(target.parent().expect("a directory")).expect("made");
            fs::write(target, bytes).expect("written");
        }
    }
    assert!(
        files(&committed) == files(written.path()),
        "conformance/history/host is not what the generator writes; run the journeys with ONEBUDGETSPEC_WRITE_FIXTURES=1"
    );
}
