#![forbid(unsafe_code)]

//! Transport totals and bounded failure evidence. Counter order is shared
//! with the CLI and export manifest.

use crate::{BunchHeader, ContentBlockHeader};

pub const MAX_DIAGNOSTIC_EVENTS: usize = 16_384;
pub const MAX_DIAGNOSTIC_PATH_BYTES: usize = 8 << 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FramingResiduals {
    /// Starts at the first incomplete bunch, excluding a valid sentinel.
    pub malformed_packet_bits: u64,
    pub rep_layout_export_bits: u64,
    pub package_map_tails: u64,
    pub package_map_tail_bits: u64,
}

impl FramingResiduals {
    fn merge(&mut self, rhs: Self) {
        let add = u64::saturating_add;
        self.malformed_packet_bits = add(self.malformed_packet_bits, rhs.malformed_packet_bits);
        self.rep_layout_export_bits = add(self.rep_layout_export_bits, rhs.rep_layout_export_bits);
        self.package_map_tails = add(self.package_map_tails, rhs.package_map_tails);
        self.package_map_tail_bits = add(self.package_map_tail_bits, rhs.package_map_tail_bits);
    }
}

// One ordered list drives both the manifest and saturating aggregation.
macro_rules! counters {
    ($($id:ident),+ $(,)?) => {
        /// One stream's replication statistics. Diagnostics keep the first
        /// contiguous prefix that fits both count and path budgets.
        #[derive(Default, Clone)]
        #[non_exhaustive]
        pub struct NetStats {
            $(pub $id: u64,)+
            pub framing_residuals: FramingResiduals,
            pub diagnostics: Vec<DiagnosticEvent>,
            path_bytes: usize,
        }

        impl NetStats {
            #[must_use]
            pub fn counters(&self) -> Vec<(&'static str, u64)> {
                vec![$((stringify!($id), self.$id)),+]
            }

            #[must_use]
            pub fn counters_mut(&mut self) -> Vec<(&'static str, &mut u64)> {
                vec![$((stringify!($id), &mut self.$id)),+]
            }

            fn merge_counts(&mut self, source: &Self) {
                $(self.$id = self.$id.saturating_add(source.$id);)+
            }
        }
        impl std::fmt::Debug for NetStats {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                let mut fields = formatter.debug_struct("NetStats");
                $(fields.field(stringify!($id), &self.$id);)+
                fields.field("framing_residuals", &self.framing_residuals)
                    .field("diagnostics", &self.diagnostics).finish()
            }
        }
    };
}

counters! {
    packets, malformed_packets, bunches,
    partial_errors, partial_bunches, partial_missing_initial,
    partial_missing_initial_final, partial_missing_initial_reliable,
    partial_missing_initial_bits, partial_overlapping_initial, partial_mismatched_continuation,
    partial_non_byte_aligned, partial_payload_overrun, partial_channel_close,
    partial_fragments, partial_completed, unfinished_partials, unfinished_partial_bits,
    bunch_header_failures, content_blocks, rep_layout_blocks, class_net_cache_blocks,
    deleted_blocks, fields, rpcs, skipped_bits, content_block_framing_failures,
    malformed_content_blocks, transform_failures, field_stream_failures,
    rpc_stream_failures, unresolved_rpc_payloads_preserved,
    actor_opens, actor_closes, channel_reopens_while_open, actor_opens_missing_spawn,
    failed_reopens_while_open, bunches_on_unopened_channel, unopened_channel_bits,
    channel_state_limit_failures, partial_resource_limit_failures,
    package_map_exports, rep_layout_export_bunches, exported_guids, must_be_mapped_guids,
    diagnostics_dropped,
}

impl NetStats {
    /// Merge a completed stream, draining its diagnostics. Their indices are
    /// still local to the original stream.
    pub fn absorb(&mut self, other: &mut Self) {
        self.merge_counts(other);
        self.framing_residuals.merge(other.framing_residuals);
        for item in other.diagnostics.drain(..) {
            self.record_diagnostic(|| item);
        }
        if std::mem::take(&mut other.path_bytes) > MAX_DIAGNOSTIC_PATH_BYTES {
            self.path_bytes = usize::MAX;
        }
    }

    /// Deletions have no property or function stream to validate.
    #[must_use]
    pub fn classified_content_blocks(&self) -> u64 {
        self.rep_layout_blocks
            .saturating_add(self.class_net_cache_blocks)
    }

    fn partial_balance(&self) -> i128 {
        let classified = [
            self.partial_missing_initial,
            self.partial_overlapping_initial,
            self.partial_mismatched_continuation,
            self.partial_non_byte_aligned,
            self.partial_payload_overrun,
            self.partial_channel_close,
            self.partial_resource_limit_failures,
        ];
        i128::from(self.partial_errors) - classified.into_iter().map(i128::from).sum::<i128>()
    }

