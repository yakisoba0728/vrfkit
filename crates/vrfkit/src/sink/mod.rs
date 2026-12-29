//! Convert network callbacks to export records. Unresolved ClassNetCache
//! blocks have a marked raw row. A failed stream walk can keep earlier
//! rows and lose the suffix, so check framing and stream-failure counters.
//! Diagnostics count rows without materializing every value. Validation
//! checks framing and tail disposition.

mod blobs;
mod failure_stats;
mod field_names;
mod intern;
mod measured_routes;
mod paths;
mod rpc;
pub(crate) use rpc::{declares_life_change, may_follow_rpc_params, rpc_parameter_group};
mod stream;

pub use failure_stats::{FailureAggregate, MAX_FAILURE_CELLS};

use std::sync::Arc;

use smallvec::SmallVec;
use vrf_decode::{
    ArrayDecodeStats, GroupHashState, OVERLAY_HANDLE_TABLE, OVERLAY_TABLE, OverlayResolution,
    OverlayStats, OverlayTable, group_hash_state, validate_overlay_resolved,
};
use vrf_export::{
    ActorRecord, CheckpointBlockRecord, CheckpointIdentity, FieldRecord, FieldValue,
    MovementProvenance, MovementRecord, PartialRecord,
};
use vrf_net::net_guid::GuidPathSink;
use vrf_net::pipeline::ContentBlockContext;
use vrf_net::types::NetworkGuid;
use vrf_schema::{FxHashMap, NetGuidCache};

use field_names::FieldNameMemo;
use intern::NameInterner;
pub(crate) use measured_routes::ArrayRoutePlan;
use measured_routes::MeasuredArrayRoute;
use paths::{BlockPathMemo, ChannelArchetype};

static TABLE: OverlayTable = OverlayTable::with_handles(&OVERLAY_TABLE, &OVERLAY_HANDLE_TABLE);

const MAX_STREAM_FAILURE_RECORDS: usize = 32;

/// Manifest identity from BombPlayerState Subject and SpawnedCharacter.
#[derive(Debug, Clone, Default)]
pub struct PlayerIdentity {
    pub subject: Option<String>,
    /// Distinct nonzero character GUIDs ordered by their last write.
    pub character_net_guids: Vec<u32>,
}

/// A nested container is decoded while the outer walk's fields are borrowed.
#[derive(Debug, Clone, Default)]
struct ArrayDecoders {
    outer: vrf_decode::StructArrayDecoder,
    nested: vrf_decode::StructArrayDecoder,
}

/// State and decoder storage shared by successive packet sinks.
#[derive(Debug, Clone, Default)]
pub struct ChannelState {
    /// channel_index -> archetype, stamped with its actor ([`ChannelArchetype`]).
    archetypes: FxHashMap<u32, ChannelArchetype>,
    block_paths: BlockPathMemo,
    /// Shared by block and RPC parameter lookups on memo misses.
    path_scratch: String,
    field_names: FieldNameMemo,
    /// The RPC parameter declaration is shared across controllers. Slot
    /// writes can change a checksum without moving the containing group.
    movement_declaration: Option<((u64, u64), bool)>,
    /// Reused via `ExportSink::with_array_decoders`, including after a refusal.
    arrays: ArrayDecoders,
    names: NameInterner,
    effects: rpc::EffectMemo,
    /// First stream failures, capped at [`MAX_STREAM_FAILURE_RECORDS`].
    stream_failures: Vec<String>,
    /// Opt-in for `diag`; `None` elsewhere, so export pays no sampling cost.
    failures: Option<FailureAggregate>,
    /// PlayerState actor NetGUID -> [`PlayerIdentity`], filled by `on_field`.
    players: FxHashMap<u32, PlayerIdentity>,
}

impl ChannelState {
    /// Delay formatting until a diagnostic slot is available.
    pub fn push_stream_failure(&mut self, line: impl FnOnce() -> String) {
        if self.stream_failures.len() < MAX_STREAM_FAILURE_RECORDS {
            self.stream_failures.push(line());
        }
    }

    #[must_use]
    pub fn stream_failures(&self) -> &[String] {
        &self.stream_failures
    }

    /// Enable bounded failure aggregation for a diagnostic pass.
    pub fn enable_failure_aggregate(&mut self, retain_payloads: bool) {
        self.failures = Some(FailureAggregate::new(retain_payloads));
    }

    /// Drain the completed pass and disable further aggregation.
    #[must_use]
    pub fn take_failure_aggregate(&mut self) -> FailureAggregate {
        self.failures.take().unwrap_or_default()
    }

    /// Captured player identities, for the manifest `players` array.
    #[cfg(feature = "export")]
    #[must_use]
    pub fn into_players(self) -> FxHashMap<u32, PlayerIdentity> {
        self.players
    }
}

