//! Decoded fields, RPC parameters and preserved whole-block payloads.

/// Default number of rows per row group.
pub const DEFAULT_ROW_GROUP_SIZE: usize = 131_072;

table! {
    ///
    /// # Usage
    ///
    /// ```no_run
    /// use vrf_export::{FieldRecord, FieldValue, FieldWriter};
    /// # use vrf_export::ExportError;
    /// # fn example() -> Result<(), ExportError> {
    /// let file = std::fs::File::create("fields.parquet")?;
    /// let mut writer = FieldWriter::new(file)?;
    /// writer.push(FieldRecord {
    ///     time_ms: 1000, packet_id: 42, channel_index: 3,
    ///     actor_net_guid: 100, object_net_guid: None,
    ///     group_path: "PlayerState".into(),
    ///     handle: 7, field_name: Some("Health".into()),
    ///     compatible_checksum: Some(2_983_776_962),
    ///     bit_count: 32, raw_bits: Some(vec![0x64, 0, 0, 0].into()),
    ///     value: FieldValue::I64(100),
    /// })?;
    /// writer.finish()?;
    /// # Ok(())
    /// # }
    /// ```
    FieldsTable, FieldWriter, FieldRecord, fields_schema_ref,
    group: DEFAULT_ROW_GROUP_SIZE,
    dictionary: [
        "channel_index",
        "actor_net_guid",
        "group_path",
        "handle",
        "field_name",
        "bit_count",
        "value_i64",
        "value_str",
    ],
    budget_mib: 32,
    bytes: |row| row.variable_bytes(),
}
