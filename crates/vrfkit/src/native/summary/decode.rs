#![forbid(unsafe_code)]

use crate::{DecodeStats, command::safe};
use std::io::{self, Write};
use vrf_export::EventStats;

pub(super) fn tally(s: &DecodeStats) -> String {
    format!(
        "{} fields / {} RPCs / {} opens / {} closes / {} content blocks",
        s.fields_emitted, s.rpcs_emitted, s.actor_opens, s.actor_closes, s.content_blocks
    )
}

pub(super) fn main(out: &mut dyn Write, s: &DecodeStats, events: &EventStats) -> io::Result<()> {
    writeln!(
        out,
        "  Struct blobs:     {} decoded / {} failed",
        s.struct_blobs_decoded, s.struct_blobs_failed
    )?;
    if let Some(message) = &s.struct_blob_first_error {
        writeln!(out, "  Struct blob err:  {}", safe(message))?;
    }
    writeln!(out, "  Movement errors:  {}", s.movement_rpc_errors)?;
    if let Some(message) = &s.movement_first_error {
        writeln!(out, "  Movement err:     {}", safe(message))?;
    }
    movement(out, s, false)?;
    let a = &s.array;
    writeln!(
        out,
        "  Array decode:     {} elements / {} fields / {} errors / {} truncations",
        a.elements_decoded, a.fields_emitted, a.errors, a.truncations
    )?;
    writeln!(
        out,
        "  Array residual:   {} root bits / {} nested bits / {} implicit ends",
        a.unconsumed_root_bits, a.unconsumed_nested_bits, a.implicit_terminations
    )?;
    writeln!(out, "  Array leaf errs:  {}", s.array_leaf_decode_errors)?;
    writeln!(out, "  Array leaf refusals: {}", s.array_leaf_refusals)?;
    writeln!(
        out,
        "  Target locations: {} array children",
        s.targeting_world_locations_decoded
    )?;
    writeln!(out, "  Route children:   {}", routes(s))?;
    writeln!(
        out,
        "  Reward opaque:    {} empty variants",
        s.tracked_rewards_opaque_empty_variants
    )?;
    exceptions(out, s, "")?;
    writeln!(out, "  Truncated RPCs:   {}", s.truncated_rpcs)?;
    writeln!(out, "  RPC param walks:  {}", s.rpc_param_walks)?;
    writeln!(out, "  RPC suffix bits:  {}", s.rpc_suffix_bits_dropped)?;
    writeln!(out, "  Event layout err: {}", events.layout_mismatches)?;
    writeln!(
        out,
        "  Event payloads:    {} decoded / {} unknown groups",
        events.payloads_decoded, events.payload_unknown_groups
    )?;
    if let Some(message) = &events.first_layout_mismatch {
        writeln!(out, "  Event layout msg: {}", safe(message))?;
    }
    writeln!(
        out,
        "  MultiContents items: {}",
        s.multi_contents_items_emitted
    )?;
    writeln!(out, "  CNC RPC rows:     {}", s.cnc_rpcs_emitted)?;
    writeln!(out, "  CNC brute force:  {}", attempts(s))?;
    writeln!(out, "  RepLayout tails:  {}", tails(s))
}

pub(super) fn saved(out: &mut dyn Write, s: &DecodeStats) -> io::Result<()> {
    let o = &s.overlay;
    writeln!(
        out,
        "  Overlay:          {} decoded / {} errors / {} raw-skip / {} not-in-table / \
        {} unnamed / {} conflicts / {} effect blobs",
        o.decoded_ok,
        o.decoded_err,
        o.raw_or_skip,
        o.not_in_table,
        o.no_field_name,
        o.handle_conflicts_refused,
        s.effect_blobs_decoded
    )?;
    writeln!(
        out,
        "  Checkpoint blobs: {} decoded / {} failed",
        s.struct_blobs_decoded, s.struct_blobs_failed
    )?;
    writeln!(out, "  Checkpoint sink:  {}", tally(s))?;
    if let Some(message) = &s.struct_blob_first_error {
        writeln!(out, "  Checkpoint blob error: {}", safe(message))?;
    }
    let a = &s.array;
    writeln!(
        out,
        "  Checkpoint fails: {} array / {} truncated RPC / {} movement",
        a.errors, s.truncated_rpcs, s.movement_rpc_errors
    )?;
    writeln!(
        out,
        "  Checkpoint array: {} elements / {} fields / {} truncations / {} root bits / \
        {} nested bits / {} implicit ends",
        a.elements_decoded,
        a.fields_emitted,
        a.truncations,
        a.unconsumed_root_bits,
        a.unconsumed_nested_bits,
        a.implicit_terminations
    )?;
    writeln!(
        out,
        "  Checkpoint leaf:  {} typed decode errors",
        s.array_leaf_decode_errors
    )?;
    writeln!(out, "  Checkpoint leaf refusals: {}", s.array_leaf_refusals)?;
    writeln!(
        out,
        "  Checkpoint targets: {} array children",
        s.targeting_world_locations_decoded
    )?;
    writeln!(out, "  Checkpoint route children: {}", routes(s))?;
    writeln!(out, "  Checkpoint RPC walks: {}", s.rpc_param_walks)?;
    writeln!(
        out,
        "  Checkpoint reward opaque: {} empty variants",
        s.tracked_rewards_opaque_empty_variants
    )?;
    exceptions(out, s, "Checkpoint ")?;
    writeln!(
        out,
        "  Checkpoint movement: {} failures",
        s.movement_rpc_errors
    )?;
    if let Some(message) = &s.movement_first_error {
        writeln!(out, "  Checkpoint movement error: {}", safe(message))?;
    }
    movement(out, s, true)?;
    writeln!(
        out,
        "  Checkpoint suffix:{} RPC bits",
        s.rpc_suffix_bits_dropped
    )?;
    writeln!(
        out,
        "  Checkpoint MultiContents: {} items",
        s.multi_contents_items_emitted
    )?;
    writeln!(out, "  Checkpoint CNC:   {} RPC rows", s.cnc_rpcs_emitted)?;
    writeln!(out, "  Checkpoint CNC brute force: {}", attempts(s))?;
    writeln!(out, "  Checkpoint tails: {}", tails(s))
}

