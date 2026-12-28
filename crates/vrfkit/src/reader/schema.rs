//! Read-only packet-local declarations.

use crate::FieldRecord;
use vrf_schema::{NetFieldExport, NetFieldExportGroup, NetGuidCache};

/// An exact registered property or argument, borrowed from the packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct FieldDeclaration<'a> {
    pub group_path: &'a str,
    pub handle: u32,
    pub name: &'a str,
    pub compatible_checksum: u32,
}

impl<'a> FieldDeclaration<'a> {
    fn new(group: &'a NetFieldExportGroup, field: &'a NetFieldExport) -> Self {
        Self {
            group_path: &group.path,
            handle: field.handle,
            name: &field.name,
            compatible_checksum: field.compatible_checksum,
        }
    }
}

/// Read-only view of this stream's schema at the end of a packet. A
/// checkpoint starts with its own tables. Lookups do not include updates
/// from later packets, and cannot distinguish updates within one packet.
/// The final partial flush sees the state at the end of that stream.
#[derive(Clone, Copy)]
pub struct PacketSchema<'a>(pub(crate) &'a NetGuidCache);

impl std::fmt::Debug for PacketSchema<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PacketSchema")
            .field("groups", &self.0.group_count())
            .finish_non_exhaustive()
    }
}

impl<'a> PacketSchema<'a> {
    /// Rendered field name and compatible checksum at a zero-based handle.
    /// Requires the full case-sensitive group path. No leaf or alias fallback.
    #[must_use]
    pub fn field(self, path: &str, handle: u32) -> Option<(&'a str, u32)> {
        let field = self.group(path)?.get_field(handle)?;
        Some((&field.name, field.compatible_checksum))
    }

    /// Declared slot count for an exact group path, including holes. A
    /// ClassNetCache encodes its function index against this bound even
    /// when only a few functions have been declared.
    #[must_use]
    pub fn slot_count(self, path: &str) -> Option<u32> {
        self.group(path).map(NetFieldExportGroup::len)
    }

    /// Look up a field using the cache's case-sensitive replay keys,
    /// including `Default__` and character `_Core` path variants.
    #[must_use]
    pub fn field_by_key(self, path: &str, handle: u32) -> Option<(&'a str, u32)> {
        let field = self.0.get_group_by_path(path)?.get_field(handle)?;
        Some((&field.name, field.compatible_checksum))
    }

