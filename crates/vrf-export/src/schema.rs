//! Arrow schemas of the 13 export tables, public so a consumer can check a
//! file it did not write. Every schema compiles under `parquet` alone; a
//! table's array builder compiles only with the features that write it.

use arrow_array::builder::{BinaryBuilder, StringBuilder};
use arrow_array::{BinaryArray, BooleanArray, StringArray};
use arrow_buffer::{BooleanBuffer, NullBuffer, OffsetBuffer};
use arrow_schema::{DataType, Field, Schema};
use std::sync::{Arc, OnceLock};

use crate::ExportError;

/// Utf8 and Binary use signed 32-bit offsets. Check lengths before reserving
/// the Arrow buffer, including repeated references to one shared string.
fn column_bytes(mut lengths: impl Iterator<Item = usize>) -> Result<usize, ExportError> {
    lengths
        .try_fold(0usize, usize::checked_add)
        .filter(|&bytes| bytes <= i32::MAX as usize)
        .ok_or_else(offset_overflow)
}

pub(crate) fn offset_overflow() -> ExportError {
    ExportError::Usage("Arrow column exceeds the signed 32-bit offset limit".into())
}

/// Collect values directly into the final buffer. Record validity in the
/// same pass, keeping Arrow's physical default in each null slot.
#[allow(dead_code)]
fn optional_primitive<T: arrow_array::types::ArrowPrimitiveType>(
    values: impl ExactSizeIterator<Item = Option<T::Native>>,
) -> arrow_array::PrimitiveArray<T> {
    let n = values.len();
    let mut valid = vec![0u8; n.div_ceil(8)];
    let data = values
        .enumerate()
        .map(|(i, v)| {
            if v.is_some() {
                arrow_buffer::bit_util::set_bit(&mut valid, i);
            }
            v.unwrap_or_default()
        })
        .collect::<Vec<_>>();
    let valid = BooleanBuffer::new(valid.into(), 0, n);
    arrow_array::PrimitiveArray::new(data.into(), nulls(valid))
}

fn nulls(valid: BooleanBuffer) -> Option<NullBuffer> {
    let nulls = NullBuffer::new(valid);
    (nulls.null_count() != 0).then_some(nulls)
}

fn bitmap(mut values: impl ExactSizeIterator<Item = bool>) -> BooleanBuffer {
    BooleanBuffer::collect_bool(values.len(), |_| values.next().expect("exact row count"))
}

#[allow(dead_code)]
fn boolean_values(values: impl ExactSizeIterator<Item = bool>) -> BooleanArray {
    BooleanArray::new(bitmap(values), None)
}

#[allow(dead_code)]
fn optional_boolean_values(values: impl ExactSizeIterator<Item = Option<bool>>) -> BooleanArray {
    let n = values.len();
    let mut bits = vec![0u8; n.div_ceil(8)];
    let valid = bitmap(values.enumerate().map(|(i, v)| {
        if v == Some(true) {
            arrow_buffer::bit_util::set_bit(&mut bits, i);
        }
        v.is_some()
    }));
    BooleanArray::new(BooleanBuffer::new(bits.into(), 0, n), nulls(valid))
}

/// A non-null UTF-8 column, with its value buffer sized from the actual rows:
/// `from_iter_values` starts at 1024 bytes and doubles, copying every realloc.
#[allow(dead_code)]
fn string_values<'a>(
    values: impl ExactSizeIterator<Item = &'a str> + Clone,
) -> Result<StringArray, ExportError> {
    let rows = values.len();
    let bytes = column_bytes(values.clone().map(str::len))?;
    let mut builder = StringBuilder::with_capacity(rows, bytes);
    for value in values {
        builder.append_value(value);
    }
    Ok(builder.finish())
}

/// A nullable UTF-8 column, sized like [`string_values`].
#[allow(dead_code)]
fn optional_string_values<'a>(
    values: impl ExactSizeIterator<Item = Option<&'a str>> + Clone,
) -> Result<StringArray, ExportError> {
    let rows = values.len();
    let bytes = column_bytes(values.clone().map(|value| value.map_or(0, str::len)))?;
    let mut builder = StringBuilder::with_capacity(rows, bytes);
    for value in values {
        match value {
            Some(value) => builder.append_value(value),
            None => builder.append_null(),
        }
    }
    Ok(builder.finish())
}

