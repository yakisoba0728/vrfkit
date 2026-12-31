#![forbid(unsafe_code)]

//! Add typed companions to table rows after the packet's declarations are
//! final. A projector belongs to one ordered stream, including a fresh one
//! for each checkpoint. It never discards raw evidence or rewrites a value.

mod format;
mod indexed;
mod select;
mod special;

use super::{Packet, Scope, aliases, enums, reflection};
use crate::{BuildId, is_zero_padded};
use format::Output;
use reflection::{Decoder, InstanceReader, MemberValue};
use vrf_records::{ActorRecord, FieldRecord, FieldValue, PacketSchema, Registry};

/// The instance reader follows actor opens and closes even on packets
/// without any eligible rows. Broken ordering invalidates that evidence.
pub struct Projector {
    decoder: Decoder,
    scope: Scope,
    instances: Option<InstanceReader>,
}

impl Projector {
    #[must_use]
    pub fn new(build: BuildId, scope: Scope) -> Self {
        let decoder = Decoder::from(build);
        Self {
            decoder,
            scope,
            instances: Some(decoder.instances(scope)),
        }
    }

    /// Project a complete packet from the table writer. Only an empty
    /// value column with a captured, exactly padded payload is eligible.
    pub fn packet(
        &mut self,
        registry: &Registry,
        actors: &[ActorRecord],
        fields: &mut [FieldRecord],
    ) {
        let schema = registry.packet_schema();
        let mut out = Output::new(schema, fields);
        if let Some(reader) = &mut self.instances {
            match reader.packet(Packet::new(schema, fields, actors)) {
                Ok(packet) => {
                    for item in packet.properties {
                        let row = &mut fields[item.row_index];
                        let Ok(property) = item.value else { continue };
                        if !eligible(row) || !select::instance_property(property.binding) {
                            continue;
                        }
                        let value = match property.value {
                            MemberValue::Scalar(v) => out.scalar(v),
                            MemberValue::Array(d) => out.array(property.binding.group.support, &d),
                            _ => None,
                        };
                        if let Some(value) = value {
                            row.value = value;
                        }
                    }
                    for item in packet.calls {
                        let row = &mut fields[item.row_index];
                        let Ok(call) = item.value else { continue };
                        if eligible(row) && select::instance_method(call.method.name) {
                            if let Some(value) = out.call(&call) {
                                row.value = value;
                            }
                        }
                    }
                }
                Err(_) => self.instances = None,
            }
        }
        for i in 0..fields.len() {
            let (before, rest) = fields.split_at_mut(i);
            let Some((row, after)) = rest.split_first_mut() else {
                break;
            };
            if !eligible(row) {
                continue;
            }
            if row.field_name.as_deref() == Some("SetTripWireLocation.HitResultMarker1") {
                if let Some(second) = after.first_mut().filter(|r| eligible(r)) {
                    special::trip(
                        self.decoder.catalog(self.scope),
                        schema,
                        row,
                        second,
                        &mut out,
                    );
                }
                continue;
            }
            if row.field_name.as_deref() == Some("MultiCastStartTimer.NewRefeshTime") {
                if let Some(second) = after.first_mut().filter(|r| eligible(r)) {
                    special::timer(self.decoder, self.scope, schema, row, second);
                }
                continue;
            }
            if let Some(value) = self.project(schema, row, before, &mut out) {
                row.value = value;
            }
        }
    }

    fn project(
        &self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        prior: &mut [FieldRecord],
        out: &mut Output,
    ) -> Option<FieldValue> {
        let decoder = self.decoder;
        let scope = self.scope;
        let Some(name) = row.field_name.as_deref() else {
            return self.alias(schema, row);
        };
        if row.compatible_checksum.is_none() {
            if name == super::UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME
                && row.group_path.as_ref() == "/Script/DynamicVolume.GroundVolumeComponent"
            {
                return out.ground(&decoder.ground_volume(schema, row, scope)?.ok()?);
            }
            if row.bit_count != 9 || !select::omitted(name) {
                return None;
            }
            let call = decoder
                .method_call(
                    schema,
                    scope,
                    std::slice::from_ref(row),
                    row.raw_bits.as_deref()?,
                    row.bit_count,
                )
                .ok()?;
            return out.omitted(call.method.name);
        }
        if let Some(Ok(update)) = decoder.scalar(schema, row, scope) {
            if !select::scalar(update.binding) {
                return None;
            }
            // These references target dynamic components. The component
            // may first be registered in a later checkpoint block.
            if matches!(name, "CooldownTimer" | "TrailManager")
                && !matches!(update.value, reflection::Value::NetGuid(id)
                    if row.bit_count == 16 && id & 1 == 0 && id != row.actor_net_guid
                        && Some(id) != row.object_net_guid)
            {
                return None;
            }
            if let reflection::Value::Code(n) = update.value {
                if let Some(signature) = enums::signature(update.binding.compatible_checksum) {
                    if !signature.verifies(update.binding.field_name()) || !signature.observed(n) {
                        return None;
                    }
                }
            }
            return out.scalar(update.value);
        }
        if select::array(&row.group_path, name) {
            let update = decoder.array(schema, row, scope)?.ok()?;
            let group = update.binding.field_group();
            let value = out.array(group, &update.delta)?;
            if name == "KillData" {
                indexed::assists(row, prior, &update, out);
            }
            return Some(value);
        }
        special::project(decoder, scope, schema, row, name, out)
    }

    fn alias(&self, schema: PacketSchema<'_>, row: &FieldRecord) -> Option<FieldValue> {
        use aliases::Value::*;
        if row.compatible_checksum.is_some() || row.group_path.as_ref() == "Usable_FakeRift" {
            return None;
        }
        let candidate = aliases::Decoder::from(self.decoder.build())
            .decode(schema, row, self.scope)?
            .ok()?;
        Some(match candidate.value {
            Alive(x) | InternalBool(x) | Active(x) => FieldValue::Bool(x),
            Ammo(n) | MaxAmmo(n) | NumModes(n) => FieldValue::I64(n.into()),
            TrapState(code) if code.observed() => FieldValue::I64(code.value.into()),
            Icon(id) => FieldValue::I64(id.into()),
            _ => return None,
        })
    }
}

fn eligible(row: &FieldRecord) -> bool {
    row.value.is_none()
        && row
            .raw_bits
            .as_deref()
            .is_some_and(|raw| is_zero_padded(raw, row.bit_count))
}
