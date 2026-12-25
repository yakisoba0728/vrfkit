"""Resolve the actor behind a blind and corroborate the ability separately.

The owner on the decoy does not name a registered item. Its instigator
can still have one matching equippable in inventory. Preserve both GUIDs.
"""
from __future__ import annotations

from collections import defaultdict

import pyarrow as pa
import pyarrow.compute as pc

from blind_assets import CAUSERS, DECOY, GUIDE, HAWK, ITEMS
from blind_manager import UNOBSERVED
from combat_reports import _typed
from effect_links import REFERENCES, actor_ref, witness
from extract_section_observations import FIELDS
from inventory_slots import BUILDS
from reload_evidence import ORDER, _prior
from wire_bits import WireError, iter_selected, text_mask

SOURCES = {**CAUSERS, HAWK: GUIDE}
CLASSES = SOURCES | ITEMS


def _opening(rows, actor):
    if len(rows) != 1:
        return None
    row, = rows
    if (row["value"] and row["packet_id"] == actor["packet_id"] and row["time_ms"] == actor["time_ms"]):
        return row
    return None


def _links(roster, opened, fields):
    a, path = opened["actor_net_guid"], opened["class_path"]
    owner = _opening(fields[a, "Owner"], opened)
    instigator = _opening(fields[a, "Instigator"], opened)
    if not owner or not instigator:
        return None
    item, body = owner["value"], instigator["value"]
    pawn = roster.actors.at(body, opened)
    rule = SOURCES[path]
    if not pawn or pawn["class_path"] != rule.body:
        return None
    if rule == DECOY:
        if item in roster.actors.opens or item in roster.registry:
            return None
    else:
        source = roster.actors.at(item, opened)
        if not source or source["class_path"] != rule.item:
            return None
    return dict(owner_net_guid=item, instigator_net_guid=body, owner_row_ordinal=ORDER(owner),
                instigator_row_ordinal=ORDER(instigator))


def _track(roster, opened, fields):
    a = opened["actor_net_guid"]
    end = roster.actors.closes.get(a)
    links = _links(roster, opened, fields)
    if end and (ORDER(end) <= ORDER(opened) or end["packet_id"] <= opened["packet_id"]):
        links = None
    return dict(actor_net_guid=a, class_path=opened["class_path"], open_ordinal=ORDER(opened),
                time_ms=opened["time_ms"], packet_id=opened["packet_id"], close_ordinal=end and ORDER(end),
                close_ms=end and end["time_ms"], close_packet_id=end and end["packet_id"],
                status="decoded" if links else "blind_opening", **(links or {}))


def _pair(tracks):
    projectiles, sources = defaultdict(list), []
    for row in tracks.values():
        good = row["status"] == "decoded"
        if row["class_path"] == HAWK:
            row.update(source_candidates=[], source_net_guid=None)
            if good and row["close_ms"] is not None:
                projectiles[row["owner_net_guid"], row["instigator_net_guid"]].append(row)
        elif row["class_path"] in GUIDE.causers:
            row.update(projectile_candidates=[], shifted_projectiles=[], projectile_net_guid=None,
                       age_ms=None, gap_ms=None)
            if good:
                sources.append(row)
    for source in sources:
        for shot in projectiles[source["owner_net_guid"], source["instigator_net_guid"]]:
            gap = source["time_ms"] - shot["close_ms"]
            if 0 <= gap+2000 <= 15:
                source["shifted_projectiles"].append(shot["actor_net_guid"])
            if (0 <= gap <= 15 and shot["close_packet_id"] < source["packet_id"]
                    and shot["close_ordinal"] < source["open_ordinal"]):
                source["projectile_candidates"].append(shot["actor_net_guid"])
                shot["source_candidates"].append(source["actor_net_guid"])
    for source in sources:
        if len(source["projectile_candidates"]) == 1:
            shot = tracks[source["projectile_candidates"][0]]
            if len(shot["source_candidates"]) == 1:
                shot["source_net_guid"] = source["actor_net_guid"]
                source.update(projectile_net_guid=shot["actor_net_guid"], age_ms=source["time_ms"]-shot["time_ms"],
                              gap_ms=source["time_ms"]-shot["close_ms"])


