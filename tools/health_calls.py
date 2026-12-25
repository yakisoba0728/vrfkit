"""Whole heal, overheal decay and section-change calls, in wire order.

The array *follows* its expanded children. The full call supplies both the
amount and the section deltas. Do not substitute either for the other or
change the sign of a serialized decay delta.
"""
from __future__ import annotations

import re

from continuous_effects import PREFIX, split_calls
import damage_arrays as arrays
from damage_calls import check_column, read_value
import extract_section_observations as sections
from force_damage import BASE, CNC
from inventory_slots import BUILDS
from wire_bits import WireError

HEAL = "MulticastNotifyHeal"
DECAY = "MulticastNotifyOverhealDecay"
CHANGE = "MulticastSectionLifeChange"
CALLS = (HEAL, DECAY, CHANGE)
BY_SECTION = "LifeChangeBySection"
FIRST = {HEAL + ".HealTaken", DECAY + ".DecayApplied", CHANGE + ".LifeChangeEvents[0].ChangedComponent"}
SHORT = {"12.10", "12.11", "13.00"}
EARLY_DECAY = {"11.11", "12.00"}
PLACED_HEALS = {
    "11.06", "11.07", "11.09", "11.10", "11.11", "12.00", "12.01", "12.02", "12.03",
    "12.04", "12.05", "12.06", "13.01", "13.02", "13.04", "13.05", "13.06", "13.08",
    "13.10", "13.11", "china-13.11",
}
SOURCE = {7: ("EventInstigator", 3087885251), 8: ("EventInstigatorPawn", 3901949544)}
AFTER = {
    HEAL: {**SOURCE, 9: ("HealCauser", 546618027)},
    DECAY: {**SOURCE, 9: ("DecayCauser", 3648603088)},
    CHANGE: {6: ("bAliveOnServer", 4168057455), 7: ("Character", 3546095736), 8: ("NetTimestamp", 80663166),
             9: ("RespawnNumber", 3939115845), 10: ("LifeChangeEventIndex", 4106646596)},
}

PHOENIX = "/Game/Characters/Phoenix/Phoenix_PC.Phoenix_PC_C"
GRENADIER = "/Game/Characters/Grenadier/Grenadier_PC.Grenadier_PC_C"
# The two shorter character forms lose different suffixes. The original
# character, expanded section and transmitted scalar constrain both.
SHORT_HEALS = {
    PHOENIX: {"11.07", "11.08", "11.09", "11.10", "12.01", "12.03", "12.09", "13.01",
              "13.02", "13.04", "13.05", "13.10", "13.11"},
    GRENADIER: {"12.03", "12.07", "13.01", "13.02", "13.04", "13.05", "13.10", "13.11"},
}

# A placed actor sends the amount and array without source parameters.
# Match the complete chain. The same actor name can occur on several maps.
PLACED = {
    "Ascent_Gameplay_Dynamic": {"RespawningWallPlate_2", "RespawningWallPlate2_7", "RespawningDestructible_2",
                                "WindowShieldA1", "WindowShieldB1"},
    "Infinity_Gameplay": {"RespawningWallPlate_2", "RespawningWallPlate2"},
    "Jam_Gameplay": {"RespawningWallPlate_2"},
    "Juliett_Gameplay": {"WindowShieldA3"},
    "Plummet_Gameplay": {"RespawningPlummetShootable", "RespawningPlummetShootable3"},
    "Triad_Gameplay": {"RespawningWallPlate_3", "RespawningWallPlate_7", "RespawningWallPlate2_2"},
}
SHOOTABLE = re.compile(r"(RespawningPlummetShootable3?)_UAID_[A-F0-9]{18}_[0-9]{10}")


def _placed(registry, actor, obj, items):
    path, level = registry.get(actor, (None, None))
    outer, world = registry.get(level, (None, None))
    name, package = registry.get(world, (None, None))
    if not path or name not in PLACED or outer != "PersistentLevel" or len(items) != 1:
        raise WireError("health_placed_chain")
    key = path
    if name == "Plummet_Gameplay":
        match = SHOOTABLE.fullmatch(path)
        key = match[1] if match else None
    expected = "/Game/Maps/" + name.partition("_")[0] + "/" + name
    section = items[0]["ChangedComponent"]
    refs = {actor, obj, section, level, world, package}
    if (key not in PLACED[name] or len(refs) != 6 or not all(v and v & 1 for v in refs)
            or registry.get(package) != (expected, None)):
        raise WireError("health_placed_identity")
    label = "ChildRegionDamageSection" if key.startswith("WindowShield") else "HealthDamageSection"
    if registry.get(section) != (label, actor):
        raise WireError("health_placed_section")
    return {"actor_path": path, "level_path": name, "section_path": label}


def grouped(fields):
    return split_calls(fields, FIRST)


