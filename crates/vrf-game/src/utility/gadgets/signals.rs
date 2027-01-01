#![forbid(unsafe_code)]

//! Join measured calls to the actor that received them, or to a deployed
//! actor referenced by an ability. Never select a gadget by proximity alone.
use super::{GadgetEventKind as Event, GadgetKind as Kind, capture::Track};
use crate::{
    RecordProvenance,
    abilities::lineage,
    actors::Actors,
    classes::{self, Agent, Category},
    counters::{declared, player},
    health::EvidenceKind,
    projection::one,
};
use vrf_base::Cursor;
use vrf_data::{BuildId, Scope};
use vrf_decode::{
    FRepMovement, FieldType, Value, health,
    reflection::{self, AbilityCommand, MethodCall},
};
use vrf_records::{CLASS_NET_CACHE_SUFFIX, FieldRecord, FxHashMap, PacketSchema};

const POSSESS: &str =
    "/Game/Characters/States/PossessableActorComponent.PossessableActorComponent_C";

fn movement(f: &FieldRecord) -> Option<[f64; 3]> {
    let (location, rotation) = match vrf_decode::resolve_field_type_with_checksum(
        &f.group_path,
        f.field_name.as_deref(),
        Some(f.handle),
        f.compatible_checksum,
    )? {
        FieldType::RepMovement { location, rotation } => (location, Some(rotation)),
        FieldType::StationaryRepMovement { location } => (location, None),
        _ => return None,
    };
    let raw = f.raw_bits.as_deref()?;
    if !vrf_decode::is_zero_padded(raw, f.bit_count) {
        return None;
    }
    let mut bits = Cursor::with_bit_len(raw, f.bit_count.into()).ok()?;
    let m = FRepMovement::read(&mut bits, location, rotation).ok()?;
    let point = m.location.to_array();
    (bits.at_end() && point.iter().all(|v| v.is_finite()) && f.value_str()? == m.to_string())
        .then_some(point)
}

fn component(schema: PacketSchema<'_>, f: &FieldRecord, name: &str) -> bool {
    f.object_net_guid.is_some_and(|id| {
        id != 0
            && id & 1 == 0
            && id != f.actor_net_guid
            && schema.guid(id) == Some((name, Some(f.actor_net_guid)))
    })
}

// Trap state 5 starts activation. A state 6 transition can interrupt that
// windup. Other codes include stealth and disabling, not terminal causes.
fn transition(track: &mut Track, t: u32, command: Option<AbilityCommand>) {
    match command {
        Some(AbilityCommand::TransitionToState(5)) => track.event(t, Event::Triggered),
        Some(AbilityCommand::TransitionToState(6))
            if !track.row.class_path.ends_with(".GameObject_Nox_WallTrap_C") =>
        {
            track.event(t, Event::Destroyed)
        }
        _ => {}
    }
}

pub(super) fn field(build: BuildId, schema: PacketSchema<'_>, f: &FieldRecord, track: &mut Track) {
    let t = f.time_ms;
    if let Some(open) = track.trap_open.as_deref() {
        if let Some(Ok(call)) =
            reflection::Decoder::from(build).instance_call(schema, f, Scope::Main, Some(open))
        {
            transition(track, t, call.ability_command());
            return;
        }
    }
    let actor = f.object_net_guid.is_none() && f.group_path.as_ref() == track.row.class_path;
    match f.field_name.as_deref() {
        Some("ReplicatedMovement")
            if actor && declared(schema, f, 10, "ReplicatedMovement", 2_749_104_612) =>
        {
            if let Some(point) = movement(f) {
                track.row.last_location = Some(point);
            }
        }
        Some("IsArmed")
            if actor
                && track.row.kind == Kind::Alarmbot
                && matches!(f.handle, 61..=63)
                && declared(schema, f, f.handle, "IsArmed", 3_166_326_863)
                && health::field_bool(f) == Ok(true) =>
        {
            track.event(t, Event::Triggered)
        }
        Some("IsBurrowed")
            if actor
                && track.row.kind == Kind::Alarmbot
                && matches!(f.handle, 60..=62)
                && declared(schema, f, f.handle, "IsBurrowed", 2_671_071_791)
                && health::field_bool(f) == Ok(true) =>
        {
            track.event(t, Event::Deployed)
        }
        Some("bAlive")
            if f.group_path.as_ref() == "/Script/ShooterGame.ChildDamageSectionComponent"
                && component(schema, f, "HealthDamageSection")
                && declared(schema, f, 2, "bAlive", 622_178_691)
                && health::field_bool(f) == Ok(false) =>
        {
            track.event(t, Event::Destroyed)
        }
        Some(
            name @ ("Deployed" | "IsDeployed" | "Target" | "Possessed" | "IsPossessed"
            | "IsAlive_0"),
        ) if actor
            || (f.group_path.as_ref() == POSSESS
                && component(schema, f, "PossessableActorComponent")) =>
        {
            let Some(Ok(scalar)) = reflection::Decoder::from(build).scalar(schema, f, Scope::Main)
            else {
                return;
            };
            match (name, scalar.value) {
                ("IsAlive_0", reflection::Value::Flag(false)) => track.event(t, Event::Destroyed),
                ("Deployed" | "IsDeployed", reflection::Value::Flag(true)) => {
                    track.event(t, Event::Deployed)
                }
                ("Target", reflection::Value::NetGuid(id))
                    if id != 0 && id & 1 == 0 && track.row.kind == Kind::ReconDart =>
                {
                    track.event(t, Event::Spotted)
                }
                ("Possessed" | "IsPossessed", reflection::Value::Flag(value)) => {
                    if track.possessed && !value {
                        track.event(t, Event::Unpossessed);
                    }
                    track.possessed = value;
                }
                _ => {}
            }
        }
        _ => {}
    }
}

