"""What the guard tools share: the export summary's counter lines as one table,
and the helpers that run vrfkit and resolve a baseline's input.

Each row is a line `crates/vrfkit/src/driver/summary.rs` prints, whitespace
collapsed and `report::` formatters expanded, with one key per placeholder.
Every regex is anchored on the whole line: free-text lines (`Struct blob err:`,
`Movement err:`) can quote a label, and `RPCs:` is a suffix of `Truncated
RPCs:`. A line that is not printed reads as None, never 0.

Standard library only: check_decode_errors_corpus.py runs without pyarrow.
"""
from __future__ import annotations

import argparse
import json
import math
import ntpath
import os
import re
import signal
import subprocess
import sys
import threading
from contextlib import ExitStack, contextmanager, suppress
from contextvars import ContextVar
from pathlib import Path, PureWindowsPath
from typing import NamedTuple

from atomic_io import atomic_write_text, console, is_dir, is_file, path_exists, run_file_cli, strict_json_loads

DEFAULT_EXE = (Path(__file__).resolve().parents[1] / "target" / "release"
               / ("vrfkit.exe" if os.name == "nt" else "vrfkit"))

ROUTE_CHILDREN = ("Route children: {} player info / {} rewards / {} selected / {} kills / "
                  "{} active effects / {} ignore actors / {} blinds / {} projectile path / {} focus projectiles / "
                  "{} visible overrides / {} using characters / {} spawned attributes / "
                  "{} spotted characters / {} effect locations / {} actor list actors / "
                  "{} playspace auth playspaces / {} attach children / {} attachment data assets")
ROUTES = tuple(f"route_children_{name}" for name in (
    "player_information", "tracked_rewards", "selected_v2", "kill_data",
    "server_active_effects", "requested_ignore_actors", "active_blinds", "projectile_path",
    "focus_projectiles", "visible_character_overrides", "auth_using_characters",
    "spawned_attributes", "spotted_characters", "ability_effect_locations",
    "actor_list_actors", "playspace_auth_playspaces", "attach_children",
    "attachment_data_assets"))

# Added with the exact 12.05 FocusProjectiles route. A summary or manifest
# without them is from an older executable; their absence is never a zero.
FOCUS_PROJECTILES_COUNTERS = ("route_children_focus_projectiles", "focus_projectiles_empty_trailers",
                              "focus_projectiles_declaration_refusals")

# Added with the AbilityCastsThisRound EffectLocations route: empty deltas whose one
# extra zero byte was spared. Absent in an older executable's output, never a zero.
ABILITY_EFFECT_LOCATIONS_COUNTERS = ("ability_effect_locations_empty_trailers",)

# Added with the ActorListTransitionContext.Actors and
# PlayspaceComponent.AuthPlayspaces single-object array routes.
_ACTOR_ARRAYS = (("ActorListActors", "actor_list_actors"),
                 ("PlayspaceAuthPlayspaces", "playspace_auth_playspaces"))
_ATTACHMENT_ARRAYS = (("AttachChildren", "attach_children"),
                      ("AttachmentDataAssets", "attachment_data_assets"))
SINGLE_OBJECT_ARRAY_COUNTERS = tuple(
    name + suffix for _, name in _ACTOR_ARRAYS + _ATTACHMENT_ARRAYS
    for suffix in ("_empty_trailers", "_declaration_refusals")
)

# Current native ComponentDataStream counters. A baseline, summary or manifest
# carrying any legacy tail/trailer name is refused; its numbers are never
# interpreted as native envelope data.
MOVEMENT_COUNTERS = tuple("movement_component_" + name for name in (
    "streams", "complete", "errors", "empty", "envelopes", "payload_bytes",
    "unused_bits", "input_headers", "discrepancy_headers"))
LEGACY_MOVEMENT_COUNTERS = tuple("movement_" + name for name in (
    "sized_section_tails", "sized_section_tail_bits", "open_section_tails",
    "open_section_tail_bits", "sized_section_trailers", "sized_section_trailer_bits",
    "envelope_trailers", "envelope_trailer_bits"))
OBSOLETE_MOVEMENT_CONTRACT = (
    "obsolete movement counter contract: native component envelopes require genuine "
    "remeasurement; archived tail/trailer counts cannot be converted")

#: Decoder error counters that must be 0 in every pass of a clean export; one
#: definition shared by verify_build_corpus.py and benchmark_resources.py.
#: `net` counts come from the parser, `sink` counts from the Parquet sink.
SCHEMA_ZERO = ("dropped_field_exports", "replaced_export_groups", "renamed_field_exports")
MANIFEST_ZERO = ("header_trailing_bytes", *SCHEMA_ZERO)
CHECKPOINT_ZERO = (
    "checkpoint_frame_non_finite_times", "checkpoint_trailing_bytes",
    "checkpoint_actor_rows_dropped", *("checkpoint_" + key for key in SCHEMA_ZERO),
)
QUALITY_ZERO = (
    "frame_non_finite_times",
    "content_blocks_lost", "event_trailing_bytes", "replay_data_trailing_bytes",
    "event_layout_mismatches", "overlay_error_buckets", "overlay_errors_reported",
    "overlay_errors_unattributed", "unknown_chunks",
)
NET_ZERO = (
    "malformed_packets", "partial_errors", "unfinished_partials",
    "unfinished_partial_bits", "bunch_header_failures",
    "content_block_framing_failures", "malformed_content_blocks",
    "transform_failures", "field_stream_failures", "channel_reopens_while_open",
    "actor_opens_missing_spawn", "channel_state_limit_failures",
    "partial_resource_limit_failures", "failed_reopens_while_open",
    "bunches_on_unopened_channel", "unopened_channel_bits",
    # Nothing after the exports is read: 0 in both passes.
    "package_map_exports", "rep_layout_export_bunches",
)
SINK_ZERO = (
    "overlay_decoded_err", "struct_blobs_failed", "movement_rpc_errors",
    "array_errors", "array_truncations", "array_unconsumed_root_bits",
    "array_unconsumed_nested_bits", "array_implicit_terminations",
    "array_leaf_decode_errors", "array_leaf_refusals", "truncated_rpcs",
    # The brute force rests on one empirical constant (fc=34). Native
    # component errors include malformed envelopes and unrepresented bodies.
    "cnc_bruteforce_payloads_unwalked",
    "movement_component_errors", "movement_skipped_properties", "movement_skipped_property_bits",
)
# Main-pass suffix bits include a measured ActiveGameplayEffects delta.
# No checkpoint RPC has carried one.
CHECKPOINT_SINK_ZERO = ("rpc_suffix_bits_dropped",)
# vrf-net calls the sink beside each of these NetStats increments.
SINK_NET_EQUAL = (
    ("sink_rpcs_emitted", "rpcs"),
    ("sink_actor_opens", "actor_opens"),
    ("sink_actor_closes", "actor_closes"),
    ("sink_content_blocks", "content_blocks"),
)


