//! Bounded diagnostics by failure and stream offset. All failures count,
//! including those beyond the cell and sample limits. Compare totals to
//! the same pass's network counters before subtracting preserved payloads.
//! Only explicit payload sampling retains bytes.

use std::sync::Arc;

use vrf_bitio::BitReader;
use vrf_net::pipeline::{StreamFailure, StreamFailureCause, StreamKind};
use vrf_net::stats::NetStats;
use vrf_schema::FxHashMap;

pub const MAX_SAMPLES_PER_CELL: usize = 3;

/// Additional keys share the overflow cell.
pub const MAX_FAILURE_CELLS: usize = 4096;

pub const MAX_SAMPLE_PAYLOAD_BYTES: usize = 96;

#[derive(Debug, Default, Clone)]
pub struct FailureCell {
    pub count: u64,
    pub bit_count_total: u64,
    pub consumed_bits_total: u64,
    pub abandoned_bits_total: u64,
    pub samples: Vec<FailureSample>,
}

impl FailureCell {
    fn add(&mut self, other: &Self) {
        self.count += other.count;
        self.bit_count_total += other.bit_count_total;
        self.consumed_bits_total += other.consumed_bits_total;
        self.abandoned_bits_total += other.abandoned_bits_total;
    }
}

/// An opted-in sample, with at most the first [`MAX_SAMPLE_PAYLOAD_BYTES`] bytes.
#[derive(Debug, Clone)]
pub struct FailureSample {
    pub actor_net_guid: u32,
    pub bit_count: u32,
    pub abandoned_bits: u64,
    pub record_offset: Option<u64>,
    pub payload_hex: String,
    pub payload_truncated: bool,
}

/// The consumed bit offset distinguishes failures of the same kind and cause.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FailureKey {
    pub kind: StreamKind,
    pub cause: StreamFailureCause,
    /// Preserve the resolver's exact result, including unresolved names.
    pub group_path: Arc<str>,
    /// Zero for RepLayout and unresolved functions.
    pub function_count: u32,
    /// Handle of the failing record, when the walk tracked one.
    pub record_handle: Option<u32>,
    pub consumed_bits: u64,
    /// Whether every bit in the failed stream reached a raw preservation row.
    pub payload_preserved: bool,
}

impl FailureKey {
    fn new(failure: &StreamFailure, group_path: Arc<str>) -> Self {
        Self {
            kind: failure.kind,
            cause: failure.cause,
            group_path,
            function_count: failure.function_count,
            record_handle: failure.record_handle,
            consumed_bits: failure.consumed_bits,
            payload_preserved: failure.payload_preserved,
        }
    }
}

/// The bounded aggregate for one pass (main ReplayData or checkpoint).
#[derive(Debug, Clone)]
pub struct FailureAggregate {
    cells: FxHashMap<FailureKey, FailureCell>,
    /// Failures whose key arrived after the distinct-cell cap was reached.
    overflow: FailureCell,
    total_failures: u64,
    preserved_unresolved: u64,
    /// Whether decoded payload bytes may be retained in bounded samples.
    retain_payloads: bool,
}

impl Default for FailureAggregate {
    fn default() -> Self {
        Self::new(false)
    }
}

impl FailureAggregate {
    pub fn new(retain_payloads: bool) -> Self {
        Self {
            cells: FxHashMap::default(),
            overflow: FailureCell::default(),
            total_failures: 0,
            preserved_unresolved: 0,
            retain_payloads,
        }
    }

    /// The framing callbacks supply counts and samples separately.
    pub fn note_failure(&mut self, failure: &StreamFailure, group_path: Arc<str>) {
        let key = FailureKey::new(failure, group_path);
        let cell = Self::cell(&mut self.cells, key).unwrap_or(&mut self.overflow);
        cell.count += 1;
        cell.bit_count_total += u64::from(failure.bit_count);
        cell.consumed_bits_total += failure.consumed_bits;
        cell.abandoned_bits_total += failure.remaining_bits;
        self.total_failures += 1;
        if failure.payload_preserved {
            self.preserved_unresolved += 1;
        }
    }

    /// Sample a byte slice already materialized by framing.
    pub fn note_payload(&mut self, failure: &StreamFailure, group_path: &Arc<str>, payload: &[u8]) {
        self.note_sample(failure, group_path, payload.len(), |take| {
            Some(hex(&payload[..take]))
        });
    }

    /// A tail can start at any bit. Require the entire declared window even
    /// when only its prefix will be sampled. Leave the raw row untouched.
    pub fn note_tail(
        &mut self,
        failure: &StreamFailure,
        group_path: &Arc<str>,
        mut reader: BitReader<'_>,
    ) {
        let bits = u64::from(failure.bit_count);
        if bits == 0 || bits > reader.bits_remaining() {
            return;
        }
        self.note_sample(failure, group_path, bits.div_ceil(8) as usize, |take| {
            let mut prefix = [0; MAX_SAMPLE_PAYLOAD_BYTES];
            let sample = &mut prefix[..take];
            reader
                .copy_bits_to(sample, bits.min((take * 8) as u64))
                .ok()?;
            Some(hex(sample))
        });
    }