fn attempts(s: &DecodeStats) -> String {
    format!(
        "{} attempted / {} unwalked",
        s.cnc_bruteforce_payloads_attempted, s.cnc_bruteforce_payloads_unwalked
    )
}

fn tails(s: &DecodeStats) -> String {
    format!(
        "{} decoded / {} preserved",
        s.rep_layout_cnc_tails_decoded, s.rep_layout_cnc_tails_preserved
    )
}

fn movement(out: &mut dyn Write, s: &DecodeStats, saved: bool) -> io::Result<()> {
    let (name, component) = if saved {
        ("Checkpoint movement", "Checkpoint component")
    } else {
        ("Movement", "Component")
    };
    writeln!(
        out,
        "  {name} properties: {} skipped / {} skipped bits / {} fast-forward flags",
        s.movement_skipped_properties,
        s.movement_skipped_property_bits,
        s.movement_fast_forward_flags
    )?;
    writeln!(
        out,
        "  {name} components: {} attempted / {} complete / {} errors / {} empty",
        s.movement_component_streams,
        s.movement_component_complete,
        s.movement_component_errors,
        s.movement_component_empty
    )?;
    writeln!(
        out,
        "  {component} envelopes: {} validated / {} payload bytes / {} unused bits",
        s.movement_component_envelopes,
        s.movement_component_payload_bytes,
        s.movement_component_unused_bits
    )?;
    writeln!(
        out,
        "  {component} headers: {} input / {} discrepancy",
        s.movement_component_input_headers, s.movement_component_discrepancy_headers
    )
}

fn routes(s: &DecodeStats) -> String {
    use std::fmt::Write;
    let mut line = String::new();
    for (label, count) in [
        ("player info", s.route_children_player_information),
        ("rewards", s.route_children_tracked_rewards),
        ("selected", s.route_children_selected_v2),
        ("kills", s.route_children_kill_data),
        ("active effects", s.route_children_server_active_effects),
        ("ignore actors", s.route_children_requested_ignore_actors),
        ("blinds", s.route_children_active_blinds),
        ("projectile path", s.route_children_projectile_path),
        ("focus projectiles", s.route_children_focus_projectiles),
        (
            "visible overrides",
            s.route_children_visible_character_overrides,
        ),
        ("using characters", s.route_children_auth_using_characters),
        ("spawned attributes", s.route_children_spawned_attributes),
        ("spotted characters", s.route_children_spotted_characters),
        (
            "effect locations",
            s.route_children_ability_effect_locations,
        ),
        ("actor list actors", s.route_children_actor_list_actors),
        (
            "playspace auth playspaces",
            s.route_children_playspace_auth_playspaces,
        ),
        ("attach children", s.route_children_attach_children),
        (
            "attachment data assets",
            s.route_children_attachment_data_assets,
        ),
    ] {
        if !line.is_empty() {
            line.push_str(" / ");
        }
        write!(line, "{count} {label}").unwrap();
    }
    line
}

fn exceptions(out: &mut dyn Write, s: &DecodeStats, prefix: &str) -> io::Result<()> {
    let trailer = "empty deltas";
    let refused = "parent updates with a mismatched declaration";
    for (label, count, detail) in [
        (
            "ActiveBlinds trailers",
            s.active_blinds_empty_trailers,
            trailer,
        ),
        (
            "VisibleOverrides trailers",
            s.visible_character_overrides_empty_trailers,
            trailer,
        ),
        (
            "FocusProjectiles trailers",
            s.focus_projectiles_empty_trailers,
            trailer,
        ),
        (
            "EffectLocations trailers",
            s.ability_effect_locations_empty_trailers,
            trailer,
        ),
        (
            "FocusProjectiles refused",
            s.focus_projectiles_declaration_refusals,
            refused,
        ),
        (
            "ActorListActors trailers",
            s.actor_list_actors_empty_trailers,
            trailer,
        ),
        (
            "PlayspaceAuthPlayspaces trailers",
            s.playspace_auth_playspaces_empty_trailers,
            trailer,
        ),
        (
            "ActorListActors refused",
            s.actor_list_actors_declaration_refusals,
            refused,
        ),
        (
            "PlayspaceAuthPlayspaces refused",
            s.playspace_auth_playspaces_declaration_refusals,
            refused,
        ),
        (
            "AttachChildren trailers",
            s.attach_children_empty_trailers,
            trailer,
        ),
        (
            "AttachmentDataAssets trailers",
            s.attachment_data_assets_empty_trailers,
            trailer,
        ),
        (
            "AttachChildren refused",
            s.attach_children_declaration_refusals,
            refused,
        ),
        (
            "AttachmentDataAssets refused",
            s.attachment_data_assets_declaration_refusals,
            refused,
        ),
    ] {
        writeln!(out, "  {prefix}{label}: {count} {detail}")?;
    }
    Ok(())
}
