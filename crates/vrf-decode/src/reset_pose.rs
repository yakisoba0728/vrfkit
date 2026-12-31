#![forbid(unsafe_code)]

//! ResetForRespawn parameters. The transmitted quaternion omits w. For
//! the measured upright poses, yaw follows directly from its z component.

use crate::{BuildId, FVector, strict};
use vrf_base::{Cursor, Fault};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResetPose {
    pub character_net_guid: u32,
    pub rotation_xyz: [f64; 3],
    pub translation: [f64; 3],
    pub scale: [f64; 3],
    pub yaw_degrees: f64,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] Fault),
    #[error("unmeasured reset build")]
    Scope,
    #[error("invalid reset parameter window")]
    Window,
    #[error("invalid reset character reference or pose")]
    Value,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Layout(u32);

fn vector((raw, bits): (&[u8], u32)) -> Result<[f64; 3], Error> {
    if bits != 192 || raw.len() != 24 {
        return Err(Error::Window);
    }
    FVector::from_finite_doubles(raw, bits)
        .map(FVector::to_array)
        .ok_or(Error::Value)
}

impl Layout {
    pub fn for_branch(branch: &str) -> Option<Self> {
        let v = BuildId::for_branch(branch)?.version();
        Some(Self(if v <= "11.09" { 31 } else { 33 }))
    }
    pub const fn function_handle(self) -> u32 {
        self.0
    }
    pub fn decode(self, windows: [(&[u8], u32); 4]) -> Result<ResetPose, Error> {
        let [(raw, bits), angles, position, factors] = windows;
        if !matches!(bits, 8 | 16 | 24) || raw.len() * 8 != bits as usize {
            return Err(Error::Window);
        }
        let character_net_guid = strict::exact(Cursor::new(raw), Error::Window)?;
        if character_net_guid == 0 || character_net_guid & 1 != 0 {
            return Err(Error::Value);
        }
        let rotation_xyz = vector(angles)?;
        let translation = vector(position)?;
        let scale = vector(factors)?;
        let [x, y, z] = rotation_xyz;
        if x != 0. || y != 0. || z.abs() > 1. || scale != [1.; 3] {
            return Err(Error::Value);
        }
        let yaw = (2. * z.asin()).to_degrees().rem_euclid(360.);
        let yaw_degrees = if yaw == 0. || yaw >= 360. { 0. } else { yaw };
        Ok(ResetPose {
            character_net_guid,
            rotation_xyz,
            translation,
            scale,
            yaw_degrees,
        })
    }
}

pub fn decode(build: &str, windows: [(&[u8], u32); 4]) -> Result<ResetPose, Error> {
    Layout::for_branch(build)
        .ok_or(Error::Scope)?
        .decode(windows)
}
