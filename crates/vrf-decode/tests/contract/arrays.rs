#![forbid(unsafe_code)]

use vrf_decode::array::*;
use vrf_testkit::{
    BitBuf, BitWrite,
    replication::{array, guid, uint},
};

#[test]
fn partial_recovery_keeps_physical_order_before_implicit_termination() {
    let mut edits = array(
        5,
        &[
            (3, vec![(1, guid(23)), (2, guid(4))]),
            (1, vec![(0, vec![]), (1, guid(0))]),
            (3, vec![(1, guid(11))]),
        ],
    );
    edits.truncate(edits.len() - 16);
    let (data, n) = edits.finish();
    let mut stats = ArrayDecodeStats::default();
    let objects = decode_object_ref_array_with_stats(&data, n, &mut stats);
    assert_eq!(objects, [(3, 23), (1, 0), (3, 11)]);
    assert_eq!(stats.implicit_terminations, 1);
    assert_eq!(stats.unconsumed_nested_bits, 8);
    assert!(decode_unique_object_ref_array(&data, n, &mut stats).is_none());
    let mut decoder = StructArrayDecoder::default();
    assert!(
        decoder
            .decode_unique(&data, n, None, &[], &mut stats)
            .is_none()
    );
    let fields = decoder.decode(&data, n, None, &[], &mut stats);
    assert_eq!(fields.len(), 5);
    assert_eq!(fields[2].path, "[1]._h0");
    assert!(fields[2].raw_bits.is_empty());
}

#[test]
fn unique_handles_preserve_order_across_sparse_and_dense_slots() {
    let handles = [64, 63, u32::MAX - 1, 0, 127, 1];
    let mut decoder = StructArrayDecoder::default();
    for duplicate in [None, Some(0), Some(63), Some(64), Some(u32::MAX - 1)] {
        let fields = handles
            .into_iter()
            .chain(duplicate)
            .map(|h| (h, guid(3)))
            .collect();
        let (data, n) = array(11, &[(10, fields), (9, vec![(64, guid(4))])]).finish();
        let mut stats = ArrayDecodeStats::default();
        let rows = decoder.decode_unique(&data, n, None, &[], &mut stats);
        assert_eq!(rows.is_none(), duplicate.is_some());
        assert!(stats.is_clean());
        let rows = decoder.decode(&data, n, None, &[], &mut stats);
        assert!(
            rows.iter()
                .map(|r| r.handle)
                .eq(handles.into_iter().chain(duplicate).chain([64]))
        );
        assert_eq!(rows[0].path, "[10]._h64");
        assert_eq!(rows.last().unwrap().path, "[9]._h64");
    }
}

#[test]
fn containers_keep_schema_labels_while_live_names_win_for_leaves() {
    let nested = array(1, &[(0, vec![(14, uint(15, 4)), (15, vec![])])]);
    let (bytes, n) = array(3, &[(2, vec![(13, nested)])]).finish();
    let mut d = StructArrayDecoder::default();
    let mut s = ArrayDecodeStats::default();
    let mut names = [None; 16];
    names[13] = Some("Skip");
    names[14] = Some("Flag");
    let mut seen = vec![];
    let rows = d
        .decode_checked(
            &bytes,
            n,
            Some(&ABILITY_CASTS_SCHEMA),
            &names,
            &mut s,
            |m| {
                if m.handle == 14 {
                    assert_eq!(m.schema_name, ABILITY_EFFECTS_SCHEMA.name(14));
                }
                seen.push((m.is_array, m.depth, m.handle));
                true
            },
        )
        .unwrap();
    assert_eq!(seen, [(true, 0, 13), (false, 1, 14), (false, 1, 15)]);
    assert_eq!(rows[0].path, "[2].Effects[0].Flag");
    assert_eq!(rows[1].path, "[2].Effects[0].LocalizedStat");
    assert!(rows[1].raw_bits.is_empty());
    assert!(s.is_clean());
    assert!(
        d.decode_checked(&bytes, n, Some(&ABILITY_CASTS_SCHEMA), &[], &mut s, |m| !m
            .is_array)
            .is_none()
    );
    assert!(s.is_clean());
    let (bytes, n) = array(1, &[(0, vec![(1, uint(1, 1))])]).finish();
    let rows = d.decode_exact(&bytes, n, &[], &mut s);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].raw_bits.as_slice(), [1]);
    d.trim();
}

