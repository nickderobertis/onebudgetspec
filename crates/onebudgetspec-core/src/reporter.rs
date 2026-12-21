//! Writing a `reported` budget's result from inside the command that measures it.

use std::io;

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Map, Value};

use crate::measured::{Link, LinkError};
use crate::model::RESULT_ENV;

/// Report `value`, and `detail` when given, as the result of the `reported` budget whose
/// command is running this process.
///
/// When `ONEBUDGETSPEC_RESULT` is set and non-empty, the file it names is replaced by one
/// JSON object, `{"value": value}` with `"detail": detail` when a detail is given, and this
/// returns `true`. When it is unset or empty, nothing is written and this returns `false`,
/// so a test that measures behaves the same outside a check. Nothing here reads a budgets
/// file or compares the value with a threshold: `onebudgetspec check` is the only judge.
///
/// [`Report`] writes the same, with samples, a measured time and a link beside it.
///
/// ```no_run
/// let reported = onebudgetspec_core::report(1395.0, Some("p95 of 200 requests"))?;
/// # Ok::<(), std::io::Error>(())
/// ```
///
/// # Errors
///
/// An error of kind [`io::ErrorKind::InvalidInput`] when `value` is not finite, having
/// written nothing; otherwise the error writing the file.
pub fn report(value: f64, detail: Option<&str>) -> io::Result<bool> {
    let mut report = Report::new(value);
    if let Some(detail) = detail {
        report = report.detail(detail);
    }
    report.send()
}

/// A `reported` budget's result, built up and then written with [`Report::send`]:
/// [`report`]'s value and detail, and optionally every sample the measurement took, when
/// its figure was really taken, and a link of its own.
///
/// ```no_run
/// use chrono::Utc;
///
/// let reported = onebudgetspec_core::Report::new(1395.0)
///     .detail("p95 of 200 requests")
///     .samples([1410.0, 1380.0, 1395.0])
///     .measured_at(Utc::now())
///     .link("https://dashboards.example.test/p95", "Dashboard")
///     .send()?;
/// # Ok::<(), std::io::Error>(())
/// ```
#[must_use = "a report writes nothing until it is sent"]
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    value: f64,
    detail: Option<String>,
    samples: Vec<f64>,
    measured_at: Option<DateTime<Utc>>,
    /// The link, checked as it was given, its refusal kept for `send` to return.
    link: Option<Result<Link, LinkError>>,
}

impl Report {
    /// A result of `value`, the one figure the check judges.
    pub fn new(value: f64) -> Self {
        Self {
            value,
            detail: None,
            samples: Vec::new(),
            measured_at: None,
            link: None,
        }
    }

    /// Free text kept as the result's `detail`.
    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// Every sample the measurement took, in order. The value stays the figure judged,
    /// whatever they say.
    pub fn samples(mut self, samples: impl IntoIterator<Item = f64>) -> Self {
        self.samples = samples.into_iter().collect();
        self
    }

    /// When the figure was really taken, such as when the telemetry it reads was recorded.
    pub fn measured_at(mut self, measured_at: DateTime<Utc>) -> Self {
        self.measured_at = Some(measured_at);
        self
    }

    /// A link of this measurement's own, which wins over the budget's: an http or https
    /// `url`, shown as `label`.
    pub fn link(mut self, url: impl Into<String>, label: impl Into<String>) -> Self {
        self.link = Some(Link::new(url, label));
        self
    }

    /// Write the result, as [`report`] does.
    ///
    /// # Errors
    ///
    /// An error of kind [`io::ErrorKind::InvalidInput`] when the value or a sample is not
    /// finite, or the link is not an http or https address or too long, having written
    /// nothing; otherwise the error writing the file.
    pub fn send(self) -> io::Result<bool> {
        let refuse = |reason: String| Err(io::Error::new(io::ErrorKind::InvalidInput, reason));
        if !self.value.is_finite() {
            return refuse(format!(
                "a reported value must be a finite number, not {}",
                self.value
            ));
        }
        if let Some((position, sample)) = self
            .samples
            .iter()
            .enumerate()
            .find(|(_, sample)| !sample.is_finite())
        {
            return refuse(format!(
                "a reported sample must be a finite number, not {sample} (samples[{position}])"
            ));
        }
        let link = match self.link {
            Some(Ok(link)) => Some(link),
            Some(Err(error)) => return refuse(error.reason),
            None => None,
        };
        let Some(path) = std::env::var_os(RESULT_ENV).filter(|path| !path.is_empty()) else {
            return Ok(false);
        };
        let mut result = Map::new();
        result.insert("value".to_owned(), Value::from(self.value));
        if let Some(detail) = self.detail {
            result.insert("detail".to_owned(), Value::from(detail));
        }
        if !self.samples.is_empty() {
            result.insert("samples".to_owned(), Value::from(self.samples));
        }
        if let Some(measured_at) = self.measured_at {
            let text = measured_at.to_rfc3339_opts(SecondsFormat::AutoSi, true);
            result.insert("measured_at".to_owned(), Value::from(text));
        }
        if let Some(link) = link {
            let mut fields = Map::new();
            fields.insert("url".to_owned(), Value::from(link.url()));
            fields.insert("label".to_owned(), Value::from(link.label()));
            result.insert("link".to_owned(), Value::Object(fields));
        }
        std::fs::write(path, Value::Object(result).to_string())?;
        Ok(true)
    }
}
