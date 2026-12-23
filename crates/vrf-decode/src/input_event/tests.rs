use super::*;
use vrf_testkit::{BitWrite, BitWriter};

fn window(tag: u32, body: &[bool], trailer: u8) -> BitWriter {
    let mut b = BitWriter::new();
    let n = body.len() + 4;
    b.int_packed(n as u32).bits(tag.into(), 4).extend_bits(body);
    b.resize(8 + 8 * n.div_ceil(8), false);
    b.bits(trailer.into(), 8);
    b
}

fn read(w: &BitWriter) -> Result<InputEvent, Error> {
    let (data, width) = w.finish();
    decode(&data, width)
}

#[test]
fn timed_button_is_a_code_and_clock_even_on_a_release_run() {
    let mut prior = None;
    for code in 0..15 {
        let w = window(0, BitWriter::new().bit(false).bits(code, 4).f32(32.25), 0);
        let (bytes, width) = w.finish();
        assert_eq!(width, 64);
        assert_eq!(
            read(&w).unwrap(),
            InputEvent::TimedButton {
                pressed: false,
                code: code as u8,
                movement_time_seconds: 32.25,
            }
        );
        // What the legacy extractor calls a sequence increases by one here.
        let old = u64::from_le_bytes(bytes.try_into().unwrap()) >> 13;
        if let Some(last) = prior {
            assert_eq!(old, last + 1);
        }
        prior = Some(old);
    }
    assert_eq!(
        read(&window(
            0,
            BitWriter::new().bit(true).bits(0, 4).f32(-1.0),
            0
        ))
        .unwrap(),
        InputEvent::TimedButton {
            pressed: true,
            code: 0,
            movement_time_seconds: -1.0
        }
    );
}

#[test]
fn packed_references_start_before_the_legacy_flag_bit() {
    for guid in [0, 802, 40_000] {
        for trailer in [0, 1] {
            let event = read(&window(4, BitWriter::new().int_packed(guid), trailer)).unwrap();
            assert_eq!(
                event,
                InputEvent::Equip {
                    item_net_guid: guid,
                    trailer: trailer == 1
                }
            );
        }
        if guid != 0 {
            assert_eq!(
                read(&window(8, BitWriter::new().int_packed(guid), 0)).unwrap(),
                InputEvent::Relinquish {
                    item_net_guid: guid
                }
            );
        }
    }
}

#[test]
fn slot_jump_and_interaction_have_different_bit_orders() {
    for pressed in [false, true] {
        let slot = BitWriter::new().bit(pressed).bits(13, 7).bits(2, 3).clone();
        assert_eq!(
            read(&window(1, &slot, 0)).unwrap(),
            InputEvent::SlotButton {
                pressed,
                slot: 13,
                item_index: 2
            }
        );
        assert_eq!(
            read(&window(3, &[pressed, false], 0)).unwrap(),
            InputEvent::Jump { pressed }
        );
        for code in [1, 254] {
            let payload = BitWriter::new().bits(code, 8).bit(pressed).clone();
            assert_eq!(
                read(&window(10, &payload, 0)).unwrap(),
                InputEvent::Interaction {
                    code: code as u8,
                    pressed
                }
            );
        }
    }
    let clear = window(10, BitWriter::new().bits(255, 8).bit(false), 0);
    assert_eq!(
        read(&clear).unwrap(),
        InputEvent::Interaction {
            code: 255,
            pressed: false
        }
    );
}

#[test]
fn reject_wrong_width_noncanonical_reference_and_unseen_fields() {
    for time in [f32::NAN, f32::INFINITY, -0.5] {
        assert!(
            read(&window(
                0,
                BitWriter::new().bit(true).bits(1, 4).f32(time),
                0
            ))
            .is_err()
        );
    }
    for bad in [
        window(2, &[true, false], 0),
        window(3, &[true, true], 0),
        window(3, &[true], 0),
        window(3, &[true, false], 1),
        window(1, BitWriter::new().bit(true).bits(32, 7).bits(0, 3), 0),
        window(1, BitWriter::new().bit(true).bits(1, 7).bits(1, 3), 0),
        window(8, BitWriter::new().int_packed(0), 0),
        window(8, BitWriter::new().int_packed(802), 1),
        window(4, BitWriter::new().int_packed(801), 0),
        window(4, BitWriter::new().int_packed(802), 2),
        window(4, BitWriter::new().bits(1, 8).bits(0, 8), 0),
        window(4, BitWriter::new().int_packed(802).bits(0, 8), 0),
        window(10, BitWriter::new().bits(254, 8).bit(true), 1),
        window(10, BitWriter::new().bits(255, 8).bit(true), 0),
        window(10, BitWriter::new().bits(0, 8).bit(false), 0),
    ] {
        assert!(read(&bad).is_err());
    }
}

#[test]
fn padding_prefix_and_every_truncation_are_checked() {
    for mut bits in [
        window(0, BitWriter::new().bit(true).bits(6, 4).f32(0.25), 0),
        window(1, BitWriter::new().bit(true).bits(4, 7).bits(0, 3), 0),
        window(3, &[true, false], 0),
        window(4, BitWriter::new().int_packed(4_400), 1),
        window(8, BitWriter::new().int_packed(40_000), 0),
        window(10, BitWriter::new().bits(1, 8).bit(true), 0),
    ] {
        assert!(read(&bits).is_ok());
        let (mut bytes, full) = bits.finish();
        for n in 0..full {
            assert!(decode(&bytes[..(n as usize).div_ceil(8)], n).is_err());
        }
        bytes.push(0);
        assert!(decode(&bytes, full).is_err());
        assert!(decode(&bytes, full + 8).is_err());
        for i in 8 + usize::from(bytes[0] >> 1)..bits.len() - 8 {
            bits[i] = true;
            assert!(read(&bits).is_err(), "pad bit {i}");
            bits[i] = false;
        }
        bits[0] = true;
        assert!(read(&bits).is_err());
    }
}
