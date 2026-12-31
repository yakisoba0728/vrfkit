#![forbid(unsafe_code)]

//! Public counter order is part of both the diagnostic and manifest formats.

use vrf_decode::{ArrayDecodeStats, OverlayStats, RpcDecodeReport};
use vrf_records::Registry;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayerIdentity {
    pub subject: Option<String>,
    /// Nonzero body GUIDs, ordered by their most recent write.
    pub character_net_guids: Vec<u32>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SchemaStats {
    pub groups: usize,
    pub field_slots: usize,
    pub dropped_field_exports: u64,
    pub replaced_export_groups: u64,
    pub renamed_field_exports: u64,
}

impl From<&Registry> for SchemaStats {
    fn from(registry: &Registry) -> Self {
        Self {
            groups: registry.group_count(),
            field_slots: registry.field_slot_count(),
            dropped_field_exports: registry.dropped_field_exports(),
            replaced_export_groups: registry.replaced_export_groups(),
            renamed_field_exports: registry.renamed_field_exports(),
        }
    }
}

macro_rules! decode_stats {
    ( $($name:ident),+ ; overlay: $($overlay:ident),+ ; array: $($array:ident),+ ) => {
        /// Counters before presentation or filtering. A failed decoder can
        /// retain a valid prefix and also emit the complete raw parent.
        #[derive(Debug, Default, Clone, PartialEq, Eq)]
        #[non_exhaustive]
        pub struct DecodeStats {
            $(pub $name: u64,)+
            pub overlay: OverlayStats,
            pub array: ArrayDecodeStats,
            pub movement_first_error: Option<String>,
            pub struct_blob_first_error: Option<String>,
        }

        impl DecodeStats {
            /// Includes zero-valued counters in the diagnostic document order.
            pub fn counters(&self) -> Vec<(&'static str, u64)> {
                vec![
                    $((stringify!($name), self.$name),)+
                    $((concat!("overlay_", stringify!($overlay)), self.overlay.$overlay),)+
                    $((concat!("array_", stringify!($array)), self.array.$array),)+
                ]
            }

            /// Fold a separate stream into this report, retaining first errors.
            pub fn merge_from(&mut self, other: &Self) {
                $(self.$name = self.$name.saturating_add(other.$name);)+
                self.overlay.merge_counts_from(&other.overlay);
                self.overlay.error_report.merge_from(&other.overlay.error_report);
                self.array.merge_from(&other.array);
                if self.movement_first_error.is_none() {
                    self.movement_first_error.clone_from(&other.movement_first_error);
                }
                if self.struct_blob_first_error.is_none() {
                    self.struct_blob_first_error.clone_from(&other.struct_blob_first_error);
                }
            }
        }
    };
}

decode_stats! {
    fields_emitted, rpcs_emitted, actor_opens, actor_closes, content_blocks,
    tracked_rewards_opaque_empty_variants,
    active_blinds_empty_trailers, visible_character_overrides_empty_trailers,
    focus_projectiles_empty_trailers, focus_projectiles_declaration_refusals,
    actor_list_actors_empty_trailers, actor_list_actors_declaration_refusals,
    playspace_auth_playspaces_empty_trailers, playspace_auth_playspaces_declaration_refusals,
    attach_children_empty_trailers, attach_children_declaration_refusals,
    attachment_data_assets_empty_trailers, attachment_data_assets_declaration_refusals,
    ability_effect_locations_empty_trailers, effect_blobs_decoded,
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
    route_children_attachment_data_assets;
    overlay: decoded_ok, decoded_err, raw_or_skip, not_in_table, no_field_name,
    handle_conflicts_refused;
    array: elements_decoded, fields_emitted, truncations, errors, unconsumed_nested_bits,
    unconsumed_root_bits, implicit_terminations
}

impl DecodeStats {
    pub(crate) fn movement_mismatch(&mut self) {
        self.movement_rpc_errors += 1;
        self.movement_first_error
            .get_or_insert_with(|| "movement RPC or parameter declaration mismatch".into());
    }

    pub(crate) fn movement(&mut self, report: &RpcDecodeReport) {
        let c = &report.counts;
        self.movement_skipped_properties += u64::from(c.skipped_properties);
        self.movement_skipped_property_bits += c.skipped_property_bits;
        self.movement_fast_forward_flags += u64::from(c.fast_forward_flags);
        self.movement_component_streams += u64::from(c.component_streams);
        self.movement_component_complete += u64::from(c.component_complete);
        self.movement_component_errors += u64::from(c.component_errors);
        self.movement_component_empty += u64::from(c.component_empty);
        self.movement_component_envelopes += u64::from(c.component_envelopes);
        self.movement_component_payload_bytes += c.component_payload_bytes;
        self.movement_component_unused_bits += c.component_unused_bits;
        self.movement_component_input_headers += u64::from(c.component_input_headers);
        self.movement_component_discrepancy_headers += u64::from(c.component_discrepancy_headers);
        let soft = u64::from(c.error_count);
        self.movement_rpc_errors = self
            .movement_rpc_errors
            .saturating_add(soft + u64::from(report.failure.is_some()));
        if soft != 0 {
            self.movement_first_error
                .get_or_insert_with(|| format!("{soft} movement decode error(s) in one RPC batch"));
        } else if let Some(err) = &report.failure {
            self.movement_first_error
                .get_or_insert_with(|| err.to_string());
        }
    }

    pub(crate) fn accept_array<T>(
        &mut self,
        stats: &ArrayDecodeStats,
        value: Option<T>,
    ) -> Option<T> {
        self.array.merge_from(stats);
        if !stats.is_clean() {
            return None;
        }
        if value.is_none() {
            self.array_leaf_decode_errors += 1;
        }
        value
    }
}
