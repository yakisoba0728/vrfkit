#![forbid(unsafe_code)]

//! Checkpoint table decoding. The four-word prologue precedes the GUID
//! table, the complete group map and finally the independent frame. The
//! first prologue word is measured from byte eight.

mod rows;

pub use rows::{CheckpointDeclaration, read_checkpoint_declarations};

use crate::policy::{Result as SchemaResult, admit};
use crate::wire::{MAX_FIELDS_PER_GROUP, SHORT_TEXT, archive_name, packed_pair, text};
use crate::{NetFieldExport, NetGuid, Registry, SchemaError};
use std::convert::Infallible;
use std::sync::Arc;
use vrf_base::{Cursor, Fault, MAX_ARCHIVE_FSTRING_BYTES};

const GUID_LIMIT: u32 = 1_000_000;
const GROUP_LIMIT: u32 = 100_000;
const EXPANSION_LIMIT: usize = 256 << 20;

/// Counts in declaration order. Entries overwritten later still count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CheckpointTables {
    pub guid_count: u32,
    pub group_count: u32,
    /// Populated slots only.
    pub exported_fields: u32,
    /// Byte offset of the first frame within the decompressed archive.
    pub frame_offset: usize,
    pub indexed_paths: u32,
    pub literal_paths: u32,
    pub resolved_path_indices: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CheckpointPathMode {
    /// Preserve an index as decimal text for historical comparisons.
    LegacyDecimal,
    /// Zero-based references to preceding literals in this snapshot.
    #[default]
    LiteralPathTable,
}

/// Borrow wire declarations before committing each one to the registry.
/// A rejected callback leaves the current declaration uncommitted. Earlier
/// observations remain provisional until the complete read succeeds.
///
/// Use [read_checkpoint_declarations] to receive typed, owned rows.
pub trait CheckpointTableSink {
    type Error;

