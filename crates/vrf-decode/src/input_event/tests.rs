use super::*;
use vrf_testkit::{BitWrite, BitWriter};

const EARLY: &str = "++Ares-Core+release-13.05";
const SHIFTED: &str = "++Ares-Core+release-13.11";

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
    decode(&data, width, EARLY)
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
fn shifted_slot_selection_reads_the_second_item_instead_of_a_plausible_third() {
    for pressed in [false, true] {
        let bits = window(1, BitWriter::new().bit(pressed).bits(13, 8).bits(1, 2), 0);
        let (bytes, n) = bits.finish();
        assert_eq!(
            decode(&bytes, n, SHIFTED).unwrap(),
            InputEvent::SlotButton {
                pressed,
                slot: 13,
                item_index: 1
            }
        );
        assert_eq!(
            decode(&bytes, n, EARLY).unwrap(),
            InputEvent::SlotButton {
                pressed,
                slot: 13,
                item_index: 2
            }
        );
    }
}

#[test]
fn every_ten_bit_selection_needs_the_measured_build_slot_and_index() {
    let early = [(12, 1), (12, 2), (13, 1), (13, 2), (13, 3)];
    let late = [(13, 1), (13, 2), (14, 1), (14, 2), (14, 3)];
    for (branch, stride, pairs) in [
        (EARLY, 128, early.as_slice()),
        ("++Ares-Core+release-13.10", 256, &late[..4]),
        (SHIFTED, 256, late.as_slice()),
        ("++Ares-Core+release-13.09", 0, &[][..]),
        ("++Ares-Core+release-china-13.11", 0, &[][..]),
    ] {
        for word in 0..1024u64 {
            let w = window(1, BitWriter::new().bit(true).bits(word, 10), 0);
            let (bytes, n) = w.finish();
            let expected = (word < 16).then_some((word as u8, 0)).or_else(|| {
                pairs
                    .iter()
                    .copied()
                    .find(|&(slot, index)| word == u64::from(slot) + stride * u64::from(index))
            });
            assert_eq!(
                decode(&bytes, n, branch).ok(),
                expected.map(|(slot, item_index)| InputEvent::SlotButton {
                    pressed: true,
                    slot,
                    item_index
                }),
                "{branch} word {word}"
            );
        }
    }
}

#[test]
fn fourth_item_is_scoped_to_both_edges_of_slot_14_on_13_11() {
    for pressed in [false, true] {
        let (bytes, n) =
            window(1, BitWriter::new().bit(pressed).bits(14, 8).bits(3, 2), 0).finish();
        assert_eq!(
            decode(&bytes, n, SHIFTED),
            Ok(InputEvent::SlotButton {
                pressed,
                slot: 14,
                item_index: 3
            })
        );
        for build in [
            EARLY,
            "++Ares-Core+release-13.10",
            "++Ares-Core+release-china-13.11",
        ] {
            assert_eq!(decode(&bytes, n, build), Err(Error::Unsupported));
        }
    }
}

#[test]
fn unknown_builds_and_unmeasured_relinquish_calls_fail_closed() {
    let (raw, n) = window(8, BitWriter::new().int_packed(666), 0).finish();
    assert!(decode(&raw, n, SHIFTED).is_ok());
    for branch in [
        "13.11",
        "++Ares-Core+release-14.11",
        "++Ares-Core+release-12.10",
        "++Ares-Core+release-12.11",
        "++Ares-Core+release-13.00",
    ] {
        assert!(matches!(decode(&raw, n, branch), Err(Error::Unsupported)));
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
            assert!(decode(&bytes[..(n as usize).div_ceil(8)], n, EARLY).is_err());
        }
        bytes.push(0);
        assert!(decode(&bytes, full, EARLY).is_err());
        assert!(decode(&bytes, full + 8, EARLY).is_err());
        for i in 8 + usize::from(bytes[0] >> 1)..bits.len() - 8 {
            bits[i] = true;
            assert!(read(&bits).is_err(), "pad bit {i}");
            bits[i] = false;
        }
        bits[0] = true;
        assert!(read(&bits).is_err());
    }
}

