#![forbid(unsafe_code)]

use crate::{GameplayKind, context::Context, counters::Origin, native_event, projection};
use vrf_decode::{Route, RouteCounts};
use vrf_engine::{ReplayEvent, ReplayRecords, ReplaySummary};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("incomplete main stream or inconsistent wire observations")]
    Incomplete,
}

// Pings and zoom share the same native clock and time-scoped pawn ownership.
// Container events need not precede the packets they describe.
#[derive(Default)]
pub(crate) struct CharacterStream {
    pub context: Context,
    rounds: Vec<u32>,
    chunks: u64,
    pub counts: RouteCounts,
}

impl CharacterStream {
    pub fn observe<'a>(
        &mut self,
        event: &ReplayEvent<'a>,
        route: Route,
    ) -> Result<Option<(u64, ReplayRecords<'a>)>, Error> {
        if let Some(branch) =
            projection::enter(&mut self.context.stream.branch, event, Error::Incomplete)?
        {
            self.context.start(branch).ok_or(Error::Incomplete)?;
        }
        match event {
            ReplayEvent::ContainerEvent(c) => {
                self.chunks += 1;
                if c.group == "roundStarted" {
                    let event = native_event(c).ok().flatten().ok_or(Error::Incomplete)?;
                    let GameplayKind::RoundStarted { round_number } = event.kind else {
                        return Err(Error::Incomplete);
                    };
                    if round_number as usize != self.rounds.len()
                        || self.rounds.last().is_some_and(|&t| t >= c.time1)
                    {
                        return Err(Error::Incomplete);
                    }
                    self.rounds.push(c.time1);
                }
            }
            ReplayEvent::Records(rows) => {
                let offset = self.context.record(*rows).ok_or(Error::Incomplete)?;
                if !rows.wire_routes.contains(route) {
                    return Err(Error::Incomplete);
                }
                let mut end = 0;
                for o in rows
                    .wire_values
                    .ok_or(Error::Incomplete)?
                    .iter()
                    .filter(|o| o.route == route)
                {
                    let source = o.source(rows.fields).ok_or(Error::Incomplete)?;
                    if source.len() != 1 || o.fields.start < end {
                        return Err(Error::Incomplete);
                    }
                    end = o.fields.end;
                    self.counts.observe(source, &o.value);
                }
                return Ok(Some((offset, *rows)));
            }
            _ => {}
        }
        Ok(None)
    }

    pub fn round(&self, time_ms: u32) -> Option<u32> {
        let n = self.rounds.partition_point(|&t| t <= time_ms);
        n.checked_sub(1).map(|i| i as u32)
    }

    pub fn check(&self, replay: &ReplaySummary, route: Route) -> Result<(), Error> {
        let counts = replay.wire_counts.as_ref().ok_or(Error::Incomplete)?;
        if !self.context.stream.complete(replay, Origin::FirstWrite)
            || self.chunks != replay.event_chunks
            || !counts.routes.contains(route)
            || counts.get(route) != &self.counts
            || replay.non_finite_frame_times != 0
        {
            return Err(Error::Incomplete);
        }
        Ok(())
    }
}
