#![forbid(unsafe_code)]

use super::support::{Rig, actor, fragment};
use vrf_base::{MAX_BUFFERED_PARTIAL_BITS, MAX_SINGLE_PARTIAL_BITS};
use vrf_net::{BlockDecision, BlockEvent, NetStats};
use vrf_records::{NetGuid, Registry};
use vrf_testkit::packet::{Bunch, packet};
use vrf_testkit::{BitBuf, BitWrite, pack};

fn balanced(stats: &NetStats) {
    assert_eq!(stats.partial_unclassified_errors(), 0);
    assert_eq!(stats.partial_overclassified_errors(), 0);
}

#[test]
fn reliable_completion_keeps_initial_open_and_final_close_metadata() {
    let actor = actor(9);
    let mut rig = Rig::default();
    let raw = vec![true; 271];
    let mut b = actor
        .open(None, &actor.properties(&[(11, raw.clone())]))
        .requiring(&[1, 2, 3]);
    b.close = Some(1);
    let parts = b.fragments(5);
    assert!(parts.len() > 2);
    for (i, part) in parts.iter().enumerate() {
        rig.at(&part.packet(), (100 + i * 11) as i32);
        if i + 1 != parts.len() {
            assert!(rig.trace.names.is_empty());
        }
    }
    rig.finish();
    assert_eq!(rig.trace.names, ["open", "block", "field", "dormant"]);
    assert_eq!(rig.trace.opens[0].open_packet_id, 100);
    let context = rig.trace.blocks[0].0;
    assert_eq!(context.initial_packet_id, 100);
    assert_eq!(
        context.completion_packet_id,
        (100 + (parts.len() - 1) * 11) as i32
    );
    assert_eq!(context.bunch_index, (parts.len() - 1) as u64);
    assert_eq!(context.channel_index, 7);
    assert_eq!(rig.trace.closes, [(7, NetGuid(9), true)]);
    assert_eq!(rig.trace.fields[0].bytes, pack(&raw));
    assert_eq!(rig.trace.fields[0].bits, raw.len() as u64);
    let stats = rig.reader.stats();
    assert_eq!(stats.partial_bunches, parts.len() as u64);
    assert_eq!(stats.partial_fragments, stats.partial_bunches);
    assert_eq!(stats.partial_completed, 1);
    assert_eq!(stats.must_be_mapped_guids, 3);
    assert_eq!(stats.partial_errors, 0);
    assert_eq!(stats.unfinished_partials, 0);
}

#[test]
fn unreliable_chains_allow_same_or_next_packet_but_no_gaps_or_wraps() {
    for (first_id, last_id, success) in [
        (2, 2, true),
        (2, 3, true),
        (-1, 0, true),
        (5, 7, false),
        (i32::MAX, i32::MIN, false),
        (1, 0, false),
    ] {
        let mut first = fragment(14, true, false, &[true; 8]);
        let mut last = fragment(14, false, true, &[false, true, false]);
        first.reliable = false;
        last.reliable = false;
        let mut rig = Rig::default();
        if first_id == last_id {
            rig.at(&packet(&[first, last]), first_id);
        } else {
            rig.at(&first.packet(), first_id);
            rig.at(&last.packet(), last_id);
        }
        let s = rig.reader.stats();
        assert_eq!(s.partial_completed, u64::from(success));
        assert_eq!(s.partial_mismatched_continuation, u64::from(!success));
        if success {
            assert!(rig.trace.partials.is_empty());
            assert_eq!(s.unopened_channel_bits, 11);
        } else {
            let rows = &rig.trace.partials;
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0].payload_kind, "accumulated_payload");
            assert_eq!(rows[0].source_packet_id, first_id);
            assert_eq!(rows[0].channel_sequence, first_id);
            assert_eq!(rows[0].raw_bits, [0xff]);
            assert_eq!(rows[1].payload_kind, "current_fragment");
            assert_eq!(rows[1].channel_sequence, last_id);
            assert_eq!(rows[1].raw_bits, [2]);
            assert_eq!(rows[1].bit_count, 3);
            for row in rows {
                assert_eq!(row.rejection_packet_id, Some(last_id));
                assert_eq!(row.reason, "mismatched_continuation");
            }
            assert_eq!(s.skipped_bits, 11);
        }
        balanced(s);
    }
}

