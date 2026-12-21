//! Nothing ships from this crate: it exists for `tests/history_query.rs`, which lists ranked
//! budgets over ten times today's data from a filled cache with the release binary and
//! records the figure the `history-query-seconds` budget reads. It stands apart from
//! `onebudgetspec-e2e` so that only a change to the history query's own sources runs it.
