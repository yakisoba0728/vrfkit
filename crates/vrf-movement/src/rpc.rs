//! The RPC framing layers: batch -> updates array -> one update -> component
//! data stream (diagrams in the crate docs). A handle not decoded here is
//! skipped by its declared length, so an unknown field desynchronises nothing.

use vrf_bitio::BitReader;

use crate::error::MovementError;
use crate::moves::parse_movement_section;
use crate::types::{MovementContext, MovementMove, MovementMoveRaw, MovementWire, RpcDecodeResult};

/// Maximum declared capacity of one updates array.
const MAX_REMOTE_CHARACTER_UPDATES: u32 = 256;

const INPUT_MAGIC: u8 = 0xA3;
const DISCREPANCY_MAGIC: u8 = 0xA4;

/// Property handles, `pub(crate)` so the tests build payloads from the same numbers.
pub(crate) const REMOTE_CHARACTER_UPDATES_HANDLE: u32 = 1;
pub(crate) const SHOOTER_CHARACTER_NET_GUID_HANDLE: u32 = 2;
pub(crate) const COMPONENT_DATA_STREAM_HANDLE: u32 = 3;

/// Decode the full movement RPC payload, calling `emit` for each decoded move
/// rather than collecting a Vec, so the caller can push straight to the
/// Parquet writer. `reader` must be bounded to the RPC payload's exact length.
///
/// # Errors
///
/// A property header or length that does not fit the payload, or an updates
/// array declaring more than 256 entries. Other losses are counted in
/// [`RpcDecodeResult::error_count`] and [`RpcDecodeResult::skipped_properties`].
/// Moves emitted before an error stand. Use [`RpcDecodeReport::decode`]
/// to keep prefix counts after a hard failure.
pub fn decode_movement_rpc(
    reader: &mut BitReader<'_>,
    mut emit: impl FnMut(MovementMove),
) -> Result<RpcDecodeResult, MovementError> {
    decode_movement_rpc_with_context(reader, |movement, _| emit(movement))
}

/// Decode the same moves as [`decode_movement_rpc`], retaining their exact
/// array, update and component occurrence context. No move is merged or
/// reordered. Repeated indices remain separate arrivals; callers must not
/// infer final replacement semantics from emitted moves alone, since a later
/// empty or failed component need not emit a row.
///
/// `reader` must be bounded to the RPC payload's exact declared bit length.
pub fn decode_movement_rpc_with_context(
    reader: &mut BitReader<'_>,
    emit: impl FnMut(MovementMove, MovementContext),
) -> Result<RpcDecodeResult, MovementError> {
    RpcDecodeReport::decode(reader, emit).into_result()
}

/// [`decode_movement_rpc_with_context`] that also reads, instead of skipping,
/// the six wire fields a [`MovementMove`] drops, and hands them over beside
/// the move as a [`MovementMoveRaw`]. The decoded moves, their order, the
/// context and the [`RpcDecodeResult`] counters are identical to the plain
/// decode of the same bits: only the extra fields are added, so
/// `movement.parquet` and every counter stay exactly as they were.
///
/// `reader` must be bounded to the RPC payload's exact declared bit length.
pub fn decode_movement_rpc_raw(
    reader: &mut BitReader<'_>,
    emit: impl FnMut(MovementMoveRaw, MovementContext),
) -> Result<RpcDecodeResult, MovementError> {
    RpcDecodeReport::decode_raw(reader, emit).into_result()
}

/// Counts and the first outer framing error for one movement RPC. Unlike
/// a `Result`, this keeps prefix counts even if the last property is cut.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
#[must_use = "check whether the complete raw RPC must be retained"]
pub struct RpcDecodeReport {
    /// Counts through the last successful read. These include recoverable
    /// errors and moves already emitted, even on a hard framing failure.
    pub counts: RpcDecodeResult,
    /// Error that stopped decoding, in addition to [`RpcDecodeResult::error_count`].
    pub failure: Option<MovementError>,
}

impl RpcDecodeReport {
    /// Like [`decode_movement_rpc_with_context`], keeping prefix counts on
    /// error. Bound `reader` to exactly one RPC.
    pub fn decode(
        reader: &mut BitReader<'_>,
        mut emit: impl FnMut(MovementMove, MovementContext),
    ) -> Self {
        Self::read::<false>(reader, |movement, _, context| emit(movement, context))
    }

