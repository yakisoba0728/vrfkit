//! The `vrf-net` callbacks: `FieldSink` takes replicated properties and RPCs,
//! `ReplicationSink` actor lifecycle, content-block framing and the failure
//! paths. Every retained field row goes through `ExportSink::push_field`,
//! so the six block-context columns are stamped in exactly one place.

use std::sync::Arc;

use smallvec::SmallVec;
use vrf_bitio::BitReader;
use vrf_decode::apply_overlay_resolved;
use vrf_decode::cnc::{CncRpc, decode_cnc_reader};
use vrf_export::{
    ActorRecord, CheckpointBlockRecord, FieldValue, MovementProvenance, MovementRecord,
    MovementSource, PartialRecord, UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME,
};
use vrf_movement::RpcDecodeReport;
use vrf_net::content::ContentBlockHeader;
use vrf_net::field::FieldSink;
use vrf_net::pipeline::{
    ActorChannelState, ContentBlockContext, PartialPayloadReason, RejectedPartialFragment,
    RepLayoutTailOutcome, ReplicationSink, StreamFailure, StreamFailureCause,
};
use vrf_net::types::{FVector, NetworkGuid};

use super::blobs::{FieldRoute, PlayerField};
use super::field_names::FieldPlan;
use super::intern::push_u32;
use super::paths::{channel_archetype, retire_channel_archetype, set_channel_archetype};
use super::rpc::copy_raw_bits;
use super::{ExportSink, FieldValues, MovementCapture, SinkMode};
use crate::wire::{
    ABILITIES_AND_BUFFS_COMPONENT, CHAINED_CNC_H1_FIELD_NAME, GameplayEffectSource, Route,
    UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME,
};

/// The RPC whose payload is a movement batch rather than a parameter list.
const MOVEMENT_RPC: &str = "ReplaysClientReceiveRemoteCharacterUpdatesSingleArrayNoAutonomous";
const MOVEMENT_PARAMS: &str = concat!(
    "/Script/ShooterGame.ReplayPlayerController:",
    "ReplaysClientReceiveRemoteCharacterUpdatesSingleArrayNoAutonomous"
);

/// An exported parameter name can change while retaining the same handle.
/// The measured type has six slots with up to four populated declarations.
/// The fast-forward flag need not have appeared yet.
fn movement_params_match(group: &vrf_schema::NetFieldExportGroup) -> bool {
    let matches = |handle, name: &str, checksum| {
        group
            .get_field(handle)
            .is_some_and(|field| field.name == name && field.compatible_checksum == checksum)
    };
    group.len() == 6
        && (group.get_field(0).is_none()
            || matches(0, "bIsReplayFastForwardImportant", 3_506_147_445))
        && matches(1, "RemoteCharacterUpdates", 3_517_287_995)
        && matches(2, "ShooterCharacterNetGuidValue", 1_346_155_746)
        && matches(3, "ComponentDataStream", 639_077_222)
        && group.get_field(4).is_none()
        && group.get_field(5).is_none()
}

impl ExportSink<'_> {
    fn record_checkpoint_block(
        &mut self,
        channel_index: u32,
        actor_net_guid: NetworkGuid,
        header: &ContentBlockHeader,
        function_count: u32,
        resolved: bool,
    ) {
        let Some((checkpoint, field_offset, block_offset)) = self.checkpoint_block_scope.clone()
        else {
            return;
        };
        let cache = &*self.cache;
        // The cache's own `Arc`s: a reference count a row, no `String` clone.
        let (actor_archetype_outer_path, actor_archetype_path) = if header.is_actor {
            channel_archetype(self.channel_state, channel_index, actor_net_guid)
                .filter(|guid| guid.is_valid())
                .map_or((None, None), |guid| {
                    (
                        cache.get_outer_path_arc(guid.0),
                        cache.get_path_arc_by_guid(guid.0),
                    )
                })
        } else {
            (None, None)
        };
        let guid_path = |guid: u32| cache.get_path_arc_by_guid(guid);
        let object_guid = (!header.is_actor).then_some(header.object_net_guid.0);
        let block_index = block_offset + self.records.checkpoint_blocks.len() as u32;
        let field_row_start = field_offset + self.records.fields.len() as u64;
        self.records.checkpoint_blocks.push(CheckpointBlockRecord {
            checkpoint,
            block_index,
            time_ms: self.time_ms,
            packet_id: self.packet_id,
            channel_index,
            actor_net_guid: actor_net_guid.0,
            object_net_guid: object_guid,
            class_net_guid: header.has_class_net_guid.then_some(header.class_net_guid.0),
            outer_net_guid: Some(header.outer_net_guid.0),
            has_rep_layout: header.has_rep_layout,
            is_actor: header.is_actor,
            is_deleted: header.is_deleted,
            is_stably_named: header.is_stably_named,
            delete_flags: header.delete_flags,
            resolved_group_path: if resolved {
                Arc::clone(&self.current_group_path)
            } else {
                Arc::from("<not-resolved:deleted>")
            },
            group_resolution_source: if resolved {
                self.current_group_resolution_source
            } else {
                "not_resolved_deleted"
            },
            group_declared: resolved
                && super::paths::declared_index(cache, &self.current_group_path).is_some(),
            resolution_memo_hit: resolved && self.current_resolution_memo_hit,
            function_count,
            function_count_source: if resolved {
                self.current_function_count_source
            } else {
                "not_applicable_deleted"
            },
            actor_archetype_path,
            actor_archetype_outer_path,
            actor_guid_path: guid_path(actor_net_guid.0),
            class_guid_path: header
                .has_class_net_guid
                .then(|| guid_path(header.class_net_guid.0))
                .flatten(),
            object_guid_path: object_guid.and_then(guid_path),
            object_outer_path: object_guid.and_then(|guid| cache.get_outer_path_arc(guid)),
            field_row_start,
            field_row_count: 0,
        });
    }

    /// The current group's name, `compatible_checksum` and additive-pass route
    /// for `handle`, from one schema walk (the checksum feeds the overlay's
    /// last-resort lookup; asking separately would double the hottest loop's
    /// cost). The name is interned.
    fn resolve_field_info(&mut self, handle: u32) -> FieldPlan {
        let Self {
            cache,
            channel_state,
            current_group_path,
            ..
        } = self;
        let entry = channel_state.field_names.group(cache, current_group_path);
        let declared = entry
            .group_index()
            .and_then(|i| cache.groups().get(i))
            .and_then(|group| group.get_field(handle))
            .map(|field| (field.name.as_str(), field.compatible_checksum));
        // Groups declared without field names (e.g. `MagazineAmmo`) fall back to
        // the overlay's handle table, or the row stays unnamed though typed.
        entry.field(&mut channel_state.names, handle, declared)
    }
}

impl FieldSink for ExportSink<'_> {
    fn on_field(&mut self, handle: u32, bit_count: u32, reader: BitReader<'_>) {
        if self.mode == SinkMode::Framing {
            return;
        }
        let FieldPlan {
            name: field_name,
            checksum: field_checksum,
            route,
            overlay,
        } = self.resolve_field_info(handle);
        // A plain property has no other consumer, including player tracking.
        if !self.mode.retain_rows() && route == FieldRoute::PLAIN {
            self.stats.check_plain_field(
                overlay,
                &self.current_group_path,
                field_name.as_deref(),
                reader,
                bit_count,
            );
            return;
        }
        let raw_bits = copy_raw_bits(reader, bit_count);

        // A routed parent still keeps its own row and original payload.
        if let (Some(expansion), Some(name), Some(raw)) =
            (route.expansion, field_name.as_deref(), raw_bits.as_deref())
        {
            self.expand_field(handle, name, expansion, raw, bit_count);
        }

        let (value_i64, value_f64, value_bool, value_str) = apply_overlay_resolved(
            overlay,
            &self.current_group_path,
            field_name.as_deref(),
            raw_bits.as_deref(),
            bit_count,
            &mut self.stats.overlay,
        )
        .map(|result| result.into_columns())
        .unwrap_or_default();

        self.record_player_field(route.player, value_str.as_deref(), value_i64);

        self.push_field(|_| FieldValues {
            handle,
            field_name,
            compatible_checksum: field_checksum,
            bit_count,
            raw_bits,
            value: FieldValue::from_columns((value_i64, value_f64, value_bool, value_str)),
        });
    }

    fn on_rpc(&mut self, handle: u32, bit_count: u32, reader: BitReader<'_>) {
        if self.mode == SinkMode::Framing {
            return;
        }
        let rpc_index = self.next_rpc_index;
        if self.records.movement_capture != MovementCapture::Rows {
            self.next_rpc_index += 1;
        }
        let FieldPlan {
            name: field_name,
            checksum,
            ..
        } = self.resolve_field_info(handle);

        let call = self
            .records
            .wire
            .as_ref()
            .and_then(|wire| {
                wire.capture_call(
                    &self.current_group_path,
                    handle,
                    field_name.as_deref(),
                    &reader,
                )
            })
            .map(|mut captured| {
                if let crate::wire::Call::Health { actor_class, .. }
                | crate::wire::Call::Location { actor_class, .. } = &mut captured
                {
                    *actor_class = self.current_actor_class();
                }
                let params = field_name
                    .as_ref()
                    .and_then(|name| self.find_rpc_param_group_path(handle, name));
                (self.records.fields.len(), params, captured)
            });
        if field_name.as_deref() == Some(MOVEMENT_RPC) && bit_count > 0 {
            let fallback_reader = reader.clone();
            let failed = if checksum == Some(1_292_596_038) && self.movement_params_valid() {
                self.decode_movement_rpc(reader, handle, rpc_index)
            } else {
                self.stats.movement_rpc_errors += 1;
                self.stats.movement_first_error.get_or_insert_with(|| {
                    "movement RPC or parameter declaration mismatch".to_owned()
                });
                true
            };
            // Preserve failed, partially understood and undeclared batches.
            // Unknown properties can coexist with valid decoded moves.
            self.push_field(|_| FieldValues {
                handle,
                field_name,
                bit_count,
                raw_bits: failed
                    .then(|| copy_raw_bits(fallback_reader, bit_count))
                    .flatten(),
                ..FieldValues::default()
            });
        } else if bit_count > 0 {
            if let Err(reader) =
                self.try_parse_rpc_params_retaining(handle, reader, field_name.as_ref())
            {
                // Nothing walked (no function name, or no parameter before the
                // stream ended): one raw row for the whole payload.
                self.push_field(|_| FieldValues {
                    handle,
                    field_name,
                    bit_count,
                    raw_bits: copy_raw_bits(reader, bit_count),
                    ..FieldValues::default()
                });
            }
        } else {
            // A zero-bit RPC: one marker row.
            self.push_field(|_| FieldValues {
                handle,
                field_name,
                ..FieldValues::default()
            });
        }
        if let (Some((start, group, call)), Some(wire), None) =
            (call, &mut self.records.wire, &self.schema_error)
        {
            wire.call(
                self.cache,
                &self.records.fields,
                start,
                group.as_deref(),
                call,
            );
        }
        self.stats.rpcs_emitted += 1;
    }
}

fn movement_record(mv: vrf_movement::MovementMove, time_ms: u32, packet_id: u32) -> MovementRecord {
    MovementRecord {
        time_ms,
        packet_id,
        character_net_guid: mv.shooter_character_net_guid,
        pos_x: mv.pos_x as f32,
        pos_y: mv.pos_y as f32,
        pos_z: mv.pos_z as f32,
        yaw: mv.yaw as f32,
        pitch: mv.pitch as f32,
        vel_x: mv.vel_x as f32,
        vel_y: mv.vel_y as f32,
        vel_z: mv.vel_z as f32,
        timestamp: mv.timestamp,
        movement_state: mv.movement_state,
        move_type: mv.move_type,
    }
}

// Preserve the legacy framing. Counts 34..=65, including the declared 37,
// all spend six bits on handle 1. The typed effect decoder checks 37.
const ABILITIES_AND_BUFFS_FC: u32 = 34;

impl ExportSink<'_> {
    fn movement_params_valid(&mut self) -> bool {
        let generation = self.cache.declaration_generation();
        let memo = &mut self.channel_state.movement_declaration;
        if let Some((seen, matches)) = *memo {
            if seen == generation {
                return matches;
            }
        }
        let matches = self
            .cache
            .get_group_by_path(MOVEMENT_PARAMS)
            .is_some_and(movement_params_match);
        *memo = Some((generation, matches));
        matches
    }

    /// Decode a movement RPC payload into `movement.parquet` rows.
    fn decode_movement_rpc(&mut self, reader: BitReader<'_>, handle: u32, rpc_index: u32) -> bool {
        let mut rpc_reader = reader;
        let time_ms = self.time_ms;
        let packet_id = self.packet_id;
        let movement = &mut self.records.movement;
        let report = if !self.mode.retain_rows()
            || self.records.movement_capture == MovementCapture::Counts
        {
            let report = RpcDecodeReport::decode(&mut rpc_reader, |_, _| {});
            self.records.omitted_movement += u64::from(report.counts.total_moves);
            report
        } else if self.records.movement_capture != MovementCapture::Rows {
            // A negative wire packet ID has no u32 identity: the source is
            // absent, never a wrapped plausible packet number.
            let source = self.current_movement_context.and_then(|context| {
                Some(MovementSource {
                    initial_packet_id: u32::try_from(context.initial_packet_id).ok()?,
                    completion_packet_id: u32::try_from(context.completion_packet_id).ok()?,
                    channel_index: self.current_channel,
                    actor_net_guid: self.current_actor_guid,
                    object_net_guid: self.current_object_guid,
                    bunch_index: context.bunch_index,
                    block_index: context.block_index,
                    rpc_index,
                    rpc_handle: handle,
                })
            });
            let provenance = &mut self.records.movement_provenance;
            let mut emit = |mv, context: vrf_movement::MovementContext| {
                movement.push(movement_record(mv, time_ms, packet_id));
                provenance.push(MovementProvenance {
                    source,
                    array_ordinal: context.array_ordinal,
                    update_ordinal: context.update_ordinal,
                    update_index: context.update_index,
                    component_ordinal: context.component_ordinal,
                    move_index: context.move_index,
                });
            };
            if self.records.movement_capture == MovementCapture::Wire {
                let wire = &mut self.records.movement_wire;
                RpcDecodeReport::decode_raw(&mut rpc_reader, |raw, context| {
                    emit(raw.movement, context);
                    wire.push(raw.wire);
                })
            } else {
                RpcDecodeReport::decode(&mut rpc_reader, emit)
            }
        } else {
            RpcDecodeReport::decode(&mut rpc_reader, |mv, _| {
                movement.push(movement_record(mv, time_ms, packet_id));
            })
        };
        self.stats
            .record_movement_decode(&report.counts, report.failure.as_ref());
        report.requires_raw()
    }

    /// Capture one `PlayerIdentity` field of the current BombPlayerState actor.
    /// `player` is the cached [`FieldRoute::player`]: through `canonical_group`,
    /// as Swiftplay replicates these fields under
    /// `Swiftplay_EoRCredits_PlayerState_C`.
    fn record_player_field(
        &mut self,
        player: PlayerField,
        subject: Option<&str>,
        character: Option<i64>,
    ) {
        if player == PlayerField::NotPlayerState {
            return;
        }
        let entry = self
            .channel_state
            .players
            .entry(self.current_actor_guid)
            .or_default();
        match player {
            PlayerField::NotPlayerState => {}
            PlayerField::Subject => {
                if let Some(s) = subject {
                    entry.subject = Some(s.to_owned());
                }
            }
            // A disconnect replicates it again as 0, which is not a NetGUID.
            PlayerField::SpawnedCharacter => {
                if let Some(c) = character
                    .and_then(|c| u32::try_from(c).ok())
                    .filter(|c| *c != 0)
                {
                    entry.character_net_guids.retain(|&g| g != c);
                    entry.character_net_guids.push(c);
                }
            }
            // PossessedCharacter can be a camera, drone or other ability pawn.
            // It must never replace the body used to identify effect targets.
            PlayerField::Other => {}
        }
    }

    /// Retain child windows beside the preserved block. A ClassNetCache
    /// entry can also carry a custom delta.
    fn emit_brute_forced_cnc_rpcs(&mut self, payload: &[u8], bit_count: u32) {
        if self.current_group_path.as_ref() != ABILITIES_AND_BUFFS_COMPONENT {
            return;
        }

        self.stats.cnc_bruteforce_payloads_attempted += 1;
        let rpcs = BitReader::with_bit_len(payload, u64::from(bit_count))
            .ok()
            .and_then(|reader| decode_cnc_reader(reader, ABILITIES_AND_BUFFS_FC));
        let Some(rpcs) = rpcs else {
            // The preservation row already holds the payload whole; what the
            // caller must not lose is that the walk failed.
            self.stats.cnc_bruteforce_payloads_unwalked += 1;
            return;
        };

        for rpc in &rpcs {
            self.push_field(|names| FieldValues {
                handle: rpc.handle,
                field_name: Some(names.intern_fmt(|out| {
                    out.push_str("_cnc_h");
                    push_u32(out, rpc.handle);
                })),
                bit_count: rpc.payload_bits,
                // A zero-bit RPC keeps an empty blob here, where
                // `copy_raw_bits` would give null.
                raw_bits: if rpc.payload_bits == 0 {
                    Some(SmallVec::new())
                } else {
                    cnc_body(BitReader::new(payload), rpc)
                        .and_then(|body| copy_raw_bits(body, rpc.payload_bits))
                },
                ..FieldValues::default()
            });
            if self.records.wire.is_some() && rpc.handle == 1 {
                self.offer_gameplay_effect(BitReader::with_bit_len(payload, bit_count.into()).ok());
            }
            self.stats.cnc_rpcs_emitted += 1;
        }
    }

    fn current_actor_class(&mut self) -> Option<Arc<str>> {
        let archetype = channel_archetype(
            self.channel_state,
            self.current_channel,
            NetworkGuid(self.current_actor_guid),
        );
        self.actor_paths(archetype).0
    }

    /// Only the complete retained field identifies an effect update. A
    /// ClassNetCache walk can also emit unrelated zero-width fragments.
    fn offer_gameplay_effect(&mut self, envelope: Option<BitReader<'_>>) {
        let Some(wire) = &self.records.wire else {
            return;
        };
        if self.schema_error.is_some() || !wire.counts.routes.contains(Route::GameplayEffects) {
            return;
        }
        let Some(source) = self
            .records
            .fields
            .last()
            .and_then(GameplayEffectSource::identify)
        else {
            return;
        };
        let trap_class = if source.is_trap() {
            self.current_actor_class()
        } else {
            None
        };
        if let Some(wire) = &mut self.records.wire {
            wire.gameplay_effect(
                self.cache,
                &self.records.fields,
                source,
                envelope,
                trap_class.as_deref(),
            );
        }
    }
}

