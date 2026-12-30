#![forbid(unsafe_code)]

//! Share the declaration-dependent work of naming a field and resolving its
//! overlay. A live slot always wins over a cached hole or previous checksum.

use super::arrays::Expansion;
use super::names::Names;
use super::paths::Binding;
use super::rpc_arrays::Children;
use std::borrow::Cow;
use std::rc::Rc;
use std::sync::Arc;
use vrf_data::Catalog;
use vrf_decode::{
    EffectArrayKind, FieldType, GroupHashState, OVERLAY_TABLE, OverlayResolution, canonical_group,
    group_hash_state, movement, resolve_field_type_with_checksum_hashed,
};
use vrf_records::{FxHashMap, NetFieldExport, Registry};

const PLAYER: &str = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PlayerField {
    Subject,
    Body,
}

#[derive(Clone)]
pub(super) struct Property {
    generation: (u64, u64),
    pub name: Option<Arc<str>>,
    pub crc: Option<u32>,
    pub overlay: OverlayResolution,
    pub player: Option<PlayerField>,
    pub children: Option<Expansion>,
}

#[derive(Clone)]
pub(super) struct Argument {
    generation: (u64, u64),
    function: Arc<str>,
    pub qualified: Arc<str>,
    pub crc: Option<u32>,
    pub overlay: OverlayResolution,
    pub effect: Option<EffectArrayKind>,
    pub children: Option<Children>,
    grouped: bool,
}

impl Argument {
    pub fn name(&self) -> Option<&str> {
        self.crc.map(|_| &self.qualified[self.function.len() + 1..])
    }
}

// Local to a decoder. A call can lend its names to the parameter walker
// without holding a borrow of the mutable plan tables.
pub(super) struct Function {
    generation: (u64, u64),
    pub name: Option<Arc<str>>,
    pub crc: Option<u32>,
    pub movement: bool,
    pub path: Arc<str>,
    pub index: Option<usize>,
    pub resolved: bool,
}

struct Group {
    // Retain the path allocation as long as its address is an index key.
    path: Arc<str>,
    hash: GroupHashState,
    properties: Vec<u32>,
    arguments: Vec<u32>,
    functions: Vec<Option<Rc<Function>>>,
    members: Vec<Option<Option<FieldType>>>,
    member_generation: (u64, u64),
}

#[derive(Default)]
pub(super) struct Plans {
    paths: FxHashMap<usize, usize>,
    groups: Vec<Group>,
    properties: Vec<Property>,
    arguments: Vec<Argument>,
    last: Option<(usize, usize)>,
    bytes: usize,
}

const MAX_HANDLE: u32 = 1024;

// A declaration write can be unrelated to this slot. Revalidate a stale
// entry against the live field before repeating overlay and catalog lookups.
// A hole can still have a name supplied by the static overlay.
fn unchanged(field: Option<&NetFieldExport>, name: Option<&str>, crc: Option<u32>) -> bool {
    match field {
        None => crc.is_none(),
        Some(field) => crc == Some(field.compatible_checksum) && name == Some(&field.name),
    }
}

// A sparse handle costs one index. Only occupied slots have a plan, stored
// contiguously across groups. Large handles and unbudgeted generated names
// still decode normally, but leave no entry behind.
#[inline]
fn memo<'a, T: Clone>(
    arena: &'a mut Vec<T>,
    slots: &mut Vec<u32>,
    handle: u32,
    current: impl FnOnce(&mut T) -> bool,
    make: impl FnOnce() -> (T, bool),
) -> Cow<'a, T> {
    if handle >= MAX_HANDLE {
        return Cow::Owned(make().0);
    }
    let index = handle as usize;
    if slots.len() <= index {
        slots.resize(index + 1, u32::MAX);
    }
    let slot = &mut slots[index];
    let pos = *slot as usize;
    if arena.get_mut(pos).is_some_and(current) {
        return Cow::Borrowed(&arena[pos]);
    }
    let (next, keep) = make();
    if !keep {
        return Cow::Owned(next);
    }
    if *slot == u32::MAX {
        // At most 4096 groups with 1024 slots each.
        *slot = arena.len() as u32;
        arena.push(next);
    } else {
        arena[pos] = next;
    }
    Cow::Borrowed(&arena[*slot as usize])
}

