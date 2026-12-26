//! Shared counter text for validation and both export summaries. Keep
//! scope-specific labels and padding at the call sites. For array routes
//! only the checkpoint prefix differs, so the full line lives here.

use vrf_frame::FrameSkips;
use vrf_net::stats::NetStats;

/// `N external blobs / N external bytes / N game-specific bytes`.
pub fn frame_skips(skips: &FrameSkips) -> String {
    format!(
        "{} external blobs / {} external bytes / {} game-specific bytes",
        skips.external_data_blobs, skips.external_data_bytes, skips.game_specific_bytes
    )
}

/// A count, or `?` where none exists: a missing value never prints as 0.
pub fn count_or_unknown(count: Option<u64>) -> String {
    count.map_or_else(|| "?".to_owned(), |n| n.to_string())
}

/// `N attempted / N errors / N accepted fragments / N completed`.
pub fn partial_bunches(stats: &NetStats) -> String {
    format!(
        "{} attempted / {} errors / {} accepted fragments / {} completed",
        stats.partial_bunches,
        stats.partial_errors,
        stats.partial_fragments,
        stats.partial_completed
    )
}

/// The partial-reassembly error causes, then what they leave of
/// `partial_errors` unexplained and what they count beyond it.
pub fn partial_causes(stats: &NetStats) -> String {
    format!(
        "{} missing initial / {} overlapping initial / {} mismatched continuation / {} unaligned / {} payload overrun / {} channel close / {} resource limit / {} unclassified / {} overclassified",
        stats.partial_missing_initial,
        stats.partial_overlapping_initial,
        stats.partial_mismatched_continuation,
        stats.partial_non_byte_aligned,
        stats.partial_payload_overrun,
        stats.partial_channel_close,
        stats.partial_resource_limit_failures,
        stats.partial_unclassified_errors(),
        stats.partial_overclassified_errors()
    )
}

#[cfg(feature = "export")]
pub use export::*;

#[cfg(feature = "export")]
mod export {
    use super::NetStats;
    use crate::sink::ExportStats;

    pub fn resource_limits(net: &NetStats) -> String {
        format!(
            "{} channel / {} partial reassembly",
            net.channel_state_limit_failures, net.partial_resource_limit_failures
        )
    }

    pub fn diagnostics(net: &NetStats) -> String {
        format!(
            "{} retained / {} dropped",
            net.diagnostics.len(),
            net.diagnostics_dropped
        )
    }

    pub fn sink_tally(sink: &ExportStats) -> String {
        format!(
            "{} fields / {} RPCs / {} opens / {} closes / {} content blocks",
            sink.fields_emitted,
            sink.rpcs_emitted,
            sink.actor_opens,
            sink.actor_closes,
            sink.content_blocks
        )
    }

    pub fn struct_blobs(sink: &ExportStats) -> String {
        format!(
            "{} decoded / {} failed",
            sink.struct_blobs_decoded, sink.struct_blobs_failed
        )
    }

    pub fn move_properties(sink: &ExportStats) -> String {
        format!(
            "{} skipped / {} skipped bits / {} fast-forward flags",
            sink.movement_skipped_properties,
            sink.movement_skipped_property_bits,
            sink.movement_fast_forward_flags
        )
    }

    pub fn components(sink: &ExportStats) -> String {
        format!(
            "{} attempted / {} complete / {} errors / {} empty",
            sink.movement_component_streams,
            sink.movement_component_complete,
            sink.movement_component_errors,
            sink.movement_component_empty
        )
    }

    pub fn envelopes(sink: &ExportStats) -> String {
        format!(
            "{} validated / {} payload bytes / {} unused bits",
            sink.movement_component_envelopes,
            sink.movement_component_payload_bytes,
            sink.movement_component_unused_bits
        )
    }

    pub fn component_headers(sink: &ExportStats) -> String {
        format!(
            "{} input / {} discrepancy",
            sink.movement_component_input_headers, sink.movement_component_discrepancy_headers
        )
    }

