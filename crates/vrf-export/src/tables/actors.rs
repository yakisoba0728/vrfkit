//! Actor channel opens, closes and dormancy.

/// Default number of rows per row group.
pub const DEFAULT_ACTOR_ROW_GROUP_SIZE: usize = 131_072;

table! {
    ActorsTable, ActorWriter, ActorRecord, actors_schema_ref,
    group: DEFAULT_ACTOR_ROW_GROUP_SIZE,
    dictionary: ["channel_index", "event", "class_path", "archetype_path"],
    budget_mib: 8,
    bytes: |row| row.variable_bytes(),
    initial_capacity: 4096,
}