    /// Like [`decode_movement_rpc_raw`], keeping prefix counts on error.
    /// Bound `reader` to exactly one RPC.
    pub fn decode_raw(
        reader: &mut BitReader<'_>,
        mut emit: impl FnMut(MovementMoveRaw, MovementContext),
    ) -> Self {
        Self::read::<true>(reader, |movement, wire, context| {
            emit(MovementMoveRaw { movement, wire }, context);
        })
    }

    /// Whether errors or unknown properties require keeping the original bits.
    #[must_use]
    pub fn requires_raw(&self) -> bool {
        self.failure.is_some()
            || self.counts.error_count != 0
            || self.counts.skipped_properties != 0
    }

    fn read<const RAW: bool>(
        reader: &mut BitReader<'_>,
        emit: impl FnMut(MovementMove, MovementWire, MovementContext),
    ) -> Self {
        let mut counts = RpcDecodeResult::default();
        let failure = decode_rpc::<RAW>(reader, &mut counts, emit).err();
        Self { counts, failure }
    }

    fn into_result(self) -> Result<RpcDecodeResult, MovementError> {
        self.failure.map_or(Ok(self.counts), Err)
    }
}

fn decode_rpc<const RAW: bool>(
    reader: &mut BitReader<'_>,
    result: &mut RpcDecodeResult,
    mut emit: impl FnMut(MovementMove, MovementWire, MovementContext),
) -> Result<(), MovementError> {
    // A set prefix is outside the observed format. Keep the batch raw.
    if reader.at_end() {
        return Ok(());
    }
    result.error_count = u32::from(reader.read_bit()?);

    let mut array_ordinal = 0;
    loop {
        if reader.at_end() {
            // A property ending on the RPC boundary is still missing its
            // zero handle. Keep the decoded prefix and retain the raw RPC.
            result.error_count += 1;
            break;
        }
        let Some((handle, payload_bits)) = reader.read_packed_field_header()? else {
            result.error_count += u32::from(!reader.at_end());
            break;
        };

        if handle != REMOTE_CHARACTER_UPDATES_HANDLE {
            if handle == 0 && payload_bits == 1 {
                reader.skip_bits(1)?;
                result.fast_forward_flags += 1;
            } else {
                skip_property(reader, payload_bits, result)?;
            }
            continue;
        }

        let mut sub = reader.sub_reader(u64::from(payload_bits))?;
        match decode_updates_array::<RAW>(&mut sub, array_ordinal, result, &mut emit) {
            // A cut capacity or index read: the array's own window bounds the
            // loss, so it is counted and the next property still decodes.
            Err(MovementError::Bit(_)) => result.error_count += 1,
            outcome => outcome?,
        }
        array_ordinal += 1;
    }

    Ok(())
}

fn skip_property(
    reader: &mut BitReader<'_>,
    payload_bits: u32,
    result: &mut RpcDecodeResult,
) -> Result<(), MovementError> {
    reader.skip_bits(u64::from(payload_bits))?;
    result.skipped_properties = result.skipped_properties.saturating_add(1);
    result.skipped_property_bits += u64::from(payload_bits);
    Ok(())
}

/// The common update prefix fits in one unaligned load: a one-byte array
/// index, one-byte GUID handle, one-byte bit count and the u32 GUID itself.
/// A terminator, a long IntPacked or a different leading field leaves the
/// cursor untouched for the ordinary field loop, including its error paths.
#[inline]
pub(crate) fn update_prefix(reader: &mut BitReader<'_>, capacity: u32) -> Option<(u32, u32)> {
    const GUID_HEADER: u16 = u16::from_le_bytes([
        ((SHOOTER_CHARACTER_NET_GUID_HANDLE + 1) << 1) as u8,
        32 << 1,
    ]);
    let mut probe = reader.clone();
    let bits = probe.read_bits(56).ok()?;
    let first = bits as u8;
    let index = u32::from(first >> 1);
    if index == 0 || index > capacity || first & 1 != 0 || (bits >> 8) as u16 != GUID_HEADER {
        return None;
    }
    *reader = probe;
    Some((index, (bits >> 24) as u32))
}

