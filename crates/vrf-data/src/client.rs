//! Client snapshot metadata. UI assignments and measurements have no build tag.
//! Actor opens, references and measured group sizes each have their own coverage.
//! Gameplay joins packet rows to these facts using the complete class path.

mod packed;

use crate::{
    BuildId, BuildMask, Catalog, Scope,
    pool::{SliceRef, StrRef, cached_slice},
};
use packed::*;

pub const CLIENT_BUILD: Option<&str> = None;

/// Both live fields are necessary to recognize a measured class group.
pub const ROLE_FIELDS: [(u32, &str, u32); 2] =
    [(3, "216", 4_109_980_037), (12, "215", 1_710_918_439)];

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Slot {
    Ability1,
    Ability2,
    Grenade,
    Passive,
    Ultimate,
}

/// Gameplay role of a measured ability actor, independent of UI categories.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Role {
    Ability,
    AbilityWeapon,
    AlternateForm,
    Arena,
    ArenaCover,
    AttachedEffect,
    ControlledPawn,
    Deployable,
    Effect,
    GroundZone,
    Manager,
    Marker,
    Pickup,
    Projectile,
    Proxy,
    ReclaimOrb,
    Smoke,
    Summon,
    TeleportAnchor,
    Trail,
    Trap,
    Wall,
    Warning,
    Zone,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Live {
    pub agent: Agent,
    pub slot: Slot,
    pub role: Role,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Category {
    Blind,
    Ground,
    Projectile,
    Smoke,
    Summon,
    Trap,
    Wall,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Unit {
    Centimetres,
    Milliseconds,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Metric {
    Radius,
    InnerRadius,
    Width,
    Thickness,
    Length,
    Height,
    Windup,
    ActiveDuration,
    Fade,
    Additional(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measurement {
    pub path: &'static str,
    pub metric: Metric,
    pub unit: Unit,
    pub value: f64,
    pub source_asset: &'static str,
    pub field: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tuning {
    pub table: &'static str,
    pub key: &'static str,
    pub unit: Unit,
    pub value: f64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Evidence {
    pub opened: bool,
    pub static_reference: bool,
    pub slots: Option<u32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Groups {
    pub opens: BuildMask,
    pub sizes: &'static [(u32, BuildMask)],
}

impl Groups {
    pub fn slots(&self, build: BuildId, scope: Scope) -> Option<u32> {
        let mut hits = self
            .sizes
            .iter()
            .filter(|(_, mask)| mask.contains(build, scope));
        let &(size, _) = hits.next()?;
        hits.next().is_none().then_some(size)
    }

    /// Validate role declarations from the caller's live schema for this same path.
    pub fn registered<'a>(
        &self,
        build: BuildId,
        scope: Scope,
        slots: Option<u32>,
        mut field: impl FnMut(u32) -> Option<(&'a str, u32)>,
    ) -> bool {
        slots.is_some()
            && self.slots(build, scope) == slots
            && ROLE_FIELDS
                .into_iter()
                .all(|(h, n, c)| field(h) == Some((n, c)))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Body {
    pub path: &'static str,
    pub agent: Agent,
    pub codename: &'static str,
    pub groups: Groups,
}

impl Agent {
    pub const fn codename(self) -> &'static str {
        BODIES_DATA[self as usize].codename.get()
    }

    pub const fn character_class(self) -> &'static str {
        BODIES_DATA[self as usize].path.get()
    }

    pub fn from_character_class(path: &str) -> Option<Self> {
        body(path).map(|row| row.agent)
    }
}

/// Metadata-only assets have no measured sizes. A UI slot is never evidence
/// of a replay slot, an actor opening or an ability being used.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Spec {
    pub path: &'static str,
    pub agent: Agent,
    pub live: Option<Live>,
    pub ui_slot: Option<Slot>,
    pub client_category: Option<Category>,
    pub client_ability: Option<&'static str>,
    pub blueprint: bool,
    pub groups: Groups,
    pub references: BuildMask,
    first: u16,
    end: u16,
}

impl Spec {
    pub fn evidence(&self, build: BuildId, scope: Scope) -> Evidence {
        Evidence {
            opened: self.groups.opens.contains(build, scope),
            static_reference: self.references.contains(build, scope),
            slots: self.groups.slots(build, scope),
        }
    }

    pub fn measurements(&self) -> &'static [Measurement] {
        if self.first == self.end {
            return &[];
        }
        SliceRef(self.first, self.end).get(cached_slice!(MEASUREMENTS_DATA, Measurement))
    }

    /// Return a unique value. A repeated supplementary metric has no single value.
    pub fn measurement(&self, metric: Metric) -> Option<&'static Measurement> {
        let mut found = self.measurements().iter().filter(|r| r.metric == metric);
        let row = found.next()?;
        found.next().is_none().then_some(row)
    }
}

pub fn specs() -> &'static [Spec] {
    cached_slice!(CLASSES_DATA, Spec)
}

pub fn tuning() -> &'static [Tuning] {
    cached_slice!(TUNING_DATA, Tuning)
}

pub fn body(path: &str) -> Option<&'static Body> {
    BODIES_DATA
        .binary_search_by(|r| r.path.cmp(path))
        .ok()
        .map(|i| &cached_slice!(BODIES_DATA, Body)[i])
}

pub fn lookup(path: &str) -> Option<&'static Spec> {
    CLASSES_DATA
        .binary_search_by(|r| r.path.cmp(path))
        .ok()
        .map(|i| &specs()[i])
}

pub fn lookup_tuning(table: &str, key: &str) -> Option<&'static Tuning> {
    TUNING_DATA
        .binary_search_by(|r| r.table.cmp(table).then_with(|| r.key.cmp(key)))
        .ok()
        .map(|i| &tuning()[i])
}

/// Require both role fields and the exact group size in the live schema.
/// A measured registration and an actor opening are separate observations.
pub fn registered<'a>(
    path: &str,
    catalog: Catalog,
    slots: Option<u32>,
    field: impl FnMut(u32) -> Option<(&'a str, u32)>,
) -> Option<&'static Spec> {
    let spec = lookup(path)?;
    spec.live?;
    spec.groups
        .registered(catalog.build, catalog.scope, slots, field)
        .then_some(spec)
}

/// The same evidence check for a character body, separate from ability actors.
pub fn registered_agent<'a>(
    path: &str,
    catalog: Catalog,
    slots: Option<u32>,
    field: impl FnMut(u32) -> Option<(&'a str, u32)>,
) -> Option<Agent> {
    let body = body(path)?;
    body.groups
        .registered(catalog.build, catalog.scope, slots, field)
        .then_some(body.agent)
}

/// Expected actor class for the smoke state and external resource slot codes.
/// The caller still verifies a single matching open and the decoded value.
pub fn opening_class(group: &str, crc: u32) -> Option<&str> {
    match crc {
        2_250_887_200 => Some(group),
        4_096_927_958 => Some(
            "/Game/Characters/Vampire/S0/Ability_E/Ability_Vampire_E_Escape.Ability_Vampire_E_Escape_C",
        ),
        _ => None,
    }
}

include!(concat!(env!("OUT_DIR"), "/client.rs"));
