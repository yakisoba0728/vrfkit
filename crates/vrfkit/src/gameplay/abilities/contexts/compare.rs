//! All position comparisons use the same binary32 coordinates as the
//! exported actor openings. No tolerance, nearest point or clock tiebreak.

use super::super::{FVector, History as Casts, Update, loadout::Loadout};
use super::{
    Candidate, Change, Comparison, Controlled, Counts, Evidence, Group, History, Key, Link,
    Observation, Opening, Reason, View, effects, health, sources,
};
use crate::gameplay::actors::Actors;
use std::{collections::BTreeMap, sync::Arc};

const WINDOW_MS: u32 = 20_000;

// Compare finite coordinates exactly. Give the two representations of
// zero the same key, and exclude an all-zero or incomplete spawn.
type Point = [u32; 3];

pub(in crate::gameplay::abilities) fn point(position: [Option<f32>; 3]) -> Option<Point> {
    let [Some(x), Some(y), Some(z)] = position else {
        return None;
    };
    let p = [x, y, z];
    (p != [0.; 3] && p.iter().all(|f| f.is_finite()))
        .then(|| p.map(|f| if f == 0. { 0 } else { f.to_bits() }))
}

pub(in crate::gameplay::abilities) fn quantize(location: FVector) -> Option<Point> {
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
    opened_ms: Option<u32>,
    view: View,
) -> impl Iterator<Item = &Candidate> {
    points.iter().filter(move |p| {
        (view == View::All || p.retained)
            && opened_ms.is_some_and(|ms| p.first_cast_ms.abs_diff(ms) <= WINDOW_MS)
    })
}

#[derive(Clone, Copy)]
struct Context<'a> {
    key: Key,
    changes: &'a [Change],
    opening: Option<Opening>,
}

#[derive(Clone, Copy)]
struct Form<'a> {
    body: health::Body,
    possession: &'a super::Possession,
    owner_row_ordinal: u64,
    inventory: super::Slot,
}

struct Index<'a> {
    lookup: Positions,
    casts: &'a Casts,
    actors: &'a Actors,
    loadout: &'a Loadout,
    data: &'a Evidence,
    prior: health::Prior<'a>,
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

    fn owner(&self, key: Key, first: &Change) -> Option<(u32, u64)> {
        self.prior.reference(
            key.associated_net_guid,
            health::EvidenceKind::Owner,
            first.source,
        )
    }

    fn controlled(&self, context: Context<'_>) -> Option<Controlled> {
        let key = context.key;
        let first = &context.changes[0];
        let (id, owner_row_ordinal) = self.owner(key, first)?;
        let at = first.source;
        if [
            key.source_net_guid,
            key.causer_net_guid,
            key.associated_net_guid,
        ]
        .contains(&id)
            || !self.actors.get(key.associated_net_guid)?.active(at)
        {
            return None;
        }
        let expected = sources::original(&self.actors.get(id)?.class)?;
        let (body, possession) = sources::controlled(self.actors, &self.prior, id, at, expected)?;
        if body.character_net_guid != key.source_net_guid {
            return None;
        }
        let inventory =
            self.loadout
                .find(id, key.associated_net_guid, None, first.row_ordinal, at)?;
        let proof = Some(Form {
            body,
            possession: &possession,
            owner_row_ordinal,
            inventory,
        });
        Some(Controlled {
            source: self.compare(context, key.source_net_guid, proof),
            form: self.compare(context, id, proof),
            body,
            possession,
            owner_row_ordinal,
            inventory,
        })
    }

    fn compare(&self, context: Context<'_>, reporter: u32, form: Option<Form<'_>>) -> Comparison {
        let positions = context
            .opening
            .and_then(|o| point(o.position))
            .and_then(|p| self.lookup.get(&(reporter, p)))
            .cloned()
            .unwrap_or_default();
        let link = |view| self.link(context, &positions, view, form);
        Comparison {
            reporter_net_guid: reporter,
            opened_ms: context.opening.map(|o| o.time_ms),
            final_positions: link(View::Final),
            all_positions: link(View::All),
            positions,
        }
    }

    fn ownership(
        &self,
        key: Key,
        first: &Change,
        cast: usize,
        form: Option<Form<'_>>,
    ) -> Result<(u64, super::Slot), Reason> {
        let slot = self.casts.frames[self.casts.casts[cast].last]
            .values
            .slot
            .value;
        if let Some(proof) = form {
            if proof.inventory.slot != slot {
                return Err(Reason::InventoryUnverified);
            }
            // Confirm the same reciprocal body at every frame. The form's
            // own reports must also preserve its controller.
            for frame in self.casts.cast_frames(cast) {
                let update = &self.casts.updates[frame.update];
                let same_body = frame.source.is_some_and(|b| {
                    b.character_net_guid == key.source_net_guid
                        && b.player_state_net_guid == proof.body.player_state_net_guid
                });
                let same_owner = update.source.actor_net_guid == key.source_net_guid
                    || update.possession.as_ref().is_some_and(|p| {
                        p.pawn_net_guid == proof.possession.pawn_net_guid
                            && p.shared_owner.controller_net_guid
                                == proof.possession.shared_owner.controller_net_guid
                    });
                if !same_body || !same_owner {
                    return Err(Reason::PossessionDisagreement);
                }
            }
            return Ok((proof.owner_row_ordinal, proof.inventory));
        }
        let (_, owner) = self
            .owner(key, first)
            .filter(|&(id, _)| id == key.source_net_guid)
            .ok_or(Reason::OwnerUnverified)?;
        self.loadout
            .find(
                key.source_net_guid,
                key.associated_net_guid,
                Some(slot),
                first.row_ordinal,
                first.source,
            )
            .map(|inventory| (owner, inventory))
            .ok_or(Reason::InventoryUnverified)
    }

    fn link(
        &self,
        context: Context<'_>,
        points: &[Candidate],
        view: View,
        form: Option<Form<'_>>,
    ) -> Result<Link, Reason> {
        let Context {
            key,
            changes,
            opening,
        } = context;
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
        let mut matches = candidates(points, Some(open.time_ms), view);
        let point = matches.next().ok_or(Reason::UnmatchedLocation)?;
        let first = &changes[0];
        let cast = point.cast;
        let mut location_preceding = self.observed(point, view, first);
        for other in matches {
            if other.cast != cast {
                return Err(Reason::MultipleCasts);
            }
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
        let (owner_row_ordinal, inventory) = self.ownership(key, first, cast, form)?;
        Ok(Link {
            cast,
            owner_row_ordinal,
            inventory,
            active_by_packet: changes.iter().all(|c| actor.active(c.source)),
            cast_preceding: precedes(self.first(cast), first),
            location_preceding,
        })
    }
}

