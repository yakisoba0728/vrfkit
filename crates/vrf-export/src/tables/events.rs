//! Event chunks with server-labelled timeline data.

/// Default number of rows per row group.
pub const DEFAULT_EVENT_ROW_GROUP_SIZE: usize = 131_072;

table! {
    EventsTable, EventWriter, EventRecord, events_schema_ref,
    group: DEFAULT_EVENT_ROW_GROUP_SIZE,
    dictionary: [
        "id",
        "group",
        "metadata",
        "payload_size",
        "word0",
        "word1",
        "payload_tag",
        "payload_name",
    ],
    budget_mib: 8,
    bytes: |row| row.id.len()
        + row.group.len()
        + row.metadata.len()
        + row.raw_payload.len()
        + row.payload_name.as_ref().map_or(0, String::len),
    initial_capacity: 256,
}
