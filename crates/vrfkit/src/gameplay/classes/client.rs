//! Optional client metadata beside the exact actor catalog.
//!
//! The snapshot has no build label. A packet can verify a class, never
//! the applicability of a particular radius or duration. UI slots and
//! replay associations are different axes. Static assets do not establish
//! actors, ownership, casts, effects or their timing.
//!
//! `lookup` includes metadata-only assets. Use `registered` to require
//! an actual class group in this packet and `opens` for actor evidence.

use super::{Agent, Class, Slot};
use crate::wire::enums::{Code, signature};
use crate::wire::reflection::{Coverage, Decoder, Scope, Value};
use crate::{ActorRecord, PacketSchema, ReplayRecords};

mod data;
#[cfg(test)]
mod tests;

/// A missing build is deliberate. The catalog's packet evidence has its
/// own branch and stream coverage, independent of this snapshot.
pub const CLIENT_BUILD: Option<&str> = None;

/// UI classification, independent of the actor role in `Class`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Category {
    Blind,
    Ground,
    Projectile,
    Smoke,
    Summon,
    Trap,
    Wall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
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
    /// Unpromoted source property. A name may have several values.
    Additional(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unit {
    Centimetres,
    Milliseconds,
}

/// One non-null measurement and its provenance, including inherited values.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Measurement {
    pub metric: Metric,
    pub value: f64,
    pub unit: Unit,
    pub source_asset: &'static str,
    /// Property name, tuning key or derivation expression.
    pub field: &'static str,
}

/// A table entry is not necessarily the active value of a class.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Tuning {
    pub table: &'static str,
    pub key: &'static str,
    pub unit: Unit,
    pub value: f64,
}

/// Independent observations anywhere in the selected build and stream.
/// These need not have occurred in the same file, packet or lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Evidence {
    pub opened: bool,
    pub static_reference: bool,
    /// Measured size of this exact actor group, if declared.
    pub slots: Option<u32>,
}

#[derive(Debug)]
struct Groups {
    opens: Coverage,
    sizes: Vec<(u32, Coverage)>,
}

impl Groups {
    fn slots(&self, decoder: Decoder, scope: Scope) -> Option<u32> {
        let mut sizes = self
            .sizes
            .iter()
            .filter(|(_, c)| c.contains(decoder, scope));
        let &(slots, _) = sizes.next()?;
        sizes.next().is_none().then_some(slots)
    }

    fn registered(
        &self,
        path: &str,
        schema: PacketSchema<'_>,
        decoder: Decoder,
        scope: Scope,
    ) -> bool {
        self.slots(decoder, scope).is_some_and(|slots| {
            schema.slot_count(path) == Some(slots)
                && schema.field(path, 3) == Some(("216", 4_109_980_037))
                && schema.field(path, 12) == Some(("215", 1_710_918_439))
        })
    }
}

/// Complete, case-sensitive package and class identity. Missing fields
/// stay absent. In particular `ui_slot` never overrides `live.ability`.
#[derive(Debug)]
#[non_exhaustive]
pub struct Spec {
    pub path: &'static str,
    pub agent: Agent,
    pub live: Option<&'static Class>,
    pub ui_slot: Option<Slot>,
    pub client_category: Option<Category>,
    pub client_ability: Option<&'static str>,
    /// Blueprint present in the separate reflection schema.
    pub blueprint: bool,
    groups: Groups,
    references: Coverage,
    measurements: Vec<Measurement>,
}

impl Spec {
    /// All primary and supplementary values, including duplicate properties.
    #[must_use]
    pub fn measurements(&self) -> &[Measurement] {
        &self.measurements
    }

    /// A unique value only. Inspect `measurements` for repeated fields.
    #[must_use]
    pub fn measurement(&self, metric: Metric) -> Option<&Measurement> {
        let mut hits = self.measurements.iter().filter(|m| m.metric == metric);
        let value = hits.next()?;
        hits.next().is_none().then_some(value)
    }

    #[must_use]
    pub fn evidence(&self, decoder: Decoder, scope: Scope) -> Evidence {
        Evidence {
            opened: self.groups.opens.contains(decoder, scope),
            static_reference: self.references.contains(decoder, scope),
            slots: self.groups.slots(decoder, scope),
        }
    }
}