/// A non-null binary column, sized like [`string_values`].
#[allow(dead_code)]
fn binary_values<'a>(
    values: impl ExactSizeIterator<Item = &'a [u8]> + Clone,
) -> Result<BinaryArray, ExportError> {
    let rows = values.len();
    let bytes = column_bytes(values.clone().map(<[u8]>::len))?;
    let mut builder = BinaryBuilder::with_capacity(rows, bytes);
    for value in values {
        builder.append_value(value);
    }
    Ok(builder.finish())
}

/// A nullable binary column, sized like [`string_values`].
#[allow(dead_code)]
fn optional_binary_values<'a>(
    values: impl ExactSizeIterator<Item = Option<&'a [u8]>> + Clone,
) -> Result<BinaryArray, ExportError> {
    let rows = values.len();
    let bytes = column_bytes(values.clone().map(|value| value.map_or(0, <[u8]>::len)))?;
    let mut offsets = Vec::with_capacity(rows + 1);
    let mut data = Vec::with_capacity(bytes);
    offsets.push(0);
    let valid = bitmap(values.map(|value| {
        if let Some(slice) = value {
            data.extend_from_slice(slice);
        }
        // column_bytes checked every prefix fits an Arrow i32 offset.
        offsets.push(data.len() as i32);
        value.is_some()
    }));
    Ok(BinaryArray::new(
        OffsetBuffer::new(offsets.into()),
        data.into(),
        nulls(valid),
    ))
}

/// Declares a table's columns once, in file order. `$schema()` is the Arrow
/// schema and `$row::columns(rows)` builds the matching arrays, so a column's
/// name, type and value cannot come apart (`RecordBatch::try_new` checks only
/// types). `name?:` is nullable; `dict(d, b)` is `Dictionary<Int32, Utf8>`, its
/// builder sized for `d` distinct values of `b` bytes. `dict_interned` has the
/// same type for an `Arc<str>` column, keyed by the allocation's address.
macro_rules! columns {
    (
        $(#[$doc:meta])* $vis:vis fn $schema:ident;
        #[cfg($cfg:meta)] $row:ident {
            $($name:ident $(?: $opt:ident)? $(: $kind:ident)? $(($($size:literal),*))? $(=> $get:expr)?,)+
        }
    ) => {
        $(#[$doc])*
        $vis fn $schema() -> Schema {
            Schema::new(vec![$(Field::new(
                stringify!($name),
                column!(@type $($opt)? $($kind)? $(($($size),*))?),
                column!(@nullable $($opt)?),
            )),+])
        }

        #[cfg($cfg)]
        impl crate::record::$row {
            pub(crate) fn columns<'a>(
                rows: impl ExactSizeIterator<Item = &'a Self> + Clone,
            ) -> Result<Vec<arrow_array::ArrayRef>, crate::ExportError> {
                Ok(vec![$(column!(rows $name $(@opt $opt)? $(@kind $kind)? $(($($size),*))? $(@get $get)?)),+])
            }
        }
    };
}

