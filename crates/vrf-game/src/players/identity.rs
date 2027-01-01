#![forbid(unsafe_code)]

//! PlayerState declarations and packet-boundary lifetimes. These joins use
//! physical packet order, independent of frame clock regressions.
use crate::{ActorReference, groups::PLAYER};
use std::{collections::BTreeSet, sync::Arc};
use thiserror::Error;
use vrf_engine::ReplayRecords;
use vrf_records::{ActorRecord, FieldRecord, FxHashMap, MovementProvenance, MovementRecord};

pub(crate) const SPAWN_CHECKSUM: u32 = 1_413_303_948;
pub(crate) fn spawn_slot(version: &str) -> u32 {
    match version {
        "11.06" | "11.07" | "11.08" | "11.09" | "11.10" => 210,
        "11.11" | "12.00" | "12.01" | "12.02" | "12.03" | "12.04" | "12.05" => 195,
        _ => 198,
    }
}

#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum IdentityError {
    #[error("SpawnedCharacter has an unsupported declaration or references its own state")]
    FieldIdentity,
    #[error("SpawnedCharacter lacks one unambiguous u32 integer overlay")]
    FieldValue,
    #[error("SpawnedCharacter raw bits do not exactly encode its typed GUID")]
    FieldRawValue,
    #[error("identity packet contains a row from a different packet")]
    PacketMismatch,
    #[error("identity packets must be observed once in strictly increasing order")]
    PacketOrder,
    #[error("actor lifecycle has an unsupported event or null actor")]
    ActorLifecycle,
    #[error("identity timeline is invalid after an earlier observation error")]
    InvalidTimeline,
    #[error("movement row does not have its exact aligned transport provenance")]
    MovementProvenance,
}

#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct SpawnedCharacterObservation<'a> {
    pub player_state_net_guid: u32,
    pub character: ActorReference,
    pub source: &'a FieldRecord,
}

pub(crate) fn checked_guid(row: &FieldRecord) -> Result<u32, IdentityError> {
    let id = row
        .value_i64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or(IdentityError::FieldValue)?;
    row.raw_bits
        .as_deref()
        .and_then(|raw| vrf_decode::replicated::net_guid(raw, row.bit_count).ok())
        .filter(|&raw| raw == id)
        .ok_or(IdentityError::FieldRawValue)
}