/// Counters for one pass. Empty-trailer variants retain the final zero
/// byte in the raw parent. Declaration refusals retain the parent alone.
#[derive(Debug, Clone, Default)]
pub struct ExportStats {
    /// Rows in the main or checkpoint fields table, including expanded children.
    pub fields_emitted: u64,
    /// These four callback counts must agree with the matching network counters.
    pub rpcs_emitted: u64,
    pub actor_opens: u64,
    pub actor_closes: u64,
    pub content_blocks: u64,
    pub overlay: OverlayStats,
    pub array: ArrayDecodeStats,
    /// Opaque 24-bit TrackedRewards variants with no child rows.
    pub tracked_rewards_opaque_empty_variants: u64,
    pub active_blinds_empty_trailers: u64,
    pub visible_character_overrides_empty_trailers: u64,
    pub focus_projectiles_empty_trailers: u64,
    /// Nested EffectLocations inside AbilityCastsThisRound.
    pub ability_effect_locations_empty_trailers: u64,
    pub focus_projectiles_declaration_refusals: u64,
    pub actor_list_actors_empty_trailers: u64,
    pub actor_list_actors_declaration_refusals: u64,
    pub playspace_auth_playspaces_empty_trailers: u64,
    pub playspace_auth_playspaces_declaration_refusals: u64,
    pub attach_children_empty_trailers: u64,
    pub attach_children_declaration_refusals: u64,
    pub attachment_data_assets_empty_trailers: u64,
    pub attachment_data_assets_declaration_refusals: u64,
    /// EffectContainer parameters rendered as JSON, excluding array leaves.
    pub effect_blobs_decoded: u64,

    /// Expanded RoundResults, TeamEconomy and RoundInfos parents.
    pub struct_blobs_decoded: u64,

    /// Child rows emitted from MultiItemSlot.MultiContents.
    pub multi_contents_items_emitted: u64,

    /// RPC rows from unresolved ability payloads and verified RepLayout tails.
    pub cnc_rpcs_emitted: u64,

    /// Unresolved AbilitiesAndBuffsComponent payloads offered to the 34-function walk.
    pub cnc_bruteforce_payloads_attempted: u64,

    /// Attempts that retained only the original preservation row.
    pub cnc_bruteforce_payloads_unwalked: u64,

    /// Post-RepLayout ClassNetCache tails decoded under verified component
    /// provenance and strict one-RPC framing.
    pub rep_layout_cnc_tails_decoded: u64,

    /// Post-RepLayout tails retained whole because their provenance or framing
    /// was not sufficient for the verified decoder.
    pub rep_layout_cnc_tails_preserved: u64,

    /// Failed struct decodes retain the parent row.
    pub struct_blobs_failed: u64,

    pub struct_blob_first_error: Option<String>,

    /// Soft component errors plus hard RPC failures.
    pub movement_rpc_errors: u64,

    pub movement_first_error: Option<String>,

    /// Unexpected properties at either movement framing level and their
    /// payload bits. The one-bit fast-forward flag is counted separately.
    pub movement_skipped_properties: u64,
    pub movement_skipped_property_bits: u64,
    pub movement_fast_forward_flags: u64,

    /// Component outcomes exclude failures before component framing.
    pub movement_component_streams: u64,
    pub movement_component_complete: u64,
    pub movement_component_errors: u64,
    pub movement_component_empty: u64,
    /// Valid byte-array envelopes, counted before decoding their contents.
    pub movement_component_envelopes: u64,
    pub movement_component_payload_bytes: u64,
    pub movement_component_unused_bits: u64,
    /// Recognized input and discrepancy headers, even for unsupported bodies.
    pub movement_component_input_headers: u64,
    pub movement_component_discrepancy_headers: u64,

    /// Incomplete RPC parameter walks retain earlier parameters and the full RPC.
    pub truncated_rpcs: u64,

    /// Walks begun after resolving a function name and reading the checksum flag.
    pub rpc_param_walks: u64,

    /// Full suffix length after a zero handle when more than one bit remains.
    /// Includes custom-delta data. The original RPC retains every bit.
    pub rpc_suffix_bits_dropped: u64,

    /// Failed typed leaves and clean array walks refused during projection,
    /// including one refusal per walk with duplicate indices or handles.
    /// Refused arrays keep their raw parent.
    pub array_leaf_decode_errors: u64,

    /// Member and container declarations refused by a name, checksum,
    /// width or overlay guard. Count a failed life-change signature once,
    /// otherwise each failed rule selection. Strict routes also count
    /// the rejected walk as one decode error when its framing was clean.
    pub array_leaf_refusals: u64,

    /// Typed world-location children emitted from the guarded map-click array.
    pub targeting_world_locations_decoded: u64,

    /// Per-route counts include untyped leaves on routes that permit them.
    pub route_children_player_information: u64,
    pub route_children_tracked_rewards: u64,
    pub route_children_selected_v2: u64,
    pub route_children_kill_data: u64,
    pub route_children_server_active_effects: u64,
    pub route_children_requested_ignore_actors: u64,
    pub route_children_active_blinds: u64,
    pub route_children_projectile_path: u64,
    pub route_children_focus_projectiles: u64,
    pub route_children_visible_character_overrides: u64,
    pub route_children_auth_using_characters: u64,
    pub route_children_spawned_attributes: u64,
    pub route_children_spotted_characters: u64,
    pub route_children_ability_effect_locations: u64,
    pub route_children_actor_list_actors: u64,
    pub route_children_playspace_auth_playspaces: u64,
    pub route_children_attach_children: u64,
    pub route_children_attachment_data_assets: u64,
}

