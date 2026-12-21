//! The workload of the `history-query-seconds` budget, written into a host cache directory:
//! `onebudgetspec-e2e-scale CACHE_DIR`.
//!
//! It fills `CACHE_DIR` as a provider would have: 20 repositories holding 10,000 budgets,
//! 5,000 of them in one, each with 200 measured base commits, one compact history apiece and
//! its derived file. The scale journey builds it with the release profile, as generating that
//! many runs takes minutes unoptimised. A missing argument exits 2.

use std::path::PathBuf;
use std::process::ExitCode;

use onebudgetspec_e2e::history::write_scale_cache;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [directory] = args.as_slice() else {
        eprintln!("usage: onebudgetspec-e2e-scale CACHE_DIR");
        return ExitCode::from(2);
    };
    write_scale_cache(&PathBuf::from(directory));
    ExitCode::SUCCESS
}
