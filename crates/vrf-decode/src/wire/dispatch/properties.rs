#![forbid(unsafe_code)]

//! Property owners, companion deltas and GUID runs. Consecutive GUID words
//! must come from one physical source. A truncated run is still one refusal.

use crate::wire::{
    AbilityTuning, AssetId, Error, HitResult, ReferenceList, RevealDelta, RiftUpdate, Route, Scope,
    Tagged, Value,
    checks::{Proof, Result, class_package, component, raw, require, tag},
    same_source,
};
use crate::{
    Catalog, continuous_effects::Layout, hit_result::Kind, replicated, structs::RoundResultLayout,
};
use vrf_records::{FieldRecord, PacketSchema};

pub(in crate::wire) fn asset_run(fields: &[FieldRecord]) -> Option<(Route, usize)> {
    let first = fields.first()?;
    let (route, start) =
        Route::asset_word(first.field_name.as_deref()?, first.compatible_checksum?)?;
    let (_, words) = route.asset_words()?;
    let count = fields
        .iter()
        .zip(&words[start..])
        .take_while(|(r, c)| r.compatible_checksum == Some(**c) && same_source(first, r))
        .count();
    Some((route, count))
}

pub(in crate::wire) fn asset(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    route: Route,
    fields: &[FieldRecord],
) -> Result<Value> {
    if fields.len() != 4 {
        return Err(Error::Asset);
    }
    let p = Proof::property(catalog, schema, route, &fields[0])?;
    require(p.root.name == "A")?;
    let mut words = [0; 4];
    for (i, row) in fields.iter().enumerate() {
        require(
            row.handle == p.root.handle + i as u32
                && row.field_name.as_deref() == Some(["A", "B", "C", "D"][i]),
        )?;
        let bytes = row
            .raw_bits
            .as_deref()
            .filter(|_| row.bit_count == 32)
            .and_then(|s| s.try_into().ok())
            .ok_or(Error::Asset)?;
        words[i] = i32::from_le_bytes(bytes);
    }
    Ok(Value::Asset(AssetId(words)))
}

pub(in crate::wire) fn property(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    route: Route,
    row: &FieldRecord,
) -> Result<Value> {
    use Route as R;
    if matches!(route, R::ZoomTransition | R::ZoomCooldown) {
        return zoom(catalog, schema, route, row);
    }
    require(schema.group(&row.group_path).is_some())?;
    let bytes = raw(row)?;
    let bits = row.bit_count;
    let build = catalog.build;
    let actor = row.actor_net_guid;
    let h = row.handle;
    if route == R::RequestedIgnoreActors
        && row.group_path.as_ref() == "/Script/ShooterGame.PrecalculatedProjectileMovementComponent"
        && !catalog
            .route(route)
            .required
            .iter()
            .any(|r| r.group.matches(&row.group_path))
    {
        return Err(Error::Unmeasured);
    }
    let p = Proof::property(catalog, schema, route, row)?;
    let owned = |name: &str| {
        require(actor & 1 == 0 && row.value.is_none() && component(schema, row) == Some(name))
    };
    let registered = |id| schema.guid(id).is_some_and(|(path, _)| !path.is_empty());
    Ok(match route {
        R::SlotModifiers => {
            Value::SlotModifiers(replicated::slot_modifiers(bytes, bits, build.modifiers())?)
        }
        R::MultiContents => Value::MultiContents(replicated::multi_contents(bytes, bits)?),
        R::AttachmentDataAssetIds => Value::Attachments(replicated::attachments(bytes, bits, h)?),
        R::PredictedForceModules => {
            Value::PredictedForceModule(replicated::predicted_force_module(bytes, bits, actor)?)
        }
        R::TrackedRewards => Value::TrackedRewards(replicated::tracked_rewards(bytes, bits, h)?),
        R::SelectedV2 => {
            owned("PersonalizationComponent")?;
            let values = replicated::selected(bytes, bits, build.selection())?;
            require(values.iter().flat_map(|v| v.references()).all(registered))?;
            Value::SelectedV2(values)
        }
        R::AbilityTunings => {
            owned("AbilityTuning")?;
            tunings(schema, bytes, bits)?
        }
        R::RoundResults => {
            require(actor != 0 && row.object_net_guid.is_none() && row.value.is_none())?;
            rounds(p, actor, bytes, bits)?
        }
        R::ActiveEffects => {
            require(component(schema, row) == Some("EffectManager"))?;
            effects(p, bytes, bits)?
        }
        R::ActiveBlinds => {
            owned("BlindManagerComponent")?;
            let delta = Layout::from(build).decode_blinds(bytes, bits)?;
            require(
                delta
                    .writes
                    .iter()
                    .filter_map(|w| w.blind_config_net_guid)
                    .all(registered),
            )?;
            Value::ActiveBlinds(delta)
        }
        R::EntranceResults | R::ExitResults => {
            require(hit_owner(row))?;
            let kind = if route == R::EntranceResults {
                Kind::Entrance
            } else {
                Kind::Exit
            };
            let hit = kind.decode(bytes, bits).map_err(Error::Hit)?;
            require(hit_references(schema, &hit))?;
            Value::Hit(Box::new(hit))
        }
        R::ActorList | R::RequestedIgnoreActors => references(p, row, bytes)?,
        R::DebuffRevealedActors | R::DebuffRevealedCharacters | R::LastRevealSource => {
            owned("TeamReconInfoComponent")?;
            reveal(p, row, bytes)?
        }
        R::RiftReplenishTimes => {
            owned("Comp_Rift_X_RiftTracker")?;
            let update = RiftUpdate::decode(bytes, bits)?;
            if catalog.scope == Scope::Checkpoint && update != RiftUpdate::Clear {
                return Err(Error::Unmeasured);
            }
            Value::RiftReplenishTimes(update)
        }
        _ => return Err(Error::Unmeasured),
    })
}

