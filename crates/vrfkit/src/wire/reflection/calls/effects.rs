//! Effect-manager, equippable and replay methods. Use the verified argument
//! labels for SourceID and EffectID. They exchanged positions in 12.05.

use super::{ArrayUpdate, MethodCall, ParameterValue, Value};
use crate::wire::reflection::Name;
use vrf_decode::{FRotator, FVector};

/// Component-local ID. Preserve the FName representation and both flags.
/// An effect ID alone cannot identify an earlier command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectKey<'a> {
    pub effect_id: i64,
    pub source_id: &'a Name,
    pub local: bool,
    pub transient: bool,
}

/// The two representations of member 249 have different wire encodings.
/// The three transform doubles do not supply a fourth component.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum EffectPose<'a> {
    Location {
        position: FVector,
        rotation: FRotator,
    },
    Transform {
        rotation_xyz: FVector,
        translation: FVector,
        scale: FVector,
        socket: Option<&'a Name>,
    },
}

/// A play, update or replay recording command. The method name distinguishes
/// the nine layouts. An omitted argument is distinct from an explicit null
/// reference, zero, false, or an array with no edits.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct EffectCommand<'a> {
    pub method: &'static str,
    /// Only the calls originating on an equippable transmit a manager.
    pub manager: Option<u32>,
    /// Updates carry the identity instead of a container or a pose.
    pub container: Option<u32>,
    pub wait_on_actor: u32,
    pub id: Option<EffectKey<'a>>,
    pub pose: Option<EffectPose<'a>>,
    pub floats: Option<&'a ArrayUpdate>,
    pub vectors: Option<&'a ArrayUpdate>,
    pub objects: Option<&'a ArrayUpdate>,
    /// Replay recording flag. It is independent of the effect ID.
    pub local_only: Option<bool>,
    pub triggering_controller: Option<u32>,
    pub alliance_filter: Option<u8>,
    /// Raw clocks, with no conversion between their time domains.
    pub start_movement_time: Option<f32>,
    pub timestamp: Option<f32>,
}

macro_rules! field {
    ($call:expr, $name:literal, $variant:ident) => {
        match $call.scalar_named($name) {
            Some(Value::$variant(v)) => Some(*v),
            _ => None,
        }
    };
}

impl MethodCall {
    /// Exactly one supplied argument with this label, and it is scalar.
    #[must_use]
    pub fn scalar_named(&self, name: &str) -> Option<&Value> {
        match &self.unique_argument(name)?.value {
            ParameterValue::Scalar(v) => Some(v),
            ParameterValue::Array(_) => None,
        }
    }

    /// Exactly one supplied argument with this label, and it is an array.
    #[must_use]
    pub fn array_named(&self, name: &str) -> Option<&ArrayUpdate> {
        match &self.unique_argument(name)?.value {
            ParameterValue::Array(v) => Some(v),
            ParameterValue::Scalar(_) => None,
        }
    }

    fn effect_key(&self) -> Option<EffectKey<'_>> {
        let Value::Name(source_id) = self.scalar_named("SourceID")? else {
            return None;
        };
        Some(EffectKey {
            effect_id: field!(self, "EffectID", I64)?,
            source_id,
            local: field!(self, "bLocalEffect", Flag)?,
            transient: field!(self, "bTransient", Flag)?,
        })
    }

    /// Verified command only. An effect recording, update and play may
    /// refer to the same underlying effect. Count them independently.
    #[must_use]
    pub fn effect(&self) -> Option<EffectCommand<'_>> {
        let method = self.method.name;
        let pose = match method {
            "MulticastPlayContinuousEffect"
            | "MulticastPlayContinuousEffectFromClient"
            | "MulticastPlayOneShotEffect"
            | "MulticastPlayOneShotEffectFromClient" => Some(EffectPose::Transform {
                rotation_xyz: field!(self, "249", Vector)?,
                translation: field!(self, "Translation", Vector)?,
                scale: field!(self, "Scale3D", Vector)?,
                socket: match self.scalar_named("AttachSocket") {
                    Some(Value::Name(n)) => Some(n),
                    None => None,
                    _ => return None,
                },
            }),
            "ClientPlayOneShotEffectAtLocation"
            | "ReplayPlayOneShotEffectAtLocation"
            | "ReplayRecordContinuousEffect"
            | "ReplayRecordOneShotEffect" => Some(EffectPose::Location {
                position: field!(self, "248", Vector)?,
                rotation: field!(self, "249", Rotation)?,
            }),
            "MulticastUpdateContinuousEffect" => None,
            _ => return None,
        };
        let id = match method {
            "MulticastPlayContinuousEffect"
            | "MulticastPlayContinuousEffectFromClient"
            | "MulticastUpdateContinuousEffect" => Some(self.effect_key()?),
            _ => None,
        };
        Some(EffectCommand {
            method,
            pose,
            id,
            manager: field!(self, "EffectManagerComponent", NetGuid),
            container: field!(self, "EffectContainer", NetGuid),
            wait_on_actor: field!(self, "WaitOnReplicationActor", NetGuid)?,
            floats: self.array_named("FloatValues"),
            vectors: self.array_named("VectorValues"),
            objects: self.array_named("ObjectValues"),
            local_only: field!(self, "bLocalOnly", Flag),
            triggering_controller: field!(self, "ClientControllerThatTriggered", NetGuid),
            alliance_filter: field!(self, "AllianceFilter", Code),
            start_movement_time: field!(self, "StartMovementTime", F32),
            timestamp: field!(self, "TimeStamp", F32),
        })
    }
}
