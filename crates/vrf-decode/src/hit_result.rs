#![forbid(unsafe_code)]

//! Measured hit traces. Both unexpanded coordinates and optional impact
//! overrides are retained. The trace fraction is reversed for exit hits.

use crate::strict;
use vrf_base::{Cursor, Fault};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Melee,
    TripWireMarker,
    Entrance,
    Exit,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HitResult {
    pub flags: u8,
    pub trace_fraction: f32,
    pub location: [i32; 3],
    pub normal: [i16; 3],
    pub impact_point: Option<[i32; 3]>,
    pub impact_normal: Option<[i16; 3]>,
    pub trace_start: [i32; 3],
    pub trace_end: [i32; 3],
    pub penetration_depth: Option<f32>,
    pub item: Option<i32>,
    pub physical_material_net_guid: u32,
    pub actor_net_guid: u32,
    pub component_net_guid: u32,
    pub bone_name: Option<String>,
    pub face_index: Option<i32>,
    pub element_index: u8,
}

impl HitResult {
    pub fn impact_point(&self) -> [i32; 3] {
        self.impact_point.unwrap_or(self.location)
    }
    pub fn impact_normal(&self) -> [i16; 3] {
        self.impact_normal.unwrap_or(self.normal)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] Fault),
    #[error("invalid hit result framing")]
    Framing,
    #[error("unsupported hit result value")]
    Value,
}
type Result<T> = std::result::Result<T, Error>;

impl Kind {
    pub fn decode(self, raw: &[u8], bits: u32) -> Result<HitResult> {
        self.read(strict::window(raw, bits, Error::Framing)?)
    }

    pub(crate) fn argument(self, r: &mut Cursor<'_>, slot: u32) -> Result<HitResult> {
        self.read(strict::field(r, slot, Error::Framing)?)
    }

    fn supports(self, flags: u8) -> bool {
        match self {
            Self::Melee => matches!(flags, 0x2b | 0x3b | 0x61 | 0x69 | 0x6f | 0x71 | 0x79 | 0x7f),
            Self::TripWireMarker => matches!(flags, 0x49 | 0x59 | 0x5d | 0x61 | 0x69 | 0x71 | 0x79),
            Self::Entrance => matches!(flags, 0x69 | 0x79),
            Self::Exit => matches!(flags, 0x68 | 0x78),
        }
    }

    fn references(self, flags: u8, r: &mut Cursor<'_>) -> Result<(u32, u32, u32)> {
        let material = strict::packed(r, Error::Framing)?;
        let actor = strict::packed(r, Error::Framing)?;
        if strict::packed(r, Error::Framing)? != 0 || r.read_i32()? != -1 {
            return Err(Error::Value);
        }
        let component = strict::packed(r, Error::Framing)?;
        let has_material = self == Self::Melee || (self == Self::TripWireMarker && flags & 32 == 0);
        let material_ok = if has_material {
            material & 1 == 1
        } else {
            material == 0
        };
        let component_ok = if component == 0 {
            self == Self::Melee
        } else {
            actor != 0 && actor != component
        };
        if !material_ok
            || !component_ok
            || (actor ^ component) & 1 != 0
            || (self == Self::TripWireMarker && actor & 1 == 0)
        {
            return Err(Error::Value);
        }
        Ok((material, actor, component))
    }

