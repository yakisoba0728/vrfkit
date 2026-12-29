"""Independent opening, equipment, operator, recipient and departure evidence."""
from __future__ import annotations

from collections import defaultdict

from ..wire import WireError
from .blind_assets import CAUSERS, DECOY, GUIDE, HAWK, ITEMS
from .export_scan import SAMPLED_26
from .inventory_slots import REFERENCES, actor_ref
from .parameters import witness
from .reader import group_slots, match_labels, union
from .respawns import typed
from .team_state import ORDER, prior

SOURCES = {HAWK: GUIDE, **CAUSERS}
CLASSES = SOURCES.keys() | ITEMS.keys()


def _records(source, roster):
    import pyarrow as pa
    import pyarrow.compute as pc

    scoped = [guid for guid, opened in roster.actors.opens.items() if opened["class_path"] in CLASSES]
    if scoped:
        actors = pa.array(scoped, type=pa.uint32())
        probe = union(match_labels("field_name", REFERENCES), group_slots(CLASSES, [h for h, _ in REFERENCES.values()]))
        yield from source.fields(mask=lambda b: pc.and_kleene(pc.is_in(b["actor_net_guid"], value_set=actors), probe(b)))


def _observe(i, row, roster):
    actor, key = row["actor_net_guid"], row["field_name"]
    opened = roster.actors.on_channel(row)
    try:
        if (roster.build not in SAMPLED_26 or not opened or actor & 1 or key not in REFERENCES
                or opened["class_path"] not in CLASSES or opened["class_path"] != row["group_path"]):
            raise WireError("blind_actor")
        typed(row, "value_i64")
        value = actor_ref(row, roster.declared)
        if value & 1:
            raise WireError("blind_reference")
        status = "decoded"
    except WireError as exc:
        status, value = str(exc), None
    record = dict(witness(i, row, value), status=status)
    if value is None:
        record["raw_bits_hex"] = None
    return record


def _origin(roster, fields, opened, closed):
    if closed and (ORDER(closed) <= ORDER(opened) or closed["packet_id"] <= opened["packet_id"]):
        return None
    owner, user = (fields[opened["actor_net_guid"], name] for name in ("Owner", "Instigator"))
    if any(len(rows) != 1 or not rows[0]["value"] or rows[0]["time_ms"] != opened["time_ms"]
           or rows[0]["packet_id"] != opened["packet_id"] for rows in (owner, user)):
        return None
    item, pawn = owner[0]["value"], user[0]["value"]
    rule = SOURCES[opened["class_path"]]
    if (roster.actors.at(pawn, opened) or {}).get("class_path") != rule.body:
        return None
    if rule == DECOY:
        if item in roster.actors.opens or item in roster.registry:
            return None
    elif (roster.actors.at(item, opened) or {}).get("class_path") != rule.item:
        return None
    return dict(owner_net_guid=item, instigator_net_guid=pawn, owner_row_ordinal=ORDER(owner[0]),
                instigator_row_ordinal=ORDER(user[0]))


def _hawks(tracks):
    flights, flashes = defaultdict(list), []
    for row in tracks.values():
        decoded = row["status"] == "decoded"
        if row["class_path"] == HAWK:
            row.update(source_candidates=[], source_net_guid=None)
            if decoded and row["close_ms"] is not None:
                flights[row["owner_net_guid"], row["instigator_net_guid"]].append(row)
        elif row["class_path"] in GUIDE.causers:
            row.update(projectile_candidates=[], projectile_net_guid=None, shifted_projectiles=[], age_ms=None, gap_ms=None)
            if decoded:
                flashes.append(row)
    for flash in flashes:
        for flight in flights[flash["owner_net_guid"], flash["instigator_net_guid"]]:
            gap = flash["time_ms"] - flight["close_ms"]
            if -2000 <= gap <= -1985:
                flash["shifted_projectiles"].append(flight["actor_net_guid"])
            if (0 <= gap <= 15 and flight["close_packet_id"] < flash["packet_id"]
                    and flight["close_ordinal"] < flash["open_ordinal"]):
                flash["projectile_candidates"].append(flight["actor_net_guid"])
                flight["source_candidates"].append(flash["actor_net_guid"])
    for flash in flashes:
        if len(flash["projectile_candidates"]) == 1:
            projectile, = flash["projectile_candidates"]
            flight = tracks[projectile]
            if len(flight["source_candidates"]) == 1:
                flight["source_net_guid"] = flash["actor_net_guid"]
                flash.update(projectile_net_guid=projectile, gap_ms=flash["time_ms"] - flight["close_ms"],
                             age_ms=flash["time_ms"] - flight["time_ms"])