/// Exhaustive destructuring keeps new counters from silently disappearing.
macro_rules! export_counters {
    ($($prefix:literal $ty:ident $(.$place:ident)? { $($field:ident),* } except { $($skip:ident),* })*) => {
        impl ExportStats {
            /// Every numeric counter by its published name.
            pub(crate) fn counters(&self) -> Vec<(&'static str, u64)> {
                let mut all = Vec::new();
                $({
                    let $ty { $(ref $field,)* $($skip: _,)* } = (*self)$(.$place)?;
                    all.extend([$((concat!($prefix, stringify!($field)), *$field)),*]);
                })*
                all
            }

            /// [`Self::counters`], writable.
            #[cfg(all(test, feature = "export"))]
            pub(crate) fn counters_mut(&mut self) -> Vec<(&'static str, &mut u64)> {
                let mut all = Vec::new();
                $({
                    let $ty { $(ref mut $field,)* $($skip: _,)* } = (*self)$(.$place)?;
                    all.extend([$((concat!($prefix, stringify!($field)), $field)),*]);
                })*
                all
            }
        }
    };
}

export_counters! {
    "" ExportStats {
        fields_emitted, rpcs_emitted, actor_opens, actor_closes, content_blocks,
        tracked_rewards_opaque_empty_variants, active_blinds_empty_trailers,
        visible_character_overrides_empty_trailers, focus_projectiles_empty_trailers, focus_projectiles_declaration_refusals,
        actor_list_actors_empty_trailers, actor_list_actors_declaration_refusals,
        playspace_auth_playspaces_empty_trailers, playspace_auth_playspaces_declaration_refusals,
        attach_children_empty_trailers, attach_children_declaration_refusals,
        attachment_data_assets_empty_trailers, attachment_data_assets_declaration_refusals,
        ability_effect_locations_empty_trailers,
        effect_blobs_decoded,
        struct_blobs_decoded, multi_contents_items_emitted, cnc_rpcs_emitted,
        cnc_bruteforce_payloads_attempted, cnc_bruteforce_payloads_unwalked,
        rep_layout_cnc_tails_decoded, rep_layout_cnc_tails_preserved, struct_blobs_failed,
        movement_rpc_errors, movement_skipped_properties, movement_skipped_property_bits,
        movement_fast_forward_flags, movement_component_streams, movement_component_complete,
        movement_component_errors, movement_component_empty, movement_component_envelopes,
        movement_component_payload_bytes, movement_component_unused_bits,
        movement_component_input_headers, movement_component_discrepancy_headers,
        truncated_rpcs, rpc_param_walks, rpc_suffix_bits_dropped,
        array_leaf_decode_errors, array_leaf_refusals, targeting_world_locations_decoded,
        route_children_player_information, route_children_tracked_rewards,
        route_children_selected_v2, route_children_kill_data, route_children_server_active_effects,
        route_children_requested_ignore_actors, route_children_active_blinds,
        route_children_projectile_path, route_children_focus_projectiles,
        route_children_visible_character_overrides, route_children_auth_using_characters,
        route_children_spawned_attributes, route_children_spotted_characters,
        route_children_ability_effect_locations, route_children_actor_list_actors,
        route_children_playspace_auth_playspaces, route_children_attach_children,
        route_children_attachment_data_assets
    } except { overlay, array, struct_blob_first_error, movement_first_error }
    "overlay_" OverlayStats.overlay {
        decoded_ok, decoded_err, raw_or_skip, not_in_table, no_field_name, handle_conflicts_refused
    } except { error_report }
    "array_" ArrayDecodeStats.array {
        elements_decoded, fields_emitted, truncations, errors, unconsumed_nested_bits,
        unconsumed_root_bits, implicit_terminations
    } except {}
}

impl ExportStats {
    // Charge all attempted leaves, including the prefix of a broken walk.
    // A duplicate is a projection failure only if the framing was clean.
    fn accept_array<T>(&mut self, walk: &ArrayDecodeStats, rows: Option<T>) -> Option<T> {
        self.array.merge_from(walk);
        if !walk.is_clean() {
            return None;
        }
        if rows.is_none() {
            self.array_leaf_decode_errors += 1;
        }
        rows
    }

    /// Validate a plain diagnostic field in place.
    fn check_plain_field(
        &mut self,
        resolution: OverlayResolution,
        group: &str,
        name: Option<&str>,
        reader: vrf_bitio::BitReader<'_>,
        bit_count: u32,
    ) {
        validate_overlay_resolved(
            resolution,
            group,
            name,
            reader,
            bit_count,
            &mut self.overlay,
        );
        self.fields_emitted += 1;
    }

