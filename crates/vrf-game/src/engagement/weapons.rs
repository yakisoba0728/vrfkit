#![forbid(unsafe_code)]

//! Deadeye subequippables. The weapon and participant evidence may arrive
//! in a later packet at the same millisecond. Flush on time boundaries.
pub use crate::counters::Position;
use crate::{
    classes::{self, Agent, Category, Class, Slot},
    counters::{Origin, Stream},
    health::{Evidence, EvidenceKind, EvidenceValue},
    identity::spawn_slot,
    projection,
};
use vrf_decode::{Routes, wire::aliases};
use vrf_engine::{ReplayEvent, ReplayRecords, ReplaySummary};
use vrf_records::FxHashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite replay frame time")]
    Clock,
    #[error("unmeasured weapon branch")]
    Unsupported,
    #[error("missing, repeated or inconsistent weapon observations")]
    Incomplete,
    #[error("invalid Subequippable property")]
    Property(#[from] aliases::Error),
    #[error("missing or conflicting ability or weapon actor")]
    Actor,
    #[error("missing or conflicting Owner or Instigator evidence")]
    Participants,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SharedReference {
    pub net_guid: u32,
    pub ability_row: u64,
    pub weapon_row: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Weapon {
    pub actor_net_guid: u32,
    pub class: &'static Class,
    pub opened_actor_ordinal: u64,
    pub opened_packet: u32,
    pub pawn_opened_actor_ordinal: u64,
    pub owner: SharedReference,
    pub instigator: SharedReference,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Write {
    pub position: Position,
    pub ability_class: &'static Class,
    pub weapon: Option<Weapon>,
}
impl Write {
    pub fn opened_later(&self) -> bool {
        self.weapon
            .is_some_and(|g| g.opened_packet > self.position.source.packet_id)
    }
}
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History(Vec<Write>);
impl History {
    pub fn writes(&self) -> &[Write] {
        &self.0
    }
    pub fn latest_at(&self, ability: u32, component: u32, packet: u32) -> Option<&Write> {
        let n = self
            .0
            .partition_point(|w| w.position.source.packet_id <= packet);
        self.0[..n].iter().rfind(|w| {
            let s = w.position.source;
            (s.actor_net_guid, s.object_net_guid) == (ability, Some(component))
        })
    }
}
fn class(path: &str) -> Option<&'static Class> {
    let entry = classes::lookup(path)?;
    let skill = entry.ability?;
    if skill.agent != Agent::Deadeye
        || !matches!(skill.slot, Slot::Ability1 | Slot::Ultimate)
        || !matches!(entry.category, Category::Ability | Category::AbilityWeapon)
    {
        return None;
    }
    Some(entry)
}

#[derive(Default)]
pub struct Builder {
    stream: Stream,
    spawn: u32,
    decoder: Option<aliases::Decoder>,
    ms: Option<u32>,
    references: FxHashMap<(u32, EvidenceKind), Evidence>,
    queued: Vec<(Position, u32)>,
    history: History,
    error: Option<Error>,
}
history!(Routes::NONE);

impl Builder {
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            if let Some(branch) =
                projection::enter(&mut self.stream.branch, event, Error::Incomplete)?
            {
                self.spawn =
                    spawn_slot(vrf_decode::measured_version(branch).ok_or(Error::Unsupported)?);
                self.decoder = aliases::Decoder::for_branch(branch);
            }
            if let ReplayEvent::Records(rows) = event {
                self.packet(*rows)?
            }
            Ok(())
        })
    }
    fn packet(&mut self, rows: ReplayRecords<'_>) -> Result<(), Error> {
        let mut times = rows
            .fields
            .iter()
            .map(|f| f.time_ms)
            .chain(rows.actors.iter().map(|a| a.time_ms));
        if let Some(t) = times.next() {
            if times.any(|ms| ms != t) {
                return Err(Error::Incomplete);
            }
            if self.ms != Some(t) {
                self.flush()?;
                self.ms = Some(t)
            }
        }
        let start = self.stream.record(rows).ok_or(Error::Incomplete)?;
        let decoder = self.decoder.ok_or(Error::Unsupported)?;
        let actors = &self.stream.actors;
        for (i, row) in rows.fields.iter().enumerate() {
            let ordinal = start + i as u64;
            if let Some(value) = decoder.subequippable(rows.schema, row) {
                let guid = value?;
                let entry = actors.class_at(row).and_then(class).ok_or(Error::Actor)?;
                if entry.category != Category::Ability {
                    return Err(Error::Actor);
                }
                self.queued.push((Position::new(row, ordinal), guid));
            } else if let Some(write) =
                Evidence::capture(actors, self.spawn, row, rows.schema, ordinal, |k, path| {
                    matches!(k, EvidenceKind::Owner | EvidenceKind::Instigator)
                        && class(path).is_some()
                })
            {
                self.references
                    .insert((row.actor_net_guid, write.kind), write);
            }
        }
        Ok(())
    }
    fn shared(&self, at: Position, gun: u32, role: EvidenceKind) -> Result<SharedReference, Error> {
        let ability = at.source.actor_net_guid;
        let get = |actor| {
            let e = self.references.get(&(actor, role))?;
            let EvidenceValue::Reference(id) = e.value? else {
                return None;
            };
            (e.source.time_ms <= at.source.time_ms && ![0, ability, gun].contains(&id))
                .then_some((id, e.row_ordinal))
        };
        let (net_guid, ability_row) = get(ability).ok_or(Error::Participants)?;
        let (other, weapon_row) = get(gun).ok_or(Error::Participants)?;
        if net_guid != other {
            return Err(Error::Participants);
        }
        Ok(SharedReference {
            net_guid,
            ability_row,
            weapon_row,
        })
    }

    fn weapon(&self, at: Position, id: u32, ability: &Class) -> Result<Weapon, Error> {
        let actors = &self.stream.actors;
        let gun = actors.get(id).ok_or(Error::Actor)?;
        let class = class(&gun.class).ok_or(Error::Actor)?;
        if class.category != Category::AbilityWeapon
            || class.ability != ability.ability
            || gun.opened.time != at.source.time_ms
            || gun
                .closed
                .is_some_and(|end| end.packet < at.source.packet_id)
        {
            return Err(Error::Actor);
        }
        let owner = self.shared(at, id, EvidenceKind::Owner)?;
        let instigator = self.shared(at, id, EvidenceKind::Instigator)?;
        if owner.net_guid != instigator.net_guid {
            return Err(Error::Participants);
        }
        let pawn = actors
            .get(owner.net_guid)
            .filter(|p| {
                p.closed.is_none()
                    && p.opened.time <= at.source.time_ms
                    && p.class.as_ref() == Agent::Deadeye.character_class()
            })
            .ok_or(Error::Participants)?;
        Ok(Weapon {
            actor_net_guid: id,
            class,
            opened_actor_ordinal: gun.opened.ordinal,
            opened_packet: gun.opened.packet,
            pawn_opened_actor_ordinal: pawn.opened.ordinal,
            owner,
            instigator,
        })
    }

    fn flush(&mut self) -> Result<(), Error> {
        for &(position, id) in &self.queued {
            let actor = self
                .stream
                .actors
                .get(position.source.actor_net_guid)
                .ok_or(Error::Actor)?;
            let ability_class = class(&actor.class).ok_or(Error::Actor)?;
            let weapon = (id != 0)
                .then(|| self.weapon(position, id, ability_class))
                .transpose()?;
            self.history.0.push(Write {
                position,
                ability_class,
                weapon,
            });
        }
        self.queued.clear();
        Ok(())
    }
    pub fn finish(mut self, replay: &ReplaySummary) -> Result<History, Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        if !self.stream.complete(replay, Origin::FirstWrite) {
            return Err(Error::Incomplete);
        }
        self.flush()?;
        let actors = &self.stream.actors;
        for write in &self.history.0 {
            if !actors.consistent(write.position.source) {
                return Err(Error::Actor);
            }
            if let Some(w) = write.weapon {
                actors.get(w.actor_net_guid).ok_or(Error::Actor)?;
                actors.get(w.owner.net_guid).ok_or(Error::Actor)?;
            }
        }
        Ok(self.history)
    }
}