pub(super) struct Action {
    source: RecordProvenance,
    target: Option<u32>,
    kind: Kind,
    event: Event,
}

// The Killjoy controller keeps the deployed GUID across a cancelled
// reclaim. Only an uninterrupted ChannelReclaim -> Equip completes it.
#[derive(Default)]
pub(super) struct Reclaims(FxHashMap<u32, Reclaim>);

#[derive(Default)]
struct Reclaim {
    deployed: Option<u32>,
    channeling: Option<u32>,
}

impl Reclaims {
    pub fn observe(
        &mut self,
        actors: &Actors,
        schema: PacketSchema<'_>,
        f: &FieldRecord,
        pending: &mut Vec<Action>,
    ) {
        let Some(class) = actors.class_at(f) else {
            return;
        };
        let kind = match class {
            "/Game/Characters/Killjoy/S0/Ability_E/Ability_Killjoy_E_Turret.Ability_Killjoy_E_Turret_C" => {
                Kind::Turret
            }
            "/Game/Characters/Killjoy/S0/Ability_Q/Ability_Killjoy_Q_Alarmbot.Ability_Killjoy_Q_Alarmbot_C" => {
                Kind::Alarmbot
            }
            _ => return,
        };
        let state = self.0.entry(f.actor_net_guid).or_default();
        let source = RecordProvenance::of(f);
        if f.group_path.as_ref() == class && f.object_net_guid.is_none() {
            state.channeling = None;
            state.deployed = None;
            let valid = matches!(f.handle, 59..=61)
                && declared(schema, f, f.handle, "Turret", 3_052_165_368)
                || declared(schema, f, 60, "DeployedActor", 2_740_089_937);
            if valid {
                state.deployed = health::field_guid(f)
                    .ok()
                    .filter(|id| *id != 0 && id & 1 == 0);
                if state.deployed.is_some() {
                    pending.push(Action {
                        source,
                        target: state.deployed,
                        kind,
                        event: Event::Deployed,
                    });
                }
            }
        } else if f.group_path.as_ref() == "/Script/ShooterGame.EquippableStateMachineComponent"
            && (component(schema, f, "ReclaimStateMachine")
                || component(schema, f, "EquippableStateMachine"))
        {
            let previous = std::mem::take(&mut state.channeling);
            if !declared(schema, f, 2, "CurrentState", 4_056_670_932) {
                return;
            }
            let Ok(id) = health::field_guid(f) else {
                return;
            };
            if id == 0 || id & 1 != 0 {
                return;
            }
            let Some((name, Some(outer))) = schema.guid(id) else {
                return;
            };
            if outer != f.actor_net_guid {
                return;
            }
            if name == "Reclaim_ChannelReclaimState" {
                state.channeling = f.object_net_guid;
            }
            if name == "Reclaim_Equip" && previous == f.object_net_guid && state.deployed.is_some()
            {
                pending.push(Action {
                    source,
                    target: state.deployed.take(),
                    kind,
                    event: Event::Recalled,
                });
            }
        }
    }
}

fn reference(call: &MethodCall, slot: u32) -> Option<u32> {
    match call.scalar(slot)? {
        reflection::Value::NetGuid(id) if *id != 0 && id & 1 == 0 => Some(*id),
        _ => None,
    }
}

