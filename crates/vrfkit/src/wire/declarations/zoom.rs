//! Two-bit zoom properties. TransitionState belongs to ZoomMultiplier
//! only. AnimatedZoom has carried just the CooldownOption code 1.

use super::{
    Error, FieldRecord, NetGuidCache, Route, SnapshotScope, Value, code, declares, require,
    source_component,
};

const MULTIPLIER: &str = "/Script/ShooterGame.ZoomMultiplierComponent";
const ANIMATED: &str = "/Script/ShooterGame.AnimatedZoomComponent";

#[derive(Clone, Copy, Debug)]
pub(super) enum Layout {
    Absent,
    CooldownOnly,
    Multiplier,
    Both,
}

impl Layout {
    pub(super) fn new(version: &str) -> Self {
        match version {
            "12.10" | "13.00" => Self::Absent,
            "12.11" => Self::CooldownOnly,
            "11.06" | "11.07" | "12.00" | "12.02" | "12.03" | "12.04" | "12.09" | "13.01"
            | "13.02" | "13.04" | "13.05" | "13.06" | "13.10" | "13.11" | "china-13.11" => {
                Self::Both
            }
            _ => Self::Multiplier,
        }
    }

    pub(super) fn read(
        self,
        cache: &NetGuidCache,
        row: &FieldRecord,
        route: Route,
        scope: SnapshotScope,
    ) -> Result<Value, Error> {
        let transition = route == Route::ZoomTransition;
        let (path, label) = match row.group_path.as_ref() {
            MULTIPLIER => (MULTIPLIER, "ZoomMultiplier"),
            ANIMATED if !transition => (ANIMATED, "AnimatedZoom"),
            _ => return Err(Error::Declaration),
        };
        if matches!(self, Self::Absent)
            || (transition && matches!(self, Self::CooldownOnly))
            || (path == ANIMATED && !matches!(self, Self::Both))
        {
            return Err(Error::Unmeasured);
        }
        let (slot, member) = if transition {
            (10, ("TransitionState", 3_908_566_806))
        } else {
            (9, ("CooldownOption", 4_213_044_345))
        };
        require(
            row.actor_net_guid & 1 == 0
                && source_component(cache, row, path, |n| n == label)
                && row.handle == slot
                && row.compatible_checksum == Some(member.1)
                && cache
                    .get_group_by_path(path)
                    .is_some_and(|g| g.path == path && declares(g, slot, &[member])),
        )?;
        let value = code(row, 2)?;
        let valid = match (transition, path, scope) {
            (true, _, SnapshotScope::Checkpoint) => matches!(value, 1 | 2),
            (true, _, _) => value <= 2,
            (false, ANIMATED, _) => value == 1,
            _ => value <= 1,
        };
        valid.then_some(Value::ZoomCode(value)).ok_or(Error::Code)
    }
}
