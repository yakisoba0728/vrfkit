#![forbid(unsafe_code)]

use vrf_base::{BitSpan, Cursor};
use vrf_decode::movement::{
    self, MovementContext, MovementError, MovementMode, MovementMove, MovementWire, RpcDecodeReport,
};
use vrf_testkit::movement::{Move, Update, Variant, Vector, rpc};
use vrf_testkit::replication::{array, layout, uint};
use vrf_testkit::{BitBuf, BitWrite};

type Row = (MovementMove, MovementContext, Option<MovementWire>);

fn walk(bits: &BitBuf) -> (RpcDecodeReport, Vec<Row>) {
    let (bytes, n) = bits.finish();
    let input = BitSpan::with_bit_len(&bytes, n.into()).unwrap();
    let mut rows = vec![];
    let report = movement::decode(input, MovementMode::RowsWithWire, |m, at, wire| {
        rows.push((m, at, wire))
    });
    (report, rows)
}

fn sample() -> Move {
    Move {
        position: Vector::Packed {
            components: [101, -610, 0],
            scaled: true,
        },
        variant: Variant::Velocity {
            flag: false,
            value: Vector::Packed {
                components: [0, 10, -44],
                scaled: true,
            },
        },
        optional: Some(0),
        pitch: 49152,
        unused: 247,
        rotation_input: [0xabcd, 987, 65201],
        flag48: true,
        ..Move::new(u32::MAX, [0.; 3], 32768)
    }
}

#[test]
fn movement_rows_and_counts_keep_the_same_prefix_at_every_alignment_and_cut() {
    let moves = [
        sample(),
        Move {
            variant: Variant::Angles {
                external: false,
                word: u32::MAX,
            },
            ..Move::new(1, [-0.0, 55., 2.], 3)
        },
    ];
    let rpc = rpc(
        2,
        &[(1, Update::new(4, moves)), (1, Update::new(6, [sample()]))],
        Some(false),
    );
    for pad in 0..8 {
        let mut stream = vec![true; pad];
        stream.extend_from_slice(&rpc);
        let (bytes, _) = stream.finish();
        for n in 0..=rpc.len() {
            let span = BitSpan::new(&bytes, pad as u64, n as u64).unwrap();
            let counts = movement::decode(span, MovementMode::Counts, |_, _, _| {
                panic!("unexpected row")
            });
            assert_eq!(movement::count(span), counts);
            let mut rows = vec![];
            let plain = movement::decode(span, MovementMode::Rows, |m, c, w| {
                assert_eq!(w, None);
                rows.push((m, c));
            });
            let mut raw = vec![];
            let rich = movement::decode(span, MovementMode::RowsWithWire, |m, c, w| {
                assert!(w.is_some());
                raw.push((m, c));
            });
            assert_eq!(plain, counts);
            assert_eq!(rich, counts);
            assert_eq!(rows, raw);
            assert_eq!(rows.len(), counts.counts.total_moves as usize);
            assert_eq!(counts.requires_raw(), n > 0 && n != rpc.len());
        }
    }
    let (result, rows) = walk(&rpc);
    assert_eq!(result.counts.fast_forward_flags, 1);
    assert_eq!(result.counts.total_moves, 3);
    let (m, at, w) = rows[0];
    assert_eq!((m.pos_x, m.pos_y, m.vel_y, m.vel_z), (1.01, -6.1, 1., -4.4));
    assert_eq!((m.yaw, m.pitch, m.timestamp), (180., 270., u32::MAX));
    assert_eq!(m.record(100, 123).character_net_guid, 4);
    assert_eq!(at.provenance(None).update_index, 1);
    let wire = w.unwrap();
    assert_eq!(wire.optional_byte, Some(0));
    assert_eq!(wire.variant1_flag, Some(false));
    assert_eq!(wire.rotation_input_words(), sample().rotation_input);
    assert_eq!(wire.unused_byte, 247);
    assert!(wire.flag48);
    assert_eq!(rows[1].2.unwrap().variant1_flag, None);
    assert_eq!(rows[1].0.vel_x, 0.);
    assert_eq!(rows[2].1.update_ordinal, 1);
}

