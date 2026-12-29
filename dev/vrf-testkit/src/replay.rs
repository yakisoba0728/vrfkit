//! Shortcuts shared by reader, CLI and binding tests.
#![forbid(unsafe_code)]

pub use crate::container::{checkpoint, checkpoint_at, replay_data, replay_data_at};
pub use crate::effects::{effect_stop, melee_hit, melee_rpc};
pub use crate::event::{event_body, event_payload};
pub use crate::frame::{actor_frame, frame, frame_with_exports};
pub use crate::packet::{
    reliable_packet, unfinished_partial_packet, unresolved_packet, unresolved_packet_with,
};
pub use crate::schema::{
    checkpoint_tables, declare_export_group, export_field, export_field_with_checksum,
};