    fn note_sample(
        &mut self,
        failure: &StreamFailure,
        group_path: &Arc<str>,
        bytes: usize,
        encode: impl FnOnce(usize) -> Option<String>,
    ) {
        if !self.retain_payloads {
            return;
        }
        let key = FailureKey::new(failure, Arc::clone(group_path));
        let Some(cell) = Self::cell(&mut self.cells, key) else {
            return;
        };
        if cell.samples.len() >= MAX_SAMPLES_PER_CELL {
            return;
        }
        let Some(payload_hex) = encode(bytes.min(MAX_SAMPLE_PAYLOAD_BYTES)) else {
            return;
        };
        cell.samples.push(FailureSample {
            actor_net_guid: failure.actor_net_guid.0,
            bit_count: failure.bit_count,
            abandoned_bits: failure.remaining_bits,
            record_offset: failure.record_offset,
            payload_hex,
            payload_truncated: bytes > MAX_SAMPLE_PAYLOAD_BYTES,
        });
    }

    fn cell(
        cells: &mut FxHashMap<FailureKey, FailureCell>,
        key: FailureKey,
    ) -> Option<&mut FailureCell> {
        if cells.len() < MAX_FAILURE_CELLS || cells.contains_key(&key) {
            Some(cells.entry(key).or_default())
        } else {
            None
        }
    }

    /// Merge checkpoint counters. The receiver controls payload retention.
    pub fn absorb(&mut self, other: Self) {
        self.total_failures += other.total_failures;
        self.preserved_unresolved += other.preserved_unresolved;
        self.overflow.add(&other.overflow);
        let mut other_cells: Vec<_> = other.cells.into_iter().collect();
        other_cells.sort_by(|(a, _), (b, _)| a.cmp(b));
        for (key, other_cell) in other_cells {
            let Some(cell) = Self::cell(&mut self.cells, key) else {
                self.overflow.add(&other_cell);
                continue;
            };
            cell.add(&other_cell);
            if self.retain_payloads {
                let free = MAX_SAMPLES_PER_CELL - cell.samples.len();
                cell.samples
                    .extend(other_cell.samples.into_iter().take(free));
            }
        }
    }

    pub fn total_failures(&self) -> u64 {
        self.total_failures
    }

    pub fn preserved_unresolved(&self) -> u64 {
        self.preserved_unresolved
    }

    /// Failed streams without full preservation, including partially emitted ones.
    pub fn real_loss(&self) -> u64 {
        self.total_failures - self.preserved_unresolved
    }

    /// Check the failure total and the preserved subset against the same pass.
    pub fn reconciles(&self, net: &NetStats) -> bool {
        net.field_stream_failures
            .checked_add(net.rpc_stream_failures)
            == Some(self.total_failures)
            && self.preserved_unresolved == net.unresolved_rpc_payloads_preserved
    }

    /// Failures counted exactly but omitted from keyed cells after the cap.
    pub fn overflow(&self) -> &FailureCell {
        &self.overflow
    }

    /// Whether raw decoded payload bytes were explicitly enabled.
    pub fn retains_payloads(&self) -> bool {
        self.retain_payloads
    }

    /// Descending count with stable key order for ties.
    pub fn cells_sorted(&self) -> Vec<(&FailureKey, &FailureCell)> {
        let mut cells: Vec<(&FailureKey, &FailureCell)> = self.cells.iter().collect();
        cells.sort_by(|(a, ac), (b, bc)| bc.count.cmp(&ac.count).then_with(|| a.cmp(b)));
        cells
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len() * 2);
    output.extend(crate::json::hex_digits(bytes));
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use vrf_net::types::NetworkGuid;

    fn failure(kind: StreamKind, cause: StreamFailureCause, consumed: u64) -> StreamFailure {
        StreamFailure {
            kind,
            actor_net_guid: NetworkGuid(7),
            bit_count: 200,
            function_count: 0,
            consumed_bits: consumed,
            remaining_bits: 200 - consumed,
            cause,
            record_handle: Some(3),
            record_offset: Some(consumed),
            payload_preserved: false,
        }
    }

    #[test]
    fn real_loss_keeps_rep_layout_and_rpc_apart() {
        let mut agg = FailureAggregate::default();
        let field = failure(
            StreamKind::RepLayout,
            StreamFailureCause::AbandonedTail,
            185,
        );
        let rpc = failure(StreamKind::Rpc, StreamFailureCause::ReadError, 0);
        agg.note_failure(
            &field,
            Arc::from("/Script/ShooterGame.AresAbilitySystemComponent"),
        );
        agg.note_failure(&rpc, Arc::from("SomeUnresolved"));
        assert_eq!(agg.total_failures(), 2);
        assert_eq!(agg.preserved_unresolved(), 0);
        assert_eq!(agg.real_loss(), 2);
        let cells = agg.cells_sorted();
        assert_eq!(cells.len(), 2);
        assert_eq!(cells[0].0.kind, StreamKind::RepLayout);
        assert_eq!(cells[0].0.cause, StreamFailureCause::AbandonedTail);
        assert_eq!(cells[1].0.kind, StreamKind::Rpc);
        assert_eq!(cells[1].0.cause, StreamFailureCause::ReadError);
    }

