#![forbid(unsafe_code)]

//! Snapshots can precede later packets. Keep their rejections bounded and
//! separate until the main stream has flushed its unfinished fragments.

use std::io::Write;
use std::sync::Arc;

use crate::{CheckpointIdentity, ExportError, PartialRecord, PartialWriter};

pub const MAX_CHECKPOINT_PARTIAL_BYTES: usize = 64 << 20;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PartialStats {
    pub rows: u64,
    pub bits: u64,
}

impl PartialStats {
    pub(super) fn record(&mut self, row: &PartialRecord) {
        self.rows += 1;
        self.bits += row.bit_count;
    }
}

#[derive(Default)]
pub(super) struct SavedPartials {
    rows: Vec<PartialRecord>,
    bytes: usize,
}

impl SavedPartials {
    /// Admit a complete packet before copying or moving any payload. The charge
    /// includes row storage even for a zero-bit rejection.
    fn admit(
        &mut self,
        id: &CheckpointIdentity,
        rows: &[PartialRecord],
    ) -> Result<(), ExportError> {
        let fixed = size_of::<PartialRecord>().saturating_add(id.checkpoint_id.len());
        let mut next = self.bytes;
        for row in rows {
            next = next
                .saturating_add(fixed)
                .saturating_add(row.raw_bits.len());
            if next > MAX_CHECKPOINT_PARTIAL_BYTES {
                return Err(ExportError::Usage(format!(
                    "checkpoint partial rows exceed the {MAX_CHECKPOINT_PARTIAL_BYTES}-byte buffer limit"
                )));
            }
        }
        self.bytes = next;
        Ok(())
    }

    fn append(&mut self, id: &CheckpointIdentity, rows: impl Iterator<Item = PartialRecord>) {
        self.rows.extend(rows.map(|row| PartialRecord {
            source: "checkpoint",
            checkpoint_id: Some(Arc::clone(&id.checkpoint_id)),
            ..row
        }));
    }

    pub(super) fn store(
        &mut self,
        id: &CheckpointIdentity,
        rows: &[PartialRecord],
    ) -> Result<(), ExportError> {
        self.admit(id, rows)?;
        self.append(id, rows.iter().cloned());
        Ok(())
    }

    pub(super) fn drain(
        &mut self,
        id: &CheckpointIdentity,
        rows: &mut Vec<PartialRecord>,
    ) -> Result<(), ExportError> {
        self.admit(id, rows)?;
        self.append(id, rows.drain(..));
        Ok(())
    }

    pub(super) fn append_to<W: Write + Send>(
        self,
        writer: &mut PartialWriter<W>,
    ) -> Result<PartialStats, ExportError> {
        let mut totals = PartialStats::default();
        for row in self.rows {
            totals.record(&row);
            writer.push(row)?;
        }
        Ok(totals)
    }
}
