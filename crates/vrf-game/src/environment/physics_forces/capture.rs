#![forbid(unsafe_code)]

use super::{Application, Error, Event, History, IgnoreEdit, Kind, Position, Prediction, Receiver};
use crate::{counters::declared, rpc, support::stream::world::Packet};
use vrf_data::Scope;
use vrf_decode::{
    Route, RouteCounts, Value, health,
    reflection::{ForceModule, MemberValue, MethodCall, Value as Scalar},
};
use vrf_records::FieldRecord;

const MANAGER: &str = "/Script/ShooterGame.ForceModuleManagerComponent";
const CACHE: &str = "/Script/ShooterGame.ForceModuleManagerComponent_ClassNetCache";
const HAWK: &str = "/Game/Characters/Guide/S0/Ability_E/Projectile_Guide_E_HawkFlash.Projectile_Guide_E_HawkFlash_C";
const FINITE: &str = "/Script/ShooterGame.FiniteSpeedMovementComponent";
const CURVE: &str = "/Game/Characters/Components/Comp_Projectile_FloatCurveMovement.Comp_Projectile_FloatCurveMovement_C";
const PRECALC: &str = "/Script/ShooterGame.PrecalculatedProjectileMovementComponent";
const SPLINE: &str = "/Script/ShooterGame.SplineMovementComponent";
const PREDICTED: u32 = 888_626_701;
const APPLY: u32 = 2_950_689_375;
const VELOCITY: u32 = 3_686_770_549;
const GRAVITY: u32 = 1_122_087_800;
const TELEPORT: u32 = 536_291_782;
const MOVEMENT: u32 = 2_398_370_068;
const COLLISIONS: u32 = 4_158_096_383;
const IGNORE: u32 = 1_063_739_204;
const SPEED: u32 = 785_397_847;

impl History {
    pub(super) fn packet(
        &mut self,
        packet: Packet<'_>,
        calls: &mut RouteCounts,
    ) -> Result<(), Error> {
        let rows = packet.rows;
        if !rows.wire_routes.groups_rpc_arguments() {
            return Err(Error::MissingWire);
        }
        let mut end = 0;
        for obs in rows.wire_values.ok_or(Error::MissingWire)? {
            if obs.route != Route::DeclaredRpc {
                continue;
            }
            let source = obs.source(rows.fields).ok_or(Error::Incomplete)?;
            let first = source.first().ok_or(Error::Incomplete)?;
            if obs.fields.start < end {
                return Err(Error::Incomplete);
            }
            calls.observe(source, &obs.value);
            self.properties(packet, end..obs.fields.start);
            end = obs.fields.end;
            if first.group_path.as_ref() != CACHE || first.handle != 1 {
                continue;
            }
            let position = Position::new(first, packet.base + obs.fields.start as u64);
            let application = match &obs.value {
                Ok(Value::DeclaredRpc(call)) => apply(packet, source, call),
                _ => None,
            };
            if let Some(call) = application {
                self.events.push(Event {
                    position,
                    receiver: Receiver::ForceModuleManager,
                    kind: Kind::NetMulticastApplyForceModule(Box::new(call)),
                });
            } else {
                self.refused.push(position);
            }
        }
        self.properties(packet, end..rows.fields.len());
        Ok(())
    }

    fn properties(&mut self, packet: Packet<'_>, indices: std::ops::Range<usize>) {
        for i in indices {
            let row = &packet.rows.fields[i];
            let Some(
                crc @ (PREDICTED | VELOCITY | GRAVITY | TELEPORT | MOVEMENT | COLLISIONS | IGNORE
                | SPEED),
            ) = row.compatible_checksum
            else {
                continue;
            };
            let position = Position::new(row, packet.base + i as u64);
            if let Some((receiver, kind)) = property(packet, row, crc) {
                self.events.push(Event {
                    position,
                    receiver,
                    kind,
                });
            } else {
                self.refused.push(position);
            }
        }
    }
}

// The grouped reader verifies the complete original body, including ordering,
// bit windows and the measured mask for this build. Never assemble a call
// from neighboring rows or promote individual argument observations.
fn apply(packet: Packet<'_>, rows: &[FieldRecord], call: &MethodCall) -> Option<Application> {
    let first = rows.first()?;
    let schema = packet.rows.schema;
    if !packet.component(first, "ForceModuleManager")
        || schema.slot_count(CACHE) != Some(5)
        || schema.field(CACHE, 1) != Some(("NetMulticastApplyForceModule", APPLY))
        || call.method.compatible_checksum != APPLY
        || !packet
            .decoder
            .method_bindings(CACHE, 1, Scope::Main)
            .any(|m| m == call.method)
        || !call
            .method
            .handles()
            .eq(call.arguments.iter().map(|a| a.handle))
        || rows.len() != call.arguments.len()
    {
        return None;
    }
    for (row, arg) in rows.iter().zip(&call.arguments) {
        let spec = packet
            .decoder
            .parameter_binding(call.method, arg.handle, Scope::Main)?;
        if !rpc::same(first, row)
            || !rpc::argument(
                schema,
                row,
                spec.group,
                spec.handle,
                spec.name,
                spec.compatible_checksum,
            )
        {
            return None;
        }
    }
    let ForceModule::Apply {
        handle,
        module_type,
        source,
        source_location,
        module,
        duration,
        character,
        timestamp,
        respawn_number,
        context_actor,
    } = call.force_module()?
    else {
        return None;
    };
    Some(Application {
        transmitted: call.method.transmitted,
        handle_number: handle,
        module_type,
        source,
        source_location: source_location.to_array(),
        module,
        duration,
        character,
        net_timestamp: timestamp,
        respawn_number,
        context_actor,
    })
}

