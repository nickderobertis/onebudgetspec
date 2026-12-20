//! A measurement written in Rust: `onebudgetspec-e2e-report VALUE [DETAIL] [--samples
//! A,B,...] [--measured-at RFC3339] [--link URL LABEL]` reports VALUE, and DETAIL when given,
//! the way a consumer's own command would. With none of the options it calls today's
//! `onebudgetspec_core::report`; with any, it builds a `Report` and sends it.
//!
//! It prints what reporting returned, `true` or `false`. A refused value, sample or link
//! exits 2 and a failed write exits 1, each with the error on stderr.

use std::io::ErrorKind;
use std::process::ExitCode;

use onebudgetspec_core::Report;

const USAGE: &str = "usage: onebudgetspec-e2e-report VALUE [DETAIL] [--samples A,B,...] [--measured-at RFC3339] [--link URL LABEL]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(value) = args.first().and_then(|value| value.parse::<f64>().ok()) else {
        eprintln!("{USAGE}, VALUE a number");
        return ExitCode::from(64);
    };
    let mut rest = &args[1..];
    let detail = match rest.first() {
        Some(detail) if !detail.starts_with("--") => {
            rest = &rest[1..];
            Some(detail.clone())
        }
        _ => None,
    };
    let reported = if rest.is_empty() {
        onebudgetspec_core::report(value, detail.as_deref())
    } else {
        match built(value, detail, rest) {
            Ok(report) => report.send(),
            Err(problem) => {
                eprintln!("{USAGE}: {problem}");
                return ExitCode::from(64);
            }
        }
    };
    match reported {
        Ok(written) => {
            println!("{written}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("onebudgetspec-e2e-report: {error}");
            ExitCode::from(if error.kind() == ErrorKind::InvalidInput {
                2
            } else {
                1
            })
        }
    }
}

/// The `Report` the options describe.
fn built(value: f64, detail: Option<String>, mut options: &[String]) -> Result<Report, String> {
    let mut report = Report::new(value);
    if let Some(detail) = detail {
        report = report.detail(detail);
    }
    while let Some((option, rest)) = options.split_first() {
        options = match (option.as_str(), rest) {
            ("--samples", [samples, rest @ ..]) => {
                let samples: Vec<f64> = samples
                    .split(',')
                    .map(|sample| match sample {
                        "nan" => Ok(f64::NAN),
                        sample => sample
                            .parse()
                            .map_err(|_| format!("{sample} is not a number")),
                    })
                    .collect::<Result<_, _>>()?;
                report = report.samples(samples);
                rest
            }
            ("--measured-at", [at, rest @ ..]) => {
                let at = chrono::DateTime::parse_from_rfc3339(at)
                    .map_err(|error| format!("{at}: {error}"))?;
                report = report.measured_at(at.with_timezone(&chrono::Utc));
                rest
            }
            ("--link", [url, label, rest @ ..]) => {
                report = report.link(url.clone(), label.clone());
                rest
            }
            _ => return Err(format!("unexpected {option}")),
        };
    }
    Ok(report)
}
