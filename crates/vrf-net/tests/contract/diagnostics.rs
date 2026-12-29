#![forbid(unsafe_code)]

use super::support::{Rig, actor};
use vrf_net::stats::{
    DiagnosticEvent, MAX_DIAGNOSTIC_EVENTS, MAX_DIAGNOSTIC_PATH_BYTES, NetStats, SkipReason,
};
use vrf_testkit::actor::{Spawn, Target};
use vrf_testkit::packet::{Bunch, packet};
use vrf_testkit::{BitBuf, BitWrite};

fn diagnostic() -> DiagnosticEvent {
    let mut rig = Rig::default();
    rig.send(actor(3).open(None, &[true]));
    rig.reader.into_stats().diagnostics.pop().unwrap()
}

#[test]
fn bad_headers_charge_from_block_start_and_keep_prior_deliveries() {
    let a = actor(3);
    let first = a.properties(&[(23, vec![])]);
    for n in 1..11 {
        let mut bad = BitBuf::new();
        bad.bit(true).bit(false).int_packed(13).bit(true);
        bad.truncate(n);
        let mut payload = first.clone();
        payload.extend_bits(&bad);
        let mut rig = Rig::default();
        rig.registry.set_net_guid_path(3, "Actor", None).unwrap();
        // Invalid GUIDs never resolve via the path table.
        rig.registry.set_net_guid_path(0, "Zero", None).unwrap();
        rig.at(&packet(&[Bunch::new(12, []), a.open(None, &payload)]), 29);
        assert_eq!(rig.trace.names, ["open", "block", "field"]);
        let stats = rig.reader.stats();
        assert_eq!(stats.content_block_framing_failures, 1);
        assert_eq!(stats.skipped_bits, n as u64);
        assert_eq!(stats.content_blocks, 1);
        let d = &stats.diagnostics[0];
        assert_eq!(d.reason, SkipReason::HeaderReadError);
        assert_eq!(d.packet_id, 29);
        assert_eq!(d.bunch_index_in_packet, 1);
        assert_eq!(d.global_bunch_index, 1);
        assert_eq!(d.channel_bunch_index, 1);
        assert_eq!(d.block_index_in_bunch, 1);
        assert_eq!(d.actor_path.as_deref(), Some("Actor"));
        assert_eq!(d.class_path, None);
        assert_eq!(d.actor_net_guid, 3);
        assert_eq!(d.archetype_net_guid, 0);
        assert_eq!(d.consumed_bits, (8 + first.len()) as u64);
        assert_eq!(d.payload_bit_count as usize, 8 + payload.len());
        assert_eq!(d.bits_skipped, n as u64);
        assert_eq!(
            d.remaining_bits,
            match n {
                1 | 10 => 0,
                _ => n as u64 - 2,
            }
        );
        assert!(d.content_bits.is_none());
        assert!(d.content_block_header.is_none());
    }
}

#[test]
fn unterminated_lengths_keep_header_and_pre_length_position() {
    let a = actor(12);
    let mut rig = Rig::default();
    for (id, name) in [(12, "Item"), (15, "Class")] {
        rig.registry.set_net_guid_path(id, name, None).unwrap();
    }
    rig.send(a.open(
        Some(Spawn {
            archetype: 15,
            ..Default::default()
        }),
        &[],
    ));
    for n in 0..=5 {
        let mut body = BitBuf::new();
        body.bit(false).bit(false).int_packed(65).bit(true);
        for _ in 0..n {
            body.u8(0x81);
        }
        body.extend_bits(&[false; 3]);
        rig.send(a.update(body));
    }
    let stats = rig.reader.stats();
    assert_eq!(stats.diagnostics.len(), 6);
    assert_eq!(stats.content_block_framing_failures, 6);
    assert_eq!(stats.lost_content_blocks(), 6);
    for (i, d) in stats.diagnostics.iter().enumerate() {
        assert_eq!(d.reason, SkipReason::ContentBitsReadError);
        assert_eq!(d.actor_path.as_deref(), Some("Item"));
        assert_eq!(d.class_path.as_deref(), Some("Class"));
        assert_eq!(d.archetype_net_guid, 15);
        assert_eq!(d.channel_bunch_index, 2 + i as u64);
        assert_eq!(d.consumed_bits, 11);
        assert_eq!(d.remaining_bits, 3);
        assert_eq!(d.bits_skipped, 14 + i as u64 * 8);
        assert!(d.content_bits.is_none());
        let h = d.content_block_header.unwrap();
        assert_eq!(h.object_net_guid, 65);
        assert_eq!(h.outer_net_guid, 12);
        assert!(h.is_stably_named);
        assert!(!h.is_actor);
    }
}

