#![forbid(unsafe_code)]

//! Share the declaration-dependent work of naming a field and resolving its
//! overlay. A live slot always wins over a cached hole or previous checksum.

use super::arrays::Expansion;
use super::names::Names;
use super::paths::Binding;
use super::rpc_arrays::Children;
use std::sync::Arc;
use vrf_data::Catalog;
use vrf_decode::{
    EffectArrayKind, GroupHashState, OVERLAY_TABLE, OverlayResolution, canonical_group,
    group_hash_state,
};
use vrf_records::{FxHashMap, Registry};

const PLAYER: &str = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PlayerField {
    Subject,
    Body,
    Other,
}

#[derive(Clone)]
pub(super) struct Property {
    pub name: Option<Arc<str>>,
    pub crc: Option<u32>,
    pub overlay: OverlayResolution,
    pub player: Option<PlayerField>,
    pub children: Option<Expansion>,
}

#[derive(Clone)]
pub(super) struct Argument {
    pub qualified: Arc<str>,
    pub crc: Option<u32>,
    pub overlay: OverlayResolution,
    pub effect: Option<EffectArrayKind>,
    pub children: Option<Children>,
    dot: usize,
    grouped: bool,
}

impl Argument {
    pub fn name(&self) -> Option<&str> {
        self.crc.map(|_| &self.qualified[self.dot + 1..])
    }
}

#[derive(Clone)]
pub(super) struct Parameters {
    pub path: Arc<str>,
    pub index: Option<usize>,
}

struct Function {
    name: Arc<str>,
    generation: u64,
    params: Option<Parameters>,
}

struct Group {
    // Retain the path allocation as long as its address is an index key.
    path: Arc<str>,
    hash: GroupHashState,
    properties: Vec<Option<Box<Property>>>,
    arguments: Vec<Option<Box<Argument>>>,
    functions: Vec<Option<Box<Function>>>,
}

#[derive(Default)]
pub(super) struct Plans {
    paths: FxHashMap<usize, usize>,
    groups: Vec<Group>,
    last: Option<(usize, usize)>,
    bytes: usize,
}

fn slot<T>(slots: &mut Vec<Option<Box<T>>>, handle: u32) -> Option<&mut Option<Box<T>>> {
    if handle >= 1024 {
        return None;
    }
    let index = handle as usize;
    if slots.len() <= index {
        slots.resize_with(index + 1, || None);
    }
    Some(&mut slots[index])
}

impl Plans {
    fn group(&mut self, path: &Arc<str>) -> &mut Group {
        let key = path.as_ptr() as usize;
        if let Some((last, pos)) = self.last {
            if key == last {
                return &mut self.groups[pos];
            }
        }
        let pos = match self.paths.get(&key) {
            Some(&index) => index,
            None => {
                if self.groups.len() >= 4096 || self.bytes + path.len() > 8 << 20 {
                    self.groups.clear();
                    self.paths.clear();
                    self.bytes = 0;
                }
                self.bytes += path.len();
                let index = self.groups.len();
                self.paths.insert(key, index);
                self.groups.push(Group {
                    path: path.clone(),
                    hash: group_hash_state(path),
                    properties: Vec::new(),
                    arguments: Vec::new(),
                    functions: Vec::new(),
                });
                index
            }
        };
        self.last = Some((key, pos));
        &mut self.groups[pos]
    }

    pub fn property(
        &mut self,
        names: &mut Names,
        catalog: Catalog,
        registry: &Registry,
        group: &Binding,
        handle: u32,
    ) -> Property {
        let declared = group
            .index
            .and_then(|idx| registry.groups()[idx].get_field(handle));
        let crc = declared.map(|d| d.compatible_checksum);
        let plan = self.group(&group.path);
        let cached = slot(&mut plan.properties, handle);
        if let Some(hit) = cached.as_deref().and_then(Option::as_deref) {
            if crc == hit.crc && declared.is_none_or(|d| hit.name.as_deref() == Some(&d.name)) {
                return hit.clone();
            }
        }
        let path = &plan.path;
        let name = declared
            .map(|d| d.name.as_str())
            .or_else(|| OVERLAY_TABLE.lookup_handle(path, handle));
        let player = match name {
            Some("Subject") if canonical_group(path) == PLAYER => Some(PlayerField::Subject),
            Some("SpawnedCharacter") if canonical_group(path) == PLAYER => Some(PlayerField::Body),
            Some(_) if canonical_group(path) == PLAYER => Some(PlayerField::Other),
            _ => None,
        };
        let property = Property {
            name: name.map(|s| names.get(s)),
            crc,
            overlay: OVERLAY_TABLE.resolve_hashed(path, plan.hash, name, Some(handle), crc),
            player,
            children: name.and_then(|name| Expansion::select(catalog, path, handle, name, crc)),
        };
        if let Some(place) = cached {
            *place = Some(Box::new(property.clone()));
        }
        property
    }

    /// A newly registered group may turn an inherited match into a tie.
    pub fn parameters(
        &mut self,
        names: &mut Names,
        registry: &Registry,
        block: &Arc<str>,
        handle: u32,
        name: &Arc<str>,
    ) -> Option<Parameters> {
        let generation = registry.schema_generation();
        let cached = slot(&mut self.group(block).functions, handle);
        if let Some(hit) = cached.as_deref().and_then(Option::as_deref) {
            if hit.generation == generation && hit.name == *name {
                return hit.params.clone();
            }
        }
        let params = registry.rpc_parameter_group(block, name, |path, _| Parameters {
            path: names.get(path),
            index: registry.group_index_by_path(path),
        });
        if let Some(place) = cached {
            *place = Some(Box::new(Function {
                name: name.clone(),
                generation,
                params: params.clone(),
            }));
        }
        params
    }

    pub fn argument(
        &mut self,
        names: &mut Names,
        catalog: Catalog,
        call: &super::rpc::Invocation<'_>,
        handle: u32,
    ) -> Argument {
        let path = &call.group;
        let function = call.function;
        let grouped = call.declaration.is_some();
        let declared = call.declaration.and_then(|g| g.get_field(handle));
        let name = declared.map(|d| d.name.as_str());
        let crc = declared.map(|d| d.compatible_checksum);
        let plan = self.group(path);
        let cached = slot(&mut plan.arguments, handle);
        if let Some(hit) = cached.as_deref().and_then(Option::as_deref) {
            if hit.crc == crc
                && hit.grouped == grouped
                && &hit.qualified[..hit.dot] == function
                && hit.name() == name
            {
                return hit.clone();
            }
        }
        let (qualified, keep) = names.parameter(function, name, handle);
        let argument = Argument {
            qualified,
            crc,
            dot: function.len(),
            grouped,
            overlay: OVERLAY_TABLE.resolve_hashed(path, plan.hash, name, Some(handle), crc),
            effect: name.and_then(EffectArrayKind::from_param_name),
            children: declared.and_then(|d| Children::select(catalog, path, function, d)),
        };
        if let Some(place) = cached.filter(|_| keep) {
            *place = Some(Box::new(argument.clone()));
        }
        argument
    }
}
