//! Exact main-stream predecessors for short checkpoint property windows.

use std::sync::Arc;

use vrf_schema::FxHashMap;

use super::{CheckpointEvent, CheckpointMetadata};
use crate::{FieldRecord, FieldValue, ReplayEvent, ReplaySummary};

/// Counts for one checkpoint. Matching numeric references do not establish
/// that the same object is present in both registries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct CheckpointComparison {
    /// Eligible snapshot rows, partitioned by the following four counts.
    pub checked: u64,
    /// Width and all bits agree at the inclusive frame cutoff.
    pub equal: u64,
    /// An eligible main predecessor exists but differs in width or bits.
    pub unequal: u64,
    /// No eligible main row with this identity anywhere in the replay.
    pub no_stream: u64,
    /// A matching stream exists but starts after the frame.
    pub no_prior: u64,
    /// Subset of `unequal` with different widths.
    pub width_changes: u64,
    /// Matches using the first chunk header time instead.
    pub header_equal: u64,
    /// Matched only at the frame cutoff.
    pub gained: u64,
    /// Matched only at the header cutoff.
    pub lost: u64,
    /// A main write occurred at the exact frame millisecond.
    pub same_time: u64,
    /// Subset of `same_time` whose last such write disagrees.
    pub same_time_unequal: u64,
}

/// A missing or unreliable input to a checkpoint comparison.
#[derive(Clone, Copy, Debug, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum ComparisonError {
    #[error("incomplete main or checkpoint callbacks")]
    Incomplete,
    #[error("non-finite frame time cannot be used as a comparison cutoff")]
    NonFiniteTime,
    #[error("invalid short property payload or padding")]
    InvalidWindow,
}

/// Collect short properties during one read with checkpoints enabled.
///
/// Match actor, optional object, full group, name, handle, checksum and
/// value kind. Retain only 1-64 bit raw, integer, floating and boolean
/// property windows. RPCs, derived children and strings are excluded.
/// Storage grows with the retained rows. Never substitute a later value.
///
/// ```no_run
/// use vrfkit::{CheckpointComparator, ReplayReader, ReadOptions};
/// let mut index = CheckpointComparator::default();
/// let options = ReadOptions::default().with_checkpoints(true).with_movement_rows(false);
/// let replay = ReplayReader.read_path_with_options("match.vrf", options, |event| {
///     index.observe(&event)
/// })?;
/// for (i, counts) in index.finish(&replay)?.iter().enumerate() {
///     println!("snapshot {i} matched {} of {}", counts.equal, counts.checked);
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Default)]
pub struct CheckpointComparator {
    streams: FxHashMap<Identity, Stream>,
    headers: Vec<u32>,
    pending: Option<Snapshot>,
    branch: Option<String>,
    fields: u64,
    checkpoint_fields: u64,
    error: Option<ComparisonError>,
}

struct Snapshot {
    id: Arc<str>,
    header: u32,
    fields: u64,
}

impl Snapshot {
    fn matches(&self, metadata: &CheckpointMetadata, index: usize) -> bool {
        metadata.identity.checkpoint_index as usize == index
            && metadata.identity.checkpoint_id == self.id
            && metadata.time1 == self.header
    }
}

#[derive(PartialEq, Eq, Hash)]
struct Identity {
    actor: u32,
    object: Option<u32>,
    group: Arc<str>,
    name: Arc<str>,
    handle: u32,
    checksum: u32,
    kind: std::mem::Discriminant<FieldValue>,
}

#[derive(Default)]
struct Stream {
    main: Vec<Sample>,
    saved: Vec<(usize, Sample)>,
}

#[derive(Clone, Copy)]
struct Sample {
    time: u32,
    bits: u32,
    value: u64,
}

impl Sample {
    fn matches(self, other: &Self) -> bool {
        self.bits == other.bits && self.value == other.value
    }

    fn read(field: &FieldRecord, raw: &[u8]) -> Result<Self, ComparisonError> {
        let bits = field.bit_count;
        if raw.len() != (bits as usize).div_ceil(8)
            || (bits % 8 != 0 && raw[raw.len() - 1] >> (bits % 8) != 0)
        {
            return Err(ComparisonError::InvalidWindow);
        }
        let mut bytes = [0; 8];
        bytes[..raw.len()].copy_from_slice(raw);
        Ok(Self {
            time: field.time_ms,
            bits,
            value: u64::from_le_bytes(bytes),
        })
    }
}

