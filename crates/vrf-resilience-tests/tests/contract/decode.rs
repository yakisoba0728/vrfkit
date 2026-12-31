#![forbid(unsafe_code)]

use vrf_base::BitSpan;
use vrf_decode::{
    ArrayDecodeStats, ArrayFieldSchema, DecodeError, FTextTreeError, FieldType, MAX_ELEMENTS,
    MAX_FIELDS_PER_ELEMENT, MAX_RECURSION_DEPTH, MovementMode, StructArrayDecoder,
    decode_ftext_tree, decode_span,
    movement::{self, MovementError},
    reset_pose, validate_field_reader,
};
use vrf_testkit::{
    BitBuf, BitWrite, Build,
    movement::{Move, Update, rpc},
    pack,
    replication::{array, dense},
};

#[test]
fn byte_array_validation_and_decoding_refuse_the_same_overruns() {
    for offset in 0..8 {
        for length in [0, 3, 4, 5, 128, 1 << 28, u32::MAX] {
            let mut bits = vec![true; offset];
            bits.int_packed(length).bytes(&[1, 2, 3]);
            let data = pack(&bits);
            let span = BitSpan::new(&data, offset as u64, (bits.len() - offset) as u64).unwrap();
            let field = FieldType::ByteArray { max_bytes: 4 };
            let result = decode_span(field, span);
            assert_eq!(result.is_ok(), length == 3);
            if length > 4 {
                assert_eq!(
                    result,
                    Err(DecodeError::ByteArrayLengthCapExceeded {
                        declared: length,
                        max: 4
                    })
                );
            }
            assert_eq!(
                validate_field_reader(field, span.cursor()),
                result.map(drop)
            );
        }
    }
}

#[test]
fn non_finite_components_reject_the_entire_vector_and_pose() {
    let vectors = [[0., 0., 0.5], [3., 2., 1.], [1., 1., 1.]];
    let pose = |values: [[f64; 3]; 3]| {
        let bytes = values.map(|xyz| xyz.map(f64::to_le_bytes).concat());
        reset_pose::decode(
            Build::V1311.branch(),
            [
                (&[4], 8),
                (&bytes[0], 192),
                (&bytes[1], 192),
                (&bytes[2], 192),
            ],
        )
    };
    assert!((pose(vectors).unwrap().yaw_degrees - 60.).abs() < 1e-10);
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for field in 0..3 {
            for axis in 0..3 {
                let mut bad = vectors;
                bad[field][axis] = value;
                assert_eq!(pose(bad), Err(reset_pose::Error::Value));
                let bytes = bad[field].map(f64::to_le_bytes).concat();
                assert!(vrf_decode::FVector::from_finite_doubles(&bytes, 192).is_none());
                let (encoded, width) = BitBuf::new().vector_f64(bad[field]).finish();
                let span = BitSpan::with_bit_len(&encoded, width.into()).unwrap();
                let quantized = FieldType::VectorNetQuantize { scale: 100 };
                let decoded = decode_span(quantized, span);
                assert!(matches!(
                    decoded,
                    Err(DecodeError::NonFiniteComponent { .. })
                ));
                assert_eq!(
                    validate_field_reader(quantized, span.cursor()),
                    decoded.map(drop)
                );
            }
        }
    }
}