#[test]
fn mismatches_charge_both_windows_and_remove_the_chain() {
    for kind in 0..3 {
        let mut rig = Rig::default();
        rig.send(fragment(2, true, false, &[false; 8]));
        rig.send(fragment(2, false, false, &[true; 8]));
        let mut end = fragment(2, false, true, &[true; 2]);
        match kind {
            0 => rig.packet(&[0]),
            1 => rig.send(Bunch::new(2, [])),
            _ => end.reliable = false,
        }
        rig.send(end);
        rig.send(fragment(2, false, true, &[true; 5]));
        rig.finish();
        let s = rig.reader.stats();
        assert_eq!(s.malformed_packets, u64::from(kind == 0));
        assert_eq!(s.partial_mismatched_continuation, 1);
        assert_eq!(s.partial_missing_initial, 1);
        assert_eq!(s.partial_missing_initial_reliable, 1);
        assert_eq!(s.partial_missing_initial_final, 1);
        assert_eq!(s.partial_missing_initial_bits, 5);
        assert_eq!(s.partial_errors, 2);
        assert_eq!(s.skipped_bits, 23);
        assert_eq!(s.unfinished_partials, 0);
        let rows = &rig.trace.partials;
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].raw_bits, [0, 255]);
        assert_eq!(rows[0].source_payload_bit_count, 8);
        assert_eq!(rows[0].bit_count, 16);
        assert_eq!(rows[1].raw_bits, [3]);
        assert_eq!(rows[2].reason, "missing_initial");
        balanced(s);
    }
}

#[test]
fn overlap_replaces_old_evidence_before_checking_the_new_alignment() {
    let mut rig = Rig::default();
    rig.send(fragment(7, true, false, &[true; 8]));
    rig.send(fragment(7, true, false, &[false; 16]));
    rig.send(fragment(7, true, false, &[true; 3]));
    rig.send(fragment(7, false, false, &[]));
    rig.finish();
    let rows = &rig.trace.partials;
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].reason, "overlapping_initial");
    assert_eq!(rows[0].rejection_packet_id, Some(1));
    assert_eq!(rows[0].raw_bits, [255]);
    assert_eq!(rows[1].reason, "overlapping_initial");
    assert_eq!(rows[1].rejection_packet_id, Some(2));
    assert_eq!(rows[1].raw_bits, [0, 0]);
    assert_eq!(rows[2].payload_kind, "current_fragment");
    assert_eq!(rows[2].reason, "non_byte_aligned_fragment");
    assert_eq!(rows[2].raw_bits, [7]);
    assert_eq!(rows[3].reason, "missing_initial");
    assert!(!rows[3].partial_final);
    let stats = rig.reader.stats();
    assert_eq!(stats.partial_overlapping_initial, 2);
    assert_eq!(stats.partial_missing_initial_final, 0);
    assert_eq!(stats.partial_non_byte_aligned, 1);
    assert_eq!(stats.partial_fragments, 2);
    assert_eq!(stats.skipped_bits, 27);
    balanced(stats);
}

#[test]
fn overlap_with_a_complete_fragment_is_one_error_and_up_to_two_rows() {
    for size in [0, 1, 7, 16] {
        let mut rig = Rig::default();
        rig.send(fragment(7, true, false, &[]));
        rig.send(fragment(7, true, true, &vec![true; size]));
        rig.finish();
        let rows = &rig.trace.partials;
        assert_eq!(rows.len(), 1 + usize::from(size != 0));
        for row in rows {
            assert_eq!(row.payload_kind, "accumulated_payload");
            assert_eq!(row.reason, "overlapping_initial");
        }
        let s = rig.reader.stats();
        assert_eq!(s.skipped_bits, size as u64);
        assert_eq!(s.partial_fragments, 2);
        assert_eq!(s.partial_completed, 0);
        assert_eq!(s.partial_errors, 1);
        balanced(s);
    }
}

