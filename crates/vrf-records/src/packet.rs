#![forbid(unsafe_code)]

//! The read-only view lent to a packet consumer.

use crate::{CLASS_NET_CACHE_SUFFIX, FieldRecord, NetFieldExport, NetFieldExportGroup, Registry};
use std::fmt;
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct FieldDeclaration<'a> {
    pub group_path: &'a str,
    pub handle: u32,
    pub name: &'a str,
    pub compatible_checksum: u32,
}

impl<'a> FieldDeclaration<'a> {
    fn of(group: &'a NetFieldExportGroup, field: &'a NetFieldExport) -> Self {
        Self {
            group_path: &group.path,
            handle: field.handle,
            name: &field.name,
            compatible_checksum: field.compatible_checksum,
        }
    }
}

/// Borrow the current stream after the packet's last update. Rows earlier in
/// that packet may have seen different names. The borrow prevents advancing
/// the registry while this view is still in use. The final partial flush uses
/// the same view convention, including within an independent checkpoint.
#[derive(Clone, Copy)]
pub struct PacketSchema<'a>(&'a Registry);

impl fmt::Debug for PacketSchema<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PacketSchema")
            .field("groups", &self.0.group_count())
            .finish_non_exhaustive()
    }
}

impl<'a> PacketSchema<'a> {
    #[must_use]
    pub const fn new(registry: &'a Registry) -> Self {
        Self(registry)
    }

    /// A stable empty view for batches without any declarations.
    #[must_use]
    pub fn empty() -> PacketSchema<'static> {
        static EMPTY: LazyLock<Registry> = LazyLock::new(Registry::new);
        PacketSchema(&EMPTY)
    }

    /// Only an exact, case-sensitive group path is accepted.
    #[must_use]
    pub fn group(self, path: &str) -> Option<&'a NetFieldExportGroup> {
        self.0.get_group_by_path(path).filter(|g| g.path == path)
    }

    /// The declared bound includes unpopulated handles.
    #[must_use]
    pub fn slot_count(self, path: &str) -> Option<u32> {
        Some(self.group(path)?.len())
    }

    /// A hole and a handle past the bound both return None.
    #[must_use]
    pub fn field(self, path: &str, handle: u32) -> Option<(&'a str, u32)> {
        let declaration = self.group(path)?.get_field(handle)?;
        Some((&declaration.name, declaration.compatible_checksum))
    }

    /// Accepts the registry's replay aliases as well as literal paths.
    #[must_use]
    pub fn field_by_key(self, path: &str, handle: u32) -> Option<(&'a str, u32)> {
        let declaration = self.0.get_group_by_path(path)?.get_field(handle)?;
        Some((&declaration.name, declaration.compatible_checksum))
    }

    /// Validate a retained property or RPC argument against the live
    /// declaration, requiring the original checksum and an unambiguous name.
    #[must_use]
    pub fn declaration(self, row: &FieldRecord) -> Option<FieldDeclaration<'a>> {
        self.named_declaration(row, Some(row.compatible_checksum?))
    }

    /// For decoders that validate the checksum separately. A parameter row
    /// keeps the function handle, but resolves to the parameter's own slot.
    #[must_use]
    pub fn named_declaration(
        self,
        row: &FieldRecord,
        checksum: Option<u32>,
    ) -> Option<FieldDeclaration<'a>> {
        let group = self.group(&row.group_path)?;
        let field = group.get_field(row.handle)?;
        let name = row.field_name.as_deref()?;
        let matches = |field: &NetFieldExport, expected: &str| {
            field.name == expected && checksum.is_none_or(|n| n == field.compatible_checksum)
        };
        if matches(field, name) {
            return Some(FieldDeclaration::of(group, field));
        }
        group.path.strip_suffix(CLASS_NET_CACHE_SUFFIX)?;
        let argument = name.strip_prefix(&field.name)?.strip_prefix('.')?;
        let params = self
            .0
            .rpc_parameter_group(&group.path, &field.name, |_, group| group)?;
        let mut candidates = params.populated_fields().filter(|f| matches(f, argument));
        let parameter = candidates.next()?;
        candidates
            .next()
            .is_none()
            .then(|| FieldDeclaration::of(params, parameter))
    }

    #[must_use]
    pub fn guid(self, net_guid: u32) -> Option<(&'a str, Option<u32>)> {
        let entry = self.0.guid_entry(net_guid)?;
        Some((entry.path.as_ref(), entry.outer_net_guid))
    }

    #[must_use]
    pub fn gameplay_tag(self, index: u32) -> Option<&'a str> {
        self.0.get_gameplay_tag_name(index)
    }
}
