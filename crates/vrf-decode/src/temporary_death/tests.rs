use super::*;
use vrf_testkit::{BitWrite, BitWriter};

fn read(w: &BitWriter, build: &str, route: Route) -> Result<Vec<Change>, Error> {
    let (raw, bits) = w.finish();
    decode(&raw, bits, &format!("++Ares-Core+release-{build}"), route)
}

fn element(w: &mut BitWriter, h: u32, index: u32, component: u32, life: f32, delta: f32) {
    vrf_testkit::life_change(w, h, index, component, life, delta, true);
}

fn array(h: u32, extra: bool, health: f32) -> BitWriter {
    let mut w = BitWriter::new();
    w.int_packed(if extra { 3 } else { 2 });
    element(&mut w, h, 0, 160, 0., 0.);
    if extra {
        element(&mut w, h, 1, 20000, 0., -15.25);
    }
    element(&mut w, h, 1 + u32::from(extra), 250, health, -50.);
    w.int_packed(0);
    w
}

#[test]
fn two_and_three_unaligned_changes() {
    let w = array(11, false, 100.);
    assert_eq!(w.len(), 338);
    let records = read(&w, "11.11", Route::Point).unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].component_net_guid, 160);
    assert_eq!(records[1].life_result, 100.);
    let w = array(12, false, 100.);
    assert_eq!(read(&w, "13.11", Route::Point).unwrap(), records);
    for version in ["13.10", "china-13.11"] {
        assert_eq!(read(&w, version, Route::Point), Err(Error::Layout));
    }
    let w = array(12, true, 0.);
    assert_eq!(w.len(), 507);
    for v in ["13.10", "13.11", "china-13.11"] {
        let records = read(&w, v, Route::Point).unwrap();
        assert_eq!(records.len(), 3);
        assert_eq!(
            records[1],
            Change {
                component_net_guid: 20000,
                life_result: 0.,
                delta_life: -15.25,
                alive_after_change: true,
            }
        );
        assert_eq!(records[2].component_net_guid, 250);
        assert_eq!(records[2].life_result, 0.);
        assert_eq!(records[2].delta_life, -50.);
    }
}

#[test]
fn base_requires_its_own_positive_builds_and_all_three_entries() {
    for (build, h) in [("13.01", 11), ("13.04", 11), ("13.05", 11), ("13.11", 12)] {
        read(&array(h, true, 100.), build, Route::Base).unwrap();
        assert!(read(&array(h, false, 100.), build, Route::Base).is_err());
    }
    for build in ["11.11", "13.02", "13.06", "13.10", "china-13.11"] {
        for h in [11, 12] {
            assert!(read(&array(h, true, 100.), build, Route::Base).is_err());
        }
    }
}

#[test]
fn no_normal_damage_handles_or_unobserved_builds() {
    for h in [9, 10, 11, 12, 13] {
        let w = array(h, true, 100.);
        for v in [
            "11.09", "12.06", "12.10", "12.11", "13.00", "13.09", "13.12",
        ] {
            assert!(read(&w, v, Route::Point).is_err());
        }
        assert_eq!(read(&w, "12.07", Route::Point).is_ok(), h == 11);
        assert_eq!(read(&w, "13.10", Route::Point).is_ok(), h == 12);
    }
    assert!(read(&array(11, false, 100.), "12.07", Route::Point).is_err());
    let (raw, bits) = array(11, true, 100.).finish();
    assert!(decode(&raw, bits, "13.01", Route::Point).is_err());
}

#[test]
fn no_partial_array_on_short_long_or_padded_input() {
    let w = array(11, true, 100.);
    for end in 0..w.len() {
        assert!(read(&w[..end].to_vec(), "13.01", Route::Point).is_err());
    }
    for n in 1..=10 {
        let mut longer = w.clone();
        longer.resize(w.len() + n, false);
        assert!(read(&longer, "13.01", Route::Point).is_err());
    }
    let (mut raw, bits) = w.finish();
    let v = "++Ares-Core+release-13.01";
    raw.push(0);
    assert!(decode(&raw, bits, v, Route::Point).is_err());
    raw.pop();
    *raw.last_mut().unwrap() |= 128;
    assert!(decode(&raw, bits, v, Route::Point).is_err());
}

#[test]
fn reject_bad_index_handle_width_terminator_and_alive_bit() {
    let w = array(11, false, 100.);
    for b in [
        0, 1, 8, 16, 24, 48, 56, 96, 104, 144, 152, 160, 161, 169, 177, 321, 329, 330,
    ] {
        let mut bad = w.clone();
        bad[b] = !bad[b];
        assert!(read(&bad, "13.04", Route::Point).is_err(), "bit {b}");
    }
    let mut overlong = w;
    overlong[32 + 8] = true;
    overlong.splice(48..48, [false; 8]);
    overlong[24..32].copy_from_slice(BitWriter::new().int_packed(24));
    assert!(read(&overlong, "13.04", Route::Point).is_err());
}

#[test]
fn reject_duplicate_null_static_invalid_life_or_positive_loss() {
    for (guid, life, delta) in [
        (0, 0., -1.),
        (162, 100., f32::NEG_INFINITY),
        (164, f32::NAN, -1.),
        (166, 100., 0.),
        (168, -1., -1.),
        (170, 100., 1.),
        (172, 52., -2.),
        (175, 100., -1.),
        (160, 100., -1.),
        (32, 100., -1.),
    ] {
        let mut w = BitWriter::new();
        w.int_packed(2);
        element(&mut w, 11, 0, 160, 0., 0.);
        element(&mut w, 11, 1, guid, life, delta);
        w.int_packed(0);
        assert!(read(&w, "13.01", Route::Point).is_err());
    }
}

#[test]
fn downed_uses_its_own_scope_and_zero_results_even_when_flagged_alive() {
    for (version, route, parent, two) in [
        ("13.02", Route::Base, 11, false),
        ("13.02", Route::Point, 11, true),
        ("13.04", Route::Point, 11, false),
        ("13.05", Route::Point, 11, true),
        ("13.06", Route::Point, 11, true),
        ("13.10", Route::Point, 12, true),
        ("13.11", Route::Point, 12, false),
    ] {
        let branch = format!("++Ares-Core+release-{version}");
        let layout = Layout::downed_for_branch(&branch, route).unwrap();
        assert_eq!(layout.parent() as u32, parent);
        #[cfg(feature = "array")]
        assert_eq!(
            layout.schema().field_names[0],
            (parent + 1, "ChangedComponent")
        );
        for extra in [true, false] {
            let (raw, bits) = array(parent, extra, 0.).finish();
            assert_eq!(layout.decode(&raw, bits).is_ok(), extra || two);
        }
        let (raw, bits) = array(parent, true, 100.).finish();
        assert_eq!(layout.decode(&raw, bits), Err(Error::Value));
        for shifted in [parent - 2, parent - 1, parent + 1] {
            let (raw, bits) = array(shifted, true, 0.).finish();
            assert!(layout.decode(&raw, bits).is_err());
        }
    }
    for (version, route) in [
        ("13.01", Route::Point),
        ("13.08", Route::Point),
        ("china-13.11", Route::Point),
        ("13.11", Route::Base),
        ("13.05", Route::Base),
    ] {
        assert!(
            Layout::downed_for_branch(&format!("++Ares-Core+release-{version}"), route).is_none()
        );
    }
}
