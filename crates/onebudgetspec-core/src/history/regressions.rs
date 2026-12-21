//! Each stretch's regressions, followed from the step that opens one to the step, the
//! loosened limit or the change of what is measured that closes it, by the rules the module
//! documentation states under *An open regression*.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use chrono::{DateTime, Utc};

use super::{AnalysisSettings, ChangeKind, Found, Span, Step, Stretch, Suspects, steps};
use crate::{Direction, ListedBudget, Verdict, judge};

// llmlint: ignore-block[invalid_states_unrepresentable] These are the shapes the history contract fixes for every later part (`Regression { state, opened_at, gradual, normal, noise_ratio, amount, percent?, suspects?, saved_steps?, closed_at?, closed_by?, limit? }`, `Remeasured`, `Removed`), named and typed as it states them; `gradual` is a fact of how one opened, both values valid, and every value is derived by `follow` from steps `analyse` found.
/// Where a regression stands.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RegressionState {
    /// Still worse than its normal level: the one state that asks for attention.
    Open,
    /// A later step came back within reach of the normal level.
    Fixed,
    /// The limit was loosened to take it in, with the baseline within the new limit.
    Accepted,
    /// What is measured changed while it was open, so nothing can be compared with it.
    MeasuredDifferently,
}

impl RegressionState {
    /// Its name in a document.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Fixed => "fixed",
            Self::Accepted => "accepted",
            Self::MeasuredDifferently => "measured_differently",
        }
    }
}

/// The normal level a regression is held against.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Level {
    /// Its step's mean.
    pub mean: f64,
    /// Its step's noise.
    pub noise: f64,
    /// Its step's distinct measurements.
    pub measurements: u32,
}

impl Level {
    fn of(step: &Step) -> Self {
        Self {
            mean: step.mean,
            noise: step.sd,
            measurements: step.measurements,
        }
    }
}

/// The limit a regression was accepted under: the one before and the loosened one.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LimitChange {
    /// The limit before.
    pub from: f64,
    /// The loosened limit.
    pub to: f64,
}

/// A regression: a time its budget was worse than its normal level by a substantial
/// change, followed to its end.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Regression {
    /// Where it stands.
    pub state: RegressionState,
    /// When it began: the commit time of its first commit, or, for a budget that is not
    /// commit related, the time of its first measurement.
    pub opened_at: DateTime<Utc>,
    /// Whether no one step explains it: a gradual move, or worsening steps each too small
    /// to count alone.
    pub gradual: bool,
    /// The normal level it is held against.
    pub normal: Level,
    /// Its size in multiples of the normal level's noise, at most
    /// [`LARGEST_RATIO`](super::LARGEST_RATIO).
    pub noise_ratio: f64,
    /// Its signed size, in the budget's unit.
    pub amount: f64,
    /// Its size as a percentage of the normal level; `None` from 0 or past the finite range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<f64>,
    /// The commits suspected of opening it, or a gradual one's span; `None` for a budget
    /// that is not commit related.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suspects: Option<Suspects>,
    /// Whether it opened before the oldest saved run while the reader's settings differ;
    /// filled in by a later part, `None` here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_steps: Option<bool>,
    /// When it closed; `None` while open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<DateTime<Utc>>,
    /// What closed it: the step that fixed it, the commits that loosened its limit, or the
    /// commits that changed what is measured. A fix names none for a budget that is not
    /// commit related.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_by: Option<Suspects>,
    /// The limits it was accepted under.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<LimitChange>,
}

impl Regression {
    /// Whether it is open.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.state == RegressionState::Open
    }
}

/// What a change of what is measured changed.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Remeasure {
    /// The unit.
    Unit,
    /// The direction.
    Direction,
    /// The way of measuring.
    Measure,
    /// The command.
    Command,
}

impl Remeasure {
    /// Its name in a document.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Unit => "unit",
            Self::Direction => "direction",
            Self::Measure => "measure",
            Self::Command => "command",
        }
    }
}

/// What a budget measured before a change.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MeasuredAs {
    /// Its unit.
    pub measure_unit: String,
    /// Its direction.
    pub direction: Direction,
}

/// A change of what a budget measures, which begins a stretch.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Remeasured {
    /// When: the commit time of the first run that measures the new way.
    pub at: DateTime<Utc>,
    /// What changed.
    pub changed: Vec<Remeasure>,
    /// What it measured before.
    pub from: MeasuredAs,
    /// The commits that changed it; `None` for a change not yet landed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commits: Option<Suspects>,
    /// The regression that was open then, which it closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regression: Option<Regression>,
}

