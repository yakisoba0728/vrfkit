use super::*;
use Error::{AttributePath, Header as InvalidHeader, Unsupported, Window as InvalidWindow};
use Window::{Body, ClassNetCache};
use vrf_testkit::gameplay_effects::{attributes, body, context, fields, header, modifiers, tail};
use vrf_testkit::{BitWrite, BitWriter};

fn read(b: &BitWriter, window: Window) -> Result<Delta, Error> {
    let (data, count) = b.finish();
    decode(&data, count, window)
}

#[test]
fn reader_decodes_only_the_remaining_window_at_every_alignment() {
    let b = body(&fields());
    let expected = read(&b, Body).unwrap();
    for (bits, kind) in [(&b, Body), (&tail(1, &b), ClassNetCache)] {
        for offset in 0..8 {
            let (data, end) = BitWriter::new()
                .repeat(true, offset)
                .extend_bits(bits)
                .bit(true)
                .finish();
            for extra in [-1i64, 0, 1] {
                let len = (i64::from(end) - 1 + extra) as u64;
                let mut r = BitReader::with_bit_len(&data, len).unwrap();
                r.skip_bits(offset as u64).unwrap();
                if extra == 0 && kind == ClassNetCache {
                    let checked = class_net_cache_body(r.clone()).unwrap();
                    assert_eq!(checked.bits_remaining(), u64::from(b.bit_len()));
                    assert_eq!(decode_reader(checked, Body).unwrap(), expected);
                }
                let value = decode_reader(r, kind);
                if extra == 0 {
                    assert_eq!(value.as_ref().unwrap(), &expected);
                } else {
                    assert!(value.is_err());
                }
            }
        }
    }
}

#[test]
fn both_framings_return_every_value_and_keep_signed_bookkeeping() {
    let b = body(&fields());
    let d = read(&b, Body).unwrap();
    assert_eq!(read(&tail(1, &b), ClassNetCache).unwrap(), d);
    assert_eq!(d.header.array_replication_key, 9);
    assert_eq!(d.header.base_replication_key, 7);
    assert_eq!(d.deleted_replication_ids, [55]);
    assert_eq!(d.changed_items.len(), 1);
    let e = &d.changed_items[0];
    assert_eq!((e.replication_id, e.definition_net_guid), (91, 301));
    assert_eq!(e.duration, 4.25);
    assert_eq!(e.period, 0.125);
    assert_eq!(e.chance_to_apply_to_target, 1.0);
    assert_eq!(e.stack_count, 3);
    assert_eq!(e.level, 1.5);
    assert_eq!(e.start_server_world_time, 67.0);
    assert_eq!(e.evaluated_magnitudes, [0.25, -0.5]);
    assert_eq!(
        e.modified_attributes,
        [ModifiedAttribute {
            name: "Example".into(),
            owner_net_guid: 191,
            total_magnitude: -0.25,
        }]
    );
    assert_eq!(
        e.context,
        EffectContext {
            source_net_guid: Some(1234),
            causer_net_guid: Some(5678),
            extra_word: Some(11),
            associated_net_guid: Some(20_000),
        }
    );

    let mut deletes = BitWriter::new();
    deletes.bit(true).i32(1).i32(-1).i32(1).i32(0).i32(99);
    let only = read(&deletes, Body).unwrap();
    assert!(only.changed_items.is_empty());
    assert_eq!(only.header.base_replication_key, -1);
    assert_eq!(only.deleted_replication_ids, [99]);

    let (mut bytes, bits) = deletes.finish();
    *bytes.last_mut().unwrap() |= 0x80;
    assert_eq!(decode(&bytes, bits, Body), Err(Error::Window));
    let borrowed = BitReader::with_bit_len(&bytes, bits.into()).unwrap();
    assert_eq!(decode_reader(borrowed, Body).unwrap(), only);
}

#[test]
fn optional_references_and_empty_arrays_are_not_fabricated() {
    for (mask, extra) in [(0, 0), (1, 1), (1, 3), (2, 0), (3, 2)] {
        let mut members = fields();
        for (h, bits) in &mut members {
            match *h {
                27 | 38 => *bits = vec![false; 16],
                45 => *bits = context(mask, extra),
                _ => (),
            }
        }
        let d = read(&body(&members), Body).unwrap();
        let e = &d.changed_items[0];
        assert!(e.evaluated_magnitudes.is_empty() && e.modified_attributes.is_empty());
        assert_eq!(e.context.source_net_guid, (mask & 1 != 0).then_some(1234));
        assert_eq!(e.context.causer_net_guid, (mask & 2 != 0).then_some(5678));
        assert_eq!(e.context.extra_word, (extra & 1 != 0).then_some(11));
        assert_eq!(
            e.context.associated_net_guid,
            (extra & 2 != 0).then_some(20_000)
        );
    }
}