    fn read(self, mut r: Cursor<'_>) -> Result<HitResult> {
        let flags = r.read_u8()?;
        let trace_fraction = r.read_f32()?;
        if !self.supports(flags)
            || !(0.0..1.0).contains(&trace_fraction)
            || (flags & 2 != 0) != (trace_fraction == 0.)
        {
            return Err(Error::Value);
        }
        let explicit = |mask: u8| flags & mask == 0;
        let location = point(&mut r)?;
        let normal = direction(&mut r)?;
        let impact_point = explicit(4).then(|| point(&mut r)).transpose()?;
        let impact_normal = explicit(8).then(|| direction(&mut r)).transpose()?;
        let trace_start = point(&mut r)?;
        let trace_end = point(&mut r)?;
        let fraction = f64::from(trace_fraction);
        let t = if self == Self::Exit {
            1. - fraction
        } else {
            fraction
        };
        for i in 0..3 {
            let delta = f64::from(trace_start[i] - location[i])
                + f64::from(trace_end[i] - trace_start[i]) * t;
            if delta.abs() > 1. {
                return Err(Error::Value);
            }
        }
        let penetration_depth = explicit(64).then(|| r.read_f32()).transpose()?;
        let item = explicit(16).then(|| r.read_i32()).transpose()?;
        if penetration_depth.is_some_and(|n| !n.is_finite() || n <= 0.)
            || item.is_some_and(|i| i < 0)
        {
            return Err(Error::Value);
        }
        let (physical_material_net_guid, actor_net_guid, component_net_guid) =
            self.references(flags, &mut r)?;
        let bone_name = bone(&mut r)?;
        let face_index = explicit(32).then(|| r.read_i32()).transpose()?;
        if face_index.is_some_and(|i| i < 0)
            || (bone_name.is_some() && !matches!(self, Self::Melee | Self::Exit))
        {
            return Err(Error::Value);
        }
        let element_index = r.read_u8()?;
        if !r.at_end() {
            return Err(Error::Framing);
        }
        Ok(HitResult {
            flags,
            trace_fraction,
            location,
            normal,
            impact_point,
            impact_normal,
            trace_start,
            trace_end,
            penetration_depth,
            item,
            physical_material_net_guid,
            actor_net_guid,
            component_net_guid,
            bone_name,
            face_index,
            element_index,
        })
    }
}

pub fn trip_wire(mut r: Cursor<'_>) -> Result<[HitResult; 2]> {
    if r.read_bit()? {
        return Err(Error::Framing);
    }
    let a = Kind::TripWireMarker.argument(&mut r, 0)?;
    let b = Kind::TripWireMarker.argument(&mut r, 1)?;
    strict::small(&mut r, 0, Error::Framing)?;
    if !r.at_end() {
        return Err(Error::Framing);
    }
    if a.face_index.is_some() == b.face_index.is_some() {
        return Err(Error::Value);
    }
    Ok([a, b])
}

fn point(r: &mut Cursor<'_>) -> Result<[i32; 3]> {
    let marker = r.clone().read_bits(7)?;
    if !(73..=81).contains(&marker) {
        return Err(Error::Value);
    }
    let p = r.read_packed_vector(1)?.map(|v| v as i32);
    // If every axis fits in one fewer signed bit, the vector is overlong.
    let limit = 1_i32 << (marker - 66);
    if p.iter().all(|x| (-limit..limit).contains(x)) {
        return Err(Error::Framing);
    }
    Ok(p)
}

fn direction(r: &mut Cursor<'_>) -> Result<[i16; 3]> {
    let mut xyz = [0i16; 3];
    let (mut lo, mut hi) = (0, 0);
    for axis in &mut xyz {
        *axis = (r.read_u16()? ^ 0x8000) as i16;
        // The unit sphere must intersect the quantization cell. Doubling
        // before squaring keeps both half-unit bounds exact.
        let center = i64::from(*axis).abs() * 2;
        lo += (center - 1).max(0).pow(2);
        hi += (center + 1).pow(2);
    }
    (lo..=hi)
        .contains(&65534_i64.pow(2))
        .then_some(xyz)
        .ok_or(Error::Value)
}

fn bone(r: &mut Cursor<'_>) -> Result<Option<String>> {
    if r.read_bit()? {
        strict::small(r, 0, Error::Framing)?;
        return Ok(None);
    }
    if !(2..=17).contains(&r.clone().read_i32()?) {
        return Err(Error::Value);
    }
    let s = r.read_terminated_fstring(17)?;
    if r.read_i32()? != 0 || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(Error::Value);
    }
    Ok(Some(s))
}
