use super::*;
use vrf_testkit::{BitWrite, BitWriter};

fn read(w: &BitWriter, build: &str, route: Route) -> Result<Vec<Assist>, Error> {
    let (data, n) = w.finish();
    decode(&data, n, &format!("++Ares-Core+release-{build}"), route)
}

fn leaf(w: &mut BitWriter, handle: u32, value: u32) {
    let mut x = BitWriter::new();
    x.int_packed(value);
    w.int_packed(handle + 1)
        .int_packed(x.len() as u32)
        .extend_bits(&x);
}

fn item(w: &mut BitWriter, parent: u32, index: u32, code: u64, fields: &[u32]) {
    w.int_packed(index + 1)
        .int_packed(parent + 2)
        .int_packed(5)
        .bits(code, 5);
    for (j, &value) in fields.iter().enumerate() {
        leaf(w, parent + 2 + j as u32, value);
    }
    w.int_packed(0);
}

fn array(parent: u32, code: u64, fields: &[u32]) -> BitWriter {
    let mut w = BitWriter::new();
    w.int_packed(1);
    item(&mut w, parent, 0, code, fields);
    w.int_packed(0);
    w
}

#[test]
fn type_is_five_bits_and_one_reference_can_end_the_item() {
    for (build, route, parent) in [("11.06", Route::Point, 33), ("12.00", Route::Base, 25)] {
        let w = array(parent, 6, &[258]);
        assert_eq!(w.len(), 85);
        assert_eq!(
            read(&w, build, route).unwrap(),
            [Assist {
                assist_type: 6,
                player_state_net_guid: 258,
                equippable: None,
                tag_index: None,
            }]
        );
        assert!(read(&w, "12.01", route).is_err());
    }
}

#[test]
fn the_third_reference_changes_identity_before_the_tag_appears() {
    for (build, route, parent, guid, want) in [
        ("12.01", Route::Point, 33, 192, Equippable::Instance(192)),
        ("12.03", Route::Base, 25, 0, Equippable::Instance(0)),
        ("12.04", Route::Base, 25, 257, Equippable::Class(257)),
        ("12.07", Route::Point, 33, 0, Equippable::Class(0)),
    ] {
        let w = array(parent, 3, &[202, guid]);
        let item = read(&w, build, route).unwrap()[0];
        assert_eq!(item.equippable, Some(want));
        assert_eq!(item.tag_index, None);
        assert!(read(&w, "12.08", route).is_err());
        assert!(read(&w, "12.00", route).is_err());
    }
    assert!(read(&array(33, 7, &[208, 193]), "12.03", Route::Point).is_err());
    assert!(read(&array(33, 7, &[208, 192]), "12.04", Route::Point).is_err());
}

#[test]
fn two_unaligned_items_preserve_the_null_class_and_unregistered_tag() {
    for (build, route, parent) in [
        ("12.08", Route::Base, 25),
        ("12.09", Route::Point, 33),
        ("13.01", Route::Point, 34),
        ("13.06", Route::Base, 26),
        ("13.10", Route::Base, 27),
        ("13.11", Route::Point, 35),
        ("china-13.11", Route::Point, 35),
    ] {
        let mut w = BitWriter::new();
        w.int_packed(2);
        item(&mut w, parent, 0, 1, &[252, 0, 65535]);
        item(&mut w, parent, 1, 14, &[254, 2113, 312]);
        w.int_packed(0);
        assert_eq!(w.len(), 282);
        let result = read(&w, build, route).unwrap();
        assert_eq!(
            result,
            [
                Assist {
                    assist_type: 1,
                    player_state_net_guid: 252,
                    equippable: Some(Equippable::Class(0)),
                    tag_index: Some(65535),
                },
                Assist {
                    assist_type: 14,
                    player_state_net_guid: 254,
                    equippable: Some(Equippable::Class(2113)),
                    tag_index: Some(312),
                }
            ]
        );
        let other = match route {
            Route::Point => Route::Base,
            Route::Base => Route::Point,
        };
        assert!(read(&w, build, other).is_err());
    }
}