def _trailer(label, key):
    # Empty deltas whose trailing zero byte was spared: a measured tolerance.
    return label + " trailers: {} empty deltas", key + "_empty_trailers", "PG"


def _refused(label, key):
    # Count rejected parent updates (raw kept), not distinct declarations.
    return (label + " refused: {} parent updates with a mismatched declaration",
            key + "_declaration_refusals", "PG")


def _checkpoint(rows, *, lower=False):
    """Mirror the driver's shared main/checkpoint layouts, retaining proper names."""
    for fmt, keys, readers in rows:
        if lower:
            fmt = fmt[0].lower() + fmt[1:]
        yield "Checkpoint " + fmt, " ".join("cp_" + key for key in keys.split()), readers


_MOVEMENT = (
    ("Movement properties: {} skipped / {} skipped bits / {} fast-forward flags",
     "movement_skipped_properties movement_skipped_property_bits movement_fast_forward_flags", "G"),
    ("Movement components: {} attempted / {} complete / {} errors / {} empty",
     "movement_component_streams movement_component_complete movement_component_errors "
     "movement_component_empty", "PG"),
    ("Component envelopes: {} validated / {} payload bytes / {} unused bits",
     "movement_component_envelopes movement_component_payload_bytes "
     "movement_component_unused_bits", "PG"),
    ("Component headers: {} input / {} discrepancy",
     "movement_component_input_headers movement_component_discrepancy_headers", "PG"),
)
_TRAILERS = (
    _trailer("ActiveBlinds", "active_blinds"),
    _trailer("VisibleOverrides", "visible_character_overrides"),
    _trailer("FocusProjectiles", "focus_projectiles"),
    _trailer("EffectLocations", "ability_effect_locations"),
    _refused("FocusProjectiles", "focus_projectiles"),
    *(_trailer(*route) for route in _ACTOR_ARRAYS),
    *(_refused(*route) for route in _ACTOR_ARRAYS),
    *(_trailer(*route) for route in _ATTACHMENT_ARRAYS),
    *(_refused(*route) for route in _ATTACHMENT_ARRAYS),
)

