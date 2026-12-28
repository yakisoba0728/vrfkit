//! Byte-aligned readers for a DemoFrame's ExportData section.
//!
//! ## [`read_net_field_exports`]
//!
//! ```text
//! numLayoutCmdExports: IntPacked
//! for each export:
//!   pathNameIndex:  IntPacked
//!   isExported:    IntPacked (1 = new group, 0 = reference existing, else an error)
//!   if isExported:
//!     pathName:    FString (i32 length + UTF-8/UTF-16 bytes)
//!     numExports:  IntPacked (declared field-slot count)
//!   isFieldExported: u8 (a byte, not a bit)
//!   if isFieldExported:
//!     handle:             IntPacked
//!     compatibleChecksum: u32
//!     name:               FName (u8 kind, then IntPacked index or FString + i32 number)
//! ```
//!
//! ## [`read_export_guids`]
//!
//! ```text
//! numGuids: IntPacked
//! for each guid:
//!   payloadSize: i32
//!   payload[payloadSize]:
//!     netGuid:     IntPacked (0 ends the object)
//!     exportFlags: u8
//!     if HasPath:
//!       outerGuid:        (this object layout, recursively)
//!       pathName:         FString
//!       if HasNetworkChecksum: u32
//! ```

use vrf_bitio::{BitReader, MAX_ARCHIVE_FSTRING_BYTES};

use crate::cache::NetGuidCache;
use crate::error::{Result, SchemaError};
use crate::export::{NetFieldExport, NetFieldExportGroup, render_fname};
use crate::guid::{ExportFlags, NetworkGuid};

const MAX_NET_GUID_RECURSION: u32 = 16;

/// Slot cap shared with the checkpoint form: no corpus group reaches it, and it
/// keeps a corrupt count from sizing an allocation.
pub(crate) const MAX_FIELDS_PER_GROUP: u32 = 65_536;

pub(crate) struct FName {
    pub(crate) rendered: String,
    #[cfg(any(feature = "checkpoint", test))]
    form: Form,
}

#[cfg(any(feature = "checkpoint", test))]
enum Form {
    Indexed { kind: u8, index: u32 },
    Named { base_len: usize, number: i32 },
}

#[cfg(any(feature = "checkpoint", test))]
impl FName {
    /// Checkpoint columns in wire order: kind, base, index and number.
    pub(crate) fn parts(&self) -> (u8, Option<&str>, Option<u32>, Option<i32>) {
        match self.form {
            Form::Indexed { kind, index } => (kind, None, Some(index), None),
            // render_fname only appends a suffix to the original UTF-8 base.
            Form::Named { base_len, number } => {
                (0, Some(&self.rendered[..base_len]), None, Some(number))
            }
        }
    }
}

pub(crate) fn read_fname(reader: &mut BitReader<'_>) -> Result<FName> {
    let kind = reader.read_u8()?;
    if kind != 0 {
        let index = reader.read_int_packed()?;
        return Ok(FName {
            rendered: index.to_string(),
            #[cfg(any(feature = "checkpoint", test))]
            form: Form::Indexed { kind, index },
        });
    }
    let base = reader.read_fstring(MAX_ARCHIVE_FSTRING_BYTES)?;
    let number = reader.read_i32()?;
    Ok(FName {
        #[cfg(any(feature = "checkpoint", test))]
        form: Form::Named {
            base_len: base.len(),
            number,
        },
        rendered: render_fname(base, number),
    })
}

/// Read one frame's net-field export commands (new groups, and fields added to
/// known ones) into `cache`. Returns the number of commands read.
#[must_use = "the export count is a tally; bind it or discard it explicitly"]
pub fn read_net_field_exports(reader: &mut BitReader<'_>, cache: &mut NetGuidCache) -> Result<u32> {
    read_net_field_exports_with(reader, cache, |_| {})
}

/// One complete command in a frame's ExportData. The group reflects a
/// declaration made by this command, but still has its previous field at
/// the incoming handle. The field is visible even when out of range.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct FieldExportCommand<'a> {
    /// Zero-based, including commands without a field.
    pub command_index: u32,
    /// Slot count carried by this command. Absent on an index reference.
    /// A smaller re-declaration does not shrink the cache's group.
    pub declared_slots: Option<u32>,
    /// The currently registered group, including its path-name index.
    pub group: &'a NetFieldExportGroup,
    /// New descriptor when the wire sets isFieldExported.
    pub field: Option<&'a NetFieldExport>,
}