#[test]
fn markers_wrap_while_positions_count_physical_occurrences() {
    let stream = Update::new(2, [sample(); 17]).component();
    let fields = [
        (3, stream.clone()),
        (2, uint(44, 32)),
        (3, vec![]),
        (3, stream),
        (2, uint(5, 31)),
        (3, vec![]),
        (10, vec![true; 9]),
    ];
    let arr = array(256, &[(255, fields.into()), (0, vec![])]);
    let bits = layout(&[(8, vec![]), (1, arr.clone()), (1, arr)]);
    let (report, rows) = walk(&bits);
    let c = report.counts;
    assert!(report.requires_raw());
    assert_eq!(c.update_count, 512);
    assert_eq!(
        (
            c.component_streams,
            c.component_complete,
            c.component_errors
        ),
        (4, 2, 2)
    );
    assert_eq!(c.error_count, 8);
    assert_eq!((c.skipped_properties, c.skipped_property_bits), (3, 18));
    assert_eq!(rows.len(), 34);
    for (i, (m, ctx, _)) in rows.iter().enumerate() {
        assert_eq!(m.shooter_character_net_guid, 44);
        assert_eq!(ctx.array_ordinal, (i / 17) as u32);
        assert_eq!(ctx.move_index, (i % 17) as u32);
        assert_eq!(ctx.component_ordinal, 2);
        assert_eq!(ctx.update_index, 255);
    }
}

#[test]
fn counts_check_both_vector_windows_including_nonfinite_projections() {
    let vectors = [
        Vector::Packed {
            components: [0, -1, 0],
            scaled: false,
        },
        Vector::Packed {
            components: [1 << 61, -3, 1],
            scaled: true,
        },
        Vector::Double([0., 0., f64::MAX]),
        Vector::Float([0., f32::INFINITY, 0.]),
    ];
    for (i, position) in vectors.into_iter().enumerate() {
        for (j, value) in vectors.into_iter().enumerate() {
            let m = Move {
                position,
                variant: Variant::Velocity { flag: true, value },
                ..sample()
            };
            let bits = rpc(1, &[(0, Update::new(4, [sample(), m]))], None);
            let (report, rows) = walk(&bits);
            let (bytes, n) = bits.finish();
            let counts = movement::decode(
                BitSpan::with_bit_len(&bytes, n.into()).unwrap(),
                MovementMode::Counts,
                |_, _, _| panic!("unexpected row"),
            );
            assert_eq!(counts, report);
            assert_eq!(rows.len(), if i < 2 && j < 2 { 2 } else { 1 });
        }
    }
}

#[test]
fn every_footer_cut_keeps_the_move_and_only_complete_headers() {
    let update = Update::new(4, [sample()]);
    let component = update.component();
    let unused = *component.finish().0.last().unwrap() as usize;
    let body = &component[32..component.len() - 8 - unused];
    for footer in 0..=35 {
        let n = body.len() - 35 + footer;
        let size = n.div_ceil(8);
        let pad = size * 8 - n;
        let mut truncated = BitBuf::new();
        truncated
            .i32(size as i32)
            .extend_bits(&body[..n])
            .repeat(true, pad)
            .u8(pad as u8);
        let fields = vec![(2, uint(4, 32)), (3, truncated)];
        let (report, rows) = walk(&layout(&[(1, array(1, &[(0, fields)]))]));
        assert_eq!(rows.len(), 1);
        assert_eq!(
            report.counts.component_input_headers,
            u32::from(footer >= 27)
        );
        assert_eq!(
            report.counts.component_discrepancy_headers,
            u32::from(footer == 35)
        );
        assert_eq!(report.requires_raw(), !matches!(footer, 27 | 35));
    }
}

