#![forbid(unsafe_code)]

//! Wire identities and sparse group storage.

use crate::{NetGuidRecord, enum_checksum, property_checksum};
use std::sync::Arc;

/// Zero is invalid, one is the default object. Even nonzero values are dynamic.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct NetGuid(pub u32);

impl NetGuid {
    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.0 != 0
    }

    #[must_use]
    pub const fn is_default(self) -> bool {
        self.0 == 1
    }

    #[must_use]
    pub const fn is_dynamic(self) -> bool {
        self.0 != 0 && self.0 & 1 == 0
    }
}

/// Object-export flags. Snapshot GUID tables carry a separate raw flags byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct ExportFlags(pub u8);

impl ExportFlags {
    pub const NONE: Self = Self(0);
    pub const HAS_PATH: Self = Self(1);
    pub const NO_LOAD: Self = Self(2);
    pub const HAS_NETWORK_CHECKSUM: Self = Self(4);

    #[must_use]
    pub const fn contains(self, flag: Self) -> bool {
        self.0 & flag.0 == flag.0
    }
}

/// A live registration. Detaching a row shares the same path allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetGuidEntry<'a> {
    pub net_guid: u32,
    pub path: &'a Arc<str>,
    pub outer_net_guid: Option<u32>,
}

impl From<NetGuidEntry<'_>> for NetGuidRecord {
    fn from(entry: NetGuidEntry<'_>) -> Self {
        Self {
            net_guid: entry.net_guid,
            path: Arc::clone(entry.path),
            outer_net_guid: entry.outer_net_guid,
        }
    }
}

/// Handle is zero-based within a single group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetFieldExport {
    pub handle: u32,
    pub compatible_checksum: u32,
    pub name: String,
}

/// Declared capacity is the bound used by the wire decoder. Unpopulated
/// handles retain their position, including any trailing holes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetFieldExportGroup {
    pub path: String,
    pub path_name_index: u32,
    pub fields: Vec<Option<NetFieldExport>>,
}

impl NetFieldExportGroup {
    /// Build an owned declaration from a trusted slot count. Wire readers use
    /// [crate::Registry::declare_export_group] to check limits before allocation.
    #[must_use]
    pub fn new(path: String, path_name_index: u32, capacity: u32) -> Self {
        Self {
            path,
            path_name_index,
            fields: vec![None; capacity as usize],
        }
    }

    #[must_use]
    pub fn len(&self) -> u32 {
        self.fields.len() as u32
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    #[must_use]
    pub fn get_field(&self, handle: u32) -> Option<&NetFieldExport> {
        self.fields.get(handle as usize).and_then(Option::as_ref)
    }

    /// Leave the declared bound unchanged on an out-of-range handle.
    pub fn set_field(&mut self, field: NetFieldExport) -> bool {
        let Some(target) = self.fields.get_mut(field.handle as usize) else {
            return false;
        };
        *target = Some(field);
        true
    }

    pub fn populated_fields(&self) -> impl Iterator<Item = &NetFieldExport> {
        self.fields.iter().flatten()
    }

    /// Verify the adjacent element of a repeated-name array. The parent
    /// checksum includes its full enclosing structure. The optional enum
    /// width records a declaration detail and consumes no payload bits.
    #[must_use]
    pub fn repeated_array_element(
        &self,
        parent: u32,
        cpp_type: &str,
        enum_width: Option<u8>,
    ) -> Option<&NetFieldExport> {
        let next = parent.checked_add(1)?;
        let array = self.get_field(parent)?;
        let element = self.get_field(next)?;
        let seed = array.compatible_checksum;
        if array.handle != parent
            || element.handle != next
            || array.name != element.name
            || seed == 0
            || element.compatible_checksum == 0
        {
            return None;
        }
        let checksum = match enum_width {
            None => property_checksum(&array.name, cpp_type, seed),
            Some(bits) => enum_checksum(&array.name, cpp_type, seed, bits),
        };
        (checksum == Some(element.compatible_checksum)).then_some(element)
    }
}