fn action(f: &FieldRecord, call: &MethodCall, class: &str) -> Option<Action> {
    let (target, kind, event) = match call.method.name {
        "RecoverCamera" => (Some(reference(call, 1)?), Kind::Camera, Event::Recalled),
        "RecoverTripwire" => (Some(reference(call, 0)?), Kind::Tripwire, Event::Recalled),
        "OnRecalled" | "AuthOnRecalled" => {
            let kind = match classes::lookup(class)?.ability?.agent {
                Agent::Cable => Kind::Sensor,
                Agent::Nox | Agent::Pine => Kind::Trap,
                _ => return None,
            };
            (Some(reference(call, 0)?), kind, Event::Recalled)
        }
        "Multicast Event Usable Teleporter Spawned" => {
            (Some(reference(call, 0)?), Kind::Teleporter, Event::Deployed)
        }
        "CameraKilled" => (None, Kind::Camera, Event::Destroyed),
        "MulticastOnAnchorDestroyed" => (None, Kind::Teleporter, Event::Destroyed),
        "DroneUnpossessed" => (None, Kind::Companion, Event::Unpossessed),
        "MulticastRecallTeleport" => (None, Kind::Teleporter, Event::Recalled),
        _ => return None,
    };
    Some(Action {
        source: RecordProvenance::of(f),
        target,
        kind,
        event,
    })
}

fn direct(track: &mut Track, call: &MethodCall, t: u32) {
    let event = match call.method.name {
        "MulticastDeployTrap"
        | "MulticastDeployed"
        | "MulticastFinishDeploy"
        | "MulticastInitializeTrapAnchors"
        | "OnActivateDropPod"
        | "ActivateDropPod"
        | "MultiCast_Activated" => Event::Deployed,
        "SetEnemyInTrap" if reference(call, 0).is_some() => Event::Triggered,
        "TeleporterUsed"
        | "Expand Sphere"
        | "MulticastTeleportCompleted"
        | "MulticastHandleTeleportStarted"
        | "MulticastRPCHandleSuccessfulUse"
        | "ClientExplode"
        | "Attack" => Event::Triggered,
        "Multicast Timer Expired" => Event::Expired,
        "ReplDetectedValidTarget" => {
            track.event(t, Event::Spotted);
            Event::Triggered
        }
        "HandleTargetSelected" if reference(call, 0).is_some() => Event::Spotted,
        "Trigger HUD Notification" if tracked_character(call) => Event::Spotted,
        "Destroyed Logic" if call.scalar(0) == Some(&reflection::Value::Flag(true)) => {
            Event::Destroyed
        }
        _ => return,
    };
    track.event(t, event);
}

fn tracked_character(call: &MethodCall) -> bool {
    call.array(0).is_some_and(|list| {
        list.delta
            .edits
            .iter()
            .flat_map(|edit| &edit.members)
            .any(|m| {
                matches!(m.value, reflection::MemberValue::Scalar(reflection::Value::NetGuid(id))
                if id != 0 && id & 1 == 0)
            })
    })
}

pub(super) fn wire(
    actors: &Actors,
    schema: PacketSchema<'_>,
    class: &str,
    f: &FieldRecord,
    value: &Value,
    track: Option<&mut Track>,
    pending: &mut Vec<Action>,
) {
    let source = RecordProvenance::of(f);
    let receiver = f.group_path.strip_suffix(CLASS_NET_CACHE_SUFFIX);
    match value {
        Value::DeclaredRpc(call) if receiver == Some(class) && f.object_net_guid.is_none() => {
            if let Some(track) = track {
                direct(track, call, f.time_ms);
            } else if classes::lookup(class).is_some_and(|c| c.category == Category::Ability) {
                pending.extend(action(f, call, class));
            }
        }
        Value::DeclaredRpc(call)
            if receiver == Some("/Script/ShooterGame.TrapComponent")
                && class.ends_with(".GameObject_Nox_BarbedWire_C")
                && component(schema, f, "Trap") =>
        {
            if let Some(track) = track {
                transition(track, f.time_ms, call.ability_command());
            }
        }
        Value::DeclaredRpc(call)
            if receiver == Some(POSSESS)
                && component(schema, f, "PossessableActorComponent")
                && call.method.name == "SetRotation"
                && call.scalar(1) == Some(&reflection::Value::Flag(true)) =>
        {
            if let Some(track) = track {
                track.event(f.time_ms, Event::Unpossessed);
            }
        }
        Value::TripWire(_) if receiver == Some(class) && f.object_net_guid.is_none() => {
            if let Some(track) = track.filter(|v| v.row.kind == Kind::Tripwire) {
                track.event(f.time_ms, Event::Deployed);
            }
        }
        Value::Health(call) => {
            let Some(track) = track else { return };
            let health::Update::Damage(d) = &call.update else {
                return;
            };
            if d.killed_target
                && !d.alive_after_damage
                && (d.character == 0 || d.character == f.actor_net_guid)
            {
                track.event(f.time_ms, Event::Destroyed);
                track.row.destroyed_by_player = [
                    d.kill_credit_player_state.unwrap_or(0),
                    d.damager_player_state,
                ]
                .into_iter()
                .find(|&id| {
                    actors
                        .get(id)
                        .is_some_and(|a| player(&a.class) && a.active(source))
                })
                .map(|id| id.to_string());
            }
        }
        _ => {}
    }
}

