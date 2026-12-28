//! Bounded GroundVolumeComponent FragmentInfo FastArray windows.
//!
//! The caller checks the two-slot ClassNetCache and resolves each handle
//! against the live component declaration. Only changed cells are present.
//! A status-only change carries no implicit polygon or other default.

use super::{Error, Result, packed, value};
use crate::fastarray::{ChecksumMode, Header, read_header};
use crate::{FVector, MAX_ELEMENTS, MAX_TOTAL_LEAVES, wire};
use std::collections::BTreeSet;
use vrf_bitio::BitReader;

/// Verified identity at one absolute RepLayout handle, including the
/// distinct parent and child handles with the same displayed name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Member {
    Id,
    Active,
    Status,
    Segments,
    Begin,
    End,
    Points,
    Point,
    Ceilings,
    PointCeiling,
    Distances,
    PointDistance,
    Junctions,
    X,
    Y,
    TravelDistance,
    Ceiling,
    Floor,
}

/// A changed item. The FastArray replication ID and the ID field are
/// independent. An empty array explicitly clears the corresponding list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fragment {
    pub replication_id: i32,
    pub id: Option<i32>,
    pub active: Option<bool>,
    pub status: Option<u8>,
    /// Ordered Begin and End index pairs.
    pub segments: Option<Vec<[u8; 2]>>,
    pub points: Option<Vec<FVector>>,
    pub ceilings: Option<Vec<f32>>,
    pub distances: Option<Vec<f32>>,
    /// Only the explicit empty TJunctions array has been measured.
    pub junctions_cleared: bool,
    pub grid_x: Option<i32>,
    pub grid_y: Option<i32>,
    pub travel_distance: Option<f32>,
    pub ceiling: Option<f32>,
    pub floor: Option<f32>,
}

/// One independently bounded FastArray inside the original retained row.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// Bit offset just after the ClassNetCache handle and packed width.
    pub bit_offset: u32,
    pub bit_count: u32,
    pub header: Header,
    pub deleted: Vec<i32>,
    pub changes: Vec<Fragment>,
}

fn finite(r: &mut BitReader<'_>) -> Result<f32> {
    let f = r.read_f32()?;
    f.is_finite().then_some(f).ok_or(Error::Value)
}

fn child<'a>(
    r: &mut BitReader<'a>,
    resolve: &impl Fn(u32) -> Option<Member>,
    handle: u32,
    member: Member,
    width: u32,
) -> Result<BitReader<'a>> {
    if packed(r)?.checked_sub(1) != Some(handle) || packed(r)? != width {
        return Err(Error::Layout);
    }
    if resolve(handle) != Some(member) {
        return Err(Error::Scope);
    }
    Ok(r.sub_reader(width.into())?)
}

