"""Read Guide's hit / non-hit cue and the decoy explosion orientation.

The former is addressed to a replay controller and carries a tagged source
actor. The latter is addressed to a component of the source actor itself.
Neither is a per-target receipt.
"""
from __future__ import annotations

from collections import defaultdict
from contextlib import closing
import math

from blind_assets import DECOY, GUIDE
from blind_effects import MARKER_COLUMNS, TYPES, _packets, _selector, marked_groups, packet_mask
from blind_populations import COLUMNS as FIELD_COLUMNS, _window
from combat_reports import _typed
import continuous_effects as fx
import continuous_values as payload
from location_effects import rotation
import movement_effects
import phase_clocks
from wire_bits import PendingTuples, WireError, packed_guid

REPLAY = "/Script/ShooterGame.ReplayEffectComponent"
AT = "ReplayPlayOneShotEffectAtLocation"
PLAY = "MulticastPlayOneShotEffect"
ARGS = {i: fx.BEFORE[i] for i in (0, 1, 10)} | {
    22: movement_effects.MEMBERS[22], 23: movement_effects.MEMBERS[23], 24: fx.AFTER[32], 25: fx.AFTER[31]}
SELF = {i: fx.BEFORE[i] for i in (0, 1, 22, 23, 24)} | {27: fx.AFTER[31], 28: fx.AFTER[32]}
ROUTES = {AT: (REPLAY, "ReplayEffect", 4190414042, ARGS), PLAY: (fx.BASE, "EffectManager", 1392462116, SELF)}
HEADS = {fn + ".EffectContainer" for fn in ROUTES}
COLUMNS = TYPES | {"248": "value_str", "ObjectValues": "value_str"}
HIT = "FXC_Guide_E_HawkFlash_FlashHitConfirm_C"
MISS = "FXC_Guide_E_HawkFlash_FlashNonHit_C"
BURST = "FXC_Stealth_4_FlashExplosion_C"
HAWK_BUILDS = {fx.PREFIX + v for v in (
    "11.06", "11.07", "11.08", "11.09", "11.11", "12.01", "12.02", "12.05", "12.06", "12.08",
    "13.01", "13.02", "13.04", "13.05", "13.06", "13.10", "13.11")}
BURST_BUILDS = {fx.PREFIX + v for v in (
    "11.06", "11.07", "12.00", "12.02", "12.03", "12.04", "12.09", "13.01", "13.02", "13.04",
    "13.05", "13.06", "13.10", "13.11", "china-13.11")}
BUILDS = {HIT: HAWK_BUILDS, MISS: HAWK_BUILDS | {fx.PREFIX + "13.09"}, BURST: BURST_BUILDS}


def _marker_mask(roster):
    assets = {n for n, (name, _) in roster.registry.items() if name in BUILDS}
    if assets:
        return _selector(list(HEADS), fx.BEFORE[0][1], assets, packed_guid)
    return None


def pending_markers(roster, limit_bytes):
    return PendingTuples(_marker_mask(roster), MARKER_COLUMNS, limit_bytes=limit_bytes)


def _split(rows):
    return fx.split_calls(rows, HEADS)


class PendingCues(PendingTuples):
    """Cue markers from the context pass, packet rows from the effect pass."""

    def __init__(self, export, pending, limit_bytes):
        with closing(pending.dict_rows(export / "fields.parquet")) as hits:
            self.markers = {i: row["packet_id"] for i, row in hits}
        mask = packet_mask(self.markers) if self.markers else None
        super().__init__(mask, FIELD_COLUMNS, limit_bytes=limit_bytes)


def selected(export, roster):
    if mask := _marker_mask(roster):
        yield from _packets(export, mask, _split)


def _members(roster, rows, fn):
    if fn not in ROUTES:
        raise WireError("cue_route")
    first = rows[0][1]
    base, component, crc, slots = ROUTES[fn]
    group = base + fx.SUFFIX
    if (first["group_path"] != group or first["handle"] != 1
            or roster.declared.get(group, {}).get(1) != (fn, crc)):
        raise WireError("cue_function")
    obj, actor = first["object_net_guid"], first["actor_net_guid"]
    opened = roster.actors.at(actor, first)
    if (not obj or obj & 1 or not actor or actor & 1 or roster.registry.get(obj) != (component, actor)
            or not opened or opened["channel_index"] != first["channel_index"]):
        raise WireError("cue_component")
    ctrl = phase_clocks.JANUS if roster.build in movement_effects.JANUS else phase_clocks.REPLAY
    if fn == AT and opened["class_path"] != ctrl:
        raise WireError("cue_controller")
    sig = fx.signature(fn, slots, roster.declared.get(base + ":" + fn, {}))
    members = fx.parameters(rows, sig, {key for key, _ in slots.values()})
    for key, row in members.items():
        _typed(row, COLUMNS[key])
    return members