impl Plans {
    fn group(&mut self, path: &Arc<str>) -> usize {
        let key = path.as_ptr() as usize;
        if let Some((last, pos)) = self.last {
            if key == last {
                return pos;
            }
        }
        let pos = match self.paths.get(&key) {
            Some(&index) => index,
            None => {
                if self.groups.len() >= 4096 || self.bytes + path.len() > 8 << 20 {
                    *self = Self::default();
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
                    members: Vec::new(),
                    member_generation: (0, 0),
                });
                index
            }
        };
        self.last = Some((key, pos));
        pos
    }

    pub fn property(
        &mut self,
        names: &mut Names,
        catalog: Catalog,
        registry: &Registry,
        group: &Binding,
        handle: u32,
    ) -> Cow<'_, Property> {
        let pos = self.group(&group.path);
        let plan = &mut self.groups[pos];
        let path = &plan.path;
        let generation = registry.declaration_generation();
        let declaration = || {
            group
                .index
                .and_then(|i| registry.groups()[i].get_field(handle))
        };
        memo(
            &mut self.properties,
            &mut plan.properties,
            handle,
            |p| {
                if p.generation != generation {
                    if !unchanged(declaration(), p.name.as_deref(), p.crc) {
                        return false;
                    }
                    p.generation = generation;
                }
                true
            },
            || {
                let declared = declaration();
                let crc = declared.map(|d| d.compatible_checksum);
                let name = declared
                    .map(|d| d.name.as_str())
                    .or_else(|| OVERLAY_TABLE.lookup_handle(path, handle));
                let player = match name {
                    Some("Subject") if canonical_group(path) == PLAYER => {
                        Some(PlayerField::Subject)
                    }
                    Some("SpawnedCharacter") if canonical_group(path) == PLAYER => {
                        Some(PlayerField::Body)
                    }
                    _ => None,
                };
                let property = Property {
                    generation,
                    name: name.map(|s| names.get(s)),
                    crc,
                    overlay: OVERLAY_TABLE.resolve_hashed(path, plan.hash, name, Some(handle), crc),
                    player,
                    children: name
                        .and_then(|name| Expansion::select(catalog, path, handle, name, crc)),
                };
                (property, true)
            },
        )
    }

    /// Array leaves use name/handle precedence without the parent's CRC.
    /// Cache misses as well as hits, but repeat all payload-dependent checks.
    pub fn member(
        &mut self,
        path: &Arc<str>,
        generation: (u64, u64),
        handle: u32,
        name: Option<&str>,
    ) -> Option<FieldType> {
        let pos = self.group(path);
        let plan = &mut self.groups[pos];
        let resolve = || {
            resolve_field_type_with_checksum_hashed(
                &OVERLAY_TABLE,
                path,
                plan.hash,
                name,
                Some(handle),
                None,
            )
        };
        if handle >= MAX_HANDLE {
            return resolve();
        }
        if plan.member_generation != generation {
            plan.members.clear();
            plan.member_generation = generation;
        }
        let i = handle as usize;
        if plan.members.len() <= i {
            plan.members.resize(i + 1, None);
        }
        *plan.members[i].get_or_insert_with(resolve)
    }

    /// A newly registered group may turn an inherited match into a tie.
    pub fn function(
        &mut self,
        names: &mut Names,
        registry: &Registry,
        block: &Binding,
        handle: u32,
    ) -> Rc<Function> {
        let generation = registry.declaration_generation();
        let pos = self.group(&block.path);
        let slots = &mut self.groups[pos].functions;
        let slot = handle as usize;
        let declaration = || {
            block
                .index
                .and_then(|i| registry.groups()[i].get_field(handle))
        };
        if let Some(Some(hit)) = slots.get_mut(slot) {
            if hit.generation == generation {
                return Rc::clone(hit);
            }
            // Only schema changes can affect parameter-group selection
            // when the function declaration itself has not changed.
            if let Some(entry) = Rc::get_mut(hit) {
                if entry.generation.0 == generation.0
                    && unchanged(declaration(), entry.name.as_deref(), entry.crc)
                {
                    entry.generation = generation;
                    return Rc::clone(hit);
                }
            }
        }
        let declared = declaration();
        let name = declared
            .map(|d| d.name.as_str())
            .or_else(|| OVERLAY_TABLE.lookup_handle(&block.path, handle));
        let params = name.and_then(|name| {
            registry.rpc_parameter_group(&block.path, name, |path, _| {
                (names.get(path), registry.group_index_by_path(path))
            })
        });
        let resolved = params.is_some();
        let (path, index) = params.unwrap_or_else(|| (block.path.clone(), None));
        let function = Function {
            generation,
            name: name.map(|s| names.get(s)),
            crc: declared.map(|d| d.compatible_checksum),
            movement: name == Some(movement::RPC),
            path,
            index,
            resolved,
        };
        if handle < MAX_HANDLE {
            if slots.len() <= slot {
                slots.resize_with(slot + 1, || None);
            }
            if let Some(hit) = &mut slots[slot] {
                if let Some(entry) = Rc::get_mut(hit) {
                    *entry = function;
                    return Rc::clone(hit);
                }
            }
            let entry = Rc::new(function);
            slots[slot] = Some(Rc::clone(&entry));
            return entry;
        }
        Rc::new(function)
    }

    pub fn argument(
        &mut self,
        names: &mut Names,
        catalog: Catalog,
        call: &super::rpc::Invocation<'_>,
        handle: u32,
    ) -> Cow<'_, Argument> {
        let path = call.group;
        let function = call.function;
        let grouped = call.declaration.is_some();
        let pos = self.group(path);
        let plan = &mut self.groups[pos];
        let declaration = || call.declaration.and_then(|g| g.get_field(handle));
        memo(
            &mut self.arguments,
            &mut plan.arguments,
            handle,
            |a| {
                if a.grouped != grouped || !Arc::ptr_eq(&a.function, function) {
                    return false;
                }
                if a.generation != call.generation {
                    if !unchanged(declaration(), a.name(), a.crc) {
                        return false;
                    }
                    a.generation = call.generation;
                }
                true
            },
            || {
                let declared = declaration();
                let name = declared.map(|d| d.name.as_str());
                let crc = declared.map(|d| d.compatible_checksum);
                let (qualified, keep) = names.parameter(function, name, handle);
                let argument = Argument {
                    generation: call.generation,
                    function: function.clone(),
                    qualified,
                    crc,
                    grouped,
                    overlay: OVERLAY_TABLE.resolve_hashed(path, plan.hash, name, Some(handle), crc),
                    effect: name.and_then(EffectArrayKind::from_param_name),
                    children: declared.and_then(|d| Children::select(catalog, path, function, d)),
                };
                (argument, keep)
            },
        )
    }
}
