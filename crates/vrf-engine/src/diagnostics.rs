#![forbid(unsafe_code)]

//! A bounded distribution of failed stream offsets. Samples are optional and
//! do not affect cell admission, ordering or the count reconciliation.

use std::{cmp::Reverse, sync::Arc};
use vrf_base::{BitSpan, json::hex_digits};
use vrf_net::{NetStats, StreamFailure, StreamFailureCause, StreamKind};
use vrf_records::FxHashMap;

pub const MAX_FAILURE_CELLS: usize = 4096;
pub const MAX_SAMPLES_PER_CELL: usize = 3;
pub const MAX_SAMPLE_PAYLOAD_BYTES: usize = 96;

#[derive(Clone, Debug, Hash, Eq, PartialEq, Ord, PartialOrd)]
pub struct FailureKey {
    pub kind: StreamKind,
    pub cause: StreamFailureCause,
    pub group_path: Arc<str>,
    pub function_count: u32,
    pub record_handle: Option<u32>,
    pub consumed_bits: u64,
    pub payload_preserved: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FailureCell {
    pub count: u64,
    pub bit_count_total: u64,
    pub consumed_bits_total: u64,
    pub abandoned_bits_total: u64,
    pub samples: Vec<FailureSample>,
}

impl FailureCell {
    fn add(&mut self, other: Self, samples: bool) {
        self.count += other.count;
        self.bit_count_total += other.bit_count_total;
        self.consumed_bits_total += other.consumed_bits_total;
        self.abandoned_bits_total += other.abandoned_bits_total;
        if samples {
            let spare = MAX_SAMPLES_PER_CELL - self.samples.len();
            self.samples.extend(other.samples.into_iter().take(spare));
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FailureSample {
    pub actor_net_guid: u32,
    pub bit_count: u32,
    pub abandoned_bits: u64,
    pub record_offset: Option<u64>,
    pub payload_hex: String,
    pub payload_truncated: bool,
}

#[derive(Default, Clone, Debug)]
pub struct FailureAggregate {
    total: u64,
    preserved: u64,
    payloads: bool,
    cells: FxHashMap<FailureKey, FailureCell>,
    overflow: FailureCell,
}

impl FailureAggregate {
    pub fn new(retain_payloads: bool) -> Self {
        Self {
            payloads: retain_payloads,
            ..Self::default()
        }
    }

    fn entry(&mut self, key: FailureKey) -> (&mut FailureCell, bool) {
        if self.cells.len() >= MAX_FAILURE_CELLS {
            return match self.cells.get_mut(&key) {
                Some(cell) => (cell, self.payloads),
                None => (&mut self.overflow, false),
            };
        }
        (self.cells.entry(key).or_default(), self.payloads)
    }

    pub(crate) fn record(&mut self, f: &StreamFailure, group: &Arc<str>, payload: BitSpan<'_>) {
        self.total += 1;
        self.preserved += u64::from(f.payload_preserved);
        let (cell, sample) = self.entry(FailureKey {
            kind: f.kind,
            cause: f.cause,
            group_path: Arc::clone(group),
            function_count: f.function_count,
            record_handle: f.record_handle,
            consumed_bits: f.consumed_bits,
            payload_preserved: f.payload_preserved,
        });
        cell.count += 1;
        cell.bit_count_total += u64::from(f.bit_count);
        cell.consumed_bits_total += f.consumed_bits;
        cell.abandoned_bits_total += f.remaining_bits;
        if sample && cell.samples.len() < MAX_SAMPLES_PER_CELL {
            let take = payload.bit_len().min((MAX_SAMPLE_PAYLOAD_BYTES * 8) as u64);
            let mut buffer = [0; MAX_SAMPLE_PAYLOAD_BYTES];
            let len = take.div_ceil(8) as usize;
            let prefix = if f.record_offset.is_some() {
                // Independent envelopes include the decoded high padding bits.
                &payload.data()[..len]
            } else {
                // An attached tail starts partway into its parent's window.
                let prefix = &mut buffer[..len];
                if take == 0 || payload.cursor().copy_bits_to(prefix, take).is_err() {
                    return;
                }
                prefix
            };
            cell.samples.push(FailureSample {
                actor_net_guid: f.actor_net_guid.0,
                bit_count: f.bit_count,
                abandoned_bits: f.remaining_bits,
                record_offset: f.record_offset,
                payload_hex: hex_digits(prefix).collect(),
                payload_truncated: take < payload.bit_len(),
            });
        }
    }

    /// Fold one snapshot in sorted key order, including its overflow.
    pub fn absorb(&mut self, other: Self) {
        self.total += other.total;
        self.preserved += other.preserved;
        self.overflow.add(other.overflow, false);
        let mut cells: Vec<_> = other.cells.into_iter().collect();
        cells.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        for (key, source) in cells {
            let (dest, samples) = self.entry(key);
            dest.add(source, samples);
        }
    }

    pub fn total_failures(&self) -> u64 {
        self.total
    }
    pub fn preserved_unresolved(&self) -> u64 {
        self.preserved
    }
    pub fn real_loss(&self) -> u64 {
        self.total - self.preserved
    }
    pub fn overflow(&self) -> &FailureCell {
        &self.overflow
    }
    pub fn retains_payloads(&self) -> bool {
        self.payloads
    }

    pub fn reconciles(&self, network: &NetStats) -> bool {
        network
            .field_stream_failures
            .checked_add(network.rpc_stream_failures)
            == Some(self.total)
            && network.unresolved_rpc_payloads_preserved == self.preserved
    }

    /// Descending frequency followed by the key's natural order.
    pub fn cells_sorted(&self) -> Vec<(&FailureKey, &FailureCell)> {
        let mut cells: Vec<_> = self.cells.iter().collect();
        cells.sort_unstable_by_key(|&(key, cell)| (Reverse(cell.count), key));
        cells
    }
}