#[test]
fn nonfinal_alignment_failure_preserves_the_full_prefix_and_current_bits() {
    let mut rig = Rig::default();
    rig.send(fragment(12, true, false, &[true; 8]));
    rig.send(fragment(12, false, false, &[false; 8]));
    rig.send(fragment(12, false, false, &[false, true]));
    let rows = &rig.trace.partials;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].reason, "non_byte_aligned_fragment");
    assert_eq!(rows[1].reason, rows[0].reason);
    assert_eq!(rows[0].raw_bits, [255, 0]);
    assert_eq!(rows[1].raw_bits, [2]);
    assert_eq!(rows[0].source_payload_bit_offset, 40);
    assert_eq!(rows[1].source_payload_bit_offset, 40);
    assert_eq!(rows[1].channel_sequence, 3);
    let s = rig.reader.stats();
    assert_eq!(s.partial_non_byte_aligned, 1);
    assert_eq!(s.partial_errors, 1);
    assert_eq!(s.skipped_bits, 18);
    balanced(s);
}

#[test]
fn pending_chain_is_removed_by_destruction_but_survives_dormancy() {
    for code in [0, 1, 14] {
        let a = actor(11);
        let mut rig = Rig::default();
        rig.send(a.open(None, &[]));
        rig.send(fragment(7, true, false, &[true; 16]));
        rig.send(Bunch::close(7, code));
        rig.finish();
        assert_eq!(rig.trace.names[2], "partial");
        assert_eq!(rig.trace.closes, [(7, NetGuid(11), code == 1)]);
        let row = &rig.trace.partials[0];
        let stats = rig.reader.stats();
        assert_eq!(row.source_packet_id, 1);
        assert_eq!(row.rejection_packet_id, (code != 1).then_some(2));
        if code == 1 {
            assert_eq!(row.reason, "end_of_stream");
            assert_eq!(stats.unfinished_partial_bits, 16);
            assert_eq!(stats.skipped_bits, 0);
        } else {
            assert_eq!(row.reason, "channel_closed");
            assert_eq!(stats.partial_channel_close, 1);
            assert_eq!(stats.skipped_bits, 16);
        }
        balanced(stats);
    }
}

#[test]
fn only_the_actor_displaced_by_a_failed_partial_open_can_be_retired() {
    for replace in [false, true] {
        for finish in [false, true] {
            let mut rig = Rig::default();
            let mut pending = fragment(7, true, false, &[false; 8]);
            pending.open = true;
            let mut bunches = vec![actor(3).open(None, &[]), pending];
            if replace {
                bunches.push(actor(5).open(None, &[]));
            }
            if !finish {
                // An unreliable continuation fails independently of the
                // intervening reliable open and must not clear the new actor.
                let mut end = fragment(7, false, true, &[]);
                end.reliable = false;
                bunches.push(end);
            }
            rig.packet(&packet(&bunches));
            rig.finish();
            let stats = rig.reader.stats();
            assert_eq!(stats.failed_reopens_while_open, u64::from(!replace));
            assert_eq!(stats.channel_reopens_while_open, u64::from(replace));
            assert_eq!(stats.unfinished_partials, u64::from(finish));
            if !finish {
                rig.send(actor(5).destroy());
                assert_eq!(rig.trace.closes.len(), usize::from(replace));
                if replace {
                    assert_eq!(rig.trace.closes[0].1, NetGuid(5));
                }
            }
        }
    }
}

