//! Complete MulticastHitImpact calls. The underlying windows use
//! [`crate::hit_result::Kind::Melee`].

pub use crate::hit_result::{Error, HitResult};
use crate::{hit_result::Kind, wire};
use vrf_bitio::BitReader;

#[cfg(test)]
mod tests;

/// One complete melee impact call. An impact alone establishes no damage.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct MeleeImpact {
    pub hit: HitResult,
    /// The measured wire sends true explicitly and otherwise omits the field.
    pub was_backstab: Option<bool>,
}

/// Decode just the `HitResult` parameter, including the exact storage length
/// and zero padding above the final bit.
pub fn decode(raw: &[u8], bits: u32) -> Result<HitResult, Error> {
    Kind::Melee.decode(raw, bits)
}

/// Check the whole RPC from its clear checksum flag through the zero handle.
/// The optional backstab bit must come from this exact call.
pub fn decode_rpc(mut r: BitReader<'_>) -> Result<MeleeImpact, Error> {
    if r.read_bit()? {
        return Err(Error::Framing);
    }
    let hit = Kind::Melee.argument(&mut r, 0)?;
    let was_backstab = if r.bits_remaining() == 8 {
        None
    } else {
        if wire::short_field_width(&mut r, 1) != Some(1) || !r.read_bit()? {
            return Err(Error::Framing);
        }
        Some(true)
    };
    if r.read_u8()? != 0 || !r.at_end() {
        return Err(Error::Framing);
    }
    Ok(MeleeImpact { hit, was_backstab })
}
