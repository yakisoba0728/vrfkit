#![forbid(unsafe_code)]

pub use crate::hit_result::{Error, HitResult};
use crate::{hit_result::Kind, strict};
use vrf_base::Cursor;

#[derive(Clone, Debug, PartialEq)]
pub struct MeleeImpact {
    pub hit: HitResult,
    pub was_backstab: Option<bool>,
}

pub fn decode(raw: &[u8], bits: u32) -> Result<HitResult, Error> {
    Kind::Melee.decode(raw, bits)
}

pub fn decode_rpc(mut r: Cursor<'_>) -> Result<MeleeImpact, Error> {
    if r.read_bit()? {
        return Err(Error::Framing);
    }
    let hit = Kind::Melee.argument(&mut r, 0)?;
    let was_backstab = match r.remaining() {
        8 => None,
        _ if strict::short(&mut r, 1) == Some(1) && r.read_bit()? => Some(true),
        _ => return Err(Error::Framing),
    };
    strict::small(&mut r, 0, Error::Framing)?;
    if !r.at_end() {
        return Err(Error::Framing);
    }
    Ok(MeleeImpact { hit, was_backstab })
}
