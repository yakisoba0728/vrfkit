//! Decoder for the VALORANT remote-character-movement RPC
//! (`ReplaysClientReceiveRemoteCharacterUpdatesSingleArrayNoAutonomous`): a
//! batch of per-character updates, each carrying a `ComponentDataStream` of
//! movement "moves" (position, rotation, velocity). Unknown component bodies
//! count as errors so the caller can retain the complete raw RPC.
//!
//! # Wire format
//!
//! The RPC and each update are property loops: `encodedHandle : IntPacked`
//! (0 -> break, handle = encodedHandle - 1), `payloadBits : IntPacked`, then
//! that many payload bits. Unknown handles are skipped by length and counted
//! separately from the one-bit fast-forward flag. Preserve the original batch
//! when either the error count or the skipped property count is nonzero,
//! or on a hard framing failure. [`RpcDecodeReport`] tracks all three.
//!
//! ```text
//! RPC:
//!   firstBit          : 1 bit (0 in every RPC seen, 1 counted as an error); none -> empty
//!   properties        : optional handle 0 = bIsReplayFastForwardImportant
//!                       handle 1 = RemoteCharacterUpdates array
//!
//! RemoteCharacterUpdates array:
//!   updateCount       : IntPacked
//!   loop:
//!     encodedIndex    : IntPacked  (0 -> break)
//!     index = encodedIndex - 1
//!     update = RemoteCharacterUpdate (below)
//!   (no data after the zero index)
//!
//! RemoteCharacterUpdate:
//!   properties        : handle 2 = ShooterCharacterNetGuidValue (u32)
//!                       handle 3 = ComponentDataStream
//!
//! ComponentDataStream:
//!   byteCount         : i32 (nonnegative)
//!   payload           : exactly byteCount bytes
//!   unusedBits        : u8 (0..7; must be 0 for an empty payload)
//!   (nothing may follow; the payload's final unusedBits are outside its bit window)
//!
//! ComponentPayload (nonempty, byteCount*8 - unusedBits logical bits):
//!   MovementSection
//!   inputEndBit       : u16 (absolute bit position within ComponentPayload)
//!   inputHeader       : u8 (0xA3)
//!   inputBody         : through inputEndBit (only empty bodies are decoded)
//!   discrepancyHeader : u8 (0xA4), only when logical bits remain
//!   discrepancyBody   : through payload end (only empty bodies are decoded)
//!
//! MovementSection:
//!   magic             : u8 (must be 0x52)
//!   loop:
//!     marker          : 3 bits (0 -> break; else 1 to 7, wrapping to 1)
//!     MovementMove
//!   (the zero marker is required even when few bits remain)
//!
//! MovementMove:
//!   header            : 25 bits packed:
//!     [0]      moveType (bool: 0=variant0, 1=variant1)
//!     [1..9]   rotationYawMultiplier (u8)
//!     [9..17]  movementState (u8)
//!     [17..25] unusedByte (u8)
//!   rotationInput     : 3 x u16, in stream order (see MovementWire)
//!   timestamp         : VLQ (u32)
//!   position          : QuantizedVector (scaleFactor=100)
//!   hasOptionalByte   : 1 bit
//!     [if true] optionalByte : u8
//!   flagAndPackedAngles : 33 bits
//!     [0]      flag48 (bool)
//!     [1..33]  packedAngles: pitch=[0..16], yaw=[16..32]
//!   IF moveType == 1 (variant 1):
//!     variant1Flag    : 1 bit
//!     velocity        : QuantizedVector (scaleFactor=10)
//!   ELSE (variant 0, covered by synthetic tests):
//!     flagAndAngles   : 33 bits
//!       [0]      hasExternalCharacterRef
//!       [1..33]  variant0PackedAngles (u32)
//!     (if hasExternalCharacterRef -> error, not decoded)
//!   errorSentinel     : 1 bit  (must be false)
//! ```
//!
//! [`vrf_bitio::BitReader::read_quantized_vector`] reads each QuantizedVector.
//!
//! # Error policy
//!
//! An unknown header/body or invalid boundary increments `error_count` and
//! `component_errors`; moves decoded before it stay emitted, so the caller must
//! keep the complete RPC when errors are reported. Unused high bits are excluded
//! by their declared count without assuming they are zero. The outer RPC length
//! bounds reads; no move-count or payload-byte limit is imposed here. Envelope
//! evidence and method: `docs/NATIVE_MOVEMENT_COMPONENTS.md`.
//!
//! No Cargo features: every layer is needed to locate the bits of the next.

#![forbid(unsafe_code)]

mod error;
mod moves;
mod rpc;
mod types;

pub use error::MovementError;
pub use rpc::{
    RpcDecodeReport, decode_movement_rpc, decode_movement_rpc_raw, decode_movement_rpc_with_context,
};
pub use types::{MovementContext, MovementMove, MovementMoveRaw, MovementWire, RpcDecodeResult};

#[cfg(test)]
mod tests;

#[cfg(test)]
mod boundary_tests;
