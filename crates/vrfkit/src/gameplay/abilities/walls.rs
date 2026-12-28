//! Ordered wall transform calls and independent sparse path updates.
//!
//! The Q wall's anchors and X wall's live chunks have different receivers.
//! Point positions never double as hit, stop, visibility or activation evidence.
//! Select with [`crate::gameplay::review::Selection::walls`].

mod paths;
mod points;
#[cfg(test)]
mod tests;

use super::lineage::Lifetime;
use crate::{
    FieldRecord, ReplayRecords,
    gameplay::{actors::Actors, counters::Position},
};
use std::collections::BTreeMap;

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
    /// Only the matching live no-collision projectile at the call.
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
    /// Positive omitted-component branch only. A facing is unproved.
    #[must_use]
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
    /// A chunk reference can be zero or lack a live, class-matched target.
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
    /// Only members sent by this update, in wire order.
    pub edits: Vec<Sample>,
    /// Resize first, retaining prior witnesses only for surviving indices.
    pub slots: Vec<Option<Sample>>,
}

impl Window {
    pub fn live_chunks(&self) -> impl Iterator<Item = &Sample> {
        self.slots
            .iter()
            .flatten()
            .filter(|s| matches!(&s.value,Value::Chunk{target:Some(t),..} if t.includes(self.at)))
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
            .filter(move |p| p.lifetime.actor == actor)
    }

    pub fn paths(&self, actor: u32) -> impl Iterator<Item = &Window> {
        self.windows
            .iter()
            .filter(move |p| p.lifetime.actor == actor)
    }

    /// Adjacent, uninterrupted calls with nonzero horizontal displacement.
    pub fn segments(&self) -> impl Iterator<Item = (&Point, &Point)> {
        self.points.iter().filter_map(|p| {
            let row = p.previous_row?;
            let i = self
                .points
                .binary_search_by_key(&row, |a| a.first.field_row_ordinal)
                .ok()?;
            let prev = &self.points[i];
            (prev.lifetime == p.lifetime && prev.translation[..2] != p.translation[..2])
                .then_some((prev, p))
        })
    }
}

#[derive(Default)]
pub(in crate::gameplay) struct Builder {
    channels: BTreeMap<u32, u32>,
    calls: Vec<points::Call>,
    patches: Vec<Result<Window, Refusal>>,
    arrays: vrf_decode::StructArrayDecoder,
}

fn reject(first: Position, len: usize, issue: Issue) -> Refusal {
    Refusal {
        first,
        last_row: first.field_row_ordinal + len.saturating_sub(1) as u64,
        issue,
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
        for row in batch.actors {
            if row.event == "open"
                && row.class_path.as_deref().is_some_and(|p| {
                    Wall::class(p).is_some()
                        || Path::class(p).is_some()
                        || matches!(p, paths::CHUNK | points::PROJECTILE)
                })
            {
                self.channels
                    .entry(row.actor_net_guid)
                    .or_insert(row.channel_index);
            }
        }
        self.calls(actors, batch, first, version);
        self.patches(actors, batch, first, version);
    }

    pub fn finish(self, actors: &Actors) -> History {
        let mut history = History::default();
        history.fold_points(self.calls, actors, &self.channels);
        history.fold_paths(self.patches, actors, &self.channels);
        history.rejected.sort_by_key(|r| r.first.field_row_ordinal);
        history
    }
}

fn live(
    actors: &Actors,
    channels: &BTreeMap<u32, u32>,
    id: u32,
    at: Position,
    path: &str,
) -> Option<Lifetime> {
    let life = Lifetime::read(actors, id, *channels.get(&id)?)?;
    (life.includes(at) && life.path.as_ref() == path).then_some(life)
}
