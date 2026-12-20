//! The numbers a repository's budget history is judged by, and their defaults.
//!
//! These are the `analysis` section of the configuration ([`crate::config`]); they apply to
//! every budget of a repository, and no budget overrides them. Each default is declared here
//! and nowhere else.

/// Default smallest shift, in multiples of noise.
pub const MIN_NOISE_RATIO: f64 = 3.0;
/// Default confidence of the expected range.
pub const CONFIDENCE: f64 = 0.997;
/// Default number of distinct measurements before a budget has a baseline.
pub const MIN_MEASUREMENTS: u32 = 5;
/// Default number of distinct measurements on the new side of a shift.
pub const MIN_MEASUREMENTS_AFTER: u32 = 3;
/// Default least noise, as a percentage of the mean.
pub const NOISE_FLOOR_PERCENT: f64 = 1.0;

/// The `analysis` settings' values. [`Default`] is each default above.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalysisSettings {
    /// The smallest shift, in multiples of noise; above 0.
    pub min_noise_ratio: f64,
    /// The confidence of the expected range; between 0 and 1.
    pub confidence: f64,
    /// Distinct measurements before a budget has a baseline; at least 2.
    pub min_measurements: u32,
    /// Distinct measurements on the new side of a shift; at least 2.
    pub min_measurements_after: u32,
    /// The least noise, as a percentage of the mean; above 0.
    pub noise_floor_percent: f64,
}

impl Default for AnalysisSettings {
    fn default() -> Self {
        Self {
            min_noise_ratio: MIN_NOISE_RATIO,
            confidence: CONFIDENCE,
            min_measurements: MIN_MEASUREMENTS,
            min_measurements_after: MIN_MEASUREMENTS_AFTER,
            noise_floor_percent: NOISE_FLOOR_PERCENT,
        }
    }
}
