//! The compact saved history as written: `history-pack`. Everything repeated is written once
//! and named by its index, and each result, step and change is a JSON array rather than an
//! object, which is what keeps thousands of budgets over 200 commits inside one readable
//! file.

use std::borrow::Cow;
use std::fmt;
use std::marker::PhantomData;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::de::{self, IgnoredAny, SeqAccess, Visitor};
use serde::ser::SerializeSeq;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;

use super::super::carried::LeftOut;
use crate::measured::{Link, ListedWire, SavedAnalysis};

/// A figure of the file, read from its text with correct rounding. `serde_json`'s own reading
/// may land a last bit away from what was written, and turning on its exact reading would
/// change how every other document is read, so the compact history reads its own figures
/// alone this way, and each reads back exactly as it was written.
pub(crate) struct Exact(f64);

impl<'de> Deserialize<'de> for Exact {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        let text = raw.get();
        match text.parse::<f64>() {
            // Only a JSON number parses here, since serde_json has already read the text.
            Ok(figure) if figure.is_finite() => Ok(Self(figure)),
            _ => Err(de::Error::invalid_value(
                de::Unexpected::Other(text),
                &"a finite number",
            )),
        }
    }
}

/// How a member of an array is read: its figures through [`Exact`], everything else as it is.
pub(crate) trait Member: Sized {
    type Read: for<'de> Deserialize<'de>;

    fn from_read(read: Self::Read) -> Self;
}

macro_rules! read_as_is {
    ($($ty:ty),+) => {
        $(impl Member for $ty {
            type Read = Self;

            fn from_read(read: Self) -> Self {
                read
            }
        })+
    };
}

read_as_is!(usize, u32, i64, bool, DateTime<Utc>, Vec<usize>, [usize; 2]);

impl Member for f64 {
    type Read = Exact;

    fn from_read(read: Exact) -> Self {
        read.0
    }
}

impl Member for [f64; 2] {
    type Read = [Exact; 2];

    fn from_read([one, other]: [Exact; 2]) -> Self {
        [one.0, other.0]
    }
}

impl<T: Member> Member for Option<T> {
    type Read = Option<T::Read>;

    fn from_read(read: Self::Read) -> Self {
        read.map(T::from_read)
    }
}

/// Every sample, each read through [`Exact`].
fn exact_figures<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<f64>, D::Error> {
    let figures = Vec::<Exact>::deserialize(deserializer)?;
    Ok(figures.into_iter().map(|figure| figure.0).collect())
}

/// A struct written as a JSON array: its required members in order, then its optional ones,
/// each written as `null` until the last one given, after which none is written.
macro_rules! array_wire {
    (
        $(#[$meta:meta])*
        $name:ident = $shape:literal {
            $($req:ident: $rty:ty),+
            $(; $($opt:ident: $oty:ty),+)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq)]
        pub(crate) struct $name {
            $(pub $req: $rty,)+
            $($(pub $opt: Option<$oty>,)+)?
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let given: &[bool] = &[$($(self.$opt.is_some()),+)?];
                let written = given.iter().rposition(|given| *given).map_or(0, |last| last + 1);
                let required = [$(stringify!($req)),+].len();
                let mut seq = serializer.serialize_seq(Some(required + written))?;
                $(seq.serialize_element(&self.$req)?;)+
                let remaining = written;
                $($(
                    let remaining = if remaining > 0 {
                        seq.serialize_element(&self.$opt)?;
                        remaining - 1
                    } else {
                        0
                    };
                )+)?
                let _ = remaining;
                seq.end()
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                struct Expected(PhantomData<$name>);
                impl<'de> Visitor<'de> for Expected {
                    type Value = $name;

                    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                        formatter.write_str(concat!("an array ", $shape))
                    }

                    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<$name, A::Error> {
                        let index = 0;
                        $(
                            let $req: $rty = seq
                                .next_element::<<$rty as Member>::Read>()?
                                .map(<$rty as Member>::from_read)
                                .ok_or_else(|| de::Error::invalid_length(index, &self))?;
                            let index = index + 1;
                        )+
                        $($(
                            let $opt: Option<$oty> = seq
                                .next_element::<<Option<$oty> as Member>::Read>()?
                                .and_then(<Option<$oty> as Member>::from_read);
                            let index = index + 1;
                        )+)?
                        if seq.next_element::<IgnoredAny>()?.is_some() {
                            return Err(de::Error::invalid_length(index + 1, &self));
                        }
                        Ok($name {
                            $($req,)+
                            $($($opt,)+)?
                        })
                    }
                }
                deserializer.deserialize_seq(Expected(PhantomData))
            }
        }

        impl JsonSchema for $name {
            fn schema_name() -> Cow<'static, str> {
                stringify!($name).into()
            }

            fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
                let items = vec![
                    $(serde_json::Value::from(generator.subschema_for::<$rty>()),)+
                    $($(serde_json::Value::from(generator.subschema_for::<Option<$oty>>()),)+)?
                ];
                let required = [$(stringify!($req)),+].len();
                let total = items.len();
                schemars::json_schema!({
                    "description": concat!("An array ", $shape, "; a trailing member marked `?` is left out when it states nothing."),
                    "type": "array",
                    "prefixItems": items,
                    "minItems": required,
                    "maxItems": total,
                })
            }
        }
    };
}