pub(crate) fn checked_unique(
    row: &FieldRecord,
) -> Option<vrf_decode::unique_net_id::RiotUniqueNetId<'_>> {
    let id = vrf_decode::unique_net_id::decode(row.raw_bits.as_deref()?, row.bit_count).ok()?;
    if !row.value.is_none() {
        let text = row
            .value_str()?
            .strip_prefix(r#"{"prefix":248,"type":"Riot","id":""#)?
            .strip_suffix(r#""}"#)?;
        if text != id.subject() {
            return None;
        }
    }
    Some(id)
}

#[inline]
pub fn spawned_character_observation(
    row: &FieldRecord,
) -> Result<Option<SpawnedCharacterObservation<'_>>, IdentityError> {
    if row.field_name.as_deref() != Some("SpawnedCharacter") {
        return Ok(None);
    }
    if row.actor_net_guid == 0
        || row.object_net_guid.is_some()
        || row.compatible_checksum != Some(SPAWN_CHECKSUM)
        || vrf_decode::canonical_group(&row.group_path) != PLAYER
    {
        return Err(IdentityError::FieldIdentity);
    }
    let net_guid = checked_guid(row)?;
    if net_guid == row.actor_net_guid {
        return Err(IdentityError::FieldIdentity);
    }
    Ok(Some(SpawnedCharacterObservation {
        player_state_net_guid: row.actor_net_guid,
        character: ActorReference { net_guid },
        source: row,
    }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum IdentityUnresolved {
    NoReference,
    UnobservedPacket,
    InvalidTimeline,
    Lifecycle,
    PreviousLifetime,
    ConcurrentChange,
}

#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct BodyIdentity<'a> {
    pub character_net_guid: u32,
    pub player_state_net_guid: u32,
    pub declaration: &'a FieldRecord,
    pub player_state_open: &'a ActorRecord,
    pub character_open: &'a ActorRecord,
}

#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum IdentityResolution<'a> {
    Null,
    Unresolved(IdentityUnresolved),
    Ambiguous { declarations: Vec<&'a FieldRecord> },
    Resolved(BodyIdentity<'a>),
}

#[derive(Debug)]
#[non_exhaustive]
pub struct MovementIdentity<'a> {
    pub movement: &'a MovementRecord,
    pub provenance: &'a MovementProvenance,
    pub identity: IdentityResolution<'a>,
}

#[derive(Debug)]
struct Life {
    first: ActorRecord,
    channel: u32,
    prior: Option<u32>,
    close: Option<u32>,
    conflict: Option<u32>,
}

impl Life {
    fn valid(&self, packet: u32) -> bool {
        [self.close, self.conflict]
            .into_iter()
            .flatten()
            .all(|p| p >= packet)
    }
}

#[derive(Default, Debug)]
struct History {
    lives: Vec<Life>,
    class: Option<Arc<str>>,
    end: Option<u32>,
    links: Option<Box<Links>>,
}

#[derive(Default, Debug)]
struct Links {
    // A GUID can appear in either role. Keep the uncommon links only on
    // actors that participate in SpawnedCharacter declarations.
    declarations: Vec<FieldRecord>,
    claimants: BTreeSet<u32>,
    last_claim: Option<u32>,
}

impl History {
    fn declarations(&self) -> &[FieldRecord] {
        self.links.as_ref().map_or(&[], |links| &links.declarations)
    }

    #[inline]
    fn before(&self, packet: u32) -> Option<&Life> {
        prior(&self.lives, packet, |l| l.first.packet_id)
    }
}

#[derive(Default, Debug)]
pub struct MainIdentityTimeline {
    actors: FxHashMap<u32, History>,
    channels: FxHashMap<u32, u32>,
    packet: Option<u32>,
    last_write: Option<u32>,
    last_actor: Option<u32>,
    invalid: bool,
}

fn prior<T>(entries: &[T], packet: u32, key: impl Fn(&T) -> u32) -> Option<&T> {
    let last = entries.last()?;
    if key(last) < packet {
        return Some(last);
    }
    entries[..entries.partition_point(|entry| key(entry) < packet)].last()
}

impl MainIdentityTimeline {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn observe_records(&mut self, rows: &ReplayRecords<'_>) -> Result<(), IdentityError> {
        let id = rows
            .fields
            .first()
            .map(|r| r.packet_id)
            .or_else(|| rows.actors.first().map(|r| r.packet_id))
            .or_else(|| rows.movement.first().map(|r| r.packet_id));
        match id {
            Some(packet) if rows.movement.iter().any(|r| r.packet_id != packet) => {
                self.invalid = true;
                Err(IdentityError::PacketMismatch)
            }
            Some(packet) => self.observe_packet(packet, rows.actors, rows.fields),
            None if self.invalid => Err(IdentityError::InvalidTimeline),
            None => Ok(()),
        }
    }

    pub fn observe_packet(
        &mut self,
        packet: u32,
        actors: &[ActorRecord],
        fields: &[FieldRecord],
    ) -> Result<(), IdentityError> {
        use IdentityError::*;
        if self.invalid {
            return Err(InvalidTimeline);
        }
        self.invalid = true;
        if self.packet.is_some_and(|prev| prev >= packet) {
            return Err(PacketOrder);
        }
        if actors.iter().any(|r| r.packet_id != packet)
            || fields.iter().any(|r| r.packet_id != packet)
        {
            return Err(PacketMismatch);
        }
        if actors
            .iter()
            .any(|r| r.actor_net_guid == 0 || !matches!(r.event, "open" | "close" | "dormant"))
        {
            return Err(ActorLifecycle);
        }
        for row in fields {
            if let Some(write) = spawned_character_observation(row)? {
                let body = write.character.net_guid;
                if body != 0 {
                    let links = self.links(body);
                    links.claimants.insert(write.player_state_net_guid);
                    links.last_claim = Some(packet);
                }
                self.links(write.player_state_net_guid)
                    .declarations
                    .push(row.clone());
                self.last_write = Some(packet);
            }
        }
        if !actors.is_empty() {
            self.last_actor = Some(packet);
        }
        for row in actors {
            match row.event {
                "open" => self.open(row),
                "dormant" => self.release(row.channel_index, row.actor_net_guid),
                _ => self.close(row.actor_net_guid, packet),
            }
        }
        self.packet = Some(packet);
        self.invalid = false;
        Ok(())
    }

    fn release(&mut self, channel: u32, actor: u32) {
        if self.channels.get(&channel) == Some(&actor) {
            self.channels.remove(&channel);
        }
    }

    fn close(&mut self, actor: u32, packet: u32) {
        let history = self.actors.entry(actor).or_default();
        history.end = Some(packet);
        if let Some(life) = history.lives.last_mut().filter(|l| l.close.is_none()) {
            life.close = Some(packet);
            let channel = life.channel;
            if life.conflict.is_some() {
                self.channels.retain(|_, id| *id != actor);
            } else {
                self.release(channel, actor);
            }
        }
    }

    fn open(&mut self, row: &ActorRecord) {
        let (actor, channel, packet) = (row.actor_net_guid, row.channel_index, row.packet_id);
        if let Some(&old) = self.channels.get(&channel).filter(|&&old| old != actor) {
            self.close(old, packet);
        }
        let history = self.actors.entry(actor).or_default();
        if let Some(life) = history.lives.last_mut().filter(|l| l.close.is_none()) {
            if let Some(class) = &row.class_path {
                if history.class.get_or_insert_with(|| class.clone()) != class {
                    life.conflict.get_or_insert(packet);
                }
            }
            if self.channels.get(&life.channel) == Some(&actor) {
                life.conflict.get_or_insert(packet);
            }
            life.channel = channel;
        } else {
            history.class.clone_from(&row.class_path);
            if history.lives.is_empty() {
                history.lives.reserve_exact(1);
            }
            history.lives.push(Life {
                first: row.clone(),
                channel,
                close: None,
                prior: history.end,
                conflict: None,
            });
        }
        self.channels.insert(channel, actor);
    }

    fn links(&mut self, actor: u32) -> &mut Links {
        self.actors
            .entry(actor)
            .or_default()
            .links
            .get_or_insert_default()
    }

    /// Resolve only evidence strictly before the requested packet.
    pub fn resolve_before_packet(
        &self,
        character: ActorReference,
        packet: u32,
    ) -> IdentityResolution<'_> {
        use IdentityResolution::*;
        use IdentityUnresolved::*;
        let guid = character.net_guid;
        if guid == 0 {
            return Null;
        }
        if self.invalid {
            return Unresolved(InvalidTimeline);
        }
        if self.packet.is_none_or(|p| p.saturating_add(1) < packet) {
            return Unresolved(UnobservedPacket);
        }
        let Some(history) = self.actors.get(&guid) else {
            return Unresolved(NoReference);
        };
        let Some(claims) = history.links.as_ref() else {
            return Unresolved(NoReference);
        };
        let body = history.before(packet);
        let mut reason = NoReference;
        let mut candidate = None;
        let mut ambiguous = Vec::new();
        // A state's most recent write can name a different body. Resolve the
        // full state history before accepting the reverse link. BTreeSet
        // iteration preserves GUID order for ambiguous declarations.
        for state in &claims.claimants {
            let history = &self.actors[state];
            let Some(row) = prior(history.declarations(), packet, |r| r.packet_id)
                .filter(|r| r.value_i64() == Some(guid.into()))
            else {
                continue;
            };
            let state = history.before(packet);
            if state.and_then(|l| l.close).is_some_and(|end| end < packet) {
                if reason == NoReference {
                    reason = Lifecycle;
                }
                continue;
            }
            if [state, body]
                .into_iter()
                .flatten()
                .any(|life| life.prior.is_some_and(|end| row.packet_id < end))
            {
                reason = PreviousLifetime;
                continue;
            }
            if let Some((first, _)) = candidate {
                if ambiguous.is_empty() {
                    ambiguous.push(first);
                }
                ambiguous.push(row);
            } else {
                candidate = Some((row, state));
            }
        }
        if !ambiguous.is_empty() {
            return Ambiguous {
                declarations: ambiguous,
            };
        }
        let Some((declaration, state)) = candidate else {
            return Unresolved(reason);
        };
        let Some((state, body)) = state
            .zip(body)
            .filter(|(a, b)| a.valid(packet) && b.valid(packet))
        else {
            return Unresolved(Lifecycle);
        };
        if declaration.packet_id < state.first.packet_id
            || [state.prior, body.prior]
                .into_iter()
                .flatten()
                .any(|end| end >= declaration.packet_id)
        {
            return Unresolved(PreviousLifetime);
        }
        Resolved(BodyIdentity {
            character_net_guid: guid,
            player_state_net_guid: declaration.actor_net_guid,
            declaration,
            player_state_open: &state.first,
            character_open: &body.first,
        })
    }

    fn changed_since(&self, at: u32, id: BodyIdentity<'_>) -> bool {
        // Ordinary movement-only packets cannot change a link or a life.
        // Fragments still have to include changes since their first packet.
        if self.last_actor.is_none_or(|last| last < at)
            && self.last_write.is_none_or(|last| last < at)
        {
            return false;
        }
        // Both histories exist for a resolved pair. A null or a new body
        // changes the state, and a different state can also claim this body.
        let state = &self.actors[&id.player_state_net_guid];
        let body = &self.actors[&id.character_net_guid];
        state
            .declarations()
            .last()
            .is_some_and(|r| r.packet_id >= at)
            || body
                .links
                .as_ref()
                .and_then(|l| l.last_claim)
                .is_some_and(|p| p >= at)
            || [state, body]
                .into_iter()
                .filter_map(|a| a.lives.last())
                .any(|life| {
                    life.first.packet_id >= at
                        || life.close.is_some_and(|p| p >= at)
                        || life.conflict.is_some_and(|p| p >= at)
                })
    }

    pub fn movement_identity<'a>(
        &'a self,
        records: &'a ReplayRecords<'_>,
        index: usize,
    ) -> Result<MovementIdentity<'a>, IdentityError> {
        use IdentityError::MovementProvenance as Wrong;
        let movement = records.movement.get(index).ok_or(Wrong)?;
        let provenance = records.movement_provenance.get(index).ok_or(Wrong)?;
        let source = provenance.source.ok_or(Wrong)?;
        if records.movement.len() != records.movement_provenance.len()
            || source.completion_packet_id != movement.packet_id
            || self.packet != Some(movement.packet_id)
            || source.initial_packet_id > source.completion_packet_id
        {
            return Err(Wrong);
        }
        let first = source.initial_packet_id;
        let mut identity = self.resolve_before_packet(
            ActorReference {
                net_guid: movement.character_net_guid,
            },
            first,
        );
        if matches!(identity, IdentityResolution::Resolved(body) if self.changed_since(first, body))
        {
            identity = IdentityResolution::Unresolved(IdentityUnresolved::ConcurrentChange);
        }
        Ok(MovementIdentity {
            movement,
            provenance,
            identity,
        })
    }
}