#[test]
fn text_histories_have_independent_depth_argument_and_node_limits() {
    let check = |bits: &BitBuf| {
        let (bytes, len) = bits.finish();
        let result = decode_ftext_tree(&bytes, len);
        let span = BitSpan::with_bit_len(&bytes, len.into()).unwrap();
        assert_eq!(
            validate_field_reader(FieldType::FTextTree, span.cursor()),
            result
                .as_ref()
                .map(|_| ())
                .map_err(|e| DecodeError::FTextTree(e.clone()))
        );
        result
    };
    let mut empty = BitBuf::new();
    empty.u32(0).u8(255).i32(0);
    let mut node = empty.clone();
    for depth in 1..=64 {
        let mut format = BitBuf::new();
        format.u32(0).u8(3).extend_bits(&node).i32(0);
        node = format;
        let result = check(&node);
        if depth < 16 {
            assert!(result.is_ok());
        } else {
            assert_eq!(
                result.unwrap_err(),
                FTextTreeError::DepthLimit { limit: 16 }
            );
        }
    }
    for count in [-1, 127, 128, 129, i32::MAX] {
        let mut format = BitBuf::new();
        format.u32(0).u8(3).extend_bits(&empty).i32(count);
        // Each text argument costs a name/tag node and its own value node.
        for _ in 0..count.clamp(0, 128) {
            format.i32(0).u8(4).extend_bits(&empty);
        }
        let result = check(&format);
        match count {
            127 => assert!(result.is_ok()),
            128 => assert_eq!(
                result.unwrap_err(),
                FTextTreeError::NodeLimit { limit: 256 }
            ),
            actual => assert_eq!(
                result.unwrap_err(),
                FTextTreeError::InvalidArgumentCount { actual, max: 128 }
            ),
        }
    }
}

#[test]
fn array_checks_distinguish_capacity_duplicate_and_dirty_padding() {
    let mut decoder = StructArrayDecoder::default();
    let mut check = |bits: BitBuf, dirty: bool| {
        let (mut bytes, len) = bits.finish();
        if dirty {
            assert_ne!(len % 8, 0);
            *bytes.last_mut().unwrap() |= 0x80;
        }
        let mut stats = ArrayDecodeStats::default();
        let accepted = decoder
            .decode_checked(&bytes, len, None, &[], &mut stats, |_| true)
            .is_some();
        assert!(stats.elements_decoded <= 1);
        (accepted, stats.truncations)
    };
    let item = (0, vec![true]);
    for capacity in [1, MAX_ELEMENTS, MAX_ELEMENTS + 1, u32::MAX] {
        let input = array(capacity, &[(0, vec![item.clone()])]);
        let over = capacity > MAX_ELEMENTS;
        assert_eq!(check(input, false), (!over, u64::from(over)));
    }
    assert!(!check(dense(&[vec![item.clone(), item.clone()]]), false).0);
    assert!(!check(dense(&[vec![item.clone()]]), true).0);
    for count in [MAX_FIELDS_PER_ELEMENT, MAX_FIELDS_PER_ELEMENT + 1] {
        let members = (0..count).map(|i| (i, vec![true])).collect();
        assert_eq!(
            check(dense(&[members]), false).0,
            count == MAX_FIELDS_PER_ELEMENT
        );
    }
    assert!(check(dense(&[vec![item]]), false).0);
}

#[test]
fn recursive_arrays_stop_at_the_wire_depth_limit() {
    static CHILDREN: ArrayFieldSchema = ArrayFieldSchema {
        arrays: &[(0, "Children", &CHILDREN)],
        leaves: &[],
    };
    let mut decoder = StructArrayDecoder::default();
    let mut wire = dense(&[]);
    for depth in 1..=4 * MAX_RECURSION_DEPTH {
        wire = dense(&[vec![(0, wire)]]);
        let (bytes, bits) = wire.finish();
        let mut stats = ArrayDecodeStats::default();
        let accepted =
            decoder.decode_checked(&bytes, bits, Some(&CHILDREN), &[], &mut stats, |_| true);
        assert_eq!(
            accepted.is_some(),
            depth < MAX_RECURSION_DEPTH,
            "depth={depth}"
        );
        assert_eq!(stats.truncations, u64::from(depth >= MAX_RECURSION_DEPTH));
        assert_eq!(
            stats.elements_decoded,
            u64::from(depth.min(MAX_RECURSION_DEPTH))
        );
    }
}

