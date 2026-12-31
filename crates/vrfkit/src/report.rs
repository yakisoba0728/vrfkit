#![forbid(unsafe_code)]

//! Shared text for the main and checkpoint reports.

use crate::{FrameSkips, NetStats};

pub(crate) fn skips(skips: &FrameSkips) -> String {
    format!(
        "{} external blobs / {} external bytes / {} game-specific bytes",
        skips.external_data_blobs, skips.external_data_bytes, skips.game_specific_bytes,
    )
}

pub(crate) fn lost_rpc(net: &NetStats) -> String {
    net.rpc_payloads_lost()
        .map_or_else(|| "?".into(), |n| n.to_string())
}

pub(crate) fn partials(net: &NetStats) -> String {
    format!(
        "{} attempted / {} errors / {} accepted fragments / {} completed",
        net.partial_bunches, net.partial_errors, net.partial_fragments, net.partial_completed,
    )
}

pub(crate) fn causes(net: &NetStats) -> String {
    format!(
        "{} missing initial / {} overlapping initial / {} mismatched continuation / \
         {} unaligned / {} payload overrun / {} channel close / {} resource limit / \
         {} unclassified / {} overclassified",
        net.partial_missing_initial,
        net.partial_overlapping_initial,
        net.partial_mismatched_continuation,
        net.partial_non_byte_aligned,
        net.partial_payload_overrun,
        net.partial_channel_close,
        net.partial_resource_limit_failures,
        net.partial_unclassified_errors(),
        net.partial_overclassified_errors(),
    )
}

pub(crate) fn limits(net: &NetStats) -> String {
    format!(
        "{} channel / {} partial reassembly",
        net.channel_state_limit_failures, net.partial_resource_limit_failures
    )
}
