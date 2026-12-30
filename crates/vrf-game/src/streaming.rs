#![forbid(unsafe_code)]

use crate::{
    GameplayKind, GameplayObservation, RoundPhase, native_event_with_activity, round_phase_event,
};
use vrf_base::{Cause, Fault, ReadError};
use vrf_engine::{ReadOptions, ReplayEvent, ReplayReader, ReplayVisitor};

/// Owned and safe to retain. Ordinals count emitted events starting at zero.
/// Evidence remains provisional until traversal succeeds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GameplayEvent {
    pub ordinal: u64,
    pub time_ms: u32,
    pub kind: GameplayKind,
}

pub trait GameplayEventSink {
    type Error;
    fn on_event(&mut self, event: GameplayEvent) -> Result<(), Self::Error>;
}

impl<E, F: FnMut(GameplayEvent) -> Result<(), E>> GameplayEventSink for F {
    type Error = E;
    fn on_event(&mut self, event: GameplayEvent) -> Result<(), E> {
        self(event)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct EventCounts {
    pub emitted: u64,
    pub round_started: u64,
    pub character_death: u64,
    pub spike_planted: u64,
    pub spike_defused: u64,
    pub spike_exploded: u64,
    pub character_ultimate_used: u64,
    pub switch_teams: u64,
    pub round_phase_observed: u64,
    /// Unknown native groups are counted and skipped.
    pub unknown_events: u64,
    /// Unknown phase bytes are included in round_phase_observed and emitted.
    pub unknown_phases: u64,
}

impl EventCounts {
    fn record(&mut self, kind: GameplayKind) {
        self.emitted += 1;
        match kind {
            GameplayKind::RoundStarted { .. } => self.round_started += 1,
            GameplayKind::CharacterDeath { .. } => self.character_death += 1,
            GameplayKind::SpikePlanted => self.spike_planted += 1,
            GameplayKind::SpikeDefused => self.spike_defused += 1,
            GameplayKind::SpikeExploded => self.spike_exploded += 1,
            GameplayKind::CharacterUltimateUsed { .. } => self.character_ultimate_used += 1,
            GameplayKind::SwitchTeams { .. } => self.switch_teams += 1,
            GameplayKind::RoundPhaseObserved(phase) => {
                self.round_phase_observed += 1;
                self.unknown_phases += u64::from(matches!(phase, RoundPhase::Unknown(_)));
            }
        }
    }
}

/// Constant-size stream adapter for custom reader inputs. Use [Self::complete]
/// to flatten the consumer error from a reader call.
pub struct EventStream<'a, S: ?Sized> {
    sink: &'a mut S,
    counts: EventCounts,
}

impl<'a, S: GameplayEventSink + ?Sized> EventStream<'a, S> {
    pub fn new(sink: &'a mut S) -> Self {
        Self {
            sink,
            counts: EventCounts::default(),
        }
    }

    pub fn requirements(&self) -> ReadOptions {
        crate::counts_only()
    }

    pub fn complete<T>(
        self,
        result: Result<T, ReadError<ReadError<S::Error>>>,
    ) -> Result<EventCounts, ReadError<S::Error>> {
        match result {
            Ok(_) => Ok(self.counts),
            Err(ReadError::Consumer(error)) => Err(error),
            Err(ReadError::Replay(fault)) => Err(ReadError::Replay(fault)),
            Err(ReadError::InputLimit { limit }) => Err(ReadError::InputLimit { limit }),
        }
    }

    fn emit(&mut self, observation: GameplayObservation<'_>) -> Result<(), ReadError<S::Error>> {
        let kind = observation.kind;
        self.sink
            .on_event(GameplayEvent {
                kind,
                ordinal: self.counts.emitted,
                time_ms: observation.time_ms(),
            })
            .map_err(ReadError::Consumer)?;
        self.counts.record(kind);
        Ok(())
    }
}

impl<S: GameplayEventSink + ?Sized> ReplayVisitor for EventStream<'_, S> {
    type Error = ReadError<S::Error>;

    fn visit(&mut self, event: ReplayEvent<'_>) -> Result<(), Self::Error> {
        match event {
            ReplayEvent::ContainerEvent(chunk) => {
                let observation = native_event_with_activity(&chunk)
                    .map_err(|error| Fault::Container(Cause::new(error)))?;
                if let Some(value) = observation {
                    self.emit(value)?;
                } else {
                    self.counts.unknown_events += 1;
                }
            }
            ReplayEvent::Records(packet) => {
                for row in packet.fields {
                    if let Some(value) =
                        round_phase_event(row).map_err(|error| Fault::Schema(Cause::new(error)))?
                    {
                        self.emit(value)?;
                    }
                }
            }
            ReplayEvent::Metadata(_) | ReplayEvent::Checkpoint(_) => {}
        }
        Ok(())
    }
}

/// Visit native events and phase writes in physical order. A rejecting
/// callback immediately terminates the read and returns its original error.
pub fn stream<S: GameplayEventSink + ?Sized>(
    data: &[u8],
    sink: &mut S,
) -> Result<EventCounts, ReadError<S::Error>> {
    let mut adapter = EventStream::new(sink);
    let result = ReplayReader::new(adapter.requirements()).read(data, &mut adapter);
    adapter.complete(result)
}

/// File-backed version of [stream]. Does not retain an event history.
#[cfg(not(target_arch = "wasm32"))]
pub fn stream_path<S: GameplayEventSink + ?Sized>(
    path: impl AsRef<std::path::Path>,
    sink: &mut S,
) -> Result<EventCounts, ReadError<S::Error>> {
    let mut adapter = EventStream::new(sink);
    let result = crate::paths::visit(
        ReplayReader::new(adapter.requirements()),
        path,
        &mut adapter,
    );
    adapter.complete(result)
}