/// Keep the actor open even if a spawn vector cannot fit its f32 columns.
fn spawn_columns(v: Option<[f32; 3]>) -> [Option<f32>; 3] {
    match v {
        Some(v) if v.into_iter().all(f32::is_finite) => v.map(Some),
        _ => [None; 3],
    }
}

/// One walked CNC RPC's body: a reader over its `payload_bits` bits.
fn cnc_body<'p>(mut reader: BitReader<'p>, rpc: &CncRpc) -> Option<BitReader<'p>> {
    reader.skip_bits(rpc.payload_offset).ok()?;
    reader.sub_reader(u64::from(rpc.payload_bits)).ok()
}

impl ReplicationSink for ExportSink<'_> {
    fn on_rejected_partial(&mut self, p: RejectedPartialFragment<'_>) {
        // The replication reader has already counted this rejection.
        if !self.mode.retain_rows() {
            return;
        }
        let reason = match p.reason {
            PartialPayloadReason::MissingInitial => "missing_initial",
            PartialPayloadReason::OverlappingInitial => "overlapping_initial",
            PartialPayloadReason::MismatchedContinuation => "mismatched_continuation",
            PartialPayloadReason::NonByteAlignedFragment => "non_byte_aligned_fragment",
            PartialPayloadReason::PayloadOverrun => "payload_overrun",
            PartialPayloadReason::ActiveStateLimit => "active_state_limit",
            PartialPayloadReason::BufferedBitsLimit => "buffered_bits_limit",
            PartialPayloadReason::AllocationFailure => "allocation_failure",
            PartialPayloadReason::ChannelStateLimit => "channel_state_limit",
            PartialPayloadReason::ChannelClosed => "channel_closed",
            PartialPayloadReason::EndOfStream => "end_of_stream",
        };
        let mut raw_bits = p.payload.to_vec();
        if p.bit_count % 8 != 0 {
            if let Some(last) = raw_bits.last_mut() {
                *last &= (1u8 << (p.bit_count % 8)) - 1;
            }
        }
        let h = p.header;
        self.records.partials.push(PartialRecord {
            source: "",
            checkpoint_id: None,
            payload_kind: p.payload_kind,
            reason,
            source_packet_id: h.packet_id,
            source_payload_bit_offset: h.payload_bit_offset,
            rejection_packet_id: p.rejection_packet_id,
            channel_index: h.ch_index,
            channel_sequence: h.ch_sequence,
            open: h.b_open,
            close: h.b_close,
            dormant: h.b_dormant,
            replication_paused: h.b_is_replication_paused,
            reliable: h.b_reliable,
            partial: h.b_partial,
            partial_initial: h.b_partial_initial,
            partial_final: h.b_partial_final,
            has_package_map_exports: h.b_has_package_map_exports,
            has_must_be_mapped_guids: h.b_has_must_be_mapped_guids,
            close_reason: h.raw_close_reason,
            source_payload_bit_count: h.payload_bit_count,
            bit_count: p.bit_count as u64,
            raw_bits,
        });
    }
    fn on_actor_open(&mut self, state: &ActorChannelState) {
        self.stats.actor_opens += 1;
        // Stamped with its actor, because channel numbers are recycled; see
        // `paths::ChannelArchetype`.
        if state.archetype_net_guid.is_valid() {
            set_channel_archetype(
                self.channel_state,
                state.channel_index,
                state.actor_net_guid,
                state.archetype_net_guid,
            );
        }
        if !self.mode.retain_rows() {
            return;
        }

        // A static actor has no archetype, so its class and archetype paths
        // stay null: its GUID path is the level's instance name
        // (`Ascent_C_0`), not a class.
        let (class_path, archetype_path) = self.actor_paths(Some(state.archetype_net_guid));

        let xyz = |v: Option<FVector>| v.map(|v| [v.x, v.y, v.z].map(|c| c as f32));
        let [spawn_x, spawn_y, spawn_z] = spawn_columns(xyz(state.spawn_location));
        let [spawn_vx, spawn_vy, spawn_vz] = spawn_columns(xyz(state.spawn_velocity));
        let rotation = state.spawn_rotation.map(|r| [r.pitch, r.yaw, r.roll]);
        let [spawn_pitch, spawn_yaw, spawn_roll] = spawn_columns(rotation);

        self.records.actors.push(ActorRecord {
            time_ms: self.time_ms,
            packet_id: self.packet_id,
            channel_index: state.channel_index,
            actor_net_guid: state.actor_net_guid.0,
            event: "open",
            class_path,
            archetype_path,
            spawn_x,
            spawn_y,
            spawn_z,
            spawn_pitch,
            spawn_yaw,
            spawn_roll,
            spawn_vx,
            spawn_vy,
            spawn_vz,
        });
    }

    fn on_actor_close(&mut self, channel_index: u32, actor_net_guid: NetworkGuid, dormant: bool) {
        self.stats.actor_closes += 1;

        if self.mode.retain_rows() {
            // As on open, a static actor gets no class path.
            let archetype = channel_archetype(self.channel_state, channel_index, actor_net_guid);
            let (class_path, archetype_path) = self.actor_paths(archetype);
            self.records.actors.push(ActorRecord {
                time_ms: self.time_ms,
                packet_id: self.packet_id,
                channel_index,
                actor_net_guid: actor_net_guid.0,
                event: if dormant { "dormant" } else { "close" },
                class_path,
                archetype_path,
                ..ActorRecord::default()
            });
        }
        // A dormant actor can resume replication with the same archetype.
        if !dormant {
            retire_channel_archetype(self.channel_state, channel_index);
        }
    }

    fn on_content_block(
        &mut self,
        channel_index: u32,
        actor_net_guid: NetworkGuid,
        header: &ContentBlockHeader,
    ) -> u32 {
        self.current_movement_context = None;
        self.current_channel = channel_index;
        self.current_actor_guid = actor_net_guid.0;
        // An actor block carries no subobject GUID; a subobject block's GUID
        // tells a character's inventory slots apart (merged, a player seems to
        // hold one item). A GUID of 0 stays `Some(0)`: downstream `None` means
        // "actor block", and the block would collapse onto the actor.
        self.current_object_guid = if header.is_actor {
            None
        } else {
            Some(header.object_net_guid.0)
        };
        self.stats.content_blocks += 1;
        let function_count = self.resolve_block(channel_index, actor_net_guid, header);
        self.record_checkpoint_block(channel_index, actor_net_guid, header, function_count, true);
        function_count
    }

    fn on_content_block_with_context(
        &mut self,
        channel_index: u32,
        actor_net_guid: NetworkGuid,
        header: &ContentBlockHeader,
        context: &ContentBlockContext,
    ) -> u32 {
        let function_count = self.on_content_block(channel_index, actor_net_guid, header);
        if self.records.movement_capture != MovementCapture::Rows {
            self.records.finish_wire_block(self.cache);
            self.current_movement_context = Some(*context);
        }
        function_count
    }

    fn on_rep_layout_tail(
        &mut self,
        _actor_net_guid: NetworkGuid,
        bit_count: u32,
        mut reader: BitReader<'_>,
    ) -> RepLayoutTailOutcome {
        let Some(tail) = reader
            .sub_reader(u64::from(bit_count))
            .ok()
            .filter(|_| bit_count > 0)
        else {
            return RepLayoutTailOutcome::Unpreserved {
                cause: StreamFailureCause::ReadError,
            };
        };

        // Only tails need the direct component path, before any group remap.
        // Actor blocks have no object GUID. The cache is stable for the walk.
        let component = self
            .current_object_guid
            .and_then(|id| self.cache.get_path_by_guid(id));
        if component == Some(ABILITIES_AND_BUFFS_COMPONENT) {
            // 34 is the minimum of the measured 34..=65 band. Require one
            // handle-1 RPC, an exact end and a set body flag.
            let rpcs = decode_cnc_reader(tail.clone(), ABILITIES_AND_BUFFS_FC);
            if let Some([rpc]) = rpcs.as_deref() {
                let body = cnc_body(tail.clone(), rpc)
                    .filter(|body| rpc.handle == 1 && body.clone().read_bit().is_ok_and(|bit| bit));
                if let Some(body) = body {
                    self.push_field(|names| FieldValues {
                        handle: rpc.handle,
                        field_name: Some(names.intern(CHAINED_CNC_H1_FIELD_NAME)),
                        bit_count: rpc.payload_bits,
                        raw_bits: copy_raw_bits(body, rpc.payload_bits),
                        ..FieldValues::default()
                    });
                    self.stats.rpcs_emitted += 1;
                    self.stats.cnc_rpcs_emitted += 1;
                    self.offer_gameplay_effect(Some(tail));
                    self.stats.rep_layout_cnc_tails_decoded += 1;
                    return RepLayoutTailOutcome::Decoded { rpc_count: 1 };
                }
            }
        }

        self.push_field(|names| FieldValues {
            field_name: Some(names.intern(UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME)),
            bit_count,
            raw_bits: copy_raw_bits(tail, bit_count),
            ..FieldValues::default()
        });
        self.offer_gameplay_effect(None);
        self.stats.rep_layout_cnc_tails_preserved += 1;
        RepLayoutTailOutcome::Preserved {
            cause: StreamFailureCause::UnverifiedRepLayoutTail,
        }
    }

    fn on_rep_layout_tail_failure_payload(
        &mut self,
        failure: StreamFailure,
        reader: BitReader<'_>,
    ) {
        if let Some(failures) = self.channel_state.failures.as_mut() {
            failures.note_tail(&failure, &self.current_group_path, reader);
        }
    }

    fn on_deleted_block(
        &mut self,
        channel_index: u32,
        actor_net_guid: NetworkGuid,
        header: &ContentBlockHeader,
    ) {
        self.stats.content_blocks += 1;
        self.record_checkpoint_block(channel_index, actor_net_guid, header, 0, false);
    }

    fn on_unresolved_class_net_cache_payload(&mut self, failure: StreamFailure, payload: &[u8]) {
        if self.mode == SinkMode::Framing {
            return;
        }
        if let Some(failures) = self.channel_state.failures.as_mut() {
            failures.note_payload(&failure, &self.current_group_path, payload);
        }

        self.push_field(|names| FieldValues {
            handle: u32::MAX,
            field_name: Some(names.intern(UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME)),
            bit_count: failure.bit_count,
            raw_bits: Some(SmallVec::from_slice(payload)),
            ..FieldValues::default()
        });

        self.offer_gameplay_effect(None);
        self.emit_brute_forced_cnc_rpcs(payload, failure.bit_count);
    }

    /// Sample the payload of a block whose inner stream failed to walk; framing
    /// calls it after that block's `on_stream_failure`.
    fn on_stream_failure_payload(&mut self, failure: StreamFailure, payload: &[u8]) {
        if let Some(failures) = self.channel_state.failures.as_mut() {
            failures.note_payload(&failure, &self.current_group_path, payload);
        }
    }

    fn wants_stream_failure_details(&self) -> bool {
        self.channel_state.failures.is_some()
    }

    /// Attach the resolved group path to a stream failure: the only place both
    /// the bit offsets and the class to investigate are known. `function_count`
    /// 0 names an unresolved group; 1 and 2 both read at the parser's minimum
    /// of 2, so this line cannot tell them apart. With diagnostics on, the
    /// failure also goes to the bounded
    /// [`FailureAggregate`](super::failure_stats::FailureAggregate).
    fn on_stream_failure(&mut self, failure: StreamFailure) {
        let group = &self.current_group_path;
        self.channel_state.push_stream_failure(|| {
            format!(
                "{:?} actor={} bits={} function_count={} consumed={} skipped={} group={group}",
                failure.kind,
                failure.actor_net_guid.0,
                failure.bit_count,
                failure.function_count,
                failure.consumed_bits,
                failure.remaining_bits,
            )
        });
        if let Some(failures) = self.channel_state.failures.as_mut() {
            failures.note_failure(&failure, Arc::clone(&self.current_group_path));
        }
    }
}

