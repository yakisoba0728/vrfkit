"""Guide cue and decoy orientation evidence, kept independent of recipients."""
from __future__ import annotations

import math
from collections import defaultdict

from ..wire import WireError, check_typed_column, packed_guid
from . import continuous_effects as fx
from .blind_assets import CAUSERS, DECOY, GUIDE
from .blind_effects import COLUMNS, command
from .export_scan import RELEASE_PREFIX, character_asset, release_builds
from .parameters import CACHE, TAGS, marked_calls, markers, parameters, ref, rotation, scalar, small, transform, value_probe
from .respawns import typed

AT = "ReplayPlayOneShotEffectAtLocation"
PLAY = "MulticastPlayOneShotEffect"
REPLAY = "/Script/ShooterGame.ReplayEffectComponent"
LOC = {0: fx.ARGS[0], 1: fx.ARGS[1], 10: fx.ARGS[10], 22: ("248", 598402184),
       23: ("249", 2526428638), 24: fx.ARGS[32], 25: fx.ARGS[31]}
SELF = {**{n: fx.ARGS[n] for n in (0, 1, 22, 23, 24)}, 27: fx.ARGS[31], 28: fx.ARGS[32]}
ROUTES = {PLAY: (fx.BASE, "EffectManager", 1392462116, SELF),
          AT: (REPLAY, "ReplayEffect", 4190414042, LOC)}
TYPES = {**COLUMNS, "248": "value_str", "ObjectValues": "value_str"}
HIT = "FXC_Guide_E_HawkFlash_FlashHitConfirm_C"
MISS = "FXC_Guide_E_HawkFlash_FlashNonHit_C"
BURST = "FXC_Stealth_4_FlashExplosion_C"
ACTIVE = release_builds("11.06 11.07 11.08 11.09 11.11 12.01 12.02 12.05 12.06 12.08 "
                        "13.01 13.02 13.04 13.05 13.06 13.10 13.11")
BUILDS = {HIT: ACTIVE, MISS: ACTIVE | release_builds("13.09"),
          BURST: release_builds("11.06 11.07 12.00 12.02 12.03 12.04 12.09 13.01 13.02 13.04 "
                                "13.05 13.06 13.10 13.11 china-13.11")}


def arguments(roster, fn, run, *, allow_raw=False):
    """Check one-shot declarations. Projectile cues can also carry raw-only arguments."""
    if fn not in ROUTES:
        raise WireError("cue_route")
    first = run[0][1]
    base, name, crc, slots = ROUTES[fn]
    group = base + CACHE
    if (first["group_path"] != group or first["handle"] != 1
            or roster.declared.get(group, {}).get(1) != (fn, crc)):
        raise WireError("cue_function")
    opened = roster.actors.on_channel(first)
    obj, a = first["object_net_guid"], first["actor_net_guid"]
    if not opened or not obj or not a or (obj | a) & 1 or roster.registry.get(obj) != (name, a):
        raise WireError("cue_component")
    controller = "Janus" if roster.build <= RELEASE_PREFIX + "12.06" else "Replay"
    if fn == AT and opened["class_path"] != character_asset(f"_Core/Base{controller}Controller"):
        raise WireError("cue_controller")
    members = roster.declared.get(base + ":" + fn, {})
    permitted = {i: value for i, value in slots.items() if fx._declared(members, i, fx.INNER.get(value[0], ()))}
    result = parameters(run, fn, permitted, members, (k for k, _ in slots.values()))
    for key, row in result.items():
        if allow_raw:
            check_typed_column(row, TYPES[key], "report_columns")
        else:
            typed(row, TYPES[key])
    return result


def _decode(roster, run):
    first = run[0][1]
    fn = (first["field_name"] or "").partition(".")[0]
    args = arguments(roster, fn, run)
    rule = GUIDE if fn == AT else DECOY
    asset = fx.container(roster.registry, args["EffectContainer"])
    name = asset["container_path"]
    package = rule.effect[1].rsplit("/", 1)[0] + "/" + name[:-2]
    if roster.build not in BUILDS.get(name, ()) or (name == BURST) != (rule == DECOY) or asset["container_package"] != package:
        raise WireError("cue_asset")
    time = scalar(args["StartMovementTime"], "f")
    if (not 0 < time * 128 < 2**32 or fn == PLAY and time * 128 % 1
            or ref(args["WaitOnReplicationActor"]) or small(args["AllianceFilter"], 3) != 3):
        raise WireError("cue_values")
    tag = yaw = point = axes = hit = None
    if fn == AT:
        raw = args["ObjectValues"]
        if raw["bit_count"] not in (96, 104):
            raise WireError("cue_context_width")
        links = fx.pairs(raw, "ObjectValues", 11)
        if len(links) != 1:
            raise WireError("effect_values_size")
        tag, source = links[0]
        if roster.declared.get(TAGS, {}).get(tag) != ("FXC.EffectContext", 0):
            raise WireError("cue_context_tag")
        point = transform(args["248"])
        if any(rotation(args["249"])):
            raise WireError("cue_rotation")
        hit = name == HIT
    else:
        source = first["actor_net_guid"]
        axes = transform(args["249"])
        if (max(abs(axes[0]), abs(axes[1])) >= 1e-30 or abs(axes[2]) > 1
                or any(transform(args["Translation"])) or transform(args["Scale3D"]) != (1.,) * 3):
            raise WireError("cue_decoy_transform")
        yaw = math.degrees(2 * math.asin(axes[2])) % 360
    origin = roster.actors.at(source, first)
    if (not source or source & 1 or not origin or origin["class_path"] not in rule.causers
            or origin["packet_id"] >= first["packet_id"] or origin["time_ms"] >= first["time_ms"]):
        raise WireError("cue_source")
    return dict(asset, function=fn, hit_confirm=hit, context_tag=tag, source_net_guid=source,
                source_open_ordinal=origin["physical_row_ordinal"], age_ms=first["time_ms"] - origin["time_ms"],
                location=point, rotation_xyz=axes, yaw_degrees=yaw, movement_time=time)


