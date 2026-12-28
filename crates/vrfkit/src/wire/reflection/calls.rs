//! Typed views of complete calls. These retain omissions and raw NetGUIDs.
//! A notification alone does not establish a state change or a kill.

use super::{ArrayUpdate, MethodCall, ParameterValue, Value};
use vrf_decode::FVector;

macro_rules! field {
    ($call:expr, $name:expr, $variant:ident) => {
        match $call.scalar_named($name) {
            Some(Value::$variant(v)) => Some(*v),
            _ => None,
        }
    };
}

mod effects;
pub use effects::{EffectCommand, EffectKey, EffectPose};
pub use notifications::{LifeNotice, LifeParticipants, LifePoint, VoiceLine};
pub use objectives::{Alarm, BombEvent, OrbPickup};

/// Translation, the three transmitted quaternion components and scale.
/// No fourth component or agent-facing orientation is inferred.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub rotation_xyz: [f64; 3],
    pub translation: FVector,
    pub scale: FVector,
    pub projectile: Option<PlacementProjectile>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacementProjectile {
    pub location: FVector,
    pub valve_distance: f64,
    pub creating_projectile: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AttributeChange<'a> {
    pub ability_system: u32,
    pub name: &'a str,
    pub owner: u32,
    pub old: Option<f32>,
    pub new: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GunRequest {
    pub requested_gun: u32,
    pub request_state: u8,
    pub fulfilling_player: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemPickup {
    pub item: u32,
    pub current_was_dropped: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Playspace {
    pub component: u32,
    pub new_playspace: u32,
    pub leave_current: bool,
    pub execute_on_owner: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KillNotice {
    pub killer_character: u32,
    pub killed_character: u32,
    pub multikill_level: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PredictionReset {
    pub is_possess: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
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

#[derive(Debug, Clone, Copy, PartialEq)]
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

macro_rules! arg {
    ($call:expr, $handle:literal, $variant:ident) => {
        match $call.scalar($handle) {
            Some(Value::$variant(v)) => Some(*v),
            _ => None,
        }
    };
}

mod notifications;
mod objectives;

impl MethodCall {
    /// Require exactly one argument with this name. For repeated names
    /// (such as node grid coordinates) select by handle instead.
    #[must_use]
    pub fn unique_argument(&self, name: &str) -> Option<&super::Parameter> {
        let mut matches = self.arguments.iter().filter(|p| p.name == name);
        let found = matches.next()?;
        matches.next().is_none().then_some(found)
    }

    #[must_use]
    pub fn scalar(&self, handle: u32) -> Option<&Value> {
        match &self.argument(handle)?.value {
            ParameterValue::Scalar(v) => Some(v),
            ParameterValue::Array(_) => None,
        }
    }

    /// Chain this with the array-specific readers, for example
    /// array(0)?.points() on MulticastRespondToValidMapClick.
    #[must_use]
    pub fn array(&self, handle: u32) -> Option<&ArrayUpdate> {
        match &self.argument(handle)?.value {
            ParameterValue::Array(a) => Some(a),
            ParameterValue::Scalar(_) => None,
        }
    }

    /// The explicit UDamageResponse pointer. A null reference is Some(0).
    #[must_use]
    pub fn damage_response(&self) -> Option<u32> {
        match self.method.name {
            "HandleTargetDeath" => arg!(self, 1, NetGuid),
            "MulticastReceivePlayerTemporaryDeathEvent" => arg!(self, 2, NetGuid),
            _ => None,
        }
    }

    /// The anchor, tunnel and smoke-screen point layouts. Only the
    /// extended smoke-screen form transmits the projectile fields.
    #[must_use]
    pub fn placement(&self) -> Option<Placement> {
        let projectile = match self.method.name {
            "MulticastAddSmokeScreenPoint" if self.argument(3).is_some() => {
                Some(PlacementProjectile {
                    location: arg!(self, 3, Vector)?,
                    valve_distance: arg!(self, 4, F64)?,
                    creating_projectile: arg!(self, 5, NetGuid)?,
                })
            }
            "MulticastAddSmokeScreenPoint" | "MulticastAddTunnelPoint" | "MulticastAddAnchor" => {
                None
            }
            _ => return None,
        };
        Some(Placement {
            rotation_xyz: arg!(self, 0, Triple)?,
            translation: arg!(self, 1, Vector)?,
            scale: arg!(self, 2, Vector)?,
            projectile,
        })
    }

    /// Check both independently serialized copies of the attribute name
    /// and owner. A missing old or new value is left absent.
    #[must_use]
    pub fn in_peril(&self) -> Option<AttributeChange<'_>> {
        if self.method.name != "Multicast_OnInPerilAttributeChanged" {
            return None;
        }
        let Value::String(name) = self.scalar(1)? else {
            return None;
        };
        let Value::AttributePath {
            name: segment,
            owner_net_guid,
        } = self.scalar(2)?
        else {
            return None;
        };
        let owner = arg!(self, 3, NetGuid)?;
        if name != segment || owner != *owner_net_guid {
            return None;
        }
        Some(AttributeChange {
            ability_system: arg!(self, 0, NetGuid)?,
            name,
            owner,
            old: arg!(self, 4, F32),
            new: arg!(self, 5, F32),
        })
    }

    /// Use the method name to distinguish make, cancel and fulfill.
    #[must_use]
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
            requested_gun: arg!(self, 0, NetGuid)?,
            request_state: arg!(self, 1, Code)?,
            fulfilling_player: arg!(self, 2, NetGuid),
        })
    }

    #[must_use]
    pub fn item_pickup(&self) -> Option<ItemPickup> {
        if self.method.name != "MulticastItemPickedUp" {
            return None;
        }
        Some(ItemPickup {
            item: arg!(self, 0, NetGuid)?,
            current_was_dropped: arg!(self, 1, Flag),
        })
    }

    #[must_use]
    pub fn playspace(&self) -> Option<Playspace> {
        if self.method.name != "MulticastEnterPlayspace" {
            return None;
        }
        Some(Playspace {
            component: arg!(self, 0, NetGuid)?,
            new_playspace: arg!(self, 1, NetGuid)?,
            leave_current: arg!(self, 2, Flag)?,
            execute_on_owner: arg!(self, 3, Flag)?,
        })
    }

    #[must_use]
    pub fn kill_notice(&self) -> Option<KillNotice> {
        if self.method.name != "MulticastNotifyKilledEnemy" {
            return None;
        }
        Some(KillNotice {
            killer_character: arg!(self, 0, NetGuid)?,
            killed_character: arg!(self, 1, NetGuid)?,
            multikill_level: arg!(self, 2, I32),
        })
    }

    #[must_use]
    pub fn prediction_reset(&self) -> Option<PredictionReset> {
        (self.method.name == "ClientResetRemoteMovementPrediction").then(|| PredictionReset {
            is_possess: arg!(self, 0, Flag),
        })
    }

    /// Old phase for ClientGamePhaseEnded, new phase for the other calls.
    #[must_use]
    pub fn phase_code(&self) -> Option<u8> {
        match self.method.name {
            "ClientGamePhaseBegin"
            | "ClientGamePhaseEnded"
            | "MulticastSetPhase"
            | "OnPhaseChangeEvent" => arg!(self, 0, Code),
            _ => None,
        }
    }

    #[must_use]
    pub fn force_module(&self) -> Option<ForceModule> {
        match self.method.name {
            "NetMulticastApplyForceModule" => Some(ForceModule::Apply {
                handle: arg!(self, 0, U32)?,
                module_type: arg!(self, 1, Code)?,
                source: arg!(self, 2, NetGuid),
                source_location: arg!(self, 3, Vector)?,
                module: arg!(self, 4, NetGuid)?,
                duration: arg!(self, 5, F32),
                character: arg!(self, 6, NetGuid)?,
                timestamp: arg!(self, 7, F32)?,
                respawn_number: arg!(self, 8, I32)?,
                context_actor: arg!(self, 9, NetGuid),
            }),
            "NetMulticastRemoveForceModule" => Some(ForceModule::Remove {
                handle: arg!(self, 0, U32)?,
                module_type: arg!(self, 1, Code)?,
            }),
            _ => None,
        }
    }

    /// Preserve both X/Y pairs and the optional sparse node array.
    #[must_use]
    pub fn node_grid(&self) -> Option<NodeGrid<'_>> {
        if self.method.name != "NetMulticastUpdateNodeGrid" {
            return None;
        }
        Some(NodeGrid {
            min: [arg!(self, 0, I32)?, arg!(self, 1, I32)?],
            max: [arg!(self, 2, I32)?, arg!(self, 3, I32)?],
            lowest_node: arg!(self, 4, F32)?,
            highest_node: arg!(self, 5, F32)?,
            max_distance: arg!(self, 6, F32)?,
            nodes: self.array(7),
            patch_is_valid: arg!(self, 15, Flag)?,
            line_size: arg!(self, 16, I32)?,
        })
    }
}