#[test]
fn strict_arrays_allow_double_zero_only_for_nonempty_unchanged_containers() {
    for (count, edit, accept) in [(0, false, false), (1, false, true), (1, true, false)] {
        let items = [(0, vec![])];
        let mut bits = array(count, if edit { &items } else { &[] });
        bits.int_packed(0);
        let (raw, n) = bits.finish();
        let mut stats = ArrayDecodeStats::default();
        let mut d = StructArrayDecoder::default();
        assert_eq!(
            d.decode_checked(
                &raw,
                n,
                Some(&ABILITY_CASTS_SCHEMA),
                &[],
                &mut stats,
                |_| true
            )
            .is_some(),
            accept
        );
        assert!(
            d.decode_checked(&raw, n, None, &[], &mut stats, |_| true)
                .is_none()
        );
        let mut s = ArrayDecodeStats::default();
        assert!(d.decode(&raw, n, None, &[], &mut s).is_empty());
        assert!(s.is_clean());
    }
    for byte in 0..=255 {
        let mut s = ArrayDecodeStats::default();
        decode_object_ref_array_with_stats(&[0, 0, byte], 24, &mut s);
        assert_eq!(s.errors, u64::from(byte & 1 != 0));
        assert_eq!(
            s.unconsumed_root_bits,
            if byte != 0 && byte & 1 == 0 { 8 } else { 0 }
        );
    }
}

#[test]
fn limits_keep_raw_tail_at_the_current_path_and_never_charge_it_as_residual() {
    for n in [128, 129] {
        let fields: Vec<_> = (0..n).map(|h| (h, vec![])).collect();
        let (raw, bits) = array(1, &[(0, fields)]).finish();
        let mut s = ArrayDecodeStats::default();
        let out = decode_struct_array(&raw, bits, None, &[], &mut s);
        assert_eq!(s.truncations, u64::from(n > 128));
        assert_eq!(out.len(), n as usize);
        if n > 128 {
            assert_eq!(out[128].path, "[0]._raw");
        }
        assert_eq!(s.unconsumed_root_bits, 0);
    }
    let (raw, n) = BitBuf::new()
        .int_packed(MAX_ELEMENTS + 1)
        .bits(3, 2)
        .finish();
    let mut s = ArrayDecodeStats::default();
    let rows = decode_struct_array(&raw, n, None, &[], &mut s);
    assert_eq!(rows[0].path, "._raw");
    assert_eq!(rows[0].bit_count, 2);
    assert_eq!(s.truncations, 1);
}

#[test]
fn malformed_controls_and_padding_fail_only_where_canonicality_is_required() {
    let mut d = StructArrayDecoder::default();
    let mut s = ArrayDecodeStats::default();
    let overlong = [3, 0, 2, 2, 2, 1, 0, 0];
    assert_eq!(d.decode_exact(&overlong, 57, &[], &mut s).len(), 1);
    assert!(s.is_clean());
    assert!(
        d.decode_checked(&overlong, 57, None, &[], &mut s, |_| true)
            .is_none()
    );
    let (mut data, n) = array(1, &[(0, vec![(0, vec![true])])]).finish();
    *data.last_mut().unwrap() |= 128;
    assert!(
        d.decode_checked(&data, n, None, &[], &mut s, |_| true)
            .is_none()
    );
    assert_eq!(s.errors, 2);
}

#[test]
fn output_limits_stop_emission_but_continue_checking_each_terminator() {
    let mut decoder = StructArrayDecoder::default();
    let edits = (MAX_TOTAL_LEAVES as u32 / MAX_FIELDS_PER_ELEMENT) + 1;
    let mut stream = BitBuf::new();
    stream.int_packed(edits);
    for i in 1..=edits {
        stream.int_packed(i);
        for h in 0..MAX_FIELDS_PER_ELEMENT {
            stream.field(h, &[]);
        }
        stream.int_packed(0);
    }
    let (bytes, bits) = stream.finish();
    let mut stats = ArrayDecodeStats::default();
    let out = decoder.decode_exact(&bytes, bits, &[], &mut stats);
    assert_eq!(out.len(), MAX_TOTAL_LEAVES);
    assert_eq!(stats.truncations, 1);
    assert_eq!(stats.implicit_terminations, 1);
    assert_eq!(stats.elements_decoded, u64::from(edits));
    decoder.trim();

    let huge = "a".repeat(MAX_TOTAL_PATH_BYTES);
    let fields = vec![(0, vec![true]), (1, vec![]), (1, vec![]), (0, vec![])];
    let (bytes, bits) = array(1, &[(0, fields)]).finish();
    let mut stats = ArrayDecodeStats::default();
    let out = decoder.decode_exact(&bytes, bits, &[None, Some(&huge)], &mut stats);
    assert_eq!(out.len(), 1);
    assert_eq!(stats.truncations, 1);
    assert_eq!(stats.unconsumed_root_bits, 0);
    let out = decoder.decode_exact(&bytes, bits, &[], &mut stats);
    assert_eq!(out.len(), 4);
    assert_eq!(stats.truncations, 1);
}