/// One column of [`columns!`]: its Arrow type, its nullability, or its array.
/// The string and binary builders produce the same arrays `from_iter_values`
/// and `from_iter` did, with their value buffers pre-sized.
macro_rules! column {
    (@nullable) => { false };
    (@nullable $kind:ident) => { true };
    (@type bool) => { DataType::Boolean };
    (@type str) => { DataType::Utf8 };
    (@type bytes) => { DataType::Binary };
    (@type dict($distinct:literal, $bytes:literal)) => {
        DataType::Dictionary(Box::new(DataType::Int32), Box::new(DataType::Utf8))
    };
    (@type dict_interned($distinct:literal, $bytes:literal)) => {
        column!(@type dict($distinct, $bytes))
    };
    (@type $prim:ident) => {
        <column!(@prim $prim) as arrow_array::types::ArrowPrimitiveType>::DATA_TYPE
    };
    (@prim u8) => { arrow_array::types::UInt8Type };
    (@prim u32) => { arrow_array::types::UInt32Type };
    (@prim u64) => { arrow_array::types::UInt64Type };
    (@prim i32) => { arrow_array::types::Int32Type };
    (@prim i64) => { arrow_array::types::Int64Type };
    (@prim f32) => { arrow_array::types::Float32Type };
    (@prim f64) => { arrow_array::types::Float64Type };
    (@array $array:expr) => { Arc::new($array) as arrow_array::ArrayRef };
    // A column read through a closure, for a value the row stores in another
    // shape (the typed value is one enum, not four options).
    ($rows:ident $name:ident @opt bool @get $get:expr) => {
        column!(@array optional_boolean_values($rows.clone().map($get)))
    };
    ($rows:ident $name:ident @opt dict($distinct:literal, $bytes:literal) @get $get:expr) => {
        column!(@array crate::dictionary::dict_strs($rows.clone().map($get), $distinct, $bytes)?)
    };
    ($rows:ident $name:ident @opt $prim:ident @get $get:expr) => {
        column!(@array optional_primitive::<column!(@prim $prim)>(
            $rows.clone().map($get),
        ))
    };
    ($rows:ident $name:ident @kind bool) => {
        column!(@array boolean_values($rows.clone().map(|r| r.$name)))
    };
    ($rows:ident $name:ident @opt bool) => {
        column!(@array optional_boolean_values($rows.clone().map(|r| r.$name)))
    };
    ($rows:ident $name:ident @kind str) => {
        column!(@array string_values($rows.clone().map(|r| &*r.$name))?)
    };
    ($rows:ident $name:ident @opt str) => {
        column!(@array optional_string_values($rows.clone().map(|r| r.$name.as_deref()))?)
    };
    ($rows:ident $name:ident @kind bytes) => {
        column!(@array binary_values($rows.clone().map(|r| &*r.$name))?)
    };
    ($rows:ident $name:ident @opt bytes) => {
        column!(@array optional_binary_values($rows.clone().map(|r| r.$name.as_deref()))?)
    };
    ($rows:ident $name:ident @kind dict($distinct:literal, $bytes:literal)) => {
        column!(@array crate::dictionary::dict_strs(
            $rows.clone().map(|r| Some(&*r.$name)),
            $distinct,
            $bytes,
        )?)
    };
    ($rows:ident $name:ident @opt dict($distinct:literal, $bytes:literal)) => {
        column!(@array crate::dictionary::dict_strs(
            $rows.clone().map(|r| r.$name.as_deref()),
            $distinct,
            $bytes,
        )?)
    };
    ($rows:ident $name:ident @kind dict_interned($distinct:literal, $bytes:literal)) => {
        column!(@array crate::dictionary::dict_interned(
            $rows.clone().map(|r| &r.$name),
            $distinct,
            $bytes,
        )?)
    };
    ($rows:ident $name:ident @opt dict_interned($distinct:literal, $bytes:literal)) => {
        column!(@array crate::dictionary::dict_interned_opt(
            $rows.clone().map(|r| r.$name.as_ref()),
            $distinct,
            $bytes,
        )?)
    };
    ($rows:ident $name:ident @kind $prim:ident) => {
        column!(@array arrow_array::PrimitiveArray::<column!(@prim $prim)>::from_iter_values(
            $rows.clone().map(|r| r.$name),
        ))
    };
    ($rows:ident $name:ident @opt $prim:ident) => {
        column!(@array optional_primitive::<column!(@prim $prim)>(
            $rows.clone().map(|r| r.$name),
        ))
    };
}

// Checkpoint schema pairs also name the payload schema to prefix with identity.
macro_rules! schema_refs {
    ($($ref_fn:ident => $schema_fn:ident $(($base:ident))?),+ $(,)?) => {
        $(
            $(
                /// Snapshot columns prefixed by `checkpoint_index` and `checkpoint_id`.
                pub fn $schema_fn() -> Schema {
                    checkpoint_schema($base())
                }
            )?
            /// Shared, lazily initialized Arrow schema.
            pub fn $ref_fn() -> Arc<Schema> {
                static SCHEMA: OnceLock<Arc<Schema>> = OnceLock::new();
                Arc::clone(SCHEMA.get_or_init(|| Arc::new($schema_fn())))
            }
        )+
    };
}

