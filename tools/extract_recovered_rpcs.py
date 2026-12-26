"""Recover measured calls from unresolved main-stream ClassNetCache windows.

Requires a vrfkit export with --checkpoints. Each selected source row yields
one record with its exact raw window, row identity, supported parameter
values and offsets or an explicit rejection. The main export is unchanged.
See docs/RECOVERED_RPCS.md for tested groups and limits.
"""
from __future__ import annotations

from collections import Counter, defaultdict
from contextlib import closing
from itertools import groupby
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest, run_report_cli, sha256_file as sha, staged_output, write_line
from domain_report import source_files
from export_scan import is_u32
from level_evidence import LevelEvidence, level_identity
from level_objects import ObjectEvidence
from level_panels import PanelEvidence
from recovered_rpcs import ARMOR_CACHE, Schema, check_field, decode
from replication_schema import registries
import rpc_signatures as sig
from state_rpc_evidence import StateEvidence
from wire_bits import (VALUE_COLUMNS, ExactBits, PendingTuples, WireError, column_rows, iter_selected,
                       raw_hex, read_parquet, text_mask)

PENDING_LIMIT = 64 << 20  # Four independent selections at most.

INPUTS = ("manifest.json", "fields.parquet", "net_guids.parquet", "actors.parquet",
          "checkpoint_export_groups.parquet", "events.parquet")
IDENTITY = ("time_ms", "packet_id", "channel_index", "actor_net_guid", "object_net_guid",
            "group_path", "field_name", "handle", "compatible_checksum", "bit_count")
COLUMNS = [*IDENTITY, "raw_bits", *VALUE_COLUMNS]
ACTOR_CLASSES = {
    sig.ARMOR: {"LightArmorItem_C", "HeavyArmorItem_C", "PlasmaArmorItem_C"},
    sig.HEALTH: {
        "GameObject_Thorne_E_Wall_Segment_Fortifying_C", "GameObject_CableJamRoot_C",
        "GameObject_CableJam_CableDeployer_Precomputed_C",
        "ChildActor_GEN_VARIABLE_GameObject_Sequoia_X_ArenaCover_C_CAT",
        "Cover2_GEN_VARIABLE_GameObject_Sequoia_X_ArenaCover_C_CAT",
        "Cover3_GEN_VARIABLE_GameObject_Sequoia_X_ArenaCover_C_CAT",
    },
    sig.PREVENT: {"Phoenix_PC_C"},
    sig.BLOOD: {"Vampire_PC_C"},
    sig.MAP: {"Ability_Smonk_E_MapTargetSmokeV2_C", "Ability_Smonk_E_PostDeath_C",
              "Ability_Cashew_E_Airstrike_C", "Ability_Cashew_X_Airstrike_C"},
    sig.TELEPORT: {"Ability_Wraith_X_GlobalTeleport_C"},
    "Suppression_WaitUntilHitscanEquippableFiredState": {
        "Gun_Deadeye_X_Giantslayer_Prototype_FireRatePrototype_C"},
    "SlowRound_WaitUntilHitscanEquippableFiredState": {"Gun_Deadeye_Q_Pistol_C"},
    "WaitForInitialKillOrAssistState": {"Ability_Smonk_BFArmor_Reactive_C"},
    "TimedWaitForKillOrAssistState": {"Ability_Smonk_BFArmor_Reactive_C"},
    "FightingState_WaitForKillOrAssist": {"Ability_Smonk_X_ReactiveRes_Engineering_C"},
    **dict.fromkeys(sig.VOICE, {"BombGameState_C", "Swiftplay_EoRCredits_GameState_C"}),
    **dict.fromkeys(sig.DAGGERS, {"Ability_Wushu_X_Dagger_Production_C"}),
}


def schema_for(export, manifest=None):
    if manifest is None:
        manifest = load_manifest(export)
    groups = read_parquet(export / "checkpoint_export_groups.parquet",
                          columns=["group_path", "declared_slots"])
    slots = defaultdict(set)
    for path, count in column_rows(groups):
        if not isinstance(path, str):
            raise ValueError("checkpoint declaration has null group_path or invalid label")
        if (path.endswith(sig.CNC) or path in sig.TRAP_SLOTS or path in sig.AUDIO_PARAM_SLOTS
                or path in sig.PANEL_SLOTS or path in sig.OBJECT_SLOTS or path == sig.GAMEPLAY.path
                or path == sig.state.WAVE + ":MulticastInitialize"):
            if not is_u32(count):
                raise ValueError("invalid checkpoint declared_slots")
            slots[path].add(count)
    return Schema.read(manifest, slots)


def _state_key(row):
    return (row["time_ms"], row["channel_index"], row["actor_net_guid"], row["object_net_guid"])