    /// Count successful reads and soft errors up to a hard failure, then
    /// the hard failure itself. The summary keeps the first loss.
    pub fn record_movement_decode(
        &mut self,
        r: &vrf_movement::RpcDecodeResult,
        failure: Option<&vrf_movement::MovementError>,
    ) {
        let vrf_movement::RpcDecodeResult {
            total_moves: _,
            update_count: _,
            error_count,
            skipped_properties,
            skipped_property_bits,
            fast_forward_flags,
            component_streams,
            component_complete,
            component_errors,
            component_empty,
            component_envelopes,
            component_payload_bytes,
            component_unused_bits,
            component_input_headers,
            component_discrepancy_headers,
        } = *r;
        self.movement_skipped_properties += u64::from(skipped_properties);
        self.movement_skipped_property_bits += skipped_property_bits;
        self.movement_fast_forward_flags += u64::from(fast_forward_flags);
        self.movement_component_streams += u64::from(component_streams);
        self.movement_component_complete += u64::from(component_complete);
        self.movement_component_errors += u64::from(component_errors);
        self.movement_component_empty += u64::from(component_empty);
        self.movement_component_envelopes += u64::from(component_envelopes);
        self.movement_component_payload_bytes += component_payload_bytes;
        self.movement_component_unused_bits += component_unused_bits;
        self.movement_component_input_headers += u64::from(component_input_headers);
        self.movement_component_discrepancy_headers += u64::from(component_discrepancy_headers);
        if error_count > 0 {
            self.movement_rpc_errors = self
                .movement_rpc_errors
                .saturating_add(u64::from(error_count));
            self.movement_first_error.get_or_insert_with(|| {
                format!("{error_count} movement decode error(s) in one RPC batch")
            });
        }
        if let Some(e) = failure {
            self.movement_rpc_errors = self.movement_rpc_errors.saturating_add(1);
            self.movement_first_error
                .get_or_insert_with(|| e.to_string());
        }
    }
}

#[cfg(test)]
mod stats_tests {
    use super::ExportStats;
    use vrf_movement::{MovementError, RpcDecodeResult};

    #[test]
    fn movement_missing_array_terminator_preserves_raw_rpc_evidence() {
        use super::test_fixtures::Rig;
        use std::sync::Arc;
        use vrf_net::field::FieldSink;

        let data = [0x08, 0x20, 0x04, 0, 0];
        let path = "/Script/Test.Movement_ClassNetCache";
        let mut rig = Rig::default();
        rig.declare_movement();
        let mut sink = rig.sink();
        sink.set_current_group_path(Arc::from(path));
        let reader = vrf_bitio::BitReader::with_bit_len(&data, 33).unwrap();

        sink.on_rpc(0, 33, reader);

        assert_eq!(sink.stats.movement_rpc_errors, 1);
        assert_eq!(rig.records.fields.len(), 1);
        assert_eq!(rig.records.fields[0].bit_count, 33);
        assert_eq!(
            rig.records.fields[0].raw_bits.as_deref(),
            Some(data.as_slice())
        );
    }

    fn batch(error_count: u32, t: [u32; 9]) -> RpcDecodeResult {
        RpcDecodeResult {
            error_count,
            component_streams: t[0],
            component_complete: t[1],
            component_errors: t[2],
            component_empty: t[3],
            component_envelopes: t[4],
            component_payload_bytes: t[5].into(),
            component_unused_bits: t[6].into(),
            component_input_headers: t[7],
            component_discrepancy_headers: t[8],
            ..Default::default()
        }
    }

    #[test]
    fn native_tallies_sum_field_by_field_without_recounting_errors() {
        let mut s = ExportStats::default();
        s.record_movement_decode(&batch(0, [1, 2, 3, 4, 5, 6, 7, 8, 9]), None);
        s.record_movement_decode(&batch(1, [10, 20, 30, 40, 50, 60, 70, 80, 90]), None);
        s.record_movement_decode(
            &RpcDecodeResult::default(),
            Some(&MovementError::ErrorSentinel),
        );
        let tallies = [
            s.movement_component_streams,
            s.movement_component_complete,
            s.movement_component_errors,
            s.movement_component_empty,
            s.movement_component_envelopes,
            s.movement_component_payload_bytes,
            s.movement_component_unused_bits,
            s.movement_component_input_headers,
            s.movement_component_discrepancy_headers,
        ];
        assert_eq!(tallies, [11, 22, 33, 44, 55, 66, 77, 88, 99]);
        let counters = s.counters();
        assert!(counters.contains(&("movement_component_input_headers", 88)));
        assert!(counters.contains(&("movement_component_discrepancy_headers", 99)));
        assert_eq!(s.movement_rpc_errors, 2, "the soft error and the Err");
    }

