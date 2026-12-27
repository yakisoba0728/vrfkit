//! Deadeye's main-stream Subequippable writes. A gun can open after its
//! reference. Checks use the end of the contiguous millisecond, including
//! Owner and Instigator on both actors. All four must identify one actor.
//! A match does not imply a shot.
//!
//! Checkpoints have their own namespaces. Their explicit clears are
//! available separately through [`crate::wire::aliases`].

#[cfg(test)]
mod tests;

pub use super::counters::Position;
use super::{
    classes::{self, Agent, Category, Class, Slot},
    counters::{Origin, Stream},
    health::{Evidence, EvidenceKind, EvidenceValue},
};
use crate::{ReadError, ReadOptions, ReplayEvent, ReplayRecords, ReplaySummary, wire::aliases};
use std::collections::BTreeMap;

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

/// Matching non-null references, with both physical field ordinals.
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
    /// Opening of the Deadeye pawn shared by both Owner and Instigator pairs.
    pub pawn_opened_actor_ordinal: u64,
    pub owner: SharedReference,
    pub instigator: SharedReference,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Write {
    /// The source identifies both the ability actor and its component.
    pub position: Position,
    pub ability_class: &'static Class,
    /// `None` is a transmitted clear. A new reference can also replace
    /// an earlier weapon without an intervening clear.
    pub weapon: Option<Weapon>,
}

impl Write {
    /// Whether the target actor opened in a later packet of the same millisecond.
    #[must_use]
    pub fn opened_later(&self) -> bool {
        self.weapon
            .is_some_and(|w| w.opened_packet > self.position.source.packet_id)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History(Vec<Write>);

impl History {
    #[must_use]
    pub fn writes(&self) -> &[Write] {
        &self.0
    }

    /// Last write through the inclusive packet cutoff. The returned link
    /// can include later same-millisecond evidence. A clear remains a write.
    #[must_use]
    pub fn latest_at(&self, ability: u32, component: u32, packet: u32) -> Option<&Write> {
        let end = self
            .0
            .partition_point(|w| w.position.source.packet_id <= packet);
        self.0[..end].iter().rev().find(|w| {
            let source = w.position.source;
            source.actor_net_guid == ability && source.object_net_guid == Some(component)
        })
    }
}

/// Supply every reader event in physical order. No companion routes are needed.
#[derive(Default)]
pub struct Builder {
    stream: Stream,
    spawn: u32,
    time: Option<u32>,
    evidence: BTreeMap<(u32, EvidenceKind), Evidence>,
    pending: Vec<(Position, u32)>,
    history: History,
    error: Option<Error>,
}

fn class(path: &str) -> Option<&'static Class> {
    let c = classes::lookup(path)?;
    let a = c.ability?;
    (a.agent == Agent::Deadeye
        && matches!(a.slot, Slot::Ability1 | Slot::Ultimate)
        && matches!(c.category, Category::Ability | Category::AbilityWeapon))
    .then_some(c)
}

impl Builder {
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        checked_observation!(self, self.add(event))
    }

    fn add(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        match (&self.stream.branch, event) {
            (None, ReplayEvent::Metadata(metadata)) => {
                let branch = &metadata.header.replay_version.branch;
                let version = vrf_decode::measured_version(branch).ok_or(Error::Unsupported)?;
                self.spawn = super::identity::spawn_slot(version);
                self.stream.branch = Some(branch.clone());
                Ok(())
            }
            (Some(_), ReplayEvent::Records(batch)) => self.records(*batch),
            (Some(_), ReplayEvent::ContainerEvent(_) | ReplayEvent::Checkpoint(_)) => Ok(()),
            _ => Err(Error::Incomplete),
        }
    }