fn zoom(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    route: Route,
    row: &FieldRecord,
) -> Result<Value> {
    let name = match row.group_path.as_ref() {
        "/Script/ShooterGame.ZoomMultiplierComponent" => "ZoomMultiplier",
        "/Script/ShooterGame.AnimatedZoomComponent" if route == Route::ZoomCooldown => {
            "AnimatedZoom"
        }
        _ => return Err(Error::Declaration),
    };
    if !catalog
        .route(route)
        .required
        .iter()
        .any(|r| r.group.matches(&row.group_path))
    {
        return Err(Error::Unmeasured);
    }
    let p = Proof::property(catalog, schema, route, row)?;
    require(row.actor_net_guid & 1 == 0 && component(schema, row) == Some(name))?;
    Ok(Value::ZoomCode(p.code(p.root, row)?))
}

fn tunings(schema: PacketSchema<'_>, bytes: &[u8], bits: u32) -> Result<Value> {
    require(schema.group("NetworkGameplayTagNodeIndex").is_some())?;
    let items = replicated::ability_tunings(bytes, bits)?;
    let mut result = Vec::<AbilityTuning>::with_capacity(items.len());
    for values in items {
        let name = tag(schema, values.tag_index)?;
        require(
            name.len() <= 256
                && name.starts_with("AbilityTuning.")
                && name.split('.').all(|part| {
                    !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                })
                && !result.iter().any(|v| v.tag_name == name),
        )?;
        let class_package = match values.class_net_guid {
            0 => None,
            id => Some(class_package(schema, id).ok_or(Error::Declaration)?.into()),
        };
        result.push(AbilityTuning {
            values,
            class_package,
            tag_name: name.into(),
        });
    }
    Ok(Value::AbilityTunings(result))
}

fn rounds(p: Proof<'_>, actor: u32, bytes: &[u8], bits: u32) -> Result<Value> {
    let rows = RoundResultLayout::from(p.catalog.build).decode(bytes, bits)?;
    if rows.iter().any(|r| r.eliminated_teams.is_some()) {
        require(p.relevant(p.spec.watch).all(|r| p.checks(r)))?;
    }
    for teams in rows.iter().filter_map(|r| r.eliminated_teams.as_ref()) {
        let mut previous = None;
        for t in teams {
            let (name, parent) = p
                .schema
                .guid(t.component_net_guid)
                .ok_or(Error::Declaration)?;
            require(
                matches!(name, "BlueTeam" | "RedTeam")
                    && Some(name) != previous
                    && parent == Some(actor),
            )?;
            previous = Some(name);
        }
    }
    Ok(Value::RoundResults(rows))
}

fn tags<T>(p: Proof<'_>, first: u32, entries: &[Tagged<T>]) -> Result<()> {
    let empty_vectors = first == 14
        && entries.is_empty()
        && p.catalog.scope == Scope::Checkpoint
        && p.catalog.build.effects().empty_checkpoint_vectors
        && [14, 15]
            .into_iter()
            .all(|h| p.schema.field(p.receiver, h).is_none());
    if !empty_vectors {
        p.member(first)?;
        p.member(first + 1)?;
    }
    for (i, t) in entries.iter().enumerate() {
        let n = tag(p.schema, t.tag_index)?;
        require(
            (n == "FXC"
                || n.starts_with("FXC.")
                || (first == 10 && n == "FiringState.AmmoRemaining"))
                && !entries[..i]
                    .iter()
                    .any(|prior| tag(p.schema, prior.tag_index) == Ok(n)),
        )?;
    }
    Ok(())
}

