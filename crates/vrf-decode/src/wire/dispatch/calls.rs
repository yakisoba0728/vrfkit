#![forbid(unsafe_code)]

//! Whole-call routes. Selection is separate from validation so malformed
//! calls remain visible in the counters even if a declaration disappeared.

use crate::wire::{
    Call, EffectError, Error, InputError, LiveSchema, MeleeError, NotificationError, RiftTimer,
    Route, Value, actors,
    checks::{Proof, Result, arguments, component, require},
    health, location,
    properties::{hit_owner, hit_references},
    same_source,
};
use crate::{
    Catalog, continuous_effects, hit_result, input_event, melee, notifications::Notification,
};
use vrf_base::Cursor;
use vrf_data::DeclarationKind;
use vrf_records::FieldRecord;

pub const INPUT_RPC: &str = "ClientReplayReceiveInputEventProcessingCapture";
pub const MELEE_RPC: &str = "MulticastHitImpact";
pub const STOP_RPC: &str = "MulticastStopContinuousEffect";
pub const TRIP_RPC: &str = "SetTripWireLocation";
pub const BEEP_RPC: &str = "MulticastBeep";
pub const HALO_RPC: &str = "UpdateHalosEvent";

pub(in crate::wire) fn identify(name: &str) -> Option<Route> {
    Some(match name {
        "ActiveGameplayEffects" => Route::GameplayEffects,
        INPUT_RPC => Route::InputCapture,
        MELEE_RPC => Route::MeleeImpact,
        STOP_RPC => Route::EffectStop,
        TRIP_RPC => Route::TripWire,
        "MultiCastStartTimer" => Route::RiftStartTimer,
        BEEP_RPC => Route::BombBeep,
        HALO_RPC => Route::HaloAction,
        _ => return None,
    })
}

pub(in crate::wire) fn decode(
    catalog: Catalog,
    live: LiveSchema<'_>,
    rows: &[FieldRecord],
    params: Option<&str>,
    call: Call<'_>,
) -> Result<Value> {
    use Route as R;
    let route = call.route;
    if !catalog.route(route).enabled {
        return Err(Error::Unmeasured);
    }
    let Some(first) = rows.first() else {
        return Err(match route {
            R::InputCapture => InputError::Framing.into(),
            R::EffectStop | R::LocationPlay | R::LocationStop => EffectError::Framing.into(),
            R::HaloAction | R::BombBeep => NotificationError::Framing.into(),
            R::MeleeImpact => MeleeError::Framing.into(),
            R::TripWire => Error::Hit(hit_result::Error::Framing),
            R::ArmorClearOwner | R::ArmorSetLife | R::ArmorSetOwner => Error::Health,
            _ => Error::Declaration,
        });
    };
    if matches!(route, R::ResetForRespawn | R::Resurrect)
        && actors::unmeasured(catalog, route, &first.group_path)
    {
        return Err(Error::Unmeasured);
    }
    let p = Proof::function(catalog, live.schema, route, first)?;
    if matches!(route, R::HaloAction | R::BombBeep) {
        return notification(p, live, rows, params, call.payload);
    }
    if route != R::ArmorClearOwner {
        require(params == p.param_group())?
    }
    let class = call.actor_class.as_deref();
    let bits = call.payload;
    match route {
        R::InputCapture => input(p, rows, bits),
        R::EffectStop => stop(p, rows, bits),
        R::MeleeImpact => melee_call(p, rows, bits),
        R::TripWire => trip(p, rows, bits),
        R::RiftStartTimer => timer(p, rows, bits),
        R::ArmorClearOwner | R::ArmorSetLife | R::ArmorSetOwner => actors::armor(p, rows, bits),
        R::ResetForRespawn | R::Resurrect => actors::spawn(p, rows, bits, class),
        R::LocationPlay | R::LocationStop => location::decode(p, rows, bits, class),
        R::DamageBase | R::DamagePoint | R::Heal | R::OverhealDecay | R::SectionLifeChange => {
            health::decode(p, rows, bits, class)
        }
        _ => Err(Error::Unmeasured),
    }
}

