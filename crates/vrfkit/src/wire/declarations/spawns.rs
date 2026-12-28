//! Whole game-state calls. Resolve the referenced bodies at the first field.

use super::{
    Error, FieldRecord, NetGuidCache, Plan, Route, Signature, Value, argument, call_group,
    declares,
    health::{field_guid, field_int, field_vector},
    matches_arguments, payload, require,
};
use crate::groups::{BOMB_STATE_CNC, SWIFT_STATE_CNC};
use vrf_bitio::BitReader;
use vrf_decode::reset_pose;

const RESET: Signature = ("MulticastResetForRespawn", 3_355_081_948);
const RAISE: Signature = ("MulticastReceivePlayerResurrectEvent", 677_580_070);
const RESET_GROUP: &str = "/Script/ShooterGame.AresGameStateBase:MulticastResetForRespawn";
const RAISE_GROUP: &str =
    "/Script/ShooterGame.ShooterGameState:MulticastReceivePlayerResurrectEvent";
const POSE: [Signature; 4] = [
    ("ShooterCharacter", 3_160_740_819),
    ("249", 1_874_998_526),
    ("Translation", 131_504_838),
    ("Scale3D", 3_357_891_630),
];
const PLAYERS: [Signature; 4] = [
    ("ResurrectorPlayer", 2_881_757_195),
    ("ResurrectedPlayer", 2_839_967_083),
    ("KillNumberInRoundForResurrector", 3_208_007_951),
    ("KillNumberInRoundForResurrected", 2_047_129_552),
];

/// One resurrection broadcast. Both references can name the same player state.
/// Omitted kill counts stay absent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Resurrection {
    pub caster_player_state: u32,
    pub target_player_state: u32,
    pub caster_kills: Option<i32>,
    pub target_kills: Option<i32>,
}

impl Resurrection {
    pub(crate) fn parameter_count(self) -> usize {
        2 + usize::from(self.caster_kills.is_some()) + usize::from(self.target_kills.is_some())
    }
}

#[derive(Clone, Copy, Debug)]
pub(in crate::wire) struct Layout {
    reset: reset_pose::Layout,
    bomb: bool,
    raise: bool,
    swift_reset: bool,
    swift_raise: bool,
}

pub(in crate::wire) fn identify(
    plan: Option<&Plan>,
    group: &str,
    handle: u32,
    name: &str,
) -> Option<Route> {
    let game = matches!(group, BOMB_STATE_CNC | SWIFT_STATE_CNC);
    if name == RESET.0 || (game && plan.is_some_and(|p| p.spawns.reset.function_handle() == handle))
    {
        Some(Route::ResetForRespawn)
    } else if name == RAISE.0 || (game && handle == 19) {
        Some(Route::Resurrect)
    } else {
        None
    }
}

impl Layout {
    pub(super) fn new(branch: &str, version: &str) -> Option<Self> {
        let swift_raise = matches!(
            version,
            "13.01" | "13.02" | "13.04" | "13.05" | "13.09" | "13.10" | "13.11"
        );
        Some(Self {
            reset: reset_pose::Layout::for_branch(branch)?,
            bomb: version != "13.09",
            raise: !matches!(version, "12.10" | "12.11" | "13.00"),
            swift_reset: swift_raise || matches!(version, "11.06" | "china-13.11"),
            swift_raise,
        })
    }

    pub(in crate::wire) fn decode(
        self,
        route: Route,
        cache: &NetGuidCache,
        rows: &[FieldRecord],
        parameters: Option<&str>,
        envelope: BitReader<'_>,
        actor_class: Option<&str>,
    ) -> Result<Value, Error> {
        let first = rows.first().ok_or(Error::Declaration)?;
        let path = first.group_path.as_ref();
        let measured = match path {
            BOMB_STATE_CNC => self.bomb,
            SWIFT_STATE_CNC if route == Route::ResetForRespawn => self.swift_reset,
            SWIFT_STATE_CNC => self.swift_raise,
            _ => return Err(Error::Declaration),
        };
        if !measured {
            return Err(Error::Unmeasured);
        }
        let (slot, function, group, members) = match route {
            Route::ResetForRespawn => (self.reset.function_handle(), RESET, RESET_GROUP, POSE),
            Route::Resurrect if self.raise => (19, RAISE, RAISE_GROUP, PLAYERS),
            _ => return Err(Error::Unmeasured),
        };
        require(
            actor_class == path.strip_suffix("_ClassNetCache")
                && first.actor_net_guid != 0
                && first.actor_net_guid & 1 == 0
                && first.object_net_guid.is_none(),
        )?;
        let group = call_group(cache, parameters, path, slot, function, group)?;
        let handles = match (route, rows) {
            (_, [_, _, _, _]) => &[0, 1, 2, 3][..],
            (Route::Resurrect, [_, _]) => &[0, 1],
            (Route::Resurrect, [_, _, r]) if r.compatible_checksum == Some(PLAYERS[3].1) => {
                &[0, 1, 3]
            }
            (Route::Resurrect, [_, _, _]) => &[0, 1, 2],
            _ => return Err(Error::Code),
        };
        let args = handles.iter().copied().zip(rows);
        for (h, r) in args.clone() {
            let sig = members[h as usize];
            require(declares(group, h, &[sig]) && argument(first, r, slot, function.0, sig))?;
        }
        if !matches_arguments(envelope, args) {
            return Err(Error::Code);
        }
        if route == Route::Resurrect {
            return resurrection(handles, rows);
        }
        let [pawn, q, v, s] = rows else {
            return Err(Error::Code);
        };
        let pose = self
            .reset
            .decode([payload(pawn)?, payload(q)?, payload(v)?, payload(s)?])?;
        if pawn.actor_net_guid == pose.character_net_guid
            || pawn.value_i64() != Some(i64::from(pose.character_net_guid))
        {
            return Err(Error::Code);
        }
        for (r, value) in [
            (q, pose.rotation_xyz),
            (v, pose.translation),
            (s, pose.scale),
        ] {
            if r.value_str().is_none() {
                return Err(Error::Code);
            }
            field_vector(r, value)?;
        }
        Ok(Value::ResetForRespawn(pose))
    }
}

fn resurrection(handles: &[u32], rows: &[FieldRecord]) -> Result<Value, Error> {
    let state = |row: &FieldRecord| {
        let id = field_guid(row)?;
        (matches!(row.bit_count, 8 | 16)
            && id != 0
            && id & 1 == 0
            && id != row.actor_net_guid
            && row.value_i64() == Some(id.into()))
        .then_some(id)
        .ok_or(Error::Code)
    };
    let kills = |h| {
        let Some(i) = handles.iter().position(|&k| k == h) else {
            return Ok(None);
        };
        let n = field_int(&rows[i])?;
        if n <= 0 || rows[i].value_i64() != Some(n.into()) {
            return Err(Error::Code);
        }
        Ok(Some(n))
    };
    Ok(Value::Resurrect(Resurrection {
        caster_player_state: state(&rows[0])?,
        target_player_state: state(&rows[1])?,
        caster_kills: kills(2)?,
        target_kills: kills(3)?,
    }))
}

#[cfg(test)]
pub(crate) mod tests;
