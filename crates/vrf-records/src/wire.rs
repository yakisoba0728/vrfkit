#![forbid(unsafe_code)]

//! Incremental frame exports. A complete field command is observed after
//! registration of its group and before replacement of the old field.

use std::borrow::Cow;
use std::fmt::Write;

use crate::policy::Result;
use crate::{ExportFlags, NetFieldExport, NetFieldExportGroup, NetGuid, Registry, SchemaError};
use vrf_base::{Cursor, Fault, MAX_ARCHIVE_FSTRING_BYTES};

#[cfg(test)]
mod tests;

pub(crate) const MAX_FIELDS_PER_GROUP: u32 = 65_536;
pub(crate) const SHORT_TEXT: usize = 256;
const MAX_OBJECT_DEPTH: u32 = 16;

/// Read two adjacent packed integers using the base cursor's combined load.
/// The field-header reader subtracts one from a nonzero first word and
/// stops at zero. Undo that convention for plain word pairs.
#[inline]
pub(crate) fn packed_pair(reader: &mut Cursor<'_>) -> std::result::Result<(u32, u32), Fault> {
    match reader.read_packed_field_header()? {
        Some((adjusted, second)) => Ok((adjusted + 1, second)),
        None => Ok((0, reader.packed()?)),
    }
}

/// Counts include empty commands and payloads with no new registrations.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ExportCounts {
    pub field_exports: u32,
    pub guid_exports: u32,
}

/// A complete live command. The incoming field is visible to the observer
/// even if its handle will be dropped. An index reference carries no count.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct FieldExportCommand<'a> {
    pub command_index: u32,
    pub declared_slots: Option<u32>,
    pub group: &'a NetFieldExportGroup,
    pub field: Option<&'a NetFieldExport>,
}

impl Registry {
    /// Apply both ExportData sections at the current frame position. The
    /// cursor stops before level data. A failure preserves the valid prefix.
    pub fn apply(&mut self, reader: &mut Cursor<'_>) -> Result<ExportCounts> {
        self.apply_with(reader, |_| {})
    }

    /// Observe live field commands in physical order.
    pub fn apply_with(
        &mut self,
        reader: &mut Cursor<'_>,
        observe: impl FnMut(FieldExportCommand<'_>),
    ) -> Result<ExportCounts> {
        let field_exports = read_net_field_exports_with(reader, self, observe)?;
        let guid_exports = read_export_guids(reader, self)?;
        Ok(ExportCounts {
            field_exports,
            guid_exports,
        })
    }

    /// Read and register one object, including inline outers. A malformed
    /// enclosing object takes precedence over a pending registration error.
    pub fn load_object(
        &mut self,
        reader: &mut Cursor<'_>,
        is_exporting: bool,
        max_path_bytes: i64,
        depth: u32,
    ) -> Result<NetGuid> {
        let mut status = Ok(());
        let guid = object(
            reader,
            is_exporting,
            max_path_bytes,
            depth,
            &mut |id, path, outer| {
                if status.is_ok() {
                    status = self.set_net_guid_path(id, path, Some(outer));
                }
            },
        )?;
        status.map(|()| guid)
    }
}

/// Read only the net-field section.
pub fn read_net_field_exports(reader: &mut Cursor<'_>, registry: &mut Registry) -> Result<u32> {
    read_net_field_exports_with(reader, registry, |_| {})
}

/// Read only the field commands, calling the observer before each slot write.
pub fn read_net_field_exports_with(
    reader: &mut Cursor<'_>,
    registry: &mut Registry,
    mut observe: impl FnMut(FieldExportCommand<'_>),
) -> Result<u32> {
    let count = reader.packed()?;
    if count == 0 {
        return Ok(0);
    }
    let mut scratch = [0; SHORT_TEXT];
    for command_index in 0..count {
        let (number, exported) = packed_pair(reader)?;
        let (position, declared_slots) = match exported {
            0 => {
                let position = registry
                    .group_position(number)
                    .ok_or(SchemaError::UnknownPathIndex { index: number })?;
                (position, None)
            }
            1 => {
                let path = text(reader, MAX_ARCHIVE_FSTRING_BYTES, &mut scratch)?;
                let slots = reader.packed()?;
                if slots > MAX_FIELDS_PER_GROUP {
                    return Err(SchemaError::FieldCountOverflow {
                        count: slots,
                        max: MAX_FIELDS_PER_GROUP,
                    });
                }
                (registry.declare(path, number, slots)?, Some(slots))
            }
            value => {
                return Err(SchemaError::BadExportedFlag {
                    path_name_index: number,
                    value,
                });
            }
        };
        let group = &registry.groups()[position];
        let field = if reader.read_u8()? == 0 {
            None
        } else {
            Some(live_field(reader, group, &mut scratch)?)
        };
        observe(FieldExportCommand {
            command_index,
            declared_slots,
            group,
            field: field.as_deref(),
        });
        if let Some(Cow::Owned(field)) = field {
            registry.set_at(Some(position), field)?;
        }
    }
    Ok(count)
}

// Repeated live declarations commonly spell exactly the field already in
// the slot. Borrow the existing descriptor for observation in that case.
fn live_field<'a>(
    reader: &mut Cursor<'_>,
    group: &'a NetFieldExportGroup,
    scratch: &mut [u8],
) -> Result<Cow<'a, NetFieldExport>> {
    let handle = reader.packed()?;
    let compatible_checksum = reader.read_u32()?;
    let name = archive_name(reader, scratch)?.rendered;
    if let Some(old) = group.get_field(handle) {
        if old.handle == handle
            && old.compatible_checksum == compatible_checksum
            && old.name == name
        {
            return Ok(Cow::Borrowed(old));
        }
    }
    Ok(Cow::Owned(NetFieldExport {
        handle,
        compatible_checksum,
        name: name.into_owned(),
    }))
}