/// Verify the retained player and input data projections independently of
/// the original call. The caller supplies the decoded player identifier.
pub fn input_rows(rows: &[FieldRecord], id: i32) -> Result<(&FieldRecord, &FieldRecord)> {
    let [player, data] = rows else {
        return Err(InputError::Framing.into());
    };
    require(
        player.actor_net_guid != 0
            && player.actor_net_guid & 1 == 0
            && player.object_net_guid.is_none()
            && player.group_path.as_ref()
                == "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C_ClassNetCache"
            && same_source(player, data)
            && player.handle == 0
            && data.handle == 0
            && player.field_name.as_deref()
                == Some("ClientReplayReceiveInputEventProcessingCapture.PlayerID")
            && data.field_name.as_deref()
                == Some("ClientReplayReceiveInputEventProcessingCapture.InputEventData")
            && player.compatible_checksum == Some(2396673102)
            && data.compatible_checksum == Some(2690731358),
    )?;
    if player.bit_count != 32
        || player.value_i64() != Some(i64::from(id))
        || player.raw_bits.as_deref() != Some(id.to_le_bytes().as_slice())
        || !data.value.is_none()
        || data.bit_count % 8 != 0
        || data.raw_bits.as_deref().map(<[u8]>::len) != Some((data.bit_count / 8) as usize)
    {
        return Err(InputError::Framing.into());
    }
    Ok((player, data))
}

pub(in crate::wire) fn input(
    p: Proof<'_>,
    rows: &[FieldRecord],
    bits: Cursor<'_>,
) -> Result<Value> {
    let layout =
        input_event::Layout::for_branch(p.catalog.build.branch()).ok_or(Error::Unmeasured)?;
    let capture = layout.decode_rpc(bits.clone())?;
    let (player, data) = input_rows(rows, capture.player_id)?;
    if !arguments(bits, [(0, player), (1, data)]) {
        return Err(InputError::Framing.into());
    }
    Ok(Value::InputCapture(capture))
}

fn stop(p: Proof<'_>, rows: &[FieldRecord], bits: Cursor<'_>) -> Result<Value> {
    let layout = continuous_effects::Layout::from(p.catalog.build);
    let stop = layout.decode_stop(bits)?;
    let first = &rows[0];
    require(component(p.schema, first) == Some("EffectManager"))?;
    let mut fields = rows.iter();
    let mut take = |slot, width| {
        let r = fields.next().ok_or(EffectError::Framing)?;
        p.parameter(first, r, slot)?;
        if r.bit_count != width {
            return Err(Error::ContinuousEffect(EffectError::Framing));
        }
        Ok(r)
    };
    let width = stop.source_id.bit_count();
    let (id, source) = if layout.source_first() {
        let source = take(0, width)?;
        (take(1, 64)?, source)
    } else {
        (take(0, 64)?, take(1, width)?)
    };
    let local = take(2, 1)?;
    let transient = take(3, 1)?;
    if id.value_i64() != Some(stop.effect_id)
        || source.value_str() != Some(stop.source_id.as_str())
        || local.value_bool() != Some(stop.local)
        || transient.value_bool() != Some(stop.transient)
    {
        return Err(EffectError::Value.into());
    }
    if let Some(kind) = stop.stop_effect_type {
        if crate::wire::code(take(5, 2)?, 2) != Some(kind) {
            return Err(EffectError::Value.into());
        }
    }
    if let Some(time) = stop.stop_movement_time {
        if take(6, 32)?.value_f64().map(f64::to_bits) != Some(f64::from(time).to_bits()) {
            return Err(EffectError::Value.into());
        }
    }
    if fields.next().is_some() {
        return Err(EffectError::Framing.into());
    }
    Ok(Value::EffectStop(stop))
}

pub(in crate::wire) fn melee_owner(
    schema: vrf_records::PacketSchema<'_>,
    row: &FieldRecord,
) -> bool {
    let name = component(schema, row).and_then(|s| s.strip_prefix("MeleeAttackState"));
    row.actor_net_guid & 1 == 0 && matches!(name, Some("_Alt" | "1" | "2" | "3" | "4" | "5"))
}

