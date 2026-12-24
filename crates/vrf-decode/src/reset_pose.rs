//! Opt-in reader for `MulticastResetForRespawn` parameter windows.
//!
//! The four windows are supplied in the measured parameter order:
//! `ShooterCharacter`, `249` (rotation quaternion xyz), `Translation` and
//! `Scale3D`. The caller must validate the RPC function, its parameter
//! declarations and the reciprocal actors. A failed window rejects the whole
//! reset instead of substituting a plausible pose.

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

fn measured_build(build: &str) -> bool {
    matches!(
        build,
        "++Ares-Core+release-11.06"
            | "++Ares-Core+release-11.07"
            | "++Ares-Core+release-11.08"
            | "++Ares-Core+release-11.09"
            | "++Ares-Core+release-11.10"
            | "++Ares-Core+release-11.11"
            | "++Ares-Core+release-12.00"
            | "++Ares-Core+release-12.01"
            | "++Ares-Core+release-12.02"
            | "++Ares-Core+release-12.03"
            | "++Ares-Core+release-12.04"
            | "++Ares-Core+release-12.05"
            | "++Ares-Core+release-12.06"
            | "++Ares-Core+release-12.07"
            | "++Ares-Core+release-12.08"
            | "++Ares-Core+release-12.09"
            | "++Ares-Core+release-12.10"
            | "++Ares-Core+release-12.11"
            | "++Ares-Core+release-13.00"
            | "++Ares-Core+release-13.01"
            | "++Ares-Core+release-13.02"
            | "++Ares-Core+release-13.04"
            | "++Ares-Core+release-13.05"
            | "++Ares-Core+release-13.06"
            | "++Ares-Core+release-13.08"
            | "++Ares-Core+release-13.09"
            | "++Ares-Core+release-13.10"
            | "++Ares-Core+release-13.11"
            | "++Ares-Core+release-china-13.11"
    )
}

fn character(window: (&[u8], u32)) -> Result<u32, Error> {
    let (raw, bits) = window;
    if !matches!(bits, 8 | 16 | 24) || raw.len() != (bits / 8) as usize {
        return Err(Error::Window);
    }
    let mut r = BitReader::with_bit_len(raw, u64::from(bits))?;
    let guid = r.read_int_packed()?;
    let digits = (32 - guid.leading_zeros()).div_ceil(7).max(1);
    if !r.at_end() || bits != digits * 8 {
        return Err(Error::Window);
    }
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
    let mut xyz = [0.0; 3];
    for (index, value) in xyz.iter_mut().enumerate() {
        let start = index * 8;
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&raw[start..start + 8]);
        let parsed = f64::from_le_bytes(bytes);
        if !parsed.is_finite() {
            return Err(Error::Value);
        }
        *value = parsed;
    }
    Ok(xyz)
}

fn yaw_degrees(z: f64) -> f64 {
    let mut yaw = (2.0 * z.asin()).to_degrees().rem_euclid(360.0);
    if yaw == 0.0 || yaw >= 360.0 {
        yaw = 0.0;
    }
    yaw
}

/// Decode the four windows of one measured `MulticastResetForRespawn` call.
///
/// The windows must be the raw bits and declared bit counts of
/// `ShooterCharacter`, `249`, `Translation` and `Scale3D`, in that order.
/// Verify the function, parameter declarations and reciprocal actors first.
pub fn decode(build: &str, windows: [(&[u8], u32); 4]) -> Result<ResetPose, Error> {
    if !measured_build(build) {
        return Err(Error::Scope);
    }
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