    /// Pending assemblies at EOF are tracked separately from rejections.
    #[must_use]
    pub fn partial_unclassified_errors(&self) -> u64 {
        self.partial_balance().max(0) as u64
    }

    #[must_use]
    pub fn partial_overclassified_errors(&self) -> u64 {
        (-self.partial_balance()).clamp(0, i128::from(u64::MAX)) as u64
    }

    /// Net unpreserved RPC payloads. An inconsistent count yields None.
    #[must_use]
    pub fn rpc_payloads_lost(&self) -> Option<u64> {
        self.rpc_stream_failures
            .checked_sub(self.unresolved_rpc_payloads_preserved)
    }

    /// Any excess of preservation over failures also fails validation.
    #[must_use]
    pub fn lost_content_blocks(&self) -> u64 {
        self.content_block_framing_failures
            .saturating_add(self.malformed_content_blocks)
            .saturating_add(self.transform_failures)
            .saturating_add(self.field_stream_failures)
            .saturating_add(
                self.rpc_stream_failures
                    .abs_diff(self.unresolved_rpc_payloads_preserved),
            )
    }

    /// Delay allocating diagnostic strings until the prefix can grow. Once
    /// one event exceeds the budget even a shorter event cannot be recorded.
    pub fn record_diagnostic(&mut self, make: impl FnOnce() -> DiagnosticEvent) {
        if self.diagnostics.len() < MAX_DIAGNOSTIC_EVENTS
            && self.path_bytes <= MAX_DIAGNOSTIC_PATH_BYTES
        {
            let item = make();
            for name in [&item.actor_path, &item.class_path].into_iter().flatten() {
                self.path_bytes = self.path_bytes.saturating_add(name.len());
            }
            if self.path_bytes <= MAX_DIAGNOSTIC_PATH_BYTES {
                self.diagnostics.push(item);
                return;
            }
        }
        self.diagnostics_dropped = self.diagnostics_dropped.saturating_add(1);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SkipReason {
    ContentBitsOverrun {
        declared_content_bits: u32,
        available_bits: u64,
    },
    HeaderReadError,
    ContentBitsReadError,
    ParseFailure,
}

/// Positions are relative to the complete bunch, including any open or GUID
/// list. A failed header charges all its bits, even those already consumed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DiagnosticEvent {
    pub reason: SkipReason,
    pub packet_id: i32,
    pub bunch_index_in_packet: u32,
    pub global_bunch_index: u64,
    /// One-based, reset on destruction and retained over dormancy.
    pub channel_bunch_index: u64,
    pub channel_index: u32,
    pub actor_net_guid: u32,
    pub actor_path: Option<String>,
    pub archetype_net_guid: u32,
    pub class_path: Option<String>,
    pub bunch_flags: BunchFlagSnapshot,
    pub payload_bit_count: i32,
    pub consumed_bits: u64,
    pub remaining_bits: u64,
    pub content_block_header: Option<ContentBlockHeaderSnapshot>,
    pub content_bits: Option<u32>,
    pub block_index_in_bunch: u32,
    pub bits_skipped: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct BunchFlagSnapshot {
    pub b_open: bool,
    pub b_close: bool,
    pub b_reliable: bool,
    pub b_partial: bool,
    pub b_partial_initial: bool,
    pub b_partial_final: bool,
    pub b_has_package_map_exports: bool,
    pub b_has_must_be_mapped_guids: bool,
    pub b_dormant: bool,
}

impl From<&BunchHeader> for BunchFlagSnapshot {
    fn from(bunch: &BunchHeader) -> Self {
        Self {
            b_open: bunch.open,
            b_close: bunch.close,
            b_reliable: bunch.reliable,
            b_partial: bunch.partial,
            b_partial_initial: bunch.partial_initial,
            b_partial_final: bunch.partial_final,
            b_has_package_map_exports: bunch.has_package_map_exports,
            b_has_must_be_mapped_guids: bunch.has_must_be_mapped_guids,
            b_dormant: bunch.dormant,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContentBlockHeaderSnapshot {
    pub has_rep_layout: bool,
    pub is_actor: bool,
    pub object_net_guid: u32,
    pub is_stably_named: bool,
    pub is_deleted: bool,
    pub class_net_guid: u32,
    pub outer_net_guid: u32,
    pub delete_flags: u8,
}

impl From<&ContentBlockHeader> for ContentBlockHeaderSnapshot {
    fn from(block: &ContentBlockHeader) -> Self {
        Self {
            has_rep_layout: block.has_rep_layout,
            is_actor: block.is_actor,
            object_net_guid: block.object_net_guid.0,
            is_stably_named: block.is_stably_named,
            is_deleted: block.is_deleted,
            class_net_guid: block.class_net_guid.0,
            outer_net_guid: block.outer_net_guid.0,
            delete_flags: block.delete_flags,
        }
    }
}