#[test]
fn every_member_is_required_in_order_and_must_close_its_own_window() {
    for index in 0..fields().len() {
        let mut m = fields();
        m.remove(index);
        assert!(read(&body(&m), Body).is_err(), "missing {index}");
        let mut m = fields();
        m.insert(index, m[index].clone());
        assert!(read(&body(&m), Body).is_err(), "duplicate {index}");
        let mut m = fields();
        m[index].1.push(false);
        assert!(read(&body(&m), Body).is_err(), "suffix {index}");
        let mut m = fields();
        m[index].1.pop();
        assert!(read(&body(&m), Body).is_err(), "short {index}");
    }
    let mut m = fields();
    m.swap(2, 3);
    assert!(read(&body(&m), Body).is_err());
}

#[test]
fn nested_redundancy_and_unmeasured_variants_fail_closed() {
    let check = |handle, payload: &[bool], expected| {
        let mut m = fields();
        m.iter_mut().find(|(h, _)| *h == handle).unwrap().1 = payload.to_vec();
        assert_eq!(read(&body(&m), Body), Err(expected), "handle {handle}");
    };
    check(27, &attributes("Another", 191), AttributePath);
    check(27, &attributes("Example", 193), AttributePath);
    for def in [0, 200] {
        check(26, BitWriter::new().int_packed(def), Unsupported);
    }
    let mut path = attributes("Example", 191);
    // Corrupt the terminator in the first string; the path copy stays intact.
    path[16 + 16 + 32 + 7 * 8] = true;
    check(27, &path, AttributePath);
    for h in [33, 34, 35, 46, 51] {
        check(h, BitWriter::new().f32(f32::NAN), Error::NonFinite);
    }
    for h in [36, 37] {
        check(h, &[false], Unsupported);
    }
    for h in [42, 48] {
        check(h, BitWriter::new().int_packed(1).int_packed(0), Unsupported);
    }
    check(47, &[true, false], Unsupported);
    check(45, &context(4, 0), Unsupported);
    check(45, &context(0, 2), Unsupported);
    let mut null_source = BitWriter::new();
    null_source.bits(3, 9).bits(1, 7).int_packed(0).bits(0, 2);
    check(45, &null_source, Unsupported);
    let mut prefix = context(3, 3);
    prefix[8] = true;
    check(45, &prefix, Unsupported);
    // A continuing first index consumes the implicit packed handle.
    for (bit, value, expected, actual) in [(8, true, 1, 1 + (40 << 7)), (8 + 64 + 2, false, 2, 0)] {
        let mut m = modifiers();
        m[bit] = value;
        check(38, &m, Error::Layout { expected, actual });
    }
    let mut m = modifiers();
    m.truncate(m.len() - 8);
    let n = m.len() as u64;
    check(
        38,
        &m,
        Error::Bits(BitError::Eof {
            position: n,
            length: n,
            requested: 8,
        }),
    );
}

#[test]
fn one_id_cannot_be_updated_twice_or_also_deleted_in_a_window() {
    let item = &body(&fields())[header().len()..];
    let build = |ids: &[i32], split: usize| {
        let mut b = BitWriter::new();
        b.bit(true)
            .i32(9)
            .i32(7)
            .i32(split as i32)
            .i32((ids.len() - split) as i32);
        for id in &ids[..split] {
            b.i32(*id);
        }
        for id in &ids[split..] {
            b.i32(*id).extend_bits(item);
        }
        b
    };
    for total in [2, 8, 9] {
        // All updates, a duplicate across lists, and all deletions.
        for split in [0, total / 2, total] {
            let mut ids: Vec<i32> = (0..total as i32).collect();
            let d = read(&build(&ids, split), Body).unwrap();
            assert_eq!(d.deleted_replication_ids, &ids[..split]);
            let changed = d
                .changed_items
                .iter()
                .map(|i| i.replication_id)
                .collect::<Vec<_>>();
            assert_eq!(changed, &ids[split..]);
            ids[total - 1] = ids[0];
            assert_eq!(read(&build(&ids, split), Body), Err(Error::DuplicateId));
        }
    }
}

#[test]
fn reject_every_truncation_trailer_wrong_handle_and_extra_frame() {
    let b = body(&fields());
    let t = tail(1, &b);
    for (bits, window, suffix) in [
        (&b, Body, Error::Residual),
        (&t, ClassNetCache, InvalidWindow),
    ] {
        let (mut data, full) = bits.finish();
        for n in 0..full {
            let cut = &data[..(n as usize).div_ceil(8)];
            assert!(decode(cut, n, window).is_err(), "{window:?} {n}");
        }
        data.push(0);
        assert_eq!(decode(&data, full, window), Err(InvalidWindow));
        let mut more = bits.clone();
        more.push(false);
        assert_eq!(read(&more, window), Err(suffix));
    }
    assert_eq!(read(&tail(0, &b), ClassNetCache), Err(InvalidWindow));
    let mut more = t.clone();
    more.extend_bits(&t);
    assert_eq!(read(&more, ClassNetCache), Err(InvalidWindow));
    let mut unsupported = b.clone();
    unsupported[0] = false;
    assert_eq!(read(&unsupported, Body), Err(InvalidHeader));
    let mut negative = b;
    negative[65..97].fill(true);
    assert_eq!(read(&negative, Body), Err(InvalidHeader));
}
