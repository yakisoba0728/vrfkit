#![forbid(unsafe_code)]

//! Bounded remote-character movement batches. Array capacity, update order
//! and sparse index are three independent facts. A corrupt component cannot
//! hide another component or edit whose frame is still readable.

mod component;

use vrf_base::{BitSpan, Cursor, Fault};
pub use vrf_records::MovementWire;
use vrf_records::{MovementProvenance, MovementRecord, MovementSource, PacketSchema};

pub const RPC: &str = "ReplaysClientReceiveRemoteCharacterUpdatesSingleArrayNoAutonomous";
pub const RPC_CRC: u32 = 1_292_596_038;
pub const PARAMETERS: &str = "/Script/ShooterGame.ReplayPlayerController:ReplaysClientReceiveRemoteCharacterUpdatesSingleArrayNoAutonomous";

/// Check the inherited parameter group, including holes. Recheck both hits
/// and misses on any change to the declaration generation.
pub fn parameters_match(schema: PacketSchema<'_>) -> bool {
    let Some(group) = schema.group(PARAMETERS) else {
        return false;
    };
    let slot = |h| {
        group
            .get_field(h)
            .map(|f| (f.name.as_str(), f.compatible_checksum))
    };
    group.len() == 6
        && slot(0).is_none_or(|s| s == ("bIsReplayFastForwardImportant", 3_506_147_445))
        && slot(1) == Some(("RemoteCharacterUpdates", 3_517_287_995))
        && slot(2) == Some(("ShooterCharacterNetGuidValue", 1_346_155_746))
        && slot(3) == Some(("ComponentDataStream", 639_077_222))
        && slot(4).is_none()
        && slot(5).is_none()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MovementMode {
    Counts,
    #[default]
    Rows,
    RowsWithWire,
}

/// Coordinates in centimeters, velocities in cm/s, angles in degrees.
/// The timestamp is an independent server tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MovementMove {
    pub shooter_character_net_guid: u32,
    pub pos_x: f64,
    pub pos_y: f64,
    pub pos_z: f64,
    pub yaw: f64,
    pub pitch: f64,
    pub vel_x: f64,
    pub vel_y: f64,
    pub vel_z: f64,
    pub timestamp: u32,
    pub movement_state: u8,
    pub move_type: u8,
}