    fn records(&mut self, batch: ReplayRecords<'_>) -> Result<(), Error> {
        let time = batch
            .fields
            .first()
            .map(|r| r.time_ms)
            .or_else(|| batch.actors.first().map(|r| r.time_ms));
        if let Some(time) = time {
            if batch.fields.iter().any(|r| r.time_ms != time)
                || batch.actors.iter().any(|r| r.time_ms != time)
            {
                return Err(Error::Incomplete);
            }
            if self.time != Some(time) {
                self.flush()?;
                self.time = Some(time);
            }
        }
        let start = self.stream.record(batch).ok_or(Error::Incomplete)?;
        let decoder = self
            .stream
            .branch
            .as_deref()
            .and_then(aliases::Decoder::for_branch)
            .ok_or(Error::Unsupported)?;
        let actors = &self.stream.actors;
        for (i, row) in batch.fields.iter().enumerate() {
            let ordinal = start + i as u64;
            if let Some(id) = decoder.subequippable(batch.schema, row) {
                let id = id?;
                if actors
                    .class_at(row)
                    .and_then(class)
                    .is_none_or(|c| c.category != Category::Ability)
                {
                    return Err(Error::Actor);
                }
                self.pending.push((Position::new(row, ordinal), id));
            } else if let Some(e) =
                Evidence::capture(actors, self.spawn, row, batch.schema, ordinal, |k, path| {
                    matches!(k, EvidenceKind::Owner | EvidenceKind::Instigator)
                        && class(path).is_some()
                })
            {
                self.evidence.insert((row.actor_net_guid, e.kind), e);
            }
        }
        Ok(())
    }

    fn shared(&self, at: Position, gun: u32, kind: EvidenceKind) -> Result<SharedReference, Error> {
        let ability = at.source.actor_net_guid;
        let read = |id| {
            let e = self.evidence.get(&(id, kind))?;
            let EvidenceValue::Reference(value) = e.value? else {
                return None;
            };
            (e.source.time_ms <= at.source.time_ms
                && value != 0
                && value != ability
                && value != gun)
                .then_some((value, e.row_ordinal))
        };
        let (net_guid, ability_row) = read(ability).ok_or(Error::Participants)?;
        let (_, weapon_row) = read(gun)
            .filter(|&(v, _)| v == net_guid)
            .ok_or(Error::Participants)?;
        Ok(SharedReference {
            net_guid,
            ability_row,
            weapon_row,
        })
    }

    fn flush(&mut self) -> Result<(), Error> {
        let actors = &self.stream.actors;
        for &(position, id) in &self.pending {
            let source = position.source;
            let actor = actors.get(source.actor_net_guid).ok_or(Error::Actor)?;
            let ability_class = class(&actor.class).ok_or(Error::Actor)?;
            let weapon = if id == 0 {
                None
            } else {
                let gun = actors.get(id).ok_or(Error::Actor)?;
                let class = class(&gun.class).ok_or(Error::Actor)?;
                if class.category != Category::AbilityWeapon
                    || class.ability != ability_class.ability
                    || gun.opened.time != source.time_ms
                    || gun.closed.is_some_and(|end| end.packet < source.packet_id)
                {
                    return Err(Error::Actor);
                }
                let owner = self.shared(position, id, EvidenceKind::Owner)?;
                let instigator = self.shared(position, id, EvidenceKind::Instigator)?;
                if owner.net_guid != instigator.net_guid {
                    return Err(Error::Participants);
                }
                let pawn = actors
                    .get(owner.net_guid)
                    .filter(|p| {
                        p.class.as_ref() == Agent::Deadeye.character_class()
                            && p.opened.time <= source.time_ms
                            && p.closed.is_none()
                    })
                    .ok_or(Error::Participants)?;
                Some(Weapon {
                    actor_net_guid: id,
                    pawn_opened_actor_ordinal: pawn.opened.ordinal,
                    class,
                    opened_actor_ordinal: gun.opened.ordinal,
                    opened_packet: gun.opened.packet,
                    owner,
                    instigator,
                })
            };
            self.history.0.push(Write {
                position,
                ability_class,
                weapon,
            });
        }
        self.pending.clear();
        Ok(())
    }

    pub fn finish(mut self, replay: &ReplaySummary) -> Result<History, Error> {
        super::check_clock(self.error, replay.non_finite_frame_times, Error::Clock)?;
        if !self.stream.complete(replay, Origin::FirstWrite) {
            return Err(Error::Incomplete);
        }
        self.flush()?;
        let actors = &self.stream.actors;
        if self.history.0.iter().any(|w| {
            !actors.consistent(w.position.source)
                || w.weapon.is_some_and(|g| {
                    actors.get(g.actor_net_guid).is_none() || actors.get(g.owner.net_guid).is_none()
                })
        }) {
            return Err(Error::Actor);
        }
        Ok(self.history)
    }
}

pub fn read_path(
    path: impl AsRef<std::path::Path>,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    super::read_history(
        path,
        ReadOptions::default(),
        Builder::observe,
        Builder::finish,
    )
}
