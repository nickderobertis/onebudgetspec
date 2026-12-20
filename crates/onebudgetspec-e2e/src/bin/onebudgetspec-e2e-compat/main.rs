//! The compatibility journey's program: `onebudgetspec-e2e-compat released|tree MODE ...`.
//!
//! `program.rs` is a program written against the published onebudgetspec-core 0.3.0 and
//! kept as written. It is compiled twice into this binary: against that release, and
//! against this tree, each under the name `onebudgetspec_core`. So a change to this tree
//! that would break a 0.3.0 caller — a field added to `CheckResult`, a variant to an enum,
//! a call renamed — fails to build this binary, and the journey with it. The first argument
//! picks the build; the rest pick the mode, as `program.rs` says. It prints the mode's
//! answer, or exits 1 with its error on stderr.

use std::process::ExitCode;

mod released {
    use onebudgetspec_core_released as onebudgetspec_core;
    include!("program.rs");
}

mod tree {
    include!("program.rs");
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let answer = match args.split_first() {
        Some((build, rest)) if build == "released" => released::run(rest),
        Some((build, rest)) if build == "tree" => tree::run(rest),
        _ => Err("usage: onebudgetspec-e2e-compat released|tree MODE ...".into()),
    };
    match answer {
        Ok(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("onebudgetspec-e2e-compat: {error}");
            ExitCode::FAILURE
        }
    }
}
