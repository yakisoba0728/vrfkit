//! Compare cast offsets with phase transitions independently of replication lag.

use super::History;
use crate::gameplay::{PhaseTransition, RoundPhase, RoundTable};

/// Estimated cast time using one observed transition as the origin.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct TimeEstimate {
    pub origin_ms: u32,
    pub time_ms: f64,
    /// First replication time minus this estimate, without rounding.
    pub observation_lag_ms: f64,
}

/// Two candidate clocks for the first occurrence of a cast.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct CastClock {
    pub round_number: u32,
    pub round_ordinal: usize,
    pub observed_ms: u32,
    pub reported_phase: RoundPhase,
    pub offset_seconds: f32,
    /// Last phase before the first row of this array update.
    pub before_update: Option<PhaseTransition>,
    /// Last phase through the full observation millisecond.
    pub through_ms: Option<PhaseTransition>,
    pub reported: Option<TimeEstimate>,
    pub buy_end: Option<TimeEstimate>,
}

impl CastClock {
    /// Project a nonnegative offset only when both origins agree. Round the
    /// sum to the nearest millisecond with ties to even.
    #[must_use]
    pub fn agreed_ms(&self) -> Option<u32> {
        let estimate = self.reported?;
        let ms = estimate.time_ms.round_ties_even();
        (estimate.origin_ms == self.buy_end?.origin_ms
            && self.offset_seconds >= 0.
            && (0.0..=f64::from(u32::MAX)).contains(&ms))
        .then_some(ms as u32)
    }
}

impl History {
    /// Compare one cast against the round table from the same read. A missing
    /// or conflicting native declaration leaves the cast unplaced. The two
    /// estimates can be absent independently.
    #[must_use]
    pub fn cast_clock(&self, cast: usize, rounds: &RoundTable) -> Option<CastClock> {
        let frame = self.frames.get(self.casts.get(cast)?.first)?;
        let update = &self.updates[frame.update];
        let observed_ms = update.source.time_ms;
        let round_number = u32::try_from(frame.values.round.value).ok()?;
        let round = rounds.by_number(round_number)?;
        let native = self.rounds.get(round_number as usize)?;
        if round.declaration != Some(*native)
            || self.rounds.partition_point(|r| r.time_ms <= observed_ms)
                != round_number as usize + 1
        {
            return None;
        }
        let reported_phase = RoundPhase::from_wire(frame.values.round_phase.value);
        let offset_seconds = frame.values.cast_time.value;
        let project = |origin_ms| {
            let time_ms = f64::from(origin_ms) + 1000. * f64::from(offset_seconds);
            TimeEstimate {
                origin_ms,
                time_ms,
                observation_lag_ms: f64::from(observed_ms) - time_ms,
            }
        };
        Some(CastClock {
            round_number,
            round_ordinal: round.round_ordinal,
            observed_ms,
            reported_phase,
            offset_seconds,
            before_update: rounds.phase_before(update.fields.start),
            through_ms: rounds.phase_at(observed_ms),
            reported: round.phase_time(reported_phase).map(project),
            buy_end: round.buy_end_ms.map(project),
        })
    }
}
