#!/usr/bin/env python3
"""Follow character ability actors across opens, wakes and closes.

Only an exact class match supplies a roster slot and role. Unknown classes
under explicit ability directories remain structural candidates. Owner and
Instigator can link a player body to an actor without proving a cast.
Use --with-instigators to check the first positive Instigator write against
earlier reciprocal body or controlled pawn references.
"""

from __future__ import annotations

import json
from collections import Counter, defaultdict
from operator import itemgetter
from pathlib import Path

from ability_classes import ABILITY_CLASSES, ability_segment
from atomic_io import load_manifest, run_json_cli
import combat_actors
import controlled_pawns
from domain_lifetimes import Dormancy, channel_opening
from effect_links import actor_ref
from movement_evidence import Actors
from player_identity import FINAL_PROVENANCE, actor_references, manifest_subjects, player_bodies
from replication_schema import main_declarations
from wire_bits import (ACTOR_COORDINATES as JOIN_KEYS, WireError, column_records, optional_scalar, owner_reference,
                       read_parquet, require_u32_keys)


ACTOR_COLUMNS = (*JOIN_KEYS, "event", "class_path")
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
    if not class_path:
        return None
    known = ABILITY_CLASSES.get(class_path)
    evidence = class_path if known else ability_segment(class_path)
    if evidence is None:
        return None
    return {
        "classification": "character_ability_path_candidate",
        "classification_provenance": "exact_class_path" if known else "class_path_segment",
        "classification_evidence": evidence,
        "character_path_segment": class_path.split("/", 4)[3],
        "ability_slot": known.ability_slot if known else None,
        "ability_name": known.ability_name if known else None,
        "actor_category": known.actor_category if known else None,
    }


def _position(row: dict) -> tuple[int, int]:
    return row["time_ms"], row["packet_id"]


def _reference(rows: list[dict], field: str) -> dict:
    evidence = []
    for row in rows:
        if row["field_name"] == field:
            if field == "Owner":
                owner_reference(row)
            else:
                optional_scalar(row, "ref")
            if (guid := row["value_i64"]) is not None:
                evidence.append({"net_guid": guid, "time_ms": row["time_ms"], "packet_id": row["packet_id"]})
    values = sorted({row["net_guid"] for row in evidence if row["net_guid"] != 0})
    if len(values) == 1:
        return {"net_guid": values[0], "status": "resolved", "evidence": evidence}
    status = "conflicting_updates" if values else "null_reference" if evidence else "missing"
    return {"net_guid": None, "status": status, "evidence": evidence}


class _Instigators:
    """Follow Instigator only. A pawn owning the effect can belong to a different player."""

    def __init__(self, manifest, actors, bodies):
        self.roster = combat_actors.Roster(manifest["replay_build"], main_declarations(manifest),
                                          {}, Actors(actors))
        self.pawns = controlled_pawns.Possession(self.roster)
        self.bodies = bodies
        self.players = manifest_subjects(manifest)

    def observe(self, i, row):
        if controlled_pawns.relevant(row):
            self.pawns.observe(i, row)
        elif row["field_name"] in ("SpawnedCharacter", "PlayerState") and combat_actors.relevant(row):
            self.roster.observe(i, row)

    def evidence(self, rows, target, linked):
        if not target:
            return None
        first = None
        for row in rows:
            if row["field_name"] != "Instigator":
                continue
            opened = self.roster.actors.on_channel(row)
            if not opened or opened["class_path"] != row["group_path"] or row["actor_net_guid"] == target:
                return None
            try:
                value = actor_ref(row, self.roster.declared)
            except WireError:
                return None
            if value and value != target:
                return None
            if value and first is None:
                first = row
        if first is None:
            return None
        i = first["physical_row_ordinal"]
        opened = self.roster.actors.at(target, first)
        if not opened:
            return None
        pawn = None
        if opened["class_path"] in controlled_pawns.PAWNS:
            pawn = self.pawns.resolve(target, first, i)
            if (not pawn or target in self.bodies.subjects or target in self.bodies.conflicts
                    or pawn["shared_owner_net_guid"] == first["actor_net_guid"]):
                return None
            body = pawn["source_body"]
        else:
            body = self.roster.body(target, first, i)
        if not body:
            return None
        who = body["character_net_guid"]
        if (who not in self.bodies.subjects or who == first["actor_net_guid"]
                or self.players.get(body["player_state_net_guid"]) != self.bodies.subjects[who]
                or (linked is not None and who != linked)):
            return None
        # A teleport or recharge proxy can replicate on another agent's body.
        path = self.roster.actors.opens[who]["class_path"]
        group = first["group_path"].split("/", 4)[3]
        same = path.startswith(f"/Game/Characters/{group}/") if path.startswith("/Game/Characters/") else None
        return {"physical_row_ordinal": i, "body": body, "controlled_pawn": pawn,
                "same_character_path_segment": same}