class Sources:
    def __init__(self, source, stream):
        self.roster, self.slots = stream.roster, stream.slots
        roster = self.roster
        self.references, self.fields = [], defaultdict(list)
        self.items, self.tracks = defaultdict(list), {}
        for i, row in _records(source, roster):
            record = _observe(i, row, roster)
            self.references.append(record)
            for name, (h, _) in REFERENCES.items():
                if row["field_name"] == name or row["handle"] == h:
                    self.fields[row["actor_net_guid"], name].append(record)
        for actor, opened in roster.actors.opens.items():
            path = opened["class_path"]
            if path in ITEMS:
                self.items[path].append(actor)
            elif path in SOURCES:
                end = roster.actors.closes.get(actor)
                link = _origin(roster, self.fields, opened, end)
                self.tracks[actor] = dict(actor_net_guid=actor, class_path=path, time_ms=opened["time_ms"],
                                          packet_id=opened["packet_id"], open_ordinal=ORDER(opened),
                                          close_ordinal=end and ORDER(end), close_ms=end and end["time_ms"],
                                          close_packet_id=end and end["packet_id"],
                                          status="decoded" if link else "blind_opening", **(link or {}))
        _hawks(self.tracks)

    def _item(self, item, pawn, track, entry, index):
        actors = self.roster.actors
        opened = actors.at(item, track)
        inventory = self.slots.find(pawn, item, entry, index)
        if not opened or not actors.at(item, entry) or not inventory:
            return None
        start = min(track["owner_row_ordinal"], track["instigator_row_ordinal"])
        result = dict(item_net_guid=item, item_open_ordinal=ORDER(opened), inventory=inventory)
        for name in REFERENCES:
            history = self.fields[item, name]
            prev = prior(history, track, start)
            if not prev or prev["value"] != pawn or prev is not prior(history, entry, index):
                return None
            result[f"item_{name.lower()}_row_ordinal"] = ORDER(prev)
        return result

    def connect(self, entry, rule):
        actor, i = entry["values"]["CausingActor"], entry["first_parent_ordinal"]
        track = self.tracks.get(actor)
        if (not rule or not track or track["status"] != "decoded" or track["class_path"] not in rule.causers
                or entry["checkpoint_index"] is not None or entry["invalidated_at"] is not None
                or max(track["owner_row_ordinal"], track["instigator_row_ordinal"]) >= i
                or not self.roster.actors.at(actor, entry)):
            return None
        user, owner = track["instigator_net_guid"], track["owner_net_guid"]
        body = self.roster.body(user, entry, i)
        if not body:
            return None
        lookup = self.items[rule.item] if rule == DECOY else (owner,)
        items = [result for item in lookup if (result := self._item(item, user, track, entry, i))]
        if len(items) == 1:
            return dict(causer_net_guid=actor, instigator_net_guid=user, owner_net_guid=owner, body=body,
                        basis="unique_inventory_item" if rule == DECOY else "source_owner", **items[0])
        return None


def participants(people, entry, link):
    if entry["checkpoint_index"] is not None or entry["invalidated_at"] is not None:
        return None
    i = entry["first_parent_ordinal"]
    target = people.find(entry["actor_net_guid"], entry, i)
    caster = link and people.find(link["instigator_net_guid"], entry, i)
    if caster and (caster["controlled_pawn"] or caster["body"] != link["body"]):
        caster = None
    a, b = ((person["assignment"] or {}).get("team") if person else None for person in (caster, target))
    relation = None
    if a and b and not target["controlled_pawn"] and a["game_state_net_guid"] == b["game_state_net_guid"]:
        if a["team_component_net_guid"] != b["team_component_net_guid"]:
            relation = "enemy"
        else:
            relation = "self" if caster["body"] == target["body"] else "ally"
    return {"caster": caster, "target": target, "relation": relation}


def departure(entry, signals):
    end, actor = entry["end"], entry["actor_net_guid"]
    if (not end or entry["checkpoint_index"] is not None or entry["invalidated_at"] is not None
            or actor not in signals.bodies):
        return None
    rows = signals.by_time.get((actor, end["time_ms"]), ())
    before = None
    if len(rows) == 1:
        before = ORDER(rows[0]) < end["parent_row_ordinal"] and rows[0]["packet_id"] <= end["packet_id"]
    return dict(signals.at(actor, end["time_ms"]), before_departure=before)
