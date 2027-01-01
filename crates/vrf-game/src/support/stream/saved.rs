#![forbid(unsafe_code)]

//! Packet accounting for the optional histories that include saved writes.
//! A checkpoint has its own clock, actor table, field offsets and packet IDs.

use super::Coverage;
use crate::{
    actors::Actors,
    checkpoint,
    counters::{Origin, Stream},
    projection,
};
use vrf_engine::{CheckpointEvent, ReplayEvent, ReplayRecords, ReplaySummary};
use vrf_records::CheckpointIdentity;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("incomplete or inconsistent replay observations")]
    Incomplete,
    #[error("non-finite main or checkpoint frame time")]
    Clock,
    #[error("invalid native round start")]
    Round,
}

#[derive(Default)]
pub(crate) struct Streams {
    coverage: Coverage,
    main: Stream,
    current: Option<(CheckpointIdentity, Stream)>,
    chunks: u64,
    fields: u64,
    actors: u64,
    events: u64,
}

pub(crate) struct Packet<'a> {
    pub rows: ReplayRecords<'a>,
    pub first: u64,
    pub checkpoint_index: Option<u32>,
}

impl Streams {
    pub fn main_only() -> Self {
        Self {
            coverage: Coverage::MainOnly,
            ..Self::default()
        }
    }

    pub fn requirements(&self) -> vrf_engine::ReadOptions {
        crate::counts_only().with_checkpoints(self.coverage.mode())
    }

    // Only timelines construct a main-only observer. Derived summaries
    // and transitions are part of the standalone history contract.
    pub fn observations_only(&self) -> bool {
        self.coverage == Coverage::MainOnly
    }

    pub fn actors(&self) -> &Actors {
        self.current
            .as_ref()
            .map_or(&self.main.actors, |(_, s)| &s.actors)
    }

    pub fn observe<'a>(&mut self, event: &ReplayEvent<'a>) -> Result<Option<Packet<'a>>, Error> {
        use Error::Incomplete;
        projection::enter(&mut self.main.branch, event, Incomplete)?;
        match event {
            ReplayEvent::Metadata(_) => {}
            ReplayEvent::ContainerEvent(_) if self.current.is_none() => self.events += 1,
            ReplayEvent::Records(rows) if self.current.is_none() => {
                return Ok(Some(Packet {
                    rows: *rows,
                    first: self.main.record(*rows).ok_or(Incomplete)?,
                    checkpoint_index: None,
                }));
            }
            ReplayEvent::Checkpoint(_) if self.coverage == Coverage::MainOnly => {
                return Err(Incomplete);
            }
            ReplayEvent::Checkpoint(CheckpointEvent::Metadata(meta)) => {
                let id = &meta.identity;
                if self.current.is_some()
                    || id.checkpoint_id.is_empty()
                    || u64::from(id.checkpoint_index) != self.chunks
                {
                    return Err(Incomplete);
                }
                self.current = Some((id.clone(), Stream::default()));
            }
            ReplayEvent::Checkpoint(part) => {
                let (id, snapshot) = self.current.as_mut().ok_or(Incomplete)?;
                if checkpoint::identity(part) != id {
                    return Err(Incomplete);
                }
                match part {
                    CheckpointEvent::Records { records, .. } => {
                        return Ok(Some(Packet {
                            rows: *records,
                            first: snapshot.record(*records).ok_or(Incomplete)?,
                            checkpoint_index: Some(id.checkpoint_index),
                        }));
                    }
                    CheckpointEvent::Summary(end) => {
                        if end.non_finite_frame_times != 0 {
                            return Err(Error::Clock);
                        }
                        if !snapshot.covers(end.field_rows, end.actor_rows, end.packets) {
                            return Err(Incomplete);
                        }
                        self.current = None;
                        self.chunks += 1;
                        self.fields = self.fields.checked_add(end.field_rows).ok_or(Incomplete)?;
                        self.actors = self.actors.checked_add(end.actor_rows).ok_or(Incomplete)?;
                    }
                    _ => {}
                }
            }
            _ => return Err(Incomplete),
        }
        Ok(None)
    }

    pub fn check(&self, summary: &ReplaySummary, error: Option<Error>) -> Result<(), Error> {
        projection::check_clock(error, summary, Error::Clock)?;
        let saved = &summary.checkpoints;
        if self.current.is_some()
            || !self.main.complete(summary, Origin::FirstWrite)
            || self.events != summary.event_chunks
            || !self.coverage.complete(summary)
            || (self.chunks, self.fields, self.actors)
                != (saved.chunks, saved.field_rows, saved.actor_rows)
        {
            return Err(Error::Incomplete);
        }
        Ok(())
    }
}

// Like history! with independent snapshot populations enabled.
macro_rules! saved_history {
    () => {
        sink!(Builder, History, Error);

        impl History {
            /// Live observations in packet order, excluding saved copies.
            pub fn main(&self) -> impl Iterator<Item = &Observation> {
                self.observations
                    .iter()
                    .filter(|row| row.checkpoint_index.is_none())
            }

            /// Saved writes from one physical checkpoint, in snapshot order.
            pub fn checkpoint(&self, index: u32) -> impl Iterator<Item = &Observation> {
                self.observations
                    .iter()
                    .filter(move |row| row.checkpoint_index == Some(index))
            }
        }

        impl Builder {
            pub(crate) fn main_only() -> Self {
                Self {
                    streams: Streams::main_only(),
                    ..Self::default()
                }
            }

            pub fn requirements(&self) -> vrf_engine::ReadOptions {
                self.streams.requirements()
            }
        }

        pub fn read_bytes(
            bytes: &[u8],
        ) -> Result<vrf_engine::Decoded<History>, vrf_engine::ReadError<Error>> {
            let builder = Builder::default();
            vrf_engine::ReplayReader::new(builder.requirements()).project(bytes, builder)
        }
        pub use read_bytes as read;

        #[cfg(not(target_arch = "wasm32"))]
        pub fn read_path(
            path: impl AsRef<std::path::Path>,
        ) -> Result<vrf_engine::Decoded<History>, vrf_engine::ReadError<Error>> {
            let builder = Builder::default();
            crate::paths::project(
                vrf_engine::ReplayReader::new(builder.requirements()),
                path,
                builder,
            )
        }
    };
}
pub(crate) use saved_history;
