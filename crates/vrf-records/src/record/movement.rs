#![forbid(unsafe_code)]

//! Dense movement rows and the optional evidence aligned with each move.

/// One decoded sample. Unreal coordinates are left handed with Z up.
/// Positions use cm, velocities use cm/s, and angles use degrees in [0, 360).
/// Variant zero has no wire velocity and stores zero in all three columns.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MovementRecord {
    pub time_ms: u32,
    pub packet_id: u32,
    pub character_net_guid: u32,
    pub pos_x: f32,
    pub pos_y: f32,
    pub pos_z: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub vel_x: f32,
    pub vel_y: f32,
    pub vel_z: f32,
    /// Server tick from the move header, independent of time_ms.
    pub timestamp: u32,
    /// Header bits 9 through 16.
    pub movement_state: u8,
    pub move_type: u8,
}

/// Framing of the RPC that yielded a movement sample. All ordinals are
/// zero-based and start over at each checkpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MovementSource {
    pub initial_packet_id: u32,
    /// Also the packet_id of the delivered row.
    pub completion_packet_id: u32,
    pub channel_index: u32,
    pub actor_net_guid: u32,
    pub object_net_guid: Option<u32>,
    /// Completing bunch across the stream, counting fragments.
    pub bunch_index: u64,
    /// Position in the reassembled bunch.
    pub block_index: u32,
    /// Across every RPC in the completion packet.
    pub rpc_index: u32,
    pub rpc_handle: u32,
}

/// One entry per captured movement row, in decode order. Repeated properties
/// have independent occurrence ordinals, including after an incomplete edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MovementProvenance {
    /// Absent for unframed input or negative packet coordinates.
    pub source: Option<MovementSource>,
    pub array_ordinal: u32,
    /// Arrival position within the array.
    pub update_ordinal: u32,
    /// Sparse index on the wire.
    pub update_index: u32,
    pub component_ordinal: u32,
    /// Unwrapped move ordinal within the component.
    pub move_index: u32,
}

/// Optional raw companion. These six values stay out of the movement table.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MovementWire {
    /// Three little-endian words in the low 48 bits.
    pub rotation_input: u64,
    pub rotation_yaw_multiplier: u8,
    pub unused_byte: u8,
    pub optional_byte: Option<u8>,
    pub flag48: bool,
    /// Absent on variant zero.
    pub variant1_flag: Option<bool>,
}

impl MovementWire {
    #[must_use]
    pub const fn rotation_input_words(&self) -> [u16; 3] {
        let [a, b, c, d, e, f] = self.rotation_input_bytes();
        [
            u16::from_le_bytes([a, b]),
            u16::from_le_bytes([c, d]),
            u16::from_le_bytes([e, f]),
        ]
    }

    #[must_use]
    pub const fn rotation_input_bytes(&self) -> [u8; 6] {
        let [a, b, c, d, e, f, _, _] = self.rotation_input.to_le_bytes();
        [a, b, c, d, e, f]
    }
}