#[test]
fn unknown_or_unobserved_routes_and_shifted_handles_are_rejected() {
    let w = array(33, 1, &[208]);
    for build in ["11.05", "11.12", "12.10", "12.11", "13.00", "13.12"] {
        assert!(matches!(read(&w, build, Route::Point), Err(Error::Scope)));
    }
    for build in ["11.09", "12.05", "13.08", "13.09"] {
        assert!(matches!(read(&w, build, Route::Base), Err(Error::Scope)));
    }
    let (bytes, n) = w.finish();
    assert!(matches!(
        decode(&bytes, n, "11.06", Route::Point),
        Err(Error::Scope)
    ));
    let w = array(34, 10, &[244, 317, 271]);
    for build in ["12.08", "13.10", "13.11"] {
        assert!(read(&w, build, Route::Point).is_err());
    }
}

#[test]
fn malformed_members_never_yield_a_prefix() {
    let read_point = |w: &BitWriter| read(w, "13.01", Route::Point);
    let good = array(34, 10, &[226, 701, 276]);
    assert_eq!(read_point(&good).unwrap().len(), 1);
    for end in 0..good.len() {
        assert!(read_point(&good[..end].to_vec()).is_err());
    }
    let mut tail = good.clone();
    tail.bit(false);
    assert!(read_point(&tail).is_err());
    let (mut raw, n) = good.finish();
    *raw.last_mut().unwrap() |= 0x80;
    let branch = "++Ares-Core+release-13.01";
    assert!(decode(&raw, n, branch, Route::Point).is_err());
    *raw.last_mut().unwrap() &= 0x7f;
    raw.push(0);
    assert!(decode(&raw, n, branch, Route::Point).is_err());
    // Count, element, type handle, width, reference handle and width,
    // second and third handles, and both unaligned terminators.
    for start in [0, 8, 16, 24, 37, 45, 69, 77, 101, 109, 133, 141] {
        // Flip the continuation bit independently of the first value bit.
        for i in [start, start + 1] {
            let mut v = good.clone();
            v[i] = !v[i];
            assert!(read_point(&v).is_err(), "mutation at bit {i}");
        }
    }
    let mut long = BitWriter::new();
    long.u8(3).u8(0).extend_bits(&good[8..]);
    assert!(read_point(&long).is_err());
    // A reference occupying two groups but encoding a one-group number.
    assert!(read_point(&array(34, 10, &[120, 701, 276])).is_ok());
    let mut wider = good.clone();
    wider[53..69].fill(false);
    wider[53] = true;
    wider[55] = true;
    assert!(read_point(&wider).is_err());
}

#[test]
fn ordered_distinct_non_null_players_and_bounded_tag_indices() {
    let test = |w: &BitWriter| read(w, "13.05", Route::Point);
    for (code, vals) in [
        (1, [0, 0, 65535]),
        (1, [17, 0, 65535]),
        (0, [204, 0, 65535]),
        (31, [204, 0, 65535]),
        (6, [204, 305, 65536]),
        (6, [204, 305, 0]),
    ] {
        assert!(test(&array(34, code, &vals)).is_err());
    }
    for (i, player) in [(0, 206), (2, 206), (1, 204)] {
        let mut w = BitWriter::new();
        w.int_packed(2);
        item(&mut w, 34, 0, 6, &[204, 305, 244]);
        item(&mut w, 34, i, 1, &[player, 0, 65535]);
        w.int_packed(0);
        assert!(test(&w).is_err());
    }
    for n in [0, 5] {
        let mut w = BitWriter::new();
        w.int_packed(n);
        for i in 0..n {
            item(&mut w, 34, i, 6, &[204 + 2 * i, 305, 244]);
        }
        w.int_packed(0);
        assert!(test(&w).is_err());
    }
}

#[test]
fn measured_slots_include_the_gap_between_assists_and_the_broadcast_tail() {
    for (version, slot, count) in [
        ("11.06", 33, 2),
        ("12.01", 33, 3),
        ("12.04", 33, 3),
        ("12.08", 33, 4),
        ("13.08", 34, 4),
        ("china-13.11", 35, 4),
    ] {
        let plan = Layout::for_branch(&format!("++Ares-Core+release-{version}")).unwrap();
        assert_eq!(plan.parent(Route::Point), slot);
        assert_eq!(plan.parent(Route::Base), slot - 8);
        assert_eq!(plan.member_count(), count);
    }
    for version in ["12.10", "12.11", "13.00", "13.12"] {
        assert_eq!(
            Layout::for_branch(&format!("++Ares-Core+release-{version}")),
            None
        );
    }
}
