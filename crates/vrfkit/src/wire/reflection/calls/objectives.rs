//! Objective and map notifications. The event stream, gameplay state,
//! item ownership and player identity require separate evidence.

use super::{ArrayUpdate, FVector, MethodCall, Value};

/// One command on the bomb-events component. Each reference is the raw
/// NetGUID in this stream. Site is the transmitted numeric code, if present.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum BombEvent {
    PickedUp {
        new_holder: u32,
    },
    Dropped {
        old_holder: u32,
    },
    CarrierKilled {
        old_carrier: u32,
    },
    PlantStart {
        planter: u32,
        site: Option<u8>,
    },
    PlantCancel {
        site: Option<u8>,
    },
    PlanterKilled {
        planter: u32,
    },
    Planted {
        location: FVector,
        planter: u32,
        site: Option<u8>,
    },
    DefuseStart {
        defuser: u32,
    },
    DefuseCheckpoint {
        defuser: u32,
        number: i32,
        progress: f64,
    },
    DefuseStop,
    DefuserKilled {
        character: u32,
    },
    Defused {
        character: u32,
    },
    Exploded {
        site: Option<u8>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrbPickup {
    pub gatherer: u32,
    pub orb: u32,
}

/// Death alarm with an optional list of spotted characters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Alarm<'a> {
    pub calling_character: u32,
    pub spotted: Option<&'a ArrayUpdate>,
}

impl MethodCall {
    #[must_use]
    pub fn bomb_event(&self) -> Option<BombEvent> {
        if self.method.receiver
            != "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C_ClassNetCache"
        {
            return None;
        }
        Some(match self.method.name {
            "BombPickedUpRPC" => BombEvent::PickedUp {
                new_holder: arg!(self, 0, NetGuid)?,
            },
            "BombDroppedRPC" => BombEvent::Dropped {
                old_holder: arg!(self, 0, NetGuid)?,
            },
            "BombCarrierKilledRPC" => BombEvent::CarrierKilled {
                old_carrier: arg!(self, 0, NetGuid)?,
            },
            "BombPlantStartRPC" => BombEvent::PlantStart {
                planter: arg!(self, 0, NetGuid)?,
                site: arg!(self, 1, Code),
            },
            "BombPlantCancelRPC" => BombEvent::PlantCancel {
                site: arg!(self, 0, Code),
            },
            "BombPlanterKilledRPC" => BombEvent::PlanterKilled {
                planter: arg!(self, 0, NetGuid)?,
            },
            "BombPlantedRPC" => BombEvent::Planted {
                location: arg!(self, 0, Vector)?,
                planter: arg!(self, 1, NetGuid)?,
                site: arg!(self, 2, Code),
            },
            "BombDefuseStartRPC" => BombEvent::DefuseStart {
                defuser: arg!(self, 0, NetGuid)?,
            },
            "BombDefuseCheckpointReachedRPC" => BombEvent::DefuseCheckpoint {
                defuser: arg!(self, 0, NetGuid)?,
                number: arg!(self, 1, I32)?,
                progress: arg!(self, 2, F64)?,
            },
            "BombDefuseStopRPC" => BombEvent::DefuseStop,
            "BombDefuserKilledRPC" => BombEvent::DefuserKilled {
                character: arg!(self, 0, NetGuid)?,
            },
            "BombDefusedRPC" => BombEvent::Defused {
                character: arg!(self, 0, NetGuid)?,
            },
            "BombExplodedRPC" => BombEvent::Exploded {
                site: arg!(self, 0, Code),
            },
            _ => return None,
        })
    }

    #[must_use]
    pub fn orb_pickup(&self) -> Option<OrbPickup> {
        if self.method.name != "OrbPickedUpRPC" {
            return None;
        }
        Some(OrbPickup {
            gatherer: arg!(self, 0, NetGuid)?,
            orb: arg!(self, 1, NetGuid)?,
        })
    }

    #[must_use]
    pub fn alarm(&self) -> Option<Alarm<'_>> {
        if self.method.name != "SoundTheAlarm" {
            return None;
        }
        Some(Alarm {
            calling_character: arg!(self, 4, NetGuid)?,
            spotted: self.array(0),
        })
    }

    /// Positions from a single-click or multi-click map command in wire
    /// order. For the original multi-click indices use the array argument.
    #[must_use]
    pub fn map_locations(&self) -> Option<Vec<FVector>> {
        match self.method.name {
            "MulticastRespondToValidSingleMapClick" => Some(vec![arg!(self, 0, Vector)?]),
            "MulticastRespondToValidMapClick" => {
                self.array(0)?.points()?.map(|p| p.coordinates).collect()
            }
            _ => None,
        }
    }
}
