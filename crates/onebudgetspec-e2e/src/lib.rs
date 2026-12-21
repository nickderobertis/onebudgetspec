//! Nothing ships from this crate: it exists for the journeys under `tests/`, which drive
//! the built `onebudgetspec` binary as a subprocess, and for the program in `src/bin/`
//! that a `reported` budget runs to report through the Rust SDK.
//! The history journeys share [`history`]: a CI host the provider protocol is answered from,
//! and histories generated to fill it.

pub mod history;
