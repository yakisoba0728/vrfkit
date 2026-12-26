use super::*;
use vrf_testkit::{BitWrite, BitWriter, life_change};

fn read(layout: Layout, bits: &BitWriter) -> Result<Vec<Change>, Error> {
    let (raw, width) = bits.finish();
    layout.decode(&raw, width)
}

fn array(h: u32, count: u32) -> BitWriter {
    let mut bits = BitWriter::new();
    bits.int_packed(count);
    for i in 0..count {
        let guid = [0, 32768, 255, 9, 11][i as usize];
        life_change(&mut bits, h, i, guid, 12.5, i as f32 - 1.0, i % 2 == 1);
    }
    bits.int_packed(0);
    bits
}

#[test]
fn layouts_do_not_interchange_and_every_entry_preserves_nulls_and_signs() {
    let layouts = [
        (Layout::Section, 0),
        (Layout::BySection, 1),
        (Layout::Damage, 9),
        (Layout::DamageWithIcon, 10),
    ];
    for (layout, parent) in layouts {
        for n in 0..=5 {
            let bits = array(parent, n);
            for (other, _) in layouts {
                let changes = read(other, &bits);
                if layout != other || !(1..=4).contains(&n) {
                    assert!(changes.is_err());
                    continue;
                }
                let items = changes.unwrap();
                assert_eq!(items.len(), n as usize);
                assert_eq!(
                    items[0],
                    Change {
                        component_net_guid: 0,
                        life_result: 12.5,
                        delta_life: -1.0,
                        alive_after_change: false
                    }
                );
                if n > 1 {
                    assert_eq!(items[1].component_net_guid, 32768);
                    assert!(items[1].alive_after_change);
                }
            }
        }
    }
}

#[test]
fn complete_framing_and_every_bit_of_a_later_entry_are_required() {
    let l = Layout::DamageWithIcon;
    let b = array(10, 3);
    let (mut raw, bits) = b.finish();
    for n in 0..bits {
        assert!(l.decode(&raw[..(n as usize).div_ceil(8)], n).is_err());
    }
    let mut extended = b.clone();
    extended.bit(false);
    assert_eq!(read(l, &extended), Err(Error::Window));
    raw.push(0);
    assert_eq!(l.decode(&raw, bits), Err(Error::Window));
    raw.pop();
    *raw.last_mut().unwrap() |= 128;
    assert_eq!(l.decode(&raw, bits), Err(Error::Window));
    // Count, first index, every member handle and width, item and list ends.
    for i in [0, 8, 16, 24, 40, 48, 88, 96, 136, 144, 153, b.len() - 8] {
        let mut changed = b.clone();
        changed[i] = !changed[i];
        assert!(read(l, &changed).is_err(), "bit {i}");
    }
}

#[test]
fn packed_references_and_both_floats_require_their_exact_encodings() {
    for guid in [0, 127, 128, 1 << 14, 1 << 21, u32::MAX] {
        let mut b = BitWriter::new();
        b.int_packed(1);
        life_change(&mut b, 1, 0, guid, 0., -0., false);
        b.int_packed(0);
        let x = read(Layout::BySection, &b).unwrap()[0];
        assert_eq!(x.component_net_guid, guid);
        assert_eq!(x.delta_life.to_bits(), (-0.0f32).to_bits());
    }
    let mut b = array(1, 1);
    // First reference declares 16 bits, with a redundant second byte.
    b.splice(24..40, BitWriter::new().int_packed(16).u8(1).u8(0).clone());
    assert_eq!(read(Layout::BySection, &b), Err(Error::Value));
    for (life, delta) in [(f32::INFINITY, 1.), (3., f32::NAN)] {
        let mut b = BitWriter::new();
        b.int_packed(1);
        life_change(&mut b, 1, 0, 1, life, delta, true);
        b.int_packed(0);
        assert_eq!(read(Layout::BySection, &b), Err(Error::Value));
    }
}
