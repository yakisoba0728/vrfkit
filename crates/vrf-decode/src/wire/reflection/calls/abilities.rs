#![forbid(unsafe_code)]

//! Shared views of checked named and instance RPCs. An omitted parameter
//! is evidence of the call, with no transmitted value to substitute.

use super::{FVector, MethodCall, Value};
use crate::wire::reflection::{Body, InstanceCall};

/// Single-argument and empty ability commands. Map clicks and smoke wall
/// transforms have separate `map_locations` and `placement` views.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum AbilityCommand {
    SetNetExpireTime(f32),
    SetTimerDuration(Option<f32>),
    StopTimer,
    ResetStateMachine,
    TransitionToState(u8),
    PlayerMovingInSlowField(Option<bool>),
    UpdateDaggers(Option<i32>),
    TriggerZoneWarning { distance_remaining: f64 },
    ResetSegment { new_location: FVector },
}

impl AbilityCommand {
    fn read(name: &str, body: Body, value: Option<&Value>) -> Option<Self> {
        use Body::*;
        use Value::*;
        Some(match (name, body, value) {
            ("MulticastSetNetExpireTime", Parameters, Some(F32(v))) => Self::SetNetExpireTime(*v),
            ("MulticastSetTimerDuration", Parameters, Some(F32(v))) => {
                Self::SetTimerDuration(Some(*v))
            }
            ("MulticastSetTimerDuration", Omitted, None) => Self::SetTimerDuration(None),
            ("MulticastStopTimer", ZeroBits, None) => Self::StopTimer,
            ("ClientResetStateMachine", ZeroBits, None) => Self::ResetStateMachine,
            ("MulticastTransitionToState", Parameters, Some(Code(v))) => {
                Self::TransitionToState(*v)
            }
            ("CallPlayerMovingInSlowField", Parameters, Some(Flag(v))) => {
                Self::PlayerMovingInSlowField(Some(*v))
            }
            ("CallPlayerMovingInSlowField", Omitted, None) => Self::PlayerMovingInSlowField(None),
            ("Multicast Update Daggers", Parameters, Some(I32(v))) => Self::UpdateDaggers(Some(*v)),
            ("Multicast Update Daggers", Omitted, None) => Self::UpdateDaggers(None),
            ("Trigger Zone Warning", Parameters, Some(F64(distance))) => Self::TriggerZoneWarning {
                distance_remaining: *distance,
            },
            ("Reset Segment", Parameters, Some(Vector(point))) => Self::ResetSegment {
                new_location: *point,
            },
            _ => return None,
        })
    }
}

impl MethodCall {
    pub fn ability_command(&self) -> Option<AbilityCommand> {
        AbilityCommand::read(self.method.name, self.method.body, self.scalar(0))
    }
}

impl InstanceCall {
    pub fn ability_command(&self) -> Option<AbilityCommand> {
        AbilityCommand::read(self.method.name, self.method.body, self.scalar(0))
    }
}
