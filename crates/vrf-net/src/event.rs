#![forbid(unsafe_code)]

//! Synchronous boundary between transport and replay-specific decoding.

use crate::BunchHeader;
use vrf_base::BitSpan;
use vrf_records::{NetGuid, PartialRecord, Registry};

/// Implement this once per decode pass, or supply a higher-ranked closure.
/// Returning an error stops delivery immediately. The registry reflects the
/// event's wire position, which can precede other exports in this packet.
/// On hot paths use a small `#[inline(always)]` match that delegates to
/// helpers. Each caller then specializes to just its own event variant.
pub trait BlockSink {
    type Error;

    fn block(
        &mut self,
        event: BlockEvent<'_>,
        registry: &Registry,
    ) -> Result<BlockDecision, Self::Error>;

    /// Drop state owned by a destroyed channel, after any actor close.
    /// A dormant or failed open can leave a channel without a live actor,
    /// in which case there is no `ActorClose` event. Dormancy by itself
    /// does not retire the channel.
    fn retire_channel(&mut self, _channel_index: u32) {}
}

impl<E, F> BlockSink for F
where
    F: FnMut(BlockEvent<'_>, &Registry) -> Result<BlockDecision, E>,
{
    type Error = E;

    #[inline(always)]
    fn block(&mut self, event: BlockEvent<'_>, registry: &Registry) -> Result<BlockDecision, E> {
        self(event, registry)
    }
}

/// Feedback applies only to the event that requested it. Use `Continue`
/// on notifications. A missing function count preserves the whole RPC
/// payload. An unanswered tail counts as unpreserved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BlockDecision {
    #[default]
    Continue,
    /// Reply to a ClassNetCache content block. Zero means unresolved.
    FunctionCount(u32),
    /// Reply to a tail after a valid RepLayout terminator.
    TailDecoded {
        rpc_count: u32,
    },
    TailPreserved {
        cause: StreamFailureCause,
    },
    TailUnpreserved {
        cause: StreamFailureCause,
    },
}