#[test]
fn a_completed_invalid_open_cannot_clear_a_newer_unreliable_open() {
    let mut rig = Rig::default();
    let mut pending = fragment(7, true, false, &[false; 8]);
    pending.open = true;
    let mut newer = actor(5).open(None, &[]);
    newer.reliable = false;
    rig.packet(&packet(&[
        actor(3).open(None, &[]),
        pending,
        newer,
        fragment(7, false, true, &[]),
        actor(5).destroy(),
    ]));
    let s = rig.reader.stats();
    assert_eq!(s.partial_completed, 1);
    assert_eq!(s.partial_errors, 0);
    assert_eq!(s.bunch_header_failures, 1);
    assert_eq!(s.failed_reopens_while_open, 0);
    assert_eq!(s.skipped_bits, 8);
    assert_eq!(rig.trace.names, ["open", "open", "close"]);
    assert_eq!(rig.trace.closes, [(7, NetGuid(5), false)]);
}

#[test]
fn eof_is_a_stable_once_only_sequence_even_after_a_sink_failure() {
    let mut rig = Rig::default();
    for channel in [512, u32::MAX, 7, 9, 0] {
        let width = if channel == 7 { 0 } else { 8 };
        rig.send(fragment(channel, true, false, &vec![true; width]));
    }
    let mut visited = vec![];
    let mut stop = |event: BlockEvent<'_>, _: &Registry| {
        let BlockEvent::RejectedPartial(p) = event else {
            panic!()
        };
        visited.push(p.header.channel_index);
        if p.header.channel_index == 7 {
            return Err(42);
        }
        Ok(BlockDecision::Continue)
    };
    assert_eq!(
        rig.reader.finish_with_sink(&rig.registry, &mut stop),
        Err(42)
    );
    assert_eq!(visited, [0, 7]);
    rig.finish();
    rig.finish();
    rig.reader.finish();
    let ids: Vec<_> = rig.trace.partials.iter().map(|p| p.channel_index).collect();
    assert_eq!(ids, [9, 512, u32::MAX]);
    for row in &rig.trace.partials {
        assert_eq!(row.reason, "end_of_stream");
        assert!(row.rejection_packet_id.is_none());
        assert_eq!(row.payload_kind, "accumulated_payload");
    }
    let s = rig.reader.into_stats();
    assert_eq!(s.unfinished_partials, 5);
    assert_eq!(s.unfinished_partial_bits, 32);
    assert_eq!(s.partial_errors, 0);
    assert_eq!(s.skipped_bits, 0);
}

#[test]
fn eof_without_a_sink_counts_zero_length_rows() {
    let mut rig = Rig::default();
    rig.send(fragment(7, true, false, &[]));
    rig.send(fragment(11, true, false, &[true; 8]));
    rig.reader.finish();
    rig.finish();
    assert!(rig.trace.partials.is_empty());
    assert_eq!(rig.reader.stats().unfinished_partials, 2);
    assert_eq!(rig.reader.stats().unfinished_partial_bits, 8);
}

#[test]
fn full_assembly_accepts_an_empty_final_and_refuses_a_single_excess_bit() {
    assert_eq!(MAX_SINGLE_PARTIAL_BITS, 256 * 1024 * 8);
    assert_eq!(MAX_BUFFERED_PARTIAL_BITS, 64 * 1024 * 1024 * 8);
    let chunk = vec![true; 1024 * 8];
    let first = fragment(7, true, false, &chunk).packet();
    let middle = fragment(7, false, false, &chunk).packet();
    for extra in [false, true] {
        let mut rig = Rig::default();
        rig.packet(&first);
        for _ in 1..256 {
            rig.packet(&middle);
        }
        rig.send(fragment(7, false, true, &vec![true; usize::from(extra)]));
        rig.finish();
        let s = rig.reader.stats();
        if extra {
            let rows = &rig.trace.partials;
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0].reason, "buffered_bits_limit");
            assert_eq!(rows[0].raw_bits.len(), MAX_SINGLE_PARTIAL_BITS / 8);
            assert!(rows[0].raw_bits.iter().all(|&byte| byte == 255));
            assert_eq!(rows[1].raw_bits, [1]);
            assert_eq!(s.partial_resource_limit_failures, 1);
            assert_eq!(s.skipped_bits, MAX_SINGLE_PARTIAL_BITS as u64 + 1);
        } else {
            assert!(rig.trace.partials.is_empty());
            assert_eq!(s.partial_completed, 1);
            assert_eq!(s.unopened_channel_bits, MAX_SINGLE_PARTIAL_BITS as u64);
            assert_eq!(s.skipped_bits, 0);
        }
        assert_eq!(s.unfinished_partials, 0);
        balanced(s);
    }
}

