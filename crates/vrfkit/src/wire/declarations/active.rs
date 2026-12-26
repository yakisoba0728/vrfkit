//! Snapshot declarations are sparse, particularly in checkpoints. Check
//! each transmitted slot before admitting the complete parent observation.

use super::{
    Error, FieldRecord, NetFieldExportGroup, NetGuidCache, Plan, Signature, SnapshotScope, Value,
    declares, require, source_component,
};
use crate::wire::{ActiveEffect, Tagged};

const MANAGER: &str = "/Script/ShooterGame.EffectManagerComponent";
const TAGS: &str = "NetworkGameplayTagNodeIndex";

fn signature(slot: u32, source_first: bool) -> Option<Signature> {
    Some(match slot {
        3 | 4 if (slot == 3) == source_first => ("SourceID", 1_889_256_837),
        3 | 4 => ("EffectID", 1_129_645_208),
        5 => ("bLocalEffect", 188_844_999),
        6 => ("bTransient", 1_050_480_628),
        7 => ("EffectType", 3_979_845_188),
        8 => ("WaitOnReplicationActor", 379_828_422),
        9 => ("FloatValues", 3_597_032_544),
        13 => ("VectorValues", 3_133_045_507),
        17 => ("ObjectValues", 865_691_585),
        29 => ("249", 4_117_640_325),
        30 => ("Translation", 2_319_708_401),
        31 => ("Scale3D", 1_718_874_636),
        32 => ("Socket", 1_606_293_411),
        33 => ("StartTimeStamp", 3_801_979_459),
        34 => ("AllianceFilter", 4_140_995_033),
        _ => return None,
    })
}

fn effect_class(cache: &NetGuidCache, guid: u32) -> bool {
    let Some(class) = cache
        .get_path_by_guid(guid)
        .and_then(|name| name.strip_suffix("_C"))
    else {
        return false;
    };
    let Some(parent) = cache.get_outer_guid(guid) else {
        return false;
    };
    !class.is_empty()
        && parent.0 & 1 == 1
        && cache.get_outer_guid(parent.0).is_none()
        && cache.get_path_by_guid(parent.0).is_some_and(|path| {
            path.starts_with("/Game/")
                && path
                    .rsplit('/')
                    .next()
                    .is_some_and(|base| base.eq_ignore_ascii_case(class))
        })
}

fn tags<T>(
    table: Option<&NetFieldExportGroup>,
    pairs: &[Tagged<T>],
    floats: bool,
) -> Result<(), Error> {
    for (i, pair) in pairs.iter().enumerate() {
        let group = table.ok_or(Error::Declaration)?;
        let tag = group.get_field(pair.tag_index).ok_or(Error::Declaration)?;
        let name = tag.name.as_str();
        require(
            group.path == TAGS
                && tag.compatible_checksum == 0
                && (name == "FXC"
                    || name.starts_with("FXC.")
                    || (floats && name == "FiringState.AmmoRemaining"))
                && !pairs[..i]
                    .iter()
                    .any(|p| group.get_field(p.tag_index).is_some_and(|t| t.name == name)),
        )?;
    }
    Ok(())
}

fn lists(
    group: &NetFieldExportGroup,
    table: Option<&NetFieldExportGroup>,
    allow_empty_vectors_without_children: bool,
    item: &ActiveEffect,
) -> Result<(), Error> {
    if let Some(values) = &item.floats {
        require(declares(
            group,
            10,
            &[("58", 68_903_861), ("Float", 400_309_560)],
        ))?;
        tags(table, values, true)?;
    }
    if let Some(values) = &item.vectors {
        // Some checkpoint declarations omit both children of a completely
        // empty VectorValues. A single missing child is always a refusal.
        let absent = allow_empty_vectors_without_children
            && values.is_empty()
            && group.get_field(14).is_none()
            && group.get_field(15).is_none();
        require(absent || declares(group, 14, &[("58", 3_075_005_098), ("59", 1_853_709_313)]))?;
        tags(table, values, false)?;
    }
    if let Some(values) = &item.objects {
        require(declares(
            group,
            18,
            &[("58", 2_655_104_283), ("100", 2_185_215_010)],
        ))?;
        tags(table, values, false)?;
    }
    Ok(())
}

pub(super) fn snapshot(
    plan: Plan,
    scope: SnapshotScope,
    cache: &NetGuidCache,
    group: &NetFieldExportGroup,
    row: &FieldRecord,
    raw: &[u8],
) -> Result<Value, Error> {
    require(
        group.path == MANAGER
            && group.len() == 37
            && source_component(cache, row, MANAGER, |name| name == "EffectManager"),
    )?;
    let items = plan.effects.decode_active(raw, row.bit_count, scope)?;
    let table = cache.get_group_by_path(TAGS);
    for item in &items {
        require(effect_class(cache, item.effect_type_net_guid))?;
        for slot in item.handles() {
            let sig = signature(slot, plan.effects.source_first()).ok_or(Error::Declaration)?;
            require(declares(group, slot, &[sig]))?;
        }
        lists(
            group,
            table,
            scope == SnapshotScope::Checkpoint && plan.empty_vectors_without_children,
            item,
        )?;
    }
    Ok(Value::ActiveEffects(items))
}
