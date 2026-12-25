use super::*;
use vrf_testkit::{BitWrite, BitWriter};

fn member(b: &mut BitWriter, handle: u32, payload: &[bool]) {
    b.int_packed(handle + 1)
        .int_packed(payload.len() as u32)
        .extend_bits(payload);
}

fn header() -> BitWriter {
    let mut b = BitWriter::new();
    b.bit(true).i32(9).i32(7).i32(1).i32(1).i32(55).i32(91);
    b
}

fn attributes(name: &str, guid: u32) -> BitWriter {
    let mut b = BitWriter::new();
    b.int_packed(1).int_packed(1);
    member(&mut b, 28, BitWriter::new().fstring("Example"));
    member(
        &mut b,
        29,
        BitWriter::new()
            .i32(1)
            .bit(false)
            .fstring(name)
            .i32(0)
            .int_packed(guid),
    );
    member(&mut b, 30, BitWriter::new().int_packed(191));
    member(&mut b, 31, BitWriter::new().f32(-0.25));
    b.int_packed(0).int_packed(0);
    b
}

fn context(mask: u8, extra: u8) -> BitWriter {
    let mut b = BitWriter::new();
    b.bits(3, 9).bits(mask.into(), 7);
    if mask & 1 != 0 {
        b.int_packed(1234);
    }
    if mask & 2 != 0 {
        b.int_packed(5678);
    }
    b.bits(extra.into(), 2);
    if extra & 1 != 0 {
        b.u32(11);
    }
    if extra & 2 != 0 {
        b.int_packed(20_000);
    }
    b
}

fn modifiers() -> BitWriter {
    let mut b = BitWriter::new();
    b.int_packed(2);
    for (i, value) in [(1, 0.25), (2, -0.5)] {
        b.int_packed(i);
        member(&mut b, 39, BitWriter::new().f32(value));
        b.int_packed(0);
    }
    b.int_packed(0);
    b
}

fn fields() -> Vec<(u32, BitWriter)> {
    let mut b = Vec::new();
    let mut add = |h, v: &BitWriter| b.push((h, v.clone()));
    add(26, BitWriter::new().int_packed(301));
    add(27, &attributes("Example", 191));
    add(33, BitWriter::new().f32(4.25));
    add(34, BitWriter::new().f32(0.125));
    add(35, BitWriter::new().f32(1.0));
    add(36, &vec![true]);
    add(37, &vec![true]);
    add(38, &modifiers());
    add(41, BitWriter::new().i32(3));
    add(42, &vec![false; 16]);
    add(45, &context(3, 3));
    add(46, BitWriter::new().f32(1.5));
    add(47, &vec![false; 2]);
    add(48, &vec![false; 16]);
    add(51, BitWriter::new().f32(67.0));
    b
}

fn body(items: &[(u32, BitWriter)]) -> BitWriter {
    let mut b = header();
    for (h, bits) in items {
        member(&mut b, *h, bits);
    }
    b.int_packed(0);
    b
}

fn tail(h: u32, b: &BitWriter) -> BitWriter {
    let mut t = BitWriter::new();
    t.serialized_int(h, 37)
        .int_packed(b.bit_len())
        .extend_bits(b);
    t
}

fn read(b: &BitWriter, window: Window) -> Result<Delta, Error> {
    let (data, count) = b.finish();
    decode(&data, count, window)
}