schema_refs! {
    checkpoint_fields_schema_ref => checkpoint_fields_schema,
    checkpoint_actors_schema_ref => checkpoint_actors_schema(actors_schema),
    checkpoint_net_guids_schema_ref => checkpoint_net_guids_schema(net_guids_schema),
    checkpoint_blocks_schema_ref => checkpoint_blocks_schema(blocks_schema),
    checkpoint_guid_entries_schema_ref => checkpoint_guid_entries_schema(guid_entries_schema),
    checkpoint_export_groups_schema_ref => checkpoint_export_groups_schema(export_groups_schema),
    checkpoint_export_fields_schema_ref => checkpoint_export_fields_schema(export_fields_schema),
    fields_schema_ref => fields_schema,
    movement_schema_ref => movement_schema,
    actors_schema_ref => actors_schema,
    net_guids_schema_ref => net_guids_schema,
    events_schema_ref => events_schema,
    partials_schema_ref => partials_schema,
}

columns! {
    /// The two identity columns every checkpoint schema starts with.
    fn identity_schema;
    #[cfg(feature = "checkpoint-context")]
    CheckpointIdentity {
        checkpoint_index: u32,
        checkpoint_id: str,
    }
}

/// `base` with the two checkpoint identity columns in front of its own.
fn checkpoint_schema(base: Schema) -> Schema {
    Schema::new([identity_schema().fields().to_vec(), base.fields().to_vec()].concat())
}

/// Field columns with the checkpoint identity prefix. The Python fixture
/// schema check reads this expression directly.
pub fn checkpoint_fields_schema() -> Schema {
    checkpoint_schema(fields_schema())
}

columns! {
    fn blocks_schema;
    #[cfg(feature = "checkpoint-context")]
    CheckpointBlockRecord {
        block_index: u32,
        time_ms: u32,
        packet_id: u32,
        channel_index: u32,
        actor_net_guid: u32,
        object_net_guid?: u32,
        class_net_guid?: u32,
        outer_net_guid?: u32,
        has_rep_layout: bool,
        is_actor: bool,
        is_deleted: bool,
        is_stably_named: bool,
        delete_flags: u8,
        resolved_group_path: str,
        group_resolution_source: str,
        group_declared: bool,
        resolution_memo_hit: bool,
        function_count: u32,
        function_count_source: str,
        actor_archetype_path?: str,
        actor_archetype_outer_path?: str,
        actor_guid_path?: str,
        class_guid_path?: str,
        object_guid_path?: str,
        object_outer_path?: str,
        field_row_start: u64,
        field_row_count: u32,
    }
}

columns! {
    fn guid_entries_schema;
    #[cfg(feature = "checkpoint-context")]
    CheckpointGuidEntryRecord {
        ordinal: u32,
        net_guid: u32,
        outer_net_guid: u32,
        path_is_string: bool,
        literal_path?: str,
        name_index?: u32,
        flags: u8,
    }
}

columns! {
    fn export_groups_schema;
    #[cfg(feature = "checkpoint-context")]
    CheckpointExportGroupRecord {
        ordinal: u32,
        path_name_index: u32,
        group_path: str,
        declared_slots: u32,
    }
}

columns! {
    fn export_fields_schema;
    #[cfg(feature = "checkpoint-context")]
    CheckpointExportFieldRecord {
        group_ordinal: u32,
        path_name_index: u32,
        slot: u32,
        handle: u32,
        compatible_checksum: u32,
        rendered_name: str,
        exported_flag: u8,
        fname_kind: u8,
        fname_base?: str,
        fname_index?: u32,
        fname_number?: i32,
    }
}

columns! {
    /// Schema for the `fields` table (long format). An unresolved ClassNetCache
    /// block is one explicitly marked row, not split into fabricated fields.
    /// Address columns first, for predicate pushdown; the sparse value columns,
    /// at most one non-null per row, last. Nulls: [`crate::record::FieldRecord`].
    pub fn fields_schema;
    #[cfg(any(feature = "fields", feature = "checkpoint-context"))]
    FieldRecord {
        time_ms: u32,
        packet_id: u32,
        channel_index: u32,
        actor_net_guid: u32,
        object_net_guid?: u32,
        group_path: dict_interned(256, 20),
        handle: u32,
        field_name?: dict_interned(256, 16),
        compatible_checksum?: u32,
        bit_count: u32,
        raw_bits?: bytes,
        value_i64?: i64 => |r| r.value_i64(),
        value_f64?: f64 => |r| r.value_f64(),
        value_bool?: bool => |r| r.value_bool(),
        // A dictionary although the most varied string: enum strings and JSON repeat.
        value_str?: dict(2048, 32) => |r| r.value_str(),
    }
}

