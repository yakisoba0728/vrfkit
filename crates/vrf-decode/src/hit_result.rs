//! Bounded FHitResult windows for melee impacts, tripwire markers and Breach
//! entrance and exit properties. The caller verifies the branch and class.

use crate::wire;
use vrf_bitio::{BitError, BitReader};

#[cfg(test)]
mod tests;

/// Select the measured flag set and trace direction from the declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kind {
    Melee,
    TripWireMarker,
    Entrance,
    Exit,
}

/// One measured `FHitResult`. Positions are packed integer components in
/// replay coordinates. Normals are signed fixed-point components with
/// denominator 32767. Optional values distinguish omission from a second
/// explicit value even when the two quantized vectors happen to agree.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct HitResult {
    pub flags: u8,
    /// Fraction along the trace. Exit results measure from the end.
    pub trace_fraction: f32,
    pub location: [i32; 3],
    pub normal: [i16; 3],
    pub impact_point: Option<[i32; 3]>,
    pub impact_normal: Option<[i16; 3]>,
    pub trace_start: [i32; 3],
    pub trace_end: [i32; 3],
    pub penetration_depth: Option<f32>,
    /// Transmitted item index, independent of inventory slots.
    pub item: Option<i32>,
    pub physical_material_net_guid: u32,
    /// Hit actor, distinct from the weapon that sent the RPC. Zero is null.
    pub actor_net_guid: u32,
    /// Zero is possible even for a non-null hit actor.
    pub component_net_guid: u32,
    /// An inline, unnumbered bone name or `None` for hardcoded FName zero.
    pub bone_name: Option<String>,
    /// Optional signed face index. Zero is distinct from omission.
    pub face_index: Option<i32>,
    /// Uninterpreted eight-bit element index.
    pub element_index: u8,
}

impl HitResult {
    /// Impact point, including an explicitly shared location.
    #[must_use]
    pub fn impact_point(&self) -> [i32; 3] {
        self.impact_point.unwrap_or(self.location)
    }

    /// Impact normal, including an explicitly shared base normal.
    #[must_use]
    pub fn impact_normal(&self) -> [i16; 3] {
        self.impact_normal.unwrap_or(self.normal)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] BitError),
    #[error("invalid hit result framing")]
    Framing,
    #[error("unsupported hit result value")]
    Value,
}

impl Kind {
    /// Decode a complete field. Trailing bytes and nonzero padding fail.
    pub fn decode(self, raw: &[u8], bits: u32) -> Result<HitResult, Error> {
        self.read(wire::window(raw, bits, Error::Framing)?)
    }

    fn flags(self, byte: u8) -> bool {
        match self {
            Self::Melee => matches!(byte, 0x79 | 0x71 | 0x69 | 0x61 | 0x3b | 0x2b | 0x7f | 0x6f),
            Self::TripWireMarker => matches!(byte, 0x79 | 0x71 | 0x69 | 0x61 | 0x49 | 0x59 | 0x5d),
            Self::Entrance => matches!(byte, 0x79 | 0x69),
            Self::Exit => matches!(byte, 0x78 | 0x68),
        }
    }

    pub(crate) fn argument(self, r: &mut BitReader<'_>, handle: u32) -> Result<HitResult, Error> {
        let n = wire::field_width(r, handle, Error::Framing, |_| Error::Framing)?;
        self.read(r.sub_reader(n.into())?)
    }