// Some gadgets fire a separate actor. Its initial Owner write identifies
// the source, even when two gadgets of the same player are active together.
fn emissions(records: &FxHashMap<u32, &lineage::Record>, tracks: &mut FxHashMap<u32, Track>) {
    for child in records.values() {
        let Some(class) = child.lifetime.class() else {
            continue;
        };
        let (parent, event) = match class.path.rsplit('.').next().unwrap_or_default() {
            "Projectile_Deadeye_4_Trap_Dart_C" => ("GameObject_Deadeye_E_Trap_C", Event::Triggered),
            "GameObject_Hunter_Q_SonarPing_C" => {
                ("GameObject_Hunter_Q_SonarBolt_C", Event::Triggered)
            }
            "GameObject_Thumper_ConcussPulse_C" => {
                ("GameObject_Thumper_Concuss_C", Event::Triggered)
            }
            "GameObject_Pandemic_4_SmokeZone_C" => {
                ("Projectile_Pandemic_4_SmokeGrenade_C", Event::Triggered)
            }
            "Projectile_Aggrobot_Zamboni_Rocket_C" => (
                "Projectile_E_Aggrobot_DiscTurret_PowerWave_C",
                Event::Spotted,
            ),
            _ => continue,
        };
        let Some(binding) = child
            .references
            .iter()
            .find(|w| w.role == EvidenceKind::Owner)
        else {
            continue;
        };
        let Some(source) = binding.value.and_then(|id| records.get(&id)) else {
            continue;
        };
        let t = child.lifetime.start_ms;
        if binding.at.source.time_ms != t
            || !source.lifetime.includes(binding.at)
            || source.lifetime.class().and_then(|c| c.ability) != class.ability
            || source.lifetime.path.rsplit('.').next() != Some(parent)
        {
            continue;
        }
        if let Some(track) = tracks.get_mut(&source.lifetime.actor) {
            track.event(t, event);
        }
    }
}

pub(super) fn resolve(
    actions: Vec<Action>,
    history: &lineage::History,
    tracks: &mut FxHashMap<u32, Track>,
) {
    if tracks.is_empty() {
        return;
    }
    let records: FxHashMap<_, _> = history
        .records
        .iter()
        .filter(|r| r.refusal != Some(lineage::Refusal::Lifetime))
        .map(|r| (r.lifetime.actor, r))
        .collect();
    emissions(&records, tracks);
    if actions.is_empty() {
        return;
    }
    let mut by_skill = FxHashMap::<_, Vec<_>>::default();
    for (id, track) in tracks.iter() {
        if let Some(record) = records.get(id) {
            if let Some(ability) = record.lifetime.class().and_then(|c| c.ability) {
                by_skill
                    .entry((ability, track.row.kind))
                    .or_default()
                    .push(*record);
            }
        }
    }
    for Action {
        source,
        target,
        kind,
        event,
    } in actions
    {
        let Some(controller) = records.get(&source.actor_net_guid) else {
            continue;
        };
        let Some(ability) = controller.lifetime.class().and_then(|c| c.ability) else {
            continue;
        };
        let t = source.time_ms;
        let player = controller.player();
        let eligible = |r: &lineage::Record| {
            let life = &r.lifetime;
            // A close and its controller RPC can occupy adjacent packets of one tick.
            if t < life.start_ms || life.end_ms.is_some_and(|end| t > end) {
                return false;
            }
            let owner = r.player();
            if let (Some(a), Some(b)) = (player, owner) {
                if a != b {
                    return false;
                }
            }
            if target.is_some() {
                return true;
            }
            let latest = r
                .references
                .iter()
                .rev()
                .find(|w| w.role == EvidenceKind::Owner && w.at.source.time_ms <= t);
            latest.is_some_and(|w| w.value == Some(source.actor_net_guid))
                || owner.is_some() && owner == player
        };
        let matched = if let Some(id) = target {
            records.get(&id).copied().filter(|r| {
                tracks.get(&id).is_some_and(|track| track.row.kind == kind)
                    && r.lifetime.class().and_then(|c| c.ability) == Some(ability)
                    && eligible(r)
            })
        } else {
            by_skill
                .get(&(ability, kind))
                .and_then(|rows| one(rows.iter().copied().filter(|r| eligible(r))))
        };
        if let Some(track) = matched.and_then(|r| tracks.get_mut(&r.lifetime.actor)) {
            track.event(t, event);
        }
    }
}
