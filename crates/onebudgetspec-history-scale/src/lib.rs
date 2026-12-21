//! Nothing ships from this crate: it exists for `tests/full_size.rs`, which writes and reads
//! back a compact saved history of 5,000 budgets over 200 commits. It stands apart from
//! `onebudgetspec-core` so that only a change to the compact history's own sources, or to
//! those it is built from, runs it.
