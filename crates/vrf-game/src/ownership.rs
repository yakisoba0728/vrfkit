#![forbid(unsafe_code)]

//! Shared, time-scoped ownership proofs for ordinary and controlled bodies.
use crate::{
    RecordProvenance,
    actors::Actors,
    classes,
    health::{Body, Controller, EvidenceKind, Prior},
};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Possession {
    pub pawn_net_guid: u32,
    pub pawn_class: Arc<str>,
    pub pawn_open_ordinal: u64,
    pub pawn_player_state_row_ordinal: u64,
    pub instigator_row_ordinal: u64,
    pub pawn_owner_row_ordinal: u64,
    pub shared_owner: Controller,
}

impl Possession {
    pub fn controlled_class(&self) -> Option<&'static classes::Class> {
        classes::lookup(&self.pawn_class)
    }
}

const SMONK: &str = "/Game/Characters/Smonk/Smonk_PC.Smonk_PC_C";
const RIFT: &str = "/Game/Characters/Rift/Rift_PC.Rift_PC_C";
pub(crate) fn alternate(path: &str) -> Option<&'static str> {
    match path {
        "/Game/Characters/Smonk/Smonk_PostDeath_PC.Smonk_PostDeath_PC_C" => Some(SMONK),
        "/Game/Characters/Rift/S0/Ability_X/WorldTargeting/Rift_TargetingForm_PC.Rift_TargetingForm_PC_C" => {
            Some(RIFT)
        }
        _ => None,
    }
}

pub(crate) fn additional(kind: EvidenceKind, class: &str) -> bool {
    use EvidenceKind::*;
    let needed = matches!(kind, Owner | Instigator) && alternate(class).is_some()
        || kind == Owner && matches!(class, SMONK | RIFT);
    needed && !kind.relevant(class)
}

pub(crate) fn controlled(
    actors: &Actors,
    prior: &Prior<'_>,
    id: u32,
    at: RecordProvenance,
    expected: &str,
) -> Option<(Body, Possession)> {
    let pawn = actors.get(id).filter(|a| a.active(at))?;
    let (source, instigator_row_ordinal) = prior.reference(id, EvidenceKind::Instigator, at)?;
    let (state, pawn_player_state_row_ordinal) =
        prior.reference(id, EvidenceKind::PlayerState, at)?;
    let (owner, pawn_owner_row_ordinal) = prior.reference(id, EvidenceKind::Owner, at)?;
    if owner == id || state == 0 || actors.get(source)?.class.as_ref() != expected {
        return None;
    }
    let body = prior
        .body(source, at)
        .filter(|b| b.player_state_net_guid == state)?;
    let shared_owner = prior.controller(owner, body, at)?;
    let proof = Possession {
        pawn_net_guid: id,
        pawn_class: pawn.class.clone(),
        pawn_open_ordinal: pawn.opened.ordinal,
        instigator_row_ordinal,
        pawn_owner_row_ordinal,
        pawn_player_state_row_ordinal,
        shared_owner,
    };
    Some((body, proof))
}

/// These additional pawns are eligible for lineage and review histories.
/// Cast replication uses the narrower alternate-form list above.
pub(crate) fn original(path: &str) -> Option<&'static str> {
    match path {
        "/Game/Characters/Hunter/S0/Ability_E/Drone/Pawn_Hunter_E_Drone.Pawn_Hunter_E_Drone_C" => {
            Some("/Game/Characters/Hunter/Hunter_PC.Hunter_PC_C")
        }
        "/Game/Characters/Guide/S0/Ability_Q/Pawn_Guide_Q_PossessableScout.Pawn_Guide_Q_PossessableScout_C" => {
            Some("/Game/Characters/Guide/Guide_PC.Guide_PC_C")
        }
        "/Game/Characters/Gumshoe/S0/Ability_Q/Pawn_Gumshoe_Q_PossessableCamera.Pawn_Gumshoe_Q_PossessableCamera_C"
        | "/Game/Characters/Gumshoe/S0/Ability_E/Pawn_Gumshoe_E_PossessableCamera.Pawn_Gumshoe_E_PossessableCamera_C" => {
            Some("/Game/Characters/Gumshoe/Gumshoe_PC.Gumshoe_PC_C")
        }
        "/Game/Characters/Cashew/S0/Ability_4/Pawn_Cashew_4_Spider_LockOn.Pawn_Cashew_4_Spider_LockOn_C" => {
            Some("/Game/Characters/Cashew/Cashew_PC.Cashew_PC_C")
        }
        "/Game/Characters/AggroBot/S0/Ability_X/Pawn_Aggrobot_RollyPolly.Pawn_Aggrobot_RollyPolly_C" => {
            Some("/Game/Characters/AggroBot/AggroBot_PC.AggroBot_PC_C")
        }
        _ => alternate(path),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Source {
    Null,
    Body(Body),
    Controlled { body: Body, proof: Possession },
    Unresolved { pawn_net_guid: u32 },
}

impl Source {
    pub fn body(&self) -> Option<Body> {
        match self {
            Self::Body(body) | Self::Controlled { body, .. } => Some(*body),
            _ => None,
        }
    }
    pub fn player(&self) -> Option<u32> {
        Some(self.body()?.player_state_net_guid)
    }
    pub(crate) fn resolve(
        actors: &Actors,
        prior: &Prior<'_>,
        pawn: u32,
        at: RecordProvenance,
    ) -> Self {
        if pawn == 0 {
            return Self::Null;
        }
        let unresolved = Self::Unresolved {
            pawn_net_guid: pawn,
        };
        match actors.get(pawn).and_then(|p| original(&p.class)) {
            None => prior.body(pawn, at).map_or(unresolved, Self::Body),
            Some(path) => controlled(actors, prior, pawn, at, path)
                .map_or(unresolved, |(body, proof)| Self::Controlled { body, proof }),
        }
    }
}