def _reset_state(rows, source, ordinal, schema, registry):
    """The observation is later in file order, often in another packet.
    Report its own coordinates and never treat it as a call parameter."""
    if len(rows) != 1:
        raise WireError("missing_or_ambiguous_state")
    index, state = rows[0]
    if (index <= ordinal or _state_key(state) != _state_key(source)
            or state["packet_id"] < source["packet_id"] or state["group_path"] != sig.STATE or state["handle"] != 2
            or (state["field_name"], state["compatible_checksum"]) != sig.CURRENT):
        raise WireError("state_identity")
    schema.require(sig.STATE, 2, *sig.CURRENT)
    bits = ExactBits(state["raw_bits"], state["bit_count"])
    ref = bits.packed()
    bits.finish()
    check_field(state, "value_i64", "state_reference", expected=ref)
    path, outer = registry.get(ref, (None, None))
    if not ref or ref & 1 or not path or outer != source["actor_net_guid"]:
        raise WireError("state_reference")
    return {"physical_row_ordinal": index, "packet_id": state["packet_id"],
            "state_net_guid": ref, "state_path": path}


def observation(row, ordinal, schema, registry, actors, states=(), *, evidence=None, state_evidence=None):
    raw = row["raw_bits"]
    actor, obj, leaf = row["actor_net_guid"], row["object_net_guid"], row["group_path"]
    cls = actors.get(actor)
    record = {"physical_row_ordinal": ordinal, "identity": {k: row[k] for k in IDENTITY},
              "raw_bits_hex": raw_hex(raw), "actor_class": cls,
              "call": None, "state_observation": None}
    try:
        check_field(row, None, "route_identity")
        if (row["field_name"] != sig.UNRESOLVED or row["handle"] != 0xffffffff
                or row["compatible_checksum"] is not None):
            raise WireError("route_identity")
        if key := sig.level_key(leaf):
            record["level"] = level_identity(key, actor, obj, leaf, registry, actors)
            if key in sig.AUDIO_LEVELS or key in sig.OBJECT_LEVELS or key == sig.PANEL:
                if evidence is None:
                    raise WireError("missing_level_evidence")
                record["level"]["open"] = evidence.opening(row)
            if key in sig.AUDIO_LEVELS or key == sig.DOOR:
                record["level"]["round_start"] = evidence.round_start(row)
        elif leaf in sig.state.COVERS:
            if obj is not None or cls != leaf:
                raise WireError("cover_actor")
        else:
            if not actor or not obj or obj == actor or registry.get(obj) != (leaf, actor):
                raise WireError("component_identity")
            if leaf in sig.state.PROFILES and obj & 1:
                raise WireError("component_identity")
            if not cls or (leaf in ACTOR_CLASSES and cls.rsplit(".", 1)[-1] not in ACTOR_CLASSES[leaf]):
                raise WireError("actor_class")
        call = decode(leaf, raw, row["bit_count"], schema, registry)
        if leaf in sig.state.PROFILES:
            if state_evidence is None:
                raise WireError("missing_state_evidence")
            record["evidence"] = state_evidence.check(row, ordinal, call, schema)
        if key in sig.OBJECT_LEVELS:
            if evidence.objects is None:
                raise WireError("missing_level_evidence")
            record["level"].update(evidence.objects.check(row, ordinal, call, record["level"],
                                                          schema, registry, actors))
        if key == sig.PANEL:
            if evidence.panels is None:
                raise WireError("missing_level_evidence")
            record["level"]["panel"] = evidence.panels.check(row, ordinal, call, record["level"])
        if leaf in sig.TRAPS:
            codes = sig.TRAP_CODES[leaf].get(cls.rsplit(".", 1)[-1])
            if not codes:
                raise WireError("actor_class")
            if call["parameters"][0]["value"] not in codes:
                raise WireError("trap_state")
        if leaf in sig.RESETS:
            record["state_observation"] = _reset_state(states, row, ordinal, schema, registry)
        record.update(status="decoded", call=call)
    except WireError as error:
        record["status"] = str(error)
    return record


def _command_mask():
    leaves = pa.array(sorted(sig.LEAVES | sig.LEVELS.keys()))

    def routes(group):
        selected = pc.or_(pc.is_in(group, value_set=leaves), pc.starts_with(group, sig.SHOOTABLE_PREFIX))
        return pc.or_(selected, pc.starts_with(group, sig.PANEL_PREFIX))

    def mask(batch):
        candidate = pc.and_(text_mask(batch, "field_name", pc.equal, sig.UNRESOLVED),
                            text_mask(batch, "group_path", routes))
        state = pc.and_(text_mask(batch, "group_path", pc.equal, sig.STATE),
                        text_mask(batch, "field_name", pc.equal, "CurrentState"))
        # Resolved armour parameters belong to extract_armor. Report how many
        # such rows were present without decoding them as full RPC envelopes.
        armor = text_mask(batch, "group_path", pc.equal, ARMOR_CACHE)
        return pc.or_(pc.or_(candidate, state), armor)

    return mask


