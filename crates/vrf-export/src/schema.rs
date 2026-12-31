#![forbid(unsafe_code)]

//! Arrow layouts in physical file order. An Arrow dictionary and a Parquet
//! dictionary page are separate choices. See [Table::DICTIONARY_COLUMNS].

use arrow_array::ArrayRef;
use arrow_schema::{Field, Schema, SchemaRef};

use crate::columns::*;
use crate::record::*;
use crate::{ExportError, Table};

type Result<T = ()> = std::result::Result<T, ExportError>;

// A column's type determines its Arrow field and storage. Its expression
// runs once per borrowed row and cannot retain the source borrow. An
// optional => parameter lets the stream supply a borrowed column directly.
macro_rules! layout {
    (dense $vis:vis $name:ident ($row:ty) |$r:ident| {
        $($column:ident : $ty:ty = $value:expr),+ $(,)?
    }) => {
        layout! { $vis $name($row) |$r| { $($column: $ty = $value,)+ } }
        impl $name {
            pub(crate) fn extend(&mut self, rows: &[$row]) {
                $(self.$column.extend(rows.iter().map(|$r| $value));)+
            }
        }
    };
    ($vis:vis $name:ident ($row:ty) |$r:ident| {
        $($column:ident : $ty:ty = $value:expr $(=> $arg:ident : $input:ty)?),+ $(,)?
    }) => {
        $vis struct $name {
            $($column: $ty,)+
        }

        impl $name {
            #[inline]
            pub(crate) fn append_view(&mut self, $r: &$row, $($($arg: $input,)?)*) -> Result {
                $(self.$column.push(layout!(@read $value $(=> $arg)?).into())?;)+
                Ok(())
            }
        }

        impl Layout<$row> for $name {
            fn fields() -> Vec<Field> {
                vec![$(<$ty>::field(stringify!($column))),+]
            }

            fn allocate(rows: usize) -> Self {
                Self { $($column: <$ty>::allocate(rows),)+ }
            }

            fn check<'a>(rows: impl Iterator<Item = &'a $row> + Clone) -> Result {
                $(<$ty>::check(rows.clone().map(|$r| ($value).into()))?;)+
                Ok(())
            }

            #[inline]
            fn append(&mut self, $r: &$row) -> Result {
                $($(let $arg = $value;)?)*
                self.append_view($r, $($($arg,)?)*)
            }

            fn drain(&mut self, arrays: &mut Vec<ArrayRef>) -> Result {
                $(arrays.push(self.$column.take()?);)+
                Ok(())
            }

            fn recycle(&mut self, arrays: &mut impl Iterator<Item = ArrayRef>) {
                $(self.$column.recycle(arrays.next().expect("same table layout"));)+
            }
        }
    };
    (@read $value:expr => $arg:ident) => { $arg };
    (@read $value:expr) => { $value };
}

layout! {
    pub FieldsTable(FieldRecord) |r| {
        time_ms: U32 = r.time_ms,
        packet_id: U32 = r.packet_id,
        channel_index: U32 = r.channel_index,
        actor_net_guid: U32 = r.actor_net_guid,
        object_net_guid: OptU32 = r.object_net_guid,
        group_path: Shared<224, 40> = &r.group_path,
        handle: U32 = r.handle,
        field_name: Shared<448, 64, true> = r.field_name.as_ref(),
        compatible_checksum: OptU32 = r.compatible_checksum,
        bit_count: U32 = r.bit_count,
        raw_bits: OptBinary = r.raw_bits.as_deref(),
        value_i64: OptI64 = r.value_i64(),
        value_f64: OptF64 = r.value_f64(),
        value_bool: Flags<true> = r.value_bool(),
        value_str: Dict<768, 56, true> = r.value_str(),
    }
}

layout! {
    dense pub MovementTable(MovementRecord) |r| {
        time_ms: U32 = r.time_ms,
        packet_id: U32 = r.packet_id,
        character_net_guid: U32 = r.character_net_guid,
        pos_x: F32 = r.pos_x,
        pos_y: F32 = r.pos_y,
        pos_z: F32 = r.pos_z,
        yaw: F32 = r.yaw,
        pitch: F32 = r.pitch,
        vel_x: F32 = r.vel_x,
        vel_y: F32 = r.vel_y,
        vel_z: F32 = r.vel_z,
        timestamp: U32 = r.timestamp,
        movement_state: U8 = r.movement_state,
        move_type: U8 = r.move_type,
    }
}

layout! {
    pub ActorsTable(ActorRecord) |r| {
        time_ms: U32 = r.time_ms,
        packet_id: U32 = r.packet_id,
        channel_index: U32 = r.channel_index,
        actor_net_guid: U32 = r.actor_net_guid,
        event: Text = r.event,
        class_path: Shared<128, 30, true> = r.class_path.as_ref(),
        archetype_path: Shared<128, 30, true> = r.archetype_path.as_ref(),
        spawn_x: OptF32 = r.spawn_x,
        spawn_y: OptF32 = r.spawn_y,
        spawn_z: OptF32 = r.spawn_z,
        spawn_pitch: OptF32 = r.spawn_pitch,
        spawn_yaw: OptF32 = r.spawn_yaw,
        spawn_roll: OptF32 = r.spawn_roll,
        spawn_vx: OptF32 = r.spawn_vx,
        spawn_vy: OptF32 = r.spawn_vy,
        spawn_vz: OptF32 = r.spawn_vz,
    }
}

