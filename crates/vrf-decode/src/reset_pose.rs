//! Opt-in reader for `MulticastResetForRespawn` parameter windows.
//!
//! The four windows are supplied in the measured parameter order:
//! `ShooterCharacter`, `249` (rotation quaternion xyz), `Translation` and
//! `Scale3D`. The caller must validate the RPC function, its parameter
//! declarations and the reciprocal actors. A failed window rejects the whole
//! reset instead of substituting a plausible pose.

use crate::wire;
use vrf_bitio::{BitError, BitReader};

#[cfg(test)]
mod tests;

/// A decoded reset pose. The observed rotation is yaw-only.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResetPose {
    /// Even, nonzero character object reference.
    pub character_net_guid: u32,
    /// `249` as the xyz components of the rotation quaternion.
    pub rotation_xyz: [f64; 3],
    /// `Translation` in world units.
    pub translation: [f64; 3],
    /// `Scale3D`, measured to be exactly unit scale.
    pub scale: [f64; 3],
    /// Yaw in degrees, normalized to `[0, 360)`.
    pub yaw_degrees: f64,
}

/// Reject the entire reset on any unmeasured or malformed window.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] BitError),
    #[error("unmeasured reset build")]
    Scope,
    #[error("invalid reset parameter window")]
    Window,
    #[error("invalid reset character reference or pose")]
    Value,
}

fn character(window: (&[u8], u32)) -> Result<u32, Error> {
    let (raw, bits) = window;
    if !matches!(bits, 8 | 16 | 24) || raw.len() != (bits / 8) as usize {
        return Err(Error::Window);
    }
    let guid = wire::exact_packed(BitReader::new(raw), Error::Window)?;
    if guid == 0 || guid & 1 != 0 {
        return Err(Error::Value);
    }
    Ok(guid)
}

fn triple(window: (&[u8], u32)) -> Result<[f64; 3], Error> {
    let (raw, bits) = window;
    if bits != 192 || raw.len() != 24 {
        return Err(Error::Window);
    }
    let v = crate::FVector::read_doubles(&mut BitReader::new(raw))?;
    v.is_finite().then_some(v.to_array()).ok_or(Error::Value)
}

fn yaw_degrees(z: f64) -> f64 {
    let mut yaw = (2.0 * z.asin()).to_degrees().rem_euclid(360.0);
    if yaw == 0.0 || yaw >= 360.0 {
        yaw = 0.0;
    }
    yaw
}

/// Measured game-state function slot for one full branch name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout(u32);

impl Layout {
    #[must_use]
    pub fn for_branch(branch: &str) -> Option<Self> {
        Some(Self(match wire::measured_version(branch)? {
            "11.06" | "11.07" | "11.08" | "11.09" => 31,
            _ => 33,
        }))
    }

    #[must_use]
    pub const fn function_handle(self) -> u32 {
        self.0
    }

    /// Decode the four ordered windows. See [`decode`] for required checks.
    pub fn decode(self, windows: [(&[u8], u32); 4]) -> Result<ResetPose, Error> {
        let character_net_guid = character(windows[0])?;
        let rotation_xyz = triple(windows[1])?;
        let translation = triple(windows[2])?;
        let scale = triple(windows[3])?;
        if rotation_xyz[0] != 0.0
            || rotation_xyz[1] != 0.0
            || rotation_xyz[2].abs() > 1.0
            || scale.iter().any(|&component| component != 1.0)
        {
            return Err(Error::Value);
        }
        Ok(ResetPose {
            character_net_guid,
            rotation_xyz,
            translation,
            scale,
            yaw_degrees: yaw_degrees(rotation_xyz[2]),
        })
    }
}

/// Decode the four windows of one measured `MulticastResetForRespawn` call.
///
/// The windows must be the raw bits and declared bit counts of
/// `ShooterCharacter`, `249`, `Translation` and `Scale3D`, in that order.
/// Verify the function, parameter declarations and reciprocal actors first.
pub fn decode(build: &str, windows: [(&[u8], u32); 4]) -> Result<ResetPose, Error> {
    Layout::for_branch(build)
        .ok_or(Error::Scope)?
        .decode(windows)
}