def _sources(export_dir, with_instigators):
    """Share the field projection while resolving identity before actor joins."""
    manifest = load_manifest(export_dir)
    spawned, references = [], []
    extra = ("PlayerState",) if with_instigators else ()
    for ordinal, row in actor_references(export_dir, *extra, channel=True, full=with_instigators):
        if row["field_name"] == "SpawnedCharacter":
            spawned.append(row)
            if not with_instigators:
                continue
        references.append((ordinal, row))
    bodies = player_bodies(manifest, spawned)
    actors = list(column_records(read_parquet(
        export_dir / "actors.parquet", columns=list(ACTOR_COLUMNS))))
    for ordinal, row in enumerate(actors):
        require_u32_keys(ordinal, row, "actors", *JOIN_KEYS)
    instigators = _Instigators(manifest, actors, bodies) if with_instigators else None
    fields_by_actor = defaultdict(list)
    for ordinal, row in references:
        require_u32_keys(ordinal, row, "fields", *JOIN_KEYS)
        if instigators:
            instigators.observe(ordinal, row)
            if row["field_name"] not in ("Instigator", "Owner"):
                continue
            row["physical_row_ordinal"] = ordinal
        fields_by_actor[row["actor_net_guid"]].append(row)
    return bodies, actors, fields_by_actor, instigators


def _bounded(rows, instance, before):
    """The actor must still hold the channel on both clocks when it writes."""
    events = tuple(enumerate((instance, *instance["following_events"])))
    return [row for row in rows
            if (before is None or (row["time_ms"] <= before[0] and row["packet_id"] <= before[1]
                                   and _position(row) != before))
            and channel_opening(events, row, allow_close=True, allow_open_packet=True)]


def _player_link(references: tuple, players: dict, ambiguous: bool) -> tuple[int | None, bool]:
    """The one player the references name, and whether they name two."""
    named = {ref["net_guid"] for ref in references
             if ref["status"] == "resolved" and ref["net_guid"] in players}
    blocked = ambiguous or any(ref["status"] == "conflicting_updates" for ref in references)
    link = next(iter(named)) if len(named) == 1 and not blocked else None
    return link, len(named) > 1


def _record(instance: dict, close_row: dict | None, ended_by: str | None,
            bounded: list[dict], bodies, instigators) -> dict:
    """One candidate lifetime; `ended_by` is why a later open cut it off."""
    related = [row for row in bounded if row["object_net_guid"] is None
               and row.get("group_path") == instance["class_path"]]
    owner = _reference(related, "Owner")
    instigator = _reference(related, "Instigator")
    conflict = any(ref["net_guid"] in bodies.conflicts for ref in (owner, instigator))
    ambiguous = (instance["same_packet_reopen"] or instance["wake_class_conflict"]
                 or ended_by == "wake_class_conflict" or conflict)
    link, two_players = _player_link((owner, instigator), bodies.subjects, ambiguous)
    reasons = {
        ended_by,
        "wake_class_conflict" if instance["wake_class_conflict"] else None,
        "same_packet_channel_reopen_ambiguous" if instance["same_packet_reopen"] else None,
        "component_reference_rows_ignored" if len(related) != len(bounded) else None,
        "owner_instigator_player_conflict" if two_players else None,
        "manifest_character_guid_conflict" if conflict else None,
        "no_unambiguous_manifest_player_reference" if link is None else None,
    }
    for name, ref in (("owner", owner), ("instigator", instigator)):
        if ref["status"] != "resolved":
            reasons.add(f"{name}_{ref['status']}")
    events = instance["following_events"]
    record = {
        **instance["classification"],
        **{k: instance[k] for k in ("actor_net_guid", "channel_index", "class_path")},
        "opened_time_ms": instance["time_ms"], "opened_packet_id": instance["packet_id"],
        **{f"closed_{k}": close_row[k] if close_row else None for k in ("time_ms", "packet_id")},
        "lifecycle_status": "closed" if close_row else "right_censored",
        "last_seen_event_time_ms": max([instance["time_ms"]] + [row["time_ms"] for row in events]),
        "dormant_observations": [{"time_ms": row["time_ms"], "packet_id": row["packet_id"]}
                                 for row in events if row["event"] == "dormant"],
        "replicated_owner": owner, "replicated_instigator": instigator,
        "linked_player_net_guid": link, "linked_player_subject": bodies.subjects.get(link),
        "player_reference_provenance": (
            None if not link else
            "manifest_character_net_guid_reference"
            if bodies.provenance[link] == FINAL_PROVENANCE else
            "spawned_character_history_reference"),
        "unresolved_reasons": sorted(reasons - {None}),
    }
    if instigators:
        blocked = ambiguous or two_players or owner["status"] == "conflicting_updates"
        record["instigator_evidence"] = (
            None if blocked else instigators.evidence(related, instigator["net_guid"], link))
    return record