fn melee_call(p: Proof<'_>, rows: &[FieldRecord], bits: Cursor<'_>) -> Result<Value> {
    let impact = melee::decode_rpc(bits.clone())?;
    let first = &rows[0];
    require(
        melee_owner(p.schema, first)
            && rows.len() == 1 + usize::from(impact.was_backstab.is_some()),
    )?;
    for (h, row) in (0..).zip(rows) {
        p.parameter(first, row, h)?;
    }
    if !first.value.is_none()
        || rows
            .get(1)
            .is_some_and(|r| r.value_bool() != impact.was_backstab)
        || !arguments(bits, (0..).zip(rows))
    {
        return Err(MeleeError::Framing.into());
    }
    require(hit_references(p.schema, &impact.hit))?;
    Ok(Value::MeleeImpact(Box::new(impact)))
}

fn trip(p: Proof<'_>, rows: &[FieldRecord], bits: Cursor<'_>) -> Result<Value> {
    let hits = hit_result::trip_wire(bits.clone()).map_err(Error::Hit)?;
    if rows.len() != 2 {
        return Err(Error::Hit(hit_result::Error::Framing));
    }
    for (h, row) in (0..).zip(rows) {
        p.parameter(&rows[0], row, h)?;
        require(hit_owner(row))?;
    }
    require(hits.iter().all(|v| hit_references(p.schema, v)))?;
    if !arguments(bits, (0..).zip(rows)) {
        return Err(Error::Hit(hit_result::Error::Framing));
    }
    Ok(Value::TripWire(Box::new(hits)))
}

fn timer(p: Proof<'_>, rows: &[FieldRecord], bits: Cursor<'_>) -> Result<Value> {
    let [first, second] = rows else {
        return Err(Error::Declaration);
    };
    require(
        first.actor_net_guid & 1 == 0
            && component(p.schema, first) == Some("Comp_Rift_X_RiftTracker")
            && arguments(bits, (0..).zip(rows)),
    )?;
    let word = |h, row: &FieldRecord| {
        p.parameter(first, row, h)?;
        require(row.value.is_none() && row.bit_count == 64)?;
        row.raw_bits
            .as_deref()
            .and_then(|b| b.try_into().ok())
            .ok_or(Error::Declaration)
    };
    Ok(Value::RiftStartTimer(RiftTimer::arguments(
        word(0, first)?,
        word(1, second)?,
    )?))
}

fn notification(
    p: Proof<'_>,
    live: LiveSchema<'_>,
    rows: &[FieldRecord],
    params: Option<&str>,
    bits: Cursor<'_>,
) -> Result<Value> {
    let [row] = rows else {
        return Err(NotificationError::Framing.into());
    };
    let beep = p.route == Route::BombBeep;
    require(
        row.actor_net_guid != 0 && row.actor_net_guid & 1 == 0 && row.object_net_guid.is_none(),
    )?;
    let decoder = if beep {
        Notification::MulticastBeep
    } else {
        Notification::UpdateHalosEvent
    };
    let code = decoder.decode_rpc(bits)?;
    if beep && p.catalog.build.version() == "13.09" && code.is_some() {
        return Err(Error::Unmeasured);
    }
    if code.is_none() && params.is_none() {
        // Omissions without a selected parameter group are only safe when
        // no live candidate exists, including any inherited declaration.
        let groups = live.groups.ok_or(Error::Declaration)?;
        require(!groups.iter().any(|g| {
            g.path
                .rsplit_once(':')
                .is_some_and(|(_, n)| n == p.root.name)
        }))?;
    } else {
        require(params == p.param_group())?;
        p.at(DeclarationKind::Parameter, 0)?;
    }
    if let Some(v) = code {
        p.parameter(row, row, 0)?;
        // Both calls may have projected arguments. Check the scalar against
        // its preserved window and the independently decoded complete call.
        if crate::wire::code(row, decoder.width()) != Some(v) {
            return Err(NotificationError::Framing.into());
        }
    } else if !row.value.is_none()
        || row.field_name.as_deref() != Some(p.root.name)
        || row.compatible_checksum.is_some()
        || row.bit_count != 9
        || row.raw_bits.as_deref() != Some(&[0, 0][..])
    {
        return Err(NotificationError::Framing.into());
    }
    Ok(if beep {
        Value::BombBeep(code)
    } else {
        Value::HaloAction(code)
    })
}
