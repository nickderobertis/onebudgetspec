//! Nothing ships from this crate: it exists for the journeys under `tests/`, which drive
//! the built `onebudgetspec` binary as a subprocess, and for the program in `src/bin/`
//! that a `reported` budget runs to report through the Rust SDK.
//! The history journeys share [`history`]: a CI host the provider protocol is answered from,
//! and histories generated to fill it.

pub mod history;
pub mod peak;

/// `json` as biome formats a committed file at `path`, from the workspace root, so a
/// fixture a journey writes again passes `just format-check` with no further step.
///
/// Only a journey asked to write its fixtures calls this; checking one compares its JSON
/// values, so the journeys themselves never need biome.
///
/// # Panics
/// When biome cannot be run or refuses the JSON, naming `just bootstrap` as the next step.
#[must_use]
pub fn biome_formatted(path: &str, json: &[u8]) -> Vec<u8> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // Biome's own entry script picks the platform's binary; the node_modules/.bin link to it
    // is a shell or .exe shim that differs by platform.
    let biome = workspace.join("node_modules/@biomejs/biome/bin/biome");
    let mut child = Command::new("node")
        .arg(&biome)
        .arg("format")
        .arg(format!("--stdin-file-path={path}"))
        .current_dir(&workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|error| {
            panic!(
                "cannot run node {}: {error}; run just bootstrap",
                biome.display()
            )
        });
    let mut stdin = child.stdin.take().expect("biome's input");
    let input = json.to_vec();
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    let output = child.wait_with_output().expect("biome ran");
    writer
        .join()
        .expect("the writer")
        .expect("biome read its input");
    assert!(
        output.status.success(),
        "biome could not format {path}: {}; run just bootstrap",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}