#[test]
fn aggregate_budget_is_shared_and_freed_before_the_next_admission() {
    let mut rig = Rig::default();
    let body = [true; 1024 * 8];
    let chains = (MAX_BUFFERED_PARTIAL_BITS / MAX_SINGLE_PARTIAL_BITS) as u32;
    for id in 0..chains {
        // Reuse the same middle packet. Reliable sequence numbers are
        // channel state, so every arrival is a new fragment.
        rig.send(fragment(id, true, false, &body));
        let middle = fragment(id, false, false, &body).packet();
        for _ in 1..MAX_SINGLE_PARTIAL_BITS / body.len() {
            rig.packet(&middle);
        }
    }
    assert_eq!(rig.reader.stats().partial_errors, 0);
    let next = fragment(chains, true, false, &[true; 8]);
    rig.send(next.clone());
    assert_eq!(rig.trace.partials.len(), 1);
    assert_eq!(rig.trace.partials[0].reason, "buffered_bits_limit");
    assert_eq!(rig.trace.partials[0].raw_bits, [255]);

    rig.send(fragment(0, false, true, &[]));
    rig.send(next);
    for id in 1..chains {
        rig.send(fragment(id, false, true, &[]));
    }
    rig.send(fragment(chains, false, true, &[false]));
    rig.finish();
    let s = rig.reader.stats();
    assert_eq!(s.partial_resource_limit_failures, 1);
    assert_eq!(s.partial_completed, u64::from(chains) + 1);
    assert_eq!(
        s.unopened_channel_bits,
        MAX_BUFFERED_PARTIAL_BITS as u64 + 9
    );
    assert_eq!(s.skipped_bits, 8);
    assert_eq!(s.unfinished_partials, 0);
    balanced(s);
}

#[test]
fn assembled_bunch_flags_and_diagnostics_use_both_ends_of_the_chain() {
    let a = actor(3);
    let mut rig = Rig::default();
    let mut bad = BitBuf::new();
    bad.bit(true).bit(true).int_packed(20).bit(true);
    let mut open = a.open(None, &bad);
    open.paused = true;
    open.close = Some(14);
    let parts = open.fragments(1);
    for (i, part) in parts.iter().enumerate() {
        rig.at(&part.packet(), 12 + i as i32);
    }
    assert_eq!(rig.trace.names, ["open", "close"]);
    let diag = &rig.reader.stats().diagnostics[0];
    assert_eq!(diag.packet_id, 12 + parts.len() as i32 - 1);
    assert_eq!(diag.global_bunch_index, (parts.len() - 1) as u64);
    assert_eq!(diag.channel_bunch_index, parts.len() as u64);
    assert!(diag.bunch_flags.b_open && diag.bunch_flags.b_close);
    assert!(diag.bunch_flags.b_partial && diag.bunch_flags.b_partial_initial);
    assert!(diag.bunch_flags.b_partial_final && !diag.bunch_flags.b_dormant);
    assert_eq!(diag.payload_bit_count, (bad.len() + 8) as i32);
    assert_eq!(diag.bits_skipped, bad.len() as u64);
}
