//! Verify the call boundary, live declarations and typed field projections
//! against the bounded ReplayEffect RPC. Stops and plays are independent.

mod firing;
#[cfg(test)]
mod tests;

use super::{
    Error, FieldRecord, NetFieldExportGroup, NetGuidCache, Plan, Route, STOP_CLOCK, STOP_ID,
    STOP_LOCAL, STOP_SOURCE, STOP_TRANSIENT, Signature, Value, argument, call_group, declares,
    game_class, matches_arguments, require, source_component,
};
use crate::{
    groups::{JANUS_CONTROLLER, REPLAY_CONTROLLER},
    wire::{EffectError, EffectId, LocationValues},
};
pub use firing::FiringParameters;
use vrf_bitio::BitReader;
use vrf_decode::{EffectArrayKind, decode_effect_blob_json};

const CNC: &str = "/Script/ShooterGame.ReplayEffectComponent_ClassNetCache";
const PLAY: Signature = ("ReplayPlayContinuousEffectAtLocation", 351_127_592);
const STOP: Signature = ("ReplayStopContinuousEffectAtLocation", 22_432_644);
const PLAY_GROUP: &str =
    "/Script/ShooterGame.ReplayEffectComponent:ReplayPlayContinuousEffectAtLocation";
const STOP_GROUP: &str =
    "/Script/ShooterGame.ReplayEffectComponent:ReplayStopContinuousEffectAtLocation";

pub(in crate::wire) fn identify(group: &str, handle: u32) -> Option<Route> {
    match (group, handle) {
        (CNC, 0) => Some(Route::LocationPlay),
        (CNC, 2) => Some(Route::LocationStop),
        _ => None,
    }
}

/// Verified call, including every tagged value. Only the firing layout
/// carries firing parameters. Actor and roster joins are separate.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct LocationPlay {
    pub values: LocationValues,
    pub firing: Option<FiringParameters>,
}

fn signature(play: bool, source_first: bool, h: u32) -> Option<Signature> {
    Some(match (play, h) {
        (false, 0 | 1) if (h == 0) == source_first => STOP_SOURCE,
        (false, 0 | 1) => STOP_ID,
        (false, 2) => STOP_LOCAL,
        (false, 3) => STOP_TRANSIENT,
        (false, 4) => STOP_CLOCK,
        (true, 0) => ("EffectContainer", 2_464_220_081),
        (true, 1 | 2) if (h == 1) == source_first => ("SourceID", 3_053_323_779),
        (true, 1 | 2) => ("EffectID", 2_251_343_646),
        (true, 3) => ("bLocalEffect", 2_037_285_509),
        (true, 4) => ("bTransient", 2_529_322_967),
        (true, 5) => ("WaitOnReplicationActor", 320_507_500),
        (true, 6) => ("FloatValues", 1_776_347_100),
        (true, 10) => ("VectorValues", 303_434_240),
        (true, 14) => ("ObjectValues", 2_603_685_570),
        (true, 26) => ("248", 598_402_184),
        (true, 27) => ("249", 2_526_428_638),
        (true, 28) => ("AllianceFilter", 2_270_825_073),
        (true, 29) => ("StartMovementTime", 2_613_419_017),
        _ => return None,
    })
}

fn list(h: u32) -> Option<(EffectArrayKind, [Signature; 2])> {
    use EffectArrayKind::*;
    Some(match h {
        6 => (Float, [("58", 2_145_146_086), ("Float", 3_654_548_506)]),
        10 => (Vector, [("58", 359_220_249), ("59", 364_538_706)]),
        14 => (Object, [("58", 1_012_937_640), ("100", 2_873_024_973)]),
        _ => return None,
    })
}

fn id_member(row: &FieldRecord, name: &str, id: EffectId) -> bool {
    match name {
        "EffectID" => row.value_i64() == Some(id.effect_id),
        "SourceID" => row.value_str() == Some(id.source_id.as_str()),
        "bLocalEffect" => row.value_bool() == Some(id.local),
        "bTransient" => row.value_bool() == Some(id.transient),
        _ => false,
    }
}

fn play_member(
    group: &NetFieldExportGroup,
    row: &FieldRecord,
    h: u32,
    name: &str,
    p: &LocationValues,
) -> Result<bool, Error> {
    if let Some((kind, children)) = list(h) {
        require(declares(group, h + 1, &children))?;
        let (raw, bits) = super::payload(row)?;
        return Ok(
            decode_effect_blob_json(kind, raw, bits).is_ok_and(|s| row.value_str() == Some(&s))
        );
    }
    Ok(match h {
        0 => row.value_i64() == Some(i64::from(p.effect_container_net_guid)),
        5 => row.value_i64() == Some(i64::from(p.wait_on_actor_net_guid)),
        26 => row.value_str() == Some(p.position.to_string().as_str()),
        27 => row.value_str() == Some(p.rotation.to_string().as_str()),
        28 => row.value_i64() == p.alliance_filter.map(i64::from),
        29 => row.value_f64() == Some(f64::from(p.start_movement_time)),
        _ => id_member(row, name, p.id),
    })
}

impl Plan {
    pub(in crate::wire) fn location(
        self,
        route: Route,
        cache: &NetGuidCache,
        rows: &[FieldRecord],
        parameters: Option<&str>,
        payload: BitReader<'_>,
        class: Option<&str>,
    ) -> Result<Value, Error> {
        let (slot, function, params) = match route {
            Route::LocationPlay if self.effects.has_location_play() => (0, PLAY, PLAY_GROUP),
            Route::LocationStop if self.effects.has_location_stop() => (2, STOP, STOP_GROUP),
            _ => return Err(Error::Unmeasured),
        };
        let group = call_group(cache, parameters, CNC, slot, function, params)?;
        let first = rows.first().ok_or(EffectError::Framing)?;
        require(
            class
                == Some(if self.janus {
                    JANUS_CONTROLLER
                } else {
                    REPLAY_CONTROLLER
                })
                && first.actor_net_guid & 1 == 0
                && source_component(cache, first, CNC, |name| name == "ReplayEffect"),
        )?;
        let check = |h, row: &FieldRecord| -> Result<&'static str, Error> {
            let sig =
                signature(slot == 0, self.effects.source_first(), h).ok_or(Error::Declaration)?;
            require(declares(group, h, &[sig]) && argument(first, row, slot, function.0, sig))?;
            Ok(sig.0)
        };
        if route == Route::LocationStop {
            let s = self.effects.decode_location_stop(payload.clone())?;
            if rows.len() != 5 || !super::matches_call(payload, rows) {
                return Err(EffectError::Framing.into());
            }
            for (h, row) in (0..).zip(rows) {
                let name = check(h, row)?;
                let valid = if h == 4 {
                    row.value_f64() == Some(f64::from(s.stop_movement_time))
                } else {
                    id_member(row, name, s.id)
                };
                if !valid {
                    return Err(EffectError::Value.into());
                }
            }
            return Ok(Value::LocationStop(s));
        }
        let values = self.effects.decode_location_play(payload.clone())?;
        if rows.len() != values.handles().count()
            || !matches_arguments(payload, values.handles().zip(rows))
        {
            return Err(EffectError::Framing.into());
        }
        for (h, row) in values.handles().zip(rows) {
            if !play_member(group, row, h, check(h, row)?, &values)? {
                return Err(EffectError::Value.into());
            }
        }
        require(game_class(cache, values.effect_container_net_guid))?;
        let firing = firing::parameters(cache, first, &values)?;
        Ok(Value::LocationPlay(Box::new(LocationPlay {
            values,
            firing,
        })))
    }
}
