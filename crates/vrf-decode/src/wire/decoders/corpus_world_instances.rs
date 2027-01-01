#![forbid(unsafe_code)]

//! Table companions for anonymous world and component writes. The source
//! handles and absent declarations stay on the original rows. A declaration
//! on a supporting class is evidence for a value, never a replacement name.

use crate::wire::{
    reflection::{Body, Decoder, Delta, InstanceCall, MemberValue, Value},
    same_source,
};
use crate::{BuildId, Scope, is_zero_padded};
use std::fmt::Write;
use vrf_base::json::ascii;
use vrf_data::{client::ROLE_FIELDS, reflection::UNBOUND_ROLES};
use vrf_records::{
    ActorRecord, FieldRecord, FieldValue, FxHashMap, PacketSchema,
    UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as WHOLE,
};

const SHOOTABLE: &str =
    "/Game/Environment/Plummet/Blueprints/RespawningPlummetShootable.RespawningPlummetShootable_C";
const JOURNAL: &str = "/Game/GameObjects/InteractiveObjects/BP_Journal.BP_Journal_C";
const TARGETING: &str = "/Script/ShooterGame.MapTargetingStateComponent";

/// Each main stream and each checkpoint has independent channel lifetimes.
pub struct Projector {
    decoder: Decoder,
    scope: Scope,
    live: FxHashMap<u32, ActorRecord>,
    previous: Option<u32>,
}

impl Projector {
    #[must_use]
    pub fn new(build: BuildId, scope: Scope) -> Self {
        Self {
            decoder: build.into(),
            scope,
            live: FxHashMap::default(),
            previous: None,
        }
    }

    /// Consume a complete packet, including actor-only opens and closes.
    /// A mixed or out-of-order batch invalidates the stream's lifetime proof.
    pub fn packet(
        &mut self,
        schema: PacketSchema<'_>,
        actors: &[ActorRecord],
        fields: &mut [FieldRecord],
    ) {
        let mut ids = actors
            .iter()
            .map(|a| a.packet_id)
            .chain(fields.iter().map(|r| r.packet_id));
        let Some(id) = ids.next() else { return };
        if self.previous.is_some_and(|last| last >= id) || ids.any(|other| other != id) {
            self.previous = Some(u32::MAX);
            return;
        }
        self.previous = Some(id);
        for actor in actors.iter().filter(|a| a.event == "open") {
            if self
                .live
                .insert(actor.channel_index, actor.clone())
                .is_some()
            {
                self.previous = Some(u32::MAX);
                return;
            }
        }
        if fields.iter().any(candidate) {
            let mut remaining = crate::wire::remaining_field_bytes(fields);
            for i in 0..fields.len() {
                let rest = &mut fields[i..];
                let row = &rest[0];
                if !candidate(row) {
                    continue;
                }
                let Some(open) = self
                    .live
                    .get(&row.channel_index)
                    .filter(|a| a.actor_net_guid == row.actor_net_guid)
                else {
                    continue;
                };
                if row.field_name.is_none()
                    && row.handle == 3
                    && UNBOUND_ROLES
                        .iter()
                        .any(|s| s.instance.matches_name(&row.group_path))
                {
                    self.roles(schema, open, rest);
                    continue;
                }
                if let Some(value) = self.project(schema, open, row) {
                    if let FieldValue::Str(s) = &value {
                        let Some(left) = remaining.checked_sub(s.len()) else {
                            continue;
                        };
                        remaining = left;
                    }
                    rest[0].value = value;
                }
            }
        }
        for actor in actors
            .iter()
            .filter(|a| matches!(a.event, "close" | "dormant"))
        {
            if self
                .live
                .get(&actor.channel_index)
                .is_some_and(|a| a.actor_net_guid == actor.actor_net_guid)
            {
                self.live.remove(&actor.channel_index);
            }
        }
    }

