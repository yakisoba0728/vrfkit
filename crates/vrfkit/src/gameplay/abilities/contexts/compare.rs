//! All position comparisons use the same binary32 coordinates as the
//! exported actor openings. No tolerance, nearest point or clock tiebreak.

use super::super::{FVector, History as Casts, Update, loadout::Loadout};
use super::{
    Candidate, Change, Counts, Evidence, Group, History, Key, Link, Observation, Opening, Reason,
    View, effects, health,
};
use crate::gameplay::actors::Actors;
use std::{collections::BTreeMap, sync::Arc};

const WINDOW_MS: u32 = 20_000;

// Compare finite coordinates exactly. Give the two representations of
// zero the same key, and exclude an all-zero or incomplete spawn.
type Point = [u32; 3];

fn point(position: [Option<f32>; 3]) -> Option<Point> {
    let [Some(x), Some(y), Some(z)] = position else {
        return None;
    };
    let p = [x, y, z];
    (p != [0.; 3] && p.iter().all(|f| f.is_finite()))
        .then(|| p.map(|f| if f == 0. { 0 } else { f.to_bits() }))
}

fn quantize(location: FVector) -> Option<Point> {
    point([location.x, location.y, location.z].map(|f| {
        // Round halves away from zero before narrowing to the actor format.
        let tenths = (f.abs() * 10. + 0.5).floor();
        (f.abs() <= 1e37).then_some((tenths / 10.).copysign(f) as f32)
    }))
}

fn precedes(update: &Update, change: &Change) -> bool {
    update.fields.end <= change.row_ordinal
        && update.source.time_ms <= change.source.time_ms
        && update.source.packet_id <= change.source.packet_id
}

type Positions = BTreeMap<(u32, Point), Arc<[Candidate]>>;

// A spawn can recur for many distinct context keys. Store the observations
// only once per source and point, sharing them across the corresponding groups.
fn positions(casts: &Casts) -> Positions {
    let mut points = BTreeMap::<_, BTreeMap<_, Candidate>>::new();
    for (i, frame) in casts.frames.iter().enumerate() {
        let cast = &casts.casts[frame.cast];
        let first = &casts.updates[casts.frames[cast.first].update].source;
        for (j, location) in frame.values.locations.iter().enumerate() {
            let Some(p) = quantize(location.value) else {
                continue;
            };
            let entries = points.entry((first.actor_net_guid, p)).or_default();
            let item = entries.entry((frame.cast, j)).or_insert_with(|| Candidate {
                cast: frame.cast,
                location: j,
                first_cast_ms: first.time_ms,
                retained: false,
                observations: Vec::new(),
            });
            item.retained = i == cast.last;
            if item
                .observations
                .last()
                .is_none_or(|o| o.row_ordinal != location.ordinal)
            {
                item.observations.push(Observation {
                    frame: i,
                    row_ordinal: location.ordinal,
                });
            }
        }
    }
    points
        .into_iter()
        .map(|(key, entries)| (key, entries.into_values().collect()))
        .collect()
}

pub(super) fn candidates(
    points: &[Candidate],
    opening: Option<Opening>,
    view: View,
) -> impl Iterator<Item = &Candidate> {
    points.iter().filter(move |p| {
        (view == View::All || p.retained)
            && opening.is_some_and(|o| p.first_cast_ms.abs_diff(o.time_ms) <= WINDOW_MS)
    })
}

struct Index<'a> {
    casts: &'a Casts,
    actors: &'a Actors,
    loadout: &'a Loadout,
    data: &'a Evidence,
}