    pub(crate) fn group(self, path: &str) -> Option<&'a NetFieldExportGroup> {
        self.0.get_group_by_path(path).filter(|g| g.path == path)
    }

    /// Recover the live declaration for one retained field or RPC argument.
    /// A parameter row carries its function handle. The result gives the
    /// declaring parameter group's path and the argument's own handle.
    /// Ambiguous names, changed checksums and synthesized children return
    /// `None`. This does not validate other arguments or the complete call.
    #[must_use]
    pub fn declaration(self, row: &FieldRecord) -> Option<FieldDeclaration<'a>> {
        self.named_declaration(row, Some(row.compatible_checksum?))
    }

    pub(crate) fn named_declaration(
        self,
        row: &FieldRecord,
        checksum: Option<u32>,
    ) -> Option<FieldDeclaration<'a>> {
        let group = self.group(&row.group_path)?;
        let field = group.get_field(row.handle)?;
        let name = row.field_name.as_deref()?;
        let matches = |f: &NetFieldExport, n: &str| {
            f.name == n && checksum.is_none_or(|crc| f.compatible_checksum == crc)
        };
        if matches(field, name) {
            return Some(FieldDeclaration::new(group, field));
        }
        if !group.path.ends_with(vrf_schema::CLASS_NET_CACHE_SUFFIX) {
            return None;
        }
        let parameter = name.strip_prefix(&field.name)?.strip_prefix('.')?;
        let params = crate::sink::rpc_parameter_group(
            self.0,
            &group.path,
            &field.name,
            &mut String::new(),
            |_, g| g,
        )?;
        let mut hits = params.populated_fields().filter(|p| matches(p, parameter));
        let found = hits.next()?;
        hits.next()
            .is_none()
            .then(|| FieldDeclaration::new(params, found))
    }

    /// Registered path and optional containing GUID. An unknown GUID has no
    /// entry. A registered top-level path has an entry but no outer.
    #[must_use]
    pub fn guid(self, net_guid: u32) -> Option<(&'a str, Option<u32>)> {
        Some((
            self.0.get_path_by_guid(net_guid)?,
            self.0.get_outer_guid(net_guid).map(|g| g.0),
        ))
    }

    /// Gameplay tag name declared for this network index.
    #[must_use]
    pub fn gameplay_tag(self, index: u32) -> Option<&'a str> {
        self.0.get_gameplay_tag_name(index)
    }

    #[cfg(test)]
    pub(crate) fn empty() -> PacketSchema<'static> {
        static EMPTY: std::sync::LazyLock<NetGuidCache> =
            std::sync::LazyLock::new(NetGuidCache::new);
        PacketSchema(&EMPTY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declare(cache: &mut NetGuidCache, index: u32, path: &str, slots: &[(u32, &str, u32)]) {
        let mut group = NetFieldExportGroup::new(path.into(), index, 8);
        for &(handle, name, compatible_checksum) in slots {
            assert!(group.set_field(NetFieldExport {
                handle,
                name: name.into(),
                compatible_checksum
            }));
        }
        cache.add_export_group(group).unwrap();
    }

    fn record(group: &str, name: &str, crc: u32) -> FieldRecord {
        FieldRecord {
            group_path: group.into(),
            handle: 3,
            field_name: Some(name.into()),
            compatible_checksum: Some(crc),
            time_ms: 0,
            packet_id: 1,
            actor_net_guid: 2,
            channel_index: 3,
            object_net_guid: None,
            bit_count: 0,
            raw_bits: None,
            value: vrf_export::FieldValue::None,
        }
    }

    #[test]
    fn exact_paths_and_replay_keys_are_separate() {
        let mut cache = NetGuidCache::new();
        for (path, alias) in [
            ("Component", "Default__Component"),
            ("/Game/Characters/Pawn", "/Game/Characters/_Core/Pawn"),
        ] {
            declare(&mut cache, 1, path, &[(3, "Count", 99)]);
            let schema = PacketSchema(&cache);
            assert_eq!(schema.slot_count(path), Some(8));
            assert_eq!(schema.slot_count(alias), None);
            assert_eq!(schema.field(path, 7), None);
            assert_eq!(schema.field(path, 3), Some(("Count", 99)));
            assert_eq!(schema.field(alias, 3), None);
            assert_eq!(schema.field_by_key(alias, 3), Some(("Count", 99)));
            assert_eq!(schema.declaration(&record(alias, "Count", 99)), None);
            let field = schema.declaration(&record(path, "Count", 99)).unwrap();
            assert_eq!(
                (
                    field.group_path,
                    field.handle,
                    field.name,
                    field.compatible_checksum
                ),
                (path, 3, "Count", 99)
            );
            assert!(schema.declaration(&record(path, "Count", 100)).is_none());
        }
    }

    #[test]
    fn inherited_rpc_argument_has_its_own_handle_and_requires_unique_live_identity() {
        const GROUP: &str = "Actor_ClassNetCache";
        let mut cache = NetGuidCache::new();
        declare(&mut cache, 1, GROUP, &[(3, "Fire", 77)]);
        declare(&mut cache, 2, "Parent:Fire", &[(1, "Mode", 91)]);
        let row = record(GROUP, "Fire.Mode", 91);
        let found = PacketSchema(&cache).declaration(&row).unwrap();
        assert_eq!(
            (found.group_path, found.name, found.handle),
            ("Parent:Fire", "Mode", 1)
        );
        declare(&mut cache, 3, "Other:Fire", &[(1, "Mode", 91)]);
        assert_eq!(PacketSchema(&cache).declaration(&row), None);
        declare(&mut cache, 4, "Actor:Fire", &[(4, "Mode", 91)]);
        assert_eq!(PacketSchema(&cache).declaration(&row).unwrap().handle, 4);
        for (name, crc) in [
            ("Fired.Mode", 91),
            ("Fire.Mode", 90),
            ("Mode", 91),
            ("Fire.Mode[0]", 91),
        ] {
            assert_eq!(
                PacketSchema(&cache).declaration(&record(GROUP, name, crc)),
                None
            );
        }
        declare(&mut cache, 4, "Actor:Fire", &[(6, "Mode", 91)]);
        assert_eq!(PacketSchema(&cache).declaration(&row), None);
    }
}