/// Like [`read_net_field_exports`], observing each complete command before
/// storing its field. An error leaves earlier observations in wire order.
/// A failed section is incomplete even when callbacks have run.
#[must_use = "the export count is a tally; bind it or discard it explicitly"]
pub fn read_net_field_exports_with(
    reader: &mut BitReader<'_>,
    cache: &mut NetGuidCache,
    mut observe: impl FnMut(FieldExportCommand<'_>),
) -> Result<u32> {
    let num_exports = reader.read_int_packed()?;

    for command_index in 0..num_exports {
        let path_name_index = reader.read_int_packed()?;
        let is_exported = match reader.read_int_packed()? {
            0 => false,
            1 => true,
            value => {
                return Err(SchemaError::BadExportedFlag {
                    path_name_index,
                    value,
                });
            }
        };

        let (group, declared_slots) = if is_exported {
            let path_name = reader.read_fstring(MAX_ARCHIVE_FSTRING_BYTES)?;
            let num_fields = reader.read_int_packed()?;

            if num_fields > MAX_FIELDS_PER_GROUP {
                return Err(SchemaError::FieldCountOverflow {
                    count: num_fields,
                    max: MAX_FIELDS_PER_GROUP,
                });
            }

            (
                cache.declare_export_group(path_name, path_name_index, num_fields)?,
                Some(num_fields),
            )
        } else {
            let Some(group) = cache.group_position_by_index(path_name_index) else {
                return Err(SchemaError::UnknownPathIndex {
                    index: path_name_index,
                });
            };
            (group, None)
        };

        let field = if reader.read_u8()? == 0 {
            None
        } else {
            // Struct fields evaluate in the order written, which is the wire order.
            Some(NetFieldExport {
                handle: reader.read_int_packed()?,
                compatible_checksum: reader.read_u32()?,
                name: read_fname(reader)?.rendered,
            })
        };
        observe(FieldExportCommand {
            command_index,
            declared_slots,
            group: &cache.groups()[group],
            field: field.as_ref(),
        });
        if let Some(field) = field {
            // An out-of-range handle is dropped and counted (`dropped_field_exports`).
            cache.set_field_on_group_at(Some(group), field)?;
        }
    }

    Ok(num_exports)
}

/// Read one frame's exported NetGUID payloads (GUID -> path and outer) into
/// `cache`, each checked for complete consumption. Returns the number read.
#[must_use = "the GUID payload count is a tally; bind it or discard it explicitly"]
pub fn read_export_guids(reader: &mut BitReader<'_>, cache: &mut NetGuidCache) -> Result<u32> {
    let num_guids = reader.read_int_packed()?;

    for _ in 0..num_guids {
        let size = reader.read_i32()?;
        if size < 0 {
            return Err(SchemaError::NegativePayloadSize { size });
        }
        let mut payload = reader.sub_reader(size as u64 * 8)?;
        let mut registration = Ok(());
        load_object(
            &mut payload,
            true,
            MAX_ARCHIVE_FSTRING_BYTES,
            0,
            &mut |guid, path, outer| {
                if registration.is_ok() {
                    registration = cache.set_net_guid_path(guid, path, Some(outer));
                }
            },
        )?;
        registration?;

        if payload.bits_remaining() >= 8 {
            return Err(SchemaError::TrailingPayloadData {
                remaining: (payload.bits_remaining() / 8) as usize,
            });
        }
    }

    Ok(num_guids)
}

/// Read one NetGUID object reference (the object layout above), recursing
/// into its outer, and pass each path to `register(guid, path, outer)`,
/// outers first. The flags byte is read when `is_exporting` or for the
/// default object (GUID 1); `max_path_bytes` caps the path FString.
pub fn load_object(
    reader: &mut BitReader<'_>,
    is_exporting: bool,
    max_path_bytes: i64,
    depth: u32,
    register: &mut impl FnMut(u32, String, NetworkGuid),
) -> Result<NetworkGuid> {
    if depth >= MAX_NET_GUID_RECURSION {
        return Err(SchemaError::RecursionLimitExceeded {
            limit: MAX_NET_GUID_RECURSION,
        });
    }

    let net_guid = NetworkGuid(reader.read_int_packed()?);
    if !net_guid.is_valid() {
        return Ok(net_guid);
    }

    let flags = if is_exporting || net_guid.is_default() {
        ExportFlags(reader.read_u8()?)
    } else {
        ExportFlags::NONE
    };
    if !flags.contains(ExportFlags::HAS_PATH) {
        return Ok(net_guid);
    }
    let outer_guid = load_object(reader, is_exporting, max_path_bytes, depth + 1, register)?;
    let path_name = reader.read_fstring(max_path_bytes)?;
    if flags.contains(ExportFlags::HAS_NETWORK_CHECKSUM) {
        let _checksum = reader.read_u32()?;
    }

    register(net_guid.0, path_name, outer_guid);
    Ok(net_guid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vrf_testkit::{BitWrite, BitWriter, pack};

    type Read = fn(&mut BitReader<'_>, &mut NetGuidCache) -> Result<u32>;

    /// `read` over `w`'s bytes into a fresh cache.
    fn run(w: &BitWriter, read: Read) -> (Result<u32>, NetGuidCache) {
        let mut cache = NetGuidCache::new();
        let result = read(&mut BitReader::new(&pack(w)), &mut cache);
        (result, cache)
    }

    /// isFieldExported, the handle, a fixed checksum and a string FName.
    fn field(w: &mut BitWriter, handle: u32, name: &str, number: i32) {
        w.u8(1).int_packed(handle).u32(0xAABB_CCDD);
        w.u8(0).fstring(name).i32(number);
    }

    /// A net-field export command declaring a group, with an optional field.
    fn new_group(w: &mut BitWriter, index: u32, path: &str, slots: u32, f: Option<(u32, &str)>) {
        w.int_packed(index)
            .int_packed(1)
            .fstring(path)
            .int_packed(slots);
        match f {
            Some((handle, name)) => field(w, handle, name, 0),
            None => {
                w.u8(0);
            }
        }
    }

    /// A reference to an existing group that adds one field.
    fn existing_field(w: &mut BitWriter, index: u32, handle: u32, name: &str, number: i32) {
        field(w.int_packed(index).int_packed(0), handle, name, number);
    }

    /// One length-prefixed export-GUID payload: `guid` with HasPath, outer 0
    /// (invalid, which ends the recursion), `path`, then `trailing`.
    fn guid_payload(w: &mut BitWriter, guid: u32, path: &str, trailing: &[u8]) {
        let mut payload = BitWriter::new();
        payload
            .int_packed(guid)
            .u8(ExportFlags::HAS_PATH.0)
            .int_packed(0);
        payload.fstring(path).bytes(trailing);
        w.i32(payload.len() as i32 / 8).extend_bits(&payload);
    }

    #[test]
    fn registers_exported_group() {
        let mut w = BitWriter::new();
        new_group(w.int_packed(1), 11, "/Game/Test.Test_C", 3, None);
        let (n, cache) = run(&w, read_net_field_exports);
        assert_eq!(n, Ok(1));

        let group = cache.get_group_by_index(11).unwrap();
        assert_eq!(group.path, "/Game/Test.Test_C");
        assert_eq!(group.path_name_index, 11);
        assert_eq!(group.len(), 3);
        assert!(cache.get_group_by_path("/Game/Test.Test_C").is_some());
    }

    #[test]
    fn live_group_rejects_field_count_above_checkpoint_protocol_limit() {
        let mut w = BitWriter::new();
        new_group(w.int_packed(1), 11, "/Game/Test.Test_C", 65_537, None);
        let (n, cache) = run(&w, read_net_field_exports);
        assert_eq!(
            n,
            Err(SchemaError::FieldCountOverflow {
                count: 65_537,
                max: 65_536
            })
        );
        assert_eq!(cache.group_count(), 0);
    }

    #[test]
    fn stores_export_by_handle() {
        let mut w = BitWriter::new();
        new_group(
            w.int_packed(1),
            11,
            "/Game/T.T_C",
            3,
            Some((2, "FieldName")),
        );
        let (n, cache) = run(&w, read_net_field_exports);
        assert_eq!(n, Ok(1));

        let field = cache.get_group_by_index(11).unwrap().get_field(2).unwrap();
        assert_eq!(field.handle, 2);
        assert_eq!(field.compatible_checksum, 0xAABBCCDD);
        assert_eq!(field.name, "FieldName");
    }

    #[test]
    fn observes_absent_replaced_and_out_of_range_fields_in_command_order() {
        let mut w = BitWriter::new();
        new_group(w.int_packed(5), 17, "/Game/P.P_C", 4, None);
        existing_field(&mut w, 17, 3, "First", 0);
        existing_field(&mut w, 17, 3, "Second", 4);
        new_group(&mut w, 17, "/Game/P.P_C", 2, Some((2, "Smaller")));
        existing_field(&mut w, 17, 4, "Outside", 0);
        let bytes = pack(&w);
        let mut cache = NetGuidCache::new();
        let mut reader = BitReader::new(&bytes);
        let mut seen = Vec::new();
        let n = read_net_field_exports_with(&mut reader, &mut cache, |cmd| {
            assert_eq!(cmd.group.path, "/Game/P.P_C");
            assert_eq!(cmd.group.path_name_index, 17);
            assert_eq!(cmd.group.len(), 4);
            let before = cmd.field.and_then(|f| cmd.group.get_field(f.handle));
            seen.push((
                cmd.command_index,
                cmd.declared_slots,
                cmd.field
                    .map(|f| (f.handle, f.name.clone(), f.compatible_checksum)),
                before.map(|f| f.name.clone()),
            ));
        })
        .unwrap();
        assert_eq!(n, 5);
        assert!(reader.at_end());
        let ck = 0xAABB_CCDD;
        assert_eq!(
            seen,
            [
                (0, Some(4), None, None),
                (1, None, Some((3, "First".into(), ck)), None),
                (
                    2,
                    None,
                    Some((3, "Second_3".into(), ck)),
                    Some("First".into())
                ),
                (3, Some(2), Some((2, "Smaller".into(), ck)), None),
                (4, None, Some((4, "Outside".into(), ck)), None),
            ]
        );
        let (_, original) = run(&w, read_net_field_exports);
        assert_eq!(cache.dropped_field_exports(), 1);
        assert_eq!(cache.renamed_field_exports(), 1);
        assert_eq!(cache.groups()[0].fields, original.groups()[0].fields);
        assert_eq!(cache.groups()[0].get_field(3).unwrap().name, "Second_3");
    }

    #[test]
    fn truncated_command_never_supplies_an_observation() {
        let mut w = BitWriter::new();
        new_group(w.int_packed(2), 17, "/Game/P.P_C", 4, Some((1, "First")));
        existing_field(&mut w, 17, 2, "Second", 1);
        let mut raw = pack(&w);
        raw.pop();
        let mut cache = NetGuidCache::new();
        let mut seen = Vec::new();
        assert!(
            read_net_field_exports_with(&mut BitReader::new(&raw), &mut cache, |c| {
                seen.push(c.command_index);
            })
            .is_err()
        );
        assert_eq!(seen, [0]);
        assert!(cache.groups()[0].get_field(2).is_none());
    }

    #[test]
    fn re_exported_group_expands_without_losing_existing_fields() {
        let mut w = BitWriter::new();
        new_group(
            w.int_packed(2),
            11,
            "/Game/T.T_C",
            2,
            Some((1, "ExistingField")),
        );
        new_group(&mut w, 11, "/Game/T.T_C", 4, Some((3, "ExpandedField")));
        let (n, cache) = run(&w, read_net_field_exports);
        assert_eq!(n, Ok(2));

        let group = cache.get_group_by_index(11).unwrap();
        assert_eq!(group.len(), 4);
        assert_eq!(group.get_field(1).unwrap().name, "ExistingField");
        assert_eq!(group.get_field(3).unwrap().name, "ExpandedField");
    }

    /// Read as a reference, isExported 2 would overwrite a real field with
    /// whatever bytes follow, and the read would succeed.
    #[test]
    fn an_is_exported_value_other_than_0_or_1_is_an_error() {
        let mut w = BitWriter::new();
        new_group(w.int_packed(2), 11, "/Game/T.T_C", 1, Some((0, "Real")));
        field(w.int_packed(11).int_packed(2), 0, "Overwritten", 0);
        let (n, cache) = run(&w, read_net_field_exports);
        assert_eq!(
            n,
            Err(SchemaError::BadExportedFlag {
                path_name_index: 11,
                value: 2
            })
        );
        let group = cache.get_group_by_index(11).unwrap();
        assert_eq!(group.get_field(0).unwrap().name, "Real");
    }

    /// The error fires before isFieldExported is read.
    #[test]
    fn unknown_path_index_returns_error() {
        let mut w = BitWriter::new();
        w.int_packed(1).int_packed(42).int_packed(0); // one reference, to index 42
        let (n, _) = run(&w, read_net_field_exports);
        assert_eq!(n, Err(SchemaError::UnknownPathIndex { index: 42 }));
    }

    /// A handle past the declared slots is dropped and counted.
    /// `dropped_field_exports` is 0 in all 1,018 corpus manifests, so only this
    /// test shows it moves.
    #[test]
    fn out_of_range_handle_is_dropped_and_counted() {
        let mut w = BitWriter::new();
        new_group(
            w.int_packed(1),
            11,
            "/Game/T.T_C",
            1,
            Some((2, "OutOfRange")),
        );
        let (n, cache) = run(&w, read_net_field_exports);
        assert_eq!(n, Ok(1), "a drop is counted, not an error");

        assert_eq!(cache.dropped_field_exports(), 1);
        let group = cache.get_group_by_index(11).unwrap();
        assert_eq!(group.len(), 1, "a dropped field must not grow the group");
        assert_eq!(group.populated_fields().count(), 0);
    }

    #[test]
    fn in_range_handle_is_placed_and_not_counted() {
        let mut w = BitWriter::new();
        new_group(w.int_packed(1), 11, "/Game/T.T_C", 1, Some((0, "InRange")));
        let (n, cache) = run(&w, read_net_field_exports);
        assert_eq!(n, Ok(1));

        assert_eq!(cache.dropped_field_exports(), 0);
        let group = cache.get_group_by_index(11).unwrap();
        assert_eq!(group.len(), 1);
        assert_eq!(group.get_field(0).unwrap().name, "InRange");
        assert_eq!(group.populated_fields().count(), 1);
    }

    #[test]
    fn fname_base_is_the_original_utf8_prefix_even_with_a_numeric_suffix() {
        for (number, suffix) in [(0, ""), (1, "_0"), (-1, "_-1"), (i32::MIN, "_-2147483648")] {
            let mut w = BitWriter::new();
            w.u8(0).fstring("V_1_\u{03bb}").i32(number);
            let bytes = pack(&w);
            let name = read_fname(&mut BitReader::new(&bytes)).unwrap();
            assert_eq!(name.rendered, format!("V_1_\u{03bb}{suffix}"));
            assert_eq!(name.parts(), (0, Some("V_1_\u{03bb}"), None, Some(number)));
        }
    }

    #[test]
    fn fname_index_keeps_the_exact_nonzero_kind_and_has_no_string_or_number() {
        for (kind, index) in [(1, 0), (2, 127), (255, u32::MAX)] {
            let mut w = BitWriter::new();
            w.u8(kind).int_packed(index);
            let bytes = pack(&w);
            let name = read_fname(&mut BitReader::new(&bytes)).unwrap();
            assert_eq!(name.rendered, index.to_string());
            assert_eq!(name.parts(), (kind, None, Some(index), None));
        }
    }

    #[test]
    fn fname_numbers_disambiguate_two_fields_with_one_base_name() {
        let mut w = BitWriter::new();
        new_group(w.int_packed(3), 11, "/Game/T.T_C", 3, Some((0, "Value")));
        existing_field(&mut w, 11, 1, "Value", 1);
        existing_field(&mut w, 11, 2, "Value", 2);
        let (n, cache) = run(&w, read_net_field_exports);
        assert_eq!(n, Ok(3));

        let group = cache.get_group_by_index(11).unwrap();
        assert_eq!(group.get_field(0).unwrap().name, "Value");
        assert_eq!(group.get_field(1).unwrap().name, "Value_0");
        assert_eq!(group.get_field(2).unwrap().name, "Value_1");
    }

    #[test]
    fn live_sections_propagate_the_shared_string_limit() {
        let mut w = BitWriter::new();
        guid_payload(w.int_packed(1), 17, "abc", &[]);
        let mut cache = NetGuidCache::with_limits(
            crate::SchemaLimits::default().with_max_retained_string_bytes(2),
        );
        assert!(matches!(
            read_export_guids(&mut BitReader::new(&pack(&w)), &mut cache),
            Err(SchemaError::ResourceLimit {
                requested: 3,
                limit: 2,
                ..
            })
        ));
        assert!(cache.get_path_by_guid(17).is_none());

        let mut cache = NetGuidCache::with_limits(
            crate::SchemaLimits::default().with_max_retained_string_bytes(14),
        );
        let mut w = BitWriter::new();
        new_group(w.int_packed(1), 1, "G", 1, Some((0, "TooLong")));
        assert!(matches!(
            read_net_field_exports(&mut BitReader::new(&pack(&w)), &mut cache),
            Err(SchemaError::ResourceLimit {
                resource: "retained schema string bytes",
                ..
            })
        ));
        assert!(cache.get_group_by_index(1).unwrap().get_field(0).is_none());
    }

    #[test]
    fn export_guid_registers_path() {
        let mut w = BitWriter::new();
        guid_payload(w.int_packed(1), 17, "/Game/Test.Test_C", &[]);
        let (n, cache) = run(&w, read_export_guids);
        assert_eq!(n, Ok(1));
        assert_eq!(cache.get_path_by_guid(17), Some("/Game/Test.Test_C"));
    }

    #[test]
    fn export_guid_negative_size_returns_error() {
        let mut w = BitWriter::new();
        w.int_packed(1).i32(-1);
        let (n, _) = run(&w, read_export_guids);
        assert_eq!(n, Err(SchemaError::NegativePayloadSize { size: -1 }));
    }

    #[test]
    fn export_guid_trailing_data_returns_error() {
        let mut w = BitWriter::new();
        guid_payload(w.int_packed(1), 17, "/Game/Test.Test_C", &[0xFF]);
        let (n, _) = run(&w, read_export_guids);
        assert_eq!(n, Err(SchemaError::TrailingPayloadData { remaining: 1 }));
    }

    /// A count with nothing after it: truncation surfaces as a bit-reader error.
    #[test]
    fn truncated_input_returns_bitio_error() {
        let mut w = BitWriter::new();
        w.int_packed(5);
        for read in [read_net_field_exports, read_export_guids] {
            assert!(matches!(run(&w, read).0, Err(SchemaError::Bitio(_))));
        }
    }

    #[test]
    fn zero_counts_are_valid() {
        let mut w = BitWriter::new();
        w.int_packed(0);
        for read in [read_net_field_exports, read_export_guids] {
            assert_eq!(run(&w, read).0, Ok(0));
        }
    }

    /// Two groups, each with a declared field and one added by reference.
    #[test]
    fn roundtrip_multiple_groups_multiple_fields() {
        let mut w = BitWriter::new();
        new_group(w.int_packed(4), 1, "/Game/A.A_C", 3, Some((0, "Alpha")));
        existing_field(&mut w, 1, 2, "Gamma", 0);
        new_group(&mut w, 2, "/Game/B.B_C", 2, Some((1, "Beta")));
        existing_field(&mut w, 2, 0, "Delta", 0);
        let (n, cache) = run(&w, read_net_field_exports);
        assert_eq!(n, Ok(4));

        let a = cache.get_group_by_index(1).unwrap();
        assert_eq!(a.get_field(0).unwrap().name, "Alpha");
        assert_eq!(a.get_field(2).unwrap().name, "Gamma");
        assert!(a.get_field(1).is_none());

        let b = cache.get_group_by_index(2).unwrap();
        assert_eq!(b.get_field(1).unwrap().name, "Beta");
        assert_eq!(b.get_field(0).unwrap().name, "Delta");
    }
}