layout! {
    pub NetGuidsTable(NetGuidRecord) |r| {
        net_guid: U32 = r.net_guid,
        path: Shared<1024, 40> = &r.path,
        outer_net_guid: OptU32 = r.outer_net_guid,
    }
}

layout! {
    pub EventsTable(EventRecord) |r| {
        id: Text = r.id.as_str(),
        group: Dict<16, 24> = r.group.as_str(),
        metadata: Text = r.metadata.as_str(),
        time1: U32 = r.time1,
        time2: U32 = r.time2,
        payload_size: I32 = r.payload_size,
        raw_payload: Binary = r.raw_payload.as_slice() => payload: &[u8],
        word0: OptU32 = r.word0,
        word1: OptU32 = r.word1,
        payload_tag: OptU32 = r.payload_tag,
        payload_name: OptText = r.payload_name.as_deref(),
        payload_seconds: OptF32 = r.payload_seconds,
    }
}

layout! {
    pub PartialsTable(PartialRecord) |r| {
        source: Text = r.source => source: &str,
        checkpoint_id: OptText = r.checkpoint_id.as_deref(),
        payload_kind: Text = r.payload_kind,
        reason: Text = r.reason,
        source_packet_id: I32 = r.source_packet_id,
        source_payload_bit_offset: I64 = r.source_payload_bit_offset,
        rejection_packet_id: OptI32 = r.rejection_packet_id,
        channel_index: U32 = r.channel_index,
        channel_sequence: I32 = r.channel_sequence,
        open: Flags = r.open,
        close: Flags = r.close,
        dormant: Flags = r.dormant,
        replication_paused: Flags = r.replication_paused,
        reliable: Flags = r.reliable,
        partial: Flags = r.partial,
        partial_initial: Flags = r.partial_initial,
        partial_final: Flags = r.partial_final,
        has_package_map_exports: Flags = r.has_package_map_exports,
        has_must_be_mapped_guids: Flags = r.has_must_be_mapped_guids,
        close_reason: U8 = r.close_reason,
        source_payload_bit_count: I32 = r.source_payload_bit_count,
        bit_count: U64 = r.bit_count,
        raw_bits: Binary = r.raw_bits.as_slice(),
    }
}

layout! {
    Identity(CheckpointIdentity) |r| {
        checkpoint_index: U32 = r.checkpoint_index,
        checkpoint_id: Text = r.checkpoint_id.as_ref(),
    }
}

layout! {
    Blocks(CheckpointBlockRecord) |r| {
        block_index: U32 = r.block_index,
        time_ms: U32 = r.time_ms,
        packet_id: U32 = r.packet_id,
        channel_index: U32 = r.channel_index,
        actor_net_guid: U32 = r.actor_net_guid,
        object_net_guid: OptU32 = r.object_net_guid,
        class_net_guid: OptU32 = r.class_net_guid,
        outer_net_guid: OptU32 = r.outer_net_guid,
        has_rep_layout: Flags = r.has_rep_layout,
        is_actor: Flags = r.is_actor,
        is_deleted: Flags = r.is_deleted,
        is_stably_named: Flags = r.is_stably_named,
        delete_flags: U8 = r.delete_flags,
        resolved_group_path: Text = r.resolved_group_path.as_ref(),
        group_resolution_source: Text = r.group_resolution_source,
        group_declared: Flags = r.group_declared,
        resolution_memo_hit: Flags = r.resolution_memo_hit,
        function_count: U32 = r.function_count,
        function_count_source: Text = r.function_count_source,
        actor_archetype_path: OptText = r.actor_archetype_path.as_deref(),
        actor_archetype_outer_path: OptText = r.actor_archetype_outer_path.as_deref(),
        actor_guid_path: OptText = r.actor_guid_path.as_deref(),
        class_guid_path: OptText = r.class_guid_path.as_deref(),
        object_guid_path: OptText = r.object_guid_path.as_deref(),
        object_outer_path: OptText = r.object_outer_path.as_deref(),
        field_row_start: U64 = r.field_row_start,
        field_row_count: U32 = r.field_row_count,
    }
}

layout! {
    GuidEntries(CheckpointGuidEntryRecord) |r| {
        ordinal: U32 = r.ordinal,
        net_guid: U32 = r.net_guid,
        outer_net_guid: U32 = r.outer_net_guid,
        path_is_string: Flags = r.path_is_string,
        literal_path: OptText = r.literal_path.as_deref(),
        name_index: OptU32 = r.name_index,
        flags: U8 = r.flags,
    }
}

