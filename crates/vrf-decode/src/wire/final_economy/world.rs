#![forbid(unsafe_code)]

//! Direct calls retain only their body. Level instances instead carry a
//! bounded method index and a packed body length inside a shared envelope.

use super::{Budget, Projector, Scope};
use crate::{
    Route,
    reflection::{Body, MemberValue, Value},
    wire::{BEEP_RPC, Call, Value as Evidence, calls},
};
use vrf_base::Cursor;
use vrf_records::{
    FieldRecord, FieldValue, Registry, UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as WHOLE,
};

const WINDOW: &str = "/Game/Interactable/WindowShield.WindowShield_C_ClassNetCache";
const PLATE: &str =
    "/Game/Interactable/WallPlates/RespawningWallPlate.RespawningWallPlate_C_ClassNetCache";

impl Projector {
    pub(super) fn world(
        &self,
        registry: &Registry,
        row: &FieldRecord,
        budget: &mut Budget,
    ) -> Option<FieldValue> {
        let schema = registry.packet_schema();
        match (row.group_path.as_ref(), row.field_name.as_deref()) {
            ("Drawbridge6", None) => {
                let property = self
                    .decoder
                    .instance_property(schema, row, self.scope, self.open(row))?
                    .ok()?;
                match property.value {
                    MemberValue::Scalar(Value::Flag(v)) => Some(FieldValue::Bool(v)),
                    MemberValue::Scalar(Value::Code(v)) => Some(FieldValue::I64(v.into())),
                    MemberValue::Scalar(Value::F32(v)) => Some(FieldValue::F64(v.into())),
                    MemberValue::Array(delta) => {
                        budget.delta(schema, property.binding.group.support, &delta)
                    }
                    _ => None,
                }
            }
            (
                "RespawningWallPlate2_2"
                | "RespawningWallPlate2_7"
                | "B_Site_Door_Switch_0"
                | "Switch_BlackMarket_5",
                Some(WHOLE),
            ) => {
                let call = self
                    .decoder
                    .instance_call(schema, row, self.scope, self.open(row))?
                    .ok()?;
                // The same switch carrier also transports animation, sound
                // and death commands. Only the resolved light methods apply.
                match call.method.name {
                    "OnPhaseChangeEvent"
                    | "RoundBeginBroadcast"
                    | "OnDie"
                    | "ToggleLightOn"
                    | "ToggleLightOff" => budget.instance(&call),
                    _ => None,
                }
            }
            (_, Some(BEEP_RPC)) | (WINDOW, Some("PlayDoorSounds")) | (PLATE, Some("OnDie")) => {
                self.omitted(registry, row, budget)
            }
            _ => None,
        }
    }

    fn omitted(
        &self,
        registry: &Registry,
        row: &FieldRecord,
        budget: &mut Budget,
    ) -> Option<FieldValue> {
        let raw = row.raw_bits.as_deref()?;
        if self.scope != Scope::Main || row.bit_count != 9 || raw != [0, 0] {
            return None;
        }
        let schema = registry.packet_schema();
        let name = row.field_name.as_deref()?;
        if name == BEEP_RPC {
            self.actor(row)?;
            let params =
                registry.rpc_parameter_group(&row.group_path, name, |_, g| g.path.as_str());
            let call = Call {
                route: Route::BombBeep,
                payload: Cursor::with_bit_len(raw, 9).ok()?,
                actor_class: None,
            };
            let value = calls::decode(
                self.decoder.catalog(self.scope),
                registry.into(),
                std::slice::from_ref(row),
                params,
                call,
            )
            .ok()?;
            if !matches!(value, Evidence::BombBeep(None)) {
                return None;
            }
        } else {
            // Static actors have no class path on the open. Require their
            // measured role registration on this level and live cache.
            let open = self.open(row)?;
            let (instance, _) = schema.guid(row.actor_net_guid)?;
            let class = row.group_path.strip_suffix("_ClassNetCache")?;
            let mut registrations = self
                .decoder
                .instance_bindings(instance, 3, self.scope)
                .filter(|b| {
                    b.group.support == class
                        && b.group.instance.registered(
                            instance,
                            row.actor_net_guid,
                            row.object_net_guid,
                            open.class_path.as_deref(),
                            |id| schema.guid(id),
                        )
                });
            registrations.next()?;
            if registrations.next().is_some() {
                return None;
            }
            let call = self
                .decoder
                .method_call(
                    schema,
                    self.scope,
                    std::slice::from_ref(row),
                    raw,
                    row.bit_count,
                )
                .ok()?;
            if call.method.body != Body::Omitted {
                return None;
            }
        }
        budget.omitted(name)
    }
}