impl MovementMove {
    pub fn record(self, time_ms: u32, packet_id: u32) -> MovementRecord {
        MovementRecord {
            time_ms,
            packet_id,
            character_net_guid: self.shooter_character_net_guid,
            pos_x: self.pos_x as f32,
            pos_y: self.pos_y as f32,
            pos_z: self.pos_z as f32,
            yaw: self.yaw as f32,
            pitch: self.pitch as f32,
            vel_x: self.vel_x as f32,
            vel_y: self.vel_y as f32,
            vel_z: self.vel_z as f32,
            timestamp: self.timestamp,
            movement_state: self.movement_state,
            move_type: self.move_type,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MovementMoveRaw {
    pub movement: MovementMove,
    pub wire: MovementWire,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MovementContext {
    pub array_ordinal: u32,
    pub update_ordinal: u32,
    pub update_index: u32,
    pub component_ordinal: u32,
    pub move_index: u32,
}

impl MovementContext {
    pub fn provenance(self, source: Option<MovementSource>) -> MovementProvenance {
        MovementProvenance {
            source,
            array_ordinal: self.array_ordinal,
            update_ordinal: self.update_ordinal,
            update_index: self.update_index,
            component_ordinal: self.component_ordinal,
            move_index: self.move_index,
        }
    }
}

/// Counters include the valid prefix even when a later outer read fails.
/// Only attempted streams with a nonzero character contribute to
/// component_streams. Each contributes to exactly one of complete or errors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RpcDecodeResult {
    pub total_moves: u32,
    pub update_count: u32,
    pub skipped_properties: u32,
    pub skipped_property_bits: u64,
    pub fast_forward_flags: u32,
    pub error_count: u32,
    pub component_streams: u32,
    pub component_complete: u32,
    pub component_errors: u32,
    pub component_empty: u32,
    pub component_envelopes: u32,
    pub component_payload_bytes: u64,
    pub component_unused_bits: u64,
    pub component_input_headers: u32,
    pub component_discrepancy_headers: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum MovementError {
    #[error("bit read error: {0}")]
    Bit(#[from] Fault),
    #[error("update count too large: {0}")]
    TooManyUpdates(u32),
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[must_use = "preserve the entire payload when requires_raw is true"]
pub struct RpcDecodeReport {
    pub counts: RpcDecodeResult,
    pub failure: Option<MovementError>,
}

impl RpcDecodeReport {
    pub fn requires_raw(&self) -> bool {
        self.counts.skipped_properties != 0
            || self.counts.error_count != 0
            || self.failure.is_some()
    }

    pub fn into_result(self) -> Result<RpcDecodeResult, MovementError> {
        self.failure.map_or(Ok(self.counts), Err)
    }

    pub fn decode(
        reader: &mut Cursor<'_>,
        mut emit: impl FnMut(MovementMove, MovementContext),
    ) -> Self {
        Batch::<_, true, false>::run(reader, |raw, context| emit(raw.movement, context))
    }

    pub fn decode_raw(
        reader: &mut Cursor<'_>,
        emit: impl FnMut(MovementMoveRaw, MovementContext),
    ) -> Self {
        Batch::<_, true, true>::run(reader, emit)
    }
}

/// Validate a bounded batch, including all vectors and flags, without
/// constructing movement rows or provenance.
pub fn count(input: BitSpan<'_>) -> RpcDecodeReport {
    Batch::<_, false, false>::run(&mut input.cursor(), |_, _| {})
}

/// Decode one bounded batch without allocating. Counts mode uses [count]
/// and never calls the emitter.
pub fn decode(
    input: BitSpan<'_>,
    mode: MovementMode,
    mut emit: impl FnMut(MovementMove, MovementContext, Option<MovementWire>),
) -> RpcDecodeReport {
    match mode {
        MovementMode::Counts => count(input),
        MovementMode::Rows => {
            RpcDecodeReport::decode(&mut input.cursor(), |m, at| emit(m, at, None))
        }
        MovementMode::RowsWithWire => {
            RpcDecodeReport::decode_raw(&mut input.cursor(), |raw, at| {
                emit(raw.movement, at, Some(raw.wire))
            })
        }
    }
}

pub fn decode_movement_rpc(
    reader: &mut Cursor<'_>,
    mut emit: impl FnMut(MovementMove),
) -> Result<RpcDecodeResult, MovementError> {
    RpcDecodeReport::decode(reader, |m, _| emit(m)).into_result()
}

pub fn decode_movement_rpc_with_context(
    reader: &mut Cursor<'_>,
    emit: impl FnMut(MovementMove, MovementContext),
) -> Result<RpcDecodeResult, MovementError> {
    RpcDecodeReport::decode(reader, emit).into_result()
}

pub fn decode_movement_rpc_raw(
    reader: &mut Cursor<'_>,
    emit: impl FnMut(MovementMoveRaw, MovementContext),
) -> Result<RpcDecodeResult, MovementError> {
    RpcDecodeReport::decode_raw(reader, emit).into_result()
}

struct Batch<F, const ROWS: bool, const WIRE: bool> {
    counts: RpcDecodeResult,
    emit: F,
}

impl<F: FnMut(MovementMoveRaw, MovementContext), const ROWS: bool, const WIRE: bool>
    Batch<F, ROWS, WIRE>
{
    fn run(input: &mut Cursor<'_>, emit: F) -> RpcDecodeReport {
        let mut batch = Self {
            counts: RpcDecodeResult::default(),
            emit,
        };
        let failure = batch.walk(input).err();
        RpcDecodeReport {
            counts: batch.counts,
            failure,
        }
    }

    fn unknown(&mut self, bits: u32) {
        self.counts.skipped_properties = self.counts.skipped_properties.saturating_add(1);
        self.counts.skipped_property_bits += u64::from(bits);
    }

    fn walk(&mut self, input: &mut Cursor<'_>) -> Result<(), MovementError> {
        if input.at_end() {
            return Ok(());
        }
        self.counts.error_count = input.read_bit()?.into();
        let mut ordinal = 0;
        while !input.at_end() {
            let Some((handle, width)) = input.read_packed_field_header()? else {
                self.counts.error_count += u32::from(!input.at_end());
                return Ok(());
            };
            let body = input.take(width.into())?;
            match handle {
                0 if width == 1 => self.counts.fast_forward_flags += 1,
                1 => {
                    // Capacity overflow aborts the RPC. A damaged index or member
                    // only abandons the rest of this one bounded array.
                    match self.edits(body.cursor(), ordinal) {
                        Err(MovementError::Bit(_)) => self.counts.error_count += 1,
                        result => result?,
                    }
                    ordinal += 1;
                }
                _ => self.unknown(width),
            }
        }
        self.counts.error_count += 1; // missing outer terminator
        Ok(())
    }

    fn edits(&mut self, mut input: Cursor<'_>, array_ordinal: u32) -> Result<(), MovementError> {
        let capacity = input.packed()?;
        if capacity > 256 {
            return Err(MovementError::TooManyUpdates(capacity));
        }
        self.counts.update_count = self.counts.update_count.saturating_add(capacity);
        let mut at = MovementContext {
            array_ordinal,
            ..Default::default()
        };
        while !input.at_end() {
            let (index, guid) = edit_prefix(&mut input, capacity)?;
            if index == 0 {
                self.counts.error_count += u32::from(!input.at_end());
                return Ok(());
            }
            if index > capacity {
                break;
            }
            at.update_index = index - 1;
            self.members(&mut input, at, guid)?;
            at.update_ordinal += 1;
        }
        self.counts.error_count += 1;
        Ok(())
    }

    fn members(
        &mut self,
        input: &mut Cursor<'_>,
        mut at: MovementContext,
        mut guid: u32,
    ) -> Result<(), Fault> {
        while !input.at_end() {
            let Some((handle, width)) = input.read_packed_field_header()? else {
                break;
            };
            let body = input.take(width.into())?;
            match handle {
                2 if width == 32 => guid = body.cursor().read_u32()?,
                2 => {
                    guid = 0;
                    self.counts.error_count += 1;
                }
                3 => {
                    if guid == 0 {
                        self.counts.error_count += 1;
                    } else {
                        self.counts.component_streams += 1;
                        if self.component(body.cursor(), guid, at).is_ok() {
                            self.counts.component_complete += 1;
                        } else {
                            self.counts.component_errors += 1;
                            self.counts.error_count += 1;
                        }
                    }
                    at.component_ordinal += 1;
                    // The component usually closes the edit. Leave any
                    // longer terminator or following member to the parser.
                    let mut end = input.clone();
                    if end.read_u8() == Ok(0) {
                        *input = end;
                        break;
                    }
                }
                _ => self.unknown(width),
            }
        }
        Ok(())
    }
}

/// The common leading edit has one-byte packed fields followed by a GUID.
/// Look ahead without consuming a long index or an unusual first property.
#[inline(always)]
fn edit_prefix(input: &mut Cursor<'_>, capacity: u32) -> Result<(u32, u32), Fault> {
    let mut probe = input.clone();
    if let Ok(word) = probe.read_bits(56) {
        let index = (word as u8 >> 1) as u32;
        if word & 0xffff01 == 0x400600 && (1..=capacity).contains(&index) {
            *input = probe;
            return Ok((index, (word >> 24) as u32));
        }
    }
    Ok((input.packed()?, 0))
}
