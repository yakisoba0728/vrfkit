//! Name, handle and checksum overlays. All lookup paths are exact and
//! allocation-free, including a possible leading boolean 'b'.

use crate::{
    FIELD_TYPES, FieldType,
    pool::{SliceRef, StrRef, expanded, packed},
};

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

packed!(PackedEntry => OverlayEntry {
    group_path: StrRef => StrRef::get,
    field_name: StrRef => StrRef::get,
    field_type: FieldType,
});
packed!(PackedHandle => OverlayHandleEntry {
    group_path: StrRef => StrRef::get,
    handle: u32,
    field_name: StrRef => StrRef::get,
});
packed!(PackedScoped => ScopedType {
    group_path: StrRef => StrRef::get,
    field_name: StrRef => StrRef::get,
    compatible_checksum: u32,
    field_type: FieldType,
});

struct PackedGroup {
    path: StrRef,
    names: SliceRef,
    handles: SliceRef,
}

include!(concat!(env!("OUT_DIR"), "/overlay.rs"));

pub static ENTRIES: &[OverlayEntry] = &expanded!(ENTRIES_DATA);
pub static HANDLES: &[OverlayHandleEntry] = &expanded!(HANDLES_DATA);
pub static SCOPED: &[ScopedType] = &expanded!(SCOPED_DATA);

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
    PackedGroup::get(group)?.lookup(name)
}

pub fn lookup_handle(group: &str, handle: u32) -> Option<&'static str> {
    PackedGroup::get(group)?.handle(handle)
}

impl PackedGroup {
    fn get(group: &str) -> Option<&'static Self> {
        let i = GROUPS.binary_search_by(|g| g.path.cmp(group)).ok()?;
        Some(&GROUPS[i])
    }

    fn lookup(&self, name: &str) -> Option<FieldType> {
        let entries = self.names.get(&ENTRIES_DATA);
        let i = entries.binary_search_by(|e| e.field_name.cmp(name)).ok()?;
        Some(entries[i].field_type)
    }

    fn lookup_prefixed(&self, name: &str) -> Option<FieldType> {
        let entries = self.names.get(&ENTRIES_DATA);
        let i = entries
            .binary_search_by(|e| {
                let bytes = e.field_name.bytes();
                bytes[0]
                    .cmp(&b'b')
                    .then_with(|| bytes[1..].cmp(name.as_bytes()))
            })
            .ok()?;
        Some(entries[i].field_type)
    }

    fn handle(&self, handle: u32) -> Option<&'static str> {
        let entries = self.handles.get(&HANDLES_DATA);
        let i = entries.binary_search_by_key(&handle, |e| e.handle).ok()?;
        Some(entries[i].field_name.get())
    }
}

pub fn lookup_scoped(group: &str, name: &str, crc: u32) -> Option<FieldType> {
    let i = SCOPED_DATA
        .binary_search_by(|e| {
            e.field_name
                .cmp(name)
                .then_with(|| e.group_path.cmp(group))
                .then_with(|| e.compatible_checksum.cmp(&crc))
        })
        .ok()?;
    Some(SCOPED_DATA[i].field_type)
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

impl PackedGroup {
    fn direct(
        &self,
        name: Option<&str>,
        handle: Option<u32>,
        conflict: &mut bool,
    ) -> Option<(FieldType, Origin)> {
        if let Some(name) = name {
            if let Some(ty) = self.lookup(name) {
                return Some((ty, Origin::Name));
            }
            if let Some(ty) = self.lookup_prefixed(name) {
                return Some((ty, Origin::BooleanPrefix));
            }
        }
        let descriptor = self.handle(handle?)?;
        if let Some(name) = name {
            let unresolved = !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit());
            if name != descriptor && !unresolved {
                *conflict = true;
                return None;
            }
        }
        Some((self.lookup(descriptor)?, Origin::Handle(descriptor)))
    }
}

/// Prepared overlay ranges for repeated lookups on the same group.
/// The ranges refer to the catalog and borrow no replay data.
#[derive(Clone, Copy)]
pub struct Group {
    exact: Option<&'static PackedGroup>,
    alias: Option<&'static PackedGroup>,
}

impl Group {
    pub fn new(group: &str) -> Self {
        let canonical = canonical_group(group);
        Self {
            exact: PackedGroup::get(group),
            alias: if canonical == group {
                None
            } else {
                PackedGroup::get(canonical)
            },
        }
    }

    /// Only the exact group can supply a missing live field name.
    pub fn lookup_handle(self, handle: u32) -> Option<&'static str> {
        self.exact?.handle(handle)
    }

    pub fn resolve(self, name: Option<&str>, handle: Option<u32>, crc: Option<u32>) -> Resolution {
        let mut result = Resolution::default();
        if let Some(group) = self.exact {
            result.entry = group.direct(name, handle, &mut result.handle_conflict);
        }
        if result.entry.is_none() {
            if let Some(group) = self.alias {
                result.entry = group.direct(name, handle, &mut result.handle_conflict);
                result.aliased = result.entry.is_some();
            }
        }
        if result.entry.is_none() {
            if let Some(name) = name {
                let scoped = crc.and_then(|c| lookup_scoped(self.exact?.path.get(), name, c));
                result.entry = if let Some(ty) = scoped {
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
}

/// Probe the exact group before any alias. Only a named field may use a
/// scoped descriptor, an inherited object reference or a checksum fallback.
pub fn resolve(
    group: &str,
    name: Option<&str>,
    handle: Option<u32>,
    crc: Option<u32>,
) -> Resolution {
    Group::new(group).resolve(name, handle, crc)
}
