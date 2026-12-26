#!/usr/bin/env python3
"""Derive evidence-first ability actor ownership and lifecycle candidates.

No cast-count claim. A candidate is admitted only when its class lives below
``/Game/Characters/<name>/`` with an explicit ability path segment. Owner and
Instigator are reported as replicated references, linked to a player only
when an unambiguous one equals a ``SpawnedCharacter`` pawn
(``player_identity.py``), which is still not proof of a cast.

A wake from dormancy continues the lifetime (``domain_lifetimes.py``): the
record keeps the first open's channel, time and class, and reads its rows from
the channel the actor woke on. A wake under another class path is a conflict.
"""

from __future__ import annotations

import json
from collections import Counter, defaultdict
from operator import itemgetter
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest, run_json_cli
from domain_lifetimes import Dormancy
from export_scan import is_u32
from player_identity import FINAL_PROVENANCE, player_bodies
from wire_bits import (InputError, column_records, iter_selected, read_parquet,
                       require_u32_keys, text_mask)


JOIN_KEYS = ("time_ms", "packet_id", "channel_index", "actor_net_guid")
ACTOR_COLUMNS = (*JOIN_KEYS, "event", "class_path")
FIELD_COLUMNS = (*JOIN_KEYS, "object_net_guid", "group_path", "field_name", "value_i64")
ACTOR_EVENTS = ("open", "close", "dormant")
UNRESOLVED_REASONS = (
    "channel_reused_without_close", "same_packet_channel_reopen_ambiguous",
    "component_reference_rows_ignored", "manifest_character_guid_conflict",
    "owner_missing", "owner_null_reference", "owner_conflicting_updates",
    "instigator_missing", "instigator_null_reference",
    "instigator_conflicting_updates", "owner_instigator_player_conflict",
    "no_unambiguous_manifest_player_reference", "wake_class_conflict",
)


def classify_candidate(class_path: str | None) -> dict | None:
    """Return structural classification evidence, never a name-keyword guess."""
    if not class_path:
        return None
    parts = class_path.split("/")
    if len(parts) < 5 or parts[:3] != ["", "Game", "Characters"]:
        return None
    character = parts[3]
    if character.startswith("_"):
        return None
    evidence = next((part for part in parts[4:-1]
                     if part.casefold() == "abilities"
                     or part.casefold().startswith("ability_")), None)
    if evidence is None:
        return None
    return {
        "classification": "character_ability_path_candidate",
        "classification_provenance": "class_path_segment",
        "classification_evidence": evidence,
        "character_path_segment": character,
    }


def _position(row: dict) -> tuple[int, int]:
    return row["time_ms"], row["packet_id"]


def _reference(rows: list[dict], field: str) -> dict:
    evidence = []
    for row in rows:
        if row.get("field_name") != field or row.get("value_i64") is None:
            continue
        guid = row["value_i64"]
        if not is_u32(guid):
            raise InputError(f"invalid {field} value_i64 reference")
        evidence.append({"net_guid": guid, "time_ms": row["time_ms"], "packet_id": row["packet_id"]})
    values = sorted({row["net_guid"] for row in evidence if row["net_guid"] != 0})
    only_null = bool(evidence) and not values
    return {
        "net_guid": values[0] if len(values) == 1 else None,
        "status": "resolved" if len(values) == 1 else
                  ("null_reference" if only_null else
                   ("missing" if not values else "conflicting_updates")),
        "evidence": evidence,
    }


def _sources(export_dir):
    """Share the field projection while resolving identity before actor joins."""
    manifest = load_manifest(export_dir)
    names = pa.array(["Owner", "Instigator", "SpawnedCharacter"])
    spawned, references = [], []
    for ordinal, row in iter_selected(export_dir / "fields.parquet", list(FIELD_COLUMNS),
                                      lambda b: text_mask(b, "field_name", pc.is_in, names)):
        if row["field_name"] == "SpawnedCharacter":
            spawned.append(row)
        else:
            references.append((ordinal, row))
    bodies = player_bodies(manifest, spawned)
    actors = list(column_records(read_parquet(
        export_dir / "actors.parquet", columns=list(ACTOR_COLUMNS))))
    for ordinal, row in enumerate(actors):
        require_u32_keys(ordinal, row, "actors", *JOIN_KEYS)
    fields_by_actor = defaultdict(list)
    for ordinal, row in references:
        require_u32_keys(ordinal, row, "fields", *JOIN_KEYS)
        fields_by_actor[row["actor_net_guid"]].append(row)
    return bodies, actors, fields_by_actor


def _channel_at(channels: list, position: tuple[int, int]) -> int:
    """The channel the lifetime was on; `channels` holds (from position, channel)."""
    return next(channel for start, channel in reversed(channels) if start <= position)


def _bounded(rows: list[dict], instance: dict, end: tuple[int, int] | None,
             before: tuple[int, int] | None) -> list[dict]:
    """The actor's field rows on its channel, from this lifetime's open to its end."""
    start = _position(instance)
    return [row for row in rows
            if _position(row) >= start
            and row["channel_index"] == _channel_at(instance["channels"], _position(row))
            and (end is None or _position(row) <= end)
            and (before is None or _position(row) < before)]