HEADS = {name + ".EffectContainer" for name in ROUTES}


def select(scan):
    return markers(scan, HEADS, [fx.ARGS[0][1]])


def prepare(source, roster, selected):
    candidates = {guid for guid, (name, _) in roster.registry.items() if name in BUILDS}
    if not candidates:
        return None
    probe = value_probe(HEADS, fx.ARGS[0][1], candidates, packed_guid)
    return marked_calls(source, probe, HEADS, reason="blind_effect_boundary", selected=selected)


class Cues:
    def __init__(self, roster, runs):
        self.calls = []
        self.by_source = defaultdict(list)
        self.invalid = set()
        for run in runs:
            row = command(run, lambda group: _decode(roster, group))
            self.calls.append(row)
            if event := row["event"]:
                self.by_source[event["source_net_guid"]].append(row)
            else:
                # A corrupt context prevents ruling out a rival on its route.
                if row["group_path"] != fx.CNC:
                    self.invalid.add(AT)
                if row["group_path"] != REPLAY + CACHE:
                    self.invalid.add(PLAY)

    def one(self, guid):
        calls = self.by_source.get(guid, ())
        if len(calls) == 1 and calls[0]["event"]["function"] not in self.invalid:
            return calls[0]
        return None


def bursts(tracks, cues, entries, valid):
    by_cause = defaultdict(list)
    for entry in entries:
        if entry["checkpoint_index"] is None:
            by_cause[entry["values"]["CausingActor"]].append(entry)
    for actor, track in tracks.items():
        rule = CAUSERS.get(track["class_path"])
        if rule not in (DECOY, GUIDE):
            continue
        complete = valid and track["status"] == "decoded"
        cue = cues.one(actor) if complete else None
        if cue and cue["event"]["source_open_ordinal"] != track["open_ordinal"]:
            cue = None
        targets, excluded, unknown = [], [], False
        counts = dict.fromkeys(("enemy", "ally", "self", "other"), 0)
        for entry in by_cause[actor]:
            source, people = entry["source"], entry["participants"]
            if (not complete or entry["invalidated_at"] is not None or not source or not people
                    or source["causer_net_guid"] != actor or entry["config_path"] != rule.config[0]):
                excluded.append(entry["entry_index"])
                continue
            relation = people["relation"]
            counts[relation or "other"] += 1
            if not relation and not (people["target"] or {}).get("controlled_pawn"):
                unknown = True
            row = dict(entry_index=entry["entry_index"], relation=relation, delay_ms=None,
                       movement_tick_difference=None, location_difference_cm=None)
            if cue:
                row["delay_ms"] = entry["time_ms"] - cue["time_ms"]
                if rule == DECOY:
                    diff = entry["values"]["StartNetMovementTime"] - cue["event"]["movement_time"]
                    row["movement_tick_difference"] = int(diff * 128)
                elif entry["effects"]["location"] is not None:
                    row["location_difference_cm"] = math.dist(entry["effects"]["location"], cue["event"]["location"])
            targets.append(row)
        hit = cue and cue["event"]["hit_confirm"]
        agrees = None
        if hit is not None and not excluded and (counts["enemy"] or not unknown):
            agrees = hit == bool(counts["enemy"])
        difference = cue["time_ms"] - 1000 * cue["event"]["movement_time"] if cue and rule == GUIDE else None
        yield dict(actor_net_guid=actor, open_ordinal=track["open_ordinal"], config_path=rule.config[0],
                   cue_candidates=[c["first_row_ordinal"] for c in cues.by_source[actor]], cue_row=cue and cue["first_row_ordinal"],
                   hit_confirm=hit, demo_minus_clock_ms=difference, entries=targets, recipients=counts,
                   excluded_entries=excluded, enemy_agrees=agrees)
