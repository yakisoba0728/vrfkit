"""Synthetic blind evidence on two distinct managers of the same target."""
from __future__ import annotations

import json
import struct
from types import SimpleNamespace

from blind_assets import GUIDE
from movement_evidence import Actors
import test_continuous_effects as fx

PLAY, STOP = fx.PLAY, fx.STOP
LOCATION = (.25, -9., 11.5)
REG = fx.REG | {41: (GUIDE.effect[0], 43), 43: (GUIDE.effect[1], None),
                141: (GUIDE.config[0], 143), 143: (GUIDE.config[1], None),
                28: ("BlindManagerComponent", 20), 32: ("EffectManager", 20)}


def roster(build=fx.BUILD, registry=REG):
    return SimpleNamespace(actors=Actors(fx.actors()), declared=fx.declarations(build),
                           registry=registry, build=build)


def entry(build=fx.BUILD, n=9):
    values = dict(EffectID=n, SourceID="0" if build in (fx.FIRST, fx.MIDDLE) else fx.SOURCE,
                  bLocalEffect=False, bTransient=False, BlindId=3, BlindConfig=141,
                  CausingActor=130, InitialDuration=.75, StartNetMovementTime=1.)
    return dict(entry_index=0, first_parent_ordinal=60, time_ms=100, packet_id=11, channel_index=3,
                actor_net_guid=20, object_net_guid=28, invalidated_at=None,
                end=dict(parent_row_ordinal=100, time_ms=850, packet_id=23),
                checkpoint_index=None, values=values)


def command(fn=PLAY, build=fx.BUILD, *, start=None, n=9, code=False, clock=True, controller=True, extra=()):
    stop = fn == STOP
    if start is None:
        start = 80 if stop else 20
    rows = fx.rows(fn, build, code=code, ident=n, tm=850 if stop else 100, packet=22 if stop else 10)
    skip = {"FloatValues", "ObjectValues", "AttachSocket"} - set(extra)
    if not clock:
        skip.update({"StopMovementTime", "StartMovementTime"})
    if not controller:
        skip.add("ClientControllerThatTriggered")
    chosen = []
    for row in rows:
        key = row["field_name"].split(".")[-1]
        if key in skip:
            continue
        raw = row["raw_bits"]
        if key in ("bLocalEffect", "bTransient"):
            row["value_bool"] = False
        elif key in ("StopMovementTime", "StartMovementTime"):
            row["value_f64"] = struct.unpack("<f", raw)[0]
        elif key == "SourceID":
            row["value_str"] = "0" if build in (fx.FIRST, fx.MIDDLE) else fx.SOURCE
        elif key == "VectorValues":
            row["value_str"] = json.dumps([dict(tag=207, value=dict(zip("xyz", LOCATION)))])
        elif key in ("249", "Translation", "Scale3D"):
            row["value_str"] = str(struct.unpack("<ddd", raw))
        elif key == "EffectID":
            row["value_i64"] = n
        elif key in ("AllianceFilter", "StopEffectType"):
            row["value_i64"] = raw[0]
        elif key in ("EffectContainer", "WaitOnReplicationActor", "ClientControllerThatTriggered"):
            row["value_i64"] = raw[0] >> 1
        chosen.append(row)
    return list(enumerate(chosen, start))


def change(rows, key, **edits):
    fx.item([r for _, r in rows], key).update(edits)
    return rows


def at(rows, **changes):
    return [(i, r | changes) for i, r in rows]
