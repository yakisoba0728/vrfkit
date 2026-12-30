#![forbid(unsafe_code)]

//! Retain both possible phase origins, along with the phase observed before
//! the update and through its millisecond. Report agreement separately.
use super::History;
use crate::{PhaseTransition, RoundPhase, RoundTable};

#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct TimeEstimate {
    pub origin_ms: u32,
    pub time_ms: f64,
    pub observation_lag_ms: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct CastClock {
    pub round_number: u32,
    pub round_ordinal: usize,
    pub observed_ms: u32,
    pub reported_phase: RoundPhase,
    pub offset_seconds: f32,
    pub before_update: Option<PhaseTransition>,
    pub through_ms: Option<PhaseTransition>,
    pub reported: Option<TimeEstimate>,
    pub buy_end: Option<TimeEstimate>,
}
impl CastClock {
    pub fn agreed_ms(&self) -> Option<u32> {
        let estimate = self.reported?;
        if self.offset_seconds < 0. || self.buy_end?.origin_ms != estimate.origin_ms {
            return None;
        }
        let rounded = estimate.time_ms.round_ties_even();
        (0.0..=f64::from(u32::MAX))
            .contains(&rounded)
            .then_some(rounded as u32)
    }
}
impl History {
    pub fn cast_clock(&self, cast: usize, rounds: &RoundTable) -> Option<CastClock> {
        let frame = &self.frames[self.casts.get(cast)?.first];
        let update = &self.updates[frame.update];
        let observed_ms = update.source.time_ms;
        let round_number = u32::try_from(frame.values.round.value).ok()?;
        let round = rounds.by_number(round_number)?;
        let index = round_number as usize;
        if round.declaration != Some(*self.rounds.get(index)?)
            || self.rounds.partition_point(|r| r.time_ms <= observed_ms) != index + 1
        {
            return None;
        }
        let reported_phase = RoundPhase::from_wire(frame.values.round_phase.value);
        let offset_seconds = frame.values.cast_time.value;
        let time = |origin_ms| {
            let time_ms = f64::from(origin_ms) + f64::from(offset_seconds) * 1000.;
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
            reported: round.phase_time(reported_phase).map(time),
            buy_end: round.buy_end_ms.map(time),
            before_update: rounds.phase_before(update.fields.start),
            through_ms: rounds.phase_at(observed_ms),
        })
    }
}
