#![forbid(unsafe_code)]

//! Ordered wall anchor calls and sparse path arrays. A bad call ends the
//! previous segment. A missing shared baseline is never interpolated.
mod paths;
mod points;
use super::lineage::Lifetime;
use crate::{actors::Actors, counters::Position};
use std::collections::BTreeMap;
use vrf_engine::ReplayRecords;
use vrf_records::FieldRecord;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Wall {
    Sprinter,
    Mage,
    Phoenix,
    Pandemic,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Projectile {
    pub reference: u32,
    pub location: [f64; 3],
    pub valve_distance: f64,
    pub target: Option<Lifetime>,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Point {
    pub lifetime: Lifetime,
    pub first: Position,
    pub last_row: u64,
    pub wall: Wall,
    pub rotation_xyz: [f64; 3],
    pub translation: [f64; 3],
    pub scale: [f64; 3],
    pub projectile: Option<Projectile>,
    pub previous_row: Option<u64>,
}
impl Point {
    pub fn direction_xy(&self) -> [f64; 2] {
        let z = self.rotation_xyz[2];
        [1. - 2. * z * z, 2. * z * (1. - z * z).sqrt()]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Path {
    AliveChunks,
    Rewind,
    Missile,
}
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Value {
    Chunk {
        reference: u32,
        target: Option<Lifetime>,
    },
    Location([f64; 3]),
}
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub index: u32,
    pub at: Position,
    pub value: Value,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub lifetime: Lifetime,
    pub at: Position,
    pub path: Path,
    pub edits: Vec<Sample>,
    pub slots: Vec<Option<Sample>>,
}
impl Window {
    pub fn live_chunks(&self) -> impl Iterator<Item = &Sample> {
        self.slots.iter().flatten().filter(
            |s| matches!(&s.value, Value::Chunk { target: Some(actor), .. } if actor.includes(self.at)),
        )
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Issue {
    Route,
    Declaration,
    Arguments,
    Geometry,
    Lifetime,
    Clock,
    Window,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusal {
    pub first: Position,
    pub last_row: u64,
    pub issue: Issue,
}
fn reject(first: Position, len: usize, issue: Issue) -> Refusal {
    Refusal {
        first,
        last_row: first.field_row_ordinal + len.saturating_sub(1) as u64,
        issue,
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub points: Vec<Point>,
    pub windows: Vec<Window>,
    pub rejected: Vec<Refusal>,
}
impl History {
    pub fn for_actor(&self, actor: u32) -> impl Iterator<Item = &Point> {
        self.points
            .iter()
            .filter(move |v| v.lifetime.actor == actor)
    }
    pub fn paths(&self, actor: u32) -> impl Iterator<Item = &Window> {
        self.windows
            .iter()
            .filter(move |v| v.lifetime.actor == actor)
    }
    pub fn segments(&self) -> impl Iterator<Item = (&Point, &Point)> {
        self.points.iter().filter_map(|end| {
            let pos = self
                .points
                .binary_search_by_key(&end.previous_row?, |v| v.first.field_row_ordinal)
                .ok()?;
            let start = &self.points[pos];
            (start.lifetime == end.lifetime && start.translation[..2] != end.translation[..2])
                .then_some((start, end))
        })
    }
}
#[derive(Default)]
pub(crate) struct Builder {
    channels: BTreeMap<u32, u32>,
    calls: Vec<points::Call>,
    patches: Vec<Result<paths::Patch, Refusal>>,
    decoder: vrf_decode::StructArrayDecoder,
}
struct Table<'a> {
    actors: &'a Actors,
    channels: BTreeMap<u32, u32>,
}
impl Table<'_> {
    fn live(&self, id: u32, at: Position, path: &str) -> Option<Lifetime> {
        let life = Lifetime::read(self.actors, id, *self.channels.get(&id)?)?;
        (life.includes(at) && life.path.as_ref() == path).then_some(life)
    }
}
impl Builder {
    pub fn observe(
        &mut self,
        actors: &Actors,
        batch: ReplayRecords<'_>,
        first: u64,
        version: &str,
    ) {
        for row in batch.actors.iter().filter(|a| a.event == "open") {
            let Some(path) = row.class_path.as_deref() else {
                continue;
            };
            if Wall::class(path).is_some()
                || Path::class(path).is_some()
                || matches!(path, paths::CHUNK | points::PROJECTILE)
            {
                self.channels
                    .entry(row.actor_net_guid)
                    .or_insert(row.channel_index);
            }
        }
        self.capture_points(actors, batch, first, version);
        self.capture_paths(actors, batch, first, version);
    }
    pub fn finish(self, actors: &Actors) -> History {
        let table = Table {
            actors,
            channels: self.channels,
        };
        let mut result = History::default();
        result.points(self.calls, &table);
        result.windows(self.patches, &table);
        result.rejected.sort_by_key(|v| v.first.field_row_ordinal);
        result
    }
}

fn mage(version: &str) -> bool {
    matches!(
        version,
        "12.00" | "13.01" | "13.02" | "13.04" | "13.05" | "13.10" | "13.11" | "china-13.11"
    )
}