#[test]
fn native_envelope_distinguishes_unused_bits_from_trailing_bodies() {
    let mut edit = Update::new(4, [sample()]);
    let mut good = edit.component();
    let pad = Cursor::new(&good.finish().0[..]).span().byte_len();
    let n = good.len();
    let padding = good.finish().0[pad - 1] as usize;
    assert!((1..8).contains(&padding));
    good[n - 8 - padding..n - 8].fill(true);
    let mut broken = good.clone();
    broken[n - 8..].copy_from_slice(&uint(8, 8));
    edit.input.push(true);
    let input = edit.component();
    edit.input.clear();
    edit.discrepancy.as_mut().unwrap().push(false);
    let edits = vec![
        (2, uint(4, 32)),
        (3, good),
        (3, broken),
        (3, input),
        (3, edit.component()),
        (3, uint(0, 40)),
        (3, uint(1 << 32, 40)),
        (3, uint(u32::MAX.into(), 32)),
    ];
    let (report, rows) = walk(&layout(&[(1, array(1, &[(0, edits)]))]));
    assert_eq!(rows.len(), 3);
    let c = report.counts;
    assert_eq!(
        (c.component_complete, c.component_empty, c.component_errors),
        (2, 1, 5)
    );
    assert_eq!(
        (
            c.component_envelopes,
            c.component_input_headers,
            c.component_discrepancy_headers
        ),
        (4, 3, 2)
    );
    assert_eq!(c.error_count, 5);
}

#[test]
fn tag_bytes_do_not_replace_the_trailer_or_cross_the_unused_bit_cutoff() {
    let mut members = vec![(2, uint(4, 32))];
    // An empty envelope ends with its unused-bit count, even if that
    // byte happens to equal the payload tag.
    members.push((3, uint(0x52 << 32, 40)));
    members.push((3, uint(0, 40)));
    for unused in 0..=8 {
        // A one-byte body can hold the tag, but never a full footer.
        members.push((3, uint(1 | (0x52 << 32) | (unused << 40), 48)));
    }
    let (report, rows) = walk(&layout(&[(1, array(1, &[(0, members)]))]));
    assert!(rows.is_empty());
    let counts = report.counts;
    assert_eq!(counts.component_envelopes, 9);
    assert_eq!(counts.component_payload_bytes, 8);
    assert_eq!(counts.component_unused_bits, 28);
    assert_eq!(counts.component_empty, 1);
    assert_eq!(counts.component_complete, 1);
    assert_eq!(counts.component_errors, 10);
    assert_eq!(counts.error_count, 10);
}

#[test]
fn sentinel_marker_or_projection_failure_retains_prior_moves_and_later_edits() {
    let one = Move::new(2, [1.; 3], 42);
    let mut invalid = one;
    invalid.position = Vector::Double([f64::MAX, 1., 0.]);
    let mut external = one;
    external.variant = Variant::Angles {
        external: true,
        word: 0,
    };
    for bad in [invalid, external] {
        let (report, rows) = walk(&rpc(
            1,
            &[(0, Update::new(6, [one, bad])), (0, Update::new(8, [one]))],
            None,
        ));
        assert_eq!(report.counts.error_count, 1);
        assert_eq!(
            rows.iter()
                .map(|r| r.0.shooter_character_net_guid)
                .collect::<Vec<_>>(),
            [6, 8]
        );
    }
    let body = Update::new(2, [one, one]).component();
    let move_bits = 25 + 48 + 8 + 103 + 1 + 33 + 1 + 103 + 1;
    let first_end = 32 + 8 + 3 + move_bits;
    for (changed, expected) in [(first_end - 1, 0), (first_end, 1), (first_end + 1, 1)] {
        let mut body = body.clone();
        body[changed] = !body[changed];
        let edits = vec![(2, uint(6, 32)), (3, body)];
        let (report, rows) = walk(&layout(&[(1, array(1, &[(0, edits)]))]));
        assert_eq!(rows.len(), expected);
        assert_eq!(report.counts.component_errors, 1);
    }
}

#[test]
fn hard_capacity_and_soft_header_losses_keep_distinct_counts() {
    let mut prefix = rpc(1, &[(0, Update::new(4, [sample()]))], None);
    prefix.truncate(prefix.len() - 8);
    let mut malformed = vec![];
    malformed.int_packed(257);
    let (soft, _) = walk(&prefix);
    assert_eq!(soft.counts.error_count, 1);
    assert!(soft.failure.is_none());
    prefix.field(1, &[true]).field(1, &malformed);
    prefix[0] = true;
    let (hard, rows) = walk(&prefix);
    assert_eq!(hard.failure, Some(MovementError::TooManyUpdates(257)));
    assert_eq!(hard.counts.error_count, 2);
    assert_eq!(rows.len(), 1);
    let (empty, _) = walk(&vec![]);
    assert!(!empty.requires_raw());
    for array in [vec![], uint(1, 8), uint(0x0402, 16), uint(0, 17)] {
        let (report, _) = walk(&layout(&[(1, array)]));
        assert_eq!(report.counts.error_count, 1);
        assert!(report.failure.is_none());
    }
}