#[test]
fn both_framings_return_every_value_and_keep_signed_bookkeeping() {
    let b = body(&fields());
    let d = read(&b, Window::Body).unwrap();
    assert_eq!(read(&tail(1, &b), Window::ClassNetCache).unwrap(), d);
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
    let only = read(&deletes, Window::Body).unwrap();
    assert!(only.changed_items.is_empty());
    assert_eq!(only.header.base_replication_key, -1);
    assert_eq!(only.deleted_replication_ids, [99]);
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
        let d = read(&body(&members), Window::Body).unwrap();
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
        assert!(read(&body(&m), Window::Body).is_err(), "missing {index}");
        let mut m = fields();
        m.insert(index, m[index].clone());
        assert!(read(&body(&m), Window::Body).is_err(), "duplicate {index}");
        let mut m = fields();
        m[index].1.push(false);
        assert!(read(&body(&m), Window::Body).is_err(), "suffix {index}");
        let mut m = fields();
        m[index].1.pop();
        assert!(read(&body(&m), Window::Body).is_err(), "short {index}");
    }
    let mut m = fields();
    m.swap(2, 3);
    assert!(read(&body(&m), Window::Body).is_err());
}

#[test]
fn nested_redundancy_and_unmeasured_variants_fail_closed() {
    let reject = |handle, payload: BitWriter| {
        let mut m = fields();
        m.iter_mut().find(|(h, _)| *h == handle).unwrap().1 = payload;
        assert!(read(&body(&m), Window::Body).is_err(), "handle {handle}");
    };
    reject(27, attributes("Another", 191));
    reject(27, attributes("Example", 193));
    for def in [0, 200] {
        let mut value = BitWriter::new();
        value.int_packed(def);
        reject(26, value);
    }
    let mut path = attributes("Example", 191);
    // Corrupt the terminator in the first string; the path copy stays intact.
    path[16 + 16 + 32 + 7 * 8] = true;
    reject(27, path);
    for h in [33, 34, 35, 46, 51] {
        let mut nan = BitWriter::new();
        nan.f32(f32::NAN);
        reject(h, nan);
    }
    for h in [36, 37] {
        reject(h, vec![false]);
    }
    for h in [42, 48] {
        let mut count = BitWriter::new();
        count.int_packed(1).int_packed(0);
        reject(h, count);
    }
    reject(47, vec![true, false]);
    reject(45, context(4, 0));
    reject(45, context(0, 2));
    let mut null_source = BitWriter::new();
    null_source.bits(3, 9).bits(1, 7).int_packed(0).bits(0, 2);
    reject(45, null_source);
    let mut prefix = context(3, 3);
    prefix[8] = true;
    reject(45, prefix);
    let mut m = modifiers();
    m[8] = true; // IntPacked continues into the first element.
    reject(38, m);
    let mut m = modifiers();
    m[8 + 64 + 2] = false; // Second element index becomes 0.
    reject(38, m);
    let mut m = modifiers();
    m.truncate(m.len() - 8);
    reject(38, m);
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
            let d = read(&build(&ids, split), Window::Body).unwrap();
            assert_eq!(d.deleted_replication_ids, &ids[..split]);
            assert_eq!(d.changed_items.len(), total - split);
            ids[total - 1] = ids[0];
            assert_eq!(
                read(&build(&ids, split), Window::Body).unwrap_err(),
                Error::DuplicateId
            );
        }
    }
}

#[test]
fn reject_every_truncation_trailer_wrong_handle_and_extra_frame() {
    let b = body(&fields());
    let t = tail(1, &b);
    for (bits, window) in [(&b, Window::Body), (&t, Window::ClassNetCache)] {
        let (mut data, full) = bits.finish();
        for n in 0..full {
            let cut = &data[..(n as usize).div_ceil(8)];
            assert!(decode(cut, n, window).is_err(), "{window:?} {n}");
        }
        data.push(0);
        assert!(decode(&data, full, window).is_err());
        let mut more = bits.clone();
        more.push(false);
        assert!(read(&more, window).is_err());
    }
    assert!(read(&tail(0, &b), Window::ClassNetCache).is_err());
    let mut more = t.clone();
    more.extend_bits(&t);
    assert!(read(&more, Window::ClassNetCache).is_err());
    let mut unsupported = b.clone();
    unsupported[0] = false;
    assert!(read(&unsupported, Window::Body).is_err());
    let mut negative = b;
    negative[65..97].fill(true);
    assert!(read(&negative, Window::Body).is_err());
}