#: Who reads a line. P: check_export_baseline.py pins every key. G:
#: check_decode_errors_corpus.py gates on it. `cp_` keys are the
#: `=== Checkpoints ===` block, printed only
#: under `--checkpoints`, so a default run never reads them.
LINES = (
    ("Chunks: {}", "chunks", "P"),
    ("Unknown chunks: {}", "unknown_chunks", "P"),
    ("Frame skips: {} external blobs / {} external bytes / {} game-specific bytes",
     "frame_external_data_blobs frame_external_data_bytes frame_game_specific_bytes", "P"),
    ("Frame times: {} non-finite", "frame_non_finite_times", "P"),
    ("Packets: {}", "packets", "P"),
    ("Export groups: {}", "export_groups", "P"),
    ("Content blocks: {}", "content_blocks", "PG"),
    ("RepLayout blocks: {}", "rep_layout_blocks", "P"),
    ("ClassNetCache: {}", "class_net_cache_blocks", "P"),
    ("Fields: {}", "fields", "P"),
    ("RPCs: {}", "rpcs", "PG"),
    ("Actor opens: {}", "actor_opens", "PG"),
    ("Actor closes: {}", "actor_closes", "P"),
    ("Partial raw rows: {} ({} bits)", "partial_rows partial_bits", "P"),
    # `fields` is the fields.parquet row count (check_export_baseline.py
    # cross-checks it); the rest are the sink's twins of RPCs, opens, closes
    # and content blocks.
    ("Sink tally: {} fields / {} RPCs / {} opens / {} closes / {} content blocks",
     "fields_emitted rpcs_emitted sink_actor_opens sink_actor_closes sink_content_blocks", "P"),
    ("Bunches: {}", "bunches", "PG"),
    ("Malformed pkts: {}", "malformed_packets", "PG"),
    ("Partial bunches: {} attempted / {} errors / {} accepted fragments / {} completed",
     "partial_bunches partial_errors partial_fragments partial_completed", "G"),
    ("Bunch header fails: {}", "bunch_header_failures", "G"),
    # `unresolved RPC raw` is preserved whole, legitimately nonzero; the four
    # before it are loss. `?` RPC loss (more preserved than failed) reads as None.
    ("Content failures: {} malformed / {} transform / {} field / {} RPC loss / "
     "{} unresolved RPC raw",
     "malformed_content_blocks transform_failures field_stream_failures rpc_payloads_lost "
     "unresolved_rpc_payloads_preserved", "PG"),
    ("Content framing fails: {}", "content_block_framing_failures", "G"),
    ("Unfinished partials: {} ({} bits)", "unfinished_partials unfinished_partial_bits", "G"),
    ("Channel reopens: {}", "channel_reopens_while_open", "G"),
    ("Opens w/o spawn: {}", "actor_opens_missing_spawn", "G"),
    ("Failed reopens: {}", "failed_reopens_while_open", "PG"),
    ("Unopened channel: {} bunches / {} bits",
     "bunches_on_unopened_channel unopened_channel_bits", "PG"),
    ("Resource limits: {} channel / {} partial reassembly",
     "channel_state_limit_failures partial_resource_limit_failures", "G"),
    ("RepLayout exports: {}", "rep_layout_export_bunches", "G"),
    ("GUID mapping: {} package maps / {} exported / {} required",
     "package_map_exports exported_guids must_be_mapped_guids", "G"),
    ("Skipped bits: {}", "skipped_bits", "P"),
    ("Movement rows: {}", "movement_rows", "PG"),
    ("NetGUID rows: {}", "net_guid_rows", "P"),
    ("Event rows: {}", "event_rows", "P"),
    # `decoded` keeps a stopped decoder (0 decoded, 0 failed) from reading clean.
    ("Struct blobs: {} decoded / {} failed", "struct_blobs_decoded struct_blobs_failed", "PG"),
    ("Movement errors: {}", "movement_rpc_errors", "G"),
    *_MOVEMENT,
    ("Array decode: {} elements / {} fields / {} errors / {} truncations",
     "array_elements_decoded array_fields_emitted array_errors array_truncations", "G"),
    ("Array residual: {} root bits / {} nested bits / {} implicit ends",
     "array_unconsumed_root_bits array_unconsumed_nested_bits array_implicit_terminations", "G"),
    ("Array leaf errs: {}", "array_leaf_decode_errors", "G"),
    ("Array leaf refusals: {}", "array_leaf_refusals", "G"),
    ("Target locations: {} array children", "targeting_world_locations_decoded", "P"),
    # One count per measured array route: a route that stops typing shows here
    # while the others keep the array totals up.
    (ROUTE_CHILDREN, " ".join(ROUTES), "PG"),
    # A measured opaque shape, legitimately nonzero; not a decode-error count.
    ("Reward opaque: {} empty variants", "tracked_rewards_opaque_empty_variants", "PG"),
    *_TRAILERS,
    ("Truncated RPCs: {}", "truncated_rpcs", "G"),
    ("RPC param walks: {}", "rpc_param_walks", "PG"),
    # Legitimately nonzero (ActiveGameplayEffects custom delta): pinned, not gated.
    ("RPC suffix bits: {}", "rpc_suffix_bits_dropped", "PG"),
    ("Event layout err: {}", "event_layout_mismatches", "P"),
    ("Event payloads: {} decoded / {} unknown groups",
     "event_payloads_decoded event_payload_unknown_groups", "P"),
    ("CNC RPC rows: {}", "cnc_rpcs_emitted", "P"),
    ("CNC brute force: {} attempted / {} unwalked",
     "cnc_bruteforce_payloads_attempted cnc_bruteforce_payloads_unwalked", "PG"),
    ("RepLayout tails: {} decoded / {} preserved",
     "rep_layout_cnc_tails_decoded rep_layout_cnc_tails_preserved", "P"),
    ("Checkpoints: {}", "cp_chunks", "P"),
    ("Checkpoint partial raw: {} rows / {} bits", "cp_partial_rows cp_partial_bits", "P"),
    ("Trailing bytes: {}", "cp_trailing_bytes", "P"),
    ("GUID entries: {}", "cp_guid_entries", "P"),
    ("GUID paths: {} literals / {} indices / {} resolved",
     "cp_literal_paths cp_indexed_paths cp_resolved_path_indices", "P"),
    ("Group records: {}", "cp_group_records", "P"),
    ("Exported fields: {}", "cp_exported_fields", "P"),
    ("Frames: {}", "cp_frames", "P"),
    ("Frame packets: {}", "cp_frame_packets", "P"),
    ("Checkpoint frame skips: {} external blobs / {} external bytes / {} game-specific bytes",
     "cp_frame_external_data_blobs cp_frame_external_data_bytes cp_frame_game_specific_bytes",
     "P"),
    ("Checkpoint frame times: {} non-finite", "cp_frame_non_finite_times", "P"),
    ("Checkpoint rows: {}", "cp_field_rows", "P"),
    ("Checkpoint actors:{} rows", "cp_actor_rows_written", "P"),
    ("Checkpoint GUID rows: {}", "cp_net_guid_rows_written", "P"),
    ("Checkpoint blocks:{} rows", "cp_block_rows_written", "P"),
    ("Checkpoint GUID entries: {} rows", "cp_guid_entry_rows_written", "P"),
    ("Checkpoint export groups: {} rows", "cp_export_group_rows_written", "P"),
    ("Checkpoint export fields: {} rows", "cp_export_field_rows_written", "P"),
    ("Checkpoint net: {} bunches / {} blocks / {} fields / {} RPCs",
     "cp_bunches cp_content_blocks cp_fields cp_rpcs", "G"),
    ("Checkpoint partial:{} attempted / {} errors / {} accepted fragments / {} completed",
     "cp_partial_bunches cp_partial_errors cp_partial_fragments cp_partial_completed", "G"),
    # `skipped bits` covers a preserved unresolved RPC, legitimately nonzero.
    ("Checkpoint loss: {} malformed packets / {} bunch headers / {} malformed blocks / "
     "{} transform / {} field / {} RPC / {} unfinished partials ({} bits) / {} skipped bits",
     "cp_malformed_packets cp_bunch_header_failures cp_malformed_content_blocks "
     "cp_transform_failures cp_field_stream_failures cp_rpc_payloads_lost "
     "cp_unfinished_partials cp_unfinished_partial_bits cp_skipped_bits", "G"),
    ("Checkpoint framing fails: {}", "cp_content_block_framing_failures", "G"),
    ("Checkpoint life: {} deleted / {} opens / {} closes / {} live reopens / "
     "{} opens without spawn",
     "cp_deleted_blocks cp_actor_opens cp_actor_closes cp_channel_reopens_while_open "
     "cp_actor_opens_missing_spawn", "G"),
    ("Checkpoint unopened: {} bunches / {} bits / {} failed reopens",
     "cp_bunches_on_unopened_channel cp_unopened_channel_bits cp_failed_reopens_while_open", "G"),
    ("Checkpoint limits: {} channel / {} partial reassembly",
     "cp_channel_state_limit_failures cp_partial_resource_limit_failures", "G"),
    ("Checkpoint GUIDs: {} package maps / {} RepLayout exports / {} exported / {} required",
     "cp_package_map_exports cp_rep_layout_export_bunches cp_exported_guids "
     "cp_must_be_mapped_guids", "G"),
    ("Overlay: {} decoded / {} errors / {} raw-skip / {} not-in-table / {} unnamed / "
     "{} conflicts / {} effect blobs",
     "cp_overlay_decoded_ok cp_overlay_decode_errors cp_overlay_raw_skip "
     "cp_overlay_not_in_table cp_overlay_no_field_name cp_overlay_handle_conflicts_refused "
     "cp_effect_blobs_decoded", "G"),
    ("Checkpoint blobs: {} decoded / {} failed", "cp_struct_blobs_decoded cp_struct_blobs_failed",
     "PG"),
    ("Checkpoint sink: {} fields / {} RPCs / {} opens / {} closes / {} content blocks",
     "cp_fields_emitted cp_rpcs_emitted cp_sink_actor_opens cp_sink_actor_closes "
     "cp_sink_content_blocks", "P"),
    ("Checkpoint fails: {} array / {} truncated RPC / {} movement",
     "cp_array_errors cp_truncated_rpcs cp_movement_rpc_errors", "G"),
    ("Checkpoint array: {} elements / {} fields / {} truncations / {} root bits / "
     "{} nested bits / {} implicit ends",
     "cp_array_elements_decoded cp_array_fields_emitted cp_array_truncations "
     "cp_array_unconsumed_root_bits cp_array_unconsumed_nested_bits "
     "cp_array_implicit_terminations", "G"),
    ("Checkpoint leaf: {} typed decode errors", "cp_array_leaf_decode_errors", "G"),
    ("Checkpoint leaf refusals: {}", "cp_array_leaf_refusals", "G"),
    ("Checkpoint targets: {} array children", "cp_targeting_world_locations_decoded", "P"),
    ("Checkpoint r" + ROUTE_CHILDREN[1:],
     " ".join("cp_" + key for key in ROUTES), "PG"),
    ("Checkpoint RPC walks: {}", "cp_rpc_param_walks", "PG"),
    ("Checkpoint reward opaque: {} empty variants",
     "cp_tracked_rewards_opaque_empty_variants", "PG"),
    *_checkpoint(_TRAILERS),
    *_checkpoint(_MOVEMENT, lower=True),
    ("Checkpoint suffix:{} RPC bits", "cp_rpc_suffix_bits_dropped", "PG"),
    ("Checkpoint CNC: {} RPC rows", "cp_cnc_rpcs_emitted", "P"),
    ("Checkpoint CNC brute force: {} attempted / {} unwalked",
     "cp_cnc_bruteforce_payloads_attempted cp_cnc_bruteforce_payloads_unwalked", "PG"),
    ("Checkpoint tails: {} decoded / {} preserved",
     "cp_rep_layout_cnc_tails_decoded cp_rep_layout_cnc_tails_preserved", "P"),
    # `=== Type overlay ===`: Rows offered = the five buckets above it.
    ("Decoded OK: {}", "overlay_decoded_ok", "PG"),
    ("Decode errors: {}", "overlay_decode_errors", "PG"),
    ("Raw/Skip: {}", "overlay_raw_skip", "PG"),
    ("Not in table: {}", "overlay_not_in_table", "PG"),
    ("No field name: {}", "overlay_no_field_name", "PG"),
    ("Rows offered: {total}", "overlay_rows_offered", "PG"),
    # Outside the ratio: the buckets are decided before the effect pass runs.
    ("Effect blobs: {effect_blobs_decoded}", "effect_blobs_decoded", "P"),
)