def _source(roster, row):
    if row["bit_count"] not in (96, 104):
        raise WireError("cue_context_width")
    (tag, source), = payload.pairs("ObjectValues", row["raw_bits"], row["bit_count"], row["value_str"],
                                  head=11, limit=1)
    if roster.declared.get(fx.TAGS, {}).get(tag) != ("FXC.EffectContext", 0):
        raise WireError("cue_context_tag")
    return tag, source


def _decoy(members):
    xyz = payload.transform(members["249"])
    x, y, z = xyz
    # Some nominally upright rotations have tiny, nonzero X and Y.
    if (abs(x) >= 1e-30 or abs(y) >= 1e-30 or abs(z) > 1.
            or payload.transform(members["Translation"]) != (0., 0., 0.)
            or payload.transform(members["Scale3D"]) != (1., 1., 1.)):
        raise WireError("cue_decoy_transform")
    return xyz, math.degrees(2 * math.asin(z)) % 360


def decode(roster, rows):
    if not rows:
        raise WireError("cue_empty")
    first = rows[0][1]
    fn = (first["field_name"] or "").partition(".")[0]
    members = _members(roster, rows, fn)
    asset = fx.container(roster.registry, members["EffectContainer"])
    name = asset["container_path"]
    rule = GUIDE if fn == AT else DECOY
    folder = rule.effect[1].rsplit("/", 1)[0]
    if (roster.build not in BUILDS.get(name, ()) or (name == BURST) != (rule == DECOY)
            or asset["container_package"] != folder + "/" + name[:-2]):
        raise WireError("cue_asset")
    start = payload.scalar(members["StartMovementTime"], "<f", "value_f64")
    if (not 0 < start * 128 <= 0xFFFFFFFF or fn == PLAY and start * 128 % 1
            or fx._ref(members["WaitOnReplicationActor"]) != 0
            or payload.small(members["AllianceFilter"], 3, "value_i64") != 3):
        raise WireError("cue_values")
    tag = location = xyz = yaw = confirmed = None
    if fn == AT:
        tag, source = _source(roster, members["ObjectValues"])
        location = payload.transform(members["248"])
        if rotation(members["249"]) != (0., 0., 0.):
            raise WireError("cue_rotation")
        confirmed = name == HIT
    else:
        source = first["actor_net_guid"]
        xyz, yaw = _decoy(members)
    opened = roster.actors.at(source, first)
    if (not source or source & 1 or not opened or opened["class_path"] not in rule.causers
            or opened["packet_id"] >= first["packet_id"] or opened["time_ms"] >= first["time_ms"]):
        raise WireError("cue_source")
    return dict(asset, function=fn, hit_confirm=confirmed, context_tag=tag, source_net_guid=source,
                source_open_ordinal=opened["physical_row_ordinal"], age_ms=first["time_ms"] - opened["time_ms"],
                location=location, rotation_xyz=xyz, yaw_degrees=yaw, movement_time=start)


class Cues:
    def __init__(self, roster, groups):
        self.calls = []
        self.by_source = defaultdict(list)
        self.invalid = set()
        for rows in groups:
            first = rows[0][1]
            record = dict(first_row_ordinal=rows[0][0], last_row_ordinal=rows[-1][0],
                          windows=[_window(*pair) for pair in rows], event=None,
                          **{k: first[k] for k in fx.COORDINATES})
            try:
                event = decode(roster, rows)
                record.update(event=event, status="decoded")
                for window, (_, r) in zip(record["windows"], rows, strict=True):
                    window["raw_bits_hex"] = r["raw_bits"].hex()
                self.by_source[event["source_net_guid"]].append(record)
            except WireError as exc:
                record["status"] = str(exc)
                # No safe source key for a damaged context. Withhold links
                # on the affected route even for otherwise unique commands.
                group = first["group_path"]
                if group != fx.CNC:
                    self.invalid.add(AT)
                if group != REPLAY + fx.SUFFIX:
                    self.invalid.add(PLAY)
            self.calls.append(record)

    @classmethod
    def read(cls, export, roster, *, pending=None):
        if pending is None:
            with closing(selected(export, roster)) as groups:
                return cls(roster, groups)
        with closing(pending.dict_rows(export / "fields.parquet")) as rows:
            return cls(roster, marked_groups(rows, pending.markers, _split))

    def one(self, source):
        found = self.by_source.get(source, ())
        if len(found) == 1 and found[0]["event"]["function"] not in self.invalid:
            return found[0]
        return None
