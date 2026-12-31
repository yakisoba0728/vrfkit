#![forbid(unsafe_code)]

//! Typed projections of complete method calls. Numeric lookups keep the
//! transmitted handle. Name lookups require an unambiguous argument.

mod abilities;
mod commands;
use super::{ArrayUpdate, MethodCall, Parameter, ParameterValue, Value};
use crate::FVector;
pub use abilities::AbilityCommand;
pub use commands::*;

trait ArgumentKey {
    fn get(self, call: &MethodCall) -> Option<&Value>;
}
impl ArgumentKey for u32 {
    fn get(self, call: &MethodCall) -> Option<&Value> {
        call.scalar(self)
    }
}
impl ArgumentKey for &str {
    fn get(self, call: &MethodCall) -> Option<&Value> {
        call.scalar_named(self)
    }
}

macro_rules! readers {
    ($($name:ident:$variant:ident=>$ty:ty),+$(,)?)=>{
        $(fn $name(&self,key:impl ArgumentKey)->Option<$ty>{
            let Value::$variant(v)=key.get(self)? else {return None};
            Some(*v)
        })+
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub rotation_xyz: [f64; 3],
    pub translation: FVector,
    pub scale: FVector,
    pub projectile: Option<PlacementProjectile>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacementProjectile {
    pub location: FVector,
    pub valve_distance: f64,
    pub creating_projectile: u32,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AttributeChange<'a> {
    pub ability_system: u32,
    pub name: &'a str,
    pub owner: u32,
    pub old: Option<f32>,
    pub new: Option<f32>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GunRequest {
    pub requested_gun: u32,
    pub request_state: u8,
    pub fulfilling_player: Option<u32>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemPickup {
    pub item: u32,
    pub current_was_dropped: Option<bool>,
}
/// The optional banner describes the round announcement. The result of
/// the round is transmitted separately. Earlier calls omit the banner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EndRound<'a> {
    pub new_round_number: i32,
    pub banner_type: Option<u8>,
    pub teams_on_match_point: Option<&'a ArrayUpdate>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DoorSounds {
    pub new_state: Option<u8>,
    pub old_state: Option<u8>,
    pub is_move_to: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Playspace {
    pub component: u32,
    pub new_playspace: u32,
    pub leave_current: bool,
    pub execute_on_owner: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KillNotice {
    pub killer_character: u32,
    pub killed_character: u32,
    pub multikill_level: Option<i32>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PredictionReset {
    pub is_possess: Option<bool>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ForceModule {
    Apply {
        handle: u32,
        module_type: u8,
        source: Option<u32>,
        source_location: FVector,
        module: u32,
        duration: Option<f32>,
        character: u32,
        timestamp: f32,
        respawn_number: i32,
        context_actor: Option<u32>,
    },
    Remove {
        handle: u32,
        module_type: u8,
    },
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NodeGrid<'a> {
    pub min: [i32; 2],
    pub max: [i32; 2],
    pub lowest_node: f32,
    pub highest_node: f32,
    pub max_distance: f32,
    pub nodes: Option<&'a ArrayUpdate>,
    pub patch_is_valid: bool,
    pub line_size: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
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
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OrbPickup {
    pub gatherer: u32,
    pub orb: u32,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Alarm<'a> {
    pub calling_character: u32,
    pub spotted: Option<&'a ArrayUpdate>,
}

impl MethodCall {
    pub fn unique_argument(&self, name: &str) -> Option<&Parameter> {
        let mut found = self.arguments.iter().filter(|p| p.name == name);
        let first = found.next()?;
        found.next().is_none().then_some(first)
    }
    pub fn scalar_named(&self, name: &str) -> Option<&Value> {
        let ParameterValue::Scalar(v) = &self.unique_argument(name)?.value else {
            return None;
        };
        Some(v)
    }
    pub fn array_named(&self, name: &str) -> Option<&ArrayUpdate> {
        let ParameterValue::Array(v) = &self.unique_argument(name)?.value else {
            return None;
        };
        Some(v)
    }

    readers! {
        guid:NetGuid=>u32, flag:Flag=>bool, int:I32=>i32, id:I64=>i64, unsigned:U32=>u32,
        code:Code=>u8, float:F32=>f32, double:F64=>f64, vector:Vector=>FVector, triple:Triple=>[f64;3],
        normal:Normal=>FVector, rotation:Rotation=>crate::FRotator,
    }

    fn method_is(&self, name: &str) -> Option<()> {
        (self.method.name == name).then_some(())
    }

    pub fn damage_response(&self) -> Option<u32> {
        match self.method.name {
            "HandleTargetDeath" => self.guid(1),
            "MulticastReceivePlayerTemporaryDeathEvent" => self.guid(2),
            _ => None,
        }
    }

    pub fn placement(&self) -> Option<Placement> {
        let smoke = match self.method.name {
            "MulticastAddSmokeScreenPoint" => true,
            "MulticastAddTunnelPoint" | "MulticastAddAnchor" => false,
            _ => return None,
        };
        let projectile = if smoke && self.argument(3).is_some() {
            Some(PlacementProjectile {
                location: self.vector(3)?,
                valve_distance: self.double(4)?,
                creating_projectile: self.guid(5)?,
            })
        } else {
            None
        };
        Some(Placement {
            rotation_xyz: self.triple(0)?,
            translation: self.vector(1)?,
            scale: self.vector(2)?,
            projectile,
        })
    }

    pub fn in_peril(&self) -> Option<AttributeChange<'_>> {
        self.method_is("Multicast_OnInPerilAttributeChanged")?;
        let (
            Value::String(name),
            Value::AttributePath {
                name: segment,
                owner_net_guid,
            },
        ) = (self.scalar(1)?, self.scalar(2)?)
        else {
            return None;
        };
        let owner = self.guid(3)?;
        if name != segment || owner != *owner_net_guid {
            return None;
        }
        Some(AttributeChange {
            ability_system: self.guid(0)?,
            name,
            owner,
            old: self.float(4),
            new: self.float(5),
        })
    }

    pub fn gun_request(&self) -> Option<GunRequest> {
        if !matches!(
            self.method.name,
            "NetMulticastMakeGunRequest"
                | "NetMulticastCancelGunRequest"
                | "NetMulticastFulfillGunRequest"
        ) {
            return None;
        }
        Some(GunRequest {
            requested_gun: self.guid(0)?,
            request_state: self.code(1)?,
            fulfilling_player: self.guid(2),
        })
    }
    pub fn item_pickup(&self) -> Option<ItemPickup> {
        self.method_is("MulticastItemPickedUp")?;
        Some(ItemPickup {
            item: self.guid(0)?,
            current_was_dropped: self.flag(1),
        })
    }
    pub fn end_round(&self) -> Option<EndRound<'_>> {
        self.method_is("MulticastEndRound")?;
        Some(EndRound {
            new_round_number: self.int(0)?,
            banner_type: self.code(1),
            teams_on_match_point: self.array(2),
        })
    }
    pub fn play_door_sounds(&self) -> Option<DoorSounds> {
        self.method_is("PlayDoorSounds")?;
        Some(DoorSounds {
            new_state: self.code(0),
            old_state: self.code(1),
            is_move_to: self.flag(2),
        })
    }
    pub fn playspace(&self) -> Option<Playspace> {
        self.method_is("MulticastEnterPlayspace")?;
        Some(Playspace {
            component: self.guid(0)?,
            new_playspace: self.guid(1)?,
            leave_current: self.flag(2)?,
            execute_on_owner: self.flag(3)?,
        })
    }
    pub fn kill_notice(&self) -> Option<KillNotice> {
        self.method_is("MulticastNotifyKilledEnemy")?;
        Some(KillNotice {
            killer_character: self.guid(0)?,
            killed_character: self.guid(1)?,
            multikill_level: self.int(2),
        })
    }
    pub fn prediction_reset(&self) -> Option<PredictionReset> {
        self.method_is("ClientResetRemoteMovementPrediction")?;
        Some(PredictionReset {
            is_possess: self.flag(0),
        })
    }
    pub fn phase_code(&self) -> Option<u8> {
        match self.method.name {
            "ClientGamePhaseBegin"
            | "ClientGamePhaseEnded"
            | "MulticastSetPhase"
            | "OnPhaseChangeEvent" => self.code(0),
            _ => None,
        }
    }
    pub fn force_module(&self) -> Option<ForceModule> {
        let apply = match self.method.name {
            "NetMulticastApplyForceModule" => true,
            "NetMulticastRemoveForceModule" => false,
            _ => return None,
        };
        let handle = self.unsigned(0)?;
        let module_type = self.code(1)?;
        if !apply {
            return Some(ForceModule::Remove {
                handle,
                module_type,
            });
        }
        Some(ForceModule::Apply {
            handle,
            module_type,
            source: self.guid(2),
            source_location: self.vector(3)?,
            module: self.guid(4)?,
            duration: self.float(5),
            character: self.guid(6)?,
            timestamp: self.float(7)?,
            respawn_number: self.int(8)?,
            context_actor: self.guid(9),
        })
    }

    pub fn force_cleanup(&self) -> Option<&ArrayUpdate> {
        self.method_is("NetMulticastEnforceEndOfLifeCleanup")?;
        self.array_named("ModulesCleanedUpByServer")
    }

    pub fn node_grid(&self) -> Option<NodeGrid<'_>> {
        self.method_is("NetMulticastUpdateNodeGrid")?;
        Some(NodeGrid {
            min: [self.int(0)?, self.int(1)?],
            max: [self.int(2)?, self.int(3)?],
            lowest_node: self.float(4)?,
            highest_node: self.float(5)?,
            max_distance: self.float(6)?,
            nodes: self.array(7),
            patch_is_valid: self.flag(15)?,
            line_size: self.int(16)?,
        })
    }

    pub fn bomb_event(&self) -> Option<BombEvent> {
        if self.method.receiver
            != "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C_ClassNetCache"
        {
            return None;
        }
        use BombEvent as B;
        Some(match self.method.name {
            "BombPickedUpRPC" => B::PickedUp {
                new_holder: self.guid(0)?,
            },
            "BombDroppedRPC" => B::Dropped {
                old_holder: self.guid(0)?,
            },
            "BombCarrierKilledRPC" => B::CarrierKilled {
                old_carrier: self.guid(0)?,
            },
            "BombPlantStartRPC" => B::PlantStart {
                planter: self.guid(0)?,
                site: self.code(1),
            },
            "BombPlantCancelRPC" => B::PlantCancel { site: self.code(0) },
            "BombPlanterKilledRPC" => B::PlanterKilled {
                planter: self.guid(0)?,
            },
            "BombPlantedRPC" => B::Planted {
                location: self.vector(0)?,
                planter: self.guid(1)?,
                site: self.code(2),
            },
            "BombDefuseStartRPC" => B::DefuseStart {
                defuser: self.guid(0)?,
            },
            "BombDefuseCheckpointReachedRPC" => B::DefuseCheckpoint {
                defuser: self.guid(0)?,
                number: self.int(1)?,
                progress: self.double(2)?,
            },
            "BombDefuseStopRPC" => B::DefuseStop,
            "BombDefuserKilledRPC" => B::DefuserKilled {
                character: self.guid(0)?,
            },
            "BombDefusedRPC" => B::Defused {
                character: self.guid(0)?,
            },
            "BombExplodedRPC" => B::Exploded { site: self.code(0) },
            _ => return None,
        })
    }
    pub fn orb_pickup(&self) -> Option<OrbPickup> {
        self.method_is("OrbPickedUpRPC")?;
        Some(OrbPickup {
            gatherer: self.guid(0)?,
            orb: self.guid(1)?,
        })
    }
    pub fn alarm(&self) -> Option<Alarm<'_>> {
        self.method_is("SoundTheAlarm")?;
        Some(Alarm {
            calling_character: self.guid(4)?,
            spotted: self.array(0),
        })
    }
    pub fn map_locations(&self) -> Option<Vec<FVector>> {
        match self.method.name {
            "MulticastRespondToValidSingleMapClick" => Some(vec![self.vector(0)?]),
            "MulticastRespondToValidMapClick" => {
                self.array(0)?.points()?.map(|p| p.coordinates).collect()
            }
            _ => None,
        }
    }
}