PLACEHOLDER = re.compile(r"\{\w*\}")


class Line(NamedTuple):
    fmt: str
    keys: tuple[str, ...]
    readers: str
    pattern: re.Pattern[str]


U64_MAX = 2**64 - 1


def is_u64_count(value) -> bool:
    """A Rust counter in a JSON object, excluding booleans."""
    return type(value) is int and 0 <= value <= U64_MAX


def _pattern(fmt: str) -> re.Pattern[str]:
    body = r"([0-9]{1,20})".join(re.escape(part).replace(r"\ ", r"[ \t]+")
                                  for part in PLACEHOLDER.split(fmt))
    return re.compile(rf"(?m)^[ \t]*{body}[ \t]*\r?$")


SPEC = tuple(Line(fmt, tuple(keys.split()), readers, _pattern(fmt))
             for fmt, keys, readers in LINES)
#: key -> (its line, its placeholder index).
WHERE = {key: (line, i) for line in SPEC for i, key in enumerate(line.keys)}
assert len(WHERE) == sum(len(line.keys) for line in SPEC), "a key is on two lines"
_BY_LABEL = {line.fmt.partition(":")[0]: line for line in SPEC}
assert len(_BY_LABEL) == len(SPEC) and all(":" in line.fmt.partition("{")[0] for line in SPEC)