/// Where the newest base run no longer declares a budget.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Removed {
    /// The commit time of the first commit that no longer declares it.
    pub at: DateTime<Utc>,
    /// The commits since the last run that declared it, up to that one.
    pub commits: Suspects,
}

// llmlint: ignore-end[invalid_states_unrepresentable]

/// A change of limit between one point and the point before it in a stretch.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct LimitStep {
    pub from: f64,
    pub to: f64,
    /// The commits since the point before, up to this one.
    pub commits: Suspects,
}

impl LimitStep {
    /// Whether it loosens: higher under `max`, lower under `min`.
    pub(super) fn loosens(&self, direction: Direction) -> bool {
        match direction {
            Direction::Max => self.to > self.from,
            Direction::Min => self.to < self.from,
        }
    }
}

/// One moment of a stretch, in order: a held point, or, from a compact history, the start of
/// a carried step or a carried change of limit.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Mark {
    /// Its time: its commit's, or for a budget that is not commit related, its measurement's.
    pub time: DateTime<Utc>,
    /// The change of limit from the moment before, when there is one: rare, so held apart
    /// to keep each of a long history's moments small.
    pub limit: Option<Box<LimitStep>>,
    /// The mean of the step in force here, where the history no longer holds that step.
    pub level: Option<f64>,
}

/// A stretch's steps and moments, as `follow` reads them.
pub(super) struct Timeline<'a> {
    pub steps: &'a [Step],
    /// Every change into a step, also those claimed across steps no longer held.
    pub changes: &'a [Found],
    pub marks: &'a [Mark],
    /// The index of the mark each step begins at.
    pub first_marks: &'a [usize],
    /// When the move into each step began and who is suspected of it.
    pub boundaries: &'a [(DateTime<Utc>, Suspects)],
    pub direction: Direction,
    pub commit_related: bool,
    pub settings: &'a AnalysisSettings,
}

/// A regression being followed.
struct Open {
    regression: Regression,
    /// The mark it opened at: no loosening before it counts.
    point: usize,
    /// The step that opened it.
    step: usize,
    /// The first worsening step after the normal level when it opened.
    first_worse: usize,
    /// How near the normal level, in multiples of noise, a step must come to fix it.
    fixed_under: f64,
    /// The largest gradual move for the worse it holds.
    gradual: Option<steps::Size>,
}