// llmlint: ignore-block[invalid_states_unrepresentable] These are the members the `history-pack` contract fixes, named and typed as it states them: optional members are what it marks `?`, and every index is held to its table by `HistoryPack`'s validation as the file is read, before anything uses it.
/// `history-pack`: up to 200 base commits of results, oldest first, and what came before.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "HistoryPack", title = "history-pack")]
pub(crate) struct PackWire {
    /// Always `1`.
    #[schemars(schema_with = "crate::model::schema_version_schema")]
    pub schema_version: u32,
    /// The repository every run states.
    pub repository: String,
    /// The base branch every run states.
    pub base_ref: String,
    /// The `analysis` values the newest run's project file states; absent when it states
    /// none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analysis: Option<SavedAnalysis>,
    /// Every base commit from the oldest run's to the newest's, measured or not, oldest
    /// first.
    pub commits: Vec<CommitWire>,
    /// Each distinct declaration once: a changed limit, command or unit is a new entry.
    pub budgets: Vec<ListedWire>,
    /// Each distinct catalog once, as indexes into `budgets`.
    pub catalogs: Vec<Vec<usize>>,
    /// Each distinct reason a measurement gave no value.
    pub reasons: Vec<String>,
    /// Each distinct link of a result.
    pub links: Vec<Link>,
    /// What each budget's analysis needs from before the oldest run.
    pub carried: Vec<CarriedWire>,
    /// The commits `carried` names that are older than `commits`, oldest first.
    pub earlier: Vec<CommitWire>,
    /// Each base commit's run, oldest first.
    pub runs: Vec<PackRunWire>,
    /// How much was left out for size; absent when nothing was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dropped: Option<Dropped>,
}

/// A base commit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CommitWire {
    /// Its full hash.
    pub sha: String,
    /// The first line of its message.
    pub summary: String,
    /// Who wrote it.
    pub author: String,
    /// When it was committed.
    pub committed_at: DateTime<Utc>,
    /// Where its host shows it; absent when it has no address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// One run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PackRunWire {
    /// Its commit, an index into `commits`.
    pub commit: usize,
    /// Its host workflow run.
    pub run_id: String,
    /// Where its host shows it.
    pub run_url: String,
    /// Its attempt, from 1.
    #[schemars(range(min = 1))]
    pub attempt: u32,
    /// When it completed, in RFC 3339, as the run wrote it.
    #[schemars(with = "DateTime<Utc>")]
    pub completed_at: String,
    /// Its catalog, an index into `catalogs`.
    pub catalog: usize,
    /// Its results.
    pub results: Vec<ResultWire>,
    /// The budgets it could not measure.
    pub unavailable: Vec<GapWire>,
}

array_wire! {
    /// One result.
    ResultWire = "[budget, value, start, length, extra?]: `budget` an index into the run's catalog, `value` null for a result with none, `start` the whole nanoseconds from the result's start to the run's `completed_at`, `length` the nanoseconds it ran" {
        budget: usize,
        value: Option<f64>,
        start: i64,
        length: i64;
        extra: ExtraWire
    }
}