def lines(reader: str, checkpoint: bool) -> tuple[Line, ...]:
    """The lines `reader` reads in one block."""
    return tuple(line for line in SPEC
                 if reader in line.readers and line.keys[0].startswith("cp_") == checkpoint)


def keys(reader: str, checkpoint: bool) -> tuple[str, ...]:
    return tuple(key for line in lines(reader, checkpoint) for key in line.keys)


def obsolete_movement_contract(counters: dict, prefix: str = "") -> bool:
    return any(prefix + key in counters for key in LEGACY_MOVEMENT_COUNTERS)


def obsolete_baseline(counters: dict) -> bool:
    """A pinned baseline from the obsolete contract, in its main or its
    `cp_` checkpoint pass: either alone makes the whole file obsolete."""
    return any(obsolete_movement_contract(counters, prefix) for prefix in ("", "cp_"))


def movement_contract_errors(counters: dict, prefix: str = "", *,
                             require_work: bool = False) -> list[str]:
    """Validate native component bookkeeping, without treating padding as lost data.

    Only components with a known character GUID are attempted. Structural and
    unknown-body failures can follow emitted moves, so header counts include
    recognized headers in otherwise failed components. Orphan components and
    outer framing failures contribute to movement_rpc_errors separately.
    """
    if obsolete_movement_contract(counters, prefix):
        return [OBSOLETE_MOVEMENT_CONTRACT]
    names = (*MOVEMENT_COUNTERS, "movement_rpc_errors")
    invalid = [prefix + key for key in names if not is_u64_count(counters.get(prefix + key))]
    if invalid:
        return [f"missing or invalid native movement counter: {key}" for key in invalid]
    values = {key.removeprefix("movement_component_"): counters[prefix + key]
              for key in MOVEMENT_COUNTERS}
    streams, complete, errors = (values[key] for key in ("streams", "complete", "errors"))
    envelopes, empty = values["envelopes"], values["empty"]
    problems = []
    if streams != complete + errors:
        problems.append("attempted != complete + errors")
    if not empty <= complete <= envelopes <= streams:
        problems.append("expected empty <= complete <= validated envelopes <= attempted")
    if errors > counters[prefix + "movement_rpc_errors"]:
        problems.append("component errors exceed movement RPC errors")
    if values["unused_bits"] > 7 * (envelopes - empty):
        problems.append("unused bits exceed seven per nonempty validated envelope")
    if values["payload_bytes"] < envelopes - empty:
        problems.append("payload bytes are fewer than nonempty validated envelopes")
    if not complete - empty <= values["input_headers"] <= envelopes - empty:
        problems.append("input header count does not cover completed nonempty components")
    if values["discrepancy_headers"] > values["input_headers"]:
        problems.append("discrepancy headers exceed input headers")
    if require_work and (not streams or not values["input_headers"]):
        problems.append("no movement component decoding evidence")
    return [f"{prefix}native movement counters: {problem}" for problem in problems]


def read(text: str, wanted) -> dict[str, int | None]:
    """`{key: int}` for each of `wanted`, None for missing or ambiguous counts."""
    found: dict[Line, re.Match[str] | None] = {}
    # A repeated label is ambiguous even if only one occurrence parses.
    for head in re.finditer(r"(?m)^([^:\n]+):", text):
        line = _BY_LABEL.get(" ".join(head[1].split()))
        if line is not None:
            found[line] = None if line in found else line.pattern.match(text, head.start())
    out = {}
    for key in wanted:
        line, index = WHERE[key]
        match = found.get(line)
        value = int(match.group(index + 1)) if match else None
        out[key] = value if value is not None and value <= U64_MAX else None
    return out


OVERLAY_SUMMARY = {
    "overlay_decoded_ok": "overlay_decoded_ok",
    "overlay_decoded_err": "overlay_decode_errors",
    "overlay_raw_or_skip": "overlay_raw_skip",
    "overlay_not_in_table": "overlay_not_in_table",
    "overlay_no_field_name": "overlay_no_field_name",
}
OVERLAY_PARTITION = tuple(OVERLAY_SUMMARY.values())
SUMMARY_SINK_ZERO = tuple(OVERLAY_SUMMARY.get(k, k) for k in SINK_ZERO)
SUMMARY_NET_ZERO = (*NET_ZERO, "rpc_payloads_lost")


def reconcile_overlay(counters: dict) -> str | None:
    """The five printed buckets must partition one export, then the whole corpus."""
    total = sum(counters[k] for k in OVERLAY_PARTITION)
    offered = counters["overlay_rows_offered"]
    if total != offered:
        return (f"decoded OK + decode errors + raw/skip + not in table + no "
                f"field name = {total:,}, but rows offered = {offered:,} "
                f"({total - offered:+,}) -- summary.rs's five categories no "
                f"longer sum to its own total")
    return None