    #[test]
    fn movement_errors_count_every_occurrence_and_keep_the_first() {
        let mut s = ExportStats::default();
        s.record_movement_decode(&batch(0, [0; 9]), None);
        assert_eq!(s.movement_rpc_errors, 0);
        assert!(s.movement_first_error.is_none());
        s.record_movement_decode(&batch(3, [0; 9]), None);
        s.record_movement_decode(
            &RpcDecodeResult::default(),
            Some(&MovementError::InvalidMagic(0x00)),
        );
        assert_eq!(s.movement_rpc_errors, 4);
        assert_eq!(
            s.movement_first_error.as_deref(),
            Some("3 movement decode error(s) in one RPC batch")
        );

        let mut hard = ExportStats::default();
        hard.record_movement_decode(
            &RpcDecodeResult::default(),
            Some(&MovementError::ErrorSentinel),
        );
        assert_eq!(hard.movement_rpc_errors, 1);
        assert_eq!(
            hard.movement_first_error.as_deref(),
            Some("movement error sentinel was set")
        );
    }

    #[test]
    fn a_later_struct_blob_failure_keeps_the_first_error() {
        use std::sync::Arc;
        use vrf_bitio::BitReader;
        use vrf_net::field::FieldSink;
        let group = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
        let mut rig = super::test_fixtures::Rig::default();
        let export_group = vrf_schema::NetFieldExportGroup::new(group.into(), 7, 8);
        rig.cache.add_export_group(export_group).unwrap();
        let field = vrf_schema::NetFieldExport {
            handle: 1,
            compatible_checksum: 0,
            name: "RoundResults".into(),
        };
        assert!(rig.cache.set_field_on_group(7, field).unwrap());
        let mut sink = rig.sink();
        sink.set_current_group_path(Arc::from(group));
        for bits in [3u32, 40] {
            sink.on_field(
                1,
                bits,
                BitReader::with_bit_len(&[0xFF; 8], u64::from(bits)).unwrap(),
            );
        }
        assert_eq!(sink.stats.struct_blobs_failed, 2);
        let first = sink.stats.struct_blob_first_error.as_deref().unwrap();
        assert!(
            first.contains("needed 8 bit(s) at position 0 of 3"),
            "{first}"
        );
    }
}

/// Optional reader provenance, omitted in export and counts modes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum MovementCapture {
    #[default]
    Rows,
    Provenance,
    Wire,
    Counts,
}

/// Packet buffers cleared on reuse by [`ExportSink::new`].
#[derive(Debug, Default)]
pub struct RecordBuffers {
    pub fields: Vec<FieldRecord>,
    payloads: rpc::PayloadPool,
    pub wire: Option<Box<crate::wire::Capture>>,
    pub movement: Vec<MovementRecord>,
    /// Decoded without materializing rows in diagnostics and counts mode.
    pub omitted_movement: u64,
    /// Companion rows are collected only for consumers that request them.
    pub movement_provenance: Vec<MovementProvenance>,
    pub movement_wire: Vec<vrf_movement::MovementWire>,
    pub movement_capture: MovementCapture,
    pub actors: Vec<ActorRecord>,
    pub partials: Vec<PartialRecord>,
    pub checkpoint_blocks: Vec<CheckpointBlockRecord>,
}

impl RecordBuffers {
    pub fn movement_count(&self) -> u64 {
        self.omitted_movement + self.movement.len() as u64
    }

    pub fn set_wire_capture(&mut self, routes: crate::wire::Routes, branch: &str) {
        self.wire = (routes != crate::wire::Routes::NONE)
            .then(|| Box::new(crate::wire::Capture::new(branch, routes)));
    }

    pub fn finish_wire_block(&mut self, cache: &NetGuidCache) {
        if let Some(wire) = &mut self.wire {
            wire.block(cache, &self.fields);
        }
    }
}

// One packet can deliver several independently reassembled bunches. Bound
// the rows retained until the pass can call the drain, including their text.
const MAX_PACKET_FIELD_BYTES: usize = 64 * 1024 * 1024;

/// Framing alone provides network counts.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SinkMode {
    Rows,
    Counts,
    Framing,
}

impl SinkMode {
    fn retain_rows(self) -> bool {
        self == Self::Rows
    }
}

/// Packet sink with a mutable schema cache for inline GUID registrations.
pub struct ExportSink<'a> {
    pub cache: &'a mut NetGuidCache,
    /// A refusal from an infallible sink callback. The pass returns it
    /// before exposing a packet built with missing schema or rows.
    pub(crate) schema_error: Option<vrf_schema::SchemaError>,
    packet_field_bytes: usize,
    channel_state: &'a mut ChannelState,
    pub time_ms: u32,
    pub packet_id: u32,
    records: &'a mut RecordBuffers,
    pub(crate) mode: SinkMode,
    /// Pass totals updated in place.
    pub stats: &'a mut ExportStats,
    array_routes: ArrayRoutePlan,
    checkpoint_block_scope: Option<(CheckpointIdentity, u64, u32)>,

    current_channel: u32,
    current_actor_guid: u32,
    /// Absent on actor blocks.
    current_object_guid: Option<u32>,
    current_group_path: Arc<str>,
    /// Overlay hash prefix for the current group. Update both together.
    current_group_hash: GroupHashState,
    current_group_resolution_source: &'static str,
    current_function_count_source: &'static str,
    current_resolution_memo_hit: bool,
    current_movement_context: Option<ContentBlockContext>,
    /// Packet-local callback count, independent of the cumulative lent stats.
    next_rpc_index: u32,
}

