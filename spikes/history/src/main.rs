//! Throwaway harness for the budget history spike. See README.md for what each command measures.

mod analysis;
mod fetch;
mod methods;
mod real;
mod scale;

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

const TRIALS: usize = 20_000;

fn measure(part: &str, data: &Path, rest: &[String]) -> Result<Value, String> {
    match part {
        "fetch" => fetch::main(data, rest),
        "methods" => {
            let (all, _) = real::load(data)?;
            let pools: Vec<Vec<f64>> = real::steady(&all).into_iter().map(|(_, pool)| pool).collect();
            Ok(json!({
                "real": real::main(data)?,
                "generated": methods::compare(&pools, TRIALS),
                "evidence": methods::evidence(&pools, TRIALS),
                "settings": methods::settings(&pools, TRIALS),
            }))
        }
        _ => scale::main(data),
    }
}

fn main() -> Result<(), String> {
    let home = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let (data, results) = (home.join("data"), home.join("results"));
    for directory in [&data, &results] {
        fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let part = args.first().map_or("", String::as_str);
    if let ("query", [_, directory, kind, threads]) = (part, args.as_slice()) {
        let threads = threads.parse().map_err(|_| "threads is a count")?;
        println!("{}", scale::query(directory.as_ref(), kind, threads)?);
        return Ok(());
    }
    let parts: &[&str] = match part {
        "all" => &["fetch", "methods", "scale"],
        "fetch" | "methods" | "scale" => &[part],
        _ => return Err("name one of: all fetch methods scale".into()),
    };
    for part in parts {
        let answer = measure(part, &data, &args[1..])?;
        let file = results.join(format!("{part}.json"));
        let body = serde_json::to_string_pretty(&answer).map_err(|error| error.to_string())?;
        fs::write(&file, body + "\n").map_err(|error| error.to_string())?;
        println!("{part}: {}", file.display());
    }
    Ok(())
}
