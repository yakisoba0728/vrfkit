#![forbid(unsafe_code)]

use super::{Batch, MovementContext, MovementMove, MovementMoveRaw, MovementWire};
use vrf_base::{Cursor, Fault};

// Each component has already been removed from the property stream. Failure
// stops only this component and has a single diagnostic counter at its owner.
pub(super) struct Incomplete;

impl From<Fault> for Incomplete {
    fn from(_: Fault) -> Self {
        Incomplete
    }
}

impl<F: FnMut(MovementMoveRaw, MovementContext)> Batch<F> {
    #[inline]
    pub(super) fn component<const WIRE: bool>(
        &mut self,
        mut envelope: Cursor<'_>,
        guid: u32,
        mut at: MovementContext,
    ) -> Result<(), Incomplete> {
        let bytes = u64::try_from(envelope.read_i32()?).map_err(|_| Incomplete)?;
        if envelope.remaining() != bytes * 8 + 8 {
            return Err(Incomplete);
        }
        let body = envelope.take(bytes * 8)?;
        let unused = u64::from(envelope.read_u8()?);
        if unused >= 8 || unused > body.bit_len() {
            return Err(Incomplete);
        }
        self.counts.component_envelopes += 1;
        self.counts.component_payload_bytes += bytes;
        self.counts.component_unused_bits += unused;
        if bytes == 0 {
            self.counts.component_empty += 1;
            return Ok(());
        }

        // High bits beyond the logical boundary can be arbitrary.
        let mut payload = body.slice(0, body.bit_len() - unused)?.cursor();
        if payload.read_u8()? != 0x52 {
            return Err(Incomplete);
        }
        let mut expected = 1;
        loop {
            // A legal section always includes its 24-bit footer. A terminal
            // marker may be followed by just those 24 bits.
            let mut look = payload.clone();
            let header = match look.read_bits(28) {
                Ok(word) if word & 7 == expected => {
                    payload = look;
                    word >> 3
                }
                _ if payload.read_bits(3)? == 0 => break,
                _ => return Err(Incomplete),
            };
            let sample = read_move::<WIRE>(&mut payload, header, guid)?;
            // Commit before the next marker or footer is inspected. Their
            // absence cannot retract a complete move with a clear sentinel.
            if payload.read_bit()? {
                return Err(Incomplete);
            }
            (self.emit)(sample, at);
            self.counts.total_moves += 1;
            at.move_index += 1;
            expected = if expected == 7 { 1 } else { expected + 1 };
        }
        self.footer(payload)
    }

    #[inline]
    fn footer(&mut self, mut input: Cursor<'_>) -> Result<(), Incomplete> {
        // This boundary is absolute within the logical component window and
        // must be checked in full precision before incrementing header counts.
        let end = u64::from(input.read_u16()?);
        if end < input.bit_pos() + 8 || end > input.len_bits() || input.read_u8()? != 0xa3 {
            return Err(Incomplete);
        }
        self.counts.component_input_headers += 1;
        if end != input.bit_pos() {
            return Err(Incomplete);
        }
        if !input.at_end() {
            if input.read_u8()? != 0xa4 {
                return Err(Incomplete);
            }
            self.counts.component_discrepancy_headers += 1;
        }
        input.at_end().then_some(()).ok_or(Incomplete)
    }
}

#[inline]
fn read_move<const WIRE: bool>(
    input: &mut Cursor<'_>,
    header: u64,
    guid: u32,
) -> Result<MovementMoveRaw, Incomplete> {
    let moving = header & 1 == 1;
    let rotation_input = if WIRE {
        input.read_bits(48)?
    } else {
        input.skip_bits(48)?;
        0
    };
    let timestamp = input.packed()?;
    let [pos_x, pos_y, pos_z] = input.read_quantized_vector_for_f32(100)?;

    // Presence, optional byte, flag48, pitch, yaw, and one variant flag.
    // Both variants have a following bit, whose meaning depends on bit 0
    // of the move header. Keep the optional byte even if its value is zero.
    let word = input.read_bits(35)?;
    let (optional_byte, angles) = if word & 1 == 0 {
        (None, word >> 1)
    } else {
        (
            Some((word >> 1) as u8),
            (word >> 9) | (input.read_bits(8)? << 26),
        )
    };
    let variant_flag = angles & (1 << 33) != 0;
    let [vel_x, vel_y, vel_z] = if moving {
        input.read_quantized_vector_for_f32(10)?
    } else {
        if variant_flag {
            return Err(Incomplete);
        } // external character
        input.skip_bits(32)?;
        [0.; 3]
    };

    const DEGREES: f64 = 360. / 65536.;
    Ok(MovementMoveRaw {
        movement: MovementMove {
            shooter_character_net_guid: guid,
            pos_x,
            pos_y,
            pos_z,
            yaw: f64::from((angles >> 17) as u16) * DEGREES,
            pitch: f64::from((angles >> 1) as u16) * DEGREES,
            vel_x,
            vel_y,
            vel_z,
            timestamp,
            movement_state: (header >> 9) as u8,
            move_type: u8::from(moving),
        },
        wire: MovementWire {
            rotation_input,
            rotation_yaw_multiplier: (header >> 1) as u8,
            unused_byte: (header >> 17) as u8,
            optional_byte,
            flag48: angles & 1 != 0,
            variant1_flag: moving.then_some(variant_flag),
        },
    })
}