impl<'a> ExportSink<'a> {
    /// Clear the reusable packet buffers while preserving pass totals.
    pub fn new(
        cache: &'a mut NetGuidCache,
        channel_state: &'a mut ChannelState,
        records: &'a mut RecordBuffers,
        stats: &'a mut ExportStats,
    ) -> Self {
        records.payloads.recycle(&mut records.fields);
        if let Some(wire) = &mut records.wire {
            wire.clear_packet();
        }
        records.movement.clear();
        records.omitted_movement = 0;
        records.movement_provenance.clear();
        records.movement_wire.clear();
        records.actors.clear();
        records.partials.clear();
        records.checkpoint_blocks.clear();
        let (current_group_path, current_group_hash) = empty_group();
        Self {
            cache,
            channel_state,
            time_ms: 0,
            packet_id: 0,
            records,
            stats,
            mode: SinkMode::Rows,
            schema_error: None,
            packet_field_bytes: 0,
            array_routes: ArrayRoutePlan::NONE,
            checkpoint_block_scope: None,
            current_channel: 0,
            current_actor_guid: 0,
            current_object_guid: None,
            current_group_path,
            current_group_hash,
            current_group_resolution_source: "unset",
            current_function_count_source: "unset",
            current_resolution_memo_hit: false,
            current_movement_context: None,
            next_rpc_index: 0,
        }
    }

    /// Apply the route plan selected once per replay.
    pub(crate) fn set_array_routes(&mut self, plan: ArrayRoutePlan) {
        self.array_routes = plan;
    }

    /// Whether this replay uses the member layouts measured on 13.10 and later.
    fn release_1310_layouts(&self) -> bool {
        self.array_routes.layout().is_release_1310()
    }

    /// Whether `route` may expand its parent in this replay.
    fn admits(&self, route: MeasuredArrayRoute) -> bool {
        self.array_routes.routes().admits(route)
    }

    pub(super) fn enable_checkpoint_block_context(
        &mut self,
        checkpoint: CheckpointIdentity,
        field_row_offset: u64,
        block_index_offset: u32,
    ) {
        if let Some(wire) = &mut self.records.wire {
            wire.set_checkpoint();
        }
        self.checkpoint_block_scope = Some((checkpoint, field_row_offset, block_index_offset));
    }

    /// Keep the group and its cached hash in sync.
    fn set_current_group_path(&mut self, path: Arc<str>) {
        self.current_group_hash = group_hash_state(&path);
        self.current_group_path = path;
    }

    /// Reuse the hash from a memoized path resolution.
    fn set_current_group_path_hashed(&mut self, path: Arc<str>, hash: GroupHashState) {
        debug_assert_eq!(hash, group_hash_state(&path));
        self.current_group_hash = hash;
        self.current_group_path = path;
    }

    /// Lend the decoders separately so the sink can emit the borrowed leaves.
    /// Route-specific early returns still trim outliers and return the scratch.
    fn with_array_decoders<T>(
        &mut self,
        walk: impl FnOnce(&mut Self, &mut ArrayDecoders) -> T,
    ) -> T {
        let mut arrays = std::mem::take(&mut self.channel_state.arrays);
        let result = walk(self, &mut arrays);
        arrays.outer.trim();
        arrays.nested.trim();
        self.channel_state.arrays = arrays;
        result
    }

    /// Stamp all rows with their block context. Stats-only modes can skip
    /// `build`, so keep decoding and accounting outside the closure.
    fn push_field(&mut self, build: impl FnOnce(&mut NameInterner) -> FieldValues) {
        self.stats.fields_emitted += 1;
        if !self.mode.retain_rows() || self.schema_error.is_some() {
            return;
        }
        let row = build(&mut self.channel_state.names);
        let record = FieldRecord {
            time_ms: self.time_ms,
            packet_id: self.packet_id,
            channel_index: self.current_channel,
            actor_net_guid: self.current_actor_guid,
            object_net_guid: self.current_object_guid,
            group_path: Arc::clone(&self.current_group_path),
            handle: row.handle,
            field_name: row.field_name,
            compatible_checksum: row.compatible_checksum,
            bit_count: row.bit_count,
            raw_bits: row.raw_bits,
            value: row.value,
        };
        let requested = self
            .packet_field_bytes
            .saturating_add(std::mem::size_of::<FieldRecord>())
            .saturating_add(record.variable_bytes());
        if requested > MAX_PACKET_FIELD_BYTES {
            self.schema_error = Some(vrf_schema::SchemaError::ResourceLimit {
                resource: "packet field bytes",
                requested,
                limit: MAX_PACKET_FIELD_BYTES,
            });
            return;
        }
        self.packet_field_bytes = requested;
        self.records.fields.push(record);
        if self.checkpoint_block_scope.is_some() {
            if let Some(block) = self.records.checkpoint_blocks.last_mut() {
                block.field_row_count += 1;
            }
        }
    }
}

