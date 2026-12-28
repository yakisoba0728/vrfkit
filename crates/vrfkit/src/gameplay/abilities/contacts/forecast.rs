//! A transmitted flight plan and a warning segment predict a path. Neither
//! can corroborate a realized collision.
use super::{HOOK, Issue, PRECALC, WARNING, exact, values};
use crate::{
    FieldRecord, PacketSchema,
    gameplay::{
        actors::Actors,
        counters::{Position, declared},
        review::{array, rpc},
    },
    wire::health,
};
use std::collections::BTreeMap;
use vrf_bitio::BitReader;

pub(super) const PATH: &str = "MulticastSetPath.NetworkedProjectilePath";
const PARAMETERS: &str =
    "/Script/ShooterGame.PrecalculatedProjectileMovementComponent:MulticastSetPath";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expansion {
    Absent,
    Verified,
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathPoint {
    pub elapsed_seconds: f32,
    pub location: [f64; 3],
    pub velocity: [f64; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Prediction {
    pub at: Position,
    pub points: Vec<PathPoint>,
    pub children: Expansion,
}

struct Dense<'a> {
    bits: BitReader<'a>,
}
impl<'a> Dense<'a> {
    fn read(row: &'a FieldRecord) -> Option<(Self, u32)> {
        let raw = row.raw_bits.as_deref()?;
        if !row.value.is_none() || !vrf_decode::is_zero_padded(raw, row.bit_count) {
            return None;
        }
        let bits = BitReader::with_bit_len(raw, row.bit_count.into()).ok()?;
        let mut dense = Self { bits };
        let size = dense.bits.read_minimal_int_packed().ok()??;
        (size > 0 && size <= vrf_decode::MAX_ELEMENTS).then_some((dense, size))
    }
    fn key(&mut self, n: u32) -> Option<()> {
        (self.bits.read_minimal_int_packed().ok()?? == n).then_some(())
    }
    fn leaf(&mut self, h: u32, width: u32) -> Option<()> {
        self.key(h + 1)?;
        self.key(width)
    }
    fn float(&mut self, h: u32) -> Option<f32> {
        self.leaf(h, 32)?;
        let v = self.bits.read_f32().ok()?;
        v.is_finite().then_some(v)
    }
    fn vector(&mut self, h: u32) -> Option<[f64; 3]> {
        self.leaf(h, 192)?;
        let p = [
            self.bits.read_f64().ok()?,
            self.bits.read_f64().ok()?,
            self.bits.read_f64().ok()?,
        ];
        p.into_iter().all(f64::is_finite).then_some(p)
    }
    fn flag(&mut self, h: u32) -> Option<bool> {
        self.leaf(h, 1)?;
        self.bits.read_bit().ok()
    }
    fn finish(mut self) -> Option<()> {
        self.key(0)?;
        self.bits.at_end().then_some(())
    }
}

fn path(row: &FieldRecord) -> Option<Vec<PathPoint>> {
    let (mut source, size) = Dense::read(row)?;
    let mut points = Vec::<PathPoint>::new();
    for index in 0..size {
        source.key(index + 1)?;
        let elapsed_seconds = source.float(1)?;
        if points.last().map_or(elapsed_seconds != 0., |p| {
            elapsed_seconds <= p.elapsed_seconds
        }) {
            return None;
        }
        points.push(PathPoint {
            elapsed_seconds,
            location: source.vector(2)?,
            velocity: source.vector(3)?,
        });
        source.key(0)?;
    }
    source.finish()?;
    Some(points)
}

fn children(rows: &[FieldRecord], at: Position, points: &[PathPoint]) -> Option<()> {
    let patch = array::decode(rows, at.field_row_ordinal, 0, true, |_, h| {
        Some((
            h,
            match h {
                1 => "ElapsedSeconds",
                2 => "Location",
                3 => "Velocity",
                _ => return None,
            },
            false,
        ))
    })?;
    if patch.items.len() != points.len() {
        return None;
    }
    for (entry, p) in patch.items.iter().zip(points) {
        if health::field_float(entry.child(1)?.1).ok()?.to_bits() != p.elapsed_seconds.to_bits()
            || !exact(rpc::vector(entry.child(2)?.1)?, p.location)
            || !exact(rpc::vector(entry.child(3)?.1)?, p.velocity)
        {
            return None;
        }
    }
    Some(())
}

pub(super) fn prediction(
    s: PacketSchema<'_>,
    rows: &[FieldRecord],
    at: Position,
    class: &str,
) -> Result<Prediction, Issue> {
    let row = rows.last().ok_or(Issue::Window)?;
    values::owner(s, row, Some("PrecalculatedProjectileMovement"))?;
    values::function(s, row, PRECALC, 0, "MulticastSetPath", 2336552129)?;
    if !values::curve(class)
        || !rpc::argument(s, row, PARAMETERS, 0, "NetworkedProjectilePath", 2930105559)
        || s.field(PARAMETERS, 1) != Some(("Timestamp", 428236735))
        || s.field(PARAMETERS, 2) != Some(("248", 3297288707))
        || s.field(PARAMETERS, 3) != Some(("Velocity", 3164680651))
    {
        return Err(Issue::Declaration);
    }
    let points = path(row).ok_or(Issue::Window)?;
    let children = if rows.len() == 1 {
        Expansion::Absent
    } else if children(rows, at, &points).is_some() {
        Expansion::Verified
    } else {
        Expansion::Invalid
    };
    Ok(Prediction {
        at,
        points,
        children,
    })
}

const WARNINGS: &str = "Trajectory Warning Segments";
const NESTED: &str = "/Game/Characters/Cable/S0/Ability_X/Actor_FishingHook.Actor_FishingHook_C:Multicast Update Segment Data";
const DIRECT: &str = "/Game/Characters/Cable/S0/Ability_X/GameObject_FishingHook_BouncingTrajectoryWarning.GameObject_FishingHook_BouncingTrajectoryWarning_C:Multicast Initialize Segment";
pub(super) const INITIALIZE: &str = "Multicast Initialize Segment.";
pub(super) const INIT_HEAD: &str = "Multicast Initialize Segment.SegmentLocation_";

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Segment {
    pub location: [f64; 3],
    pub end: [f64; 3],
    pub forward: [f64; 3],
    pub start_distance: f32,
    pub end_distance: f32,
    pub last: bool,
    pub bounce: bool,
    pub teleport: bool,
}

impl Segment {
    fn same(self, b: Self) -> bool {
        exact(self.location, b.location)
            && exact(self.end, b.end)
            && exact(self.forward, b.forward)
            && self.start_distance.to_bits() == b.start_distance.to_bits()
            && self.end_distance.to_bits() == b.end_distance.to_bits()
            && (self.last, self.bounce, self.teleport) == (b.last, b.bounce, b.teleport)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Forecast {
    pub at: Position,
    pub segments: Vec<Segment>,
    pub references: Option<Position>,
    /// Per-segment exact comparison against the referenced warning actor's call.
    pub warnings: Vec<Option<Position>>,
}

const MEMBERS: [(&str, u32, u32); 8] = [
    ("SegmentLocation_5_", 1230477944, 3178899001),
    ("SegmentEndLocation_27_", 1160510622, 2723240189),
    ("SegmentForwardVector_6_", 1081463839, 1546231785),
    ("SegmentStartDistance_9_", 3992055908, 1646263625),
    ("SegmentEndDistance_11_", 651812150, 582867684),
    ("IsLastSegment_20_", 545781236, 3958492006),
    ("IsBounce_22_", 3596329075, 1477280378),
    ("IsTeleport_24_", 658221329, 3025633174),
];

fn signature(s: PacketSchema<'_>, i: usize, direct: bool) -> Option<(&str, u32)> {
    let (prefix, nested, flat) = MEMBERS[i];
    let (group, h, crc, parent) = if direct {
        (DIRECT, i as u32, flat, 443358081)
    } else {
        (NESTED, 1 + i as u32, nested, 1119986117)
    };
    let (name, value) = s.field(group, h)?;
    let ty = match i {
        0..=2 => "FVector",
        3..=4 => "float",
        _ => "bool",
    };
    (value == crc
        && name.starts_with(prefix)
        && rpc::member(name, prefix.split_once('_')?.0)
        && vrf_schema::property_checksum(name, ty, parent) == Some(crc))
    .then_some((name, crc))
}

fn segments(f: &FieldRecord) -> Option<Vec<Segment>> {
    let (mut src, size) = Dense::read(f)?;
    let mut list = Vec::new();
    for i in 0..size {
        src.key(i + 1)?;
        list.push(Segment {
            location: src.vector(1)?,
            end: src.vector(2)?,
            forward: src.vector(3)?,
            start_distance: src.float(4)?,
            end_distance: src.float(5)?,
            last: src.flag(6)?,
            bounce: src.flag(7)?,
            teleport: src.flag(8)?,
        });
        src.key(0)?;
    }
    src.finish()?;
    Some(list)
}

fn references(f: &FieldRecord) -> Option<Vec<u32>> {
    let (mut src, size) = Dense::read(f)?;
    let mut list = Vec::new();
    for i in 0..size {
        src.key(i + 1)?;
        src.key(18)?;
        let width = src.bits.read_minimal_int_packed().ok()??;
        let mut id = src.bits.sub_reader(width.into()).ok()?;
        let n = id.read_minimal_int_packed().ok()??;
        if !id.at_end() || n == 0 || n & 1 != 0 || list.contains(&n) {
            return None;
        }
        list.push(n);
        src.key(0)?;
    }
    src.finish()?;
    Some(list)
}

fn warning(s: PacketSchema<'_>, rows: &[FieldRecord]) -> Option<Segment> {
    let [a, b, c, d, e, f, g, h] = rows else {
        return None;
    };
    values::function(s, a, WARNING, 0, "Multicast Initialize Segment", 4102054705).ok()?;
    values::owner(s, a, None).ok()?;
    for (i, v) in rows.iter().enumerate() {
        let (name, crc) = signature(s, i, true)?;
        if !rpc::same(a, v)
            || !rpc::argument(s, v, DIRECT, i as u32, name, crc)
            || !v.value.is_none()
        {
            return None;
        }
    }
    Some(Segment {
        location: rpc::vector(a)?,
        end: rpc::vector(b)?,
        forward: rpc::vector(c)?,
        start_distance: health::field_float(d).ok()?,
        end_distance: health::field_float(e).ok()?,
        last: health::field_bool(f).ok()?,
        bounce: health::field_bool(g).ok()?,
        teleport: health::field_bool(h).ok()?,
    })
}

type AtTime<T> = BTreeMap<(u32, u32), Vec<(Position, T)>>;

#[derive(Default)]
pub(super) struct Collector {
    links: AtTime<Vec<u32>>,
    initial: AtTime<Segment>,
    calls: Vec<(Position, Vec<Segment>)>,
}

impl Collector {
    pub fn links(
        &mut self,
        s: PacketSchema<'_>,
        f: &FieldRecord,
        at: Position,
    ) -> Result<(), Issue> {
        values::owner(s, f, None)?;
        if f.group_path.as_ref() != HOOK
            || !declared(s, f, 16, WARNINGS, 2680460988)
            || s.field(HOOK, 17) != Some((WARNINGS, 726413001))
        {
            return Err(Issue::Declaration);
        }
        let ids = references(f).ok_or(Issue::Window)?;
        self.links
            .entry((f.actor_net_guid, f.time_ms))
            .or_default()
            .push((at, ids));
        Ok(())
    }

    pub fn call(
        &mut self,
        s: PacketSchema<'_>,
        f: &FieldRecord,
        at: Position,
    ) -> Result<(), Issue> {
        values::owner(s, f, None)?;
        values::function(s, f, HOOK, 2, "Multicast Update Segment Data", 1352128170)?;
        if !rpc::argument(s, f, NESTED, 0, "Trajectory Segment Data", 2444458738)
            || (0..8).any(|i| signature(s, i, false).is_none())
        {
            return Err(Issue::Declaration);
        }
        self.calls.push((at, segments(f).ok_or(Issue::Window)?));
        Ok(())
    }

    pub fn initialize(
        &mut self,
        s: PacketSchema<'_>,
        rows: &[FieldRecord],
        at: Position,
    ) -> Result<(), Issue> {
        let segment = warning(s, rows).ok_or(Issue::Window)?;
        self.initial
            .entry((at.source.actor_net_guid, at.source.time_ms))
            .or_default()
            .push((at, segment));
        Ok(())
    }

    pub fn finish(self, actors: &Actors) -> Vec<Forecast> {
        let mut result = Vec::new();
        for (at, segments) in self.calls {
            if !actors.consistent(at.source) {
                continue;
            }
            let mut warnings = vec![None; segments.len()];
            let mut references = None;
            let time = at.source.time_ms;
            let link = self
                .links
                .get(&(at.source.actor_net_guid, time))
                .map(Vec::as_slice);
            if let Some([(first, ids)]) = link {
                if first.precedes(at) && ids.len() == segments.len() {
                    references = Some(*first);
                    for (i, id) in ids.iter().enumerate() {
                        if let Some([(p, v)]) = self.initial.get(&(*id, time)).map(Vec::as_slice) {
                            if actors.consistent(p.source)
                                && actors.get(*id).is_some_and(|a| a.active(at.source))
                                && v.same(segments[i])
                            {
                                warnings[i] = Some(*p);
                            }
                        }
                    }
                }
            }
            result.push(Forecast {
                at,
                segments,
                warnings,
                references,
            });
        }
        result
    }
}