class Sources:
    def __init__(self, roster, slots, rows):
        self.roster, self.slots = roster, slots
        self.fields = defaultdict(list)
        self.references = [self._observe(i, row) for i, row in rows]
        self.tracks, self.items = {}, defaultdict(list)
        for a, opened in roster.actors.opens.items():
            path = opened["class_path"]
            if path in SOURCES:
                self.tracks[a] = _track(roster, opened, self.fields)
            elif path in ITEMS:
                self.items[path].append(a)
        _pair(self.tracks)

    @staticmethod
    def mask(roster):
        ids = [a for a, r in roster.actors.opens.items() if r["class_path"] in CLASSES]
        if not ids:
            return None
        actors = pa.array(ids, pa.uint32())
        paths = pa.array(list(CLASSES))
        names = pa.array(list(REFERENCES))
        handles = pa.array([h for h, _ in REFERENCES.values()], pa.uint32())

        def mask(batch):
            actor = pc.is_in(batch.column("actor_net_guid"), actors)
            path = text_mask(batch, "group_path", pc.is_in, paths)
            name = text_mask(batch, "field_name", pc.is_in, names)
            slot = pc.is_in(batch.column("handle"), handles)
            return pc.and_kleene(actor, pc.or_kleene(name, pc.and_kleene(path, slot)))

        return mask

    @classmethod
    def read(cls, export, roster, slots):
        mask = cls.mask(roster)
        if mask is None:
            return cls(roster, slots, ())
        probe = ["actor_net_guid", "group_path", "field_name", "handle"]
        return cls(roster, slots, iter_selected(export / "fields.parquet", FIELDS, mask, probe_columns=probe))

    def _observe(self, i, row):
        roster = self.roster
        a, name = row["actor_net_guid"], row["field_name"]
        opened = roster.actors.at(a, row)
        try:
            if (roster.build not in BUILDS - UNOBSERVED or not opened or a & 1 or name not in REFERENCES
                    or opened["class_path"] not in CLASSES or row["group_path"] != opened["class_path"]
                    or row["channel_index"] != opened["channel_index"]):
                raise WireError("blind_actor")
            _typed(row, "value_i64")
            value = actor_ref(row, roster.declared)
            if value & 1:
                raise WireError("blind_reference")
            status = "decoded"
        except WireError as exc:
            status, value = str(exc), None
        record = dict(witness(row, i, value), status=status)
        if value is None:
            record["raw_bits_hex"] = None
        # A conflicting name and handle can damage either prior link.
        for key, (h, _) in REFERENCES.items():
            if name == key or row["handle"] == h:
                self.fields[a, key].append(record)
        return record

    def _item(self, item, body, source, entry, i):
        actors = self.roster.actors
        opened = actors.at(item, source)
        if not opened or not actors.at(item, entry):
            return None
        when = min(source["owner_row_ordinal"], source["instigator_row_ordinal"])
        inventory = self.slots.find(body, item, entry, i)
        if not inventory:
            return None
        prior = {}
        for key in REFERENCES:
            series = self.fields[item, key]
            before = _prior(series, dict(source, physical_row_ordinal=when))
            current = _prior(series, dict(entry, physical_row_ordinal=i))
            if not before or before["value"] != body or before is not current:
                return None
            prior["item_" + key.lower() + "_row_ordinal"] = ORDER(before)
        return dict(item_net_guid=item, item_open_ordinal=ORDER(opened), inventory=inventory, **prior)

    def connect(self, entry, rule):
        a = entry["values"]["CausingActor"]
        source = self.tracks.get(a)
        i = entry["first_parent_ordinal"]
        if (entry["checkpoint_index"] is not None or entry.get("invalidated_at") is not None
                or not source or source["status"] != "decoded" or source["class_path"] not in rule.causers
                or max(source["owner_row_ordinal"], source["instigator_row_ordinal"]) >= i
                or not self.roster.actors.at(a, entry)):
            return None
        owner, actor = source["owner_net_guid"], source["instigator_net_guid"]
        body = self.roster.body(actor, entry, i)
        if not body:
            return None
        candidates = self.items[rule.item] if rule == DECOY else [owner]
        valid = [pair for item in candidates if (pair := self._item(item, actor, source, entry, i))]
        if len(valid) != 1:
            return None
        return dict(causer_net_guid=a, instigator_net_guid=actor, owner_net_guid=owner, body=body,
                    basis="unique_inventory_item" if rule == DECOY else "source_owner", **valid[0])