/// A field row minus its block context; see [`ExportSink::push_field`].
#[derive(Debug, Default)]
struct FieldValues {
    handle: u32,
    field_name: Option<Arc<str>>,
    /// The replay's declared checksum for this handle; `None` (the default) for
    /// rows addressed inside a payload, such as array leaves and struct blobs.
    compatible_checksum: Option<u32>,
    bit_count: u32,
    raw_bits: Option<SmallVec<[u8; 16]>>,
    value: FieldValue,
}

/// Shared empty group and hash until the first block callback.
fn empty_group() -> (Arc<str>, GroupHashState) {
    use std::sync::OnceLock;
    static EMPTY: OnceLock<(Arc<str>, GroupHashState)> = OnceLock::new();
    let (path, hash) = EMPTY.get_or_init(|| {
        let path: Arc<str> = Arc::from("");
        let hash = group_hash_state(&path);
        (path, hash)
    });
    (Arc::clone(path), *hash)
}

impl GuidPathSink for ExportSink<'_> {
    /// Record a GUID -> path mapping the wire declared inline.
    fn register_path(&mut self, guid: u32, path: &str, outer_guid: NetworkGuid) {
        if self.schema_error.is_none() {
            self.schema_error = self
                .cache
                .set_net_guid_path(guid, path, Some(outer_guid))
                .err();
        }
    }

    fn path_for_guid(&self, guid: u32) -> Option<&str> {
        self.cache.get_path_by_guid(guid)
    }
}

/// Builders and adapters shared by the sink's test modules.
#[cfg(test)]
mod test_fixtures {
    use std::sync::Arc;

    use vrf_bitio::BitReader;
    use vrf_net::content::ContentBlockHeader;
    use vrf_net::field::FieldSink;
    use vrf_net::pipeline::ActorChannelState;
    use vrf_net::types::NetworkGuid;
    use vrf_schema::NetGuidCache;

    use super::{ArrayRoutePlan, ChannelState, ExportSink, ExportStats, RecordBuffers};

    impl ExportSink<'_> {
        /// Start a synthetic block with a resolved actor, subobject and group.
        pub(crate) fn test_block(&mut self, actor: u32, object: u32, path: &str) {
            self.current_channel = actor;
            self.current_actor_guid = actor;
            self.current_object_guid = Some(object);
            self.set_current_group_path(path.into());
        }

        pub(in crate::sink) fn set_retain_rows(&mut self, retain: bool) {
            self.mode = if retain {
                super::SinkMode::Rows
            } else {
                super::SinkMode::Counts
            };
        }

        /// Admit the structured-array routes measured for `branch`.
        pub(in crate::sink) fn enable_measured_array_routes(&mut self, branch: &str) {
            self.set_array_routes(ArrayRoutePlan::for_branch(branch));
        }

        pub(super) fn test_rpc(&mut self, handle: u32, raw: &[u8], width: u32) {
            let window = BitReader::with_bit_len(raw, width.into()).unwrap();
            self.on_rpc(handle, width, window);
        }

        pub(super) fn test_field(&mut self, handle: u32, raw: &[u8], width: u32) {
            let window = BitReader::with_bit_len(raw, width.into()).unwrap();
            self.on_field(handle, width, window);
        }

        pub(super) fn test_parameter(
            &mut self,
            rpc: u32,
            function: &str,
            slot: u32,
            bits: &[bool],
        ) {
            let (raw, width) = rpc_parameter(slot, bits);
            let payload = BitReader::with_bit_len(&raw, width.into()).unwrap();
            assert!(self.try_parse_rpc_params(rpc, payload, Some(function)));
        }