fn dense<T>(
    r: &mut BitReader<'_>,
    budget: &mut usize,
    read: impl Fn(&mut BitReader<'_>) -> Result<T>,
) -> Result<Vec<T>> {
    let count = packed(r)?;
    if count > MAX_ELEMENTS {
        return Err(Error::Layout);
    }
    *budget = budget.checked_sub(count as usize).ok_or(Error::Layout)?;
    let mut values = Vec::new();
    for i in 1..=count {
        if packed(r)? != i {
            return Err(Error::Layout);
        }
        values.push(read(r)?);
        if packed(r)? != 0 {
            return Err(Error::Layout);
        }
    }
    if packed(r)? != 0 {
        return Err(Error::Layout);
    }
    Ok(values)
}

fn fragment(
    r: &mut BitReader<'_>,
    replication_id: i32,
    budget: &mut usize,
    resolve: &impl Fn(u32) -> Option<Member>,
) -> Result<Fragment> {
    let mut f = Fragment {
        replication_id,
        ..Fragment::default()
    };
    let mut last = 0;
    let mut seen = 0u32;
    while let Some(h) = packed(r)?.checked_sub(1) {
        if h < last {
            return Err(Error::Layout);
        }
        last = h + 1;
        let kind = resolve(h).ok_or(Error::Scope)?;
        let bit = 1 << kind as u32;
        if seen & bit != 0 {
            return Err(Error::Layout);
        }
        seen |= bit;
        let width = packed(r)?;
        let mut field = r.sub_reader(width.into())?;
        match kind {
            Member::Id => f.id = Some(field.read_i32()?),
            Member::Active => f.active = Some(field.read_bit()?),
            Member::Status => {
                let code = field.read_bits(3)? as u8;
                if code > 3 {
                    return Err(Error::Value);
                }
                f.status = Some(code);
            }
            Member::Segments => {
                let end = last.checked_add(1).ok_or(Error::Layout)?;
                f.segments = Some(dense(&mut field, budget, |b| {
                    Ok([
                        child(b, resolve, last, Member::Begin, 8)?.read_u8()?,
                        child(b, resolve, end, Member::End, 8)?.read_u8()?,
                    ])
                })?);
            }
            Member::Points => {
                f.points = Some(dense(&mut field, budget, |b| {
                    let p = child(b, resolve, last, Member::Point, 192)?;
                    match value::read(p, value::Kind::Vector)? {
                        value::Value::Vector(point) => Ok(point),
                        _ => Err(Error::Value),
                    }
                })?);
            }
            Member::Ceilings | Member::Distances => {
                let (target, expected) = if kind == Member::Ceilings {
                    (&mut f.ceilings, Member::PointCeiling)
                } else {
                    (&mut f.distances, Member::PointDistance)
                };
                *target = Some(dense(&mut field, budget, |b| {
                    finite(&mut child(b, resolve, last, expected, 32)?)
                })?);
            }
            Member::Junctions => {
                if packed(&mut field)? != 0 || packed(&mut field)? != 0 {
                    return Err(Error::Layout);
                }
                f.junctions_cleared = true;
            }
            Member::X => f.grid_x = Some(field.read_i32()?),
            Member::Y => f.grid_y = Some(field.read_i32()?),
            Member::TravelDistance => f.travel_distance = Some(finite(&mut field)?),
            Member::Ceiling => f.ceiling = Some(finite(&mut field)?),
            Member::Floor => f.floor = Some(finite(&mut field)?),
            _ => return Err(Error::Layout),
        }
        if !field.at_end() {
            return Err(Error::Window);
        }
    }
    if seen == 0 {
        return Err(Error::Layout);
    }
    Ok(f)
}

/// Decode one complete handle-zero window, including every chained entry.
/// Require minimal packed headers, unique IDs within each delta, and exact
/// dense nested arrays. The work budget counts entries, IDs and elements.
pub fn decode(
    raw: &[u8],
    bits: u32,
    resolve: impl Fn(u32) -> Option<Member>,
) -> Result<Vec<Entry>> {
    let mut r = wire::window(raw, bits, Error::Window)?;
    let mut entries = Vec::new();
    let mut budget = MAX_TOTAL_LEAVES;
    while !r.at_end() {
        if r.read_serialized_int(2)? != 0 {
            return Err(Error::Layout);
        }
        let bit_count = packed(&mut r)?;
        let bit_offset = r.position() as u32;
        let mut body = r.sub_reader(bit_count.into())?;
        let header = read_header(&mut body, ChecksumMode::Absent).ok_or(Error::Layout)?;
        for n in [1, header.num_deletes, header.num_changed] {
            budget = budget.checked_sub(n as usize).ok_or(Error::Layout)?;
        }
        let mut ids = BTreeSet::new();
        let mut id = |b: &mut BitReader<'_>| {
            let n = b.read_i32()?;
            ids.insert(n).then_some(n).ok_or(Error::Layout)
        };
        let mut deleted = Vec::new();
        for _ in 0..header.num_deletes {
            deleted.push(id(&mut body)?);
        }
        let mut changes = Vec::new();
        for _ in 0..header.num_changed {
            let replication_id = id(&mut body)?;
            changes.push(fragment(&mut body, replication_id, &mut budget, &resolve)?);
        }
        if !body.at_end() {
            return Err(Error::Window);
        }
        entries.push(Entry {
            bit_offset,
            bit_count,
            header,
            deleted,
            changes,
        });
    }
    if entries.is_empty() {
        return Err(Error::Window);
    }
    Ok(entries)
}
