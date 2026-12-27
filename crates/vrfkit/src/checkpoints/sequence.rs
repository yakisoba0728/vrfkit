//! Shared callback and population checks for checkpoint comparisons.

use super::{CheckpointEvent, CheckpointMetadata, ComparisonError};
use crate::{ReplayEvent, ReplayRecords, ReplaySummary, reader::RecordOrder};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Inputs {
    headers: Vec<u32>,
    pending: Option<Snapshot>,
    branch: Option<String>,
    main: RecordOrder,
    saved_fields: u64,
    saved_actors: u64,
}

struct Snapshot {
    id: Arc<str>,
    header: u32,
    rows: RecordOrder,
}

impl Snapshot {
    fn matches(&self, metadata: &CheckpointMetadata, index: usize) -> bool {
        metadata.identity.checkpoint_index as usize == index
            && metadata.identity.checkpoint_id == self.id
            && metadata.time1 == self.header
    }
}

pub(super) struct Batch<'a> {
    pub records: ReplayRecords<'a>,
    pub checkpoint: Option<usize>,
    pub start: u64,
}

impl<'a> Batch<'a> {
    fn record(
        order: &mut RecordOrder,
        records: ReplayRecords<'a>,
        checkpoint: Option<usize>,
    ) -> Result<Option<Self>, ComparisonError> {
        let start = order.record(records).ok_or(ComparisonError::Incomplete)?;
        Ok(Some(Self {
            records,
            checkpoint,
            start,
        }))
    }
}

impl Inputs {
    pub(super) fn observe<'a>(
        &mut self,
        event: &ReplayEvent<'a>,
    ) -> Result<Option<Batch<'a>>, ComparisonError> {
        use ComparisonError::Incomplete;
        let index = self.headers.len();
        match event {
            ReplayEvent::Metadata(meta) if self.branch.is_none() => {
                self.branch = Some(meta.header.replay_version.branch.clone());
            }
            ReplayEvent::Metadata(_) => return Err(Incomplete),
            _ if self.branch.is_none() => return Err(Incomplete),
            ReplayEvent::Records(_) if self.pending.is_some() => return Err(Incomplete),
            ReplayEvent::Records(records) => return Batch::record(&mut self.main, *records, None),
            ReplayEvent::Checkpoint(CheckpointEvent::Metadata(meta)) => {
                if self.pending.is_some() || meta.identity.checkpoint_index as usize != index {
                    return Err(Incomplete);
                }
                self.pending = Some(Snapshot {
                    id: meta.identity.checkpoint_id.clone(),
                    header: meta.time1,
                    rows: RecordOrder::default(),
                });
            }
            ReplayEvent::Checkpoint(CheckpointEvent::Records {
                checkpoint,
                records,
                ..
            }) => {
                let pending = self.pending.as_mut().ok_or(Incomplete)?;
                if !pending.matches(checkpoint, index) {
                    return Err(Incomplete);
                }
                return Batch::record(&mut pending.rows, *records, Some(index));
            }
            ReplayEvent::Checkpoint(CheckpointEvent::Summary(summary)) => {
                let pending = self.pending.take().ok_or(Incomplete)?;
                if !pending.matches(&summary.metadata, index)
                    || !pending
                        .rows
                        .covers(summary.field_rows, summary.actor_rows, summary.packets)
                {
                    return Err(Incomplete);
                }
                if summary.non_finite_frame_times != 0 {
                    return Err(ComparisonError::NonFiniteTime);
                }
                self.saved_fields += pending.rows.fields;
                self.saved_actors += pending.rows.actors;
                self.headers.push(pending.header);
            }
            _ => {}
        }
        Ok(None)
    }

    pub(super) fn finish(self, replay: &ReplaySummary) -> Result<Vec<u32>, ComparisonError> {
        if self.branch.as_ref() != Some(&replay.metadata.header.replay_version.branch)
            || self.pending.is_some()
            || replay.skipped_checkpoint_chunks != 0
            || self.headers.len() as u64 != replay.checkpoints.chunks
            || !self
                .main
                .covers(replay.field_rows, replay.actor_rows, replay.packets)
            || self.saved_fields != replay.checkpoints.field_rows
            || self.saved_actors != replay.checkpoints.actor_rows
        {
            return Err(ComparisonError::Incomplete);
        }
        if replay.non_finite_frame_times != 0 {
            return Err(ComparisonError::NonFiniteTime);
        }
        Ok(self.headers)
    }
}
