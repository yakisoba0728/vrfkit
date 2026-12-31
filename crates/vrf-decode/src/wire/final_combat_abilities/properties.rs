#![forbid(unsafe_code)]

//! Contextual declarations never rename anonymous source rows. Each alias
//! checks the component's GUID and outer, the stream mask, the supporting
//! declaration and the absence of a conflicting local field.

use super::{Projector, Text};
use crate::wire::{
    Route, Scope, Value, aliases, checks::component, code, properties, reflection::Value as Scalar,
};
use std::fmt::Write;
use vrf_data::{DeclarationKey, DeclarationKind};
use vrf_records::{FieldRecord, FieldValue, PacketSchema};

const ATTACHED: &str = "/Script/ShooterGame.AttachedDamageSectionComponent";
const ANIMATED: &str = "/Script/ShooterGame.AnimatedZoomComponent";
const ZOOM: &str = "/Script/ShooterGame.ZoomMultiplierComponent";
const TIMER: &str = "/Script/ShooterGame.SyncedTimerComponent";
const NAV: &str = "/Game/Characters/States/ChooseMapLocationOnNavMesh_StateComponent.ChooseMapLocationOnNavMesh_StateComponent_C";
const TELEPORT: &str = "/Game/Characters/Wraith/S0/Ability_X/Ability_Wraith_X_GlobalTeleport.Ability_Wraith_X_GlobalTeleport_C";
const STEALTH: &str =
    "/Game/Characters/Stealth/S0/Ability_E/Ability_Stealth_E_Teleport.Ability_Stealth_E_Teleport_C";
const PISTOL: &str =
    "/Game/Characters/Deadeye/S0/Ability_Q/Ability_Deadeye_Q_Pistol.Ability_Deadeye_Q_Pistol_C";
const RIFLE: &str = "/Game/Characters/Deadeye/S0/Ability_X/Ability_Deadeye_X_Giantslayer_Prototype_DanPrototype.Ability_Deadeye_X_Giantslayer_Prototype_DanPrototype_C";
const MARKER: &str =
    "/Game/Characters/Rift/S0/Ability_X/GameObject_Rift_X_Markers.GameObject_Rift_X_Markers_C";

impl Projector {
    pub(super) fn alias(
        &self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        out: &mut Text,
    ) -> Option<FieldValue> {
        let group = row.group_path.as_ref();
        let slots = match (group, row.handle) {
            (ATTACHED, 3)
                if self.scope == Scope::Checkpoint
                    && schema.slot_count(ATTACHED) == Some(7)
                    && schema.field(ATTACHED, 2) == Some(("bAlive", 622178691))
                    && matches!(
                        self.class(row)?,
                        "/Game/Gear/HeavyArmorItem.HeavyArmorItem_C"
                            | "/Game/Gear/LightArmorItem.LightArmorItem_C"
                            | "/Game/Gear/PlasmaArmor/PlasmaArmorItem.PlasmaArmorItem_C"
                    ) =>
            {
                7
            }
            ("MapTargetingState", 2) => {
                let class = self.class(row)?;
                // The main call catalog corroborates this build's owners.
                // The property has its own stream and checkpoint mask.
                if !self
                    .decoder
                    .instance_methods(group, Scope::Main)
                    .any(|m| m.instance.context == class)
                {
                    return None;
                }
                5
            }
            ("Comp_Equippable_Subequippable", 2) => {
                match self.class(row)? {
                    PISTOL => {}
                    RIFLE if matches!(self.decoder.build().version(), "13.02" | "13.04") => {}
                    _ => return None,
                }
                4
            }
            ("Usable_FakeRift", 1) if self.class(row)? == MARKER => 9,
            _ => return None,
        };
        let candidate = aliases::Decoder::from(self.decoder.build())
            .decode(schema, row, self.scope)?
            .ok()?;
        if candidate
            .paths
            .iter()
            .any(|p| schema.slot_count(p) != Some(slots))
        {
            return None;
        }
        Some(match candidate.value {
            aliases::Value::Life(v) => FieldValue::F64(v.into()),
            aliases::Value::Active(true) => FieldValue::Bool(true),
            aliases::Value::Subequippable(id) => FieldValue::I64(id.into()),
            aliases::Value::CursorWorldLocation(v) => {
                // A finite cursor need not lie in the playable world.
                write!(out, "{v}").ok()?;
                out.finish()
            }
            _ => return None,
        })
    }

    pub(super) fn property(
        &self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        out: &mut Text,
    ) -> Option<FieldValue> {
        match (row.group_path.as_ref(), row.field_name.as_deref()?) {
            (ANIMATED, name)
                if self.class(row)? == STEALTH
                    && row.actor_net_guid & 1 == 0
                    && schema.slot_count(ANIMATED) == Some(12)
                    && component(schema, row) == Some("AnimatedZoom") =>
            {
                let catalog = self.decoder.catalog(self.scope);
                let value = match name {
                    "CooldownOption" => {
                        let Value::ZoomCode(n) =
                            properties::property(catalog, schema, Route::ZoomCooldown, row).ok()?
                        else {
                            return None;
                        };
                        n
                    }
                    // Require the exact live declaration in *both* groups.
                    // A sibling's two-bit field alone cannot identify a slot.
                    "TransitionState"
                        if row.handle == 10
                            && row.compatible_checksum == Some(3908566806)
                            && schema.field(ANIMATED, 10) == Some((name, 3908566806))
                            && schema.slot_count(ZOOM) == Some(12)
                            && schema.field(ZOOM, 10) == Some((name, 3908566806)) =>
                    {
                        let key = DeclarationKey::new(
                            ZOOM,
                            name,
                            10,
                            3908566806,
                            DeclarationKind::Property,
                        )?;
                        let domain = catalog.route_codes(Route::ZoomTransition, key)?;
                        code(row, domain.width).filter(|&n| domain.contains(n))?
                    }
                    _ => return None,
                };
                Some(FieldValue::I64(value.into()))
            }
            (TIMER, "NetExpireTime" | "TimerDuration")
                if self.scope == Scope::Checkpoint
                    && self.class(row)? == "/Game/Characters/Paprika/Paprika_PC.Paprika_PC_C"
                    && Self::dynamic(schema, row) =>
            {
                let update = self.decoder.scalar(schema, row, self.scope)?.ok()?;
                let Scalar::F32(seconds) = update.value else {
                    return None;
                };
                (seconds > 0.).then_some(FieldValue::F64(seconds.into()))
            }
            (NAV, "CursorWorldLocation")
                if self.class(row)? == TELEPORT
                    && component(schema, row) == Some("ChooseTeleportSpot_StateComponent") =>
            {
                let update = self.decoder.scalar(schema, row, self.scope)?.ok()?;
                let Scalar::Vector(v) = update.value else {
                    return None;
                };
                write!(out, "{v}").ok()?;
                Some(out.finish())
            }
            _ => None,
        }
    }
}