columns! {
    /// Schema for the `movement` table: every row dense, no nulls.
    ///
    /// Unreal's left-handed Z-up coordinates: positions in cm, velocity in cm/s,
    /// yaw and pitch in degrees `[0, 360)` -- a `u16` scaled by `360/65536`, never
    /// negative, so a downward pitch reads near 360, not as a small negative.
    /// Consumers address these columns by position, so new ones are appended.
    pub fn movement_schema;
    #[cfg(feature = "movement")]
    MovementRecord {
        time_ms: u32,
        packet_id: u32,
        character_net_guid: u32,
        pos_x: f32,
        pos_y: f32,
        pos_z: f32,
        yaw: f32,
        pitch: f32,
        vel_x: f32,
        vel_y: f32,
        vel_z: f32,
        // The move header's server tick; `time_ms` is the replay-relative packet time.
        timestamp: u32,
        // One wire byte each, kept as u8 (`move_type` is effectively a bool).
        movement_state: u8,
        move_type: u8,
    }
}

columns! {
    /// Schema for the `actors` table (one row per channel open, close or
    /// dormancy). It shows actors that never replicate a field -- weapon and
    /// ability instances, DefuserItem, HeavyArmorItem -- which `fields.parquet`
    /// alone cannot resolve. Static actors and close rows have no spawn data.
    pub fn actors_schema;
    #[cfg(any(feature = "actors", feature = "checkpoint-context"))]
    ActorRecord {
        time_ms: u32,
        packet_id: u32,
        channel_index: u32,
        actor_net_guid: u32,
        // Plain Utf8 in Arrow; the Parquet column still gets a dictionary.
        event: str,
        class_path?: dict(128, 30),
        archetype_path?: dict(128, 30),
        spawn_x?: f32,
        spawn_y?: f32,
        spawn_z?: f32,
        spawn_pitch?: f32,
        spawn_yaw?: f32,
        spawn_roll?: f32,
        spawn_vx?: f32,
        spawn_vy?: f32,
        spawn_vz?: f32,
    }
}

columns! {
    /// Schema for the `net_guids` table (one row per registered NetGUID): the
    /// object path and containing object. `actors.parquet` covers only GUIDs
    /// that opened a channel, so a subobject such as a weapon's `FiringState`
    /// appears nowhere else. `outer_net_guid` is null, not 0, when no outer is
    /// declared: 0 is the engine's "invalid" sentinel, a different statement.
    pub fn net_guids_schema;
    #[cfg(any(feature = "net-guids", feature = "checkpoint-context"))]
    NetGuidRecord {
        net_guid: u32,
        path: dict(1024, 40),
        outer_net_guid?: u32,
    }
}

columns! {
    /// Schema for the `events` table (one row per Event chunk): the server's own
    /// labelled timeline. The header fields and `raw_payload`, every byte
    /// verbatim, are never null (an empty `metadata` or payload is empty).
    ///
    /// A payload's word count is not self-describing (`vrf_container::EventChunk`),
    /// so the structural overlay (tag, words, FString, trailing f32) is filled
    /// only for groups of established arity, and stays null rather than guessing
    /// for an unknown or changed one.
    pub fn events_schema;
    #[cfg(feature = "events")]
    EventRecord {
        id: str,
        group: dict(16, 24),
        metadata: str,
        time1: u32,
        time2: u32,
        // `raw_payload`'s length, readable from statistics.
        payload_size: i32,
        raw_payload: bytes,
        word0?: u32,
        word1?: u32,
        payload_tag?: u32,
        payload_name?: str,
        payload_seconds?: f32,
    }
}