        pub(in crate::sink) fn try_parse_rpc_params(
            &mut self,
            rpc_handle: u32,
            reader: BitReader<'_>,
            function_name: Option<&str>,
        ) -> bool {
            self.try_parse_rpc_params_retaining(
                rpc_handle,
                reader,
                function_name.map(Arc::from).as_ref(),
            )
            .is_ok()
        }
    }

    /// What a sink borrows, owned by one test.
    #[derive(Default)]
    pub(super) struct Rig {
        pub(super) cache: NetGuidCache,
        pub(super) state: ChannelState,
        pub(super) records: RecordBuffers,
        pub(super) stats: ExportStats,
    }

    impl Rig {
        pub(super) fn declare_movement(&mut self) {
            self.declare_group(
                7,
                "/Script/Test.Movement_ClassNetCache",
                1,
                [(
                    0,
                    "ReplaysClientReceiveRemoteCharacterUpdatesSingleArrayNoAutonomous",
                    1_292_596_038,
                )],
            );
            self.declare_group(
                8,
                concat!(
                    "/Script/ShooterGame.ReplayPlayerController:",
                    "ReplaysClientReceiveRemoteCharacterUpdatesSingleArrayNoAutonomous"
                ),
                6,
                [
                    (0, "bIsReplayFastForwardImportant", 3_506_147_445),
                    (1, "RemoteCharacterUpdates", 3_517_287_995),
                    (2, "ShooterCharacterNetGuidValue", 1_346_155_746),
                    (3, "ComponentDataStream", 639_077_222),
                ],
            );
        }

        /// Install the group and its (handle, name, checksum) declarations.
        pub(super) fn declare_group<'a>(
            &mut self,
            index: u32,
            path: impl Into<String>,
            capacity: u32,
            fields: impl IntoIterator<Item = (u32, &'a str, u32)>,
        ) {
            crate::gameplay::tests::group_sized(&mut self.cache, index, path, capacity, fields);
        }

        pub(super) fn sink(&mut self) -> ExportSink<'_> {
            ExportSink::new(
                &mut self.cache,
                &mut self.state,
                &mut self.records,
                &mut self.stats,
            )
        }
    }

    #[test]
    fn packet_reuse_overwrites_the_whole_payload_including_padding() {
        let mut rig = Rig::default();
        let mut sink = rig.sink();
        sink.test_field(0, &[0xff; 24], 192);
        let first = sink.records.fields[0].raw_bits.as_ref().unwrap().as_ptr();

        let mut sink = rig.sink();
        sink.test_field(0, &[0xff; 24], 185);
        sink.test_field(0, &[0; 24], 192);
        let fields = &sink.records.fields;
        let reused = fields[0].raw_bits.as_ref().unwrap();
        assert_eq!(reused.as_ptr(), first);
        assert_eq!(&reused[..23], &[0xff; 23]);
        assert_eq!(reused[23], 1);
        assert_eq!(fields[1].raw_bits.as_deref(), Some(&[0; 24][..]));
    }

    #[test]
    fn a_packet_field_budget_includes_names_and_stops_allocating_after_refusal() {
        let mut rig = Rig::default();
        let mut sink = rig.sink();
        sink.packet_field_bytes =
            super::MAX_PACKET_FIELD_BYTES - std::mem::size_of::<vrf_export::FieldRecord>() - 2;
        sink.push_field(|_| super::FieldValues {
            field_name: Some("AB".into()),
            ..Default::default()
        });
        assert_eq!(sink.packet_field_bytes, super::MAX_PACKET_FIELD_BYTES);
        sink.push_field(|_| super::FieldValues::default());
        assert!(matches!(
            sink.schema_error,
            Some(vrf_schema::SchemaError::ResourceLimit {
                resource: "packet field bytes",
                ..
            })
        ));
        sink.push_field(|_| panic!("packet must not retain further records"));
        assert_eq!(sink.records.fields.len(), 1);
    }

    #[test]
    fn inline_guid_registration_retains_the_first_refusal() {
        use vrf_net::net_guid::GuidPathSink;
        use vrf_schema::{SchemaError, SchemaLimits};

        let mut rig = Rig {
            cache: NetGuidCache::with_limits(SchemaLimits::default().with_max_guids(1)),
            ..Rig::default()
        };
        let mut sink = rig.sink();
        sink.register_path(2, "A", NetworkGuid(0));
        sink.register_path(4, "B", NetworkGuid(0));
        sink.register_path(2, "Changed", NetworkGuid(0));
        assert_eq!(sink.path_for_guid(2), Some("A"));
        assert_eq!(sink.path_for_guid(4), None);
        assert_eq!(
            sink.schema_error,
            Some(SchemaError::ResourceLimit {
                resource: "NetGUID entries",
                requested: 2,
                limit: 1,
            })
        );
    }

    /// One RPC parameter with the checksum flag clear and a zero handle terminator.
    pub(super) fn rpc_parameter(handle: u32, bits: &[bool]) -> (Vec<u8>, u32) {
        use vrf_testkit::{BitWrite, BitWriter};

        BitWriter::new()
            .bit(false)
            .int_packed(handle + 1)
            .int_packed(bits.len() as u32)
            .extend_bits(bits)
            .int_packed(0)
            .finish()
    }

    pub(super) fn actor_block(has_rep_layout: bool) -> ContentBlockHeader {
        ContentBlockHeader {
            has_rep_layout,
            is_actor: true,
            ..ContentBlockHeader::default()
        }
    }

    pub(super) fn subobject_block(guid: u32, has_rep_layout: bool) -> ContentBlockHeader {
        ContentBlockHeader {
            has_rep_layout,
            object_net_guid: NetworkGuid(guid),
            ..ContentBlockHeader::default()
        }
    }

    /// An `ActorChannelState` for one channel open.
    pub(super) fn channel_open(
        channel_index: u32,
        actor: u32,
        archetype: u32,
    ) -> ActorChannelState {
        ActorChannelState {
            channel_index,
            is_open: true,
            actor_net_guid: NetworkGuid(actor),
            archetype_net_guid: NetworkGuid(archetype),
            ..ActorChannelState::default()
        }
    }
}