def _player_link(references: tuple, players: dict, ambiguous: bool) -> tuple[int | None, bool]:
    """The one player the references name, and whether they name two."""
    named = {ref["net_guid"] for ref in references
             if ref["status"] == "resolved" and ref["net_guid"] in players}
    blocked = ambiguous or any(ref["status"] == "conflicting_updates" for ref in references)
    link = next(iter(named)) if len(named) == 1 and not blocked else None
    return link, len(named) > 1


def _record(instance: dict, close_row: dict | None, ended_by: str | None,
            bounded: list[dict], bodies) -> dict:
    """One candidate lifetime; `ended_by` is why a later open cut it off."""
    related = [row for row in bounded if row["object_net_guid"] is None
               and row.get("group_path") == instance["class_path"]]
    owner = _reference(related, "Owner")
    instigator = _reference(related, "Instigator")
    link, two_players = _player_link((owner, instigator), bodies.subjects,
                                     instance["same_packet_reopen"])
    reasons = {
        ended_by,
        "wake_class_conflict" if instance["wake_class_conflict"] else None,
        "same_packet_channel_reopen_ambiguous" if instance["same_packet_reopen"] else None,
        "component_reference_rows_ignored" if len(related) != len(bounded) else None,
        "owner_instigator_player_conflict" if two_players else None,
        "no_unambiguous_manifest_player_reference" if link is None else None,
    }
    if any(ref["net_guid"] in bodies.conflicts
           for ref in (owner, instigator) if ref["net_guid"] is not None):
        reasons.add("manifest_character_guid_conflict")
    for name, ref in (("owner", owner), ("instigator", instigator)):
        if ref["status"] != "resolved":
            reasons.add(f"{name}_{ref['status']}")
    events = instance["following_events"]
    return {
        **instance["classification"],
        "actor_net_guid": instance["actor_net_guid"],
        "channel_index": instance["channel_index"],
        "class_path": instance["class_path"],
        "opened_time_ms": instance["time_ms"],
        "opened_packet_id": instance["packet_id"],
        "closed_time_ms": close_row["time_ms"] if close_row else None,
        "closed_packet_id": close_row["packet_id"] if close_row else None,
        "lifecycle_status": "closed" if close_row else "right_censored",
        "last_seen_event_time_ms": max([instance["time_ms"]] + [row["time_ms"] for row in events]),
        "dormant_observations": [{"time_ms": row["time_ms"], "packet_id": row["packet_id"]}
                                 for row in events if row["event"] == "dormant"],
        "replicated_owner": owner,
        "replicated_instigator": instigator,
        "linked_player_net_guid": link,
        "linked_player_subject": bodies.subjects.get(link),
        "player_reference_provenance": (
            None if not link else
            "manifest_character_net_guid_reference"
            if bodies.provenance[link] == FINAL_PROVENANCE else
            "spawned_character_history_reference"),
        "unresolved_reasons": sorted(reasons - {None}),
    }


def _unlink_ambiguous(record: dict) -> None:
    """Its channel reopened in the packet that closed it: keep no player link."""
    record["linked_player_net_guid"] = None
    record["linked_player_subject"] = None
    record["player_reference_provenance"] = None
    record["unresolved_reasons"] = sorted(set(record["unresolved_reasons"] + [
        "same_packet_channel_reopen_ambiguous",
        "no_unambiguous_manifest_player_reference",
    ]))