#[test]
fn malformed_prefix_and_body_error_variants_are_preserved() {
    use BitError::{Eof, IntPackedOverflow, MalformedIntPacked};
    let error = |raw: &[u8]| decode(raw, raw.len() as u32 * 8, EARLY).unwrap_err();
    let eof = |position, length, requested| {
        Error::Bits(Eof {
            position,
            length,
            requested,
        })
    };

    assert_eq!(error(&[1; 4]), eof(32, 32, 8));
    assert_eq!(
        error(&[1; 5]),
        Error::Bits(MalformedIntPacked { position: 0 })
    );
    assert_eq!(
        error(&[1, 1, 1, 1, 32]),
        Error::Bits(IntPackedOverflow { position: 0 })
    );
    assert_eq!(error(&[1, 2, 0]), Error::Framing);
    assert_eq!(error(&[2, 0, 0]), eof(0, 1, 4));
    assert_eq!(error(&[10, 34, 1]), Error::Unsupported);
}

fn capture(data: &BitWriter, player_id: i32) -> BitWriter {
    let mut rpc = BitWriter::new();
    rpc.bit(false)
        .int_packed(1)
        .int_packed(32)
        .i32(player_id)
        .int_packed(2)
        .int_packed(data.bit_len())
        .extend_bits(data)
        .int_packed(0);
    rpc
}

#[test]
fn input_call_checks_every_header_bit_and_consumes_exactly_one_rpc() {
    let layout = Layout::for_branch(EARLY).unwrap();
    let data = window(3, &[true, false], 0);
    let rpc = capture(&data, 28);
    let expected = InputCapture {
        player_id: 28,
        event: InputEvent::Jump { pressed: true },
    };
    let decode = |w: &BitWriter| {
        let (raw, bits) = w.finish();
        layout.decode_rpc(BitReader::with_bit_len(&raw, bits.into()).unwrap())
    };
    assert_eq!(decode(&rpc), Ok(expected));
    for end in 0..rpc.len() {
        assert!(decode(&rpc[..end].to_vec()).is_err(), "cut at {end}");
    }
    for i in (0..17).chain(49..65).chain(rpc.len() - 8..rpc.len()) {
        let mut wrong = rpc.clone();
        wrong[i] = !wrong[i];
        assert!(decode(&wrong).is_err(), "flipped bit {i}");
    }
    for value in [false, true] {
        let mut extra = rpc.clone();
        extra.bit(value);
        assert!(decode(&extra).is_err());
    }
    // Non-minimal representations of the same two handles, widths or terminator.
    for i in [1, 9, 49, 57, rpc.len() - 8] {
        let mut long = rpc.clone();
        long[i] = true;
        long.splice(i + 8..i + 8, [false; 8]);
        assert!(decode(&long).is_err(), "nonminimal at {i}");
    }
}

#[test]
fn full_input_calls_and_standalone_windows_agree_at_every_bit_alignment() {
    let layout = Layout::for_branch(EARLY).unwrap();
    for data in [
        window(0, BitWriter::new().bit(false).bits(6, 4).f32(-1.0), 0),
        window(1, BitWriter::new().bit(true).bits(12 + 128, 10), 0),
        window(3, &[true, false], 0),
        window(4, BitWriter::new().int_packed(0), 1),
        window(4, BitWriter::new().int_packed(128), 0),
        window(8, BitWriter::new().int_packed(65_536), 0),
        window(10, BitWriter::new().u8(254).bit(true), 0),
    ] {
        for offset in 0..8 {
            let rpc = capture(&data, i32::MIN);
            let mut frame = vec![true; offset];
            frame.extend_bits(&rpc).repeat(true, 8);
            let raw = vrf_testkit::pack(&frame);
            let mut reader = BitReader::new(&raw);
            reader.skip_bits(offset as u64).unwrap();
            let input = layout
                .decode_rpc(reader.sub_reader(u64::from(rpc.bit_len())).unwrap())
                .unwrap();
            assert_eq!(input.player_id, i32::MIN);
            assert_eq!(input.event, read(&data).unwrap());
            assert_eq!(reader.read_u8().unwrap(), 255);
        }
    }
}