fn decode_updates_array<const RAW: bool>(
    reader: &mut BitReader<'_>,
    array_ordinal: u32,
    result: &mut RpcDecodeResult,
    emit: &mut impl FnMut(MovementMove, MovementWire, MovementContext),
) -> Result<(), MovementError> {
    let update_count = reader.read_int_packed()?;
    if update_count > MAX_REMOTE_CHARACTER_UPDATES {
        return Err(MovementError::TooManyUpdates(update_count));
    }
    result.update_count = result.update_count.saturating_add(update_count);

    let mut update_ordinal = 0;
    loop {
        // Capacity is not the number of changed elements: only a zero index
        // ends a sparse array cleanly, even when no elements changed.
        if reader.at_end() {
            result.error_count += 1;
            break;
        }
        let (encoded_index, shooter_guid) = match update_prefix(reader, update_count) {
            Some((index, guid)) => (index, Some(guid)),
            None => (reader.read_int_packed()?, None),
        };
        if encoded_index == 0 {
            // Even one extra byte is outside the measured array format.
            if !reader.at_end() {
                result.error_count += 1;
            }
            break;
        }

        // An index (`encoded_index - 1`) past the declared count, or a failed
        // framing read (a handle, a length, or a field longer than the window),
        // after which the next index cannot be located: the rest is lost, counted.
        let context = MovementContext {
            array_ordinal,
            update_ordinal,
            update_index: encoded_index - 1,
            component_ordinal: 0,
            move_index: 0,
        };
        if encoded_index > update_count
            || decode_single_update::<RAW>(reader, shooter_guid, context, result, emit).is_err()
        {
            result.error_count += 1;
            break;
        }
        update_ordinal += 1;
    }

    Ok(())
}

fn decode_single_update<const RAW: bool>(
    reader: &mut BitReader<'_>,
    mut shooter_guid: Option<u32>,
    mut context: MovementContext,
    result: &mut RpcDecodeResult,
    emit: &mut impl FnMut(MovementMove, MovementWire, MovementContext),
) -> Result<(), MovementError> {
    while !reader.at_end() {
        let Some((handle, payload_bits)) = reader.read_packed_field_header()? else {
            break;
        };

        match handle {
            SHOOTER_CHARACTER_NET_GUID_HANDLE => {
                let mut sub = reader.sub_reader(u64::from(payload_bits))?;
                if payload_bits == 32 {
                    shooter_guid = Some(sub.read_u32()?);
                } else {
                    // Not a u32. The field is consumed, so the framing
                    // survives, but the update has no character to attribute
                    // later moves to, even if an earlier occurrence was
                    // valid: a loss, not "no moves".
                    shooter_guid = None;
                    result.error_count += 1;
                }
            }
            COMPONENT_DATA_STREAM_HANDLE => {
                // `reader` is past the whole stream before it is decoded, so a
                // failure inside it cannot misplace the next handle.
                let mut stream = reader.sub_reader(u64::from(payload_bits))?;
                if let Some(guid) = shooter_guid.filter(|guid| *guid != 0) {
                    attempt_component::<RAW>(&mut stream, guid, context, result, emit);
                } else {
                    // Handle 2 can be missing, null (the no-object marker)
                    // or malformed (counted separately). Do not reuse a
                    // previous GUID or apply one arriving later.
                    result.error_count += 1;
                }
                context.component_ordinal += 1;
            }
            _ => skip_property(reader, payload_bits, result)?,
        }
    }

    Ok(())
}

/// Decode one attributed component stream, numbering its moves from
/// `context.move_index`. Every attempt counts as complete or as an error.
#[inline]
fn attempt_component<const RAW: bool>(
    stream: &mut BitReader<'_>,
    shooter_guid: u32,
    mut context: MovementContext,
    result: &mut RpcDecodeResult,
    emit: &mut impl FnMut(MovementMove, MovementWire, MovementContext),
) {
    let mut component_emit = |movement, wire| {
        emit(movement, wire, context);
        context.move_index += 1;
    };
    result.component_streams += 1;
    if decode_component_data_stream::<RAW>(stream, shooter_guid, result, &mut component_emit)
        .is_ok()
    {
        result.component_complete += 1;
    } else {
        result.error_count += 1;
        result.component_errors += 1;
    }
}

/// An envelope whose logical payload is movement, an absolute input end bit
/// and the component headers; an empty one holds none of them.
fn decode_component_data_stream<const RAW: bool>(
    reader: &mut BitReader<'_>,
    shooter_guid: u32,
    result: &mut RpcDecodeResult,
    emit: &mut impl FnMut(MovementMove, MovementWire),
) -> Result<(), MovementError> {
    let mut components = read_envelope(reader, result)?;
    if components.at_end() {
        result.component_empty += 1;
        return Ok(());
    }
    parse_movement_section::<RAW>(&mut components, shooter_guid, result, emit)?;
    read_component_footer(components, result)
}

