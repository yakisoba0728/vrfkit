//! Original main-stream damage, healing and section broadcasts.
//!
//! A call is accepted as a whole, after checking the branch, actor,
//! component, declaration slots, original envelope and every retained row.
//! Damage amounts, server clocks, life results and signed section deltas
//! are kept independently. References have only their transmitted roles.
//! These updates alone cannot establish a health total or player credit.

mod cursor;
mod damage;
mod restoration;

use super::{
    Error, FieldRecord, NetGuidCache, Route, Signature, Value, call_group, require,
    source_component,
};
use cursor::Cursor;
pub(in crate::wire) use cursor::vector as field_vector;
pub(crate) use cursor::{
    boolean as field_bool, float as field_float, int32 as field_int, reference as field_guid,
};

use std::sync::Arc;
use vrf_bitio::BitReader;
pub use vrf_decode::FVector;
pub use vrf_decode::damage_assists::{Assist as AssistValues, Equippable};
use vrf_decode::damage_assists::{Layout as Assists, Route as Notification};
pub use vrf_decode::life_changes::Change;

const CNC: &str = "/Script/ShooterGame.DamageableComponent_ClassNetCache";
const PARAMS: &str = "/Script/ShooterGame.DamageableComponent:";
const BASE: &str = "MulticastNotifyDamage_Base";
const POINT: &str = "MulticastNotifyDamage_Point";
const HEAL: &str = "MulticastNotifyHeal";
const DECAY: &str = "MulticastNotifyOverhealDecay";
const SECTION: &str = "MulticastSectionLifeChange";

/// Select all five health calls with [`crate::ReadOptions::with_wire_routes`].
pub const ROUTES: &[Route] = &[
    Route::DamageBase,
    Route::DamagePoint,
    Route::Heal,
    Route::OverhealDecay,
    Route::SectionLifeChange,
];

/// One verified invocation. The field range also includes any expanded
/// children. Their bits are counted only once, in the original array.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Call {
    /// Complete payload after the ClassNetCache handle and size.
    pub rpc_bits: u32,
    /// Sum of the direct payload widths, excluding RPC framing.
    pub parameter_bits: u32,
    /// Direct parameters, counting each transmitted array once.
    pub parameter_count: u8,
    pub update: Update,
}

/// Which broadcast updated this component.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Update {
    Damage(Box<Damage>),
    Heal(Heal),
    OverhealDecay(OverhealDecay),
    SectionLifeChange(SectionLifeChange),
}

impl Update {
    /// Observed sections in wire order. An omitted damage array gives an empty slice.
    #[must_use]
    pub fn changes(&self) -> &[Change] {
        match self {
            Self::Damage(d) => d.life_changes.as_deref().unwrap_or_default(),
            Self::Heal(h) => std::slice::from_ref(&h.change),
            Self::OverhealDecay(d) => std::slice::from_ref(&d.change),
            Self::SectionLifeChange(s) => &s.changes,
        }
    }
}

/// A Point or Base notification. A present reference with value zero
/// represents an explicit null. An absent parameter stays absent.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Damage {
    pub damage_taken: f32,
    pub damage_dealt: f32,
    pub killed_target: bool,
    pub alive_after_damage: bool,
    pub event_instigator: u32,
    pub damage_causer: u32,
    pub damage_origin: FVector,
    pub equippable_used: u32,
    /// Only present on the latest measured layout. The observed byte is zero.
    pub damage_icon_override: Option<u8>,
    pub damage_type: u32,
    /// Omitted on a measured post-death actor form.
    pub life_changes: Option<Vec<Change>>,
    pub event_instigator_pawn: u32,
    pub damager_player_state: u32,
    pub kill_credit_player_state: Option<u32>,
    pub regional_damage: u8,
    pub character: u32,
    pub net_timestamp: f32,
    pub respawn_number: i32,
    pub life_change_event_index: i32,
    pub victim_respawn_number: i32,
    pub equippable_used_zoomed: bool,
    pub equippable_used_in_focus_mode: bool,
    /// Present only on Point.
    pub point: Option<Point>,
    /// A present list always has at least one entry.
    pub assists: Option<Vec<Assist>>,
    pub kills_for_killer: i32,
    pub kills_for_victim: i32,
    pub death_anim_montage: u32,
    pub death_montage_effect_override: u32,
    pub death_montage_effect_override_context: u32,
    pub death_montage_effect_override_is_queued: bool,
}

/// Point-specific members. Keep the measured direction components even
/// for a world-smoke update that saturated all three axes.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Point {
    pub damaged_component: u32,
    /// None is the explicit hardcoded FName zero. Inline names include
    /// the instance suffix, if any.
    pub damaged_bone: Option<String>,
    pub wall_penetration: bool,
    pub falloff_multiplier: f32,
    pub direction: FVector,
    pub impact_location: FVector,
    pub impact_normal: FVector,
    pub impact_bone_relative_location: FVector,
}

/// One assist entry. Dynamic player and equipment references remain
/// numeric. Static equipment and tag names use the live registry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Assist {
    pub values: AssistValues,
    /// Class name and package, populated only for a nonzero class reference.
    pub equippable_class: Option<Arc<str>>,
    pub equippable_package: Option<Arc<str>>,
    /// A missing tag member and a transmitted 65535 both have no name.
    /// The raw tag index in the values distinguishes them.
    pub tag_name: Option<String>,
}