impl Counts {
    fn observe(&mut self, g: &Group, view: View) {
        if let Ok(link) = g.direct.result(view) {
            let repeated = g.direct.candidates(view).nth(1).is_some();
            self.unique_position += u64::from(!repeated);
            self.repeated_position += u64::from(repeated);
            self.previously_observed += u64::from(link.observed_before());
        }
        if let Some(controlled) = g.controlled_owner() {
            let source = controlled.source.result(view).is_ok();
            let form = controlled.form.result(view).is_ok();
            self.reported_by_source += u64::from(source);
            self.reported_by_form += u64::from(form);
            self.reported_by_both += u64::from(source && form);
        }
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
        // Visit keys in first-change order. References from a later group
        // cannot supply a missing owner, controller or reciprocal body.
        let mut writes = abilities
            .health
            .evidence()
            .iter()
            .filter(|e| {
                matches!(
                    e.kind,
                    health::EvidenceKind::PlayerState | health::EvidenceKind::SpawnedCharacter
                )
            })
            .chain(&self.owners)
            .collect::<Vec<_>>();
        writes.sort_unstable_by_key(|e| e.row_ordinal);
        let mut writes = writes.into_iter().peekable();
        let mut index = Index {
            lookup: positions(&abilities),
            casts: &abilities,
            actors: &actors,
            loadout: &loadout,
            data: &self,
            prior: health::Prior::new(&actors),
        };
        for (key, records) in changes {
            while let Some(e) = writes.next_if(|e| e.row_ordinal < records[0].row_ordinal) {
                index.prior.insert(e);
            }
            let opening = index.opening(key.causer_net_guid);
            let context = Context {
                key,
                changes: &records,
                opening,
            };
            let group = Group {
                controlled: index.controlled(context).map(Box::new),
                direct: index.compare(context, key.source_net_guid, None),
                key,
                changes: records,
                opening,
            };
            coverage.controlled_owners += u64::from(group.controlled.is_some());
            coverage.final_positions.observe(&group, View::Final);
            coverage.all_positions.observe(&group, View::All);
            groups.push(group);
        }
        History {
            abilities,
            effects,
            coverage,
            groups,
        }
    }
}
