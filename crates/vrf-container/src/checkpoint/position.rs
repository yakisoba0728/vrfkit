//! Position evidence from the checkpoint header only. This says nothing
//! about the archive's clock or the existence of a subsequent round start.

use super::{CheckpointChunk, CheckpointHeader};
use crate::measured::release;

/// A verified pair of header numbers. File-order counting is independent
/// of this claim. Use [Self::matches_order] to compare the two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CheckpointPosition {
    /// Zero-based suffix in the measured ID format.
    pub checkpoint_index: u32,
    /// One-based decimal metadata, equal to the ReplayData count up to
    /// this checkpoint on the measured files.
    pub replay_data_count: u32,
    pub time_ms: u32,
    pub archive_size: u32,
}

impl CheckpointPosition {
    /// Require both file-order counts. Do not join streams by textual ID.
    #[must_use]
    pub fn matches_order(self, checkpoint_index: u32, replay_data_count: u64) -> bool {
        self.checkpoint_index == checkpoint_index
            && u64::from(self.replay_data_count) == replay_data_count
    }
}

fn position(
    branch: &str,
    id: &str,
    group: &str,
    metadata: &str,
    times: (u32, u32),
    archive_size: usize,
    trailing: usize,
) -> Option<CheckpointPosition> {
    release(branch)?;
    if group != "checkpoint"
        || times.0 != times.1
        || trailing != 0
        || !(4..=i32::MAX as usize).contains(&archive_size)
    {
        return None;
    }
    let checkpoint_index = decimal(id.strip_prefix("checkpoint")?)?;
    let replay_data_count = decimal(metadata)?;
    if checkpoint_index.checked_add(1)? != replay_data_count {
        return None;
    }
    Some(CheckpointPosition {
        checkpoint_index,
        replay_data_count,
        time_ms: times.0,
        archive_size: archive_size as u32,
    })
}

fn decimal(value: &str) -> Option<u32> {
    if value.len() > 10
        || value.len() > 1 && value.starts_with('0')
        || !value.bytes().all(|x| x.is_ascii_digit())
    {
        return None;
    }
    value.parse().ok()
}

impl CheckpointHeader {
    /// Check the measured header pattern without reading the archive.
    #[must_use]
    pub fn position(&self, branch: &str) -> Option<CheckpointPosition> {
        position(
            branch,
            &self.id,
            &self.group,
            &self.metadata,
            (self.time1, self.time2),
            self.archive.end.checked_sub(self.archive.start)?,
            self.trailing_bytes,
        )
    }
}

impl CheckpointChunk<'_> {
    /// Check the measured header pattern and declared archive length.
    /// This does not decompress the archive or validate its contents.
    #[must_use]
    pub fn position(&self, branch: &str) -> Option<CheckpointPosition> {
        if usize::try_from(self.size_in_bytes).ok()? != self.archive.len() {
            return None;
        }
        position(
            branch,
            &self.id,
            &self.group,
            &self.metadata,
            (self.time1, self.time2),
            self.archive.len(),
            self.trailing_bytes,
        )
    }
}
