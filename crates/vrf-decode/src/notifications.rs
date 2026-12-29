#![forbid(unsafe_code)]

//! Single optional notification arguments. A missing argument is distinct
//! from transmitting a zero code.

use crate::strict;
use vrf_base::{Cursor, Fault};
use vrf_data::enums;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Notification {
    UpdateHalosEvent,
    MulticastBeep,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] Fault),
    #[error("invalid notification framing or argument width")]
    Framing,
    #[error("unmeasured notification code")]
    Value,
}

impl Notification {
    pub const fn width(self) -> u8 {
        match self {
            Self::UpdateHalosEvent => 7,
            Self::MulticastBeep => 3,
        }
    }
    pub fn decode_rpc(self, mut r: Cursor<'_>) -> Result<Option<u8>, Error> {
        if r.read_bit()? {
            return Err(Error::Framing);
        }
        let value = match r.read_u8()? {
            0 => None,
            2 => {
                let width = u32::from(self.width());
                strict::small(&mut r, width, Error::Framing)?;
                let code = r.read_bits(width)? as u8;
                strict::small(&mut r, 0, Error::Framing)?;
                let crc = match self {
                    Self::UpdateHalosEvent => 2753932650,
                    Self::MulticastBeep => 1266963872,
                };
                if !enums::signature(crc).is_some_and(|s| s.observed(code)) {
                    return Err(Error::Value);
                }
                Some(code)
            }
            _ => return Err(Error::Framing),
        };
        r.at_end().then_some(value).ok_or(Error::Framing)
    }
}