def checked_summary(text: str, checkpoints: bool, *,
                    missing="summary counter is missing, duplicated or out of range") -> dict[str, int]:
    """Read the complete export log and enforce both passes' printed loss and tally contracts."""
    counters = read(text, (k for k in WHERE if checkpoints or not k.startswith("cp_")))
    for name, value in counters.items():
        if value is None:
            raise ValueError(missing.format(name))
    if mismatch := reconcile_overlay(counters):
        raise ValueError(f"summary overlay counters do not reconcile: {mismatch}")
    for prefix in (("", "cp_") if checkpoints else ("",)):
        additional = (("trailing_bytes", *CHECKPOINT_SINK_ZERO) if prefix else
                      ("unknown_chunks", "event_layout_mismatches"))
        for key in (*SUMMARY_NET_ZERO, *SUMMARY_SINK_ZERO, "frame_non_finite_times", *additional):
            if counters[prefix + key]:
                raise ValueError(f"summary error counter {prefix}{key} is nonzero")
        if problems := movement_contract_errors(counters, prefix):
            raise ValueError("; ".join(problems))
        for sink, net in SINK_NET_EQUAL:
            printed = "rpcs_emitted" if sink == "sink_rpcs_emitted" else sink
            if counters[prefix + printed] != counters[prefix + net]:
                raise ValueError(f"summary {prefix}{printed} differs from {prefix}{net}")
    return counters


def label(key: str) -> str:
    """How a message names `key`: its line's label and the words after its
    number ("Array decode errors"), prefixed "Checkpoint" in that block."""
    line, index = WHERE[key]
    parts = PLACEHOLDER.split(line.fmt)
    unit = re.split(r"[/()]", parts[index + 1])[0].strip()
    name = parts[0].strip().rstrip(":") + (f" {unit}" if unit else "")
    return f"Checkpoint {name}" if key.startswith("cp_") and not name.startswith("Checkpoint") \
        else name


def render(line: Line, values: dict[str, int]) -> str:
    """`line` with `values`, thousands separated for people: summary.rs prints
    no separators, and `read` does not accept them."""
    parts = PLACEHOLDER.split(line.fmt)
    return parts[0] + "".join(f"{values[key]:,}{part}" for key, part in zip(line.keys, parts[1:]))


def tail(text: str, lines: int = 3, width: int = 200) -> str:
    """Keep the last non-blank lines, including the end of a long final error."""
    if lines <= 0 or width <= 0:
        return ""
    return " | ".join([line for line in text.splitlines() if line.strip()][-lines:])[-width:]


# While Popen is starting, the child may already exist but the caller still
# has no handle to stop it. Only the launching context defers interruption.
_launching = ContextVar("launching", default=None)


def _stop_signals() -> tuple:
    others = (signal.SIGBREAK,) if os.name == "nt" else (signal.SIGTERM, signal.SIGHUP)
    return (signal.SIGINT, *others)


@contextmanager
def termination_signals():
    """Let a CLI unwind its child processes on the first catchable interruption."""
    if threading.current_thread() is not threading.main_thread():
        yield
        return
    stopping = False

    def stop(signum, frame):
        nonlocal stopping
        if stopping:
            return  # A second signal must not interrupt the cleanup.
        stopping = True
        error = KeyboardInterrupt() if signum == signal.SIGINT else SystemExit(128 + signum)
        pending = _launching.get()
        if pending is None:
            raise error
        pending.append(error)

    previous = {}
    try:
        for signum in _stop_signals():
            current = signal.getsignal(signum)
            if current == (signal.default_int_handler if signum == signal.SIGINT else signal.SIG_DFL):
                previous[signum] = current
                signal.signal(signum, stop)
        yield
    finally:
        for signum, handler in previous.items():
            signal.signal(signum, handler)


@contextmanager
def rearmed_signals():
    """Let one more signal raise, for a cleanup wait inside `termination_signals`.

    Ignored signals stay ignored, as does every signal after that one.
    """
    if threading.current_thread() is not threading.main_thread():
        yield
        return
    raised = False

    def stop(signum, frame):
        nonlocal raised
        if not raised:
            raised = True
            raise KeyboardInterrupt

    previous = {}
    try:
        for signum in _stop_signals():
            current = signal.getsignal(signum)
            if callable(current):
                previous[signum] = current
                signal.signal(signum, stop)
        yield
    finally:
        for signum, handler in previous.items():
            signal.signal(signum, handler)


def spawn_options() -> dict:
    """Give the child its own process group so the parent controls cancellation."""
    if os.name == "nt":
        return {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP}
    return {"start_new_session": True}


def kill_tree(process: subprocess.Popen, *, reap=False) -> None:
    """Stop a group created with spawn_options, falling back to its direct child.

    A watchdog leaves the wait to the owner. When the owner itself is
    interrupted, reap here without hiding the original exception.
    """
    if process.returncode is not None:
        return
    with suppress(OSError, subprocess.SubprocessError):
        if os.name == "nt":
            subprocess.run(["taskkill", "/T", "/F", "/PID", str(process.pid)],
                           stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL, timeout=10)
        else:
            os.killpg(process.pid, signal.SIGKILL)
    with suppress(OSError):
        process.kill()
    if reap:
        with suppress(OSError, subprocess.SubprocessError):
            process.wait(timeout=5)


@contextmanager
def managed_process(cmd, *, stop=None, **options):
    """Reap an interrupted child before Popen's context exit can block on it.

    A worker with its own cleanup gets a custom stop callback and stays in
    the parent's group. Other commands get a private process group.
    """
    if stop is None:
        options.update(spawn_options())
    with ExitStack() as stack:
        process = None
        try:
            pending = []
            token = _launching.set(pending)
            try:
                process = stack.enter_context(subprocess.Popen(cmd, **options))
            finally:
                _launching.reset(token)
                if pending:
                    raise pending[0]
            yield process
        except BaseException:
            if process is not None:
                if stop is None:
                    kill_tree(process, reap=True)
                else:
                    stop(process)
            raise