    fn project(
        &self,
        schema: PacketSchema<'_>,
        open: &ActorRecord,
        row: &FieldRecord,
    ) -> Option<FieldValue> {
        let name = row
            .group_path
            .split_once("_UAID_")
            .map_or(row.group_path.as_ref(), |(base, _)| base);
        if row.field_name.is_some() {
            if self.scope != Scope::Main
                || !matches!(
                    name,
                    "RespawningPlummetShootable3"
                        | "BombDestination2_1"
                        | "MyButton_C"
                        | "Switch_BlackMarket_3"
                        | "TimedDoorEvac5_0"
                        | "DisappearAndEQS"
                        | "StartTeleportAndCheckDestination_TeleportExecute"
                )
            {
                return None;
            }
            // The instance reader checks registration, the live cache bound,
            // bounded selector, minimal lengths, declaration CRCs and body.
            let call = self
                .decoder
                .instance_call(schema, row, self.scope, Some(open))?
                .ok()?;
            return command(&call);
        }
        match (name, row.handle) {
            ("RespawningPlummetShootable" | "RespawningPlummetShootable3", 16)
            | ("BP_Journal_Tablet_C_2" | "BP_Journal_Tablet_C_6", 15)
            | ("AbilityCooldownComp", 3..=5 | 7)
            | (
                "Flash Duration Increase Timer"
                | "BeforePostRoundTransitionSyncTimer"
                | "WindupTimer"
                | "Bubble Timer"
                | "HatTravelDelay",
                3,
            )
            | (TARGETING, 2) => {}
            _ => return None,
        }
        let property = self
            .decoder
            .instance_property(schema, row, self.scope, Some(open))?
            .ok()?;
        match property.value {
            MemberValue::Scalar(Value::Flag(v)) => Some(FieldValue::Bool(v)),
            MemberValue::Scalar(Value::F32(v)) => Some(FieldValue::F64(v.into())),
            MemberValue::Scalar(Value::F64(v)) => Some(FieldValue::F64(v)),
            MemberValue::Scalar(Value::Vector(v)) => Some(FieldValue::Str(v.to_string())),
            MemberValue::Array(delta) => {
                let binding = property.binding;
                let group = schema.group(binding.group.support)?;
                // The tablet can clear its array before exporting any child.
                // A checked parent and exactly two packed zeroes prove that
                // operation. Never ignore a contradictory child declaration.
                if binding.value.name == "StopInteractionGameObjects"
                    && delta.capacity == 0
                    && delta.edits.is_empty()
                    && group.get_field(16).is_none()
                    && row.bit_count == 16
                    && row.raw_bits.as_deref() == Some(&[0, 0][..])
                {
                    return Some(FieldValue::Str(r#"{"capacity":0,"edits":[]}"#.into()));
                }
                let child =
                    group.repeated_array_element(row.handle, binding.value.child_type?, None)?;
                if Some(child.compatible_checksum) != binding.value.child_checksum {
                    return None;
                }
                let owner_level = schema.guid(row.actor_net_guid)?.1?;
                references(schema, owner_level, &delta, child.handle, &child.name)
            }
            _ => None,
        }
    }

    // These placed actors lack a direct export group. Prove the inherited
    // role pair together, without granting either instance a class binding.
    fn roles(
        &self,
        schema: PacketSchema<'_>,
        open: &ActorRecord,
        rest: &mut [FieldRecord],
    ) -> Option<()> {
        let [remote, local] = rest.first_chunk_mut::<2>()?;
        let spec = UNBOUND_ROLES
            .iter()
            .find(|s| s.instance.matches_name(&remote.group_path))?;
        if !spec.coverage.contains(self.decoder.build(), self.scope)
            || !spec.instance.registered(
                &remote.group_path,
                remote.actor_net_guid,
                remote.object_net_guid,
                open.class_path.as_deref(),
                |id| schema.guid(id),
            )
            || !same_source(remote, local)
            || !candidate(local)
            || local.field_name.is_some()
            || local.handle != 12
            || crate::wire::code(remote, 3) != Some(1)
            || crate::wire::code(local, 3) != Some(3)
            || schema.group(&remote.group_path).is_some()
        {
            return None;
        }
        let (_, Some(level)) = schema.guid(remote.actor_net_guid)? else {
            return None;
        };
        let (_, Some(world)) = schema.guid(level)? else {
            return None;
        };
        let (_, Some(package)) = schema.guid(world)? else {
            return None;
        };
        if level & world & package & 1 == 0 || schema.guid(package) != Some((spec.package, None)) {
            return None;
        }
        let (support, slots) = match spec.instance.name {
            "StaticMeshActor" => {
                let group = schema.group(SHOOTABLE)?;
                if schema.field(SHOOTABLE, 16) != Some(("Wires", 2412573141))
                    || group
                        .repeated_array_element(16, "AStaticMeshActor*", None)?
                        .compatible_checksum
                        != 2457482947
                {
                    return None;
                }
                (SHOOTABLE, 20)
            }
            "LiveStory_Email_3" => (JOURNAL, 19),
            _ => return None,
        };
        if schema.slot_count(support) != Some(slots)
            || !ROLE_FIELDS
                .iter()
                .all(|&(h, n, c)| schema.field(support, h) == Some((n, c)))
        {
            return None;
        }
        remote.value = FieldValue::I64(1);
        local.value = FieldValue::I64(3);
        Some(())
    }
}

fn candidate(row: &FieldRecord) -> bool {
    row.value.is_none()
        && row.compatible_checksum.is_none()
        && matches!(row.field_name.as_deref(), None | Some(WHOLE))
        && row.bit_count > 0
        && row
            .raw_bits
            .as_deref()
            .is_some_and(|b| is_zero_padded(b, row.bit_count))
}

fn command(call: &InstanceCall) -> Option<FieldValue> {
    let name = ascii(call.method.name);
    let args = match (
        call.method.name,
        call.method.body,
        call.arguments.as_slice(),
    ) {
        (
            "MulticastRoundBegin"
            | "RoundBeginBroadcast"
            | "MulticastCleanupActiveEffects"
            | "PlaySequence"
            | "StopSequence"
            | "ToggleLightOn"
            | "ToggleLightOff"
            | "MulticastFailState",
            Body::ZeroBits,
            [],
        ) => String::new(),
        (
            "OnPhaseChangeEvent" | "OnDie" | "MulticastActivateBombSiteEffects",
            Body::Parameters,
            [arg],
        ) => {
            let v = match (arg.name, &arg.value) {
                ("NewPhase", MemberValue::Scalar(Value::Code(n))) => n.to_string(),
                ("DamageCauser", MemberValue::Scalar(Value::NetGuid(id))) => id.to_string(),
                ("BombLocation", MemberValue::Scalar(Value::Vector(v))) => {
                    format!("[{:?},{:?},{:?}]", v.x, v.y, v.z)
                }
                _ => return None,
            };
            format!("{}:{v}", ascii(arg.name))
        }
        _ => return None,
    };
    Some(FieldValue::Str(format!(
        r#"{{"method":{name},"arguments":{{{args}}}}}"#
    )))
}

// Both layouts have one reference per transmitted edit. Keep sparse
// indices, explicit clears and resize-only updates distinct.
fn references(
    schema: PacketSchema<'_>,
    owner_level: u32,
    delta: &Delta,
    handle: u32,
    name: &str,
) -> Option<FieldValue> {
    // Only the three static wires and the small dynamic interaction list
    // have measured declarations here. These bounds also cap scratch text.
    match name {
        "Wires" if delta.capacity == 3 && delta.edits.len() == 3 => {}
        "StopInteractionGameObjects" if delta.capacity <= 2 => {}
        _ => return None,
    }
    let mut text = format!(r#"{{"capacity":{},"edits":["#, delta.capacity);
    for (i, edit) in delta.edits.iter().enumerate() {
        let [member] = edit.members.as_slice() else {
            return None;
        };
        let MemberValue::Scalar(Value::NetGuid(id)) = member.value else {
            return None;
        };
        if member.field.handle != handle {
            return None;
        }
        if name == "Wires" {
            let (target, level) = schema.guid(id)?;
            if level != Some(owner_level)
                || !UNBOUND_ROLES.iter().any(|s| {
                    s.instance.name == "StaticMeshActor" && s.instance.matches_name(target)
                })
            {
                return None;
            }
        } else if id & 1 != 0 {
            return None;
        }
        if i > 0 {
            text.push(',');
        }
        write!(
            text,
            r#"{{"index":{},"members":[{{"handle":{handle},"name":{},"value":{id}}}]}}"#,
            edit.index,
            ascii(name)
        )
        .ok()?;
    }
    text.push_str("]}");
    Some(FieldValue::Str(text))
}