fn effects(p: Proof<'_>, bytes: &[u8], bits: u32) -> Result<Value> {
    let items = Layout::from(p.catalog.build).decode_active(bytes, bits, p.catalog.scope)?;
    for item in &items {
        require(class_package(p.schema, item.effect_type_net_guid).is_some())?;
        for h in item.handles() {
            p.member(h)?
        }
        if let Some(v) = &item.floats {
            tags(p, 10, v)?
        }
        if let Some(v) = &item.vectors {
            tags(p, 14, v)?
        }
        if let Some(v) = &item.objects {
            tags(p, 18, v)?
        }
    }
    Ok(Value::ActiveEffects(items))
}

fn references(p: Proof<'_>, row: &FieldRecord, bytes: &[u8]) -> Result<Value> {
    let actor = row.actor_net_guid;
    let obj = row.object_net_guid.ok_or(Error::Declaration)?;
    require(
        row.value.is_none() && actor != 0 && obj != 0 && obj != actor && (actor | obj) & 1 == 0,
    )?;
    if p.route == Route::ActorList {
        require(p.schema.guid(obj).is_none())?;
        let list = ReferenceList::actors(bytes, row.bit_count, row.handle)?;
        require(
            (p.catalog.scope == Scope::Main || list.is_complete())
                && list.writes().iter().all(|&(_, id)| {
                    id != actor && id != obj && (id & 1 == 1) == p.schema.guid(id).is_some()
                }),
        )?;
        Ok(Value::ActorList(list))
    } else {
        let name = match p.root.alternative {
            1 => "FiniteSpeedMovement",
            2 => "Comp_Projectile_FloatCurveMovement",
            3 => "PrecalculatedProjectileMovement",
            _ => return Err(Error::Declaration),
        };
        require(component(p.schema, row) == Some(name))?;
        let list = ReferenceList::requested_ignore_actors(bytes, row.bit_count)?;
        require(
            list.writes()
                .iter()
                .all(|&(_, id)| id != actor && p.schema.guid(id).is_none()),
        )?;
        Ok(Value::RequestedIgnoreActors(list))
    }
}

fn reveal(p: Proof<'_>, row: &FieldRecord, bytes: &[u8]) -> Result<Value> {
    let layout = p.catalog.build.reveal().ok_or(Error::Unmeasured)?;
    let actor = row.actor_net_guid;
    let dynamic = |id| id != actor && p.schema.guid(id).is_none();
    let checkpoint = p.catalog.scope == Scope::Checkpoint;
    if p.route == Route::LastRevealSource {
        let id = replicated::net_guid(bytes, row.bit_count)?;
        require(
            (id == 0 && row.bit_count == 8)
                || (!checkpoint && matches!(row.bit_count, 16 | 24) && id & 1 == 0 && dynamic(id)),
        )?;
        return Ok(Value::LastRevealSource(id));
    }
    let delta = RevealDelta::decode(bytes, row.bit_count, layout)?;
    if checkpoint && delta.capacity() != 0 {
        return Err(Error::Unmeasured);
    }
    for w in delta.writes() {
        require(dynamic(w.actor_net_guid))?;
        if let Some(team) = w.instigator_team_net_guid {
            let Some(("BombTeam", Some(owner))) = p.schema.guid(team) else {
                return Err(Error::Declaration);
            };
            require(owner & 1 == 0 && ![0, actor, team, w.actor_net_guid].contains(&owner))?;
        }
    }
    Ok(Value::Revealed(delta))
}

pub(in crate::wire) fn hit_owner(row: &FieldRecord) -> bool {
    row.actor_net_guid != 0
        && row.actor_net_guid & 1 == 0
        && row.object_net_guid.is_none()
        && row.value.is_none()
}

pub(in crate::wire) fn physical_material(schema: PacketSchema<'_>, id: u32) -> bool {
    let Some((name, Some(parent))) = schema.guid(id) else {
        return false;
    };
    let Some((folder, leaf)) = schema
        .guid(parent)
        .and_then(|(path, _)| path.rsplit_once('/'))
    else {
        return false;
    };
    name == leaf
        && match folder {
            "/Game/Environment/PhysicalMaterials" => name.starts_with("M_"),
            "/Engine/EngineMaterials" => {
                matches!(name, "DefaultPhysicalMaterial" | "PhysMat_Rubber")
            }
            "/Game/Materials" => name == "SoundBlocker_Pys_Mat",
            _ => false,
        }
}

pub(in crate::wire) fn hit_references(schema: PacketSchema<'_>, hit: &HitResult) -> bool {
    (hit.physical_material_net_guid == 0
        || physical_material(schema, hit.physical_material_net_guid))
        && (hit.component_net_guid == 0
            || schema
                .guid(hit.component_net_guid)
                .is_some_and(|(_, outer)| outer == Some(hit.actor_net_guid)))
}