    fn read(self, mut r: BitReader<'_>) -> Result<HitResult, Error> {
        let flags = r.read_u8()?;
        let trace_fraction = r.read_f32()?;
        if !self.flags(flags)
            || !(0.0..1.0).contains(&trace_fraction)
            || (flags & 2 != 0) != (trace_fraction == 0.0)
        {
            return Err(Error::Value);
        }
        let location = point(&mut r)?;
        let surface_normal = normal(&mut r)?;
        let impact_point = (flags & 4 == 0).then(|| point(&mut r)).transpose()?;
        let impact_normal = (flags & 8 == 0).then(|| normal(&mut r)).transpose()?;
        let trace_start = point(&mut r)?;
        let trace_end = point(&mut r)?;
        let t = f64::from(trace_fraction);
        let t = if self == Self::Exit { 1.0 - t } else { t };
        // The trace and the location were rounded independently to whole
        // units. The error along any axis cannot exceed one unit.
        for ((a, b), x) in trace_start.into_iter().zip(trace_end).zip(location) {
            let delta = f64::from(a - x) + f64::from(b - a) * t;
            if delta.abs() > 1.0 {
                return Err(Error::Value);
            }
        }
        let penetration_depth = (flags & 64 == 0).then(|| r.read_f32()).transpose()?;
        let item = (flags & 16 == 0).then(|| r.read_i32()).transpose()?;
        if penetration_depth.is_some_and(|d| !d.is_finite() || d <= 0.0)
            || item.is_some_and(|v| v < 0)
        {
            return Err(Error::Value);
        }
        let guid = |r: &mut BitReader<'_>| r.read_minimal_int_packed()?.ok_or(Error::Framing);
        let physical_material_net_guid = guid(&mut r)?;
        let actor_net_guid = guid(&mut r)?;
        // Only the zero / -1 suffix of this actor handle was observed.
        if guid(&mut r)? != 0 || r.read_i32()? != -1 {
            return Err(Error::Value);
        }
        let component_net_guid = guid(&mut r)?;
        let material_ok = match self {
            Self::Melee => physical_material_net_guid & 1 == 1,
            Self::TripWireMarker if flags & 32 == 0 => physical_material_net_guid & 1 == 1,
            Self::TripWireMarker | Self::Entrance | Self::Exit => physical_material_net_guid == 0,
        };
        if !material_ok
            || (self == Self::TripWireMarker && actor_net_guid & 1 == 0)
            || (self != Self::Melee && component_net_guid == 0)
            || (actor_net_guid ^ component_net_guid) & 1 != 0
            || (component_net_guid != 0
                && (actor_net_guid == 0 || actor_net_guid == component_net_guid))
        {
            return Err(Error::Value);
        }
        let bone_name = bone_name(&mut r)?;
        let face_index = (flags & 32 == 0).then(|| r.read_i32()).transpose()?;
        if face_index.is_some_and(|n| n < 0)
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
            normal: surface_normal,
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
/// Decode both marker windows within the same SetTripWireLocation call.
/// The two mirrored actors can send the same pair in opposite order.
pub fn trip_wire(mut r: BitReader<'_>) -> Result<[HitResult; 2], Error> {
    if r.read_bit()? {
        return Err(Error::Framing);
    }
    let markers = [
        Kind::TripWireMarker.argument(&mut r, 0)?,
        Kind::TripWireMarker.argument(&mut r, 1)?,
    ];
    if r.read_u8()? != 0 || !r.at_end() {
        return Err(Error::Framing);
    }
    if markers[0].face_index.is_some() == markers[1].face_index.is_some() {
        return Err(Error::Value);
    }
    Ok(markers)
}

fn point(r: &mut BitReader<'_>) -> Result<[i32; 3], Error> {
    // Require the scaled, signed form. In this range scale one is exact.
    let header = r.clone().read_bits(7)? as u32;
    if !(64 + 9..=64 + 17).contains(&header) {
        return Err(Error::Value);
    }
    let xyz = r.read_quantized_vector(1)?.map(|v| v as i32);
    // Reject a redundant sign bit shared by all three components.
    let half = 1 << (header - 64 - 2);
    if xyz.iter().all(|x| (-half..half).contains(x)) {
        return Err(Error::Framing);
    }
    Ok(xyz)
}

fn normal(r: &mut BitReader<'_>) -> Result<[i16; 3], Error> {
    let mut component = || r.read_u16().map(|v| (v ^ 0x8000) as i16);
    let xyz = [component()?, component()?, component()?];
    // Each integer admits a half-unit interval before rounding. There
    // must be a unit vector inside their box. Double the limits to keep
    // the squared-distance comparison exact, even at -32768.
    let (mut min, mut max) = (0, 0);
    for v in xyz {
        let twice = 2 * i64::from(v).abs();
        min += (twice - 1).max(0).pow(2);
        max += (twice + 1).pow(2);
    }
    if !(min..=max).contains(&(2 * 32767_i64).pow(2)) {
        return Err(Error::Value);
    }
    Ok(xyz)
}

fn bone_name(r: &mut BitReader<'_>) -> Result<Option<String>, Error> {
    if r.read_bit()? {
        wire::expect_small(r, 0, Error::Framing)?;
        return Ok(None);
    }
    // Only the narrow form and instance zero occur here.
    if !(2..=17).contains(&r.clone().read_i32()?) {
        return Err(Error::Value);
    }
    let name = r.read_terminated_fstring(17)?;
    if r.read_i32()? != 0 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(Error::Value);
    }
    Ok(Some(name))
}