fn property(packet: Packet<'_>, row: &FieldRecord, crc: u32) -> Option<(Receiver, Kind)> {
    let schema = packet.rows.schema;
    let group = row.group_path.as_ref();
    let slots = schema.slot_count(group)?;
    let scalar = || {
        packet
            .decoder
            .scalar(schema, row, Scope::Main)?
            .ok()
            .map(|s| s.value)
    };
    if group == HAWK && crc == VELOCITY && packet.actor(row) {
        let Scalar::Vector(v) = scalar()? else {
            return None;
        };
        return Some((Receiver::HawkFlash, Kind::PostControlVelocity(v.to_array())));
    }
    let (receiver, label) = match (group, slots) {
        (MANAGER, 12) if crc == PREDICTED => (Receiver::ForceModuleManager, "ForceModuleManager"),
        (FINITE, 13) => (Receiver::FiniteSpeed, "FiniteSpeedMovement"),
        (CURVE, 13) => (Receiver::FloatCurve, "Comp_Projectile_FloatCurveMovement"),
        (PRECALC, 18) => (
            Receiver::PrecalculatedProjectile,
            "PrecalculatedProjectileMovement",
        ),
        (SPLINE, 11) => (Receiver::Spline, "SplineMovement"),
        _ => return None,
    };
    if !packet.component(row, label) {
        return None;
    }
    let kind = match crc {
        PREDICTED => predictions(packet, row)?,
        IGNORE => {
            let array = packet.decoder.array(schema, row, Scope::Main)?.ok()?;
            let edits: Vec<_> = array
                .references()
                .map(|(index, _, actor_net_guid)| IgnoreEdit {
                    index,
                    actor_net_guid,
                })
                .collect();
            if edits.len() != array.delta.edits.len() {
                return None;
            }
            Kind::RequestedIgnoreActors {
                capacity: array.delta.capacity,
                edits,
            }
        }
        TELEPORT => {
            let Scalar::F32(time) = scalar()? else {
                return None;
            };
            Kind::ServerTeleportTime(time)
        }
        COLLISIONS => {
            let Scalar::U32(n) = scalar()? else {
                return None;
            };
            Kind::NumCollisions(n)
        }
        GRAVITY
            if group == FINITE && declared(schema, row, 8, "ProjectileGravityScale", GRAVITY) =>
        {
            Kind::ProjectileGravityScale(health::field_float(row).ok()?)
        }
        SPEED if group == SPLINE && declared(schema, row, 5, "SpeedAlongSpline", SPEED) => {
            Kind::SpeedAlongSpline(health::field_float(row).ok()?)
        }
        MOVEMENT => {
            let handle = if group == SPLINE { 8 } else { 9 };
            if !declared(schema, row, handle, "ServerMovementTime", MOVEMENT) {
                return None;
            }
            Kind::ServerMovementTime(health::field_float(row).ok()?)
        }
        _ => return None,
    };
    Some((receiver, kind))
}

fn predictions(packet: Packet<'_>, row: &FieldRecord) -> Option<Kind> {
    let array = packet
        .decoder
        .array(packet.rows.schema, row, Scope::Main)?
        .ok()?;
    let mut edits = Vec::with_capacity(array.delta.edits.len());
    for edit in array.delta.edits {
        let mut p = Prediction {
            index: edit.index,
            ..Prediction::default()
        };
        for member in edit.members {
            let MemberValue::Scalar(value) = member.value else {
                return None;
            };
            match (member.field.handle.checked_sub(row.handle)?, value) {
                (1, Scalar::NetGuid(v)) => p.source = Some(v),
                (2, Scalar::Packed(v)) => p.module_type = Some(v),
                (3, Scalar::F32(v)) => p.module_duration = Some(v),
                (4, Scalar::NetGuid(v)) => p.character = Some(v),
                (5, Scalar::F32(v)) => p.net_timestamp = Some(v),
                (6, Scalar::I32(v)) => p.respawn_number = Some(v),
                (7, Scalar::NetGuid(v)) => p.context_actor = Some(v),
                _ => return None,
            }
        }
        edits.push(p);
    }
    Some(Kind::AuthActivePredictedForceModules {
        capacity: array.delta.capacity,
        edits,
    })
}