impl Stream {
    fn prior(&self, time: u32) -> Option<&Sample> {
        let end = self.main.partition_point(|row| row.time <= time);
        self.main[..end].last()
    }

    fn compare(&mut self, headers: &[u32], out: &mut [CheckpointComparison]) {
        if self.saved.is_empty() {
            return;
        }
        // Stable sorting preserves physical order for same-millisecond writes.
        self.main.sort_by_key(|row| row.time);
        for &(i, saved) in &self.saved {
            let prior = self.prior(saved.time);
            let frame = prior.is_some_and(|row| saved.matches(row));
            let header = self.prior(headers[i]).is_some_and(|row| saved.matches(row));
            let counts = &mut out[i];
            counts.checked += 1;
            counts.header_equal += u64::from(header);
            counts.gained += u64::from(frame && !header);
            counts.lost += u64::from(header && !frame);
            match prior {
                None if self.main.is_empty() => counts.no_stream += 1,
                None => counts.no_prior += 1,
                Some(row) => {
                    counts.equal += u64::from(frame);
                    counts.unequal += u64::from(!frame);
                    counts.width_changes += u64::from(row.bits != saved.bits);
                    if row.time == saved.time {
                        counts.same_time += 1;
                        counts.same_time_unequal += u64::from(!frame);
                    }
                }
            }
        }
    }
}