    pub fn cnc_attempts(sink: &ExportStats) -> String {
        format!(
            "{} attempted / {} unwalked",
            sink.cnc_bruteforce_payloads_attempted, sink.cnc_bruteforce_payloads_unwalked
        )
    }

    pub fn tails(sink: &ExportStats) -> String {
        format!(
            "{} decoded / {} preserved",
            sink.rep_layout_cnc_tails_decoded, sink.rep_layout_cnc_tails_preserved
        )
    }

    // Both summaries use the same array exceptions, in route order.
    pub fn blinds_trailers(sink: &ExportStats) -> String {
        format!(
            "ActiveBlinds trailers: {} empty deltas",
            sink.active_blinds_empty_trailers
        )
    }

    pub fn overrides_trailers(sink: &ExportStats) -> String {
        format!(
            "VisibleOverrides trailers: {} empty deltas",
            sink.visible_character_overrides_empty_trailers
        )
    }

    pub fn projectiles_trailers(sink: &ExportStats) -> String {
        format!(
            "FocusProjectiles trailers: {} empty deltas",
            sink.focus_projectiles_empty_trailers
        )
    }

    pub fn locations_trailers(sink: &ExportStats) -> String {
        format!(
            "EffectLocations trailers: {} empty deltas",
            sink.ability_effect_locations_empty_trailers
        )
    }

    pub fn projectiles_refused(sink: &ExportStats) -> String {
        format!(
            "FocusProjectiles refused: {} parent updates with a mismatched declaration",
            sink.focus_projectiles_declaration_refusals
        )
    }

    pub fn actors_trailers(sink: &ExportStats) -> String {
        format!(
            "ActorListActors trailers: {} empty deltas",
            sink.actor_list_actors_empty_trailers
        )
    }

    pub fn playspaces_trailers(sink: &ExportStats) -> String {
        format!(
            "PlayspaceAuthPlayspaces trailers: {} empty deltas",
            sink.playspace_auth_playspaces_empty_trailers
        )
    }

    pub fn actors_refused(sink: &ExportStats) -> String {
        format!(
            "ActorListActors refused: {} parent updates with a mismatched declaration",
            sink.actor_list_actors_declaration_refusals
        )
    }

    pub fn playspaces_refused(sink: &ExportStats) -> String {
        format!(
            "PlayspaceAuthPlayspaces refused: {} parent updates with a mismatched declaration",
            sink.playspace_auth_playspaces_declaration_refusals
        )
    }

    pub fn children_trailers(sink: &ExportStats) -> String {
        format!(
            "AttachChildren trailers: {} empty deltas",
            sink.attach_children_empty_trailers
        )
    }

    pub fn assets_trailers(sink: &ExportStats) -> String {
        format!(
            "AttachmentDataAssets trailers: {} empty deltas",
            sink.attachment_data_assets_empty_trailers
        )
    }

    pub fn children_refused(sink: &ExportStats) -> String {
        format!(
            "AttachChildren refused: {} parent updates with a mismatched declaration",
            sink.attach_children_declaration_refusals
        )
    }

    pub fn assets_refused(sink: &ExportStats) -> String {
        format!(
            "AttachmentDataAssets refused: {} parent updates with a mismatched declaration",
            sink.attachment_data_assets_declaration_refusals
        )
    }

    /// Every measured array route's child rows, zeros included.
    pub fn route_children(sink: &ExportStats) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        for (label, count) in sink.route_counts() {
            if !out.is_empty() {
                out.push_str(" / ");
            }
            write!(out, "{count} {label}").expect("writing to a String cannot fail");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A missing count is `?`, a present one its digits, zero included.
    #[test]
    fn a_missing_count_prints_as_a_question_mark_never_as_zero() {
        assert_eq!(count_or_unknown(None), "?");
        assert_eq!(count_or_unknown(Some(0)), "0");
        assert_eq!(count_or_unknown(Some(6490)), "6490");
        let mut stats = NetStats::default();
        stats.rpc_stream_failures = 1;
        stats.unresolved_rpc_payloads_preserved = 2;
        assert_eq!(count_or_unknown(stats.rpc_payloads_lost()), "?");
    }
}
