#![forbid(unsafe_code)]

//! One reusable packet sink per stream. The transport supplies bounded bit
//! windows and a live registry. Only detached rows survive a block callback.

mod actors;
mod arrays;
mod effects;
mod names;
mod paths;
mod plans;
mod rpc;
mod rpc_arrays;
mod tails;

pub use rpc::may_follow_rpc_params;

use crate::{
    CheckpointMetadata, DecodeStats, FailureAggregate, Fault, MovementMode, PlayerIdentity,
    ReadOptions, ReplayRecords, Routes,
};
use names::{Names, Pool, Raw};
use paths::{Binding, Resolver};
use plans::{Plans, PlayerField};
use std::sync::Arc;
use vrf_base::BitSpan;
use vrf_data::{BuildId, Catalog, Scope};
use vrf_decode::{Capture, apply_overlay_resolved, validate_overlay_resolved};
use vrf_net::{
    BlockDecision, BlockEvent, BlockSink, ContentBlockContext, ContentBlockHeader, FrameError,
};
use vrf_records::{
    ActorRecord, CheckpointBlockRecord, FieldRecord, FieldValue, FxHashMap, MovementProvenance,
    MovementRecord, MovementWire, PartialRecord, Registry, SchemaError,
};

const PACKET_LIMIT: usize = 64 << 20;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Records,
    Tables,
    Diagnostics(bool),
    Framing,
}

impl Mode {
    pub fn rows(self) -> bool {
        matches!(self, Self::Records | Self::Tables)
    }
}

#[derive(Default)]
pub(crate) struct Buffers {
    pub fields: Vec<FieldRecord>,
    pub actors: Vec<ActorRecord>,
    pub movement: Vec<MovementRecord>,
    pub partials: Vec<PartialRecord>,
    pub blocks: Vec<CheckpointBlockRecord>,
    pub capture: Option<Capture>,
    moves: u64,
    provenance: Vec<MovementProvenance>,
    wire: Vec<MovementWire>,
    movement_mode: MovementMode,
    pool: Pool,
}

impl Buffers {
    fn reset(&mut self) {
        self.pool.recycle(&mut self.fields);
        self.actors.clear();
        self.movement.clear();
        self.provenance.clear();
        self.wire.clear();
        self.partials.clear();
        self.blocks.clear();
        self.moves = 0;
        if let Some(capture) = &mut self.capture {
            capture.clear_packet();
        }
    }

    pub fn end_block(&mut self, registry: &Registry) {
        if let Some(capture) = &mut self.capture {
            capture.block(registry, &self.fields);
        }
    }

    pub fn records<'a>(&'a self, registry: &'a Registry) -> ReplayRecords<'a> {
        ReplayRecords {
            schema: registry.packet_schema(),
            fields: &self.fields,
            wire_routes: self.capture.as_ref().map_or(Routes::NONE, Capture::routes),
            wire_values: self.capture.as_ref().and_then(Capture::captured),
            movement_count: self.moves,
            movement: &self.movement,
            movement_provenance: &self.provenance,
            movement_wire: (self.movement_mode == MovementMode::RowsWithWire).then_some(&self.wire),
            actors: &self.actors,
            partials: &self.partials,
        }
    }
}

#[derive(Default)]
struct Field {
    handle: u32,
    name: Option<Arc<str>>,
    crc: Option<u32>,
    bits: u32,
    raw: Option<Raw>,
    value: FieldValue,
}

#[derive(Default)]
struct Stamp {
    time_ms: u32,
    packet: u32,
    channel: u32,
    actor: u32,
    object: Option<u32>,
    context: Option<ContentBlockContext>,
    rpc_index: u32,
}