layout! {
    ExportGroups(CheckpointExportGroupRecord) |r| {
        ordinal: U32 = r.ordinal,
        path_name_index: U32 = r.path_name_index,
        group_path: Text = r.group_path.as_str(),
        declared_slots: U32 = r.declared_slots,
    }
}

layout! {
    ExportFields(CheckpointExportFieldRecord) |r| {
        group_ordinal: U32 = r.group_ordinal,
        path_name_index: U32 = r.path_name_index,
        slot: U32 = r.slot,
        handle: U32 = r.handle,
        compatible_checksum: U32 = r.compatible_checksum,
        rendered_name: Text = r.rendered_name.as_str(),
        exported_flag: U8 = r.exported_flag,
        fname_kind: U8 = r.fname_kind,
        fname_base: OptText = r.fname_base.as_deref(),
        fname_index: OptU32 = r.fname_index,
        fname_number: OptI32 = r.fname_number,
    }
}

// Every saved table starts with the physical ordinal and the wire ID.
// The payload can be part of a wrapper or live on the declaration itself.
macro_rules! saved {
    ($name:ident ($row:ty) => $payload:ident $(.$part:ident: $base:ty)?) => {
        pub struct $name {
            identity: Identity,
            payload: $payload,
        }

        impl Layout<$row> for $name {
            fn fields() -> Vec<Field> {
                let mut fields = Identity::fields();
                fields.extend($payload::fields());
                fields
            }

            fn allocate(rows: usize) -> Self {
                Self {
                    identity: Identity::allocate(rows),
                    payload: $payload::allocate(rows),
                }
            }

            fn check<'a>(rows: impl Iterator<Item = &'a $row> + Clone) -> Result {
                Identity::check(rows.clone().map(|r| &r.checkpoint))?;
                $payload::check(rows $(.map(|r| &r.$part))?)
            }

            #[inline]
            fn append(&mut self, row: &$row) -> Result {
                self.identity.append(&row.checkpoint)?;
                self.payload.append(saved!(@row row $(.$part)?))
            }

            fn drain(&mut self, arrays: &mut Vec<ArrayRef>) -> Result {
                self.identity.drain(arrays)?;
                self.payload.drain(arrays)
            }

            fn recycle(&mut self, arrays: &mut impl Iterator<Item = ArrayRef>) {
                self.identity.recycle(arrays);
                self.payload.recycle(arrays);
            }
        }

        $(
            impl $name {
                #[inline]
                pub(crate) fn append_parts(&mut self, id: &CheckpointIdentity, row: &$base) -> Result {
                    self.identity.append(id)?;
                    self.payload.append(row)
                }
            }
        )?
    };
    (@row $r:ident.$part:ident) => { &$r.$part };
    (@row $r:ident) => { $r };
}

saved!(CheckpointFieldsTable(CheckpointFieldRecord) => FieldsTable.field: FieldRecord);
saved!(CheckpointActorsTable(CheckpointActorRecord) => ActorsTable.actor: ActorRecord);
saved!(CheckpointNetGuidsTable(CheckpointNetGuidRecord) => NetGuidsTable.net_guid: NetGuidRecord);
saved!(CheckpointBlocksTable(CheckpointBlockRecord) => Blocks);
saved!(CheckpointGuidEntriesTable(CheckpointGuidEntryRecord) => GuidEntries);
saved!(CheckpointExportGroupsTable(CheckpointExportGroupRecord) => ExportGroups);
saved!(CheckpointExportFieldsTable(CheckpointExportFieldRecord) => ExportFields);

macro_rules! accessors {
    ($($table:ident => $owned:ident, $shared:ident;)+) => {
        $(
            #[doc = concat!("The Arrow schema for [", stringify!($table), "].")]
            pub fn $owned() -> Schema {
                $shared().as_ref().clone()
            }

            #[doc = concat!("Cached Arrow schema for [", stringify!($table), "].")]
            pub fn $shared() -> SchemaRef {
                $table::schema()
            }
        )+
    };
}

accessors! {
    FieldsTable => fields_schema, fields_schema_ref;
    MovementTable => movement_schema, movement_schema_ref;
    ActorsTable => actors_schema, actors_schema_ref;
    NetGuidsTable => net_guids_schema, net_guids_schema_ref;
    EventsTable => events_schema, events_schema_ref;
    PartialsTable => partials_schema, partials_schema_ref;
    CheckpointFieldsTable => checkpoint_fields_schema, checkpoint_fields_schema_ref;
    CheckpointActorsTable => checkpoint_actors_schema, checkpoint_actors_schema_ref;
    CheckpointNetGuidsTable => checkpoint_net_guids_schema, checkpoint_net_guids_schema_ref;
    CheckpointBlocksTable => checkpoint_blocks_schema, checkpoint_blocks_schema_ref;
    CheckpointGuidEntriesTable => checkpoint_guid_entries_schema, checkpoint_guid_entries_schema_ref;
    CheckpointExportGroupsTable => checkpoint_export_groups_schema, checkpoint_export_groups_schema_ref;
    CheckpointExportFieldsTable => checkpoint_export_fields_schema, checkpoint_export_fields_schema_ref;
}