/// Native byte array: a signed 32-bit byte count, exactly that many payload
/// bytes and one unused-bit-count byte. Returns the logical payload, without
/// the high unused bits: empty only for a zero byte count.
#[inline(always)]
fn read_envelope<'a>(
    reader: &mut BitReader<'a>,
    result: &mut RpcDecodeResult,
) -> Result<BitReader<'a>, MovementError> {
    if reader.bits_remaining() < 32 {
        return Err(MovementError::TruncatedComponentHeader {
            available_bits: reader.bits_remaining(),
        });
    }
    let count = reader.read_i32()?;
    if count < 0 {
        return Err(MovementError::NegativeComponentByteCount { count });
    }
    let byte_count = count as u32;
    let payload_bits = u64::from(byte_count) * 8;
    if reader.bits_remaining() != payload_bits + 8 {
        return Err(MovementError::ComponentLengthMismatch {
            byte_count,
            available_bits: reader.bits_remaining(),
        });
    }
    let mut payload = reader.sub_reader(payload_bits)?;
    let unused_bits = reader.read_u8()?;
    if unused_bits > 7 || (byte_count == 0 && unused_bits != 0) {
        return Err(MovementError::InvalidUnusedBitCount {
            byte_count,
            unused_bits,
        });
    }
    result.component_envelopes += 1;
    result.component_payload_bytes += u64::from(byte_count);
    result.component_unused_bits += u64::from(unused_bits);
    Ok(payload.sub_reader(payload_bits - u64::from(unused_bits))?)
}

/// What follows the movement section: the absolute input end bit, the input
/// header and an optional discrepancy header, with nothing left over.
#[inline]
fn read_component_footer(
    components: BitReader<'_>,
    result: &mut RpcDecodeResult,
) -> Result<(), MovementError> {
    // Exact empty input and discrepancy components occupy the last 32 bits.
    // Check all bits, including the absolute boundary. On any discrepancy
    // leave the reader alone so the ordinary checks report the precise loss.
    if components.bits_remaining() == 32 {
        let footer = components.clone().read_u32()?;
        let headers = u16::from_le_bytes([INPUT_MAGIC, DISCREPANCY_MAGIC]);
        if u64::from(footer as u16) == components.position() + 24
            && (footer >> 16) as u16 == headers
        {
            result.component_input_headers += 1;
            result.component_discrepancy_headers += 1;
            return Ok(());
        }
    }
    read_variable_footer(components, result)
}

// Keep the variable-length and diagnostic paths out of the per-move fast path.
#[inline(never)]
fn read_variable_footer(
    mut components: BitReader<'_>,
    result: &mut RpcDecodeResult,
) -> Result<(), MovementError> {
    let end_bit = components.read_u16()?;
    let minimum = components.position() + 8;
    if u64::from(end_bit) < minimum || u64::from(end_bit) > components.len_bits() {
        return Err(MovementError::InvalidInputBoundary {
            end_bit,
            minimum,
            payload_bits: components.len_bits(),
        });
    }
    let mut input = components.sub_reader(u64::from(end_bit) - components.position())?;
    read_component_header(&mut input, INPUT_MAGIC, "input")?;
    result.component_input_headers += 1;
    require_component_end(&input, "input")?;
    if !components.at_end() {
        read_component_header(&mut components, DISCREPANCY_MAGIC, "discrepancy")?;
        result.component_discrepancy_headers += 1;
    }
    require_component_end(&components, "discrepancy")
}

#[inline]
fn read_component_header(
    reader: &mut BitReader<'_>,
    expected: u8,
    component: &'static str,
) -> Result<(), MovementError> {
    let actual = reader.read_u8()?;
    if actual != expected {
        return Err(MovementError::UnknownComponentMagic { component, actual });
    }
    Ok(())
}

#[inline]
fn require_component_end(
    reader: &BitReader<'_>,
    component: &'static str,
) -> Result<(), MovementError> {
    if !reader.at_end() {
        return Err(MovementError::UnparsedComponentBody {
            component,
            remaining_bits: reader.bits_remaining(),
        });
    }
    Ok(())
}
