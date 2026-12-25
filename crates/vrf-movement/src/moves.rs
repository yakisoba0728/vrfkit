//! The movement section and the move record inside it. A 3-bit marker out of
//! sequence means the cursor has drifted: an error, not skipped, since reading
//! on from a desynced position yields well-formed nonsense.

use vrf_bitio::BitReader;

use crate::error::MovementError;
use crate::types::{MovementMove, MovementWire, RpcDecodeResult};

/// Raw u16 angle to degrees; yaw and pitch match an independent parser exactly.
const ANGLE_SCALE: f64 = 360.0 / 65536.0;

/// Magic byte at the start of a movement section.
pub(crate) const MOVEMENT_MAGIC: u8 = 0x52;

/// Parse through the explicit zero marker. The caller then reads the input
/// component boundary and headers from the same logical payload window.
///
/// `RAW` selects whether the fields [`MovementMove`] drops are read into the
/// [`MovementWire`] handed to `emit` (otherwise they are skipped and the wire
/// is all default): a compile-time switch, so the exporting path pays nothing.
pub(crate) fn parse_movement_section<const RAW: bool>(
    reader: &mut BitReader<'_>,
    shooter_guid: u32,
    result: &mut RpcDecodeResult,
    emit: &mut impl FnMut(MovementMove, MovementWire),
) -> Result<(), MovementError> {
    let mut expected_marker = 1;
    let mut current = first_move_header(reader)?;
    while let Some(header) = current {
        let (mv, wire) = parse_single_move::<RAW>(reader, shooter_guid, header)?;

        // A clear sentinel and a zero marker finish the section. Otherwise
        // check only the sentinel here. A missing or mismatched next marker
        // must still leave this complete move in the emitted prefix.
        let mut probe = reader.clone();
        let last = matches!(probe.read_bits(4), Ok(0));
        if last {
            *reader = probe;
        } else if reader.read_bit()? {
            return Err(MovementError::ErrorSentinel);
        }
        emit(mv, wire);
        result.total_moves += 1;
        if last {
            break;
        }
        expected_marker = next_marker(expected_marker);
        current = move_header(reader, expected_marker)?;
    }

    Ok(())
}

/// The marker expected after `marker`: 1 to 7, wrapping to 1 and never 0.
#[inline]
pub(crate) fn next_marker(marker: u8) -> u8 {
    let next = (marker + 1) & 7;
    if next < 2 { 1 } else { next }
}

/// A nonempty section starts with magic, marker 1 and the 25-bit header.
/// Commit the combined read only on that exact prefix. Otherwise the
/// individual reads preserve the first failure and the empty section case.
#[inline(always)]
fn first_move_header(reader: &mut BitReader<'_>) -> Result<Option<u64>, MovementError> {
    let mut probe = reader.clone();
    if let Ok(word) = probe.read_bits(36) {
        if word as u8 == MOVEMENT_MAGIC && (word >> 8) & 7 == 1 {
            *reader = probe;
            return Ok(Some(word >> 11));
        }
    }
    let magic = reader.read_u8()?;
    if magic != MOVEMENT_MAGIC {
        return Err(MovementError::InvalidMagic(magic));
    }
    move_header(reader, 1)
}

/// Probe the 3-bit marker and 25-bit header in one read. Only the expected
/// marker owns a header. A terminator or mismatch consumes just three bits,
/// and short windows must still report the individual read that failed.
#[inline(always)]
fn move_header(reader: &mut BitReader<'_>, expected: u8) -> Result<Option<u64>, MovementError> {
    let mut probe = reader.clone();
    let marker = if let Ok(word) = probe.read_bits(28) {
        let marker = word as u8 & 7;
        if marker == expected {
            *reader = probe;
            return Ok(Some(word >> 3));
        }
        reader.skip_bits(3)?;
        marker
    } else {
        reader.read_bits(3)? as u8
    };
    if marker == 0 {
        Ok(None)
    } else if marker == expected {
        Ok(Some(reader.read_bits(25)?))
    } else {
        Err(MovementError::MarkerMismatch {
            expected,
            actual: marker,
        })
    }
}

/// The angle word holds flag48 and two u16 angles. For variant 1, bit 33
/// holds the next flag as well. Preserve the original read order at EOF.
#[inline(always)]
fn angle_word<const RAW: bool>(
    reader: &mut BitReader<'_>,
    variant1: bool,
    wire: &mut MovementWire,
) -> Result<u64, MovementError> {
    if variant1 && reader.bits_remaining() >= 43 {
        // Presence bit + 34 bits. If the optional byte intervenes, only
        // 26 angle/flag bits fit in this read and the last eight follow.
        let word = reader.read_bits(35)?;
        if word & 1 == 0 {
            return Ok(word >> 1);
        }
        if RAW {
            wire.optional_byte = Some((word >> 1) as u8);
        }
        return Ok((word >> 9) | (reader.read_bits(8)? << 26));
    }
    if reader.read_bit()? {
        let byte = reader.read_u8()?;
        if RAW {
            wire.optional_byte = Some(byte);
        }
    }
    let mut word = reader.read_bits(33)?;
    if variant1 {
        word |= u64::from(reader.read_bit()?) << 33;
    }
    Ok(word)
}

