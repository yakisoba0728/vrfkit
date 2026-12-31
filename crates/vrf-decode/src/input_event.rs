#![forbid(unsafe_code)]

//! Packed controller commands. The outer RPC carries bytes and the
//! command carries its own bit length plus a separate trailer byte.

use crate::{BuildId, is_zero_padded, strict};
use vrf_base::{Cursor, Fault};
use vrf_data::InputLayout;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InputEvent {
    TimedButton {
        pressed: bool,
        code: u8,
        movement_time_seconds: f32,
    },
    SlotButton {
        pressed: bool,
        slot: u8,
        item_index: u8,
    },
    Jump {
        pressed: bool,
    },
    Equip {
        item_net_guid: u32,
        trailer: bool,
    },
    Relinquish {
        item_net_guid: u32,
    },
    Interaction {
        code: u8,
        pressed: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InputCapture {
    pub player_id: i32,
    pub event: InputEvent,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] Fault),
    #[error("invalid input event length, padding or trailer")]
    Framing,
    #[error("unsupported input event build, tag, length or value")]
    Unsupported,
    #[error("non-canonical or unsupported item reference")]
    Reference,
    #[error("invalid movement time")]
    Time,
}

type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Layout(InputLayout);

pub fn decode(raw: &[u8], bits: u32, branch: &str) -> Result<InputEvent> {
    Layout::for_branch(branch)
        .ok_or(Error::Unsupported)?
        .decode(raw, bits)
}

impl Layout {
    pub fn for_branch(branch: &str) -> Option<Self> {
        BuildId::for_branch(branch)?.input().map(Self)
    }

    pub fn decode_rpc(self, mut r: Cursor<'_>) -> Result<InputCapture> {
        if r.read_bit()? || strict::short(&mut r, 0) != Some(32) {
            return Err(Error::Framing);
        }
        let player_id = r.read_i32()?;
        let size = strict::short(&mut r, 1)
            .filter(|n| n % 8 == 0 && (24..=64).contains(n))
            .ok_or(Error::Framing)?;
        let mut buffer = [0; 8];
        let bytes = &mut buffer[..(size / 8) as usize];
        r.copy_bits_to(bytes, size.into())?;
        strict::small(&mut r, 0, Error::Framing)?;
        if !r.at_end() {
            return Err(Error::Framing);
        }
        Ok(InputCapture {
            player_id,
            event: self.decode(bytes, size)?,
        })
    }

    pub fn decode(self, raw: &[u8], bits: u32) -> Result<InputEvent> {
        if !(3..=8).contains(&raw.len()) || bits != raw.len() as u32 * 8 {
            return Err(Error::Framing);
        }
        let [head, body @ .., tail] = raw else {
            return Err(Error::Framing);
        };
        if head & 1 != 0 {
            Cursor::new(raw).packed()?;
            return Err(Error::Framing);
        }
        let n = u32::from(head >> 1);
        if n.div_ceil(8) as usize != body.len() {
            return Err(Error::Framing);
        }
        let mut r = Cursor::with_bit_len(body, n.into())?;
        let tag = r.read_bits(4)?;
        let event = match (tag, n) {
            (0, 41) => timed(&mut r)?,
            (1, 15) => self.button(&mut r)?,
            (3, 6) => {
                let pressed = r.read_bit()?;
                if r.read_bit()? {
                    return Err(Error::Unsupported);
                }
                InputEvent::Jump { pressed }
            }
            (4, 12 | 20 | 28) => InputEvent::Equip {
                item_net_guid: reference(&mut r, n)?,
                trailer: *tail == 1,
            },
            (8, 20 | 28) if self.0.relinquish => InputEvent::Relinquish {
                item_net_guid: reference(&mut r, n)?,
            },
            (10, 13) => {
                let code = r.read_u8()?;
                let pressed = r.read_bit()?;
                if !(matches!(code, 1 | 254) || (code == 255 && !pressed)) {
                    return Err(Error::Unsupported);
                }
                InputEvent::Interaction { code, pressed }
            }
            _ => return Err(Error::Unsupported),
        };
        if !r.at_end() || !is_zero_padded(body, n) || *tail > u8::from(tag == 4) {
            return Err(Error::Framing);
        }
        Ok(event)
    }

    fn button(self, r: &mut Cursor<'_>) -> Result<InputEvent> {
        let pressed = r.read_bit()?;
        let slot = r.read_bits(4)? as u8;
        let reserved = r.read_bits(3)?;
        let code = r.read_bits(3)? as u8;
        if reserved != 0 {
            return Err(Error::Unsupported);
        }
        let item_index = match (self.0.index_bits, slot, code) {
            (_, _, 0) => 0,
            (3, 12 | 13, 1 | 2) | (3, 13, 3) => code,
            (2, 13 | 14, 2 | 4) => code / 2,
            (2, 14, 6) if self.0.fourth_in_slot_14 => 3,
            _ => return Err(Error::Unsupported),
        };
        Ok(InputEvent::SlotButton {
            pressed,
            slot,
            item_index,
        })
    }
}

fn reference(r: &mut Cursor<'_>, n: u32) -> Result<u32> {
    let value = strict::packed(r, Error::Reference)?;
    (r.at_end() && value & 1 == 0 && (n != 12 || value == 0))
        .then_some(value)
        .ok_or(Error::Reference)
}

fn timed(r: &mut Cursor<'_>) -> Result<InputEvent> {
    let pressed = r.read_bit()?;
    let code = r.read_bits(4)? as u8;
    if code == 15 {
        return Err(Error::Unsupported);
    }
    let movement_time_seconds = r.read_f32()?;
    if !movement_time_seconds.is_finite()
        || (movement_time_seconds < 0. && movement_time_seconds != -1.)
    {
        return Err(Error::Time);
    }
    Ok(InputEvent::TimedButton {
        pressed,
        code,
        movement_time_seconds,
    })
}