def routes(build):
    """The same three calls moved together. Short recordings show only CHANGE."""
    version = build.removeprefix(PREFIX)
    if build not in BUILDS:
        return {}
    result = {}
    for fn in CALLS:
        h, crc = sections.ROUTES[fn][:2]
        if version in SHORT and fn != CHANGE:
            continue
        if version in arrays.OLD:
            if fn == DECAY and version not in EARLY_DECAY:
                continue
            h -= 3
        result[h] = (fn, crc)
    return result


def _short_heal(registry, actor, path, params):
    section, = params[BY_SECTION]
    amount = params["HealTaken"]
    ref = section["ChangedComponent"]
    if (not ref or ref & 1 or registry.get(ref) != ("HealthDamageSection", actor)
            or section["DeltaLife"] != amount or not section["bAliveAfterChange"]):
        raise WireError("health_omitted_section")
    if path == PHOENIX:
        if params["EventInstigatorPawn"] != actor or not 0 < amount <= 1.:
            raise WireError("health_omitted_causer")
    elif not 0 < amount <= 100. or section["LifeResult"] != amount:
        raise WireError("health_omitted_source")


def _signature(fn, declared, end):
    _, _, name, parent, amount, head, members, _ = sections.ROUTES[fn]
    checks = sections.VALUE_CHECKSUMS[fn]
    layout = {parent: (name, checks[parent])}
    layout.update({h: v for h, v in AFTER[fn].items() if h < end})
    if amount:
        layout[head] = amount, checks[head]
    required = {**layout, **{h: (key, checks[h]) for h, key in members.items()}}
    if any(declared.get(h) != slot for h, slot in required.items()):
        return None
    return name, tuple(members.values()), tuple(layout[h] for h in sorted(layout))


class Decoder:
    def __init__(self, build, declared, registry, actors):
        self.version = build.removeprefix(PREFIX)
        self.registry, self.actors = registry, actors
        self.routes = routes(build)
        outer = declared.get(CNC, {})
        self.signatures = {
            (h, end): _signature(fn, declared.get(BASE + ":" + fn, {}), end)
            for h, (fn, crc) in self.routes.items() if outer.get(h) == (fn, crc)
            for end in ((7, 9, 10) if fn == HEAL else (max(AFTER[fn]) + 1,))
        }

    def decode(self, rows):
        if not rows:
            raise WireError("health_empty")
        start, first = rows[0]
        slot = first["handle"]
        group_path = first["group_path"]
        actor, obj = first["actor_net_guid"], first["object_net_guid"]
        placed = bool(actor and actor & 1)
        if group_path != CNC or slot not in self.routes:
            raise WireError("health_scope")
        fn = self.routes[slot][0]
        opened = self.actors.at(actor, first)
        if (not opened or not obj or actor % 2 != obj % 2 or opened["channel_index"] != first["channel_index"]
                or (placed and opened["class_path"] is not None)
                or self.registry.get(obj) != ("DamageHandlerComponent", actor)):
            raise WireError("health_actor")
        actor_class = opened["class_path"]
        end = max(AFTER[fn]) + 1
        if placed:
            if fn != HEAL or self.version not in PLACED_HEALS:
                raise WireError("health_placed_scope")
            end = 7
        elif fn == HEAL and self.version in SHORT_HEALS.get(actor_class, ()):
            if actor_class == PHOENIX and len(rows) == 8:
                end = 9
            if actor_class == GRENADIER and len(rows) == 6:
                end = 7
        signature = self.signatures.get((slot, end))
        if not signature:
            raise WireError("health_declaration")
        name, members, layout = signature
        expected = iter(layout)
        children, out = [], {}
        time_ms, packet_id, channel_index = first["time_ms"], first["packet_id"], first["channel_index"]
        array_prefix = fn + "." + name + "["
        parameter_prefix = fn + "."
        for offset, (i, row) in enumerate(rows):
            if (i != start + offset or row["time_ms"] != time_ms or row["packet_id"] != packet_id
                    or row["channel_index"] != channel_index or row["actor_net_guid"] != actor
                    or row["object_net_guid"] != obj or row["group_path"] != group_path
                    or row["handle"] != slot):
                raise WireError("health_coordinates")
            path = row["field_name"] or ""
            if path.startswith(array_prefix):
                children.append(row)
                continue
            arg = next(expected, None)
            if not arg:
                raise WireError("health_parameter")
            key = arg[0]
            if (path != parameter_prefix + key or row["compatible_checksum"] != arg[1]
                    or (children and key != name)):
                raise WireError("health_parameter")
            if key == name:
                check_column(row, None)
                out[key] = arrays.life(row, fn, sections.ROUTES[fn][3], members, children, member=name)
                children.clear()
            else:
                out[key] = read_value(row, key)
        if children or next(expected, None):
            raise WireError("health_missing")
        result = {"function": fn, "parameters": out}
        if placed:
            result["placed_actor"] = _placed(self.registry, actor, obj, out[name])
        elif fn == HEAL and end < 10:
            _short_heal(self.registry, actor, actor_class, out)
        return result