impl Index<'_> {
    fn opening(&self, id: u32) -> Option<Opening> {
        let stamp = self.actors.get(id)?.opened;
        Some(Opening {
            actor_row_ordinal: stamp.ordinal,
            time_ms: stamp.time,
            packet_id: stamp.packet,
            position: *self.data.spawns.get(&id)?,
        })
    }

    fn round(&self, time: u32) -> Option<u32> {
        let starts = self.casts.rounds();
        let end = starts.partition_point(|r| r.time_ms <= time);
        starts[..end].last().map(|s| s.round_number)
    }

    fn first(&self, cast: usize) -> &Update {
        let first = &self.casts.frames[self.casts.casts[cast].first];
        &self.casts.updates[first.update]
    }

    fn observed(&self, point: &Candidate, view: View, first: &Change) -> bool {
        let preceding = |o: &Observation| {
            let i = self.casts.frames[o.frame].update;
            precedes(&self.casts.updates[i], first)
        };
        match view {
            View::Final => point.observations.last().is_some_and(preceding),
            View::All => point.observations.iter().any(preceding),
        }
    }

    fn owner(&self, key: Key, first: &Change) -> Option<u64> {
        let owners = self.data.owners.get(&key.associated_net_guid)?;
        let end = owners.partition_point(|e| e.row_ordinal < first.row_ordinal);
        let e = owners[..end].last()?;
        (e.source.packet_id <= first.source.packet_id
            && e.source.time_ms <= first.source.time_ms
            && e.value == Some(health::EvidenceValue::Reference(key.source_net_guid)))
        .then_some(e.row_ordinal)
    }

    fn link(
        &self,
        key: Key,
        changes: &[Change],
        opening: Option<Opening>,
        points: &[Candidate],
        view: View,
        counts: &mut Counts,
    ) -> Result<Link, Reason> {
        let open = opening.ok_or(Reason::UnresolvedActor)?;
        if self.actors.get(key.source_net_guid).is_none()
            || self.actors.get(key.associated_net_guid).is_none()
        {
            return Err(Reason::UnresolvedActor);
        }
        let actor = self
            .actors
            .get(key.causer_net_guid)
            .ok_or(Reason::UnresolvedActor)?;
        if changes.iter().any(|e| {
            e.source.time_ms < open.time_ms
                || actor.closed.is_some_and(|c| c.time < e.source.time_ms)
        }) {
            return Err(Reason::OutsideActorInterval);
        }
        let mut matches = candidates(points, opening, view);
        let point = matches.next().ok_or(Reason::UnmatchedLocation)?;
        let first = &changes[0];
        let cast = point.cast;
        let mut location_preceding = self.observed(point, view, first);
        let mut repeated = false;
        for other in matches {
            if other.cast != cast {
                return Err(Reason::MultipleCasts);
            }
            repeated = true;
            location_preceding |= self.observed(other, view, first);
        }
        let frame = &self.casts.frames[self.casts.casts[cast].last];
        let round = self.round(open.time_ms).ok_or(Reason::RoundDisagreement)?;
        if u32::try_from(frame.values.round.value) != Ok(round)
            || changes
                .iter()
                .any(|e| self.round(e.source.time_ms) != Some(round))
        {
            return Err(Reason::RoundDisagreement);
        }
        let owner_row_ordinal = self.owner(key, first).ok_or(Reason::OwnerUnverified)?;
        let inventory = self
            .loadout
            .find(
                key.source_net_guid,
                key.associated_net_guid,
                Some(frame.values.slot.value),
                first.row_ordinal,
                first.source,
            )
            .ok_or(Reason::InventoryUnverified)?;
        let link = Link {
            cast,
            owner_row_ordinal,
            inventory,
            active_by_packet: changes.iter().all(|c| actor.active(c.source)),
            cast_preceding: precedes(self.first(cast), first),
            location_preceding,
        };
        counts.unique_position += u64::from(!repeated);
        counts.repeated_position += u64::from(repeated);
        counts.previously_observed += u64::from(link.observed_before());
        Ok(link)
    }
}

impl Evidence {
    pub(super) fn compare(
        mut self,
        abilities: Casts,
        effects: effects::History,
        actors: Actors,
        loadout: Loadout,
    ) -> History {
        let changes = std::mem::take(&mut self.changes);
        let mut groups = Vec::with_capacity(changes.len());
        let mut coverage = self.coverage;
        let lookup = positions(&abilities);
        let index = Index {
            casts: &abilities,
            actors: &actors,
            loadout: &loadout,
            data: &self,
        };
        for (key, records) in changes {
            let opening = index.opening(key.causer_net_guid);
            let positions = opening
                .and_then(|o| point(o.position))
                .and_then(|p| lookup.get(&(key.source_net_guid, p)))
                .cloned()
                .unwrap_or_default();
            let link = |view, counts: &mut Counts| {
                index.link(key, &records, opening, &positions, view, counts)
            };
            groups.push(Group {
                final_positions: link(View::Final, &mut coverage.final_positions),
                all_positions: link(View::All, &mut coverage.all_positions),
                key,
                changes: records,
                opening,
                positions,
            });
        }
        History {
            abilities,
            effects,
            coverage,
            groups,
        }
    }
}