/// Metadata and live identities in path order, including unobserved assets.
#[must_use]
pub fn specs() -> &'static [Spec] {
    &data::SPECS
}

/// Independent tuning values sorted by (table, key).
#[must_use]
pub fn tuning() -> &'static [Tuning] {
    &data::TUNING
}

#[must_use]
pub fn lookup(path: &str) -> Option<&'static Spec> {
    let index = specs().binary_search_by(|s| s.path.cmp(path)).ok()?;
    Some(&specs()[index])
}

/// Require a live catalog association and both actor role declarations
/// at the measured group size. A registration need not have an open.
#[must_use]
pub fn registered(
    path: &str,
    schema: PacketSchema<'_>,
    decoder: Decoder,
    scope: Scope,
) -> Option<&'static Spec> {
    let spec = lookup(path)?;
    spec.live?;
    spec.groups
        .registered(path, schema, decoder, scope)
        .then_some(spec)
}

/// Verify the actual character body separately from ability actors.
#[must_use]
pub fn registered_agent(
    path: &str,
    schema: PacketSchema<'_>,
    decoder: Decoder,
    scope: Scope,
) -> Option<Agent> {
    let agent = Agent::from_character_class(path)?;
    let (_, groups) = data::BODIES.iter().find(|(a, _)| *a == agent)?;
    groups
        .registered(path, schema, decoder, scope)
        .then_some(agent)
}

/// Only measured actor opens with both role fields already available in
/// this packet's schema. Earlier opens can still appear in `super::opens`.
/// Dormancy wakes remain distinct, in physical order.
pub fn opens(
    packet: ReplayRecords<'_>,
    decoder: Decoder,
    scope: Scope,
) -> impl Iterator<Item = (&ActorRecord, &'static Spec)> {
    super::opens(packet).filter_map(move |(actor, class)| {
        let spec = registered(class.path, packet.schema, decoder, scope)?;
        (actor.actor_net_guid != 0 && spec.groups.opens.contains(decoder, scope))
            .then_some((actor, spec))
    })
}

/// A smoke state or external resource slot on the same packet, channel and
/// actor as a single measured open. This establishes neither a cast nor a
/// lifetime. An external slot does not identify a UI hotkey.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct OpeningCode<'a> {
    /// Ordinal in `ReplayRecords.fields`.
    pub row_index: usize,
    pub actor: &'a ActorRecord,
    pub spec: &'static Spec,
    pub code: Code,
}

const ESCAPE: &str =
    "/Game/Characters/Vampire/S0/Ability_E/Ability_Vampire_E_Escape.Ability_Vampire_E_Escape_C";

/// Verified actor and code pairs in field order. Conflicting or missing
/// evidence yields no pair. Use [`Decoder::scalar`] to inspect a field
/// independently, including any declaration or payload refusal.
pub fn opening_codes(
    packet: ReplayRecords<'_>,
    decoder: Decoder,
    scope: Scope,
) -> impl Iterator<Item = OpeningCode<'_>> {
    packet
        .fields
        .iter()
        .enumerate()
        .filter_map(move |(row_index, row)| {
            let crc = row.compatible_checksum?;
            let path = match crc {
                2_250_887_200 => row.group_path.as_ref(),
                4_096_927_958 => ESCAPE,
                _ => return None,
            };
            let mut matches = packet.actors.iter().filter(|a| {
                a.event == "open"
                    && a.packet_id == row.packet_id
                    && a.channel_index == row.channel_index
                    && a.actor_net_guid == row.actor_net_guid
            });
            let actor = matches.next()?;
            if matches.next().is_some() || actor.class_path.as_deref() != Some(path) {
                return None;
            }
            let spec = registered(path, packet.schema, decoder, scope)?;
            if !spec.groups.opens.contains(decoder, scope) {
                return None;
            }
            let Value::Code(value) = decoder.scalar(packet.schema, row, scope)?.ok()?.value else {
                return None;
            };
            Some(OpeningCode {
                row_index,
                actor,
                spec,
                code: Code {
                    signature: signature(crc)?,
                    value,
                },
            })
        })
}