#[test]
fn overrun_snapshots_position_after_length_and_discards_the_rest_of_the_bunch() {
    let a = actor(3);
    let mut rig = Rig::default();
    let mut block = BitBuf::new();
    block
        .bit(true)
        .bit(true)
        .int_packed(u32::MAX)
        .extend_bits(&[false; 13]);
    rig.packet(&packet(&[
        a.open(None, &[]),
        a.update(block),
        a.update(a.block(Target::Actor, false, &[])),
    ]));
    let stats = rig.reader.stats();
    assert_eq!(stats.content_blocks, 1);
    assert_eq!(stats.malformed_content_blocks, 1);
    assert_eq!(stats.content_block_framing_failures, 0);
    assert_eq!(stats.skipped_bits, 55);
    assert_eq!(rig.trace.names, ["open", "block"]);
    let d = &stats.diagnostics[0];
    assert_eq!(
        d.reason,
        SkipReason::ContentBitsOverrun {
            declared_content_bits: u32::MAX,
            available_bits: 13
        }
    );
    assert_eq!(d.content_bits, Some(u32::MAX));
    assert_eq!(d.consumed_bits, 42);
    assert_eq!(d.remaining_bits, 13);
    assert!(d.content_block_header.unwrap().is_actor);
    assert_eq!(d.bits_skipped, 55);
    assert_eq!(d.bunch_index_in_packet, 1);
}

#[test]
fn diagnostic_ordinals_reset_on_destroy_but_continue_through_dormancy() {
    let mut rig = Rig::default();
    let a = actor(3);
    for close in [1, 0, 0] {
        rig.packet(&packet(&[a.open(None, &[true]), Bunch::close(7, close)]));
    }
    let positions: Vec<_> = rig
        .reader
        .stats()
        .diagnostics
        .iter()
        .map(|d| (d.packet_id, d.global_bunch_index, d.channel_bunch_index))
        .collect();
    assert_eq!(positions, [(0, 0, 1), (1, 2, 3), (2, 4, 1)]);
}

#[test]
fn malformed_packet_and_unsupported_exports_are_separate_from_loss() {
    let mut rig = Rig::default();
    let mut payload = BitBuf::new();
    let mut exports = Bunch::exports(7, &[]);
    exports.payload.extend_bits(&[true; 7]);
    exports.write_to(&mut payload);
    let mut rep = Bunch::new(7, [true; 19]);
    rep.package_map = true;
    rep.write_to(&mut payload);
    payload.extend_bits(&[true; 6]);
    rig.packet(&payload.terminated());
    rig.packet(&[0, 0]);
    let s = rig.reader.stats();
    assert_eq!(s.bunches, 2);
    assert_eq!(s.malformed_packets, 2);
    assert_eq!(s.framing_residuals.malformed_packet_bits, 22);
    assert_eq!(s.framing_residuals.rep_layout_export_bits, 19);
    assert_eq!(s.framing_residuals.package_map_tail_bits, 7);
    assert_eq!(s.framing_residuals.package_map_tails, 1);
    assert_eq!(s.skipped_bits, 0);
    assert_eq!(s.lost_content_blocks(), 0);
    assert!(s.diagnostics.is_empty());
}

#[test]
fn path_budget_is_inclusive_then_seals_the_prefix_across_merges() {
    assert_eq!(MAX_DIAGNOSTIC_PATH_BYTES, 8 * 1024 * 1024);
    let sample = diagnostic();
    let mut other = NetStats::default();
    other.record_diagnostic(|| {
        let mut event = sample.clone();
        event.actor_path = Some("a".repeat(MAX_DIAGNOSTIC_PATH_BYTES - 1));
        event.class_path = Some("b".into());
        event
    });
    other.record_diagnostic(|| {
        let mut event = sample.clone();
        event.actor_path = Some("x".into());
        event
    });
    other.record_diagnostic(|| panic!("even a shorter event must be rejected"));
    assert_eq!(other.diagnostics.len(), 1);
    assert_eq!(other.diagnostics_dropped, 2);
    let mut combined = NetStats::default();
    combined.absorb(&mut other);
    combined.record_diagnostic(|| panic!("the imported log is sealed"));
    assert_eq!(combined.diagnostics.len(), 1);
    assert_eq!(combined.diagnostics_dropped, 3);
    assert!(other.diagnostics.is_empty());
    other.record_diagnostic(|| sample);
    assert_eq!(other.diagnostics.len(), 1);
}