#[cfg(test)]
mod active_tests;
#[cfg(test)]
mod gameplay_tests;
#[cfg(test)]
mod health_tests;
#[cfg(test)]
mod input_tests;
#[cfg(test)]
mod melee_tests;
#[cfg(test)]
mod stop_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::groups::BOMB_PLAYER_STATE;
    use crate::sink::test_fixtures::{
        Rig, actor_block, channel_open, rpc_parameter, subobject_block,
    };
    use crate::sink::{ExportStats, RecordBuffers};
    use vrf_testkit::{BitWrite, pack, unpack};

    impl ExportSink<'_> {
        /// Capture one `PlayerIdentity` field of the current actor, classifying
        /// it from the current group.
        fn record_player_identity(
            &mut self,
            field_name: Option<&str>,
            subject: Option<&str>,
            character: Option<i64>,
        ) {
            let route = crate::sink::blobs::classify_field_route(
                &self.current_group_path,
                field_name,
                None,
            );
            self.record_player_field(route.player, subject, character);
        }
    }

    /// The subobject GUID a block records for its fields: `None` for an actor
    /// block whatever the header says, `Some(0)` for a subobject whose GUID is
    /// the invalid 0 (see `on_content_block` and `FieldRecord::object_net_guid`).
    #[test]
    fn only_subobject_blocks_record_an_object_guid_zero_included() {
        for (is_actor, guid, want) in [
            (true, 0, None),
            (true, 99, None),
            (false, 0, Some(0)),
            (false, 99, Some(99)),
        ] {
            let mut rig = Rig::default();
            let mut sink = rig.sink();
            let header = ContentBlockHeader {
                is_actor,
                ..subobject_block(guid, true)
            };
            sink.on_content_block(7, NetworkGuid(1234), &header);
            assert_eq!(sink.current_object_guid, want, "{is_actor} {guid}");
        }
    }

    fn rejected_partial_row(
        reason: PartialPayloadReason,
        bit_count: usize,
        payload: &[u8],
    ) -> PartialRecord {
        let mut rig = Rig::default();
        for retain in [false, true] {
            let mut sink = rig.sink();
            sink.set_retain_rows(retain);
            let header = vrf_net::bunch::RawBunchHeader {
                packet_id: 41,
                ch_index: 7,
                ch_sequence: 9,
                b_reliable: true,
                b_partial: true,
                b_partial_initial: true,
                payload_bit_count: 13,
                payload_bit_offset: 57,
                ..Default::default()
            };
            sink.on_rejected_partial(RejectedPartialFragment {
                header: &header,
                payload_kind: "accumulated_payload",
                reason,
                bit_count,
                payload,
                rejection_packet_id: Some(44),
            });
            assert_eq!(sink.records.partials.len(), usize::from(retain));
        }
        rig.records.partials.remove(0)
    }

    /// A rejected partial keeps the bits it declares and no more: bits past
    /// `bit_count` in the last byte are staging residue, not payload.
    #[test]
    fn a_rejected_partial_row_masks_its_last_byte_and_keeps_its_header() {
        let row = rejected_partial_row(PartialPayloadReason::ChannelClosed, 13, &[0xFF, 0xFF]);
        assert_eq!(
            row.raw_bits,
            vec![0xFF, 0x1F],
            "bits past bit_count are masked"
        );
        assert_eq!(
            (row.reason, row.payload_kind, row.bit_count),
            ("channel_closed", "accumulated_payload", 13)
        );
        assert_eq!(
            (
                row.source_packet_id,
                row.rejection_packet_id,
                row.channel_index,
                row.channel_sequence
            ),
            (41, Some(44), 7, 9)
        );
        assert_eq!(
            (row.source_payload_bit_offset, row.source_payload_bit_count),
            (57, 13)
        );
        assert!(row.reliable && row.partial && row.partial_initial && !row.partial_final);

        let aligned = rejected_partial_row(PartialPayloadReason::EndOfStream, 16, &[0xFF, 0xFF]);
        assert_eq!(
            aligned.raw_bits,
            vec![0xFF, 0xFF],
            "a whole last byte is kept"
        );
    }

    /// Every rejection cause reaches the table under its own name, the
    /// variant's in snake case. A relabelled cause is a plausible wrong value:
    /// the row still looks well-formed.
    #[test]
    fn every_rejected_partial_reason_has_a_distinct_name() {
        use PartialPayloadReason::*;
        for reason in [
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
        ] {
            let mut snake = String::new();
            for (i, c) in format!("{reason:?}").char_indices() {
                if c.is_ascii_uppercase() && i > 0 {
                    snake.push('_');
                }
                snake.push(c.to_ascii_lowercase());
            }
            assert_eq!(rejected_partial_row(reason, 8, &[0]).reason, snake);
        }
    }
    #[test]
    fn on_field_keeps_exact_parent_raw_bits_for_unknown_and_typed_failures() {
        let mut rig = Rig::default();
        let mut sink = rig.sink();
        let payload = [0b1110_1101];

        sink.on_field(
            999,
            5,
            BitReader::with_bit_len(&payload, 5).expect("bounded field reader"),
        );

        sink.set_current_group_path(Arc::from(
            "/Script/ShooterGame.DamageableComponent:MulticastNotifyDamage_Base",
        ));
        sink.on_field(
            0,
            5,
            BitReader::with_bit_len(&payload, 5).expect("bounded field reader"),
        );

        assert_eq!(sink.records.fields.len(), 2);
        for row in &sink.records.fields {
            assert_eq!(row.bit_count, 5);
            assert_eq!(row.raw_bits.as_deref(), Some(&[0b0000_1101][..]));
        }
        assert_eq!(sink.records.fields[0].field_name, None);
        assert_eq!(
            sink.records.fields[1].field_name.as_deref(),
            Some("DamageTaken")
        );
        assert!(sink.records.fields[1].value_f64().is_none());
        assert_eq!(sink.stats.overlay.decoded_err, 1);
    }

    /// The failure framing reports for an unresolved ClassNetCache block of
    /// `bit_count` bits: nothing consumed, the whole payload preserved.
    pub(super) fn unresolved_failure(actor: u32, bit_count: u32) -> StreamFailure {
        StreamFailure {
            kind: vrf_net::pipeline::StreamKind::Rpc,
            actor_net_guid: NetworkGuid(actor),
            bit_count,
            function_count: 0,
            consumed_bits: 0,
            remaining_bits: u64::from(bit_count),
            cause: StreamFailureCause::UnresolvedFunctionCount,
            record_handle: None,
            record_offset: Some(0),
            payload_preserved: true,
        }
    }

    /// A 200-bit RepLayout stream on actor 7 abandoned at `consumed`, in
    /// handle 3's record.
    fn abandoned_tail(consumed: u64) -> StreamFailure {
        StreamFailure {
            kind: vrf_net::pipeline::StreamKind::RepLayout,
            actor_net_guid: NetworkGuid(7),
            bit_count: 200,
            function_count: 0,
            consumed_bits: consumed,
            remaining_bits: 200 - consumed,
            cause: StreamFailureCause::AbandonedTail,
            record_handle: Some(3),
            record_offset: Some(consumed),
            payload_preserved: false,
        }
    }

    fn assert_untyped(row: &vrf_export::FieldRecord) {
        assert!(row.compatible_checksum.is_none());
        assert!(row.value_i64().is_none() && row.value_f64().is_none());
        assert!(row.value_bool().is_none() && row.value_str().is_none());
    }

    /// A sink inside an `AbilitiesAndBuffsComponent` block (object 144,
    /// actor 89, channel 3).
    fn abilities_block(rig: &mut Rig, has_rep_layout: bool) -> ExportSink<'_> {
        rig.cache
            .set_net_guid_path(144, ABILITIES_AND_BUFFS_COMPONENT, None)
            .unwrap();
        let mut sink = rig.sink();
        sink.on_content_block(3, NetworkGuid(89), &subobject_block(144, has_rep_layout));
        sink
    }

    /// A whole unresolved block is one preservation row, not an RPC or a set
    /// of invented fields. The reserved field name is its sole discriminator.
    #[test]
    fn unresolved_class_net_cache_payload_emits_one_distinguished_row() {
        let mut rig = Rig::default();
        let mut sink = abilities_block(&mut rig, false);
        assert_eq!(
            sink.current_function_count_source,
            "unresolved_class_net_cache"
        );
        sink.time_ms = 1234;
        sink.packet_id = 56;

        let failure = unresolved_failure(89, 7);
        sink.on_unresolved_class_net_cache_payload(failure, &[0x66]);

        assert_eq!(sink.records.fields.len(), 1);
        let row = &sink.records.fields[0];
        assert_eq!(row.time_ms, 1234);
        assert_eq!(row.packet_id, 56);
        assert_eq!(row.channel_index, 3);
        assert_eq!(row.actor_net_guid, 89);
        assert_eq!(row.object_net_guid, Some(144));
        assert_eq!(&*row.group_path, "AbilitiesAndBuffsComponent");
        assert_eq!(row.handle, u32::MAX);
        assert_eq!(
            row.field_name.as_deref(),
            Some(UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME)
        );
        assert_eq!(row.bit_count, 7);
        assert_eq!(row.raw_bits.as_deref(), Some(&[0x66][..]));
        assert_untyped(row);
        assert_eq!(sink.stats.fields_emitted, 1);
        assert_eq!(sink.stats.rpcs_emitted, 0);
        assert_eq!(sink.stats.overlay.decoded_ok, 0);
        assert_eq!(sink.stats.overlay.decoded_err, 0);
        assert_eq!(sink.stats.overlay.raw_or_skip, 0);
        assert_eq!(sink.stats.overlay.not_in_table, 0);
        assert_eq!(sink.stats.overlay.no_field_name, 0);
    }

    fn one_h1_cnc_tail(body: &[bool]) -> Vec<bool> {
        let mut bits = Vec::new();
        bits.serialized_int(1, ABILITIES_AND_BUFFS_FC);
        bits.int_packed(body.len() as u32);
        bits.extend_from_slice(body);
        bits
    }

    #[test]
    fn framing_skips_value_decoders_but_classifies_the_complete_tail() {
        let mut rig = Rig::default();
        let mut sink = abilities_block(&mut rig, true);
        sink.mode = SinkMode::Framing;
        sink.on_field(0, 8, BitReader::new(&[2]));
        sink.on_rpc(0, 8, BitReader::new(&[0xff]));
        sink.on_unresolved_class_net_cache_payload(unresolved_failure(89, 7), &[0x55]);
        assert_eq!(sink.stats.fields_emitted, 0);
        assert_eq!(sink.stats.rpcs_emitted, 0);
        assert_eq!(sink.stats.cnc_bruteforce_payloads_attempted, 0);
        for flag in [false, true] {
            let bits = one_h1_cnc_tail(&[flag]);
            let data = pack(&bits);
            let tail = BitReader::with_bit_len(&data, bits.len() as u64).unwrap();
            let result = sink.on_rep_layout_tail(NetworkGuid(89), bits.len() as u32, tail);
            let expected = if flag {
                RepLayoutTailOutcome::Decoded { rpc_count: 1 }
            } else {
                RepLayoutTailOutcome::Preserved {
                    cause: StreamFailureCause::UnverifiedRepLayoutTail,
                }
            };
            assert_eq!(result, expected);
        }
        assert_eq!(sink.records.fields.capacity(), 0);
    }

    #[test]
    fn verified_abilities_tail_emits_one_raw_structural_h1_row() {
        let body = [true, false, true, false, true, false, true, false, true];
        let tail = one_h1_cnc_tail(&body);
        // The tail starts at the current cursor and may have unrelated
        // bits after it. Neither side belongs to the body.
        for offset in 0..8 {
            let mut bits = vec![true; offset];
            bits.extend_from_slice(&tail);
            bits.extend([true; 5]);
            let raw = pack(&bits);
            let mut reader = BitReader::with_bit_len(&raw, bits.len() as u64).unwrap();
            reader.skip_bits(offset as u64).unwrap();
            let mut rig = Rig::default();
            let mut sink = abilities_block(&mut rig, true);
            let outcome = sink.on_rep_layout_tail(NetworkGuid(89), tail.len() as u32, reader);
            assert_eq!(outcome, RepLayoutTailOutcome::Decoded { rpc_count: 1 });
            assert_eq!(sink.records.fields.len(), 1);
            let row = &sink.records.fields[0];
            assert_eq!(row.handle, 1);
            assert_eq!(row.field_name.as_deref(), Some(CHAINED_CNC_H1_FIELD_NAME));
            assert_eq!(row.bit_count, body.len() as u32);
            assert_eq!(row.raw_bits.as_deref(), Some(pack(&body).as_slice()));
            assert_untyped(row);
            assert_eq!(sink.stats.rep_layout_cnc_tails_decoded, 1);
            assert_eq!(sink.stats.rep_layout_cnc_tails_preserved, 0);
        }

        let tail_bytes = pack(&tail);
        for bit_count in [0, tail.len() as u32 + 1] {
            let mut rig = Rig::default();
            let mut sink = abilities_block(&mut rig, true);
            let outcome = sink.on_rep_layout_tail(
                NetworkGuid(89),
                bit_count,
                BitReader::with_bit_len(&tail_bytes, tail.len() as u64).unwrap(),
            );
            assert_eq!(
                outcome,
                RepLayoutTailOutcome::Unpreserved {
                    cause: StreamFailureCause::ReadError,
                },
                "bit_count {bit_count}"
            );
            assert!(sink.records.fields.is_empty(), "bit_count {bit_count}");
            assert_eq!(sink.stats.rep_layout_cnc_tails_decoded, 0);
            assert_eq!(sink.stats.rep_layout_cnc_tails_preserved, 0);
        }
    }

    #[test]
    fn matching_tail_shape_without_raw_component_provenance_stays_whole_and_raw() {
        let body = [true, false, true, false, true, false, true, false, true];
        let tail = one_h1_cnc_tail(&body);
        let tail_bytes = pack(&tail);
        let mut rig = Rig::default();
        rig.cache
            .set_net_guid_path(145, ABILITIES_AND_BUFFS_COMPONENT, None)
            .unwrap();
        let mut sink = rig.sink();
        let reader = BitReader::with_bit_len(&tail_bytes, tail.len() as u64).unwrap();
        let actor = NetworkGuid(89);
        let bits = tail.len() as u32;
        sink.on_content_block(3, actor, &subobject_block(145, true));
        assert_eq!(
            sink.on_rep_layout_tail(actor, bits, reader.clone()),
            RepLayoutTailOutcome::Decoded { rpc_count: 1 }
        );

        // Neither an unresolved block nor an actor block may carry the
        // previous identity forward, even if the header names that object.
        let mut actor_header = actor_block(true);
        actor_header.object_net_guid = NetworkGuid(145);
        for header in [subobject_block(144, true), actor_header] {
            sink.on_content_block(3, actor, &header);
            assert_eq!(
                sink.on_rep_layout_tail(actor, bits, reader.clone()),
                RepLayoutTailOutcome::Preserved {
                    cause: StreamFailureCause::UnverifiedRepLayoutTail,
                }
            );
            let row = sink.records.fields.last().unwrap();
            assert_eq!(
                row.field_name.as_deref(),
                Some(UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME)
            );
            assert_eq!(row.bit_count, bits);
            assert_eq!(row.raw_bits.as_deref(), Some(tail_bytes.as_slice()));
            assert_untyped(row);
        }
        assert_eq!(sink.records.fields.len(), 3);
        assert_eq!(sink.stats.rep_layout_cnc_tails_decoded, 1);
        assert_eq!(sink.stats.rep_layout_cnc_tails_preserved, 2);
    }

    #[test]
    fn verified_component_preserves_exact_but_unverified_tail_shapes_whole() {
        let first = one_h1_cnc_tail(&[true, false, true]);
        let mut two_rpcs = first.clone();
        two_rpcs.extend(one_h1_cnc_tail(&[true, true, false]));
        let false_flag = one_h1_cnc_tail(&[false, true, true]);

        let mut rig = Rig::default();
        let mut sink = abilities_block(&mut rig, true);

        for tail in [&two_rpcs, &false_flag] {
            let raw = pack(tail);
            let outcome = sink.on_rep_layout_tail(
                NetworkGuid(89),
                tail.len() as u32,
                BitReader::with_bit_len(&raw, tail.len() as u64).unwrap(),
            );
            assert_eq!(
                outcome,
                RepLayoutTailOutcome::Preserved {
                    cause: StreamFailureCause::UnverifiedRepLayoutTail,
                }
            );
            let row = sink.records.fields.last().unwrap();
            assert_eq!(
                row.field_name.as_deref(),
                Some(UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME)
            );
            assert_eq!(row.bit_count, tail.len() as u32);
            assert_eq!(row.raw_bits.as_deref(), Some(raw.as_slice()));
        }
        assert_eq!(sink.stats.rep_layout_cnc_tails_decoded, 0);
        assert_eq!(sink.stats.rep_layout_cnc_tails_preserved, 2);
    }

    /// A first parameter declaring more bits than remain bumps `truncated_rpcs`:
    /// no row lands, so the counter alone tells this from a payload with no
    /// parameters. `rpc_param_walks` counts the walks that could set it, and
    /// not a payload with no function name, which never starts one.
    #[test]
    fn a_truncated_rpc_payload_increments_truncated_rpcs() {
        let mut bits = Vec::new();
        bits.push(false); // property checksum
        bits.int_packed(1); // encodedHandle = 1 -> handle 0
        bits.int_packed(100); // payload_bits = 100 (exceeds remaining)
        // No payload data follows: the walker breaks here.
        let data = pack(&bits);
        let reader = BitReader::with_bit_len(&data, bits.len() as u64).unwrap();

        let mut rig = Rig::default();
        let mut sink = rig.sink();

        assert!(!sink.try_parse_rpc_params(7, reader.clone(), None));
        assert_eq!(sink.stats.rpc_param_walks, 0);
        let emitted = sink.try_parse_rpc_params(7, reader, Some("SomeFunction"));
        assert!(!emitted, "no parameter rows are emitted before the break");
        assert_eq!(sink.stats.truncated_rpcs, 1);
        assert_eq!(sink.stats.rpc_param_walks, 1);
    }

    fn targeting_rpc(
        group: &str,
        (parent_handle, parent_name, parent_checksum): (u32, &str, u32),
        (child_name, child_checksum): (&str, u32),
        array_bits: &[bool],
        retain_rows: bool,
    ) -> (RecordBuffers, ExportStats) {
        let mut rig = Rig::default();
        rig.declare_group(
            7,
            group,
            3,
            [
                (parent_handle, parent_name, parent_checksum),
                (1, child_name, child_checksum),
            ],
        );
        let (raw, width) = rpc_parameter(parent_handle, array_bits);
        let mut sink = rig.sink();
        sink.set_retain_rows(retain_rows);
        assert!(sink.try_parse_rpc_params(
            3,
            BitReader::with_bit_len(&raw, u64::from(width)).unwrap(),
            Some("MulticastRespondToValidMapClick"),
        ));
        let stats = sink.stats.clone();
        (rig.records, stats)
    }

    const TARGETING_GROUP: &str =
        "/Script/ShooterGame.MapTargetingStateComponent:MulticastRespondToValidMapClick";

    /// `targeting_rpc` with the measured parent and child declarations.
    fn valid_targeting(array_bits: &[bool]) -> (RecordBuffers, ExportStats) {
        let run = |retain_rows| {
            targeting_rpc(
                TARGETING_GROUP,
                (0, "WorldLocation", 2052180909),
                ("WorldLocation", 3965480401),
                array_bits,
                retain_rows,
            )
        };
        let (records, stats) = run(true);
        let (empty, stats_only) = run(false);
        assert_eq!(stats_only.counters(), stats.counters());
        assert_eq!(empty.fields.capacity(), 0);
        (records, stats)
    }

    fn append_world_location(bits: &mut Vec<bool>, values: [f64; 3]) {
        bits.int_packed(2);
        bits.int_packed(192);
        for value in values {
            bits.extend(unpack(&value.to_le_bytes()));
        }
    }

    fn world_locations(values: &[[f64; 3]]) -> Vec<bool> {
        indexed_world_locations(values, |i| i)
    }

    fn indexed_world_locations(values: &[[f64; 3]], index: impl Fn(usize) -> usize) -> Vec<bool> {
        let mut bits = Vec::new();
        bits.int_packed(values.len() as u32);
        for (i, values) in values.iter().copied().enumerate() {
            bits.int_packed(index(i) as u32 + 1);
            append_world_location(&mut bits, values);
            bits.int_packed(0);
        }
        bits.int_packed(0);
        bits
    }

    fn one_world_location(values: [f64; 3]) -> Vec<bool> {
        world_locations(&[values])
    }

    #[test]
    fn guarded_targeting_array_emits_vector_child_and_raw_parent() {
        let array = one_world_location([12.5, -9.25, 3.0]);
        let (records, stats) = valid_targeting(&array);
        assert_eq!(records.fields.len(), 2);
        assert_eq!(
            records.fields[0].field_name.as_deref(),
            Some("MulticastRespondToValidMapClick.WorldLocation[0].WorldLocation")
        );
        assert_eq!(records.fields[0].bit_count, 192);
        assert_eq!(records.fields[0].handle, 3);
        assert_eq!(records.fields[0].value_str(), Some("(12.5,-9.25,3)"));
        let expected_raw: Vec<u8> = [12.5f64, -9.25, 3.0]
            .into_iter()
            .flat_map(f64::to_le_bytes)
            .collect();
        assert_eq!(
            records.fields[0].raw_bits.as_deref(),
            Some(expected_raw.as_slice())
        );
        assert_eq!(
            records.fields[1].raw_bits.as_deref(),
            Some(pack(&array).as_slice())
        );
        assert_eq!(stats.targeting_world_locations_decoded, 1);
        assert_eq!(stats.fields_emitted, 2, "the child row is counted");

        let signed_zero = one_world_location([-0.0, 0.0, -0.0]);
        let (records, stats) = valid_targeting(&signed_zero);
        let expected_raw: Vec<u8> = [-0.0f64, 0.0, -0.0]
            .into_iter()
            .flat_map(f64::to_le_bytes)
            .collect();
        assert_eq!(
            records.fields[0].raw_bits.as_deref(),
            Some(expected_raw.as_slice())
        );
        assert_eq!(records.fields[0].handle, 3);
        assert_eq!(stats.targeting_world_locations_decoded, 1);
    }

    #[test]
    fn targeting_array_requires_exact_child_declaration_and_complete_grammar() {
        let array = one_world_location([1.0, 2.0, 3.0]);
        let empty = world_locations(&[]);
        let (records, stats) = valid_targeting(&empty);
        assert_eq!(records.fields.len(), 1);
        assert_eq!(stats.targeting_world_locations_decoded, 0);
        assert_eq!(stats.array_leaf_decode_errors, 0);
        for (name, checksum) in [("Other", 3965480401), ("WorldLocation", 7)] {
            let (records, stats) = targeting_rpc(
                TARGETING_GROUP,
                (0, "WorldLocation", 2052180909),
                (name, checksum),
                &array,
                true,
            );
            assert_eq!(records.fields.len(), 1);
            assert_eq!(stats.targeting_world_locations_decoded, 0);
        }
        for (candidate_group, handle, name, checksum) in [
            (TARGETING_GROUP, 0, "WorldLocation", 7),
            (TARGETING_GROUP, 0, "Other", 2052180909),
            (TARGETING_GROUP, 2, "WorldLocation", 2052180909),
            (
                "/Script/ShooterGame.Other:MulticastRespondToValidMapClick",
                0,
                "WorldLocation",
                2052180909,
            ),
        ] {
            let (records, stats) = targeting_rpc(
                candidate_group,
                (handle, name, checksum),
                ("WorldLocation", 3965480401),
                &array,
                true,
            );
            assert_eq!(records.fields.len(), 1);
            assert_eq!(stats.targeting_world_locations_decoded, 0);
        }
        let truncated = &array[..array.len() - 8];
        let (records, stats) = valid_targeting(truncated);
        assert_eq!(records.fields.len(), 1);
        assert_eq!(stats.targeting_world_locations_decoded, 0);
        assert!(
            stats.array.errors > 0
                || stats.array.unconsumed_root_bits > 0
                || stats.array.implicit_terminations > 0
        );

        let mut residual = array.clone();
        residual.push(true);
        let (records, stats) = valid_targeting(&residual);
        assert_eq!(records.fields.len(), 1);
        assert!(stats.array.unconsumed_root_bits > 0);

        let wrong_handle = {
            let mut bits = Vec::new();
            for value in [1, 1, 3, 192] {
                bits.int_packed(value);
            }
            bits.extend(std::iter::repeat_n(false, 192));
            bits.int_packed(0);
            bits.int_packed(0);
            bits
        };
        let (records, stats) = valid_targeting(&wrong_handle);
        assert_eq!(records.fields.len(), 1);
        assert!(stats.array_leaf_decode_errors > 0);

        let wrong_width = {
            let mut bits = Vec::new();
            for value in [1, 1, 2, 191] {
                bits.int_packed(value);
            }
            bits.extend(std::iter::repeat_n(false, 191));
            bits.int_packed(0);
            bits.int_packed(0);
            bits
        };
        let (records, stats) = valid_targeting(&wrong_width);
        assert_eq!(records.fields.len(), 1);
        assert!(stats.array_leaf_decode_errors > 0);

        let nonfinite = one_world_location([f64::NAN, 0.0, -0.0]);
        let (records, stats) = valid_targeting(&nonfinite);
        assert_eq!(records.fields.len(), 1);
        assert!(stats.array_leaf_decode_errors > 0);

        let mut duplicate_member = Vec::new();
        duplicate_member.int_packed(1);
        duplicate_member.int_packed(1);
        append_world_location(&mut duplicate_member, [1.0, 2.0, 3.0]);
        append_world_location(&mut duplicate_member, [4.0, 5.0, 6.0]);
        duplicate_member.int_packed(0);
        duplicate_member.int_packed(0);
        let (records, stats) = valid_targeting(&duplicate_member);
        assert_eq!(records.fields.len(), 1);
        assert!(stats.array_leaf_decode_errors > 0);

        let mixed = world_locations(&[[1.0, 2.0, 3.0], [f64::NAN, 5.0, 6.0]]);
        let (records, stats) = valid_targeting(&mixed);
        assert_eq!(
            records.fields.len(),
            1,
            "children are emitted transactionally"
        );
        assert!(stats.array_leaf_decode_errors > 0);
    }

    /// The last element repeats index zero without changing the member count.
    #[test]
    fn targeting_array_rejects_overlong_packed_controls() {
        let mut raw = pack(&one_world_location([1.0, -2.0, 0.0]));
        raw.splice(0..1, [3, 0]);
        let (records, stats) = valid_targeting(&unpack(&raw));
        assert_eq!(records.fields.len(), 1);
        assert_eq!(records.fields[0].raw_bits.as_deref(), Some(raw.as_slice()));
        assert_eq!(stats.targeting_world_locations_decoded, 0);
        assert_eq!(stats.array.errors, 1);
    }

    #[test]
    fn targeting_array_duplicate_index_keeps_only_raw_parent() {
        const PARENT: &str = "MulticastRespondToValidMapClick.WorldLocation";
        for count in [8usize, 9] {
            let values: Vec<[f64; 3]> = (0..count)
                .map(|i| [i as f64 + 1.0, i as f64 + 2.0, i as f64 + 3.0])
                .collect();
            let array = world_locations(&values);
            let (records, stats) = valid_targeting(&array);
            assert_eq!(records.fields.len(), count + 1);
            for (i, row) in records.fields[..count].iter().enumerate() {
                let expected = format!("{PARENT}[{i}].WorldLocation");
                assert_eq!(row.field_name.as_deref(), Some(expected.as_str()));
                let vector = format!("({},{},{})", i + 1, i + 2, i + 3);
                assert_eq!(row.value_str(), Some(vector.as_str()));
            }
            assert_eq!(stats.targeting_world_locations_decoded, count as u64);
            assert_eq!(stats.array_leaf_decode_errors, 0);
            let parent = records.fields.last().unwrap();
            assert_eq!(parent.field_name.as_deref(), Some(PARENT));
            assert_eq!(parent.raw_bits.as_deref(), Some(pack(&array).as_slice()));

            let duplicate =
                indexed_world_locations(&values, |i| if i + 1 == count { 0 } else { i });
            let (records, stats) = valid_targeting(&duplicate);
            assert_eq!(records.fields.len(), 1, "duplicate index {count}");
            assert_eq!(stats.targeting_world_locations_decoded, 0);
            assert_eq!(stats.array_leaf_decode_errors, 1);
            let parent = &records.fields[0];
            assert_eq!(parent.field_name.as_deref(), Some(PARENT));
            assert_eq!(parent.bit_count, duplicate.len() as u32);
            assert_eq!(
                parent.raw_bits.as_deref(),
                Some(pack(&duplicate).as_slice())
            );
        }
    }

    /// Build an RPC payload of one parameter, the zero-handle terminator, and
    /// `suffix_bits` bits of whatever follows it.
    fn rpc_payload_with_suffix(suffix_bits: usize) -> Vec<bool> {
        let mut bits = Vec::new();
        bits.push(false); // property checksum
        bits.int_packed(1); // encodedHandle = 1 -> handle 0
        bits.int_packed(8); // payload_bits = 8
        bits.extend(std::iter::repeat_n(false, 8)); // payload
        bits.int_packed(0); // terminator handle
        bits.extend(std::iter::repeat_n(true, suffix_bits));
        bits
    }

    #[test]
    fn stats_only_fields_keep_identity_errors_and_rpc_fallback_counts() {
        const AMMO: &str = "/Script/ShooterGame.AmmoComponent";
        let mut rig = Rig::default();
        rig.declare_group(1, BOMB_PLAYER_STATE, 1, [(0, "SpawnedCharacter", 0)]);
        rig.declare_group(2, AMMO, 1, [(0, "AuthResourceAmount", 0)]);
        let mut sink = rig.sink();
        sink.set_retain_rows(false);
        sink.current_actor_guid = 50;
        sink.set_current_group_path(Arc::from(BOMB_PLAYER_STATE));
        sink.on_field(0, 8, BitReader::new(&[84]));
        assert_eq!(sink.channel_state.players[&50].character_net_guids, [42]);

        sink.set_current_group_path(Arc::from(AMMO));
        sink.on_field(0, 32, BitReader::new(&[0; 4]));
        sink.on_field(0, 31, BitReader::new(&[0; 4]));
        assert_eq!(sink.stats.overlay.decoded_ok, 2);
        assert_eq!(sink.stats.overlay.error_report.total_errors(), 1);

        let (bytes, bits) = rpc_payload_with_suffix(4).finish();
        let rpc = BitReader::with_bit_len(&bytes, u64::from(bits)).unwrap();
        assert!(sink.try_parse_rpc_params(7, rpc, Some("SomeFunction")));
        assert_eq!(sink.stats.rpc_suffix_bits_dropped, 4);
        assert_eq!(sink.stats.fields_emitted, 5);
        assert!(sink.records.fields.is_empty());
    }

    /// Bits after the zero-handle terminator are counted, not rejected, and the
    /// rows already parsed stay (see `ExportStats::rpc_suffix_bits_dropped`).
    #[test]
    fn bits_after_the_rpc_terminator_are_counted_not_discarded() {
        let bits = rpc_payload_with_suffix(16);
        let data = pack(&bits);
        let reader = BitReader::with_bit_len(&data, bits.len() as u64).unwrap();

        let mut rig = Rig::default();
        let mut sink = rig.sink();

        let emitted = sink.try_parse_rpc_params(7, reader, Some("SomeFunction"));
        assert!(emitted, "the parameter that did parse is still emitted");
        assert_eq!(
            sink.stats.rpc_suffix_bits_dropped, 16,
            "the bits after the terminator must reach a counter"
        );
        // Not a truncation: the walk ended where the wire told it to.
        assert_eq!(sink.stats.truncated_rpcs, 0);
        assert_eq!(
            rig.records.fields.len(),
            2,
            "parameter plus whole raw fallback"
        );
        let fallback = rig.records.fields.last().unwrap();
        assert_eq!(fallback.bit_count, bits.len() as u32);
        assert_eq!(fallback.raw_bits.as_deref(), Some(data.as_slice()));
    }

    #[test]
    fn a_partially_parsed_truncated_rpc_retains_the_whole_payload() {
        let mut bits = Vec::new();
        bits.push(false); // property checksum
        bits.int_packed(1);
        bits.int_packed(8);
        bits.extend(std::iter::repeat_n(false, 8)); // one complete parameter
        bits.int_packed(2);
        bits.int_packed(100); // second parameter overruns
        bits.extend(std::iter::repeat_n(true, 8));
        let data = pack(&bits);
        let reader = BitReader::with_bit_len(&data, bits.len() as u64).unwrap();
        let mut rig = Rig::default();
        let mut sink = rig.sink();

        assert!(sink.try_parse_rpc_params(7, reader, Some("SomeFunction")));
        assert_eq!(sink.stats.truncated_rpcs, 1);
        assert_eq!(
            rig.records.fields.len(),
            2,
            "parameter plus whole raw fallback"
        );
        let fallback = rig.records.fields.last().unwrap();
        assert_eq!(fallback.bit_count, bits.len() as u32);
        assert_eq!(fallback.raw_bits.as_deref(), Some(data.as_slice()));
    }

    fn movement_test_rig() -> Rig {
        let mut rig = Rig::default();
        rig.declare_movement();
        rig
    }

    fn movement_rpc_fixture(move_count: u32, fail_last: bool) -> Vec<bool> {
        movement_rpc_fixture_with_body(move_count, fail_last, None)
    }

    fn movement_rpc_fixture_with_body(
        move_count: u32,
        fail_last: bool,
        body: Option<&str>,
    ) -> Vec<bool> {
        let mut component = Vec::new();
        component.u8(0x52);
        for index in 0..move_count {
            component.bits(u64::from(index % 7 + 1), 3);
            component.bit(true).u8(0).u8(0).u8(0);
            component.u16(0).u16(0).u16(0).int_packed(100 + index);
            component.serialized_int(0, 128).f32(1.0).f32(2.0).f32(3.0);
            component.bit(false).bit(false).u32(0);
            component
                .bit(false)
                .serialized_int(0, 128)
                .f32(4.0)
                .f32(5.0)
                .f32(6.0);
            component.bit(fail_last && index + 1 == move_count);
        }
        component.bits(0, 3);
        let input_end = (component.len() + 24 + usize::from(body == Some("input"))) as u16;
        component.u16(input_end).u8(0xA3);
        if body == Some("input") {
            component.bit(true);
        }
        component.u8(0xA4);
        if body == Some("discrepancy") {
            component.bit(true);
        }
        let unused = (8 - component.len() % 8) % 8;
        component.repeat(false, unused);
        let mut native = Vec::new();
        native
            .i32((component.len() / 8) as i32)
            .extend_bits(&component)
            .u8(unused as u8);
        let component = native;
        let mut update = Vec::new();
        update
            .int_packed(3)
            .int_packed(32)
            .u32(53)
            .int_packed(4)
            .int_packed(component.len() as u32)
            .extend_bits(&component)
            .int_packed(0);
        let mut array = Vec::new();
        array
            .int_packed(8)
            .int_packed(5)
            .extend_bits(&update)
            .int_packed(0);
        let mut rpc = vec![false];
        rpc.int_packed(2)
            .int_packed(array.len() as u32)
            .extend_bits(&array)
            .int_packed(0);
        rpc
    }

    #[test]
    fn movement_unknown_property_keeps_exact_raw_rpc_and_later_moves() {
        // Top-level one-bit handle 0 is known. The same handle with a
        // longer payload, or any other unexpected handle, must stay raw.
        for (handle, width, keep) in [(0, 1, false), (0, 2, true), (2, 1, true), (7, 0, true)] {
            let mut bits = vec![false];
            bits.int_packed(handle + 1)
                .int_packed(width)
                .repeat(true, width as usize);
            bits.extend_from_slice(&movement_rpc_fixture(1, false)[1..]);
            let packed = pack(&bits);
            let mut rig = movement_test_rig();
            let mut sink = rig.sink();
            sink.set_current_group_path(Arc::from("/Script/Test.Movement_ClassNetCache"));
            sink.on_rpc(
                0,
                bits.len() as u32,
                BitReader::with_bit_len(&packed, bits.len() as u64).unwrap(),
            );
            assert_eq!(sink.records.movement.len(), 1);
            assert_eq!(
                sink.records.fields[0].raw_bits.as_deref(),
                keep.then_some(packed.as_slice())
            );
            assert_eq!(sink.stats.movement_skipped_properties, u64::from(keep));
            assert_eq!(
                sink.stats.movement_skipped_property_bits,
                if keep { u64::from(width) } else { 0 }
            );
            assert_eq!(sink.stats.movement_fast_forward_flags, u64::from(!keep));
            assert_eq!(sink.stats.movement_rpc_errors, 0);
        }
    }

    #[test]
    fn movement_declaration_is_checked_again_after_in_place_changes() {
        let bits = movement_rpc_fixture(1, false);
        let packed = pack(&bits);
        for (group, slot, name, checksum) in [
            (7, 0, MOVEMENT_RPC, 0),
            (8, 0, "UnexpectedFlag", 3_506_147_445),
            (8, 1, "OtherArray", 3_517_287_995),
            (8, 2, "ShooterCharacterNetGuidValue", 0),
            (8, 3, "UnexpectedStream", 639_077_222),
            (8, 4, "AdditionalParameter", 1),
        ] {
            let mut rig = movement_test_rig();
            for valid in [true, false] {
                if !valid {
                    assert!(
                        rig.cache
                            .set_field_on_group(
                                group,
                                vrf_schema::NetFieldExport {
                                    handle: slot,
                                    name: name.into(),
                                    compatible_checksum: checksum,
                                }
                            )
                            .unwrap()
                    );
                }
                let mut sink = rig.sink();
                sink.set_current_group_path(Arc::from("/Script/Test.Movement_ClassNetCache"));
                sink.on_rpc(
                    0,
                    bits.len() as u32,
                    BitReader::with_bit_len(&packed, bits.len() as u64).unwrap(),
                );
                assert_eq!(sink.records.movement.len(), usize::from(valid));
                assert_eq!(sink.stats.movement_rpc_errors, u64::from(!valid));
                assert_eq!(
                    sink.records.fields.last().unwrap().raw_bits.as_deref(),
                    (!valid).then_some(packed.as_slice())
                );
            }
        }
    }

    #[test]
    fn movement_prefix_counters_survive_a_hard_outer_failure() {
        let rpc = movement_rpc_fixture(2, true);
        let mut prefix = vec![false];
        prefix
            .int_packed(1)
            .int_packed(1)
            .bit(true)
            .int_packed(20)
            .int_packed(8)
            .u8(0x45);
        prefix.extend_from_slice(&rpc[1..rpc.len() - 8]);
        for capture in [
            MovementCapture::Rows,
            MovementCapture::Provenance,
            MovementCapture::Wire,
            MovementCapture::Counts,
        ] {
            for cut in [true, false] {
                let mut bits = prefix.clone();
                if cut {
                    bits.bit(true);
                } else {
                    bits.int_packed(2).int_packed(16).int_packed(257);
                }
                let packed = pack(&bits);
                let mut rig = movement_test_rig();
                rig.records.movement_capture = capture;
                let mut sink = rig.sink();
                sink.set_current_group_path(Arc::from("/Script/Test.Movement_ClassNetCache"));
                sink.on_rpc(
                    0,
                    bits.len() as u32,
                    BitReader::with_bit_len(&packed, bits.len() as u64).unwrap(),
                );
                assert_eq!(
                    sink.records.movement.len(),
                    usize::from(capture != MovementCapture::Counts)
                );
                assert_eq!(sink.records.movement_count(), 1);
                assert_eq!(
                    sink.records.fields[0].raw_bits.as_deref(),
                    Some(packed.as_slice())
                );
                assert_eq!(sink.records.fields[0].bit_count, bits.len() as u32);
                assert_eq!(sink.stats.movement_component_streams, 1);
                assert_eq!(sink.stats.movement_component_errors, 1);
                assert_eq!(sink.stats.movement_component_complete, 0);
                assert_eq!(sink.stats.movement_rpc_errors, 2);
                assert_eq!(sink.stats.movement_skipped_properties, 1);
                assert_eq!(sink.stats.movement_skipped_property_bits, 8);
                assert_eq!(sink.stats.movement_fast_forward_flags, 1);
            }
        }
    }

    #[test]
    fn stats_only_movement_counts_partial_and_complete_rpcs_without_materializing_rows() {
        let mut totals = Vec::new();
        for (retain, capture) in [
            (true, MovementCapture::Rows),
            (false, MovementCapture::Rows),
            (true, MovementCapture::Counts),
        ] {
            let mut rig = movement_test_rig();
            rig.records.movement_capture = capture;
            let mut sink = rig.sink();
            sink.set_retain_rows(retain);
            sink.set_current_group_path(Arc::from("/Script/Test.Movement_ClassNetCache"));
            let mut truncated = movement_rpc_fixture(1, false);
            truncated.pop(); // Short outer terminator after one complete move.
            for bits in [
                movement_rpc_fixture(2, false),
                movement_rpc_fixture(3, true),
                truncated,
            ] {
                sink.on_rpc(
                    0,
                    bits.len() as u32,
                    BitReader::with_bit_len(&pack(&bits), bits.len() as u64).unwrap(),
                );
            }
            assert_eq!(sink.stats.movement_rpc_errors, 2);
            assert_eq!(sink.stats.fields_emitted, 3);
            assert_eq!(sink.stats.movement_component_streams, 3);
            assert_eq!(sink.stats.movement_component_complete, 2);
            assert_eq!(sink.stats.movement_component_errors, 1);
            if retain {
                assert_eq!(sink.records.fields.len(), 3);
                assert!(sink.records.fields[2].raw_bits.is_some());
            } else {
                assert_eq!(sink.records.fields.capacity(), 0);
            }
            assert_eq!(sink.records.movement_count(), 5);
            if !retain || capture == MovementCapture::Counts {
                assert_eq!(sink.records.movement.capacity(), 0);
                assert_eq!(sink.records.movement_provenance.capacity(), 0);
                assert_eq!(sink.records.movement_wire.capacity(), 0);
            } else {
                assert_eq!(sink.records.movement.len(), 5);
            }
            totals.push(sink.stats.counters());
        }
        assert_eq!(totals[0], totals[1]);
        assert_eq!(totals[0], totals[2]);
    }

    #[test]
    fn movement_provenance_is_opt_in_and_distinguishes_rpcs_in_one_packet() {
        let bits = movement_rpc_fixture(2, false);
        let bytes = pack(&bits);
        let mut observed = Vec::new();
        for mode in [
            MovementCapture::Rows,
            MovementCapture::Provenance,
            MovementCapture::Wire,
        ] {
            let mut rig = movement_test_rig();
            rig.records.movement_capture = mode;
            let mut sink = rig.sink();
            sink.packet_id = 41;
            sink.time_ms = 900;
            sink.on_content_block_with_context(
                7,
                NetworkGuid(89),
                &subobject_block(0, false),
                &ContentBlockContext {
                    initial_packet_id: 7,
                    completion_packet_id: 41,
                    bunch_index: 2,
                    block_index: 3,
                },
            );
            sink.set_current_group_path(Arc::from("/Script/Test.Movement_ClassNetCache"));
            sink.on_rpc(9, 0, BitReader::new(&[]));
            for _ in 0..2 {
                sink.on_rpc(
                    0,
                    bits.len() as u32,
                    BitReader::with_bit_len(&bytes, bits.len() as u64).unwrap(),
                );
            }
            assert_eq!(sink.stats.movement_rpc_errors, 0);
            assert_eq!(sink.records.movement.len(), 4);
            assert!(
                sink.records
                    .movement
                    .iter()
                    .all(|movement| movement.packet_id == 41 && movement.time_ms == 900)
            );
            if mode != MovementCapture::Rows {
                assert_eq!(sink.records.movement_provenance.len(), 4);
                for (index, provenance) in sink.records.movement_provenance.iter().enumerate() {
                    assert_eq!(
                        *provenance,
                        MovementProvenance {
                            source: Some(MovementSource {
                                initial_packet_id: 7,
                                completion_packet_id: 41,
                                channel_index: 7,
                                actor_net_guid: 89,
                                object_net_guid: Some(0),
                                bunch_index: 2,
                                block_index: 3,
                                rpc_index: 1 + (index / 2) as u32,
                                rpc_handle: 0,
                            }),
                            array_ordinal: 0,
                            update_ordinal: 0,
                            update_index: 4,
                            component_ordinal: 0,
                            move_index: (index % 2) as u32,
                        }
                    );
                }
            } else {
                assert_eq!(sink.records.movement_provenance.capacity(), 0);
                assert!(sink.records.movement_provenance.is_empty());
            }
            if mode == MovementCapture::Wire {
                assert_eq!(sink.records.movement_wire.len(), 4);
            } else {
                assert_eq!(sink.records.movement_wire.capacity(), 0);
            }
            observed.push((
                format!("{:?}", sink.records.movement),
                format!("{:?}", sink.records.fields),
                sink.stats.counters(),
            ));
        }
        for sample in &observed[1..] {
            assert_eq!(
                sample, &observed[0],
                "collection cannot change existing rows or counters"
            );
        }
    }

    #[test]
    fn movement_provenance_clears_between_packets_and_does_not_invent_a_source() {
        let bits = movement_rpc_fixture(1, false);
        let bytes = pack(&bits);
        let mut rig = movement_test_rig();
        rig.records.movement_capture = MovementCapture::Provenance;
        let starting_rpc_total = u64::from(u32::MAX) + 7;
        // Pass::walk lends cumulative stats to each newly constructed sink.
        rig.stats = ExportStats {
            rpcs_emitted: starting_rpc_total,
            ..ExportStats::default()
        };
        for (ordinal, packet_id) in [41, 43, 47].into_iter().enumerate() {
            let mut sink = rig.sink();
            assert!(sink.records.movement_provenance.is_empty());
            sink.packet_id = packet_id;
            if packet_id != 47 {
                sink.on_content_block_with_context(
                    7,
                    NetworkGuid(89),
                    &actor_block(false),
                    &ContentBlockContext {
                        initial_packet_id: if packet_id == 41 { 7 } else { 43 },
                        completion_packet_id: packet_id as i32,
                        bunch_index: 2 + ordinal as u64,
                        block_index: 0,
                    },
                );
            }
            sink.set_current_group_path(Arc::from("/Script/Test.Movement_ClassNetCache"));
            for _ in 0..ordinal {
                sink.on_rpc(9, 0, BitReader::new(&[]));
            }
            sink.on_rpc(
                0,
                bits.len() as u32,
                BitReader::with_bit_len(&bytes, bits.len() as u64).unwrap(),
            );
            assert_eq!(sink.records.movement_provenance.len(), 1);
            let source = sink.records.movement_provenance[0].source;
            if packet_id != 47 {
                assert_eq!(source.unwrap().rpc_index, ordinal as u32);
                assert_eq!(source.unwrap().object_net_guid, None);
                assert_eq!(source.unwrap().completion_packet_id, packet_id);
            } else {
                assert!(source.is_none(), "no framed source is an explicit absence");
            }
        }
        assert_eq!(rig.stats.rpcs_emitted, starting_rpc_total + 6);
    }

    #[test]
    fn negative_packet_ids_leave_the_movement_source_absent() {
        let bits = movement_rpc_fixture(1, false);
        let bytes = pack(&bits);
        for (initial, completion) in [(-1, 41), (7, -1), (i32::MIN, i32::MIN)] {
            let mut rig = movement_test_rig();
            rig.records.movement_capture = MovementCapture::Provenance;
            let mut sink = rig.sink();
            sink.packet_id = 41;
            sink.on_content_block_with_context(
                7,
                NetworkGuid(89),
                &actor_block(false),
                &ContentBlockContext {
                    initial_packet_id: initial,
                    completion_packet_id: completion,
                    bunch_index: 2,
                    block_index: 0,
                },
            );
            sink.set_current_group_path(Arc::from("/Script/Test.Movement_ClassNetCache"));
            sink.on_rpc(
                0,
                bits.len() as u32,
                BitReader::with_bit_len(&bytes, bits.len() as u64).unwrap(),
            );
            assert_eq!(sink.records.movement.len(), 1, "{initial} {completion}");
            assert_eq!(sink.records.movement_provenance.len(), 1);
            assert_eq!(
                sink.records.movement_provenance[0].source, None,
                "{initial} {completion}"
            );
        }
    }

    #[test]
    fn failed_movement_prefix_keeps_provenance_and_the_whole_raw_rpc() {
        let bits = movement_rpc_fixture(3, true);
        let bytes = pack(&bits);
        let mut rig = movement_test_rig();
        rig.records.movement_capture = MovementCapture::Provenance;
        let mut sink = rig.sink();
        sink.set_current_group_path(Arc::from("/Script/Test.Movement_ClassNetCache"));
        sink.on_rpc(
            0,
            bits.len() as u32,
            BitReader::with_bit_len(&bytes, bits.len() as u64).unwrap(),
        );
        assert_eq!(sink.stats.movement_rpc_errors, 1);
        assert_eq!(sink.records.movement.len(), 2);
        assert_eq!(sink.records.movement_provenance.len(), 2);
        assert_eq!(sink.records.movement_provenance[0].move_index, 0);
        assert_eq!(sink.records.movement_provenance[1].move_index, 1);
        assert_eq!(sink.records.fields.len(), 1);
        assert_eq!(sink.records.fields[0].bit_count, bits.len() as u32);
        assert_eq!(
            sink.records.fields[0].raw_bits.as_deref(),
            Some(bytes.as_slice())
        );
    }

    #[test]
    fn unknown_native_component_bodies_keep_every_move_and_the_whole_raw_rpc() {
        for body in ["input", "discrepancy"] {
            let bits = movement_rpc_fixture_with_body(2, false, Some(body));
            let bytes = pack(&bits);
            let mut rig = movement_test_rig();
            rig.records.movement_capture = MovementCapture::Provenance;
            let mut sink = rig.sink();
            sink.set_current_group_path(Arc::from("/Script/Test.Movement_ClassNetCache"));
            sink.on_rpc(
                0,
                bits.len() as u32,
                BitReader::with_bit_len(&bytes, bits.len() as u64).unwrap(),
            );
            assert_eq!(sink.stats.movement_rpc_errors, 1, "{body}");
            assert_eq!(sink.stats.movement_component_errors, 1, "{body}");
            assert_eq!(sink.stats.movement_component_complete, 0, "{body}");
            assert_eq!(sink.stats.movement_component_input_headers, 1, "{body}");
            assert_eq!(
                sink.stats.movement_component_discrepancy_headers,
                u64::from(body == "discrepancy"),
                "{body}"
            );
            assert_eq!(sink.records.movement.len(), 2, "{body}");
            assert_eq!(sink.records.movement_provenance.len(), 2, "{body}");
            assert_eq!(sink.records.movement_provenance[0].move_index, 0, "{body}");
            assert_eq!(sink.records.movement_provenance[1].move_index, 1, "{body}");
            assert_eq!(sink.records.fields.len(), 1, "{body}");
            assert_eq!(
                sink.records.fields[0].bit_count,
                bits.len() as u32,
                "{body}"
            );
            assert_eq!(
                sink.records.fields[0].raw_bits.as_deref(),
                Some(bytes.as_slice()),
                "{body}"
            );
        }
    }

    #[test]
    fn a_failed_movement_decode_retains_the_whole_rpc_payload() {
        let mut update = Vec::new();
        update.int_packed(3); // shooter GUID handle 2
        update.int_packed(32);
        for bit in 0..32 {
            update.push((4321u32 & (1 << bit)) != 0);
        }
        update.int_packed(4); // component stream handle 3
        update.int_packed(8);
        update.extend(std::iter::repeat_n(false, 8)); // short native i32 byte count
        update.int_packed(0);

        let mut array = Vec::new();
        array.int_packed(1);
        array.int_packed(1);
        array.extend(update);
        array.int_packed(0);

        let mut bits = vec![false]; // top-level ignored bit
        bits.int_packed(2); // updates-array handle 1
        bits.int_packed(array.len() as u32);
        bits.extend(array);
        bits.int_packed(0);
        let data = pack(&bits);

        let path = "/Script/Test.Movement_ClassNetCache";
        let mut rig = movement_test_rig();
        let mut sink = rig.sink();
        sink.set_current_group_path(Arc::from(path));
        let reader = BitReader::with_bit_len(&data, bits.len() as u64).unwrap();

        sink.on_rpc(0, bits.len() as u32, reader);

        assert_eq!(sink.stats.movement_rpc_errors, 1);
        assert_eq!(rig.records.fields.len(), 1);
        assert_eq!(rig.records.fields[0].bit_count, bits.len() as u32);
        assert_eq!(
            rig.records.fields[0].raw_bits.as_deref(),
            Some(data.as_slice())
        );
    }

    const PROJECTILE_CNC: &str =
        "/Script/ShooterGame.PrecalculatedProjectileMovementComponent_ClassNetCache";
    const PROJECTILE_PARAMS: &str =
        "/Script/ShooterGame.PrecalculatedProjectileMovementComponent:MulticastSetPath";
    const PROJECTILE_PARENT: &str = "MulticastSetPath.NetworkedProjectilePath";

    /// One path point: ElapsedSeconds, Location and Velocity at handles 1-3,
    /// optionally without the velocity or with an unknown zero-width member.
    fn path_point_array(elapsed: f32, omit_velocity: bool, extra_zero_width: bool) -> Vec<bool> {
        let mut array = Vec::new();
        array.int_packed(1); // one path point
        array.int_packed(1); // index zero
        for (handle, payload) in [
            (1, elapsed.to_le_bytes().to_vec()),
            (2, vec![0; 24]),
            (3, vec![0; 24]),
        ] {
            if omit_velocity && handle == 3 {
                continue;
            }
            array.int_packed(handle + 1);
            array.int_packed((payload.len() * 8) as u32);
            array.extend(unpack(&payload));
        }
        if extra_zero_width {
            array.int_packed(5); // unknown handle 4
            array.int_packed(0);
        }
        array.int_packed(0); // element terminator
        array.int_packed(0); // array terminator
        array
    }

    /// Send `array` as `MulticastSetPath`'s only parameter through `on_rpc`,
    /// with the measured routes of `branch` admitted.
    fn projectile_path_rpc(array: &[bool], branch: &str) -> (RecordBuffers, ExportStats) {
        let (rpc_raw, width) = rpc_parameter(0, array);

        let mut rig = Rig::default();
        rig.declare_group(
            7,
            PROJECTILE_CNC,
            1,
            [(0, "MulticastSetPath", 2_336_552_129)],
        );
        rig.declare_group(
            8,
            PROJECTILE_PARAMS,
            1,
            [(0, "NetworkedProjectilePath", 2_930_105_559)],
        );
        let mut sink = rig.sink();
        sink.set_current_group_path(Arc::from(PROJECTILE_CNC));
        sink.enable_measured_array_routes(branch);
        sink.on_rpc(
            0,
            width,
            BitReader::with_bit_len(&rpc_raw, u64::from(width)).unwrap(),
        );
        let stats = sink.stats.clone();
        (rig.records, stats)
    }

    #[test]
    fn projectile_path_rpc_rejects_unknown_missing_and_nonfinite_members() {
        for (
            case,
            elapsed,
            extra_zero_width,
            omit_velocity,
            wanted_children,
            wanted_array_errors,
            wanted_leaf_errors,
        ) in [
            ("valid", 1.5f32, false, false, 3, 0, 0),
            ("unknown_zero_width", 1.5f32, true, false, 0, 1, 0),
            ("missing_velocity", 1.5f32, false, true, 0, 0, 1),
            ("nan_elapsed", f32::NAN, false, false, 0, 0, 1),
        ] {
            let array = path_point_array(elapsed, omit_velocity, extra_zero_width);
            let (records, stats) = projectile_path_rpc(&array, "++Ares-Core+release-13.05");
            assert_eq!(stats.array.errors, wanted_array_errors, "{case}");
            assert_eq!(stats.array_leaf_decode_errors, wanted_leaf_errors, "{case}");
            assert_eq!(records.fields.len(), wanted_children + 1, "{case}");
            let parent = records.fields.last().unwrap();
            assert_eq!(
                parent.field_name.as_deref(),
                Some(PROJECTILE_PARENT),
                "{case}"
            );
            assert_eq!(parent.bit_count, array.len() as u32, "{case}");
            assert_eq!(
                parent.raw_bits.as_deref(),
                Some(pack(&array).as_slice()),
                "{case}"
            );
            assert!(
                records.fields[..records.fields.len() - 1]
                    .iter()
                    .all(|row| row
                        .field_name
                        .as_deref()
                        .is_some_and(|name| name.starts_with(PROJECTILE_PARENT)))
            );
        }
    }

    /// The projectile path is admitted per branch like the flattened arrays:
    /// a valid path point expands on the builds whose samples held one, and
    /// stays a single raw parameter row where the route was never observed.
    #[test]
    fn projectile_path_rpc_expands_only_on_admitting_branches() {
        let array = path_point_array(2.5, false, false);
        for (branch, want_children) in [
            ("++Ares-Core+release-11.06", 0),
            ("++Ares-Core+release-11.07", 3),
            ("++Ares-Core+release-12.06", 0),
            ("++Ares-Core+release-12.09", 3),
            ("++Ares-Core+release-12.10", 0),
            ("++Ares-Core+release-13.05", 3),
            ("++Ares-Core+release-13.08", 3),
        ] {
            let (records, stats) = projectile_path_rpc(&array, branch);
            assert_eq!(stats.route_children_projectile_path, want_children as u64);
            assert_eq!(stats.array.errors, 0, "{branch}");
            assert_eq!(stats.array_leaf_decode_errors, 0, "{branch}");
            assert_eq!(records.fields.len(), want_children + 1, "{branch}");
            let parent = records.fields.last().unwrap();
            assert_eq!(
                parent.field_name.as_deref(),
                Some(PROJECTILE_PARENT),
                "{branch}"
            );
            assert_eq!(parent.bit_count, array.len() as u32, "{branch}");
            if want_children > 0 {
                assert_eq!(records.fields[0].value_f64(), Some(2.5), "{branch}");
            }
        }
    }

    const ALARM_CNC: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C_ClassNetCache";
    const ALARM_PARAMS: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C:SoundTheAlarm";
    const ALARM_PARENT: &str = "SoundTheAlarm.SpottedCharactersOnDeath";

    /// One spotted character per `(reference, position bytes)`: a packed
    /// reference at handle 1 and an f64 vector at handle 2, optionally with the
    /// position missing from the first element.
    fn alarm_array(spotted: &[(u32, [f64; 3])], omit_first_position: bool) -> Vec<bool> {
        let mut array = Vec::new();
        array.int_packed(spotted.len() as u32);
        for (index, (reference, position)) in spotted.iter().enumerate() {
            array.int_packed(index as u32 + 1);
            let mut guid = Vec::new();
            guid.int_packed(*reference);
            array.int_packed(2); // member handle 1
            array.int_packed(guid.len() as u32);
            array.extend(guid);
            if !(omit_first_position && index == 0) {
                array.int_packed(3); // member handle 2
                array.int_packed(192);
                let bytes: Vec<u8> = position.iter().flat_map(|v| v.to_le_bytes()).collect();
                array.extend(unpack(&bytes));
            }
            array.int_packed(0); // element terminator
        }
        array.int_packed(0); // array terminator
        array
    }

    /// Send `array` as `SoundTheAlarm`'s only parameter through `on_rpc` on
    /// `block_group`, declaring the members under `member_names`.
    fn alarm_rpc(
        array: &[bool],
        branch: &str,
        block_group: &str,
        member_names: [&str; 2],
    ) -> (RecordBuffers, ExportStats) {
        let (rpc_raw, width) = rpc_parameter(0, array);

        let mut rig = Rig::default();
        rig.declare_group(7, block_group, 1, [(0, "SoundTheAlarm", 1_000_001)]);
        rig.declare_group(
            8,
            ALARM_PARAMS,
            3,
            [
                (0, "SpottedCharactersOnDeath", 3_592_556_648),
                (1, member_names[0], 2_283_422_916),
                (2, member_names[1], 18_986_202),
            ],
        );
        let mut sink = rig.sink();
        sink.set_current_group_path(Arc::from(block_group));
        sink.enable_measured_array_routes(branch);
        sink.on_rpc(
            0,
            width,
            BitReader::with_bit_len(&rpc_raw, u64::from(width)).unwrap(),
        );
        let stats = sink.stats.clone();
        (rig.records, stats)
    }

    const ALARM_MEMBERS: [&str; 2] = [
        "SpottedCharacter_9_0123456789ABCDEF0123456789ABCDEF",
        "CharacterPosition_8_0123456789ABCDEF0123456789ABCDEF",
    ];

    #[test]
    fn spotted_characters_reject_overlong_object_references() {
        let branch = "++Ares-Core+release-13.05";
        let mut raw = pack(&alarm_array(&[(0, [1.0, 2.0, 3.0])], false));
        assert_eq!(&raw[3..5], &[16, 0]);
        raw.splice(3..5, [32, 1, 0]);
        let (records, stats) = alarm_rpc(&unpack(&raw), branch, ALARM_CNC, ALARM_MEMBERS);
        assert_eq!(records.fields.len(), 1);
        assert_eq!(records.fields[0].raw_bits.as_deref(), Some(raw.as_slice()));
        assert_eq!(stats.route_children_spotted_characters, 0);
        assert_eq!(stats.array_leaf_decode_errors, 1);
        assert!(stats.array.is_clean());
    }

    #[test]
    fn spotted_characters_rpc_expands_only_on_admitting_branches() {
        let array = alarm_array(&[(700, [1.0, 2.0, 3.0]), (5, [-4.0, 5.5, 0.0])], false);
        for (branch, want_children) in [
            ("++Ares-Core+release-11.06", 4),
            ("++Ares-Core+release-12.09", 4),
            ("++Ares-Core+release-12.10", 0),
            ("++Ares-Core+release-12.11", 0),
            ("++Ares-Core+release-13.00", 0),
            ("++Ares-Core+release-13.05", 4),
            ("++Ares-Core+release-china-13.11", 4),
            ("++Ares-Core+release-13.07", 0),
        ] {
            let (records, stats) = alarm_rpc(&array, branch, ALARM_CNC, ALARM_MEMBERS);
            assert_eq!(
                stats.route_children_spotted_characters, want_children as u64,
                "{branch}"
            );
            assert_eq!(stats.array.errors, 0, "{branch}");
            assert_eq!(stats.array_leaf_decode_errors, 0, "{branch}");
            assert_eq!(records.fields.len(), want_children + 1, "{branch}");
            let parent = records.fields.last().unwrap();
            assert_eq!(parent.field_name.as_deref(), Some(ALARM_PARENT), "{branch}");
            assert_eq!(parent.bit_count, array.len() as u32, "{branch}");
            if want_children > 0 {
                let names: Vec<_> = records.fields[..4]
                    .iter()
                    .map(|row| row.field_name.as_deref().unwrap())
                    .collect();
                assert_eq!(
                    names,
                    [
                        "SoundTheAlarm.SpottedCharactersOnDeath[0].SpottedCharacter",
                        "SoundTheAlarm.SpottedCharactersOnDeath[0].CharacterPosition",
                        "SoundTheAlarm.SpottedCharactersOnDeath[1].SpottedCharacter",
                        "SoundTheAlarm.SpottedCharactersOnDeath[1].CharacterPosition",
                    ],
                    "{branch}"
                );
                assert_eq!(records.fields[0].value_i64(), Some(700), "{branch}");
                assert_eq!(records.fields[2].value_i64(), Some(5), "{branch}");
                assert_eq!(
                    records.fields[1].raw_bits.as_deref().map(<[u8]>::len),
                    Some(24),
                    "{branch}"
                );
            }
        }
    }

    /// A parent that is not exactly the measured shape keeps only its raw
    /// row: a missing member, a different member declaration or another block.
    #[test]
    fn spotted_characters_rpc_refuses_changed_shapes() {
        let branch = "++Ares-Core+release-13.05";
        let missing = alarm_array(&[(700, [1.0, 2.0, 3.0])], true);
        let (records, stats) = alarm_rpc(&missing, branch, ALARM_CNC, ALARM_MEMBERS);
        assert_eq!(records.fields.len(), 1);
        assert_eq!(stats.route_children_spotted_characters, 0);
        assert_eq!(stats.array_leaf_decode_errors, 1, "a refused clean walk");

        let nan = alarm_array(&[(700, [f64::NAN, 2.0, 3.0])], false);
        let (records, stats) = alarm_rpc(&nan, branch, ALARM_CNC, ALARM_MEMBERS);
        assert_eq!(records.fields.len(), 1);
        assert_eq!(stats.route_children_spotted_characters, 0);
        assert_eq!(stats.array_leaf_decode_errors, 1);

        let valid = alarm_array(&[(700, [1.0, 2.0, 3.0])], false);
        for (block, members) in [
            (
                "/Game/GameModes/Swiftplay/Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C_ClassNetCache",
                ALARM_MEMBERS,
            ),
            (ALARM_CNC, ["SpottedCharacter_9_X", "Other_8_X"]),
            (ALARM_CNC, ["Other_9_X", ALARM_MEMBERS[1]]),
        ] {
            let (records, stats) = alarm_rpc(&valid, branch, block, members);
            assert_eq!(stats.route_children_spotted_characters, 0, "{block}");
            assert_eq!(records.fields.len(), 1, "{block} {members:?}");
        }
        // The control: the same bits on the measured Bomb identity expand.
        let (records, stats) = alarm_rpc(&valid, branch, ALARM_CNC, ALARM_MEMBERS);
        assert_eq!(stats.route_children_spotted_characters, 2);
        assert_eq!(records.fields.len(), 3);

        // Swiftplay's game state inherits the same function under its own
        // ClassNetCache group and the same Bomb parameter group.
        let swift_block = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits\
/Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C_ClassNetCache";
        let (records, stats) = alarm_rpc(&valid, branch, swift_block, ALARM_MEMBERS);
        assert_eq!(stats.route_children_spotted_characters, 2);
        assert_eq!(stats.array_leaf_decode_errors, 0);
        assert_eq!(records.fields.len(), 3);
        // The build gate still applies to the Swiftplay group.
        let (records, stats) = alarm_rpc(
            &valid,
            "++Ares-Core+release-12.10",
            swift_block,
            ALARM_MEMBERS,
        );
        assert_eq!(stats.route_children_spotted_characters, 0);
        assert_eq!(records.fields.len(), 1);
    }

    /// A completed walk, with or without the one trailing alignment bit the
    /// grammar allows, is neither a truncation nor a dropped suffix: either
    /// counter firing on it would fire on every well-formed payload.
    #[test]
    fn a_completed_rpc_payload_is_neither_truncated_nor_a_drop() {
        for suffix in [0, 1] {
            let bits = rpc_payload_with_suffix(suffix);
            let data = pack(&bits);
            let reader = BitReader::with_bit_len(&data, bits.len() as u64).unwrap();
            let mut rig = Rig::default();
            let mut sink = rig.sink();
            assert!(sink.try_parse_rpc_params(7, reader, Some("SomeFunction")));
            assert_eq!(sink.stats.truncated_rpcs, 0, "{suffix}");
            assert_eq!(sink.stats.rpc_suffix_bits_dropped, 0, "{suffix}");
        }
    }
    /// An unresolved `AbilitiesAndBuffsComponent` payload that walks cleanly
    /// under fc=34 must emit one additive `_cnc_h1` row alongside the
    /// preservation row. The RPC handle and payload bits must be correct.
    #[test]
    fn unresolved_abilities_and_buffs_emits_cnc_rpc_row() {
        // fc=34, handle 1, a 32-bit payload of 1s (no walk at lower fc values).
        let bits = one_h1_cnc_tail(&[true; 32]);

        let data = pack(&bits);
        let bit_count = bits.len() as u32;

        let mut rig = Rig::default();
        let mut sink = abilities_block(&mut rig, false);
        let failure = unresolved_failure(89, bit_count);
        sink.on_unresolved_class_net_cache_payload(failure, &data);

        // Two rows: the preservation row + one additive CNC RPC row.
        assert_eq!(
            sink.records.fields.len(),
            2,
            "preservation row + one CNC RPC row"
        );

        // Row 0: preservation.
        let pres = &sink.records.fields[0];
        assert_eq!(
            pres.field_name.as_deref(),
            Some(UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME)
        );

        // Row 1: the CNC RPC.
        let rpc = &sink.records.fields[1];
        assert_eq!(rpc.handle, 1, "handle should be 1");
        assert_eq!(rpc.bit_count, 32, "payload_bits should be 32");
        assert_eq!(
            rpc.field_name.as_deref(),
            Some("_cnc_h1"),
            "field name should identify the RPC handle"
        );
        assert!(rpc.raw_bits.is_some(), "raw bits should be extracted");
        assert_eq!(sink.stats.cnc_rpcs_emitted, 1);
        assert_eq!(sink.stats.cnc_bruteforce_payloads_attempted, 1);
        assert_eq!(sink.stats.cnc_bruteforce_payloads_unwalked, 0);
    }

    /// An `AbilitiesAndBuffsComponent` payload the fc=34 walk cannot fit is
    /// counted in `cnc_bruteforce_payloads_unwalked`. It declares 64 payload bits
    /// and carries 32, the shape a misread handle width leaves; the preservation
    /// row still carries every bit.
    #[test]
    fn unresolved_abilities_and_buffs_that_does_not_walk_is_counted() {
        let mut bits = Vec::new();
        bits.serialized_int(1, 34); // handle=1, 6 bits
        bits.int_packed(64); // declares 64 payload bits ...
        bits.extend(std::iter::repeat_n(true, 32)); // ... but carries 32
        let data = pack(&bits);
        let bit_count = bits.len() as u32;
        assert!(
            vrf_decode::cnc::decode_cnc_payload(&data, bit_count, ABILITIES_AND_BUFFS_FC).is_none(),
            "the fixture must not walk under fc=34, or this tests nothing"
        );

        let mut rig = Rig::default();
        let mut sink = abilities_block(&mut rig, false);
        let failure = unresolved_failure(89, bit_count);
        sink.on_unresolved_class_net_cache_payload(failure, &data);

        assert_eq!(sink.stats.cnc_bruteforce_payloads_attempted, 1);
        assert_eq!(sink.stats.cnc_bruteforce_payloads_unwalked, 1);
        assert_eq!(sink.stats.cnc_rpcs_emitted, 0);
        assert_eq!(sink.records.fields.len(), 1, "only the preservation row");
        let preserved = &sink.records.fields[0];
        assert_eq!(
            preserved.field_name.as_deref(),
            Some(UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME)
        );
        assert_eq!(preserved.raw_bits.as_deref(), Some(data.as_slice()));
    }

    #[test]
    fn unresolved_payload_for_other_group_emits_no_cnc_rows() {
        let bits = one_h1_cnc_tail(&[true; 32]);
        let data = pack(&bits);
        for alias in [
            None,
            Some("OtherAbilitiesAndBuffsComponent"),
            Some("AbilitiesAndBuffsComponent_1"),
        ] {
            let mut rig = Rig::default();
            let mut sink = rig.sink();
            sink.on_content_block(3, NetworkGuid(89), &subobject_block(200, false));
            if let Some(name) = alias {
                sink.set_current_group_path(name.into());
            }
            sink.on_unresolved_class_net_cache_payload(
                unresolved_failure(89, bits.len() as u32),
                &data,
            );
            let [raw] = &*sink.records.fields else {
                panic!("unexpected child for {alias:?}")
            };
            assert_eq!(raw.raw_bits.as_deref(), Some(data.as_slice()));
            assert_eq!(sink.stats.cnc_rpcs_emitted, 0);
            assert_eq!(sink.stats.cnc_bruteforce_payloads_attempted, 0);
            assert_eq!(sink.stats.cnc_bruteforce_payloads_unwalked, 0);
        }
    }

    #[test]
    fn unresolved_cnc_keeps_empty_bodies_and_rejects_truncated_streams() {
        let mut bits = one_h1_cnc_tail(&[true, false, true]);
        bits.extend(one_h1_cnc_tail(&[]));
        for complete in [true, false] {
            if !complete {
                bits.pop();
            }
            let data = pack(&bits);
            let mut rig = Rig::default();
            let mut sink = abilities_block(&mut rig, false);
            sink.on_unresolved_class_net_cache_payload(
                unresolved_failure(89, bits.len() as u32),
                &data,
            );
            let fields = &sink.records.fields;
            assert_eq!(
                fields[0].field_name.as_deref(),
                Some(UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME)
            );
            assert_eq!(fields[0].raw_bits.as_deref(), Some(data.as_slice()));
            assert_eq!(
                sink.stats.cnc_bruteforce_payloads_unwalked,
                u64::from(!complete)
            );
            assert_eq!(sink.stats.cnc_rpcs_emitted, if complete { 2 } else { 0 });
            if complete {
                assert_eq!(fields.len(), 3);
                assert_eq!((fields[1].handle, fields[1].bit_count), (1, 3));
                assert_eq!(fields[1].raw_bits.as_deref(), Some([5].as_slice()));
                assert_eq!((fields[2].handle, fields[2].bit_count), (1, 0));
                assert_eq!(fields[2].raw_bits.as_deref(), Some([].as_slice()));
            } else {
                assert_eq!(fields.len(), 1);
            }
        }
    }

    /// A dormancy close is exported as `dormant`, not as a despawn; both still
    /// emit a row and count as closes.
    #[test]
    fn a_dormancy_close_is_not_recorded_as_a_despawn() {
        let mut rig = Rig::default();
        let mut sink = rig.sink();

        sink.on_actor_close(3, NetworkGuid(42), false);
        sink.on_actor_close(4, NetworkGuid(43), true);

        assert_eq!(sink.records.actors.len(), 2, "both closes are still rows");
        assert_eq!(
            sink.records.actors[0].event, "close",
            "a real despawn keeps the name every consumer already reads"
        );
        assert_eq!(
            sink.records.actors[1].event, "dormant",
            "a dormancy close must be distinguishable from a despawn"
        );
        // Both still count as closes: the actor channel did close.
        assert_eq!(sink.stats.actor_closes, 2);
    }

    /// Deleted and live blocks are both content blocks, as in vrf-net's
    /// `NetStats::content_blocks`, which `tools/verify_build_corpus.py` checks
    /// `sink_content_blocks` against: a replay without deleted blocks cannot
    /// notice `on_deleted_block` forgetting its count.
    #[test]
    fn deleted_and_live_blocks_both_advance_the_sink_block_tally() {
        let mut rig = Rig::default();
        let mut sink = rig.sink();
        let header = actor_block(true);

        sink.on_content_block(7, NetworkGuid(1234), &header);
        assert_eq!(sink.stats.content_blocks, 1);
        sink.on_deleted_block(7, NetworkGuid(1234), &header);
        assert_eq!(sink.stats.content_blocks, 2);
    }

    /// Every RPC callback advances `rpcs_emitted` exactly once, whatever row
    /// shape it produces, because vrf-net counts `NetStats::rpcs` once per
    /// callback. The zero-bit marker row is the branch a misplaced increment
    /// would most easily skip.
    #[test]
    fn every_rpc_shape_advances_the_sink_rpc_tally_once() {
        let mut rig = Rig::default();
        let mut sink = rig.sink();

        sink.on_rpc(5, 0, BitReader::with_bit_len(&[], 0).unwrap());
        assert_eq!(sink.stats.rpcs_emitted, 1, "zero-bit marker row");
        sink.on_rpc(6, 8, BitReader::with_bit_len(&[0xA5], 8).unwrap());
        assert_eq!(sink.stats.rpcs_emitted, 2, "whole-payload fallback row");
        assert_eq!(sink.records.fields.len(), 2);
    }

    /// A dynamic open carries its spawn location, rotation and velocity, each
    /// in its own columns; a static open and every close carry none.
    #[test]
    fn spawn_vectors_reach_their_own_columns_on_opens_only() {
        use vrf_net::types::FRotator;
        let v = |x, y, z| Some(FVector { x, y, z });
        let mut rig = Rig::default();
        let mut sink = rig.sink();
        sink.on_actor_open(&ActorChannelState {
            spawn_location: v(1.5, -2.0, 3.0),
            spawn_rotation: Some(FRotator {
                pitch: 4.0,
                yaw: 5.0,
                roll: 6.0,
            }),
            spawn_velocity: v(-1000.0, 0.0, 3200.0),
            ..channel_open(3, 42, 8)
        });
        sink.on_actor_open(&channel_open(4, 43, 0));
        sink.on_actor_close(3, NetworkGuid(42), false);
        let spawn = |row: &ActorRecord| {
            [
                [row.spawn_x, row.spawn_y, row.spawn_z],
                [row.spawn_pitch, row.spawn_yaw, row.spawn_roll],
                [row.spawn_vx, row.spawn_vy, row.spawn_vz],
            ]
        };
        let rows: Vec<_> = sink.records.actors.iter().map(spawn).collect();
        assert_eq!(
            rows[0],
            [
                [Some(1.5), Some(-2.0), Some(3.0)],
                [Some(4.0), Some(5.0), Some(6.0)],
                [Some(-1000.0), Some(0.0), Some(3200.0)],
            ]
        );
        assert_eq!(rows[1..], [[[None; 3]; 3]; 2]);
    }

    #[test]
    fn invalid_spawn_vectors_are_omitted_as_a_unit_without_losing_the_actor() {
        let mut rig = Rig::default();
        let mut sink = rig.sink();
        sink.on_actor_open(&ActorChannelState {
            spawn_location: Some(FVector {
                x: 1.0,
                y: f64::NAN,
                z: 3.0,
            }),
            spawn_velocity: Some(FVector {
                x: f64::MAX,
                y: 2.0,
                z: 3.0,
            }),
            spawn_rotation: Some(vrf_net::types::FRotator {
                pitch: 4.0,
                yaw: 5.0,
                roll: 6.0,
            }),
            ..channel_open(3, 42, 8)
        });
        let actor = &sink.records.actors[0];
        assert_eq!((actor.event, actor.actor_net_guid), ("open", 42));
        assert_eq!([actor.spawn_x, actor.spawn_y, actor.spawn_z], [None; 3]);
        assert_eq!([actor.spawn_vx, actor.spawn_vy, actor.spawn_vz], [None; 3]);
        assert_eq!(
            [actor.spawn_pitch, actor.spawn_yaw, actor.spawn_roll],
            [Some(4.0), Some(5.0), Some(6.0)]
        );
    }

    /// A static actor's close row, like its open row, gets no class_path from
    /// its own GUID path (the level's instance name, not a class).
    #[test]
    fn a_static_actors_close_row_does_not_fabricate_a_class_path_from_its_own_guid() {
        let mut rig = Rig::default();
        // The actor's own GUID path -- an instance name, e.g. what a level
        // placement looks like on the wire -- must not read back as a class.
        rig.cache
            .set_net_guid_path(42, "WindowShieldA1", None)
            .unwrap();
        let mut sink = rig.sink();

        // No archetype: `NetworkGuid(0)` is invalid, so `on_actor_open` never
        // registers a channel archetype for it.
        sink.on_actor_open(&channel_open(3, 42, 0));
        sink.on_actor_close(3, NetworkGuid(42), false);

        assert_eq!(sink.records.actors[0].class_path, None, "open row");
        assert_eq!(
            sink.records.actors[1].class_path, None,
            "close row must agree with the open row, not fabricate a class \
             from the actor's own instance-name path"
        );
    }

    #[test]
    fn destroyed_channel_archetypes_are_retired_but_dormant_ones_survive() {
        for retain in [true, false] {
            let mut rig = Rig::default();
            let mut sink = rig.sink();
            sink.set_retain_rows(retain);
            sink.on_actor_open(&channel_open(3, 42, 8));
            sink.on_actor_open(&channel_open(4, 43, 9));
            sink.on_actor_close(3, NetworkGuid(42), false);
            sink.on_actor_close(4, NetworkGuid(43), true);
            assert_eq!((sink.stats.actor_opens, sink.stats.actor_closes), (2, 2));
            assert_eq!(sink.records.actors.len(), if retain { 4 } else { 0 });
            assert_eq!(
                channel_archetype(sink.channel_state, 3, NetworkGuid(42)),
                None
            );
            assert_eq!(
                channel_archetype(sink.channel_state, 4, NetworkGuid(43)),
                Some(NetworkGuid(9))
            );
        }
    }

    /// `Subject` and `SpawnedCharacter` are captured on the bomb PlayerState and
    /// on Swiftplay's (through `canonical_group`). A 0 is a disconnect, never a
    /// body; a reconnect's pawn is appended and a repeat moves to the end, so
    /// the last is the current body; `PossessedCharacter` (a camera, drone or
    /// ability pawn) never enters the history.
    #[test]
    fn player_identity_keeps_the_spawned_body() {
        const SWIFT: &str = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_PlayerState.Swiftplay_EoRCredits_PlayerState_C";
        const SPAWNED: &str = "SpawnedCharacter";
        const POSSESSED: &str = "PossessedCharacter";
        for (path, writes, want) in [
            (BOMB_PLAYER_STATE, vec![(SPAWNED, 576)], vec![576]),
            (SWIFT, vec![(SPAWNED, 576)], vec![576]),
            (
                BOMB_PLAYER_STATE,
                vec![(SPAWNED, 1368), (SPAWNED, 0)],
                vec![1368],
            ),
            (
                BOMB_PLAYER_STATE,
                vec![(SPAWNED, 1510), (SPAWNED, 0), (SPAWNED, 45530)],
                vec![1510, 45530],
            ),
            (
                BOMB_PLAYER_STATE,
                vec![(SPAWNED, 7), (SPAWNED, 8), (SPAWNED, 7), (SPAWNED, 7)],
                vec![8, 7],
            ),
            (BOMB_PLAYER_STATE, vec![(SPAWNED, 0)], vec![]),
            (
                BOMB_PLAYER_STATE,
                vec![(SPAWNED, -1), (SPAWNED, i64::from(u32::MAX) + 2)],
                vec![],
            ),
            (BOMB_PLAYER_STATE, vec![(POSSESSED, 412)], vec![]),
            (
                BOMB_PLAYER_STATE,
                vec![(SPAWNED, 20), (POSSESSED, 20), (POSSESSED, 412)],
                vec![20],
            ),
        ] {
            let mut rig = Rig::default();
            let mut sink = rig.sink();
            sink.set_current_group_path(Arc::from(path));
            sink.current_actor_guid = 42;
            sink.record_player_identity(Some("Subject"), Some("uuid-here"), None);
            for &(name, guid) in &writes {
                sink.record_player_identity(Some(name), None, Some(guid));
            }
            let entry = &sink.channel_state.players[&42];
            assert_eq!(entry.subject.as_deref(), Some("uuid-here"), "{path}");
            assert_eq!(entry.character_net_guids, want, "{path} {writes:?}");
        }
    }

    /// The aggregate does not inherit the 32-line window's cap: 100 failed
    /// blocks stay 100 in the aggregate while the line list stops at 32.
    #[test]
    fn failures_past_the_line_cap_are_all_aggregated() {
        let mut rig = Rig::default();
        rig.state.enable_failure_aggregate(false);
        let mut sink = rig.sink();
        sink.set_current_group_path(Arc::from("/Script/ShooterGame.AresAbilitySystemComponent"));
        for i in 0..100 {
            sink.on_stream_failure(abandoned_tail(i % 2));
        }

        assert_eq!(
            sink.channel_state.stream_failures().len(),
            32,
            "the line window stays capped"
        );
        let agg = sink.channel_state.failures.as_ref().unwrap();
        assert_eq!(agg.total_failures(), 100, "the aggregate never caps");
        assert_eq!(agg.real_loss(), 100);
        // Two cells: consumed_bits is a key dimension, so the 50 failures that
        // stopped at 0 and the 50 that stopped at 1 stay apart, and each cell
        // still counts its whole population.
        let cells = agg.cells_sorted();
        assert_eq!(cells.len(), 2, "two distinct consumed values, two cells");
        let counted: u64 = cells.iter().map(|(_, cell)| cell.count).sum();
        assert_eq!(counted, 100, "the cells together hold every failure");
        for (key, cell) in &cells {
            assert_eq!(cell.count, 50, "{:?}", key.consumed_bits);
        }
        assert_eq!(
            cells[0].0.cause,
            vrf_net::pipeline::StreamFailureCause::AbandonedTail
        );
        assert_eq!(cells[0].0.record_handle, Some(3));
    }

    /// A preserved unresolved RPC failure and a genuinely lost RepLayout
    /// failure must land in separate aggregate buckets, so real loss is never
    /// inflated by payloads that are on disk as preservation rows.
    #[test]
    fn preserved_unresolved_failures_are_separated_from_real_loss() {
        let mut rig = Rig::default();
        rig.state.enable_failure_aggregate(true);
        let mut sink = rig.sink();
        sink.set_current_group_path(Arc::from("AbilitiesAndBuffsComponent"));

        // The framing layer's exact sequence for an unresolved block:
        // on_stream_failure, then on_unresolved_class_net_cache_payload.
        let unresolved = unresolved_failure(9, 64);
        for _ in 0..40 {
            sink.on_stream_failure(unresolved);
            sink.on_unresolved_class_net_cache_payload(unresolved, &[0xDE, 0xAD]);
        }

        // ...plus a real RepLayout loss.
        sink.set_current_group_path(Arc::from("/Script/ShooterGame.AresAbilitySystemComponent"));
        sink.on_stream_failure(abandoned_tail(185));

        let agg = sink.channel_state.failures.as_ref().unwrap();
        assert_eq!(agg.total_failures(), 41);
        assert_eq!(agg.preserved_unresolved(), 40);
        assert_eq!(agg.real_loss(), 1, "only the RepLayout block is loss");
        let cells = agg.cells_sorted();
        assert_eq!(cells.len(), 2);
        // Sorted by count: the preserved cell first, its samples carrying the
        // real payload bytes recorded by on_unresolved.
        assert_eq!(
            cells[0].0.cause,
            vrf_net::pipeline::StreamFailureCause::UnresolvedFunctionCount
        );
        assert_eq!(cells[0].1.samples.len(), 3, "sample cap, not 40");
        assert_eq!(cells[0].1.samples[0].payload_hex.as_deref(), Some("dead"));
        assert_eq!(cells[1].0.kind, vrf_net::pipeline::StreamKind::RepLayout);
        assert_eq!(
            cells[1].0.group_path.as_ref(),
            "/Script/ShooterGame.AresAbilitySystemComponent"
        );
    }

    #[test]
    fn rep_layout_tail_failure_sample_keeps_partial_byte_and_cap() {
        let mut rig = Rig::default();
        rig.state.enable_failure_aggregate(true);
        let mut sink = rig.sink();
        sink.set_current_group_path(Arc::from("Group"));
        let mut raw = [0xff; 97];
        raw[0] = 0xf8;
        let mut base = BitReader::with_bit_len(&raw, 3 + 769).unwrap();
        base.skip_bits(3).unwrap();

        let tail = |bit_count| StreamFailure {
            kind: vrf_net::pipeline::StreamKind::Rpc,
            actor_net_guid: NetworkGuid(7),
            bit_count,
            function_count: 0,
            consumed_bits: 0,
            remaining_bits: u64::from(bit_count),
            cause: StreamFailureCause::UnverifiedRepLayoutTail,
            record_handle: None,
            record_offset: None,
            payload_preserved: true,
        };
        // Empty and short windows do not contribute even a prefix.
        for bits in [0, 770] {
            sink.on_rep_layout_tail_failure_payload(tail(bits), base.clone());
        }
        for bit_count in [13, 768, 769] {
            let failure = tail(bit_count);
            sink.on_stream_failure(failure);
            sink.on_rep_layout_tail_failure_payload(failure, base.clone());
        }

        let agg = sink.channel_state.failures.as_ref().unwrap();
        assert_eq!(agg.total_failures(), 3);
        assert_eq!(agg.preserved_unresolved(), 3);
        let cell = agg.cells_sorted()[0].1;
        let samples = &cell.samples;
        assert_eq!(
            samples.iter().map(|s| s.bit_count).collect::<Vec<_>>(),
            [13, 768, 769]
        );
        assert_eq!(samples[0].payload_hex.as_deref(), Some("ff1f"));
        assert!(!samples[0].payload_truncated);
        let capped = "ff".repeat(96);
        assert_eq!(samples[1].payload_hex.as_deref(), Some(capped.as_str()));
        assert!(!samples[1].payload_truncated);
        assert_eq!(samples[2].payload_hex.as_deref(), Some(capped.as_str()));
        assert!(samples[2].payload_truncated);
    }

    /// Taking the aggregate drains it, so a checkpoint pass that creates one
    /// channel state per chunk cannot double-count a chunk's failures into
    /// the caller's totals.
    #[test]
    fn taking_the_aggregate_drains_it() {
        let mut rig = Rig::default();
        rig.state.enable_failure_aggregate(false);
        let mut sink = rig.sink();
        sink.set_current_group_path(Arc::from("SomeGroup"));
        sink.on_stream_failure(abandoned_tail(8));

        let taken = sink.channel_state.take_failure_aggregate();
        assert_eq!(taken.total_failures(), 1);
        assert!(
            sink.channel_state.failures.is_none(),
            "taking disables the drained aggregate"
        );
    }

    #[test]
    fn checkpoint_block_spans_include_every_emitted_child_and_empty_block() {
        let mut rig = Rig::default();
        rig.declare_group(1, "ActorGroup", 4, []);
        rig.cache.set_net_guid_path(9, "ActorGroup", None).unwrap();
        let mut sink = rig.sink();
        sink.enable_checkpoint_block_context(
            vrf_export::CheckpointIdentity::new(2, "duplicate-id"),
            100,
            7,
        );
        sink.time_ms = 12;
        sink.packet_id = 3;
        let header = actor_block(true);
        sink.on_content_block(4, NetworkGuid(9), &header);
        sink.push_field(|_| FieldValues {
            field_name: Some(Arc::from("raw-parent")),
            bit_count: 8,
            raw_bits: Some(SmallVec::from_slice(&[0xaa])),
            ..Default::default()
        });
        sink.push_field(|_| FieldValues {
            field_name: Some(Arc::from("typed-child")),
            value: FieldValue::I64(5),
            ..Default::default()
        });
        sink.on_content_block(4, NetworkGuid(9), &header);
        assert_eq!(sink.records.checkpoint_blocks.len(), 2);
        let first = &sink.records.checkpoint_blocks[0];
        assert_eq!(
            (
                first.block_index,
                first.field_row_start,
                first.field_row_count
            ),
            (7, 100, 2)
        );
        assert_eq!(first.checkpoint.checkpoint_index, 2);
        assert_eq!(first.group_resolution_source, "actor_guid_path");
        assert!(!first.resolution_memo_hit);
        let empty = &sink.records.checkpoint_blocks[1];
        assert_eq!(
            (
                empty.block_index,
                empty.field_row_start,
                empty.field_row_count
            ),
            (8, 102, 0)
        );
        assert!(empty.resolution_memo_hit);
        assert_eq!(empty.group_resolution_source, "actor_guid_path");
        let explicit_delete = ContentBlockHeader {
            is_deleted: true,
            object_net_guid: NetworkGuid(10),
            outer_net_guid: NetworkGuid(9),
            ..Default::default()
        };
        sink.on_deleted_block(4, NetworkGuid(9), &explicit_delete);
        let invalid_class_delete = ContentBlockHeader {
            has_class_net_guid: true,
            ..explicit_delete
        };
        sink.on_deleted_block(4, NetworkGuid(9), &invalid_class_delete);
        assert_eq!(sink.records.checkpoint_blocks[2].class_net_guid, None);
        assert_eq!(sink.records.checkpoint_blocks[3].class_net_guid, Some(0));
        assert_eq!(
            sink.records.fields[0].raw_bits.as_deref(),
            Some(&[0xaa][..])
        );
        assert_eq!(sink.records.fields[1].value_i64(), Some(5));
    }
}
