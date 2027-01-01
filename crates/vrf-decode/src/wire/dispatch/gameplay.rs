#![forbid(unsafe_code)]

//! A gameplay effect can be retained as a bare body, a chained call or a
//! complete unresolved record. Validate framing before decoding any delta.

use crate::wire::{
    Error, GameplayEffectSource as Source, Route, Value,
    checks::{Result, component, require},
};
use crate::{
    Catalog,
    gameplay_effects::{self as effects, Window},
};
use vrf_base::Cursor;
use vrf_records::{FieldRecord, PacketSchema};

pub const ABILITIES_AND_BUFFS_COMPONENT: &str = "AbilitiesAndBuffsComponent";
pub const CHAINED_CNC_H1_FIELD_NAME: &str = "__vrfkit_chained_cnc_h1__";
pub const UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME: &str = "__vrfkit_unparsed_rep_layout_tail__";
pub const ACTIVE_GAMEPLAY_EFFECTS: &str = "ActiveGameplayEffects";
pub(in crate::wire) const CNC: &str =
    "/Script/ShooterGame.AresAbilitySystemComponent_ClassNetCache";
const SYSTEM: &str = "/Script/ShooterGame.AresAbilitySystemComponent";

pub(in crate::wire) fn decode(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    source: Source,
    envelope: Option<Cursor<'_>>,
    class: Option<&str>,
) -> Result<Value> {
    if !source.coverage().contains(catalog.build, catalog.scope) {
        return Err(Error::Unmeasured);
    }
    let label = row.field_name.as_deref().ok_or(Error::Declaration)?;
    let original = source == Source::AbilitiesAndBuffs
        && Source::retained(&row.group_path, label, row.handle)
        && envelope.is_none();
    let (h, name) = source.identity();
    require(
        (original || (Source::identify(&row.group_path, label) == Some(source) && row.handle == h))
            && row.compatible_checksum.is_none()
            && row.value.is_none()
            && source.trap_class().is_none_or(|path| class == Some(path))
            && component(schema, row) == Some(name),
    )?;

    let plan = catalog.route(Route::GameplayEffects);
    require(
        plan.enabled
            && plan.groups.iter().all(|g| {
                g.matches(schema.slot_count(g.path), |h| {
                    schema.field(g.path, h).is_some()
                })
            })
            && plan
                .required
                .iter()
                .all(|d| schema.field(CNC, d.handle) == Some((d.name, d.crc))),
    )?;
    let raw = row.raw_bits.as_deref().ok_or(effects::Error::Window)?;
    let window = match (source, envelope) {
        (Source::Chained | Source::AbilitiesAndBuffs, Some(reader)) => {
            require(
                effects::class_net_cache_body(reader)?.matches_remaining(raw, row.bit_count.into()),
            )?;
            Window::Body
        }
        (Source::Named, None) => Window::Body,
        (Source::AbilitiesAndBuffs, None) if original => Window::ClassNetCache,
        (Source::WallTrap | Source::WallTrapTail | Source::RepLayoutTail, None) => {
            Window::ClassNetCache
        }
        _ => return Err(Error::Declaration),
    };
    let delta = effects::decode(raw, row.bit_count, window)?;
    let changes = &delta.changed_items;
    if !changes.is_empty() {
        let attributes = changes.iter().any(|c| !c.modified_attributes.is_empty());
        let magnitudes = changes.iter().any(|c| !c.evaluated_magnitudes.is_empty());
        for d in plan.watch {
            if matches!(d.handle, 28..=31) && !attributes || d.handle == 39 && !magnitudes {
                continue;
            }
            require(schema.field(SYSTEM, d.handle) == Some((d.name, d.crc)))?;
        }
        require(changes.iter().all(|v| {
            schema.guid(v.definition_net_guid).is_some()
                && v.modified_attributes
                    .iter()
                    .all(|a| schema.guid(a.owner_net_guid).is_some())
        }))?;
    }
    Ok(Value::GameplayEffects {
        source,
        delta: Box::new(delta),
    })
}