#[test]
fn movement_admission_requires_six_slots_and_the_exact_optional_flag() {
    use super::support::registry;
    use vrf_testkit::schema::{ExportField, Snapshot};
    let admits = |s: Snapshot| movement::parameters_match(registry(s).packet_schema());
    let mut setup = vrf_testkit::movement::schema(1, 3);
    assert!(!admits(Snapshot::default()));
    assert!(admits(setup.clone()));
    let mut flag = ExportField::new(0, "bIsReplayFastForwardImportant", 3_506_147_445);
    setup.groups[1].fields.insert(0, flag.clone());
    assert!(admits(setup.clone()));
    for h in 0..=3 {
        let mut bad = setup.clone();
        bad.groups[1].fields.get_mut(&h).unwrap().checksum ^= 1;
        assert!(!admits(bad));
        let mut hole = setup.clone();
        hole.groups[1].fields.remove(&h);
        assert_eq!(admits(hole), h == 0);
    }
    for h in [4, 5] {
        let mut extra = setup.clone();
        flag.handle = h;
        extra.groups[1].fields.insert(h, flag.clone());
        assert!(!admits(extra));
    }
    for slots in [5, 7] {
        setup.groups[1].slots = slots;
        assert!(!admits(setup.clone()));
    }
}

#[test]
fn long_edit_indices_and_nonminimal_guid_headers_preserve_the_same_sample() {
    let character = 0xfe12_3401;
    let update = Update::new(character, [sample()]);
    let reference = walk(&rpc(1, &[(0, update.clone())], None)).1[0];
    for capacity in [1, 127, 128, 256] {
        for header in [&[6, 64][..], &[7, 0, 64], &[6, 65, 0], &[7, 0, 65, 0]] {
            let mut edit = vec![];
            edit.int_packed(capacity)
                .int_packed(capacity)
                .bytes(header)
                .u32(character)
                .field(3, &update.component())
                .int_packed(0)
                .int_packed(0);
            let (report, rows) = walk(&layout(&[(1, edit)]));
            assert!(!report.requires_raw());
            assert_eq!(
                rows,
                [(
                    reference.0,
                    MovementContext {
                        update_index: capacity - 1,
                        ..reference.1
                    },
                    reference.2
                )]
            );
        }
    }
}

#[test]
fn an_input_boundary_cannot_wrap_past_the_physical_move_section() {
    // Repeat exactly one full marker cycle so the sequence remains valid.
    let cycle = Update::new(6, [sample(); 7]).component();
    let bytes = cycle.finish().0;
    let end = cycle.len() - 8 - usize::from(*bytes.last().unwrap()) - 35;
    let mut data = cycle[32..40].to_vec();
    let mut samples = 0;
    while data.len() < 65536 {
        data.extend_from_slice(&cycle[40..end]);
        samples += 7;
    }
    let wrapped = (data.len() + 3 + 16 + 8) as u16;
    data.bits(0, 3).u16(wrapped).u8(0xa3).u8(0xa4);
    let n = data.len().div_ceil(8);
    let pad = n * 8 - data.len();
    let mut body = vec![];
    body.u32(n as u32)
        .extend_bits(&data)
        .repeat(false, pad)
        .u8(pad as u8);
    let edits = array(1, &[(0, vec![(2, uint(6, 32)), (3, body)])]);
    let (report, rows) = walk(&layout(&[(1, edits)]));
    assert_eq!(rows.len(), samples);
    assert_eq!(report.counts.component_errors, 1);
    assert_eq!(report.counts.component_input_headers, 0);
    assert_eq!(report.counts.component_discrepancy_headers, 0);
}
