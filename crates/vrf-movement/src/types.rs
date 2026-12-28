//! The values the decoder produces. The exporter builds Parquet columns
//! straight from [`MovementMove`], so its field names and units are a contract.

/// A single decoded movement sample (one "move" from one character update).
#[derive(Debug, Clone, Copy)]
pub struct MovementMove {
    /// The character's network GUID (identifies which player/character).
    pub shooter_character_net_guid: u32,
    /// Position in Unreal world coordinates (cm).
    pub pos_x: f64,
    pub pos_y: f64,
    pub pos_z: f64,
    /// Yaw in degrees [0, 360).
    pub yaw: f64,
    /// Pitch in degrees [0, 360).
    pub pitch: f64,
    /// Velocity (cm/s). Only present for variant-1 moves; zero for variant-0.
    pub vel_x: f64,
    pub vel_y: f64,
    pub vel_z: f64,
    /// Server-assigned timestamp (VLQ-encoded tick).
    pub timestamp: u32,
    /// Movement state byte.
    pub movement_state: u8,
    /// 0 = variant0, 1 = variant1.
    pub move_type: u8,
}

/// Six additional fields of one move, read by the raw decoders. The
/// synthetic variant-0 layout also skips a second packed-angle word.
/// The field names are historical. Keep the bytes independent of any
/// build-specific interpretation. See `docs/MOVEMENT_INPUTS.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MovementWire {
    /// Three little-endian `u16` words in bits 0..48, word 0 first. Only
    /// bits 48..64 of the `u64` are padding. The third word varies.
    pub rotation_input: u64,
    /// Header bits [1..9].
    pub rotation_yaw_multiplier: u8,
    /// Header bits [17..25], named for the reference parser's discard.
    pub unused_byte: u8,
    /// The byte after `hasOptionalByte`; `None` when the flag is clear.
    pub optional_byte: Option<u8>,
    /// Bit 0 of the 33-bit angle word.
    pub flag48: bool,
    /// The flag that precedes a variant-1 move's velocity; `None` for a
    /// variant-0 move, which carries none (not `Some(false)`).
    pub variant1_flag: Option<bool>,
}

impl MovementWire {
    /// [`Self::rotation_input`] as the three unsigned words in stream order.
    #[must_use]
    pub const fn rotation_input_words(&self) -> [u16; 3] {
        [
            self.rotation_input as u16,
            (self.rotation_input >> 16) as u16,
            (self.rotation_input >> 32) as u16,
        ]
    }

    /// [`Self::rotation_input`] as its six wire bytes, in stream order.
    #[must_use]
    pub fn rotation_input_bytes(&self) -> [u8; 6] {
        let bytes = self.rotation_input.to_le_bytes();
        [bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]]
    }
}

/// A decoded move together with the additional fields in [`MovementWire`].
/// `movement` is exactly what [`decode_movement_rpc`](crate::decode_movement_rpc)
/// emits for the same bits.
#[derive(Debug, Clone, Copy)]
pub struct MovementMoveRaw {
    /// The decoded move.
    pub movement: MovementMove,
    /// Extra inputs and flags.
    pub wire: MovementWire,
}

/// The wire location of one emitted move inside its RPC payload.
///
/// All ordinals are zero-based and count encountered occurrences, including
/// ones that emit no move. They do not collapse repeated array properties,
/// sparse update indices or component properties. A move is a decoded prefix;
/// a later error or replacement can still occur in the same RPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MovementContext {
    /// Occurrence of the RemoteCharacterUpdates array property in the RPC.
    pub array_ordinal: u32,
    /// Arrival ordinal within this array, distinct from its sparse wire index.
    pub update_ordinal: u32,
    /// Sparse array index, decoded as `encodedIndex - 1`.
    pub update_index: u32,
    /// Occurrence of ComponentDataStream within this update.
    pub component_ordinal: u32,
    /// Decoded move ordinal within this component, independent of marker wrap.
    pub move_index: u32,
}

/// Counts for one RPC, including its decoded prefix on [`crate::RpcDecodeReport`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RpcDecodeResult {
    /// Total moves decoded across all updates.
    pub total_moves: u32,
    /// Sum of declared capacities across all updates arrays, saturating at
    /// `u32::MAX`. A sparse array may change fewer characters than its capacity.
    pub update_count: u32,
    /// Unrecognized properties skipped by length at either framing level.
    /// A nonzero count requires raw preservation even for zero-bit properties.
    pub skipped_properties: u32,
    /// Payload bits of those properties, excluding their headers.
    pub skipped_property_bits: u64,
    /// One-bit top-level handle 0 occurrences, separate from unknowns.
    pub fast_forward_flags: u32,
    /// Losses, per occurrence; nonzero keeps the batch's payload as a raw row.
    /// A failed component stream loses itself, a failed framing read the rest
    /// of its updates array. Also counted, as each would otherwise look like
    /// empty updates: an index past the declared count, a field longer than its
    /// window, a shooter-GUID field not 32 bits wide, a stream with no nonzero GUID,
    /// a missing array zero index or RPC zero handle, bits after either
    /// terminator, and an unexpected set RPC prefix bit.
    pub error_count: u32,
    /// Component decodes attempted with a known character GUID. Every attempt
    /// is either complete or an error; orphaned components count in error_count.
    pub component_streams: u32,
    /// Components whose complete logical payload was parsed, including empty ones.
    pub component_complete: u32,
    /// Component failures, including position or velocity that becomes
    /// non-finite in f32. Also included in [`Self::error_count`].
    /// A decoded move prefix remains emitted and the whole RPC must stay raw.
    pub component_errors: u32,
    /// Complete native envelopes with a zero byte count and zero unused bits.
    pub component_empty: u32,
    /// Envelopes with valid length and unused-bit count, before inner parsing.
    pub component_envelopes: u32,
    /// Payload bytes within those envelopes, including the final unused bits.
    pub component_payload_bytes: u64,
    /// Unused high bits in the last payload byte, between zero and seven per envelope.
    pub component_unused_bits: u64,
    /// Recognized 0xA3 headers, including a header before an unparsed-body error.
    pub component_input_headers: u32,
    /// Recognized optional 0xA4 headers, including one before an unparsed-body error.
    pub component_discrepancy_headers: u32,
}