def run(cmd, timeout: float | None = None) -> tuple[int, str]:
    """`(exit code, stdout + stderr)`, decoded as UTF-8 with replacement (the
    CLI prints glyphs a console codepage cannot decode). A timeout or a
    process that cannot start raises, for the caller to report."""
    r = subprocess.run([str(part) for part in cmd], capture_output=True, text=True,
                       encoding="utf-8", errors="replace", timeout=timeout)
    return r.returncode, (r.stdout or "") + (r.stderr or "")


def vrfkit(exe: Path, verb: str, replay: Path, out: Path | None = None,
           checkpoints: bool = False, timeout: float | None = None) -> tuple[int, str]:
    """`vrfkit <verb> <replay> [--out <out>] [--checkpoints]` through `run`."""
    return run([exe, verb, replay, *(("--out", out) if out else ()),
                *(("--checkpoints",) if checkpoints else ())], timeout)


def export_or_exit(exe: Path, replay: Path, out: Path, checkpoints: bool, *,
                   timeout: float | None = None) -> tuple[int, str]:
    """Single-replay baseline tools stop if the export process cannot run."""
    try:
        return vrfkit(exe, "export", replay, out, checkpoints, timeout=timeout)
    except subprocess.TimeoutExpired as exc:
        raise SystemExit(f"export timed out after {exc.timeout} seconds") from exc
    except OSError as exc:
        raise SystemExit(f"could not start export: {exc}") from exc


def no_exe(exe: Path) -> bool:
    """Whether the vrfkit binary is missing (a usage error, exit 2), said so."""
    if exe.is_file():
        return False
    console(f"build the release binary first: {exe}", file=sys.stderr)
    return True


def run_baseline_cli(main) -> int:
    return run_file_cli(main, error_code=2)


def load_baseline(path: Path, *, label=None, sections=(), records=None) -> dict:
    """Read one baseline, checking supplied fields before any measurement.

    An absent file is valid for an initial update. A partial baseline may
    still describe an input installed only on another machine, so check its
    required comparison sections once the input is available.
    """
    try:
        document = strict_json_loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        return {}
    except (OSError, ValueError) as exc:
        raise ValueError(f"cannot read baseline {path}: {exc}") from exc
    if not isinstance(document, dict):
        raise ValueError(f"baseline {path} is not a JSON object")
    if label and not isinstance(document.get(label, ""), str):
        raise ValueError(f"baseline {path}: {label} must be a string")
    for key in sections:
        section = document.get(key, {})
        if not isinstance(section, dict):
            raise ValueError(f"baseline {path}: {key} must be an object")
        if key == records:
            for name, record in section.items():
                if not isinstance(record, dict):
                    raise ValueError(f"baseline {path}: {key}.{name} must be an object")
    return document


METRIC_INT_FIELDS = {
    "ability_spawns", "assists", "client_round_starts", "combat_players",
    "deaths", "defuses", "distinct_weapons", "economy_rounds",
    "first_bloods", "headshots", "kast_rounds", "kills", "movement_samples",
    "plants", "players", "rounds_objective", "rounds_rpc", "shot_rays",
    "shots", "trade_kills", "ultimate_casts",
}
METRIC_FIELDS = METRIC_INT_FIELDS | {"damage_dealt", "team_score"}


def metric_problems(build: str, values: dict) -> list[str]:
    """Check a single pinned record for both custom and committed baselines."""
    name = f"metrics.{build}"
    if not isinstance(values, dict):
        return [f"{name} must be an object"]
    problems = []
    if values.keys() != METRIC_FIELDS:
        problems.append(f"{name}: keys are {sorted(values)}, expected {sorted(METRIC_FIELDS)}")
    for field in sorted(METRIC_INT_FIELDS):
        value = values.get(field)
        if type(value) is not int or value < 0:
            problems.append(f"{name}.{field} must be a non-negative integer")
    damage = values.get("damage_dealt")
    if type(damage) is not float or not math.isfinite(damage) or damage < 0:
        problems.append(f"{name}.damage_dealt must be a non-negative finite float")
    score = values.get("team_score")
    if not isinstance(score, dict) or score.keys() != {"Blue", "Red"}:
        problems.append(f"{name}.team_score must be an object with Blue and Red scores")
    else:
        for team in ("Blue", "Red"):
            if type(score[team]) is not int or score[team] < 0:
                problems.append(f"{name}.team_score.{team} must be a non-negative integer")
    return problems


def field_changed(stored: dict, current: dict, key: str) -> bool:
    """Compare a scalar or score map exactly. Python equates True, 1 and 1.0."""
    if key not in stored or key not in current:
        return (key in stored) != (key in current)
    want, got = stored[key], current[key]
    if type(want) is not type(got) or want != got:
        return True
    return isinstance(want, dict) and any(type(want[k]) is not type(got[k]) for k in want)


def diff_fields(label: str, want: dict, got: dict, keys=None) -> list[str]:
    """Name every missing, mistyped or changed field in stable diagnostic order."""
    keys = sorted(want.keys() | got.keys()) if keys is None else keys
    return [f"{label} {k}: {got.get(k)} (baseline {want.get(k)})"
            for k in keys if field_changed(want, got, k)]


def _no_baseline(path: Path) -> None:
    console(f"no baseline at {path} -- run with --update", file=sys.stderr)