/// What a result carries beyond its value and times.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExtraWire {
    /// Why it gave no value, an index into `reasons`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<usize>,
    /// Every sample it took, in order.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "exact_figures"
    )]
    pub samples: Vec<f64>,
    /// When its figure was really taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_at: Option<DateTime<Utc>>,
    /// Its own link, an index into `links`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<usize>,
}

impl ExtraWire {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

array_wire! {
    /// A budget a run could not measure.
    GapWire = "[budget, reason]: indexes into the run's catalog and `reasons`" {
        budget: usize,
        reason: usize
    }
}

/// One budget's history from before the oldest run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CarriedWire {
    /// The entry of `budgets` last stated before the oldest run.
    pub budget: usize,
    /// Its older steps, oldest first.
    pub steps: Vec<StepWire>,
    /// Changes of its limit, oldest first.
    pub limits: Vec<LimitWire>,
    /// For a regression open where the steps end, the loosest limit since it opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loosest: Option<LimitWire>,
    /// Changes of what it measures, oldest first.
    pub remeasured: Vec<RemeasuredWire>,
    /// How many it had that the file no longer holds; absent when none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_out: Option<LeftOut>,
}

array_wire! {
    /// An older step: a summary of its measurements and no verdict.
    StepWire = "[first, last, from, to, mean, sd, measurements, gradual, limit, accepted?, suspects?, line?]: `first` and `last` indexes into `earlier`, `from` and `to` times of measurement, `sd` the deviation of its measurements, `gradual` null for a step found as a shift else `[amount, sd]` of the line that led into it, `limit` the limit in force when it began, `accepted` the first loosening during it that put its level within the limit, `suspects` the move into it, `line` only on the step the oldest run falls in, the sum over its measurements of (index - mean index) * (value - mean)" {
        first: usize,
        last: usize,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        mean: f64,
        sd: f64,
        measurements: u32,
        gradual: Option<[f64; 2]>,
        limit: f64;
        accepted: LimitWire,
        suspects: MoveWire,
        line: f64
    }
}

array_wire! {
    /// A change of limit.
    LimitWire = "[from, to, at, suspects, level?]: `from` and `to` limits, `at` when the first run stating `to` measured, `level` the mean of the step in force then, where the file no longer holds that step" {
        from: f64,
        to: f64,
        at: DateTime<Utc>,
        suspects: SuspectsWire;
        level: f64
    }
}

array_wire! {
    /// A change of what is measured.
    RemeasuredWire = "[from, to, commit, at, suspects]: `from` and `to` entries of `budgets`, `commit` an index into `earlier` of the first measured run stating `to`, `at` its commit time" {
        from: usize,
        to: usize,
        commit: usize,
        at: DateTime<Utc>,
        suspects: SuspectsWire
    }
}

array_wire! {
    /// The commits a change is suspected of.
    SuspectsWire = "[total, commits]: how many commits there are, and at most 20 of them, the newest, oldest first, as indexes into `earlier`" {
        total: u32,
        commits: Vec<usize>
    }
}

array_wire! {
    /// The move into an older step.
    MoveWire = "[total, commits, begins?, span?, began_at?, gap?, claimed?]: how many commits are suspected of it and at most 20 of them, the newest, oldest first, as indexes into `earlier`; `begins` when it began, left out where that is the commit time of the first commit named or of `span`'s first; `span` a gradual move's first and last commit, the last counted on into `commits` past `earlier`'s end where its line ends there; `began_at` the time of the first measurement that line was fitted to; `gap` true where the step before it is no longer held; `claimed`, across such a gap, the substantial shift into it the saved settings claimed" {
        total: u32,
        commits: Vec<usize>;
        begins: DateTime<Utc>,
        span: [usize; 2],
        began_at: DateTime<Utc>,
        gap: bool,
        claimed: f64
    }
}

read_as_is!(ExtraWire, LimitWire, MoveWire, SuspectsWire);

/// How much a compact history left out so that it stays under its size limit.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Dropped {
    /// Results whose own link was left out.
    pub links: u32,
    /// Runs left out, oldest first.
    pub runs: u32,
    /// Older steps of budgets with no open regression.
    pub steps: u32,
    /// Budgets whose whole earlier history was left out.
    pub budgets: u32,
}

impl Dropped {
    /// Whether nothing was left out.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}
// llmlint: ignore-end[invalid_states_unrepresentable]