/// Read the GUID section. Every length-prefixed object gets its own cursor
/// window and must consume the complete payload.
pub fn read_export_guids(reader: &mut Cursor<'_>, registry: &mut Registry) -> Result<u32> {
    let count = reader.packed()?;
    for _ in 0..count {
        let size = reader.read_i32()?;
        if size < 0 {
            return Err(SchemaError::NegativePayloadSize { size });
        }
        let mut body = reader.take(size as u64 * 8)?.cursor();
        registry.load_object(&mut body, true, MAX_ARCHIVE_FSTRING_BYTES, 0)?;
        let remaining = (body.remaining() / 8) as usize;
        if remaining != 0 {
            return Err(SchemaError::TrailingPayloadData { remaining });
        }
    }
    Ok(count)
}

/// Parse a package-map object, reporting owned paths from the outermost
/// object inwards. For direct registry writes see [Registry::load_object].
pub fn load_object(
    reader: &mut Cursor<'_>,
    is_exporting: bool,
    max_path_bytes: i64,
    depth: u32,
    register: &mut impl FnMut(u32, String, NetGuid),
) -> Result<NetGuid> {
    object(
        reader,
        is_exporting,
        max_path_bytes,
        depth,
        &mut |id, path, outer| {
            register(id, path.into_owned(), outer);
        },
    )
}