def _unlink_ambiguous(record: dict) -> None:
    """Its channel reopened in the packet that closed it: keep no player link."""
    record.update(linked_player_net_guid=None, linked_player_subject=None, player_reference_provenance=None)
    if "instigator_evidence" in record:
        record["instigator_evidence"] = None
    record["unresolved_reasons"] = sorted(set(record["unresolved_reasons"]) | {
        "same_packet_channel_reopen_ambiguous", "no_unambiguous_manifest_player_reference"})


class _Lifetimes:
    """Follow lifecycle rows in physical order; only candidate lifetimes become records."""

    def __init__(self, fields_by_actor: dict, bodies, instigators=None):
        self.records = []
        self.wakes = 0
        self._fields, self._bodies = fields_by_actor, bodies
        self._instigators = instigators
        self._dormancy = Dormancy()
        self._latest = {}  # actor -> (channel, class path) of its latest open
        self._open = {}  # actor -> candidate lifetime
        self._awake_on = {}  # channel -> actor of the awake candidate holding it
        self._closed = {}  # channel -> (position, record index) of its latest close

    def _finish(self, instance: dict, close_row: dict | None, ended_by: str | None,
                before: tuple[int, int] | None) -> None:
        bounded = _bounded(self._fields[instance["actor_net_guid"]], instance, before)
        self.records.append(_record(instance, close_row, ended_by, bounded, self._bodies, self._instigators))

    def _release(self, actor: int) -> dict:
        instance = self._open.pop(actor)
        channel = instance["current_channel"]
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
            woken["following_events"].append(row)
        else:
            classification = classify_candidate(class_path)
            if not classification:
                return
            woken = {**row, "classification": classification, "following_events": [],
                     "same_packet_reopen": same_packet,
                     "wake_class_conflict": conflict}
        woken["current_channel"] = channel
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
        "exact_class_matches": sum(row["actor_category"] is not None for row in records),
        "actor_categories": dict(sorted(Counter(row["actor_category"] or "unmapped"
                                                for row in records).items())),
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


def build(export_dir: Path, *, with_instigators=False) -> dict:
    bodies, actors, fields_by_actor, instigators = _sources(export_dir, with_instigators)
    lifetimes = _Lifetimes(fields_by_actor, bodies, instigators)
    event_counts = Counter({event: 0 for event in ACTOR_EVENTS})
    actors.sort(key=itemgetter("time_ms", "packet_id", "channel_index"))
    for row in actors:
        event_counts[row["event"]] += 1
        if row["event"] == "open":
            lifetimes.opened(row)
        else:
            lifetimes.followed(row)
    lifetimes.finish_open()
    records = sorted(lifetimes.records, key=itemgetter(
        "opened_time_ms", "opened_packet_id", "channel_index", "actor_net_guid"))
    totals = _totals(records, lifetimes.wakes, event_counts, bodies)
    if with_instigators:
        proofs = [row["instigator_evidence"] for row in records if row["instigator_evidence"]]
        totals["verified_instigators"] = len(proofs)
        totals["via_controlled_pawn"] = sum(p["controlled_pawn"] is not None for p in proofs)
    return {
        "schema_version": 1,
        "semantics": "candidate actor lifecycles; not an ability cast ledger",
        "source": str(export_dir.resolve()),
        "records": records,
        "totals": totals,
    }


def summary(document, out):
    totals = document["totals"]
    yield "wrote {} ({} candidate(s), {} linked, {} unresolved, {} closed, {} right-censored)".format(
        out, totals["candidate_instances"], totals["linked_player_reference"],
        totals["unresolved_player_reference"], totals["closed"], totals["right_censored"])
    yield "  linked via an earlier SpawnedCharacter pawn: {}; player identity: {}".format(
        totals["linked_via_non_final_spawned_character"],
        json.dumps(totals["player_identity"], sort_keys=True))
    for key in ("actor_categories", "unresolved_reasons", "actor_events_seen"):
        yield f"  {key.replace('_', ' ')}: {json.dumps(totals[key], sort_keys=True)}"
    yield "  went dormant: {}; conflicting manifest character guids: {}".format(
        totals["went_dormant"], totals["conflicting_manifest_character_guids"])
    yield "  lifetimes continued by a wake: {}".format(totals["woke_from_dormancy"])
    if "verified_instigators" in totals:
        yield "  verified instigators: {}; via controlled pawn: {}".format(
            totals["verified_instigators"], totals["via_controlled_pawn"])


def main(argv: list[str] | None = None) -> int:
    return run_json_cli(__doc__, build, summary, argv, sources=[Path(__file__)], indent=2,
                        switches={"with_instigators": "require earlier reciprocal evidence for a separate "
                                  "instigator link, including controlled pawns"})


if __name__ == "__main__":
    raise SystemExit(main())
