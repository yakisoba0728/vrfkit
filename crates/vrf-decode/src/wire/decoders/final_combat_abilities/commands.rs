#![forbid(unsafe_code)]

//! A zero-length signal and a nine-bit omitted parameter list carry
//! different evidence. Only the latter gets an explicit omission marker.

use super::{Projector, Text};
use crate::wire::{
    Call, HALO_RPC, Route, Scope, Value, calls,
    checks::component,
    reflection::{Body, InstanceCall, MemberValue, Value as Scalar},
};
use std::fmt::{self, Write};
use vrf_base::{Cursor, json::ascii};
use vrf_records::{FieldRecord, FieldValue, PacketSchema, Registry};

const DAGGERS: &str = "/Game/Characters/Wushu/S0/Ability_X/Ability_Wushu_X_Dagger_Production.Ability_Wushu_X_Dagger_Production_C";

impl Projector {
    pub(super) fn omitted(
        &self,
        registry: &Registry,
        row: &FieldRecord,
        out: &mut Text,
    ) -> Option<FieldValue> {
        let raw = row.raw_bits.as_deref()?;
        if self.scope != Scope::Main
            || row.bit_count != 9
            || raw != [0, 0]
            || row.compatible_checksum.is_some()
            || row.actor_net_guid & 1 != 0
        {
            return None;
        }
        let method = row.field_name.as_deref()?;
        let schema = registry.packet_schema();
        let class = self.class(row)?;
        if method == "Multicast Update Daggers" {
            if class != DAGGERS || component(schema, row) != Some("Comp_Wushu_X_DaggerResource") {
                return None;
            }
        } else if row.group_path.strip_suffix("_ClassNetCache")? != class {
            return None;
        }
        let rows = std::slice::from_ref(row);
        if method == HALO_RPC {
            // Use the notification reader, including its inherited declaration
            // and the case where no parameter group has been exported yet.
            let params =
                registry.rpc_parameter_group(&row.group_path, method, |_, g| g.path.as_str());
            let call = Call {
                route: Route::HaloAction,
                payload: Cursor::with_bit_len(raw, row.bit_count.into()).ok()?,
                actor_class: None,
            };
            let Value::HaloAction(None) = calls::decode(
                self.decoder.catalog(self.scope),
                registry.into(),
                rows,
                params,
                call,
            )
            .ok()?
            else {
                return None;
            };
        } else {
            let call = self
                .decoder
                .method_call(schema, self.scope, rows, raw, row.bit_count)
                .ok()?;
            if call.method.body != Body::Omitted {
                return None;
            }
        }
        out.omitted(method).ok()?;
        Some(out.finish())
    }

    pub(super) fn instance(
        &self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        out: &mut Text,
    ) -> Option<FieldValue> {
        if self.scope != Scope::Main {
            return None;
        }
        // The native map cache may have supplied the selector already.
        // For whole-call rows the catalog reader checks the bounded selector,
        // packed body length, parameter mask and every live declaration.
        let open = self.open(row.channel_index, row.actor_net_guid)?;
        let call = self
            .decoder
            .instance_call(schema, row, self.scope, Some(open))?
            .ok()?;
        match (call.method.name, call.method.body) {
            ("MulticastStopTimer" | "ClientResetStateMachine", Body::ZeroBits) => {
                write!(
                    out,
                    r#"{{"method":{},"arguments":{{}}}}"#,
                    ascii(call.method.name)
                )
                .ok()?;
            }
            ("MulticastSetTimerDuration", Body::Omitted)
                if row.group_path.as_ref() == "ExpandTimer" =>
            {
                out.omitted(call.method.name).ok()?;
            }
            (_, Body::Parameters) => out.argument(&call).ok()?,
            _ => return None,
        }
        Some(out.finish())
    }
}

impl Text {
    fn omitted(&mut self, name: &str) -> fmt::Result {
        write!(
            self,
            r#"{{"method":{},"omitted":true,"arguments":{{}}}}"#,
            ascii(name)
        )
    }

    fn argument(&mut self, call: &InstanceCall) -> fmt::Result {
        let [arg] = call.arguments.as_slice() else {
            return Err(fmt::Error);
        };
        let name = call.method.name;
        write!(
            self,
            r#"{{"method":{},"arguments":{{{}:"#,
            ascii(name),
            ascii(arg.name)
        )?;
        use MemberValue::Scalar as Atom;
        match (name, arg.name, &arg.value) {
            ("MulticastSetNetExpireTime", "NewNetExpireTime", Atom(Scalar::F32(seconds)))
            | ("MulticastSetTimerDuration", "NewDuration", Atom(Scalar::F32(seconds))) => {
                write!(self, "{:?}", f64::from(*seconds))?;
            }
            ("MulticastTransitionToState", "NewState", Atom(Scalar::Code(code))) => {
                write!(self, "{code}")?;
            }
            (
                "MulticastRespondToValidSingleMapClick",
                "ClickedLocation",
                Atom(Scalar::Vector(p)),
            ) => {
                self.vector(p.to_array())?;
            }
            ("MulticastRespondToValidMapClick", "WorldLocation", MemberValue::Array(_)) => {
                // The instance reader requires a dense array of one or two
                // points. Array order therefore preserves every index.
                self.write_char('[')?;
                for (i, point) in call.map_locations().ok_or(fmt::Error)?.iter().enumerate() {
                    if i != 0 {
                        self.write_char(',')?;
                    }
                    self.vector(point.to_array())?;
                }
                self.write_char(']')?;
            }
            _ => return Err(fmt::Error),
        }
        self.write_str("}}")
    }
}