    #[test]
    fn reconciles_checks_both_invariants_against_net_stats() {
        let mut agg = FailureAggregate::default();
        let mut rpc = failure(StreamKind::Rpc, StreamFailureCause::ReadError, 0);
        rpc.payload_preserved = true;
        let field = failure(StreamKind::RepLayout, StreamFailureCause::ReadError, 9);
        agg.note_failure(&field, "A".into());
        agg.note_failure(&rpc, "B".into());
        let net = |field, rpc, preserved| {
            let mut stats = NetStats::default();
            stats.field_stream_failures = field;
            stats.rpc_stream_failures = rpc;
            stats.unresolved_rpc_payloads_preserved = preserved;
            stats
        };
        assert!(agg.reconciles(&net(1, 1, 1)));
        for wrong in [
            net(1, 2, 1),
            net(0, 1, 1),
            net(1, 1, 0),
            net(u64::MAX, 3, 1),
        ] {
            assert!(!agg.reconciles(&wrong));
        }
    }

    #[test]
    fn absorb_adds_counts_and_fills_samples() {
        let path = Arc::from("/Script/ShooterGame.X");
        let f = failure(
            StreamKind::RepLayout,
            StreamFailureCause::AbandonedTail,
            100,
        );
        let mut main = FailureAggregate::new(true);
        for _ in 0..4 {
            main.note_payload(&f, &path, &[0xAA]);
            main.note_failure(&f, Arc::clone(&path));
        }
        let mut cp = FailureAggregate::new(true);
        for _ in 0..6 {
            cp.note_payload(&f, &path, &[0xBB]);
            cp.note_failure(&f, Arc::clone(&path));
        }
        main.absorb(cp);
        assert_eq!(main.total_failures(), 10);
        assert_eq!(main.real_loss(), 10);
        let (_, cell) = &main.cells_sorted()[0];
        assert_eq!(cell.count, 10);
        assert_eq!(cell.samples.len(), MAX_SAMPLES_PER_CELL);
    }

    #[test]
    fn a_long_payload_keeps_a_flagged_prefix() {
        let mut agg = FailureAggregate::new(true);
        let f = failure(StreamKind::Rpc, StreamFailureCause::ReadError, 0);
        for len in [MAX_SAMPLE_PAYLOAD_BYTES, MAX_SAMPLE_PAYLOAD_BYTES + 1, 2000] {
            agg.note_payload(&f, &Arc::from("Group"), &vec![0x7a; len]);
        }
        let samples = &agg.cells[&FailureKey::new(&f, Arc::from("Group"))].samples;
        let kept: Vec<_> = (samples.iter())
            .map(|s| (s.payload_hex.as_str(), s.payload_truncated))
            .collect();
        let prefix = "7a".repeat(MAX_SAMPLE_PAYLOAD_BYTES);
        let prefix = prefix.as_str();
        assert_eq!(kept, [(prefix, false), (prefix, true), (prefix, true)]);
    }

    #[test]
    fn default_does_not_retain_payloads() {
        let mut agg = FailureAggregate::default();
        let f = failure(StreamKind::Rpc, StreamFailureCause::ReadError, 0);
        agg.note_payload(&f, &Arc::from("Group"), &[0xAA]);
        agg.note_failure(&f, Arc::from("Group"));
        assert!(agg.cells_sorted()[0].1.samples.is_empty());
    }

    #[test]
    fn merging_samples_obeys_the_receivers_payload_policy() {
        let failure = failure(StreamKind::Rpc, StreamFailureCause::ReadError, 0);
        let path = Arc::from("Group");
        for retain in [false, true] {
            let mut source = FailureAggregate::new(true);
            source.note_failure(&failure, Arc::clone(&path));
            source.note_payload(&failure, &path, &[7]);
            let mut receiver = FailureAggregate::new(retain);
            receiver.absorb(source);
            let [(key, cell)] = receiver.cells_sorted()[..] else {
                panic!()
            };
            assert_eq!(key.group_path, path);
            assert_eq!((cell.count, cell.abandoned_bits_total), (1, 200));
            assert_eq!(cell.samples.len(), usize::from(retain));
            assert_eq!(receiver.real_loss(), 1);
        }
    }

    #[test]
    fn distinct_cell_cap_preserves_exact_totals_in_overflow() {
        let mut agg = FailureAggregate::default();
        let f = failure(StreamKind::RepLayout, StreamFailureCause::ReadError, 0);
        for index in 0..=MAX_FAILURE_CELLS {
            agg.note_failure(&f, Arc::from(format!("Group{index}")));
        }

        assert_eq!(agg.total_failures(), (MAX_FAILURE_CELLS + 1) as u64);
        assert_eq!(agg.cells_sorted().len(), MAX_FAILURE_CELLS);
        assert_eq!(agg.overflow().count, 1);
        let retained: u64 = agg.cells_sorted().iter().map(|(_, cell)| cell.count).sum();
        assert_eq!(retained + agg.overflow().count, agg.total_failures());
    }
}