def missing_sections(path: Path, stored: dict, sections) -> bool:
    """Report an incomplete comparison baseline after checking input availability."""
    if not stored and not is_file(path):
        _no_baseline(path)
        return True
    missing = [key for key in sections if key not in stored]
    if not missing:
        return False
    console(f"FAILED: baseline {path} is missing {', '.join(missing)}", file=sys.stderr)
    return True


def replay_name(value) -> bool:
    # Match corpus discovery for both POSIX and Windows baseline labels.
    return (isinstance(value, str) and "\0" not in value and not value.endswith(("/", "\\"))
            and PureWindowsPath(value).suffix.casefold() == ".vrf")


def input_path(raw: str) -> Path:
    """Refuse an empty command-line override before Path turns it into "."."""
    if not raw:
        raise argparse.ArgumentTypeError("expected a non-empty input path")
    return Path(raw)


def baseline_input(given: Path | None, stored: str) -> Path | None:
    """The input a baseline names: `given`, else `stored` with environment
    variables expanded, a relative path joined to VRFKIT_CORPUS_DIR. None when
    neither names one -- decided on the text, since Path("") is Path("."),
    which exists."""
    # The committed labels include Windows separators and %LOCALAPPDATA%.
    # Explicit overrides remain native paths and are never expanded.
    named = given
    if named is None:
        if "\\" in stored or "%" in stored:
            named = ntpath.expandvars(stored.replace("\\", os.sep))
        else:
            named = os.path.expandvars(stored)
    if not named:
        return None
    path, corpus_dir = Path(named), os.environ.get("VRFKIT_CORPUS_DIR", "")
    return Path(corpus_dir) / path if corpus_dir and not path.is_absolute() else path


def machine_path(given: Path | None, stored: str, what: str, baseline: Path) -> str | None:
    """Why `--update` must not pin `given` into a new baseline: a path would
    put one machine's directory into a committed file."""
    if stored or given is None or not PureWindowsPath(given).anchor:
        return None
    return (f"FAILED: --update would write the path {given} into {baseline.name}; a "
            f"baseline names its {what} relative to VRFKIT_CORPUS_DIR. Set "
            f"VRFKIT_CORPUS_DIR to {given.parent} and pass --{what} {given.name}.")


def missing_input(message: str, require: bool) -> int:
    """SKIP (0) an input that lives on another machine, unless --require-input
    or VRFKIT_REQUIRE_CORPUS makes it fatal (2): a guard that fails on someone
    else's machine gets disabled."""
    if require or os.environ.get("VRFKIT_REQUIRE_CORPUS"):
        console(f"REQUIRED INPUT MISSING: {message}", file=sys.stderr)
        return 2
    console(f"SKIP: {message}")
    return 0


def baseline_parser(description, label, exe):
    ap = argparse.ArgumentParser(description=description)
    ap.add_argument("--baseline", type=Path, required=True)
    ap.add_argument("--exe", type=Path, default=exe)
    ap.add_argument(f"--{label}", type=input_path, help=f"overrides the {label} path stored in the baseline")
    return ap


def checked_input(args, label, sections, records) -> tuple[dict, Path] | int:
    """Check the guard's input before measurement, returning a CLI status on failure or skip."""
    if no_exe(args.exe):
        return 2
    try:
        stored = load_baseline(args.baseline, label=label, sections=sections, records=records)
        named, given = stored.get(label, ""), getattr(args, label)
        obsolete = label == "replay" and obsolete_baseline(stored.get("counters", {}))
        if obsolete and not args.update:
            print(OBSOLETE_MOVEMENT_CONTRACT, file=sys.stderr)
            return 1
        if args.update and (reason := machine_path(given, named, label, args.baseline)):
            console(reason, file=sys.stderr)
            return 2
        source = baseline_input(given, named)
        if label == "replay" and args.update:
            if given and named and named != given.name and source != baseline_input(None, named):
                raise ValueError(f"{args.baseline.name} pins {named}; --update would store "
                                 f"{given.name}'s figures under that name. Use a new --baseline.")
            if (named or given) and not replay_name(named or str(given)):
                raise ValueError("replay must name a .vrf file")
        if source is None or not path_exists(source):
            message = (f"no {label} named (pass --{label} or store one in the baseline)"
                       if source is None else f"{label} not present ({source})")
            return missing_input(message, args.require_input or obsolete)
        check, kind = (is_file, "file") if label == "replay" else (is_dir, "directory")
        if not check(source):
            raise ValueError(f"{label} is not a {kind}: {source}")
        return stored, source
    except ValueError as exc:
        console(f"FAILED: {exc}", file=sys.stderr)
        return 2


def pin_or_diff(baseline: Path, stored: dict, current: dict, update: bool,
                refusals: list[str], diff) -> int | None:
    """Reject missing measurements even if the baseline has the same gaps.
    Return 0 after an update, 2 without a baseline, 1 on failure or drift,
    and None for a complete match that the caller will summarize."""
    if refusals:
        verb = "pin" if update else "accept"
        print(f"FAILED: refusing to {verb} a run with {len(refusals)} figure(s) never measured", file=sys.stderr)
        for line in refusals[:15]:
            console(f"  {line}", file=sys.stderr)
        return 1
    if update:
        atomic_write_text(baseline, json.dumps(current, indent=1) + "\n")
        console(f"wrote {baseline}")
        return 0
    if not stored:
        _no_baseline(baseline)
        return 2
    problems = diff(stored, current)
    if problems:
        console(f"DRIFT: {len(problems)} difference(s) from {baseline.name}")
        for line in problems:
            console(f"  {line}")
        return 1
    return None
