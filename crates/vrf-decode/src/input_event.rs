//! Opt-in decoder for the replay controller's `InputEventData` parameter.
//!
//! Decode the complete parameter after establishing its route and build.
//! See `docs/INPUT_EVENTS.md` for the measured identities and cross-checks.
//! A press can be ignored, a release can be part of a reset, and a single
//! ownership change can have two identical records. Keep the original row.
//! `PlayerID` is a separate parameter, never an actor NetGUID.

use vrf_bitio::{BitError, BitReader};

#[cfg(test)]
mod tests;

/// One captured input. The meanings describe associations with replicated
/// state, without asserting that an action completed or an effect took hold.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum InputEvent {
    /// Tag 0. The four-bit button code precedes an f32 movement clock in
    /// seconds. The wire sentinel -1.0 is preserved. This clock resets.
    TimedButton {
        pressed: bool,
        code: u8,
        movement_time_seconds: f32,
    },
    /// Tag 1. Zero-based inventory slot and multi-item selection.
    SlotButton {
        pressed: bool,
        slot: u8,
        item_index: u8,
    },
    /// Tag 3. Multiple presses can accompany a single jump.
    Jump { pressed: bool },
    /// Tag 4. An equippable reference, possibly null. The independent last
    /// byte has two observed values. Its gameplay meaning remains unknown.
    Equip { item_net_guid: u32, trailer: bool },
    /// Tag 8. Correlates with the item losing its owner.
    Relinquish { item_net_guid: u32 },
    /// Tag 10. Interaction-associated code followed by a state bit.
    Interaction { code: u8, pressed: bool },
}

/// Rejection of the entire window. Never infer a variant from its width.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] BitError),
    #[error("invalid input event length, padding or trailer")]
    Framing,
    #[error("unsupported input event tag, length or value")]
    Unsupported,
    #[error("non-canonical or unsupported item reference")]
    Reference,
    #[error("invalid movement time")]
    Time,
}

/// Decode exactly one `InputEventData` row, including the one-byte IntPacked
/// bit length, byte-alignment padding and final byte.
pub fn decode(raw: &[u8], bit_count: u32) -> Result<InputEvent, Error> {
    if !(3..=8).contains(&raw.len()) || bit_count != 8 * raw.len() as u32 {
        return Err(Error::Framing);
    }
    let mut bits = BitReader::with_bit_len(raw, bit_count.into())?;
    let n = bits.read_int_packed()?;
    if bits.position() != 8 || n.div_ceil(8) + 2 != raw.len() as u32 {
        return Err(Error::Framing);
    }
    let mut body = bits.sub_reader(n.into())?;
    let tag = body.read_bits(4)?;
    let pad = (8 - n % 8) % 8;
    let padding = bits.read_bits(pad)?;
    let trailer = bits.read_u8()?;
    let event = match (tag, n) {
        (0, 41) => {
            let pressed = body.read_bit()?;
            let code = body.read_bits(4)? as u8;
            if code == 15 {
                return Err(Error::Unsupported);
            }
            let movement_time_seconds = body.read_f32()?;
            if !movement_time_seconds.is_finite()
                || (movement_time_seconds < 0.0 && movement_time_seconds != -1.0)
            {
                return Err(Error::Time);
            }
            InputEvent::TimedButton {
                pressed,
                code,
                movement_time_seconds,
            }
        }
        (1, 15) => {
            let pressed = body.read_bit()?;
            let slot = body.read_bits(7)? as u8;
            let item_index = body.read_bits(3)? as u8;
            if slot > 15 || item_index > 4 || (item_index != 0 && !(12..=14).contains(&slot)) {
                return Err(Error::Unsupported);
            }
            InputEvent::SlotButton {
                pressed,
                slot,
                item_index,
            }
        }
        (3, 6) => {
            let pressed = body.read_bit()?;
            if body.read_bit()? {
                return Err(Error::Unsupported);
            }
            InputEvent::Jump { pressed }
        }
        (4, 12 | 20 | 28) | (8, 20 | 28) => {
            // The very next bit is the IntPacked continuation bit.
            let item_net_guid = body.read_int_packed()?;
            let bytes = (32 - item_net_guid.leading_zeros()).max(1).div_ceil(7);
            if bytes * 8 != n - 4 || item_net_guid & 1 != 0 || (n == 12 && item_net_guid != 0) {
                return Err(Error::Reference);
            }
            if tag == 4 {
                InputEvent::Equip {
                    item_net_guid,
                    trailer: trailer == 1,
                }
            } else {
                InputEvent::Relinquish { item_net_guid }
            }
        }
        (10, 13) => {
            let code = body.read_u8()?;
            let pressed = body.read_bit()?;
            if !matches!((code, pressed), (1 | 254, _) | (255, false)) {
                return Err(Error::Unsupported);
            }
            InputEvent::Interaction { code, pressed }
        }
        _ => return Err(Error::Unsupported),
    };
    if !body.at_end() || !bits.at_end() || padding != 0 || trailer > u8::from(tag == 4) {
        return Err(Error::Framing);
    }
    Ok(event)
}