/// Events are ordered within a packet and borrow scratch only until return.
/// A content block always precedes its fields, RPCs, tail and failures.
#[derive(Clone, Copy, Debug)]
pub enum BlockEvent<'a> {
    ActorOpen(&'a ActorChannelState),
    ActorClose {
        channel_index: u32,
        actor_net_guid: NetGuid,
        dormant: bool,
    },
    /// Includes zero-length and deleted blocks. Only non-deleted RPC blocks
    /// need a [BlockDecision::FunctionCount].
    ContentBlock {
        context: &'a ContentBlockContext,
        header: &'a ContentBlockHeader,
        bit_count: u32,
    },
    /// A zero-based RepLayout property handle and bounded value.
    Field {
        handle: u32,
        payload: BitSpan<'a>,
    },
    /// One ClassNetCache invocation.
    Rpc {
        handle: u32,
        payload: BitSpan<'a>,
    },
    /// Nonempty remainder after the property stream's zero handle. A sink
    /// must validate the entire tail before reporting decoded RPCs.
    RepLayoutTail {
        actor_net_guid: NetGuid,
        payload: BitSpan<'a>,
    },
    /// Whole decoded stream, including its valid prefix. For an unverified
    /// tail this borrows only the tail. For an unresolved function table
    /// this is also the raw-preservation callback.
    StreamFailure {
        failure: &'a StreamFailure,
        payload: BitSpan<'a>,
    },
    RejectedPartial(RejectedPartialFragment<'a>),
}

/// Dynamic actors carry default location, scale and velocity even if the
/// respective presence bits are clear. Static actors omit all spawn fields.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ActorChannelState {
    pub channel_index: u32,
    pub actor_net_guid: NetGuid,
    pub archetype_net_guid: NetGuid,
    pub level_guid: NetGuid,
    pub spawn_location: Option<[f64; 3]>,
    /// Pitch, yaw and roll in degrees.
    pub spawn_rotation: Option<[f32; 3]>,
    pub spawn_scale: Option<[f64; 3]>,
    pub spawn_velocity: Option<[f64; 3]>,
    /// The initial fragment's packet in the reassembled case.
    pub open_packet_id: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContentBlockContext {
    pub channel_index: u32,
    pub actor_net_guid: NetGuid,
    pub archetype_net_guid: NetGuid,
    pub initial_packet_id: i32,
    pub completion_packet_id: i32,
    /// Global zero-based completing bunch, counting every fragment.
    pub bunch_index: u64,
    /// Zero-based position inside the complete bunch, counting deletions.
    pub block_index: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContentBlockHeader {
    pub has_rep_layout: bool,
    pub is_actor: bool,
    pub is_deleted: bool,
    pub object_net_guid: NetGuid,
    pub class_net_guid: NetGuid,
    /// Distinguishes an invalid class GUID read as zero from explicit delete.
    pub has_class_net_guid: bool,
    pub outer_net_guid: NetGuid,
    pub is_stably_named: bool,
    pub delete_flags: u8,
}

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub enum StreamKind {
    RepLayout,
    Rpc,
}

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub enum StreamFailureCause {
    AbandonedTail,
    ReadError,
    UnresolvedFunctionCount,
    UnverifiedRepLayoutTail,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamFailure {
    pub kind: StreamKind,
    pub actor_net_guid: NetGuid,
    pub bit_count: u32,
    pub function_count: u32,
    pub consumed_bits: u64,
    pub remaining_bits: u64,
    pub cause: StreamFailureCause,
    pub record_handle: Option<u32>,
    pub record_offset: Option<u64>,
    pub payload_preserved: bool,
}

/// One rejected window. An overlap can first emit an old assembly and then
/// a second row with a different cause for the incoming fragment.
#[derive(Clone, Copy, Debug)]
pub struct RejectedPartialFragment<'a> {
    pub header: &'a BunchHeader,
    pub payload_kind: &'static str,
    pub reason: PartialPayloadReason,
    pub payload: BitSpan<'a>,
    /// Absent on end-of-stream finalization.
    pub rejection_packet_id: Option<i32>,
}

impl RejectedPartialFragment<'_> {
    /// Detach a row only when retaining evidence. The engine supplies the
    /// source label and checkpoint identity at its stream boundary.
    #[must_use]
    pub fn to_record(self) -> PartialRecord {
        let h = self.header;
        PartialRecord {
            source: "",
            checkpoint_id: None,
            payload_kind: self.payload_kind,
            reason: self.reason.as_str(),
            source_packet_id: h.packet_id,
            source_payload_bit_offset: h.payload_bit_offset,
            rejection_packet_id: self.rejection_packet_id,
            channel_index: h.channel_index,
            channel_sequence: h.channel_sequence,
            open: h.open,
            close: h.close,
            dormant: h.dormant,
            replication_paused: h.replication_paused,
            reliable: h.reliable,
            partial: h.partial,
            partial_initial: h.partial_initial,
            partial_final: h.partial_final,
            has_package_map_exports: h.has_package_map_exports,
            has_must_be_mapped_guids: h.has_must_be_mapped_guids,
            close_reason: h.close_reason,
            source_payload_bit_count: h.payload_bit_count,
            bit_count: self.payload.bit_len(),
            raw_bits: self.payload.to_vec(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartialPayloadReason {
    MissingInitial,
    OverlappingInitial,
    MismatchedContinuation,
    NonByteAlignedFragment,
    PayloadOverrun,
    ActiveStateLimit,
    BufferedBitsLimit,
    AllocationFailure,
    ChannelStateLimit,
    ChannelClosed,
    EndOfStream,
}

impl PartialPayloadReason {
    /// Stable spelling for the partial evidence table.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MissingInitial => "missing_initial",
            Self::OverlappingInitial => "overlapping_initial",
            Self::MismatchedContinuation => "mismatched_continuation",
            Self::NonByteAlignedFragment => "non_byte_aligned_fragment",
            Self::PayloadOverrun => "payload_overrun",
            Self::ActiveStateLimit => "active_state_limit",
            Self::BufferedBitsLimit => "buffered_bits_limit",
            Self::AllocationFailure => "allocation_failure",
            Self::ChannelStateLimit => "channel_state_limit",
            Self::ChannelClosed => "channel_closed",
            Self::EndOfStream => "end_of_stream",
        }
    }
}
