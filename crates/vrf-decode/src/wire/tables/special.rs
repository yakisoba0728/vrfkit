#![forbid(unsafe_code)]

//! Routes with evidence beyond a reflection binding, including package
//! ownership, enumerated gun requests, and paired RPC arguments.

use super::{Decoder, Output, Scope, enums};
use crate::{
    Catalog, Route, hit_result,
    wire::{
        RiftTimer, Value,
        checks::{Proof, component},
        parameters, properties,
    },
};
use vrf_records::{FieldRecord, FieldValue, PacketSchema};

pub(super) fn project(
    decoder: Decoder,
    scope: Scope,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    name: &str,
    out: &mut Output<'_>,
) -> Option<FieldValue> {
    let catalog = decoder.catalog(scope);
    match name {
        "TriggerVOLineToTeam.Event"
        | "TriggerVOLineToTeam.Priority"
        | "TriggerVOLineToAll.Event"
        | "TriggerVOLineToAll.Priority" => {
            let declaration = schema.declaration(row)?;
            let route = parameters::identify(row)?;
            let value = parameters::decode(
                catalog,
                schema,
                route,
                row,
                declaration.group_path,
                declaration.handle,
            )
            .ok()?;
            match value {
                Value::VoiceEvent(v) => Some(FieldValue::I64(v.net_guid.into())),
                Value::VoicePriority { code, .. } => Some(FieldValue::I64(code.into())),
                _ => None,
            }
        }
        "EntranceResults" | "ExitResults" | "LastRevealSource" => {
            let route = Route::property(&row.group_path, name)?;
            match properties::property(catalog, schema, route, row).ok()? {
                Value::Hit(hit) => out.hit(&hit),
                Value::LastRevealSource(id) => Some(FieldValue::I64(id.into())),
                _ => None,
            }
        }
        "NetMulticastMakeGunRequest.RequestState"
        | "NetMulticastCancelGunRequest.RequestState"
        | "NetMulticastFulfillGunRequest.RequestState" => {
            let code = enums::Decoder::from(decoder.build())
                .decode(schema, row, scope)?
                .ok()?;
            match code {
                enums::Update::Direct(code) if code.observed() => {
                    Some(FieldValue::I64(code.value.into()))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

pub(super) fn trip(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    first: &mut FieldRecord,
    second: &mut FieldRecord,
    out: &mut Output<'_>,
) -> Option<()> {
    let proof = Proof::function(catalog, schema, Route::TripWire, first).ok()?;
    let marker = |row: &FieldRecord, h| {
        proof.parameter(first, row, h).ok()?;
        if !properties::hit_owner(row) {
            return None;
        }
        let hit = hit_result::Kind::TripWireMarker
            .decode(row.raw_bits.as_deref()?, row.bit_count)
            .ok()?;
        properties::hit_references(schema, &hit).then_some(hit)
    };
    let a = marker(first, 0)?;
    let b = marker(second, 1)?;
    if a.face_index.is_some() == b.face_index.is_some() {
        return None;
    }
    let values = (out.hit(&a)?, out.hit(&b)?);
    (first.value, second.value) = values;
    Some(())
}

pub(super) fn timer(
    decoder: Decoder,
    scope: Scope,
    schema: PacketSchema<'_>,
    first: &mut FieldRecord,
    second: &mut FieldRecord,
) -> Option<()> {
    let proof =
        Proof::function(decoder.catalog(scope), schema, Route::RiftStartTimer, first).ok()?;
    if first.actor_net_guid & 1 != 0 || component(schema, first) != Some("Comp_Rift_X_RiftTracker")
    {
        return None;
    }
    let word = |row: &FieldRecord, h| {
        proof.parameter(first, row, h).ok()?;
        decoder.scalar(schema, row, scope)?.ok()?;
        row.raw_bits.as_deref()?.try_into().ok()
    };
    let timer = RiftTimer::arguments(word(first, 0)?, word(second, 1)?).ok()?;
    first.value = FieldValue::F64(timer.recharge_end_time);
    second.value = FieldValue::F64(timer.recharge_seconds);
    Some(())
}
