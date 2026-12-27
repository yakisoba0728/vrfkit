//! Registered NetGUIDs with their object paths and outers.

/// Default number of rows per row group.
pub const DEFAULT_NET_GUID_ROW_GROUP_SIZE: usize = 131_072;

table! {
    NetGuidsTable, NetGuidWriter, NetGuidRecord, net_guids_schema_ref,
    group: DEFAULT_NET_GUID_ROW_GROUP_SIZE,
    dictionary: ["path"],
    initial_capacity: 4096,
}