class _Lifetimes:
    """Follow lifecycle rows in physical order; only candidate lifetimes become records."""

    def __init__(self, fields_by_actor: dict, bodies):
        self.records = []
        self.wakes = 0
        self._fields, self._bodies = fields_by_actor, bodies
        self._dormancy = Dormancy()
        self._latest = {}  # actor -> (channel, class path) of its latest open
        self._open = {}  # actor -> candidate lifetime
        self._awake_on = {}  # channel -> actor of the awake candidate holding it
        self._closed = {}  # channel -> (position, record index) of its latest close

    def _finish(self, instance: dict, close_row: dict | None, ended_by: str | None,
                before: tuple[int, int] | None) -> None:
        end = _position(close_row) if close_row else None
        bounded = _bounded(self._fields[instance["actor_net_guid"]], instance, end, before)
        self.records.append(_record(instance, close_row, ended_by, bounded, self._bodies))

    def _release(self, actor: int) -> dict:
        instance = self._open.pop(actor)
        channel = instance["channels"][-1][1]
        if self._awake_on.get(channel) == actor:
            del self._awake_on[channel]
        return instance

    def opened(self, row: dict) -> None:
        guid, channel, position = row["actor_net_guid"], row["channel_index"], _position(row)
        class_path = row.get("class_path")
        woke = self._dormancy.continues(guid, "open")
        conflict = woke and self._latest[guid][1] != class_path
        self._latest[guid] = channel, class_path
        closed_at, closed_record = self._closed.get(channel, (None, None))
        same_packet = closed_at == position
        if same_packet:
            _unlink_ambiguous(self.records[closed_record])
        woken = None
        # A sleeping actor holds no channel, so another actor's open leaves it alone.
        for actor in dict.fromkeys((self._awake_on.get(channel), guid)):
            if actor not in self._open:
                continue
            previous = self._release(actor)
            ambiguous = same_packet or _position(previous) == position
            # Reuse can be ambiguous at either end of a lifetime.
            previous["same_packet_reopen"] |= ambiguous
            if actor == guid and woke and not conflict:
                woken = previous
                continue
            same_packet |= ambiguous
            ended_by = "wake_class_conflict" if actor == guid and conflict else "channel_reused_without_close"
            self._finish(previous, None, ended_by, position)
        if woken is not None:
            self.wakes += 1
            if woken["channels"][-1][1] != channel:
                woken["channels"].append((position, channel))
            woken["following_events"].append(row)
        else:
            classification = classify_candidate(class_path)
            if not classification:
                return
            woken = {**row, "classification": classification, "following_events": [],
                     "channels": [(position, channel)], "same_packet_reopen": same_packet,
                     "wake_class_conflict": conflict}
        self._open[guid] = woken
        self._awake_on[channel] = guid

    def followed(self, row: dict) -> None:
        """A `dormant` or `close` row; one on another channel says nothing about the actor."""
        guid, channel = row["actor_net_guid"], row["channel_index"]
        if self._latest.get(guid, (None, None))[0] != channel:
            return
        self._dormancy.continues(guid, row["event"])
        instance = self._open.get(guid)
        if instance is None:
            return
        instance["following_events"].append(row)
        if row["event"] == "dormant":
            if self._awake_on.get(channel) == guid:
                del self._awake_on[channel]
        elif row["event"] == "close":
            self._finish(self._release(guid), row, None, None)
            self._closed[channel] = (_position(row), len(self.records) - 1)

    def finish_open(self) -> None:
        for instance in self._open.values():
            self._finish(instance, None, None, None)


def _totals(records: list[dict], wakes: int, event_counts: Counter, bodies) -> dict:
    linked = sum(row["linked_player_net_guid"] is not None for row in records)
    closed = sum(row["lifecycle_status"] == "closed" for row in records)
    reason_counts = Counter(reason for row in records for reason in row["unresolved_reasons"])
    return {
        "candidate_instances": len(records), "linked_player_reference": linked,
        "linked_via_non_final_spawned_character": sum(
            row["player_reference_provenance"] == "spawned_character_history_reference"
            for row in records),
        "unresolved_player_reference": len(records) - linked,
        "conflicting_manifest_character_guids": len(bodies.conflicts),
        "player_identity": bodies.counts,
        "unresolved_reasons": {reason: reason_counts[reason] for reason in UNRESOLVED_REASONS},
        "closed": closed, "right_censored": len(records) - closed,
        "went_dormant": sum(bool(row["dormant_observations"]) for row in records),
        "woke_from_dormancy": wakes,
        "actor_events_seen": dict(sorted(event_counts.items())),
    }


def build(export_dir: Path) -> dict:
    bodies, actors, fields_by_actor = _sources(export_dir)
    lifetimes = _Lifetimes(fields_by_actor, bodies)
    event_counts = Counter({event: 0 for event in ACTOR_EVENTS})
    actors.sort(key=itemgetter("time_ms", "packet_id", "channel_index"))
    for row in actors:
        event_counts[row["event"]] += 1
        if row["event"] == "open":
            lifetimes.opened(row)
        else:
            lifetimes.followed(row)
    lifetimes.finish_open()
    records = sorted(lifetimes.records, key=lambda r: (r["opened_time_ms"], r["opened_packet_id"],
                                                       r["channel_index"], r["actor_net_guid"]))
    return {
        "schema_version": 1,
        "semantics": "candidate actor lifecycles; not an ability cast ledger",
        "source": str(export_dir.resolve()),
        "records": records,
        "totals": _totals(records, lifetimes.wakes, event_counts, bodies),
    }


def summary(document, out):
    totals = document["totals"]
    yield "wrote {} ({} candidate(s), {} linked, {} unresolved, {} closed, {} right-censored)".format(
        out, totals["candidate_instances"], totals["linked_player_reference"],
        totals["unresolved_player_reference"], totals["closed"], totals["right_censored"])
    # Printed with its zero, so 0 reads as "none".
    yield "  linked via an earlier SpawnedCharacter pawn: {}; player identity: {}".format(
        totals["linked_via_non_final_spawned_character"],
        json.dumps(totals["player_identity"], sort_keys=True))
    yield "  unresolved reasons: {}".format(
        json.dumps(totals["unresolved_reasons"], sort_keys=True))
    yield "  actor events seen: {}".format(
        json.dumps(totals["actor_events_seen"], sort_keys=True))
    yield "  went dormant: {}; conflicting manifest character guids: {}".format(
        totals["went_dormant"], totals["conflicting_manifest_character_guids"])
    yield "  lifetimes continued by a wake: {}".format(totals["woke_from_dormancy"])


def main(argv: list[str] | None = None) -> int:
    return run_json_cli(__doc__, build, summary, argv, sources=[Path(__file__)], indent=2)


if __name__ == "__main__":
    raise SystemExit(main())
