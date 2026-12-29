#![forbid(unsafe_code)]

//! Adapt validated, borrowed declarations to owned snapshot table rows.

use super::{
    CheckpointReadError, CheckpointTableSink, CheckpointTables, read_checkpoint_tables_with_sink,
};
use crate::{
    CheckpointExportFieldRecord, CheckpointExportGroupRecord, CheckpointGuidEntryRecord,
    CheckpointIdentity, Registry, SchemaLimits,
};

/// One declaration in physical table order. The identity always refers to
/// the original checkpoint, including for an indexed read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckpointDeclaration {
    GuidEntry(CheckpointGuidEntryRecord),
    ExportGroup(CheckpointExportGroupRecord),
    ExportField(CheckpointExportFieldRecord),
}

/// Read an independent checkpoint with a fresh registry. On success the
/// caller continues the frame walk at `tables.frame_offset`. The callback
/// can move each row into storage or lend it to a visitor for this call.
pub fn read_checkpoint_declarations<E>(
    data: &[u8],
    limits: SchemaLimits,
    identity: &CheckpointIdentity,
    emit: impl FnMut(CheckpointDeclaration) -> Result<(), E>,
) -> Result<(Registry, CheckpointTables), CheckpointReadError<E>> {
    let mut registry = Registry::with_limits(limits);
    let mut rows = Rows { identity, emit };
    let tables = read_checkpoint_tables_with_sink(data, &mut registry, &mut rows)?;
    Ok((registry, tables))
}

struct Rows<'a, F> {
    identity: &'a CheckpointIdentity,
    emit: F,
}

impl<E, F: FnMut(CheckpointDeclaration) -> Result<(), E>> CheckpointTableSink for Rows<'_, F> {
    type Error = E;

    fn on_guid_entry(
        &mut self,
        ordinal: u32,
        net_guid: u32,
        outer_net_guid: u32,
        path_is_string: bool,
        literal_path: Option<&str>,
        name_index: Option<u32>,
        flags: u8,
    ) -> Result<(), E> {
        (self.emit)(CheckpointDeclaration::GuidEntry(
            CheckpointGuidEntryRecord {
                checkpoint: self.identity.clone(),
                ordinal,
                net_guid,
                outer_net_guid,
                path_is_string,
                literal_path: literal_path.map(str::to_owned),
                name_index,
                flags,
            },
        ))
    }

    fn on_export_group(
        &mut self,
        ordinal: u32,
        path_name_index: u32,
        group_path: &str,
        declared_slots: u32,
    ) -> Result<(), E> {
        (self.emit)(CheckpointDeclaration::ExportGroup(
            CheckpointExportGroupRecord {
                checkpoint: self.identity.clone(),
                ordinal,
                path_name_index,
                group_path: group_path.to_owned(),
                declared_slots,
            },
        ))
    }

    fn on_export_field(
        &mut self,
        group_ordinal: u32,
        path_name_index: u32,
        slot: u32,
        handle: u32,
        compatible_checksum: u32,
        rendered_name: &str,
        exported_flag: u8,
        fname_kind: u8,
        base: Option<&str>,
        fname_index: Option<u32>,
        fname_number: Option<i32>,
    ) -> Result<(), E> {
        (self.emit)(CheckpointDeclaration::ExportField(
            CheckpointExportFieldRecord {
                checkpoint: self.identity.clone(),
                group_ordinal,
                path_name_index,
                slot,
                handle,
                compatible_checksum,
                rendered_name: rendered_name.to_owned(),
                exported_flag,
                fname_kind,
                fname_base: base.map(str::to_owned),
                fname_index,
                fname_number,
            },
        ))
    }
}