#[test]
fn movement_modes_agree_on_every_bit_prefix_and_retain_valid_updates() {
    let update = Update::new(8, [Move::new(7, [1., 2., 3.], 90)]);
    let args = rpc(2, &[(0, update.clone()), (1, update)], Some(true));
    let (bytes, bits) = args.finish();
    for end in 0..=bits {
        let span = BitSpan::with_bit_len(&bytes, end.into()).unwrap();
        let counts = movement::decode(span, MovementMode::Counts, |_, _, _| {
            panic!("counted a row")
        });
        for mode in [MovementMode::Rows, MovementMode::RowsWithWire] {
            let mut emitted = 0;
            let report = movement::decode(span, mode, |row, _, wire| {
                assert_eq!(row.shooter_character_net_guid, 8);
                assert_eq!(wire.is_some(), mode == MovementMode::RowsWithWire);
                emitted += 1;
            });
            assert_eq!(report, counts, "prefix={end}");
            assert_eq!(emitted, report.counts.total_moves);
        }
        if end == bits {
            assert_eq!(counts.counts.total_moves, 2);
            assert!(!counts.requires_raw());
        }
    }
    for capacity in [0, 256, 257, u32::MAX] {
        let (bytes, bits) = rpc(capacity, &[], None).finish();
        let span = BitSpan::with_bit_len(&bytes, bits.into()).unwrap();
        let report = movement::decode(span, MovementMode::Rows, |_, _, _| {
            panic!("empty array emitted")
        });
        assert_eq!(
            report.failure,
            (capacity > 256).then_some(MovementError::TooManyUpdates(capacity))
        );
        assert_eq!(report.requires_raw(), capacity > 256);
    }
}

#[test]
fn rejected_call_boundaries_preserve_packet_scope_and_prior_counts() {
    use vrf_base::{Cursor, Fault};
    use vrf_decode::{Capture, Route, Routes, Scope, WireInput};
    use vrf_records::PacketSchema;

    let route = Route::ResetForRespawn;
    let routes = Routes::only(&[route]);
    let mut capture = Capture::for_branch(Build::V1311.branch(), routes);
    let call = capture
        .capture_call(
            "Synthetic",
            0,
            Some("MulticastResetForRespawn"),
            &Cursor::new(&[0xff]),
        )
        .unwrap();
    let input = |start| WireInput::Call {
        fields: &[],
        start,
        parameters: None,
        call: call.clone(),
    };
    let schema = PacketSchema::empty();
    for index in [1, 65535, usize::MAX] {
        assert!(matches!(
            capture.observe(input(index), schema),
            Err(Fault::InvalidLength { .. })
        ));
        assert!(capture.values().is_empty());
    }
    capture.set_checkpoint();
    capture.observe(input(0), schema).unwrap();
    assert_eq!(capture.values().len(), 1);
    let observation = &capture.values()[0];
    assert_eq!(observation.route, route);
    assert!(observation.value.is_err());
    assert_eq!(observation.fields, 0..0);
    capture.clear_packet();
    assert_eq!(capture.scope(), Scope::Main);
    assert!(capture.values().is_empty());
    assert_eq!(capture.counts().get(route).observed, 1);
    assert_eq!(capture.counts().get(route).decoded, 0);
}

#[test]
fn invalid_later_array_preserves_moves_from_the_first_one() {
    let update = Update::new(8, [Move::new(12, [2., 4., 6.], 0)]);
    let mut args = rpc(1, &[(0, update)], None);
    args.truncate(args.len() - 8); // replace the outer property terminator
    args.field(1, &array(257, &[])).int_packed(0);
    let (bytes, bits) = args.finish();
    let span = BitSpan::with_bit_len(&bytes, bits.into()).unwrap();
    let mut timestamps = Vec::new();
    let report = movement::decode(span, MovementMode::Rows, |row, _, _| {
        timestamps.push(row.timestamp)
    });
    assert_eq!(report.failure, Some(MovementError::TooManyUpdates(257)));
    assert!(report.requires_raw());
    assert_eq!(report.counts.total_moves, 1);
    assert_eq!(timestamps, [12]);
}