impl Timeline<'_> {
    /// `amount` with the sign that makes worse positive.
    fn worse(&self, amount: f64) -> f64 {
        match self.direction {
            Direction::Max => amount,
            Direction::Min => -amount,
        }
    }

    /// How far step `step` is from the normal step `normal`, in signed multiples of the
    /// normal level's noise, positive meaning worse.
    fn beyond_normal(&self, normal: usize, step: usize) -> f64 {
        let (normal, to) = (&self.steps[normal], self.steps[step].mean);
        let noise = steps::moved_noise(&level(normal), to, self.settings);
        let amount = self.worse(to - normal.mean);
        steps::ratio(amount, noise).copysign(amount)
    }

    fn time(&self, mark: usize) -> DateTime<Utc> {
        self.marks[mark].time
    }

    /// The first step after `normal`, up to `step`, worse than the step before it.
    pub(super) fn first_worse(&self, normal: usize, step: usize) -> usize {
        (normal + 1..=step)
            .find(|at| self.worse(self.steps[*at].mean - self.steps[at - 1].mean) > 0.0)
            .unwrap_or(step)
    }

    /// The move into `step` of `kind` for the worse, when one was found.
    fn worse_move(&self, step: usize, kind: ChangeKind) -> Option<&Found> {
        self.changes.iter().find(|found| {
            found.step == step && found.change.kind == kind && self.worse(found.change.amount) > 0.0
        })
    }

    /// A regression opening at `step`, held against the normal step `normal`.
    fn opening(&self, normal: usize, step: usize) -> Open {
        let substantial = self.settings.min_noise_ratio;
        let first_worse = self.first_worse(normal, step);
        let gradual_move = self.worse_move(step, ChangeKind::Gradual);
        let (gradual, opened_at, suspects, point, fixed_under) =
            if self.worse_move(step, ChangeKind::Shift).is_some() {
                let (at, suspects) = &self.boundaries[step];
                (
                    false,
                    *at,
                    suspects.clone(),
                    self.first_marks[step],
                    substantial,
                )
            } else if let Some(found) = gradual_move {
                // The line was fitted from the start of the step before.
                let fixed_under = if found.change.noise_ratio < substantial {
                    substantial / 2.0
                } else {
                    substantial
                };
                (
                    true,
                    found.begins,
                    found.suspects.clone(),
                    self.first_marks[step - 1],
                    fixed_under,
                )
            } else {
                // Worsening steps each too small to count alone: the span starts at the
                // first of them after the normal level.
                let first = first_worse;
                let span = match (&self.steps[first].first, &self.steps[step].last) {
                    (Some(first), Some(last)) => Some(Span {
                        first: first.clone(),
                        last: last.clone(),
                    }),
                    _ => None,
                };
                (
                    true,
                    self.boundaries[first].0,
                    Suspects {
                        commits: Vec::new(),
                        total: 0,
                        span,
                    },
                    self.first_marks[first],
                    substantial,
                )
            };
        let normal_step = &self.steps[normal];
        let mut open = Open {
            regression: Regression {
                state: RegressionState::Open,
                opened_at,
                gradual,
                normal: Level::of(normal_step),
                noise_ratio: 0.0,
                amount: 0.0,
                percent: None,
                suspects: self.commit_related.then_some(suspects),
                saved_steps: None,
                closed_at: None,
                closed_by: None,
                limit: None,
            },
            point,
            step,
            first_worse,
            fixed_under,
            gradual: None,
        };
        self.grow(&mut open, normal, step);
        open
    }

    /// Size `open` from its normal level to step `step`, or by its largest gradual move
    /// where that is larger.
    fn grow(&self, open: &mut Open, normal: usize, step: usize) {
        if let Some(found) = self.worse_move(step, ChangeKind::Gradual) {
            let size = steps::Size {
                amount: found.change.amount,
                percent: found.change.percent,
                noise_ratio: found.change.noise_ratio,
            };
            if open
                .gradual
                .is_none_or(|held| size.noise_ratio > held.noise_ratio)
            {
                open.gradual = Some(size);
            }
        }
        let normal = &self.steps[normal];
        let to = self.steps[step].mean;
        let amount = to - normal.mean;
        let mut size = steps::Size {
            amount,
            percent: steps::percent(amount, normal.mean),
            noise_ratio: steps::ratio(
                amount,
                steps::moved_noise(&level(normal), to, self.settings),
            ),
        };
        if let Some(held) = open.gradual
            && held.noise_ratio > size.noise_ratio
        {
            size = held;
        }
        let regression = &mut open.regression;
        regression.amount = size.amount;
        regression.percent = size.percent;
        regression.noise_ratio = size.noise_ratio;
    }
}

/// How things stood as a step began: the normal step, and the regression open then, by the
/// step that opened it and the first worsening step after the normal level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Standing {
    pub normal: usize,
    pub open: Option<(usize, usize)>,
}

/// A stretch's regressions, the mark each opened at, whether one opened at its first mark,
/// so that no limit before its opening is recorded, how things stood as each step began, and
/// after each mark the mark the regression open then opened at.
pub(super) struct Followed {
    pub regressions: Vec<Regression>,
    pub opened: Vec<usize>,
    pub limit_unseen: bool,
    pub standings: Vec<Standing>,
    pub open_since: Vec<Option<usize>>,
}

/// Every regression of a stretch's steps, oldest first; the newest may still be open.
pub(super) fn follow(timeline: &Timeline<'_>) -> Followed {
    let mut followed = Followed {
        regressions: Vec::new(),
        opened: Vec::new(),
        limit_unseen: false,
        standings: Vec::with_capacity(timeline.steps.len()),
        open_since: Vec::with_capacity(timeline.marks.len()),
    };
    if timeline.steps.is_empty() {
        followed.open_since.resize(timeline.marks.len(), None);
        return followed;
    }
    let least = timeline.settings.min_noise_ratio;
    let mut normal = 0;
    let mut current = 0;
    let mut open: Option<Open> = None;
    followed.standings.push(Standing { normal, open: None });
    // The first mark whose loosening is still unspent: one that accepted a regression
    // accepts no later one.
    let mut unspent = 0;
    for point in 0..timeline.marks.len() {
        if timeline.first_marks.get(current + 1) == Some(&point) {
            current += 1;
            followed.standings.push(Standing {
                normal,
                open: open.as_ref().map(|held| (held.step, held.first_worse)),
            });
            let beyond_normal = timeline.beyond_normal(normal, current);
            if let Some(mut held) = open.take() {
                if beyond_normal < held.fixed_under {
                    let (at, suspects) = &timeline.boundaries[current];
                    let regression = &mut held.regression;
                    regression.state = RegressionState::Fixed;
                    regression.closed_at = Some(*at);
                    regression.closed_by = timeline.commit_related.then(|| suspects.clone());
                    followed.record(held);
                    if beyond_normal <= -least {
                        normal = current;
                    }
                } else {
                    timeline.grow(&mut held, normal, current);
                    open = Some(held);
                }
            } else if beyond_normal >= least
                || timeline.worse_move(current, ChangeKind::Gradual).is_some()
            {
                let opened = timeline.opening(normal, current);
                followed.limit_unseen |= opened.point == 0;
                // A loosening since it opened, before this step showed it, counts too.
                let mut held = Some(opened);
                let since = held.as_ref().map_or(point, |held| held.point).max(unspent);
                for earlier in since..point {
                    held = accept(timeline, held, earlier, current, true, &mut followed);
                    if held.is_none() {
                        normal = current;
                        unspent = earlier + 1;
                        break;
                    }
                }
                open = held;
            } else if beyond_normal <= -least {
                normal = current;
            }
        }
        if open.is_some() {
            open = accept(timeline, open, point, current, false, &mut followed);
            if open.is_none() {
                normal = current;
                unspent = point + 1;
            }
        }
        followed
            .open_since
            .push(open.as_ref().map(|held| held.point));
    }
    if let Some(held) = open {
        followed.record(held);
    }
    followed
}

