"""Project the schema-1 KillData document ``extract_kill_observations.py`` emits
into a self-contained, deterministic component-local state for later joins.
Deliberately no file or command-line interface."""

from __future__ import annotations

import copy
import math
from collections import Counter
from typing import Any

from extract_kill_observations import DECL, MEMBERS, REQUIRED, assistant_leaves, decode_direct
from wire_bits import MAX_ELEMENTS, InputError, exact_ref, remember_checkpoint, same_number

SCHEMA_VERSION = 1
DOCUMENT_KIND = "vrfkit_killdata_observation_export"
OBSERVATION_KIND = "killdata_serialized_update"

_RAW_TO_MEMBER = {DECL[h][0]: name for h, name in MEMBERS.items()} | {"AssistingPlayers": "assisting_players"}
_EXPECTED_HANDLES = {DECL[h][0]: h for h in (*MEMBERS, 6)}
_REFERENCE_RESOLUTION = {DECL[h][0]: MEMBERS[h] + "_resolution" for h in (3, 4, 9)}
_MEMBER_FIELDS = frozenset(_RAW_TO_MEMBER.values()) | frozenset(_REFERENCE_RESOLUTION.values())
_COUNT_KEYS = (
    "input_observations",
    "entities",
    "main_complete",
    "main_partial",
    "main_revisions",
    "main_revisions_changed",
    "main_revisions_unchanged",
    "checkpoint_observations",
    "checkpoint_matches",
    "checkpoint_unresolved",
)
_UNRESOLVED_REASONS = (
    "incomplete_checkpoint",
    "no_main_entity",
    "state_signature_unmatched",
)


class KillStateError(ValueError):
    """The observation document cannot be projected without ambiguity."""


def _require(condition: bool, message: str) -> None:
    if not condition:
        raise KillStateError(message)


def _require_int(value: Any, path: str, *, minimum=0, maximum=0xFFFFFFFF) -> int:
    _require(type(value) is int, f"{path} must be an integer")
    _require(minimum <= value <= maximum, f"{path} is out of range")
    return value


def _unhex(value, path):
    _require(type(value) is str, f"{path} must be a hexadecimal string")
    try:
        decoded = bytes.fromhex(value)
    except ValueError as exc:
        raise KillStateError(f"{path} is not hexadecimal") from exc
    _require(len(decoded) * 2 == len(value), f"{path} contains whitespace")
    return decoded


def _validate_typed(value: Any, path: str) -> None:
    if value is None or type(value) in (bool, int, str):
        return
    if type(value) is float:
        _require(math.isfinite(value), f"{path} must be a finite float")
        return
    if type(value) is list:
        for index, item in enumerate(value):
            _validate_typed(item, f"{path}[{index}]")
        return
    if type(value) is dict:
        for key, item in value.items():
            _require(type(key) is str, f"{path} keys must be strings")
            _validate_typed(item, f"{path}.{key}")
        return
    raise KillStateError(f"{path} has unsupported value type {type(value).__name__}")