/// Parse the move body up to its error sentinel. With `RAW` the extra
/// wire fields travel beside the move. Inlining avoids a separate copy
/// of the result into `emit` (measured -1.4% on `validate`).
#[inline(always)]
fn parse_single_move<const RAW: bool>(
    reader: &mut BitReader<'_>,
    shooter_guid: u32,
    header: u64,
) -> Result<(MovementMove, MovementWire), MovementError> {
    let mut wire = MovementWire::default();
    let move_type_flag = (header & 1) != 0; // bit 0
    let rotation_yaw_multiplier = ((header >> 1) & 0xFF) as u8; // bits [1..9]
    let movement_state = ((header >> 9) & 0xFF) as u8; // bits [9..17]
    let unused_byte = ((header >> 17) & 0xFF) as u8; // bits [17..25]
    if RAW {
        wire.rotation_yaw_multiplier = rotation_yaw_multiplier;
        wire.unused_byte = unused_byte;
    }

    // rotationInput, exported only through the raw decode.
    if RAW {
        wire.rotation_input = reader.read_bits(48)?;
    } else {
        reader.skip_bits(48)?;
    }
    let timestamp = reader.read_int_packed()?;

    let [pos_x, pos_y, pos_z] = reader.read_quantized_vector(100)?;

    let flag_and_angles = angle_word::<RAW>(reader, move_type_flag, &mut wire)?;
    if RAW {
        wire.flag48 = (flag_and_angles & 1) != 0;
        wire.variant1_flag = move_type_flag.then_some(flag_and_angles & (1 << 33) != 0);
    }
    let packed_angles = (flag_and_angles >> 1) as u32;
    let raw_pitch = (packed_angles & 0xFFFF) as u16;
    let raw_yaw = (packed_angles >> 16) as u16;

    let yaw = f64::from(raw_yaw) * ANGLE_SCALE;
    let pitch = f64::from(raw_pitch) * ANGLE_SCALE;

    let [vel_x, vel_y, vel_z] = if move_type_flag {
        reader.read_quantized_vector(10)?
    } else {
        // Variant 0: 33-bit packed angles, no velocity.
        let variant0_data = reader.read_bits(33)?;
        let has_external_ref = (variant0_data & 1) != 0;
        if has_external_ref {
            return Err(MovementError::Variant0ExternalCharRef);
        }
        [0.0; 3]
    };

    Ok((
        MovementMove {
            shooter_character_net_guid: shooter_guid,
            pos_x,
            pos_y,
            pos_z,
            yaw,
            pitch,
            vel_x,
            vel_y,
            vel_z,
            timestamp,
            movement_state,
            move_type: u8::from(move_type_flag),
        },
        wire,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vrf_bitio::BitError;
    use vrf_testkit::{BitWrite, BitWriter};

    #[test]
    fn only_a_matching_marker_consumes_a_header() {
        for marker in [0, 5, 7] {
            let (data, _) = BitWriter::new()
                .bits(marker, 3)
                .bits(0x1234567, 25)
                .finish();
            for cut in 0..=28 {
                let mut r = BitReader::with_bit_len(&data, cut).unwrap();
                let mut reference = r.clone();
                let want = (|| -> Result<_, MovementError> {
                    match reference.read_bits(3)? as u8 {
                        0 => Ok(None),
                        5 => Ok(Some(reference.read_bits(25)?)),
                        actual => Err(MovementError::MarkerMismatch {
                            expected: 5,
                            actual,
                        }),
                    }
                })();
                let got = move_header(&mut r, 5);
                assert_eq!(format!("{got:?}"), format!("{want:?}"));
                assert_eq!(r.position(), reference.position());
            }
        }
    }

    #[test]
    fn angle_read_matches_individual_reads_at_every_cut_and_offset() {
        for offset in 0..8 {
            for optional in [false, true] {
                let mut data = BitWriter::new();
                data.repeat(true, offset).bit(optional);
                if optional {
                    data.u8(0xAB);
                }
                let (bytes, _) = data.bits(0x3_1234_5679, 34).u8(0xff).finish();
                for cut in 0..=43 {
                    let mut stream = BitReader::new(&bytes);
                    stream.skip_bits(offset as u64).unwrap();
                    let mut r = stream.sub_reader(cut).unwrap();
                    let mut reference = r.clone();
                    let mut wire = MovementWire::default();
                    let expected = (|| -> Result<_, BitError> {
                        let byte = reference
                            .read_bit()?
                            .then(|| reference.read_u8())
                            .transpose()?;
                        let angles = reference.read_bits(33)?;
                        Ok((angles | (u64::from(reference.read_bit()?) << 33), byte))
                    })();
                    let actual = angle_word::<true>(&mut r, true, &mut wire)
                        .map(|word| (word, wire.optional_byte))
                        .map_err(|err| match err {
                            MovementError::Bit(e) => e,
                            other => panic!("{other}"),
                        });
                    assert_eq!(actual, expected);
                    assert_eq!(r.position(), reference.position());
                }
            }
        }
    }
}
