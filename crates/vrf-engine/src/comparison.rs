#![forbid(unsafe_code)]

//! Optional consumers for comparing the main stream with saved checkpoints.
//! Both need the full read. A later chunk can contain the last write at a
//! snapshot's frame time, and the chunk header can have a different clock.

mod lists;
mod properties;

pub use lists::{ActorListComparator, ActorListComparison, ActorListHistory, ActorListState};
pub use properties::{CheckpointComparator, CheckpointComparison};

use crate::{
    CheckpointEvent, CheckpointMetadata, CheckpointMode, CheckpointSummary, MovementMode,
    ReadOptions, RecordOrder, ReplayEvent, ReplayRecords, ReplaySummary,
};
use vrf_records::CheckpointIdentity;

/// A comparison requires complete, consistently ordered input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ComparisonError {
    #[error("incomplete main or checkpoint callbacks")]
    Incomplete,
    #[error("non-finite frame time cannot be used as a comparison cutoff")]
    NonFiniteTime,
    #[error("invalid short property payload or padding")]
    InvalidWindow,
    #[error("invalid actor list or reference history")]
    ActorList,
}

use ComparisonError::Incomplete;
type Result<T> = std::result::Result<T, ComparisonError>;

fn options() -> ReadOptions {
    ReadOptions::default()
        .with_checkpoints(CheckpointMode::Include)
        .with_movement(MovementMode::Counts)
}

struct Pending {
    identity: CheckpointIdentity,
    header_ms: u32,
    order: RecordOrder,
}

impl Pending {
    fn check(&mut self, meta: &CheckpointMetadata) -> Result<&mut RecordOrder> {
        if self.identity != meta.identity || self.header_ms != meta.time1 {
            return Err(Incomplete);
        }
        Ok(&mut self.order)
    }
}

enum Step<'a> {
    Begin,
    Rows {
        batch: ReplayRecords<'a>,
        first_field: u64,
        checkpoint: Option<usize>,
    },
    End(&'a CheckpointSummary),
    Other,
}

#[derive(Default)]
struct Sequence {
    branch: Option<String>,
    main: RecordOrder,
    pending: Option<Pending>,
    headers: Vec<u32>,
    fields: u64,
    actors: u64,
    failure: Option<ComparisonError>,
}

impl Sequence {
    // A rejected callback can have advanced either the order or the consumer.
    // Never let a caller resume the stream and publish partial comparisons.
    fn observe<'a>(
        &mut self,
        event: &ReplayEvent<'a>,
        consume: impl FnOnce(Step<'a>) -> Result<()>,
    ) -> Result<()> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        let result = self.advance(event).and_then(consume);
        self.failure = result.err();
        result
    }

    fn advance<'a>(&mut self, event: &ReplayEvent<'a>) -> Result<Step<'a>> {
        use CheckpointEvent::{Metadata, Records, Summary};
        use ReplayEvent::Checkpoint;

        if let ReplayEvent::Metadata(meta) = event {
            if self.branch.is_some() {
                return Err(Incomplete);
            }
            self.branch = Some(meta.header.replay_version.branch.clone());
            return Ok(Step::Other);
        }
        if self.branch.is_none() {
            return Err(Incomplete);
        }
        let (order, batch, checkpoint) = match event {
            ReplayEvent::Records(rows) => {
                if self.pending.is_some() {
                    return Err(Incomplete);
                }
                (&mut self.main, *rows, None)
            }
            Checkpoint(Metadata(meta)) => {
                if self.pending.is_some()
                    || meta.identity.checkpoint_index as usize != self.headers.len()
                {
                    return Err(Incomplete);
                }
                self.pending = Some(Pending {
                    identity: meta.identity.clone(),
                    header_ms: meta.time1,
                    order: RecordOrder::default(),
                });
                return Ok(Step::Begin);
            }
            Checkpoint(Records {
                checkpoint,
                records,
                ..
            }) => {
                let order = self.pending.as_mut().ok_or(Incomplete)?.check(checkpoint)?;
                (order, *records, Some(self.headers.len()))
            }
            Checkpoint(Summary(summary)) => {
                let mut pending = self.pending.take().ok_or(Incomplete)?;
                let order = pending.check(&summary.metadata)?;
                if !order.covers(summary.field_rows, summary.actor_rows, summary.packets) {
                    return Err(Incomplete);
                }
                if summary.non_finite_frame_times != 0 {
                    return Err(ComparisonError::NonFiniteTime);
                }
                self.fields = self.fields.checked_add(order.fields).ok_or(Incomplete)?;
                self.actors = self.actors.checked_add(order.actors).ok_or(Incomplete)?;
                self.headers.push(pending.header_ms);
                return Ok(Step::End(summary));
            }
            _ => return Ok(Step::Other),
        };
        Ok(Step::Rows {
            batch,
            first_field: order.record(batch).ok_or(Incomplete)?,
            checkpoint,
        })
    }

    fn finish(self, summary: &ReplaySummary) -> Result<Vec<u32>> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        let totals = &summary.checkpoints;
        if self.pending.is_some()
            || self.branch.as_ref() != Some(&summary.metadata.header.replay_version.branch)
            || summary.skipped_checkpoint_chunks != 0
            || !self
                .main
                .covers(summary.field_rows, summary.actor_rows, summary.packets)
            || self.headers.len() as u64 != totals.chunks
            || (self.fields, self.actors) != (totals.field_rows, totals.actor_rows)
        {
            return Err(Incomplete);
        }
        if summary.non_finite_frame_times != 0 {
            return Err(ComparisonError::NonFiniteTime);
        }
        Ok(self.headers)
    }
}

fn through<T>(rows: &[T], cutoff: u32, time: impl Fn(&T) -> u32) -> Option<&T> {
    let count = rows.partition_point(|row| time(row) <= cutoff);
    rows[..count].last()
}
