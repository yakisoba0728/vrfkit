//! Account writes distinguish otherwise equal cast properties. Resolve
//! ownership independently, using the last physical write before the parent.

use super::{Error, History, Player, RecordProvenance, Result, Write, health};
use crate::gameplay::{Subject, actors::Actors, identity::checked_unique};
use crate::groups::BOMB_PLAYER_STATE;
use crate::{FieldRecord, PacketSchema};
use health::{Body, Controller, Evidence, EvidenceKind, Prior};
use std::{collections::BTreeMap, sync::Arc};

/// Additional evidence when a controlled form emitted the cast array.
/// The reciprocal body is recorded in [`super::Update::body`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Possession {
    pub pawn_net_guid: u32,
    pub pawn_class: Arc<str>,
    pub pawn_open_ordinal: u64,
    pub pawn_player_state_row_ordinal: u64,
    pub instigator_row_ordinal: u64,
    pub pawn_owner_row_ordinal: u64,
    /// The body's controller is also the controlled pawn's owner.
    pub shared_owner: Controller,
}

#[derive(Default)]
pub(super) struct Accounts(BTreeMap<u32, (RecordProvenance, Write<Subject>)>);

pub(super) enum Account {
    Unrelated,
    First,
    Replacement,
}

impl Accounts {
    pub fn observe(
        &mut self,
        row: &FieldRecord,
        ordinal: u64,
        schema: PacketSchema<'_>,
        actors: &Actors,
    ) -> Result<Account> {
        const ID: (&str, u32) = ("UniqueId", 1496955607);
        if (row.handle != 20 && row.field_name.as_deref() != Some(ID.0))
            || vrf_decode::canonical_group(&row.group_path) != BOMB_PLAYER_STATE
        {
            return Ok(Account::Unrelated);
        }
        if row.handle != 20
            || row.object_net_guid.is_some()
            || row.field_name.as_deref() != Some(ID.0)
            || row.compatible_checksum != Some(ID.1)
            || schema.field(&row.group_path, 20) != Some(ID)
            || actors.class_at(row) != Some(row.group_path.as_ref())
        {
            return Err(Error::Actor);
        }
        let value = Subject::from(checked_unique(row).ok_or(Error::Actor)?);
        let prior = self.0.insert(
            row.actor_net_guid,
            (RecordProvenance::of(row), Write { ordinal, value }),
        );
        Ok(if prior.is_some() {
            Account::Replacement
        } else {
            Account::First
        })
    }

    pub fn resolve(
        &self,
        subject: &Subject,
        at: RecordProvenance,
        ordinal: u64,
        actors: &Actors,
    ) -> Option<Player> {
        let mut candidates = self.0.iter().filter_map(|(&state, (source, id))| {
            (id.ordinal < ordinal
                && &id.value == subject
                && source.packet_id <= at.packet_id
                && source.time_ms <= at.time_ms
                && actors.get(state)?.active(at))
            .then_some(Player {
                player_state_net_guid: state,
                identity_row_ordinal: id.ordinal,
            })
        });
        let found = candidates.next()?;
        candidates.next().is_none().then_some(found)
    }
}

const SMONK: &str = "/Game/Characters/Smonk/Smonk_PC.Smonk_PC_C";
const RIFT: &str = "/Game/Characters/Rift/Rift_PC.Rift_PC_C";

pub(super) fn original(path: &str) -> Option<&'static str> {
    match path {
        "/Game/Characters/Smonk/Smonk_PostDeath_PC.Smonk_PostDeath_PC_C" => Some(SMONK),
        "/Game/Characters/Rift/S0/Ability_X/WorldTargeting/Rift_TargetingForm_PC.Rift_TargetingForm_PC_C" => {
            Some(RIFT)
        }
        _ => None,
    }
}

// The health history already covers all PlayerState and SpawnedCharacter
// writes, plus some of these Owners. Collect only the missing references.
pub(super) fn additional(kind: EvidenceKind, class: &str) -> bool {
    let selected = match kind {
        EvidenceKind::Owner => matches!(class, SMONK | RIFT) || original(class).is_some(),
        EvidenceKind::Instigator => original(class).is_some(),
        _ => false,
    };
    selected && !kind.relevant(class)
}

pub(super) fn controlled(
    actors: &Actors,
    prior: &Prior<'_>,
    id: u32,
    at: RecordProvenance,
    expected: &str,
) -> Option<(Body, Possession)> {
    let pawn = actors.get(id).filter(|a| a.active(at))?;
    let (body, instigator) = prior.reference(id, EvidenceKind::Instigator, at)?;
    let (state, player) = prior.reference(id, EvidenceKind::PlayerState, at)?;
    if state == 0 || actors.get(body)?.class.as_ref() != expected {
        return None;
    }
    let link = prior
        .body(body, at)
        .filter(|b| b.player_state_net_guid == state)?;
    let (owner, row) = prior.reference(id, EvidenceKind::Owner, at)?;
    if owner == id {
        return None;
    }
    let shared_owner = prior.controller(owner, link, at)?;
    Some((
        link,
        Possession {
            pawn_net_guid: id,
            pawn_class: Arc::clone(&pawn.class),
            pawn_open_ordinal: pawn.opened.ordinal,
            pawn_player_state_row_ordinal: player,
            instigator_row_ordinal: instigator,
            pawn_owner_row_ordinal: row,
            shared_owner,
        },
    ))
}

impl History {
    pub(super) fn resolve(&mut self, actors: &Actors, extra: &[Evidence]) -> Result<()> {
        let mut prior = Prior::new(actors);
        let mut writes = self
            .health
            .evidence()
            .iter()
            .filter(|e| e.kind != EvidenceKind::TransformTime)
            .chain(extra)
            .collect::<Vec<_>>();
        writes.sort_unstable_by_key(|e| e.row_ordinal);
        let mut writes = writes.into_iter().peekable();
        for update in &mut self.updates {
            let at = update.source;
            let pawn = actors
                .get(at.actor_net_guid)
                .filter(|p| p.active(at))
                .ok_or(Error::Actor)?;
            while let Some(e) = writes.next_if(|e| e.row_ordinal < update.fields.start) {
                prior.insert(e)
            }
            if let Some(expected) = original(&pawn.class) {
                if let Some((body, proof)) =
                    controlled(actors, &prior, at.actor_net_guid, at, expected)
                {
                    update.body = Some(body);
                    update.possession = Some(proof);
                    self.coverage.controlled_updates += 1;
                }
            } else {
                update.body = prior.body(at.actor_net_guid, at);
            }
            for frame in &mut self.frames[update.frames.clone()] {
                if let Some(id) = frame.values.player.value {
                    if actors.get(id.player_state_net_guid).is_none() {
                        return Err(Error::Actor);
                    }
                    frame.source = update
                        .body
                        .filter(|b| b.player_state_net_guid == id.player_state_net_guid);
                    self.coverage.verified_frames += u64::from(frame.source.is_some());
                }
            }
        }
        Ok(())
    }
}