fn object(
    reader: &mut Cursor<'_>,
    exporting: bool,
    limit: i64,
    depth: u32,
    register: &mut impl FnMut(u32, Cow<'_, str>, NetGuid),
) -> Result<NetGuid> {
    // Headers arrive child first. Unwind the bounded stack to read names
    // and checksums in the opposite order, without recursive stack frames.
    let mut pending = smallvec::SmallVec::<[(NetGuid, ExportFlags); 16]>::new();
    let mut level = depth;
    let mut outer = loop {
        if level >= MAX_OBJECT_DEPTH {
            return Err(SchemaError::RecursionLimitExceeded {
                limit: MAX_OBJECT_DEPTH,
            });
        }
        let guid = NetGuid(reader.packed()?);
        if !guid.is_valid() || (!exporting && !guid.is_default()) {
            break guid;
        }
        let flags = ExportFlags(reader.read_u8()?);
        if !flags.contains(ExportFlags::HAS_PATH) {
            break guid;
        }
        pending.push((guid, flags));
        level += 1;
    };
    let mut scratch = [0; SHORT_TEXT];
    while let Some((id, flags)) = pending.pop() {
        let path = text(reader, limit, &mut scratch)?;
        if flags.contains(ExportFlags::HAS_NETWORK_CHECKSUM) {
            reader.read_u32()?;
        }
        register(id.0, path, outer);
        outer = id;
    }
    Ok(outer)
}

/// Borrow aligned UTF-8 directly. Short UTF-16LE names consisting of ASCII
/// units can borrow the caller's scratch until registration. The base reader
/// handles all other wide strings, bit offsets and length faults.
pub(crate) fn text<'a, 'wire: 'a>(
    reader: &mut Cursor<'wire>,
    limit: i64,
    scratch: &'a mut [u8],
) -> Result<Cow<'a, str>> {
    let aligned = reader
        .remaining_span()
        .as_bytes()
        .and_then(|bytes| bytes.split_first_chunk::<4>());
    if let Some((size, bytes)) = aligned {
        let n = i32::from_le_bytes(*size);
        let len = if n < 0 {
            -2 * i64::from(n)
        } else {
            i64::from(n)
        };
        if len <= limit && len as u64 <= bytes.len() as u64 {
            let raw = &bytes[..len as usize];
            if n < 0 {
                let content = raw.strip_suffix(&[0, 0]).unwrap_or(raw);
                if let Some(value) = narrow_ascii(content, scratch) {
                    reader.skip_bits((4 + len as u64) * 8)?;
                    return Ok(Cow::Borrowed(value));
                }
            } else {
                let position = reader.bit_pos();
                reader.skip_bits((4 + len as u64) * 8)?;
                let content = raw.strip_suffix(&[0]).unwrap_or(raw);
                let value =
                    std::str::from_utf8(content).map_err(|_| Fault::InvalidString { position })?;
                return Ok(Cow::Borrowed(value));
            }
        }
    }
    Ok(Cow::Owned(reader.read_fstring(limit)?))
}

fn narrow_ascii<'a>(wide: &[u8], scratch: &'a mut [u8]) -> Option<&'a str> {
    let out = scratch.get_mut(..wide.len() / 2)?;
    // Reduce all bits in one pass so that the loop can also narrow in
    // parallel. A single high bit sends the original input to the decoder.
    let mut used = 0;
    for (byte, unit) in out.iter_mut().zip(wide.chunks_exact(2)) {
        let word = u16::from_le_bytes([unit[0], unit[1]]);
        *byte = word as u8;
        used |= word;
    }
    if used > 0x7f {
        return None;
    }
    std::str::from_utf8(out).ok()
}

pub(crate) struct ArchiveName<'a> {
    pub(crate) rendered: Cow<'a, str>,
    form: NameForm,
}

enum NameForm {
    Indexed(u8, u32),
    Literal(usize, i32),
}

impl ArchiveName<'_> {
    pub(crate) fn parts(&self) -> (u8, Option<&str>, Option<u32>, Option<i32>) {
        match self.form {
            NameForm::Indexed(kind, index) => (kind, None, Some(index), None),
            NameForm::Literal(end, number) => (0, Some(&self.rendered[..end]), None, Some(number)),
        }
    }
}

pub(crate) fn archive_name<'a, 'wire: 'a>(
    reader: &mut Cursor<'wire>,
    scratch: &'a mut [u8],
) -> Result<ArchiveName<'a>> {
    let kind = reader.read_u8()?;
    if kind != 0 {
        let index = reader.packed()?;
        return Ok(ArchiveName {
            rendered: Cow::Owned(index.to_string()),
            form: NameForm::Indexed(kind, index),
        });
    }
    let mut rendered = text(reader, MAX_ARCHIVE_FSTRING_BYTES, scratch)?;
    let end = rendered.len();
    let number = reader.read_i32()?;
    if number != 0 {
        // A positive number is display suffix + 1. Preserve negative numbers
        // verbatim, including i32::MIN.
        let suffix = number - i32::from(number > 0);
        write!(rendered.to_mut(), "_{suffix}").expect("writing to a String");
    }
    Ok(ArchiveName {
        rendered,
        form: NameForm::Literal(end, number),
    })
}
