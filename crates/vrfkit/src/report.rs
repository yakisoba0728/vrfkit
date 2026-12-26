//! Counter text printed on more than one line: `validate` and the export
//! summary, or its main and checkpoint blocks. Each call site keeps its own
//! label and padding, which the corpus tools anchor on; only the text after
//! the label lives here, so the reports cannot drift.

use vrf_frame::FrameSkips;
use vrf_net::stats::NetStats;

/// `N external blobs / N external bytes / N game-specific bytes`.
pub fn frame_skips(skips: &FrameSkips) -> String {
    format!(
        "{} external blobs / {} external bytes / {} game-specific bytes",
        skips.external_data_blobs, skips.external_data_bytes, skips.game_specific_bytes
    )
}

/// Every measured array route's child rows, zeros included.
#[cfg(feature = "export")]
pub fn route_children(sink: &crate::sink::ExportStats) -> String {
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