    #[allow(clippy::too_many_arguments)]
    fn on_guid_entry(
        &mut self,
        _ordinal: u32,
        _guid: u32,
        _outer: u32,
        _path_is_string: bool,
        _literal_path: Option<&str>,
        _name_index: Option<u32>,
        _flags: u8,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    fn on_export_group(
        &mut self,
        _ordinal: u32,
        _path_name_index: u32,
        _group_path: &str,
        _declared_slots: u32,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn on_export_field(
        &mut self,
        _group_ordinal: u32,
        _path_name_index: u32,
        _slot: u32,
        _handle: u32,
        _checksum: u32,
        _rendered_name: &str,
        _exported_flag: u8,
        _fname_kind: u8,
        _base: Option<&str>,
        _index: Option<u32>,
        _number: Option<i32>,
    ) -> Result<(), Self::Error> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CheckpointReadError<E> {
    #[error(transparent)]
    Schema(#[from] SchemaError),
    #[error("checkpoint table observer failed")]
    Sink(E),
}

impl<E> From<Fault> for CheckpointReadError<E> {
    fn from(value: Fault) -> Self {
        Self::Schema(value.into())
    }
}

struct Ignore;

impl CheckpointTableSink for Ignore {
    type Error = Infallible;
}

/// Read tables without constructing declaration rows. Supply a fresh registry
/// for this checkpoint only. No bytes of a successfully located frame are read.
pub fn read_checkpoint_tables(
    data: &[u8],
    registry: &mut Registry,
) -> SchemaResult<CheckpointTables> {
    read_checkpoint_tables_with_sink(data, registry, &mut Ignore).map_err(|error| match error {
        CheckpointReadError::Schema(failure) => failure,
        CheckpointReadError::Sink(never) => match never {},
    })
}

/// Observe the raw wire forms while storing resolved GUID paths.
pub fn read_checkpoint_tables_with_sink<S: CheckpointTableSink + ?Sized>(
    data: &[u8],
    registry: &mut Registry,
    sink: &mut S,
) -> Result<CheckpointTables, CheckpointReadError<S::Error>> {
    read_checkpoint_tables_with_sink_mode(data, registry, sink, CheckpointPathMode::default())
}

/// Select how wire indices are interpreted. The observer receives the same
/// unexpanded declaration in either mode.
pub fn read_checkpoint_tables_with_sink_mode<S: CheckpointTableSink + ?Sized>(
    data: &[u8],
    registry: &mut Registry,
    sink: &mut S,
    mode: CheckpointPathMode,
) -> Result<CheckpointTables, CheckpointReadError<S::Error>> {
    parse(data, registry, sink, mode, EXPANSION_LIMIT)
}

fn count(field: &'static str, count: u32, max: u32) -> SchemaResult<u32> {
    if count > max {
        return Err(SchemaError::CheckpointCountOverflow { field, count, max });
    }
    Ok(count)
}

fn parse<S: CheckpointTableSink + ?Sized>(
    data: &[u8],
    registry: &mut Registry,
    sink: &mut S,
    mode: CheckpointPathMode,
    expansion_limit: usize,
) -> Result<CheckpointTables, CheckpointReadError<S::Error>> {
    let mut reader = Cursor::new(data);
    let expected = (reader.read_u32()? as usize).saturating_add(8);
    for offset in [4, 8, 12] {
        let value = reader.read_u32()?;
        if value != 0 {
            return Err(SchemaError::CheckpointReservedWordSet { offset, value }.into());
        }
    }

    let guid_count = count("guid entries", reader.read_u32()?, GUID_LIMIT)?;
    let indexed_paths = guid_table(
        &mut reader,
        registry,
        sink,
        guid_count,
        mode,
        expansion_limit,
    )?;
    let group_count = count("export groups", reader.read_u32()?, GROUP_LIMIT)?;
    // A group has at least the four-byte string count and two packed values.
    registry.reserve_groups(
        (group_count as usize)
            .min(768)
            .min((reader.remaining() / 48) as usize),
    );
    let mut scratch = [0; SHORT_TEXT];
    let mut exported_fields = 0u32;
    for ordinal in 0..group_count {
        let fields = group(&mut reader, registry, sink, ordinal, &mut scratch)?;
        exported_fields =
            exported_fields
                .checked_add(fields)
                .ok_or(SchemaError::ResourceLimit {
                    resource: "checkpoint exported fields",
                    requested: (exported_fields as usize).saturating_add(fields as usize),
                    limit: u32::MAX as usize,
                })?;
    }

    let map_end = (reader.bit_pos() / 8) as usize;
    if map_end != expected {
        return Err(SchemaError::CheckpointFrameOffsetMismatch { map_end, expected }.into());
    }
    Ok(CheckpointTables {
        guid_count,
        group_count,
        exported_fields,
        frame_offset: map_end,
        indexed_paths,
        literal_paths: guid_count - indexed_paths,
        resolved_path_indices: if mode == CheckpointPathMode::LiteralPathTable {
            indexed_paths
        } else {
            0
        },
    })
}

// While IDs are unique the registry owns every preceding literal. Retain
// their wire order as integers. Before the first overwrite, pin the paths
// so a later index still names the original text, even after another edit.
enum Literals {
    LegacyDecimal,
    Registered(Vec<u32>),
    Pinned(Vec<Arc<str>>),
}

impl Literals {
    fn resolve(&self, registry: &Registry, entry: u32, index: u32) -> SchemaResult<Arc<str>> {
        let position = index as usize;
        let count = match self {
            Self::LegacyDecimal => return Ok(index.to_string().into()),
            Self::Registered(ids) => {
                if let Some(&id) = ids.get(position) {
                    return Ok(registry
                        .get_path_arc_by_guid(id)
                        .expect("registered literal"));
                }
                ids.len()
            }
            Self::Pinned(paths) => {
                if let Some(path) = paths.get(position) {
                    return Ok(Arc::clone(path));
                }
                paths.len()
            }
        };
        Err(SchemaError::CheckpointPathIndexOutOfBounds {
            entry,
            index,
            literals: count as u32,
        })
    }

    fn before_write(&mut self, registry: &Registry, id: u32, literal: Option<&Arc<str>>) {
        if let Self::Registered(ids) = self {
            if registry.get_path_by_guid(id).is_none() {
                if literal.is_some() {
                    ids.push(id);
                }
                return;
            }
            let paths = ids.iter().map(|&key| {
                registry
                    .get_path_arc_by_guid(key)
                    .expect("registered literal")
            });
            *self = Self::Pinned(paths.collect());
        }
        if let (Self::Pinned(paths), Some(path)) = (self, literal) {
            paths.push(Arc::clone(path));
        }
    }
}

fn guid_table<S: CheckpointTableSink + ?Sized>(
    reader: &mut Cursor<'_>,
    registry: &mut Registry,
    sink: &mut S,
    entries: u32,
    mode: CheckpointPathMode,
    limit: usize,
) -> Result<u32, CheckpointReadError<S::Error>> {
    // A GUID entry needs at least five bytes. Never reserve the wire count
    // blindly. Drop the literal table before allocating any field groups.
    let hint = (entries as usize)
        .min(8192)
        .min((reader.remaining() / 40) as usize);
    registry.reserve_guids(hint);
    let mut scratch = [0; SHORT_TEXT];
    let mut literals = match mode {
        CheckpointPathMode::LegacyDecimal => Literals::LegacyDecimal,
        CheckpointPathMode::LiteralPathTable => Literals::Registered(Vec::with_capacity(hint)),
    };
    let mut bytes = 0usize;
    let mut indexed = 0;
    for entry in 0..entries {
        let (id, outer) = packed_pair(reader)?;
        let (path, index): (Arc<str>, _) = match reader.read_u8()? {
            1 => (
                text(reader, MAX_ARCHIVE_FSTRING_BYTES, &mut scratch)?.into(),
                None,
            ),
            0 => {
                let index = reader.packed()?;
                let path = literals.resolve(registry, entry, index)?;
                indexed += 1;
                (path, Some(index))
            }
            byte => return Err(SchemaError::CheckpointBadPathKind { entry, byte }.into()),
        };
        let flags = reader.read_u8()?;
        // Even a short reference can expand to a long detached path. Charge
        // every occurrence, including overwrites, before notifying the sink.
        bytes = admit(
            "checkpoint resolved GUID path bytes",
            bytes.checked_add(path.len()),
            limit,
        )?;
        let literal = index.is_none();
        sink.on_guid_entry(
            entry,
            id,
            outer,
            literal,
            literal.then_some(&path),
            index,
            flags,
        )
        .map_err(CheckpointReadError::Sink)?;
        literals.before_write(registry, id, literal.then_some(&path));
        registry.register_guid(id, path, Some(NetGuid(outer)))?;
    }
    Ok(indexed)
}

fn group<S: CheckpointTableSink + ?Sized>(
    reader: &mut Cursor<'_>,
    registry: &mut Registry,
    sink: &mut S,
    ordinal: u32,
    scratch: &mut [u8],
) -> Result<u32, CheckpointReadError<S::Error>> {
    let path = text(reader, MAX_ARCHIVE_FSTRING_BYTES, scratch)?;
    let (number, slots) = packed_pair(reader)?;
    let slots = count("fields in a group", slots, MAX_FIELDS_PER_GROUP)?;
    let position = registry.declare_checkpoint(path, number, slots, |path| {
        sink.on_export_group(ordinal, number, path, slots)
    })?;
    let mut populated = 0;
    for slot in 0..slots {
        let exported = reader.read_u8()?;
        if exported == 0 {
            continue;
        }
        let handle = reader.packed()?;
        if handle != slot {
            return Err(SchemaError::CheckpointHandleNotSlot {
                group: registry.groups()[position].path.clone(),
                slot,
                handle,
            }
            .into());
        }
        let compatible_checksum = reader.read_u32()?;
        let name = archive_name(reader, scratch)?;
        let (kind, base, index, number_part) = name.parts();
        sink.on_export_field(
            ordinal,
            number,
            slot,
            handle,
            compatible_checksum,
            &name.rendered,
            exported,
            kind,
            base,
            index,
            number_part,
        )
        .map_err(CheckpointReadError::Sink)?;
        registry.set_at(
            Some(position),
            NetFieldExport {
                handle,
                compatible_checksum,
                name: name.rendered.into_owned(),
            },
        )?;
        populated += 1;
    }
    Ok(populated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vrf_testkit::schema::{Guid, Snapshot};

    #[test]
    fn path_expansion_charges_resolved_utf8_bytes_in_each_mode() {
        let data = Snapshot {
            guids: vec![
                Guid::new(1, 0, "\u{e9}"),
                Guid::indexed(2, 0, 0),
                Guid::indexed(3, 0, 0),
            ],
            groups: Vec::new(),
        }
        .encode(&[]);
        for (mode, required) in [
            (CheckpointPathMode::LiteralPathTable, 6),
            (CheckpointPathMode::LegacyDecimal, 4),
        ] {
            let mut registry = Registry::new();
            parse(&data, &mut registry, &mut Ignore, mode, required).unwrap();
            assert_eq!(registry.retained_string_bytes(), required);
            registry.clear();
            assert_eq!(
                parse(&data, &mut registry, &mut Ignore, mode, required - 1),
                Err(CheckpointReadError::Schema(SchemaError::ResourceLimit {
                    resource: "checkpoint resolved GUID path bytes",
                    requested: required,
                    limit: required - 1,
                }))
            );
            assert_eq!(registry.iter_net_guids().len(), 2);
            assert!(registry.guid_entry(3).is_none());
        }
    }
}
