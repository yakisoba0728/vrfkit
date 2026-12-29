//! Name, handle and checksum overlays. All lookup paths are exact and
//! allocation-free, including a possible leading boolean 'b'.

use crate::{FIELD_TYPES, FieldType};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OverlayEntry {
    pub group_path: &'static str,
    pub field_name: &'static str,
    pub field_type: FieldType,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OverlayHandleEntry {
    pub group_path: &'static str,
    pub handle: u32,
    pub field_name: &'static str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScopedType {
    pub group_path: &'static str,
    pub field_name: &'static str,
    pub compatible_checksum: u32,
    pub field_type: FieldType,
}

include!(concat!(env!("OUT_DIR"), "/overlay.rs"));

pub const GROUP_ALIASES: &[(&str, &str)] = &[
    (
        "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C",
        "/Game/GameModes/Bomb/BombGameState.BombGameState_C",
    ),
    (
        "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_PlayerState.Swiftplay_EoRCredits_PlayerState_C",
        "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C",
    ),
];

pub const ENGINE_OBJECT_REFS: &[&str] = &["Owner", "Instigator", "AttachParent", "Controller"];

pub fn canonical_group(group: &str) -> &str {
    GROUP_ALIASES
        .iter()
        .find(|(alias, _)| *alias == group)
        .map_or(group, |(_, target)| target)
}

pub fn lookup(group: &str, name: &str) -> Option<FieldType> {
    let i = ENTRIES
        .binary_search_by_key(&(group, name), |e| (e.group_path, e.field_name))
        .ok()?;
    Some(ENTRIES[i].field_type)
}

fn lookup_prefixed(group: &str, name: &str) -> Option<FieldType> {
    let i = ENTRIES
        .binary_search_by(|e| {
            e.group_path.cmp(group).then_with(|| {
                let bytes = e.field_name.as_bytes();
                bytes[0]
                    .cmp(&b'b')
                    .then_with(|| bytes[1..].cmp(name.as_bytes()))
            })
        })
        .ok()?;
    Some(ENTRIES[i].field_type)
}

pub fn lookup_handle(group: &str, handle: u32) -> Option<&'static str> {
    let i = HANDLES
        .binary_search_by_key(&(group, handle), |e| (e.group_path, e.handle))
        .ok()?;
    Some(HANDLES[i].field_name)
}

pub fn lookup_scoped(group: &str, name: &str, crc: u32) -> Option<FieldType> {
    let i = SCOPED
        .binary_search_by_key(&(name, group, crc), |e| {
            (e.field_name, e.group_path, e.compatible_checksum)
        })
        .ok()?;
    Some(SCOPED[i].field_type)
}

pub fn lookup_checksum(crc: u32) -> Option<FieldType> {
    let i = CHECKSUMS.binary_search_by_key(&crc, |e| e.0).ok()?;
    Some(CHECKSUMS[i].1)
}

/// Which piece of evidence provided a descriptor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Origin {
    Name,
    BooleanPrefix,
    Handle(&'static str),
    Scoped,
    EngineReference,
    Checksum,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Resolution {
    pub entry: Option<(FieldType, Origin)>,
    pub aliased: bool,
    /// A conflicting live name prevented a handle fallback. A weaker rule
    /// can still supply a descriptor. Count a refusal only on a final miss.
    pub handle_conflict: bool,
}

impl Resolution {
    pub fn field_type(self) -> Option<FieldType> {
        self.entry.map(|(ty, _)| ty)
    }

    pub fn is_typed(self) -> bool {
        self.field_type().is_some_and(FieldType::is_typed)
    }
}

fn direct(
    group: &str,
    name: Option<&str>,
    handle: Option<u32>,
    conflict: &mut bool,
) -> Option<(FieldType, Origin)> {
    if let Some(name) = name {
        if let Some(ty) = lookup(group, name) {
            return Some((ty, Origin::Name));
        }
        if let Some(ty) = lookup_prefixed(group, name) {
            return Some((ty, Origin::BooleanPrefix));
        }
    }
    let descriptor = lookup_handle(group, handle?)?;
    if let Some(name) = name {
        let unresolved = !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit());
        if name != descriptor && !unresolved {
            *conflict = true;
            return None;
        }
    }
    Some((lookup(group, descriptor)?, Origin::Handle(descriptor)))
}

/// Probe the exact group before any alias. Only a named field may use a
/// scoped descriptor, an inherited object reference or a checksum fallback.
pub fn resolve(
    group: &str,
    name: Option<&str>,
    handle: Option<u32>,
    crc: Option<u32>,
) -> Resolution {
    let mut result = Resolution::default();
    result.entry = direct(group, name, handle, &mut result.handle_conflict);
    if result.entry.is_none() {
        let alias = canonical_group(group);
        if alias != group {
            result.entry = direct(alias, name, handle, &mut result.handle_conflict);
            result.aliased = result.entry.is_some();
        }
    }
    if result.entry.is_none() {
        if let Some(name) = name {
            result.entry = if let Some(ty) = crc.and_then(|c| lookup_scoped(group, name, c)) {
                Some((ty, Origin::Scoped))
            } else if ENGINE_OBJECT_REFS.contains(&name) {
                Some((FieldType::ObjectNetGuid, Origin::EngineReference))
            } else {
                crc.and_then(lookup_checksum)
                    .map(|ty| (ty, Origin::Checksum))
            };
        }
    }
    result
}