#[test]
fn count_limit_prevents_allocating_ignored_paths_during_absorb() {
    assert_eq!(MAX_DIAGNOSTIC_EVENTS, 16_384);
    let sample = diagnostic();
    let mut data = NetStats::default();
    for i in 0..MAX_DIAGNOSTIC_EVENTS {
        data.record_diagnostic(|| {
            let mut event = sample.clone();
            event.packet_id = i as i32;
            event
        });
    }
    data.record_diagnostic(|| panic!("already full"));
    let mut incoming = NetStats::default();
    incoming.record_diagnostic(|| sample);
    incoming.diagnostics_dropped = 2;
    data.absorb(&mut incoming);
    assert_eq!(data.diagnostics_dropped, 4);
    assert_eq!(data.diagnostics.len(), MAX_DIAGNOSTIC_EVENTS);
    assert_eq!(
        data.diagnostics.last().unwrap().packet_id,
        MAX_DIAGNOSTIC_EVENTS as i32 - 1
    );
    assert!(incoming.diagnostics.is_empty());
}

#[test]
fn counter_order_matches_the_manifest_and_sums_saturate_independently() {
    let expected = "
        packets malformed_packets bunches partial_errors partial_bunches
        partial_missing_initial partial_missing_initial_final partial_missing_initial_reliable
        partial_missing_initial_bits partial_overlapping_initial partial_mismatched_continuation
        partial_non_byte_aligned partial_payload_overrun partial_channel_close
        partial_fragments partial_completed unfinished_partials unfinished_partial_bits
        bunch_header_failures content_blocks rep_layout_blocks class_net_cache_blocks
        deleted_blocks fields rpcs skipped_bits content_block_framing_failures
        malformed_content_blocks transform_failures field_stream_failures
        rpc_stream_failures unresolved_rpc_payloads_preserved actor_opens
        actor_closes channel_reopens_while_open actor_opens_missing_spawn
        failed_reopens_while_open bunches_on_unopened_channel unopened_channel_bits
        channel_state_limit_failures partial_resource_limit_failures package_map_exports
        rep_layout_export_bunches exported_guids must_be_mapped_guids diagnostics_dropped
    ";
    let mut other = NetStats::default();
    for (i, (name, v)) in other.counters_mut().into_iter().enumerate() {
        assert_eq!(expected.split_whitespace().nth(i), Some(name));
        *v = i as u64 + 1;
    }
    let want: Vec<_> = expected
        .split_whitespace()
        .enumerate()
        .map(|(i, name)| (name, i as u64 + 1))
        .collect();
    assert_eq!(other.counters(), want);
    other.framing_residuals.malformed_packet_bits = u64::MAX;
    other.framing_residuals.package_map_tail_bits = 8;
    let mut stats = NetStats::default();
    for (_, v) in stats.counters_mut() {
        *v = u64::MAX - 1;
    }
    stats.framing_residuals.malformed_packet_bits = 10;
    stats.framing_residuals.package_map_tails = 3;
    stats.absorb(&mut other);
    assert!(
        stats
            .counters()
            .into_iter()
            .all(|(_, value)| value == u64::MAX)
    );
    assert_eq!(stats.framing_residuals.malformed_packet_bits, u64::MAX);
    assert_eq!(stats.framing_residuals.package_map_tail_bits, 8);
    assert_eq!(stats.framing_residuals.package_map_tails, 3);
    assert_eq!(stats.classified_content_blocks(), u64::MAX);
    assert_eq!(stats.lost_content_blocks(), u64::MAX);
    assert_eq!(stats.partial_overclassified_errors(), u64::MAX);
    assert_eq!(stats.partial_unclassified_errors(), 0);
}

#[test]
fn inconsistent_preservation_or_partial_classification_is_visible() {
    let mut stats = NetStats::default();
    stats.partial_errors = 5;
    stats.partial_missing_initial = 3;
    stats.partial_missing_initial_final = 2;
    stats.partial_missing_initial_reliable = 3;
    stats.unfinished_partials = 5;
    assert_eq!(stats.partial_unclassified_errors(), 2);
    stats.partial_resource_limit_failures = 4;
    assert_eq!(stats.partial_overclassified_errors(), 2);
    stats.rpc_stream_failures = 7;
    stats.unresolved_rpc_payloads_preserved = 3;
    stats.content_block_framing_failures = 2;
    stats.deleted_blocks = 8;
    assert_eq!(stats.rpc_payloads_lost(), Some(4));
    assert_eq!(stats.lost_content_blocks(), 6);
    stats.unresolved_rpc_payloads_preserved = 10;
    assert_eq!(stats.rpc_payloads_lost(), None);
    assert_eq!(stats.lost_content_blocks(), 5);
    assert_eq!(stats.classified_content_blocks(), 0);
}