def _validate_raw_members(raw_members: Any, path: str) -> dict[str, Any]:
    _require(type(raw_members) is dict, f"{path} must be an object")
    for raw_name, raw in raw_members.items():
        _require(type(raw_name) is str and raw_name, f"{path} keys must be names")
        _require(raw_name in _RAW_TO_MEMBER, f"{path}.{raw_name} is unknown")
        _require(type(raw) is dict, f"{path}.{raw_name} must be an object")
        bit_count = _require_int(raw.get("bit_count"), f"{path}.{raw_name}.bit_count")
        handle = _require_int(raw.get("handle"), f"{path}.{raw_name}.handle")
        _require(handle == _EXPECTED_HANDLES[raw_name], f"{path}.{raw_name}.handle is not producer-compatible")
        decoded = _unhex(raw.get("raw_bits_hex"), f"{path}.{raw_name}.raw_bits_hex")
        _require(len(decoded) == (bit_count + 7) // 8, f"{path}.{raw_name} byte length disagrees with bit_count")
        if bit_count % 8 and decoded:
            _require(decoded[-1] >> (bit_count % 8) == 0, f"{path}.{raw_name} has non-zero padding bits")
    return raw_members


def _validate_member_consistency(members: dict[str, Any], raw_members: dict[str, Any], path: str) -> None:
    for member_name in _MEMBER_FIELDS:
        _require(member_name in members, f"{path}.{member_name} is required by the producer schema")
    for raw_name, resolution_name in _REFERENCE_RESOLUTION.items():
        member_name = _RAW_TO_MEMBER[raw_name]
        value = members[member_name]
        resolution = members[resolution_name]
        if raw_name not in raw_members:
            _require(value is None and resolution == "missing", f"{path}.{resolution_name} must mark an absent reference missing")
        elif value == 0:
            _require(resolution == "null", f"{path}.{resolution_name} disagrees with null reference")
        else:
            allowed = ("resolved_actor", "unresolved_actor") if raw_name == "Victim" else ("resolved_net_guid", "unresolved_net_guid")
            _require(resolution in allowed, f"{path}.{resolution_name} is unsupported for a present reference")
    if "AssistingPlayers" in raw_members:
        _require("assisting_players_raw" in members and members["assisting_players_raw"] is None,
                 f"{path}.assisting_players_raw must retain the producer container marker")
    else:
        _require("assisting_players_raw" not in members, f"{path}.assisting_players_raw has no raw container")

    for raw_name, member_name in _RAW_TO_MEMBER.items():
        actual = members[member_name]
        key = f"{path}.{member_name}"
        if raw_name not in raw_members:
            _require(actual is None, f"{key} is present without a raw member")
            continue
        record = raw_members[raw_name]
        raw = bytes.fromhex(record["raw_bits_hex"])
        if raw_name == "AssistingPlayers":
            _validate_assistants(actual, assistant_leaves(raw, record["bit_count"]), key)
            continue
        expected = decode_direct(_EXPECTED_HANDLES[raw_name], raw, record["bit_count"])
        _require(type(actual) is type(expected)
                 and (same_number(actual, expected) if type(actual) is float else actual == expected),
                 f"{key} differs from raw")


def _validate_assistants(values, leaves, path):
    _require(type(values) is list, f"{path} must be an array when present")
    _require(len(values) == len(leaves), f"{path} length differs from raw")
    for index, (assistant, (j, _, width, raw)) in enumerate(zip(values, leaves, strict=True)):
        key = f"{path}[{index}]"
        _require(type(assistant) is dict, f"{key} must be an object")
        element = _require_int(assistant.get("element_index"), f"{key}.element_index")
        bits = _require_int(assistant.get("bit_count"), f"{key}.bit_count", minimum=1)
        ref = _require_int(assistant.get("ref"), f"{key}.ref")
        allowed = ("resolved_actor", "unresolved_actor") if ref else ("null",)
        _require(assistant.get("actor_resolution") in allowed, f"{key}.actor_resolution disagrees with reference")
        _require((element, bits, assistant.get("raw_bits_hex")) == (j, width, raw.hex()), f"{key} differs from nested raw")
        _require(ref == exact_ref(raw, width), f"{key}.ref differs from nested raw")


def _validate_observation(observation: Any, index: int) -> dict[str, Any]:
    path = f"observations[{index}]"
    _require(type(observation) is dict, f"{path} must be an object")
    _require(type(observation.get("schema_version")) is int and observation["schema_version"] == SCHEMA_VERSION, f"{path}.schema_version must be integer 1")
    _require(observation.get("kind") == OBSERVATION_KIND, f"{path}.kind is unsupported")
    source_table = observation.get("source_table")
    _require(source_table in ("fields", "checkpoint_fields"), f"{path}.source_table is unsupported")

    _require_int(observation.get("physical_parent_row_ordinal"), f"{path}.physical_parent_row_ordinal",
                 maximum=0xFFFFFFFFFFFFFFFF)
    _require_int(observation.get("element_index"), f"{path}.element_index", maximum=MAX_ELEMENTS - 1)
    for name in ("actor_net_guid", "object_net_guid", "time_ms", "packet_id", "channel_index"):
        if name in ("actor_net_guid", "object_net_guid") or observation.get(name) is not None:
            _require_int(observation.get(name), f"{path}.{name}")

    if source_table == "fields":
        _require(observation.get("checkpoint_index") is None, f"{path}.checkpoint_index must be null for fields")
        _require(observation.get("checkpoint_id") is None, f"{path}.checkpoint_id must be null for fields")
    else:
        _require_int(observation.get("checkpoint_index"), f"{path}.checkpoint_index")
        _require(type(observation.get("checkpoint_id")) is str and observation["checkpoint_id"], f"{path}.checkpoint_id must be non-empty")

    digest = _unhex(observation.get("parent_raw_sha256"), f"{path}.parent_raw_sha256")
    _require(len(digest) == 32, f"{path}.parent_raw_sha256 must be a SHA-256 hex digest")
    _require(type(observation.get("members_complete")) is bool, f"{path}.members_complete must be boolean")
    members = observation.get("members")
    _require(type(members) is dict, f"{path}.members must be an object")
    _validate_typed(members, f"{path}.members")
    raw_members = _validate_raw_members(members.get("raw_members"), f"{path}.members.raw_members")
    computed_complete = raw_members.keys() >= REQUIRED
    _require(observation["members_complete"] == computed_complete, f"{path}.members_complete disagrees with required raw handles")
    try:
        _validate_member_consistency(members, raw_members, f"{path}.members")
    except InputError as exc:
        raise KillStateError(f"{path}.members: {exc}") from exc
    if not computed_complete:
        _require(raw_members.keys() == {"bDidKillTriggerFinisher"}, f"{path} has unsupported partial member set")
    return observation


def _source_receipt(observation: dict[str, Any], source_index: int) -> dict[str, Any]:
    return {
        "source_index": source_index,
        "source_table": observation["source_table"],
        "checkpoint_index": observation.get("checkpoint_index"),
        "checkpoint_id": observation.get("checkpoint_id"),
        "physical_parent_row_ordinal": observation["physical_parent_row_ordinal"],
        "element_index": observation["element_index"],
        "time_ms": observation.get("time_ms"),
        "packet_id": observation.get("packet_id"),
        "channel_index": observation.get("channel_index"),
        "actor_net_guid": observation["actor_net_guid"],
        "object_net_guid": observation["object_net_guid"],
        "parent_raw_sha256": observation["parent_raw_sha256"],
    }


_ATOMS = frozenset((int, float, str, bool, bytes, type(None)))


def _clone(value: Any) -> Any:
    """An independent copy of a JSON-shaped value. `copy.deepcopy` keeps a memo
    and dispatches per call; dicts, lists and immutable scalars need neither.
    Any other type still goes through `copy.deepcopy`."""
    kind = type(value)
    if kind in _ATOMS:
        return value
    if kind is dict:
        return {key: _clone(child) for key, child in value.items()}
    if kind is list:
        return [_clone(child) for child in value]
    return copy.deepcopy(value)


def _state(members: dict[str, Any], source: dict[str, Any]) -> dict[str, Any]:
    copied = _clone(members)
    raw_members = copied.pop("raw_members")
    return {"members": copied, "raw_members": raw_members, "source": source}


def _state_token(state: dict[str, Any]) -> Any:
    # Validation has already checked the decoded values against these
    # windows, including signed zeros and nested player references.
    # Resolution labels depend on the table available in each scope.
    return tuple((name, row["handle"], row["bit_count"], bytes.fromhex(row["raw_bits_hex"]))
                 for name, row in sorted(state["raw_members"].items()))


def _resolutions(state):
    members = state["members"]
    return (tuple(members[k] for k in _REFERENCE_RESOLUTION.values()),
            tuple(item["actor_resolution"] for item in members["assisting_players"] or ()))


def project_kill_state(document: Any) -> dict[str, Any]:
    """Validate and project one schema-1 kill-observation export; raises
    :class:`KillStateError` when identity or update order is ambiguous.
    Checkpoint observations remain snapshots and never create or mutate entities."""
    _require(type(document) is dict, "document must be an object")
    _require(type(document.get("schema_version")) is int and document["schema_version"] == SCHEMA_VERSION, "schema_version must be integer 1")
    _require(document.get("kind") == DOCUMENT_KIND, "kind is unsupported")
    provenance = document.get("provenance")
    _require(type(provenance) is dict, "provenance must be an object")
    export_id = provenance.get("export_id")
    _require(type(export_id) is str and export_id, "provenance.export_id must be explicit and non-empty")
    observations = document.get("observations")
    _require(type(observations) is list, "observations must be an array")

    indexed = [(_validate_observation(item, index), index) for index, item in enumerate(observations)]
    main = [(item, index) for item, index in indexed if item["source_table"] == "fields"]
    checkpoints = [(item, index) for item, index in indexed if item["source_table"] == "checkpoint_fields"]
    main.sort(key=lambda pair: (pair[0]["physical_parent_row_ordinal"], pair[0]["element_index"], pair[1]))
    checkpoints.sort(key=lambda pair: (pair[0]["checkpoint_index"], pair[0]["physical_parent_row_ordinal"], pair[0]["element_index"], pair[1]))

    entities: dict[tuple[str, int, int], dict[str, Any]] = {}
    owners: dict[tuple[str, int], int] = {}
    parents = {}
    main_coordinates: set[tuple[int, int]] = set()
    counts = Counter({key: 0 for key in _COUNT_KEYS})
    counts["input_observations"] = len(indexed)
    state_tokens: dict[int, Any] = {}

    def token_of(state: dict[str, Any]) -> Any:
        key = id(state)
        token = state_tokens.get(key)
        if token is None:
            token = _state_token(state)
            state_tokens[key] = token
        return token

    def check_owner(item: dict[str, Any], index: int) -> None:
        parent = item.get("checkpoint_index"), item["physical_parent_row_ordinal"]
        evidence = tuple(item.get(k) for k in ("actor_net_guid", "object_net_guid", "time_ms", "packet_id",
                                               "channel_index", "checkpoint_id", "parent_raw_sha256"))
        if parents.setdefault(parent, evidence) != evidence:
            raise KillStateError(f"observations[{index}] disagrees with its physical parent")
        component = (export_id, item["object_net_guid"])
        actor = item["actor_net_guid"]
        if component in owners and owners[component] != actor:
            raise KillStateError(
                f"observations[{index}] actor ownership conflicts for object_net_guid {component[1]}"
            )
        owners[component] = actor

    for item, index in main:
        coordinate = (item["physical_parent_row_ordinal"], item["element_index"])
        if coordinate in main_coordinates:
            raise KillStateError(f"observations[{index}] repeats main physical parent/element coordinate {coordinate!r}")
        main_coordinates.add(coordinate)
        check_owner(item, index)
        key = (export_id, item["object_net_guid"], item["element_index"])
        source = _source_receipt(item, index)
        raw_members = item["members"]["raw_members"]
        if item["members_complete"]:
            if key in entities:
                raise KillStateError(f"observations[{index}] duplicates complete state key {key!r}")
            base = _state(item["members"], source)
            entities[key] = {
                "key": {"export_id": export_id, "object_net_guid": key[1], "element_index": key[2]},
                "actor_net_guid": item["actor_net_guid"],
                "base": base,
                "latest": _clone(base),
                "revisions": [],
            }
            counts["main_complete"] += 1
            continue

        counts["main_partial"] += 1
        if key not in entities:
            raise KillStateError(f"observations[{index}] partial update has no prior exact-key base")
        entity = entities[key]
        # Only a one-bit finisher is a measured partial update. Both the
        # boolean and its padded raw byte have already been verified.
        name = _RAW_TO_MEMBER["bDidKillTriggerFinisher"]
        next_state = _clone(entity["latest"])
        next_state["source"] = source
        value = item["members"][name]
        changed = next_state["members"][name] != value
        next_state["members"][name] = value
        next_state["raw_members"].update(_clone(raw_members))
        revision = _clone(next_state)
        revision.update(revision_index=len(entity["revisions"]) + 1, changed=changed,
                        changed_fields=[name] if changed else [], present_raw_members=list(raw_members))
        entity["revisions"].append(revision)
        entity["latest"] = next_state
        counts["main_revisions"] += 1
        counts["main_revisions_changed" if changed else "main_revisions_unchanged"] += 1

    snapshot_matches: list[dict[str, Any]] = []
    snapshot_unresolved: list[dict[str, Any]] = []
    unresolved_reasons = Counter({reason: 0 for reason in _UNRESOLVED_REASONS})
    checkpoint_coordinates: set[tuple[int, int, int]] = set()
    checkpoint_ids = {}
    for item, index in checkpoints:
        _require(remember_checkpoint(checkpoint_ids, item), f"observations[{index}] has a conflicting checkpoint ID")
        coordinate = (item["checkpoint_index"], item["physical_parent_row_ordinal"], item["element_index"])
        if coordinate in checkpoint_coordinates:
            raise KillStateError(f"observations[{index}] repeats checkpoint physical parent/element coordinate {coordinate!r}")
        checkpoint_coordinates.add(coordinate)
        check_owner(item, index)
        counts["checkpoint_observations"] += 1
        key = (export_id, item["object_net_guid"], item["element_index"])
        source = _source_receipt(item, index)
        snapshot = _state(item["members"], source)
        common = {
            "key": {"export_id": export_id, "object_net_guid": key[1], "element_index": key[2]},
            "snapshot": snapshot,
        }
        reason: str | None = None
        if not item["members_complete"]:
            reason = "incomplete_checkpoint"
        elif key not in entities:
            reason = "no_main_entity"
        else:
            entity = entities[key]
            versions = [(0, entity["base"])] + [
                (revision["revision_index"], revision) for revision in entity["revisions"]
            ]
            token = _state_token(snapshot)
            matched = [revision_index for revision_index, state in versions if token_of(state) == token]
            if matched:
                labels = _resolutions(snapshot)
                changed = [i for i, state in versions if token_of(state) == token and _resolutions(state) != labels]
                snapshot_matches.append({**common, "matched_revision_indices": matched,
                                         "resolution_difference_revision_indices": changed})
                counts["checkpoint_matches"] += 1
                continue
            reason = "state_signature_unmatched"
        snapshot_unresolved.append({**common, "reason": reason})
        unresolved_reasons[reason] += 1
        counts["checkpoint_unresolved"] += 1

    counts["entities"] = len(entities)
    return {
        "schema_version": SCHEMA_VERSION,
        "kind": "vrfkit_killdata_state_projection",
        "provenance": _clone(provenance),
        "counts": dict(sorted(counts.items())),
        "entities": list(entities.values()),
        "checkpoint_snapshots": {
            "matches": snapshot_matches,
            "unresolved": snapshot_unresolved,
            "unresolved_by_reason": dict(sorted(unresolved_reasons.items())),
        },
    }
