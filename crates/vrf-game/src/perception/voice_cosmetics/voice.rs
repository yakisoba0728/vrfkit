#![forbid(unsafe_code)]

use super::{Audience, VoiceLineEvent};
use vrf_data::{Catalog, DeclarationKey, DeclarationKind};
use vrf_decode::{
    reflection::{InstanceCall, MemberValue, MethodCall, Value},
    wire::VoiceRequest,
};
use vrf_records::{FieldRecord, PacketSchema};

fn label(
    schema: PacketSchema<'_>,
    id: u32,
    admitted: impl FnOnce(&str, &str) -> bool,
) -> Option<String> {
    let (name, Some(parent)) = schema.guid(id)? else {
        return None;
    };
    let (package, None) = schema.guid(parent)? else {
        return None;
    };
    (id & parent & 1 == 1
        && name.len() <= 256
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        && admitted(name, package))
    .then(|| name.to_owned())
}

pub(super) fn character(
    schema: PacketSchema<'_>,
    catalog: Catalog,
    row: &FieldRecord,
    call: &MethodCall,
) -> Option<VoiceLineEvent> {
    let v = call.voice_line()?;
    let m = call.method;
    let key = DeclarationKey::new(
        m.receiver,
        m.name,
        m.handle,
        m.compatible_checksum,
        DeclarationKind::Function,
    )?;
    let audience = match v.request {
        VoiceRequest::ToTeam => Audience::Team,
        VoiceRequest::ToAll => Audience::All,
        _ => return None,
    };
    let specific_allies = v
        .specific_allies
        .into_iter()
        .flat_map(|a| &a.delta.edits)
        .flat_map(|edit| &edit.members)
        .filter_map(|member| match member.value {
            MemberValue::Scalar(Value::NetGuid(id)) => Some(id),
            _ => None,
        })
        .collect();
    Some(VoiceLineEvent {
        round_number: None,
        time_ms: row.time_ms,
        packet_id: row.packet_id,
        speaker_actor_guid: row.actor_net_guid,
        speaker_player: None,
        audience,
        event_guid: v.event,
        vo_label: label(schema, v.event, |name, package| {
            catalog.voice_event(key, name, package)
        }),
        wait_on_character: v.wait_on_character,
        priority: v.priority,
        random_seed: v.random_seed,
        to_self: v.to_self,
        to_allies: v.to_allies,
        to_enemies: v.to_enemies,
        to_specific_allies: v.to_specific_allies,
        waits_on_announcer: v.waits_on_announcer,
        queue_timeout: v.queue_timeout,
        must_be_in_range_to_start: v.must_be_in_range_to_start,
        initial_delay: v.initial_delay,
        switch_count: v.switches.map(|s| s.delta.capacity),
        specific_allies,
    })
}

// Measured announcer suffixes are short, capitalized ASCII words. Bound
// the exposed text even when an untrusted package repeats the same name.
fn announcer_label(name: &str, package: &str) -> bool {
    let Some(suffix) = name.strip_prefix("Play_VO_Announcer_") else {
        return false;
    };
    (3..=32).contains(&suffix.len())
        && suffix
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_uppercase)
        && suffix.bytes().all(|b| b.is_ascii_alphabetic())
        && package.starts_with("/Game/WwiseAudio/Events/VO/")
        && package.rsplit('/').next() == Some(name)
}

// Announcers are unresolved component payloads with independent declarations.
// Their parameter slots move between releases. Use the validated names.
pub(super) fn announcer(
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    call: &InstanceCall,
) -> Option<VoiceLineEvent> {
    let m = call.method;
    let audience = match m.instance.name {
        "AttackerAnnouncer" => Audience::AttackerAnnouncer,
        "DefenderAnnouncer" => Audience::DefenderAnnouncer,
        _ => return None,
    };
    let arg = |name: &str| {
        call.arguments
            .iter()
            .find(|a| a.name == name)
            .map(|a| &a.value)
    };
    use MemberValue::{Array, Scalar};
    let (
        Scalar(Value::NetGuid(id)),
        Scalar(Value::Code(priority)),
        Scalar(Value::I32(seed)),
        Scalar(Value::F64(timeout)),
        Array(switches),
    ) = (
        arg("Event")?,
        arg("Priority")?,
        arg("RandomSeed")?,
        arg("QueueTimeout")?,
        arg("AkSwitchArray")?,
    )
    else {
        return None;
    };
    let flag = |name| match arg(name)? {
        Scalar(Value::Flag(value)) => Some(*value),
        _ => None,
    };
    Some(VoiceLineEvent {
        round_number: None,
        time_ms: row.time_ms,
        packet_id: row.packet_id,
        speaker_actor_guid: row.actor_net_guid,
        speaker_player: None,
        audience,
        event_guid: *id,
        vo_label: label(schema, *id, announcer_label),
        wait_on_character: None,
        priority: *priority,
        random_seed: *seed,
        to_self: flag("ToSelf"),
        to_allies: flag("ToAllies"),
        to_enemies: flag("ToEnemies"),
        to_specific_allies: None,
        waits_on_announcer: None,
        queue_timeout: Some(*timeout),
        must_be_in_range_to_start: None,
        initial_delay: None,
        switch_count: Some(switches.capacity),
        specific_allies: Vec::new(),
    })
}
