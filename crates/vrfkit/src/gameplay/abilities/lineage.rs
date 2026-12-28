//! Distinguish a controlled pawn from the current reciprocal body.
//! A nearby owner or a matching character label alone is insufficient.

use super::{Possession, sources};
use crate::gameplay::{
    RecordProvenance,
    actors::Actors,
    health::{Body, Prior},
};

pub(in crate::gameplay) fn original(path: &str) -> Option<&'static str> {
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
        _ => sources::original(path),
    }
}

/// A source observed at a physical cut. An unresolved reference never uses a
/// later ownership write to explain an earlier action.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Source {
    Null,
    Body(Body),
    Controlled { body: Body, proof: Possession },
    Unresolved { pawn_net_guid: u32 },
}

impl Source {
    #[must_use]
    pub fn body(&self) -> Option<Body> {
        match self {
            Self::Body(body) | Self::Controlled { body, .. } => Some(*body),
            _ => None,
        }
    }

    #[must_use]
    pub fn player(&self) -> Option<u32> {
        self.body().map(|body| body.player_state_net_guid)
    }

    pub(in crate::gameplay) fn resolve(
        actors: &Actors,
        prior: &Prior<'_>,
        pawn: u32,
        at: RecordProvenance,
    ) -> Self {
        if pawn == 0 {
            return Self::Null;
        }
        if let Some(class) = actors.get(pawn).and_then(|actor| original(&actor.class)) {
            if let Some((body, proof)) = sources::controlled(actors, prior, pawn, at, class) {
                return Self::Controlled { body, proof };
            }
        } else if let Some(body) = prior.body(pawn, at) {
            return Self::Body(body);
        }
        Self::Unresolved {
            pawn_net_guid: pawn,
        }
    }
}
