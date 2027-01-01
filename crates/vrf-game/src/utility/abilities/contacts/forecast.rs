#![forbid(unsafe_code)]

//! Projected paths and trajectory warnings. Never treat a prediction as
//! an observed impact. Match warnings only on complete segment equality.
mod dense;
use super::{HOOK, Issue, PRECALC, Position, WARNING, exact, values};
use crate::{actors::Actors, array, counters::declared, rpc};
use std::collections::BTreeMap;
use vrf_decode::wire::health;
use vrf_records::{FieldRecord, PacketSchema, property_checksum};

pub(super) const PATH: &str = "MulticastSetPath.NetworkedProjectilePath";
const PARAMETERS: &str =
    "/Script/ShooterGame.PrecalculatedProjectileMovementComponent:MulticastSetPath";
const WARNINGS: &str = "Trajectory Warning Segments";
const NESTED: &str = "/Game/Characters/Cable/S0/Ability_X/Actor_FishingHook.Actor_FishingHook_C:Multicast Update Segment Data";
const DIRECT: &str = "/Game/Characters/Cable/S0/Ability_X/GameObject_FishingHook_BouncingTrajectoryWarning.GameObject_FishingHook_BouncingTrajectoryWarning_C:Multicast Initialize Segment";
pub(super) const INITIALIZE: &str = "Multicast Initialize Segment.";
pub(super) const INIT_HEAD: &str = "Multicast Initialize Segment.SegmentLocation_";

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

