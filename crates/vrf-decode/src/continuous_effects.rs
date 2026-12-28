//! Continuous-effect commands, blind deltas and independent active arrays.
//!
//! The caller verifies the manager, live declarations, tags and references.
//! The stop need not have a matching play. Preserve repeated stops, omitted
//! fields and the source's two distinct FName forms.

use crate::wire;
use vrf_bitio::{BitError, BitReader};

mod active;
mod blinds;
mod location;
pub use active::{ActiveEffect, EffectSocket, SnapshotScope, Tagged};
pub use blinds::{ActiveBlinds, BlindWrite};
pub use location::{EffectId, LocationPlay, LocationStop};

#[cfg(test)]
mod tests;

const SERVER: &str = "DedicatedServerWorldSourceID";

/// The two observed FName representations of SourceID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EffectSource {
    /// Hardcoded FName index zero.
    IndexedZero,
    /// Unnumbered inline name `DedicatedServerWorldSourceID`.
    DedicatedServerWorld,
}

impl EffectSource {
    fn read(self, r: &mut BitReader<'_>) -> Result<(), Error> {
        let valid = match self {
            EffectSource::IndexedZero => r.read_bits(9)? == 1,
            EffectSource::DedicatedServerWorld => {
                let mut name = [0; SERVER.len()];
                if r.read_bit()? || r.read_i32()? != SERVER.len() as i32 + 1 {
                    return Err(Error::Value);
                }
                r.copy_bits_to(&mut name, SERVER.len() as u64 * 8)?;
                name == SERVER.as_bytes() && r.read_u8()? == 0 && r.read_i32()? == 0
            }
        };
        valid.then_some(()).ok_or(Error::Value)
    }

    /// Entire FName window, including the representation bit and number.
    #[must_use]
    pub const fn bit_count(self) -> u32 {
        match self {
            Self::IndexedZero => 9,
            Self::DedicatedServerWorld => 297,
        }
    }

    /// Spelling used in typed field rows.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IndexedZero => "0",
            Self::DedicatedServerWorld => SERVER,
        }
    }
}

/// The four ID members and two optional arguments of one stop command.
/// Use the manager NetGUID and all four ID members when comparing commands.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct EffectStop {
    pub effect_id: i64,
    pub source_id: EffectSource,
    pub local: bool,
    pub transient: bool,
    /// The only transmitted two-bit code observed is 1. No label is known.
    pub stop_effect_type: Option<u8>,
    /// Raw f32 clock, including the observed -1.0. Omission stays absent.
    pub stop_movement_time: Option<f32>,
}

/// Reject the entire RPC or array when a member or its framing is unsupported.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] BitError),
    #[error("invalid continuous-effect framing")]
    Framing,
    #[error("unmeasured continuous-effect value")]
    Value,
    /// The complete location call was framed, but a tagged number, pose
    /// or argument combination is outside the measured profile.
    #[error("location effect outside the measured profile")]
    LocationProfile,
}

/// Measured order and FName representation on one exact replay branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    source_first: bool,
    source: EffectSource,
    has_type: bool,
    sparse_first: bool,
    fourth_blind: bool,
    location: location::Support,
}

impl Layout {
    /// `None` outside the measured branches.
    #[must_use]
    pub fn for_branch(branch: &str) -> Option<Self> {
        let version = wire::measured_version(branch)?;
        let (source_first, source) = match version {
            "11.06" | "11.07" | "11.08" | "11.09" | "11.10" | "11.11" | "12.00" | "12.01"
            | "12.02" | "12.03" | "12.04" => (true, EffectSource::IndexedZero),
            "12.05" | "12.06" | "12.07" | "12.08" | "12.09" | "12.10" | "12.11" | "13.00" => {
                (false, EffectSource::IndexedZero)
            }
            _ => (false, EffectSource::DedicatedServerWorld),
        };
        Some(Self {
            source_first,
            source,
            has_type: !matches!(version, "12.10" | "13.00"),
            sparse_first: version == "13.04",
            fourth_blind: version == "13.11",
            location: location::Support::new(version),
        })
    }

    /// Whether SourceID precedes EffectID in both stops and snapshots.
    #[must_use]
    pub fn source_first(self) -> bool {
        self.source_first
    }

    /// Name representation shared by stop commands, active effects and blinds.
    #[must_use]
    pub fn source_id(self) -> EffectSource {
        self.source
    }

    fn source(self, r: &mut BitReader<'_>, index: u32) -> Result<(), Error> {
        fixed(r, index, self.source.bit_count())?;
        self.source.read(r)
    }

    fn command_id(self, r: &mut BitReader<'_>, first: u32) -> Result<EffectId, Error> {
        if self.source_first {
            self.source(r, first)?;
        }
        fixed(r, first + u32::from(self.source_first), 64)?;
        let effect_id = r.read_u64()? as i64;
        if !self.source_first {
            self.source(r, first + 1)?;
        }
        fixed(r, first + 2, 1)?;
        let local = r.read_bit()?;
        fixed(r, first + 3, 1)?;
        let transient = r.read_bit()?;
        if effect_id <= 0 || local {
            return Err(Error::Value);
        }
        Ok(EffectId {
            effect_id,
            source_id: self.source,
            local,
            transient,
        })
    }

    /// Decode exactly one RPC, from the clear checksum flag through the
    /// zero handle. The reader must be bounded to this call's declared bits.
    pub fn decode_stop(self, mut r: BitReader<'_>) -> Result<EffectStop, Error> {
        if r.read_bit()? {
            return Err(Error::Framing);
        }
        let EffectId {
            effect_id,
            source_id,
            local,
            transient,
        } = self.command_id(&mut r, 0)?;

        // Slot 4 has no measured write. A type always preceded a clock.
        let stop_effect_type = if let Some(width) = wire::short_field_width(&mut r, 5) {
            if width != 2 || !self.has_type || r.read_bits(2)? != 1 {
                return Err(Error::Value);
            }
            Some(1)
        } else {
            None
        };
        let stop_movement_time = if stop_effect_type.is_none() && r.bits_remaining() == 8 {
            None
        } else {
            fixed(&mut r, 6, 32)?;
            let clock = r.read_f32()?;
            if !clock.is_finite() || (clock < 0.0 && clock != -1.0) {
                return Err(Error::Value);
            }
            Some(clock)
        };
        if r.read_u8()? != 0 || !r.at_end() {
            return Err(Error::Framing);
        }
        Ok(EffectStop {
            effect_id,
            source_id,
            local,
            transient,
            stop_effect_type,
            stop_movement_time,
        })
    }
}

fn fixed(r: &mut BitReader<'_>, handle: u32, width: u32) -> Result<(), Error> {
    let actual = wire::field_width(r, handle, Error::Framing, |_| Error::Framing)?;
    (actual == width).then_some(()).ok_or(Error::Framing)
}