/// The placed object, world and section names in the live registry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PlacedActor {
    pub actor_path: Arc<str>,
    pub level_path: Arc<str>,
    pub section_path: Arc<str>,
}

/// A healing update with its one transmitted section. Placed actors and
/// two measured character forms omit some or all source parameters.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Heal {
    pub heal_taken: f32,
    pub change: Change,
    pub event_instigator: Option<u32>,
    pub event_instigator_pawn: Option<u32>,
    pub heal_causer: Option<u32>,
    pub placed_actor: Option<Box<PlacedActor>>,
}

/// Overheal decay. Preserve the wire sign of each amount.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct OverhealDecay {
    pub decay_applied: f32,
    pub change: Change,
    pub event_instigator: u32,
    pub event_instigator_pawn: u32,
    pub decay_causer: u32,
}

/// An independent broadcast with the complete section list in wire order.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct SectionLifeChange {
    pub changes: Vec<Change>,
    pub alive_on_server: bool,
    pub character: u32,
    pub net_timestamp: f32,
    pub respawn_number: i32,
    pub life_change_event_index: i32,
}

pub(in crate::wire) fn identify(name: &str) -> Option<Route> {
    match name {
        BASE => Some(Route::DamageBase),
        POINT => Some(Route::DamagePoint),
        HEAL => Some(Route::Heal),
        DECAY => Some(Route::OverhealDecay),
        SECTION => Some(Route::SectionLifeChange),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy)]
pub(in crate::wire) struct Layout {
    damage: Option<Assists>,
    early: bool,
    decay: bool,
    restoration: restoration::Layout,
    smoke: damage::Smoke,
}

impl Layout {
    pub(super) fn new(branch: &str, version: &str) -> Self {
        let early = matches!(
            version,
            "11.06" | "11.07" | "11.08" | "11.09" | "11.10" | "11.11" | "12.00"
        );
        Self {
            damage: Assists::for_branch(branch),
            early,
            decay: !early || matches!(version, "11.11" | "12.00"),
            restoration: restoration::Layout::new(version),
            smoke: damage::Smoke::new(version),
        }
    }

    // Identify a malformed call even when the function name was lost.
    // The actual declaration remains mandatory in decode.
    pub(in crate::wire) fn reserved(self, group: &str, handle: u32) -> Option<Route> {
        if group != CNC {
            return None;
        }
        ROUTES
            .iter()
            .copied()
            .find(|&route| self.signature(route).is_ok_and(|(h, _, _)| h == handle))
    }

    // The trailing blank slot belongs to the group. Damage also reserves
    // the omitted lists and all their possible member positions.
    fn signature(self, route: Route) -> Result<(u32, Signature, u32), Error> {
        let offset = if self.early { 3 } else { 6 };
        Ok(match (route, self.damage) {
            (Route::DamageBase | Route::DamagePoint, Some(layout)) => {
                let (slot, signature, kind) = if route == Route::DamageBase {
                    (0, (BASE, 3601293819), Notification::Base)
                } else {
                    (1, (POINT, 457657198), Notification::Point)
                };
                let count = layout.parent(kind) + layout.member_count() + 9;
                (slot, signature, u32::from(count))
            }
            (Route::Heal, Some(_)) => (offset, (HEAL, 791426194), 11),
            (Route::OverhealDecay, Some(_)) if self.decay => (offset + 1, (DECAY, 1072798296), 11),
            (Route::SectionLifeChange, _) => (offset + 2, (SECTION, 1280092974), 12),
            _ => return Err(Error::Unmeasured),
        })
    }

    pub(in crate::wire) fn decode(
        self,
        route: Route,
        cache: &NetGuidCache,
        rows: &[FieldRecord],
        parameters: Option<&str>,
        payload: BitReader<'_>,
        actor_class: Option<&str>,
    ) -> Result<Value, Error> {
        let (slot, function, count) = self.signature(route)?;
        let first = rows.first().ok_or(Error::Declaration)?;
        let dynamic = first.actor_net_guid & 1 == 0;
        let damage = matches!(route, Route::DamageBase | Route::DamagePoint);
        let path = parameters
            .filter(|p| p.strip_prefix(PARAMS) == Some(function.0))
            .ok_or(Error::Declaration)?;
        let group = call_group(cache, parameters, CNC, slot, function, path)?;
        require(
            first.handle == slot
                && dynamic == actor_class.is_some()
                && group.len() == count
                && cache
                    .get_group_by_path(CNC)
                    .is_some_and(|g| g.len() == if self.early { 6 } else { 9 })
                && source_component(cache, first, CNC, |n| {
                    n == "DamageHandlerComponent" || damage && dynamic && n == "Damageable"
                }),
        )?;
        let mut args = Cursor::new(group, function.0, first, rows, payload)?;
        let update = if damage {
            let layout = self.damage.ok_or(Error::Unmeasured)?;
            let kind = if route == Route::DamagePoint {
                Notification::Point
            } else {
                Notification::Base
            };
            Update::Damage(Box::new(damage::read(
                &mut args,
                layout,
                kind,
                cache,
                self.smoke,
                actor_class,
            )?))
        } else {
            self.restoration
                .read(&mut args, route, cache, actor_class)?
        };
        Ok(Value::Health(args.finish(update)?))
    }
}