def _commands(export, schema, registry, actors, evidence, state_evidence):
    """Gather independent evidence before interpreting any command, even in the first packet."""
    path = export / "fields.parquet"
    cap = max(1, PENDING_LIMIT // 4)
    names = {name for name, _ in registry.values() if name in sig.OBJECT_LEVELS}
    states = state_evidence.prepare(export, COLUMNS, cap)
    panels = None
    if any((name or "").startswith(sig.PANEL_PREFIX) for name, _ in registry.values()):
        panels = PanelEvidence.pending(schema, registry, cap)
    if not names and states is None and panels is None:
        evidence.objects = ObjectEvidence()
        return iter_selected(path, COLUMNS, _command_mask(), require_columns=True)

    commands = PendingTuples(_command_mask(), COLUMNS, limit_bytes=cap)
    collect = [commands]
    if states is not None:
        collect.append(states)
    if panels is not None:
        collect.extend(selection for selection in panels if selection is not None)
    evidence.objects = ObjectEvidence.read(export, names, COLUMNS, collect=collect)
    if states is not None:
        with closing(states.dict_rows(path)) as rows:
            state_evidence.observe(rows)
    if panels is not None:
        evidence.panels = PanelEvidence.read(export, evidence, schema, registry, actors, pending=panels)
    return commands.dict_rows(path)


def observations(export, schema, registry, actors, *, counts=None):
    evidence = LevelEvidence.read(export, registry)
    state_evidence = StateEvidence(registry, actors)
    with closing(_commands(export, schema, registry, actors, evidence, state_evidence)) as rows:
        for _, frame in groupby(rows, lambda item: item[1]["time_ms"]):
            calls = []
            states = {}
            for ordinal, row in frame:
                if row["group_path"] == ARMOR_CACHE:
                    if counts is not None:
                        counts["armor_cache_rows"] += 1
                elif row["field_name"] == "CurrentState":
                    states.setdefault(_state_key(row), []).append((ordinal, row))
                else:
                    calls.append((ordinal, row))
            for ordinal, row in calls:
                matching = ()
                if states and row["group_path"] in sig.RESETS:
                    matching = states.get(_state_key(row), ())
                yield observation(row, ordinal, schema, registry, actors, matching,
                                  evidence=evidence, state_evidence=state_evidence)


def write(export, stage):
    schema = schema_for(export)
    registry, actors = registries(export, False)
    counts = Counter(dict.fromkeys(("windows", "decoded", "rejected", "raw_bits", "parameters", "armor_cache_rows",
                                    "empty_bodies", "empty_parameter_lists", "state_observations"), 0))
    reasons, functions, leaves, levels, slots, children, relations = (Counter() for _ in range(7))
    path = stage / "calls.ndjson"
    with path.open("w", encoding="utf-8", newline="\n") as output:
        for record in observations(export, schema, registry[None], actors[None], counts=counts):
            write_line(output, record)
            counts["windows"] += 1
            counts["raw_bits"] += record["identity"]["bit_count"]
            group = record["identity"]["group_path"]
            if group in sig.state.COVERS:
                children[group] += 1
            elif group in sig.LEAVES:
                leaves[group] += 1
            else:
                levels[group.split("_UAID_")[0]] += 1
            call = record["call"]
            if call is None:
                counts["rejected"] += 1
                reasons[record["status"]] += 1
                continue
            counts["decoded"] += 1
            counts["parameters"] += len(call["parameters"])
            counts["empty_bodies"] += not call["body_bit_count"]
            counts["empty_parameter_lists"] += bool(call["body_bit_count"]) and not call["parameters"]
            counts["state_observations"] += record["state_observation"] is not None
            if machine := record.get("evidence", {}).get("machine"):
                relations[machine["relation"]] += 1
            functions[call["function"]] += 1
            slots[call["slot_evidence"]] += 1
    return {
        "schema_version": 1, "replay_build": schema.build, "counts": counts,
        "rejection_reasons": reasons, "functions": functions, "components": leaves, "level_actors": levels,
        "child_actors": children, "machine_relations": relations,
        "slot_evidence": slots, "calls_sha256": sha(path),
        "source_sha256": {name: sha(Path(__file__).with_name(name)) for name in source_files(__file__)},
        "scope": "Selected unresolved ClassNetCache rows in fields.parquet. No deduplication or kill credit.",
    }


def extract(export: Path, out: Path):
    return staged_output(export, out, INPUTS, lambda stage: write(export, stage), prefix=".recovered-rpcs-")


def main():
    return run_report_cli(__doc__, extract, "recovered-rpcs",
                          summaries=("counts", "functions", "rejection_reasons"), error_detail=True)


if __name__ == "__main__":
    raise SystemExit(main())
