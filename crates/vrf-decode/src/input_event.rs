//! Opt-in decoder for the replay controller's `InputEventData` parameter.
//!
//! Decode the complete parameter after establishing its route and build.
//! See `docs/INPUT_EVENTS.md` for the measured identities and cross-checks.
//! A press can be ignored, a release can be part of a reset, and a single
//! ownership change can have two identical records. Keep the original row.
//! `PlayerID` is a separate parameter, never an actor NetGUID.

use crate::wire::{is_zero_padded, short_field_width};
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
    /// Tag 1. Zero-based slot and multi-item selection. The build
    /// determines which high bits contain the item index.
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
    #[error("unsupported input event build, tag, length or value")]
    Unsupported,
    #[error("non-canonical or unsupported item reference")]
    Reference,
    #[error("invalid movement time")]
    Time,
}

fn slot_selection(word: u32, layout: Layout) -> Result<(u8, u8), Error> {
    // Only the low four bits were nonzero below the index. A ten-bit
    // selection of 269 means (13, 2) on 13.05 and (13, 1) on 13.11.
    if word & 0x70 != 0 {
        return Err(Error::Unsupported);
    }
    let slot = (word & 15) as u8;
    let high = (word >> 7) as u8;
    let index = match (layout.index_bits, slot, high) {
        (_, _, 0) => 0,
        (3, 12 | 13, 1 | 2) | (3, 13, 3) => high,
        (2, 13 | 14, 2 | 4) => high / 2,
        (2, 14, 6) if layout.fourth_in_slot_14 => 3,
        _ => return Err(Error::Unsupported),
    };
    Ok((slot, index))
}

/// Split one row into its body bytes, the body's bit length and the trailer.
/// Every envelope rule is checked here, before any tag is read.
fn envelope(raw: &[u8], bit_count: u32) -> Result<(&[u8], u32, u8), Error> {
    if !(3..=8).contains(&raw.len()) || bit_count != 8 * raw.len() as u32 {
        return Err(Error::Framing);
    }
    // The envelope is always one packed byte, a padded body and a trailer.
    // A longer prefix is invalid, but a malformed one still reports BitError.
    if raw[0] & 1 != 0 {
        BitReader::new(raw).read_int_packed()?;
        return Err(Error::Framing);
    }
    let n = u32::from(raw[0] >> 1);
    let trailer = raw[raw.len() - 1];
    let payload = &raw[1..raw.len() - 1];
    if n.div_ceil(8) as usize != payload.len() {
        return Err(Error::Framing);
    }
    Ok((payload, n, trailer))
}

/// The tag 0 body: button, code and movement clock.
fn timed_button(body: &mut BitReader<'_>) -> Result<InputEvent, Error> {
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
    Ok(InputEvent::TimedButton {
        pressed,
        code,
        movement_time_seconds,
    })
}

/// An equippable NetGUID that ends the `n`-bit body exactly.
fn item_reference(body: &mut BitReader<'_>, n: u32) -> Result<u32, Error> {
    // The very next bit is the IntPacked continuation bit.
    let item_net_guid = body.read_minimal_int_packed()?.ok_or(Error::Reference)?;
    if !body.at_end() || item_net_guid & 1 != 0 || (n == 12 && item_net_guid != 0) {
        return Err(Error::Reference);
    }
    Ok(item_net_guid)
}

/// Decode exactly one `InputEventData` row, including the one-byte IntPacked
/// bit length, byte-alignment padding and final byte. Supply the full
/// `replay_build` string (for example `++Ares-Core+release-13.11`).
/// Unknown builds and unmeasured nonzero item selections fail closed.
pub fn decode(raw: &[u8], bit_count: u32, branch: &str) -> Result<InputEvent, Error> {
    Layout::for_branch(branch)
        .ok_or(Error::Unsupported)?
        .decode(raw, bit_count)
}

/// A controller call with its two verified parameters. The ID is signed
/// and scoped to the replay. Resolving it to a body is a separate operation.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct InputCapture {
    pub player_id: i32,
    pub event: InputEvent,
}

/// The input layout measured for a single replay branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    index_bits: u8,
    fourth_in_slot_14: bool,
    relinquish: bool,
}

impl Layout {
    /// `None` on branches without controller capture evidence.
    #[must_use]
    pub fn for_branch(branch: &str) -> Option<Self> {
        let version = branch.strip_prefix("++Ares-Core+release-")?;
        let index_bits = match version {
            "12.08" | "12.09" | "13.01" | "13.02" | "13.04" | "13.05" | "13.06" => 3,
            "13.10" | "13.11" => 2,
            "12.10" | "12.11" | "13.00" | "13.08" | "13.09" | "china-13.11" => 0,
            _ => return None,
        };
        Some(Self {
            index_bits,
            fourth_in_slot_14: version == "13.11",
            relinquish: !matches!(version, "12.10" | "12.11" | "13.00"),
        })
    }

    /// Decode the complete payload of one controller capture. The caller
    /// must check its declaration and supply exactly the RPC bit window.
    /// Require the clear prefix, both one-group parameter headers in order,
    /// a 32-bit PlayerID and the final zero handle with no suffix.
    pub fn decode_rpc(self, mut r: BitReader<'_>) -> Result<InputCapture, Error> {
        if r.read_bit()? || short_field_width(&mut r, 0) != Some(32) {
            return Err(Error::Framing);
        }
        let player_id = r.read_i32()?;
        let bits = short_field_width(&mut r, 1).ok_or(Error::Framing)?;
        if bits % 8 != 0 || !(24..=64).contains(&bits) {
            return Err(Error::Framing);
        }
        let mut bytes = [0; 8];
        let raw = &mut bytes[..(bits / 8) as usize];
        r.copy_bits_to(raw, u64::from(bits))?;
        if r.read_u8()? != 0 || !r.at_end() {
            return Err(Error::Framing);
        }
        Ok(InputCapture {
            player_id,
            event: self.decode(raw, bits)?,
        })
    }

    /// Decode the `InputEventData` parameter alone, as in [`decode`].
    pub fn decode(self, raw: &[u8], bit_count: u32) -> Result<InputEvent, Error> {
        let (payload, n, trailer) = envelope(raw, bit_count)?;
        let mut body = BitReader::with_bit_len(payload, n.into())?;
        let tag = body.read_bits(4)?;
        let event = match (tag, n) {
            (0, 41) => timed_button(&mut body)?,
            (1, 15) => {
                let pressed = body.read_bit()?;
                let (slot, item_index) = slot_selection(body.read_bits(10)? as u32, self)?;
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
            (4, 12 | 20 | 28) => InputEvent::Equip {
                item_net_guid: item_reference(&mut body, n)?,
                trailer: trailer == 1,
            },
            (8, 20 | 28) => {
                if !self.relinquish {
                    return Err(Error::Unsupported);
                }
                InputEvent::Relinquish {
                    item_net_guid: item_reference(&mut body, n)?,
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
        if !body.at_end() || !is_zero_padded(payload, n) || trailer > u8::from(tag == 4) {
            return Err(Error::Framing);
        }
        Ok(event)
    }
}