pub(crate) struct Decoder<'a> {
    pub mode: Mode,
    pub checkpoint: Option<&'a CheckpointMetadata>,
    pub stats: DecodeStats,
    pub moves: u64,
    pub partials: u64,
    pub buffers: Buffers,
    pub failures: Option<FailureAggregate>,
    pub lines: Vec<String>,
    pub players: FxHashMap<u32, PlayerIdentity>,
    field_offset: u64,
    packet_bytes: usize,
    refusal: Option<SchemaError>,
    stamp: Stamp,
    catalog: Catalog,
    binding: Binding,
    pending_layout: Option<(ContentBlockContext, ContentBlockHeader)>,
    resolver: Resolver,
    plans: Plans,
    names: Names,
    arrays: arrays::Scratch,
    effects: effects::Effects,
    movement_declaration: Option<((u64, u64), bool)>,
}

impl<'a> Decoder<'a> {
    pub fn new(
        build: BuildId,
        options: ReadOptions,
        mode: Mode,
        checkpoint: Option<&'a CheckpointMetadata>,
        field_offset: u64,
    ) -> Self {
        let scope = if checkpoint.is_some() {
            Scope::Checkpoint
        } else {
            Scope::Main
        };
        let movement_mode = match mode {
            Mode::Records => options.movement(),
            Mode::Tables if checkpoint.is_none() => MovementMode::Rows,
            _ => MovementMode::Counts,
        };
        let capture = (mode == Mode::Records && !options.routes().is_empty())
            .then(|| Capture::new(build, scope, options.routes()));
        let failures = if let Mode::Diagnostics(payloads) = mode {
            Some(FailureAggregate::new(payloads))
        } else {
            None
        };
        Self {
            mode,
            checkpoint,
            field_offset,
            failures,
            stats: DecodeStats::default(),
            moves: 0,
            partials: 0,
            buffers: Buffers {
                movement_mode,
                capture,
                ..Default::default()
            },
            lines: Vec::new(),
            players: FxHashMap::default(),
            packet_bytes: 0,
            refusal: None,
            stamp: Stamp::default(),
            catalog: Catalog::new(build, scope),
            binding: Binding {
                path: Arc::from(""),
                index: None,
                source: "",
                functions: 0,
                width_source: "",
            },
            pending_layout: None,
            resolver: Resolver::default(),
            plans: Plans::default(),
            names: Names::default(),
            arrays: arrays::Scratch::default(),
            effects: effects::Effects::default(),
            movement_declaration: None,
        }
    }

    pub fn begin(&mut self, time_ms: u32, packet: u32) {
        if self.mode.rows() {
            self.buffers.reset();
        }
        self.stamp.time_ms = time_ms;
        self.stamp.packet = packet;
        self.stamp.rpc_index = 0;
        self.packet_bytes = 0;
    }

    fn property(&mut self, registry: &Registry, handle: u32, payload: BitSpan<'_>) {
        let plan = self.plans.property(
            &mut self.names,
            self.catalog,
            registry,
            &self.binding,
            handle,
        );
        let bits = payload.bit_len() as u32;
        if !self.mode.rows() && plan.children.is_none() {
            validate_overlay_resolved(
                plan.overlay,
                &self.binding.path,
                plan.name.as_deref(),
                payload.cursor(),
                bits,
                &mut self.stats.overlay,
            );
            self.stats.fields_emitted += 1;
            return;
        }
        let raw = self.buffers.pool.copy(payload);
        if let (Some(expansion), Some(parent), Some(bytes)) =
            (plan.children, plan.name.as_deref(), raw.as_deref())
        {
            self.expand(registry, expansion, handle, parent, bytes, bits);
        }
        let value = apply_overlay_resolved(
            plan.overlay,
            &self.binding.path,
            plan.name.as_deref(),
            raw.as_deref(),
            bits,
            &mut self.stats.overlay,
        )
        .unwrap_or_default();
        if self.checkpoint.is_none() && self.mode.rows() {
            if let Some(player) = plan.player {
                self.identity(player, &value);
            }
        }
        self.emit(|_| Field {
            handle,
            name: plan.name,
            crc: plan.crc,
            bits,
            raw,
            value,
        });
    }

