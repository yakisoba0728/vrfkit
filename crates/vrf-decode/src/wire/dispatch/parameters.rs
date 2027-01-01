#![forbid(unsafe_code)]

//! Routes that are independent of the other arguments in their call.
//! The recorded handle is always the receiver's function, while the caller
//! supplies the parameter group and its argument slot separately.

use crate::wire::{
    Error, Route, Value, VoiceEvent, VoiceRequest,
    checks::{Proof, Result, component, raw, require},
};
use crate::{Catalog, replicated, temporary_death};
use vrf_records::{FieldRecord, PacketSchema};

pub(in crate::wire) fn identify(row: &FieldRecord) -> Option<Route> {
    Route::parameter(row.field_name.as_deref()?)
}

pub(in crate::wire) fn decode(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    route: Route,
    row: &FieldRecord,
    path: &str,
    h: u32,
) -> Result<Value> {
    if row
        .field_name
        .as_deref()
        .is_some_and(|s| s.starts_with("TriggerVOLineToAll."))
        && !catalog.build.characters()
    {
        return Err(Error::Unmeasured);
    }
    let p = Proof::function(catalog, schema, route, row)?;
    require(p.param_group() == Some(path))?;
    let arg = p.parameter(row, row, h)?;
    let bits = row.bit_count;
    Ok(match route {
        Route::ForceCleanup => Value::ForceCleanup(replicated::force_cleanup(raw(row)?, bits)?),
        Route::SpecificAllies => {
            Value::SpecificAllies(replicated::specific_allies(raw(row)?, bits, h)?)
        }
        Route::TeamSwitches | Route::AllSwitches => Value::VoiceSwitches(
            replicated::voice_switches(raw(row)?, bits, h, route == Route::TeamSwitches)?,
        ),
        Route::VoiceEvent | Route::VoicePriority => {
            let request = voice_origin(p, row)?;
            if route == Route::VoiceEvent {
                voice_event(p, row, request)?
            } else {
                Value::VoicePriority {
                    request,
                    code: p.code(arg, row)?,
                }
            }
        }
        Route::TemporaryDeathBase
        | Route::TemporaryDeathPoint
        | Route::DownedBase
        | Route::DownedPoint => life(p, row)?,
        _ => return Err(Error::Unmeasured),
    })
}

fn voice_origin(p: Proof<'_>, row: &FieldRecord) -> Result<VoiceRequest> {
    let name = component(p.schema, row).ok_or(Error::Declaration)?;
    let class = p
        .receiver
        .rsplit_once('.')
        .and_then(|(_, s)| s.strip_suffix("_C_ClassNetCache"));
    require(row.actor_net_guid & 1 == 0 && name.ends_with("VOComponent") && class == Some(name))?;
    match p.root.name {
        "TriggerVOLineToTeam" => Ok(VoiceRequest::ToTeam),
        "TriggerVOLineToAll" => Ok(VoiceRequest::ToAll),
        _ => Err(Error::Declaration),
    }
}

fn voice_event(p: Proof<'_>, row: &FieldRecord, request: VoiceRequest) -> Result<Value> {
    let id = replicated::net_guid(raw(row)?, row.bit_count)?;
    if row.bit_count != 16
        || id & 1 == 0
        || (!row.value.is_none() && row.value_i64() != Some(i64::from(id)))
    {
        return Err(Error::Code);
    }
    let Some((name, Some(parent))) = p.schema.guid(id) else {
        return Err(Error::Declaration);
    };
    let Some((package, None)) = p.schema.guid(parent) else {
        return Err(Error::Declaration);
    };
    let function = p.root.key_for(p.receiver).ok_or(Error::Declaration)?;
    require(parent & 1 == 1 && p.catalog.voice_event(function, name, package))?;
    Ok(Value::VoiceEvent(VoiceEvent {
        request,
        net_guid: id,
        name: name.into(),
        package: package.into(),
    }))
}

fn life(p: Proof<'_>, row: &FieldRecord) -> Result<Value> {
    let actor = row.actor_net_guid;
    let component_call = matches!(p.route, Route::DownedBase | Route::DownedPoint);
    require(
        actor != 0
            && actor & 1 == 0
            && row.value.is_none()
            && if component_call {
                component(p.schema, row) == Some("LifeStateEventsComponent")
            } else {
                row.object_net_guid.is_none()
            },
    )?;
    let layout = temporary_death::Layout::lookup(p.catalog.build.branch(), p.route)
        .ok_or(Error::Unmeasured)?;
    let changes = layout.decode(raw(row)?, row.bit_count)?;
    let mut sections = 0;
    for c in &changes {
        let Some((name, Some(owner))) = p.schema.guid(c.component_net_guid) else {
            return Err(Error::Declaration);
        };
        require(owner != 0)?;
        sections |= match name {
            "HealthDamageSection" => 1,
            "ShieldDamageSection" => 2,
            "AttachedDamageSection" => 4,
            _ => return Err(Error::Declaration),
        };
    }
    require(matches!((changes.len(), sections), (2, 3) | (3, 7)))?;
    Ok(Value::LifeNotification(changes))
}
