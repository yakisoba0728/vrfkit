//! MeleeAttackStateComponent's `MulticastHitImpact`. Callers verify the live
//! function and parameter declarations and the branch. Other uses of
//! `FHitResult` may have different vector quantization or handle layouts.

use crate::wire;
use vrf_bitio::{BitError, BitReader};

#[cfg(test)]
mod tests;

/// One measured `FHitResult`. Positions are packed integer components in
/// replay coordinates. Normals are signed fixed-point components with
/// denominator 32767. Optional values distinguish omission from a second
/// explicit value even when the two quantized vectors happen to agree.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct HitResult {
    pub flags: u8,
    /// Fraction along the trace, independent of the packet timestamp.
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
    /// Uninterpreted eight-bit element index.
    pub element_index: u8,
}

/// One complete melee impact call. An impact alone establishes no damage.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct MeleeImpact {
    pub hit: HitResult,
    /// The measured wire sends true explicitly and otherwise omits the field.
    pub was_backstab: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] BitError),
    #[error("invalid melee impact framing")]
    Framing,
    #[error("unsupported melee impact value")]
    Value,
}

/// Decode just the `HitResult` parameter, including the exact storage length
/// and zero padding above the final bit.
pub fn decode(raw: &[u8], bits: u32) -> Result<HitResult, Error> {
    hit_result(wire::window(raw, bits, Error::Framing)?)
}

/// Check the whole RPC from its clear checksum flag through the zero handle.
/// The optional backstab bit must come from this exact call.
pub fn decode_rpc(mut r: BitReader<'_>) -> Result<MeleeImpact, Error> {
    if r.read_bit()? {
        return Err(Error::Framing);
    }
    let n = wire::field_width(&mut r, 0, Error::Framing, |_| Error::Framing)?;
    let hit = hit_result(r.sub_reader(n.into())?)?;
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

fn hit_result(mut r: BitReader<'_>) -> Result<HitResult, Error> {
    let flags = r.read_u8()?;
    let trace_fraction = r.read_f32()?;
    if !matches!(flags, 0x79 | 0x71 | 0x69 | 0x61 | 0x3b | 0x2b | 0x7f | 0x6f)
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
    // The trace and the location were rounded independently to whole
    // units. The error along any axis cannot exceed one unit.
    for ((a, b), x) in trace_start.into_iter().zip(trace_end).zip(location) {
        let delta = f64::from(a - x) + f64::from(b - a) * f64::from(trace_fraction);
        if delta.abs() > 1.0 {
            return Err(Error::Value);
        }
    }
    let penetration_depth = (flags & 64 == 0).then(|| r.read_f32()).transpose()?;
    let item = (flags & 16 == 0).then(|| r.read_i32()).transpose()?;
    if penetration_depth.is_some_and(|d| !d.is_finite() || d <= 0.0) || item.is_some_and(|v| v < 0)
    {
        return Err(Error::Value);
    }
    let guid = |r: &mut BitReader<'_>| wire::read_minimal_packed(r)?.ok_or(Error::Framing);
    let physical_material_net_guid = guid(&mut r)?;
    let actor_net_guid = guid(&mut r)?;
    // Only the zero / -1 suffix of this actor handle was observed.
    if guid(&mut r)? != 0 || r.read_i32()? != -1 {
        return Err(Error::Value);
    }
    let component_net_guid = guid(&mut r)?;
    if physical_material_net_guid & 1 == 0
        || (actor_net_guid ^ component_net_guid) & 1 != 0
        || (component_net_guid != 0
            && (actor_net_guid == 0 || actor_net_guid == component_net_guid))
    {
        return Err(Error::Value);
    }
    let bone_name = bone_name(&mut r)?;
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
        element_index,
    })
}
