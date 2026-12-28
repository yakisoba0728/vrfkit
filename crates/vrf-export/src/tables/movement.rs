//! Movement samples.

/// Default number of rows per row group.
pub const DEFAULT_MOVEMENT_ROW_GROUP_SIZE: usize = 262_144;

table! {
    MovementTable, MovementWriter, MovementRecord, movement_schema_ref,
    group: DEFAULT_MOVEMENT_ROW_GROUP_SIZE,
    dictionary: [
        "character_net_guid",
        "vel_x",
        "vel_y",
        "vel_z",
        "movement_state",
        "move_type",
    ],
}