columns! {
    pub fn partials_schema;
    #[cfg(feature = "partials")]
    PartialRecord {
        source: str,
        checkpoint_id?: str,
        payload_kind: str,
        reason: str,
        source_packet_id: i32,
        source_payload_bit_offset: i64,
        rejection_packet_id?: i32,
        channel_index: u32,
        channel_sequence: i32,
        open: bool,
        close: bool,
        dormant: bool,
        replication_paused: bool,
        reliable: bool,
        partial: bool,
        partial_initial: bool,
        partial_final: bool,
        has_package_map_exports: bool,
        has_must_be_mapped_guids: bool,
        close_reason: u8,
        source_payload_bit_count: i32,
        bit_count: u64,
        raw_bits: bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow_array::types::Int64Type;
    use arrow_array::{Array, Int64Array};

    #[test]
    fn checkpoint_schemas_only_prepend_the_identity_columns() {
        let identity = [
            Field::new("checkpoint_index", DataType::UInt32, false),
            Field::new("checkpoint_id", DataType::Utf8, false),
        ];
        for (checkpoint, base) in [
            (checkpoint_fields_schema_ref(), fields_schema()),
            (checkpoint_actors_schema_ref(), actors_schema()),
            (checkpoint_net_guids_schema_ref(), net_guids_schema()),
            (checkpoint_blocks_schema_ref(), blocks_schema()),
            (checkpoint_guid_entries_schema_ref(), guid_entries_schema()),
            (
                checkpoint_export_groups_schema_ref(),
                export_groups_schema(),
            ),
            (
                checkpoint_export_fields_schema_ref(),
                export_fields_schema(),
            ),
        ] {
            assert_eq!(checkpoint.field(0), &identity[0]);
            assert_eq!(checkpoint.field(1), &identity[1]);
            assert_eq!(&checkpoint.fields()[2..], base.fields().as_ref());
        }
    }

    #[test]
    fn nullable_booleans_keep_every_physical_bit_in_a_byte() {
        for mut pattern in 0..3u32.pow(8) {
            let rows: [Option<bool>; 8] = std::array::from_fn(|_| {
                let value = [None, Some(false), Some(true)][(pattern % 3) as usize];
                pattern /= 3;
                value
            });
            let actual = optional_boolean_values(rows.into_iter());
            let expected = BooleanArray::from_iter(rows);
            assert_eq!(actual.values(), expected.values(), "{rows:?}");
            assert_eq!(actual.nulls(), expected.nulls(), "{rows:?}");
        }
    }

    #[test]
    fn primitive_slots_keep_float_payloads_and_zero_nulls() {
        use arrow_array::types::Float64Type;

        let rows = [
            Some(-0.0),
            None,
            Some(f64::from_bits(0x7ff8_0000_0000_0001)),
            Some(f64::INFINITY),
            Some(f64::NEG_INFINITY),
            Some(f64::from_bits(1)),
            Some(0.0),
            None,
            Some(-1.25),
        ];
        let actual = optional_primitive::<Float64Type>(rows.into_iter());
        for (i, value) in rows.into_iter().enumerate() {
            assert_eq!(actual.is_valid(i), value.is_some());
            assert_eq!(
                actual.value(i).to_bits(),
                value.unwrap_or_default().to_bits()
            );
        }
    }

    #[test]
    fn packed_validity_and_values_match_arrow_at_word_boundaries() {
        for len in (0..=65).chain([127, 128, 129, 8191, 8192, 8193]) {
            for period in [0, 1, 2, 7, 64] {
                let present = |i| period == 0 || i % period != 0;
                let ints = (0..len).map(|i| present(i).then_some(-(i as i64) - 1));
                let expected = Int64Array::from_iter(ints.clone());
                let actual = optional_primitive::<Int64Type>(ints);
                assert_eq!(actual.values(), expected.values());
                assert_eq!(actual.nulls(), expected.nulls());

                let payloads: [&[u8]; 4] = [b"", b"x", b"abc", &[0xff; 137]];
                let slices = (0..len).map(|i| present(i).then_some(payloads[i % 4]));
                let expected = BinaryArray::from_iter(slices.clone());
                let actual = optional_binary_values(slices).unwrap();
                assert_eq!(actual.values(), expected.values());
                assert_eq!(actual.value_offsets(), expected.value_offsets());
                assert_eq!(actual.nulls(), expected.nulls());

                let bools = (0..len).map(|i| present(i).then_some(i % 3 == 1));
                let expected = BooleanArray::from_iter(bools.clone());
                let actual = optional_boolean_values(bools);
                assert_eq!(actual.values(), expected.values());
                assert_eq!(actual.nulls(), expected.nulls());
            }
            let dense = (0..len).map(|i| i % 5 == 1);
            let expected = BooleanArray::from_iter(dense.clone().map(Some));
            assert_eq!(boolean_values(dense), expected);
        }
    }
}