impl Followed {
    /// Record `held`, open or closed, with the mark it opened at.
    fn record(&mut self, held: Open) {
        self.opened.push(held.point);
        self.regressions.push(held.regression);
    }
}

/// `open`, unless the limit loosened at mark `point` takes it in with the baseline within
/// the new limit; then it is accepted, and the caller makes step `current` normal. The
/// baseline is step `current`'s, or, outside the opening's own look back and where the
/// history no longer holds the step in force at that mark, the mean it states.
fn accept(
    timeline: &Timeline<'_>,
    open: Option<Open>,
    point: usize,
    current: usize,
    opening: bool,
    followed: &mut Followed,
) -> Option<Open> {
    let mut held = open?;
    let mark = &timeline.marks[point];
    let Some(limit) = &mark.limit else {
        return Some(held);
    };
    let baseline = match mark.level {
        Some(level) if !opening => level,
        _ => timeline.steps[current].mean,
    };
    if point < held.point
        || !limit.loosens(timeline.direction)
        || judge(timeline.direction, limit.to, baseline).0 == Verdict::Over
    {
        return Some(held);
    }
    let regression = &mut held.regression;
    regression.state = RegressionState::Accepted;
    regression.closed_at = Some(timeline.time(point));
    regression.closed_by = Some(limit.commits.clone());
    regression.limit = Some(LimitChange {
        from: limit.from,
        to: limit.to,
    });
    followed.record(held);
    None
}

fn level(step: &Step) -> steps::Level {
    steps::Level {
        mean: step.mean,
        sd: step.sd,
        noise: step.noise,
        low: step.low,
        high: step.high,
    }
}

/// What differs between two declarations of one budget, of what [`same_measurement`]
/// compares.
///
/// [`same_measurement`]: super::same_measurement
pub(super) fn changed(old: &ListedBudget, new: &ListedBudget) -> Vec<Remeasure> {
    [
        (old.unit != new.unit, Remeasure::Unit),
        (old.direction != new.direction, Remeasure::Direction),
        (old.measure != new.measure, Remeasure::Measure),
        (old.command != new.command, Remeasure::Command),
    ]
    .into_iter()
    .filter_map(|(differs, what)| differs.then_some(what))
    .collect()
}

/// Record that `after` began where `before` stopped measuring the same thing, closing
/// `before`'s open regression as measured differently. It is dated `at` where a compact
/// history states when, else by `after`'s first point.
pub(super) fn remeasure(before: &mut Stretch, after: &mut Stretch, at: Option<DateTime<Utc>>) {
    let (old, new) = (&before.budget, &after.budget);
    let changed = changed(old, new);
    let at = at.unwrap_or_else(|| {
        after
            .points
            .first()
            .map_or(after.from, |point| point.commit.committed_at)
    });
    let regression = before
        .regressions
        .last_mut()
        .filter(|regression| regression.is_open())
        .map(|regression| {
            regression.state = RegressionState::MeasuredDifferently;
            regression.closed_at = Some(at);
            regression.closed_by.clone_from(&after.began);
            regression.clone()
        });
    after.remeasured = Some(Remeasured {
        at,
        changed,
        from: MeasuredAs {
            measure_unit: old.unit.clone(),
            direction: old.direction,
        },
        commits: after.began.clone(),
        regression,
    });
}