fn verify(rows: &[FieldRecord], at: Position, points: &[PathPoint]) -> Option<()> {
    let children = array::decode(rows, at.field_row_ordinal, 0, true, |_, key| {
        let label = match key {
            1 => "ElapsedSeconds",
            2 => "Location",
            3 => "Velocity",
            _ => return None,
        };
        Some((key, label, false))
    })?;
    if children.items.len() != points.len() {
        return None;
    }
    for (item, p) in children.items.iter().zip(points) {
        let elapsed = health::field_float(item.child(1)?.1).ok()?;
        if elapsed.to_bits() != p.elapsed_seconds.to_bits()
            || !exact(rpc::vector(item.child(2)?.1)?, p.location)
            || !exact(rpc::vector(item.child(3)?.1)?, p.velocity)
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
    path: &str,
) -> Result<Prediction, Issue> {
    let parent = rows.last().ok_or(Issue::Window)?;
    values::owner(s, parent, Some("PrecalculatedProjectileMovement"))?;
    values::function(s, parent, PRECALC, 0, "MulticastSetPath", 2_336_552_129)?;
    if !values::curve(path)
        || !rpc::argument(
            s,
            parent,
            PARAMETERS,
            0,
            "NetworkedProjectilePath",
            2_930_105_559,
        )
        || s.field(PARAMETERS, 1) != Some(("Timestamp", 428_236_735))
        || s.field(PARAMETERS, 2) != Some(("248", 3_297_288_707))
        || s.field(PARAMETERS, 3) != Some(("Velocity", 3_164_680_651))
    {
        return Err(Issue::Declaration);
    }
    let points = dense::points(parent).ok_or(Issue::Window)?;
    let children = if rows.len() == 1 {
        Expansion::Absent
    } else if verify(rows, at, &points).is_some() {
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
    fn matches(&self, other: &Self) -> bool {
        exact(self.location, other.location)
            && exact(self.end, other.end)
            && exact(self.forward, other.forward)
            && self.start_distance.to_bits() == other.start_distance.to_bits()
            && self.end_distance.to_bits() == other.end_distance.to_bits()
            && (self.last, self.bounce, self.teleport) == (other.last, other.bounce, other.teleport)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Forecast {
    pub at: Position,
    pub segments: Vec<Segment>,
    pub references: Option<Position>,
    pub warnings: Vec<Option<Position>>,
}

// Replication uses the same members with different parent checksums
// in the hook's array and the warning actor's initialization call.
const MEMBERS: [(&str, &str, u32, u32); 8] = [
    (
        "SegmentLocation_5_",
        "FVector",
        1_230_477_944,
        3_178_899_001,
    ),
    (
        "SegmentEndLocation_27_",
        "FVector",
        1_160_510_622,
        2_723_240_189,
    ),
    (
        "SegmentForwardVector_6_",
        "FVector",
        1_081_463_839,
        1_546_231_785,
    ),
    (
        "SegmentStartDistance_9_",
        "float",
        3_992_055_908,
        1_646_263_625,
    ),
    ("SegmentEndDistance_11_", "float", 651_812_150, 582_867_684),
    ("IsLastSegment_20_", "bool", 545_781_236, 3_958_492_006),
    ("IsBounce_22_", "bool", 3_596_329_075, 1_477_280_378),
    ("IsTeleport_24_", "bool", 658_221_329, 3_025_633_174),
];
fn signature(s: PacketSchema<'_>, i: usize, direct: bool) -> Option<(&str, u32)> {
    let (prefix, ty, nested, flat) = *MEMBERS.get(i)?;
    let (group, h, crc, parent) = if direct {
        (DIRECT, i as u32, flat, 443_358_081)
    } else {
        (NESTED, i as u32 + 1, nested, 1_119_986_117)
    };
    let (name, declared) = s.field(group, h)?;
    (declared == crc
        && name.starts_with(prefix)
        && rpc::member(name, prefix.split_once('_')?.0)
        && property_checksum(name, ty, parent) == Some(crc))
    .then_some((name, crc))
}
fn warning(s: PacketSchema<'_>, rows: &[FieldRecord]) -> Option<Segment> {
    let [
        location,
        end,
        forward,
        start_distance,
        end_distance,
        last,
        bounce,
        teleport,
    ] = rows
    else {
        return None;
    };
    values::function(
        s,
        location,
        WARNING,
        0,
        "Multicast Initialize Segment",
        4_102_054_705,
    )
    .ok()?;
    values::owner(s, location, None).ok()?;
    for (i, row) in rows.iter().enumerate() {
        let (name, crc) = signature(s, i, true)?;
        if !row.value.is_none()
            || !rpc::same(location, row)
            || !rpc::argument(s, row, DIRECT, i as u32, name, crc)
        {
            return None;
        }
    }
    Some(Segment {
        location: rpc::vector(location)?,
        end: rpc::vector(end)?,
        forward: rpc::vector(forward)?,
        start_distance: health::field_float(start_distance).ok()?,
        end_distance: health::field_float(end_distance).ok()?,
        last: health::field_bool(last).ok()?,
        bounce: health::field_bool(bounce).ok()?,
        teleport: health::field_bool(teleport).ok()?,
    })
}

type AtTime<T> = BTreeMap<(u32, u32), Option<(Position, T)>>;
fn log<T>(index: &mut AtTime<T>, at: Position, value: T) {
    let key = (at.source.actor_net_guid, at.source.time_ms);
    index
        .entry(key)
        .and_modify(|p| *p = None)
        .or_insert(Some((at, value)));
}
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
            || !declared(s, f, 16, WARNINGS, 2_680_460_988)
            || s.field(HOOK, 17) != Some((WARNINGS, 726_413_001))
        {
            return Err(Issue::Declaration);
        }
        log(
            &mut self.links,
            at,
            dense::references(f).ok_or(Issue::Window)?,
        );
        Ok(())
    }
    pub fn call(
        &mut self,
        s: PacketSchema<'_>,
        f: &FieldRecord,
        at: Position,
    ) -> Result<(), Issue> {
        values::owner(s, f, None)?;
        values::function(
            s,
            f,
            HOOK,
            2,
            "Multicast Update Segment Data",
            1_352_128_170,
        )?;
        if !rpc::argument(s, f, NESTED, 0, "Trajectory Segment Data", 2_444_458_738)
            || (0..MEMBERS.len()).any(|i| signature(s, i, false).is_none())
        {
            return Err(Issue::Declaration);
        }
        self.calls
            .push((at, dense::segments(f).ok_or(Issue::Window)?));
        Ok(())
    }
    pub fn initialize(
        &mut self,
        s: PacketSchema<'_>,
        rows: &[FieldRecord],
        at: Position,
    ) -> Result<(), Issue> {
        log(
            &mut self.initial,
            at,
            warning(s, rows).ok_or(Issue::Window)?,
        );
        Ok(())
    }
    pub fn finish(self, actors: &Actors) -> Vec<Forecast> {
        self.calls
            .into_iter()
            .filter(|(at, _)| actors.consistent(at.source))
            .map(|(at, segments)| {
                let time = at.source.time_ms;
                let key = (at.source.actor_net_guid, time);
                let link = self
                    .links
                    .get(&key)
                    .and_then(Option::as_ref)
                    .filter(|(p, ids)| p.precedes(at) && ids.len() == segments.len());
                let mut warnings = vec![None; segments.len()];
                if let Some((_, ids)) = link {
                    for (i, &id) in ids.iter().enumerate() {
                        let Some(Some((p, v))) = self.initial.get(&(id, time)) else {
                            continue;
                        };
                        if actors.consistent(p.source)
                            && actors.get(id).is_some_and(|a| a.active(at.source))
                            && v.matches(&segments[i])
                        {
                            warnings[i] = Some(*p);
                        }
                    }
                }
                Forecast {
                    at,
                    segments,
                    references: link.map(|(p, _)| *p),
                    warnings,
                }
            })
            .collect()
    }
}
