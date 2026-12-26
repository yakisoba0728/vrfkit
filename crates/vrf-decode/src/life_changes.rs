//! Complete section arrays in damage, healing, decay and life updates.
//!
//! Select the parent from the live declaration and verified function
//! before decoding. A missing array has no window. Neither the parent
//! amount nor its sign can be derived from a sum of section deltas.

use crate::wire;
use vrf_bitio::{BitError, BitReader};

#[cfg(test)]
mod tests;

/// Physical member positions in one validated parameter group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Layout {
    /// MulticastSectionLifeChange.LifeChangeEvents at handle 0.
    Section,
    /// LifeChangeBySection on heal or overheal decay at handle 1.
    BySection,
    /// LifeChangeEvents on a damage notification at handle 9.
    Damage,
    /// DamageIconOverride shifts LifeChangeEvents to handle 10.
    DamageWithIcon,
}

/// One transmitted section update, in array order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Change {
    /// ChangedComponent. Zero is an explicit null.
    pub component_net_guid: u32,
    pub life_result: f32,
    /// Keep the signed value sent by the server.
    pub delta_life: f32,
    pub alive_after_change: bool,
}

/// A failure rejects the whole array, including any intact prefix.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] BitError),
    #[error("invalid life-change window or unconsumed bits")]
    Window,
    #[error("unexpected life-change count, index, handle, width or terminator")]
    Layout,
    #[error("invalid life-change reference or non-finite value")]
    Value,
}

impl Layout {
    /// Zero-based handle of the parent parameter.
    #[must_use]
    pub const fn parent(self) -> u8 {
        match self {
            Self::Section => 0,
            Self::BySection => 1,
            Self::Damage => 9,
            Self::DamageWithIcon => 10,
        }
    }

    /// Decode exactly one present parameter. The caller checks the
    /// function, branch, member declarations and source component.
    pub fn decode(self, raw: &[u8], bits: u32) -> Result<Vec<Change>, Error> {
        wire::small_array(raw, bits, 1..=4, Error::Layout, Error::Window, |r, _, _| {
            read_change(r, self.parent(), reference, Error::Layout, Error::Value)
        })
    }
}

fn reference(r: &mut BitReader<'_>) -> Result<u32, Error> {
    let width = match r.read_u8()? {
        b @ (16 | 32 | 48 | 64 | 80) => u64::from(b >> 1),
        _ => return Err(Error::Layout),
    };
    wire::exact_packed(r.sub_reader(width)?, Error::Value)
}

// The temporary-death broadcasts use different positions and stricter
// reference and value constraints, with the same four member encodings.
pub(crate) fn read_change<E: Clone + From<BitError>>(
    r: &mut BitReader<'_>,
    parent: u8,
    reference: impl FnOnce(&mut BitReader<'_>) -> Result<u32, E>,
    layout: E,
    value: E,
) -> Result<Change, E> {
    wire::expect_small(r, parent + 2, layout.clone())?;
    let component_net_guid = reference(r)?;
    let mut number = |slot| {
        wire::expect_small(r, slot, layout.clone())?;
        wire::expect_small(r, 32, layout.clone())?;
        let v = r.read_f32()?;
        v.is_finite().then_some(v).ok_or_else(|| value.clone())
    };
    let life_result = number(parent + 3)?;
    let delta_life = number(parent + 4)?;
    wire::expect_small(r, parent + 5, layout.clone())?;
    wire::expect_small(r, 1, layout.clone())?;
    let alive_after_change = r.read_bit()?;
    wire::expect_small(r, 0, layout)?;
    Ok(Change {
        component_net_guid,
        life_result,
        delta_life,
        alive_after_change,
    })
}