    fn identity(&mut self, key: PlayerField, value: &FieldValue) {
        let identity = self.players.entry(self.stamp.actor).or_default();
        match (key, value) {
            (PlayerField::Subject, FieldValue::Str(text)) => {
                identity.subject = Some(text.clone());
            }
            (PlayerField::Body, FieldValue::I64(number)) => {
                if let Ok(id @ 1..) = u32::try_from(*number) {
                    let bodies = &mut identity.character_net_guids;
                    bodies.retain(|&previous| previous != id);
                    bodies.push(id);
                }
            }
            _ => {}
        }
    }

    /// All physical field rows, including children and fallback payloads,
    /// receive their provenance at this single point. A resource refusal
    /// prevents exposing a partially built packet.
    #[inline]
    fn emit(&mut self, make: impl FnOnce(&mut Names) -> Field) {
        self.stats.fields_emitted += 1;
        if !self.mode.rows() || self.refusal.is_some() {
            return;
        }
        let field = make(&mut self.names);
        let row = FieldRecord {
            time_ms: self.stamp.time_ms,
            packet_id: self.stamp.packet,
            channel_index: self.stamp.channel,
            actor_net_guid: self.stamp.actor,
            object_net_guid: self.stamp.object,
            group_path: self.binding.path.clone(),
            handle: field.handle,
            field_name: field.name,
            compatible_checksum: field.crc,
            bit_count: field.bits,
            raw_bits: field.raw,
            value: field.value,
        };
        let requested = self
            .packet_bytes
            .saturating_add(size_of::<FieldRecord>())
            .saturating_add(row.variable_bytes());
        if requested > PACKET_LIMIT {
            self.refusal = Some(SchemaError::ResourceLimit {
                resource: "packet field bytes",
                requested,
                limit: PACKET_LIMIT,
            });
            return;
        }
        self.packet_bytes = requested;
        self.buffers.fields.push(row);
        if let Some(block) = self.buffers.blocks.last_mut() {
            block.field_row_count += 1;
        }
    }
}

/// Constant specialization eliminates overlay, memo and row work in the
/// network-only pass. Keep the dispatch small for the transport's hot loop.
pub(crate) struct Packet<'a, 's, const FRAMING: bool>(pub &'a mut Decoder<'s>);

impl<const FRAMING: bool> BlockSink for Packet<'_, '_, FRAMING> {
    type Error = Fault;

    #[inline(always)]
    fn block(
        &mut self,
        event: BlockEvent<'_>,
        registry: &Registry,
    ) -> Result<BlockDecision, Fault> {
        let d = &mut self.0;
        let mut reply = BlockDecision::Continue;
        match event {
            BlockEvent::ActorOpen(open) => d.open(registry, open),
            BlockEvent::ActorClose {
                channel_index,
                actor_net_guid,
                dormant,
            } => {
                d.close(registry, channel_index, actor_net_guid.0, dormant);
            }
            BlockEvent::ContentBlock {
                context, header, ..
            } => {
                reply = d.start_block::<FRAMING>(registry, context, header)?;
            }
            BlockEvent::Field { handle, payload } if !FRAMING => {
                d.property(registry, handle, payload)
            }
            BlockEvent::Rpc { handle, payload } if !FRAMING => d.rpc(registry, handle, payload),
            BlockEvent::RepLayoutTail { payload, .. } => {
                reply = d.tail::<FRAMING>(registry, payload);
            }
            BlockEvent::StreamFailure { failure, payload } => {
                d.failure::<FRAMING>(registry, failure, payload);
            }
            BlockEvent::RejectedPartial(fragment) if !FRAMING => {
                d.partials += 1;
                if d.mode.rows() {
                    let mut row = fragment.to_record();
                    if let Some(cp) = d.checkpoint {
                        row.source = "checkpoint";
                        row.checkpoint_id = Some(cp.identity.checkpoint_id.clone());
                    } else {
                        row.source = "main";
                    }
                    d.buffers.partials.push(row);
                }
            }
            _ => {}
        }
        if !FRAMING {
            if let Some(error) = d.refusal.take() {
                return Err(FrameError::Schema(error).into());
            }
        }
        Ok(reply)
    }
}
