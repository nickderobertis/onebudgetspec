//! A compact history's `carried` part as the analysis reads it: each budget's older steps,
//! the limits in force with them and the changes of what it measures, split into the
//! stretches those changes bound, every commit resolved.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::regressions::LimitStep;
use super::{Commit, Suspects};
use crate::ListedBudget;
use crate::measured::BudgetExtras;

/// How many older steps, limit changes and changes of what is measured a budget had that its
/// compact history no longer holds.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LeftOut {
    /// Steps.
    pub steps: u32,
    /// Limit changes.
    pub limits: u32,
    /// Changes of what is measured.
    pub remeasured: u32,
}

impl LeftOut {
    /// Whether it counts nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub(super) fn add(self, other: Self) -> Self {
        Self {
            steps: self.steps.saturating_add(other.steps),
            limits: self.limits.saturating_add(other.limits),
            remeasured: self.remeasured.saturating_add(other.remeasured),
        }
    }
}

/// What a budget's compact history no longer holds of it.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EarlierLeftOut {
    /// Some older steps, limit changes or changes of what is measured, counted; the rest
    /// of its earlier history is held.
    Partly(LeftOut),
    /// Its whole earlier history, left out for size, so that it goes on from the runs held
    /// one by one alone; with the count of what went.
    Whole(LeftOut),
}

impl EarlierLeftOut {
    /// How many of each it no longer holds.
    #[must_use]
    pub fn counts(&self) -> LeftOut {
        match *self {
            Self::Partly(counts) | Self::Whole(counts) => counts,
        }
    }
}

/// One budget's carried history.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct CarriedBudget {
    /// The declaration last stated before the oldest run held one by one.
    pub budget: (ListedBudget, BudgetExtras),
    /// Its stretches, oldest first; only the newest may hold no step.
    pub stretches: Vec<CarriedStretch>,
    pub left_out: LeftOut,
}

impl CarriedBudget {
    /// What it no longer holds, when it counts anything: all of it where nothing is held,
    /// yet steps were.
    pub(super) fn earlier_left_out(&self) -> Option<EarlierLeftOut> {
        if self.left_out.is_empty() {
            return None;
        }
        let emptied = self.left_out.steps > 0
            && self
                .stretches
                .iter()
                .all(|stretch| stretch.steps.is_empty() && stretch.limits.is_empty());
        Some(if emptied {
            EarlierLeftOut::Whole(self.left_out)
        } else {
            EarlierLeftOut::Partly(self.left_out)
        })
    }
}

/// A change of what is measured, as the commits that made it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct CarriedChange {
    /// When: the commit time of the first measured run stating it.
    pub at: DateTime<Utc>,
    pub commits: Suspects,
    /// Its place in the base branch's commit order.
    pub order: usize,
    /// The declaration last stated before it, and the one it brought.
    pub from: (ListedBudget, BudgetExtras),
    pub to: (ListedBudget, BudgetExtras),
}

/// A stretch of a carried history.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct CarriedStretch {
    /// The budget as the stretch last declares it.
    pub budget: ListedBudget,
    pub extras: BudgetExtras,
    /// The change of what is measured that began it; `None` for the oldest.
    pub began: Option<CarriedChange>,
    /// Its steps held, oldest first.
    pub steps: Vec<CarriedStep>,
    /// The changes of its limit held, in commit order.
    pub limits: Vec<CarriedLimit>,
}

impl CarriedStretch {
    /// The declaration it begins with.
    pub(super) fn first_declared(&self) -> (ListedBudget, BudgetExtras) {
        self.began.as_ref().map_or_else(
            || (self.budget.clone(), self.extras.clone()),
            |began| began.to.clone(),
        )
    }

    /// The limit in force where it ends: the latest of its newest change of limit and its
    /// newest step's limit.
    pub(super) fn end_limit(&self) -> Option<f64> {
        let step = self.steps.last().map(|step| (step.order, step.limit));
        let change = self.limits.last().map(|limit| (limit.order, limit.to));
        match (step, change) {
            (Some(step), Some(change)) => Some(if change.0 >= step.0 { change.1 } else { step.1 }),
            (Some((_, limit)), None) | (None, Some((_, limit))) => Some(limit),
            (None, None) => None,
        }
    }
}

/// A step of a carried history: a summary of its measurements and no verdict.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct CarriedStep {
    pub first: Commit,
    pub last: Commit,
    /// The place of `first` in the base branch's commit order.
    pub order: usize,
    /// The time of its first and last distinct measurement.
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub mean: f64,
    /// The deviation of its measurements, before any floor.
    pub sd: f64,
    pub measurements: u32,
    /// For a step a gradual move led into, the line's change and the deviation around it.
    pub gradual: Option<(f64, f64)>,
    /// The limit in force when it began.
    pub limit: f64,
    /// The first loosening during it that put its level within the limit.
    pub accepted: Option<CarriedLimit>,
    /// The move into it, when a step came before it.
    pub into: Option<MoveIn>,
    /// For the step the oldest run held one by one falls in, how its measurements lie along
    /// their order, so that a line is fitted over them too.
    pub line: Option<f64>,
}

/// The move into a carried step.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct MoveIn {
    /// When it began.
    pub begins: DateTime<Utc>,
    /// The commits suspected of it, or a gradual move's span.
    pub suspects: Suspects,
    /// For a gradual move, the time of the first measurement its line was fitted to.
    pub began_at: Option<DateTime<Utc>>,
    /// Whether the step before it is still held.
    pub before: Before,
}

/// Whether the step before a carried step is still held.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Before {
    /// It is held, so the move is worked out from the two steps.
    Held,
    /// It is no longer held; `claimed` is the substantial shift into the step the saved
    /// settings found, where they found one.
    Gone { claimed: Option<f64> },
}

impl Before {
    /// The shift it claims: only where the step before is gone.
    pub(super) fn claimed(self) -> Option<f64> {
        match self {
            Self::Gone { claimed } => claimed,
            Self::Held => None,
        }
    }
}

/// A change of limit a carried history holds.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct CarriedLimit {
    pub from: f64,
    pub to: f64,
    /// When: the time of the first measured run stating `to`.
    pub at: DateTime<Utc>,
    /// The commits since the run before, up to that one.
    pub commits: Suspects,
    /// The mean of the step in force then, where the history no longer holds that step.
    pub level: Option<f64>,
    /// The place in the base branch's commit order of the run stating it.
    pub order: usize,
}

impl CarriedLimit {
    pub(super) fn step(&self) -> LimitStep {
        LimitStep {
            from: self.from,
            to: self.to,
            commits: self.commits.clone(),
        }
    }
}