impl CheckpointComparator {
    /// Feed every callback in file order. A refusal invalidates this index.
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), ComparisonError> {
        if let Some(error) = self.error {
            return Err(error);
        }
        let result = self.record(event);
        self.error = result.err();
        result
    }

    fn record(&mut self, event: &ReplayEvent<'_>) -> Result<(), ComparisonError> {
        use ComparisonError::Incomplete;
        match event {
            ReplayEvent::Metadata(meta) if self.branch.is_none() => {
                self.branch = Some(meta.header.replay_version.branch.clone());
                Ok(())
            }
            ReplayEvent::Metadata(_) => Err(Incomplete),
            _ if self.branch.is_none() => Err(Incomplete),
            ReplayEvent::Records(_) if self.pending.is_some() => Err(Incomplete),
            ReplayEvent::Records(batch) => {
                self.fields += batch.fields.len() as u64;
                self.collect(batch.fields, None)
            }
            ReplayEvent::Checkpoint(CheckpointEvent::Metadata(meta)) => {
                if self.pending.is_some()
                    || meta.identity.checkpoint_index as usize != self.headers.len()
                {
                    return Err(Incomplete);
                }
                self.pending = Some(Snapshot {
                    id: meta.identity.checkpoint_id.clone(),
                    header: meta.time1,
                    fields: 0,
                });
                Ok(())
            }
            ReplayEvent::Checkpoint(CheckpointEvent::Records {
                checkpoint,
                records,
                ..
            }) => {
                let i = self.headers.len();
                let pending = self.pending.as_mut().ok_or(Incomplete)?;
                if !pending.matches(checkpoint, i) {
                    return Err(Incomplete);
                }
                pending.fields += records.fields.len() as u64;
                self.collect(records.fields, Some(i))
            }
            ReplayEvent::Checkpoint(CheckpointEvent::Summary(summary)) => {
                let pending = self.pending.take().ok_or(Incomplete)?;
                if !pending.matches(&summary.metadata, self.headers.len())
                    || pending.fields != summary.field_rows
                {
                    return Err(Incomplete);
                }
                if summary.non_finite_frame_times != 0 {
                    return Err(ComparisonError::NonFiniteTime);
                }
                self.checkpoint_fields += pending.fields;
                self.headers.push(pending.header);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn collect(
        &mut self,
        fields: &[FieldRecord],
        checkpoint: Option<usize>,
    ) -> Result<(), ComparisonError> {
        for row in fields {
            if !(1..=64).contains(&row.bit_count) || row.value_str().is_some() {
                continue;
            }
            let (Some(checksum), Some(name), Some(raw)) = (
                row.compatible_checksum,
                &row.field_name,
                row.raw_bits.as_deref(),
            ) else {
                continue;
            };
            if name.contains(['.', '['])
                || row.group_path.contains(':')
                || row.group_path.ends_with(vrf_schema::CLASS_NET_CACHE_SUFFIX)
            {
                continue;
            }
            let sample = Sample::read(row, raw)?;
            let stream = self
                .streams
                .entry(Identity {
                    actor: row.actor_net_guid,
                    object: row.object_net_guid,
                    group: row.group_path.clone(),
                    name: name.clone(),
                    handle: row.handle,
                    checksum,
                    kind: std::mem::discriminant(&row.value),
                })
                .or_default();
            if let Some(i) = checkpoint {
                stream.saved.push((i, sample));
            } else {
                stream.main.push(sample);
            }
        }
        Ok(())
    }

    /// Compare after a successful read, in checkpoint index order. Reject
    /// skipped snapshots and non-finite clocks instead of comparing at zero.
    pub fn finish(
        self,
        replay: &ReplaySummary,
    ) -> Result<Vec<CheckpointComparison>, ComparisonError> {
        if let Some(error) = self.error {
            return Err(error);
        }
        if self.branch.as_ref() != Some(&replay.metadata.header.replay_version.branch)
            || self.pending.is_some()
            || replay.skipped_checkpoint_chunks != 0
            || self.headers.len() as u64 != replay.checkpoints.chunks
            || self.fields != replay.field_rows
            || self.checkpoint_fields != replay.checkpoints.field_rows
        {
            return Err(ComparisonError::Incomplete);
        }
        if replay.non_finite_frame_times != 0 {
            return Err(ComparisonError::NonFiniteTime);
        }
        let mut out = vec![CheckpointComparison::default(); self.headers.len()];
        for mut stream in self.streams.into_values() {
            stream.compare(&self.headers, &mut out);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(time_ms: u32, value: u8) -> FieldRecord {
        FieldRecord {
            time_ms,
            packet_id: 1,
            channel_index: 1,
            actor_net_guid: 2,
            object_net_guid: None,
            group_path: "Example".into(),
            handle: 3,
            field_name: Some("Value".into()),
            compatible_checksum: Some(4),
            bit_count: 8,
            raw_bits: Some([value].as_slice().into()),
            value: FieldValue::None,
        }
    }

    #[test]
    fn compare_each_rows_time_and_preserve_last_equal_time_write() {
        let mut cmp = CheckpointComparator::default();
        let mut other = sample(11, 9);
        other.actor_net_guid = 4;
        cmp.collect(&[sample(11, 2), sample(10, 1), sample(11, 3), other], None)
            .unwrap();
        let mut wider = sample(11, 3);
        wider.bit_count = 16;
        wider.raw_bits.as_mut().unwrap().push(0);
        let mut missing = sample(11, 3);
        missing.object_net_guid = Some(0);
        cmp.collect(
            &[sample(11, 3), sample(11, 1), wider, missing, sample(9, 2)],
            Some(0),
        )
        .unwrap();
        cmp.collect(&[sample(10, 1)], Some(1)).unwrap();
        let mut out = [CheckpointComparison::default(); 2];
        for stream in cmp.streams.values_mut() {
            stream.compare(&[10, 11], &mut out);
        }
        assert_eq!(
            out[0],
            CheckpointComparison {
                checked: 5,
                equal: 1,
                unequal: 2,
                no_stream: 1,
                no_prior: 1,
                width_changes: 1,
                header_equal: 1,
                gained: 1,
                lost: 1,
                same_time: 3,
                same_time_unequal: 2,
            }
        );
        assert_eq!(out[1].gained, 1);
        assert_eq!(out[1].equal, 1);
    }

    #[test]
    fn no_comparison_for_derived_fields_missing_windows_or_strings() {
        let mut cmp = CheckpointComparator::default();
        let mut rows = vec![sample(1, 2); 7];
        rows[0].field_name = Some("Items[0]".into());
        rows[1].group_path = "Example_ClassNetCache".into();
        rows[2].group_path = "Example:Call".into();
        rows[3].value = FieldValue::Str("two".into());
        rows[4].raw_bits = None;
        rows[5].compatible_checksum = None;
        rows[6].bit_count = 65;
        cmp.collect(&rows, Some(0)).unwrap();
        assert!(cmp.streams.is_empty());
        let mut bad = sample(1, 2);
        bad.bit_count = 1;
        assert_eq!(
            cmp.collect(&[bad], None),
            Err(ComparisonError::InvalidWindow)
        );
    }
}
