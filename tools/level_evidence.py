"""Independent observations required by selected static actor RPC routes."""
from __future__ import annotations

from collections import defaultdict

import rpc_signatures as sig
from wire_bits import WireError, column_records, read_parquet


def level_identity(key, actor, obj, leaf, registry, actors):
    if obj is not None or not actor or not actor & 1 or actor not in actors or actors[actor] is not None:
        raise WireError("level_actor")
    name, level = registry.get(actor, (None, None))
    outer, world = registry.get(level, (None, None))
    path = registry.get(world, (None, None))[0]
    if (name != leaf or outer != "PersistentLevel" or path != sig.LEVELS[key][0]
            or not level or not world or len({actor, level, world}) != 3):
        raise WireError("level_path")
    return {"persistent_level_net_guid": level, "world_net_guid": world, "path": path}


class LevelEvidence:
    def __init__(self, actors, events):
        self.actors = defaultdict(list)
        self.rounds = defaultdict(list)
        self.panels = None
        self.objects = None
        for ordinal, row in enumerate(actors):
            self.actors[row["actor_net_guid"]].append((ordinal, row))
        for ordinal, row in enumerate(events):
            if row["group"] == "roundStarted":
                self.rounds[row["time1"]].append(ordinal)

    @classmethod
    def read(cls, export, registry):
        if not any(name in sig.AUDIO_LEVELS or name in sig.OBJECT_LEVELS or (name or "").startswith(sig.PANEL_PREFIX)
                   for name, _ in registry.values()):
            return cls((), ())
        actors = read_parquet(export / "actors.parquet",
                              columns=["actor_net_guid", "time_ms", "packet_id", "channel_index", "event"])
        events = read_parquet(export / "events.parquet", columns=["time1", "group"])
        return cls(column_records(actors), column_records(events))

    def opening(self, row):
        candidates = self.actors.get(row["actor_net_guid"], ())
        if len(candidates) != 1:
            raise WireError("level_open")
        ordinal, actor = candidates[0]
        if (actor["event"] != "open" or actor["channel_index"] != row["channel_index"]
                or actor["time_ms"] > row["time_ms"] or actor["packet_id"] >= row["packet_id"]):
            raise WireError("level_open")
        return {"physical_row_ordinal": ordinal, "time_ms": actor["time_ms"], "packet_id": actor["packet_id"],
                "channel_index": actor["channel_index"]}

    def round_start(self, row):
        # Event chunk times agree with the field or precede it by 1 ms.
        time = row["time_ms"]
        matches = [(ordinal, t) for t in (time, time - 1) for ordinal in self.rounds.get(t, ())]
        if len(matches) != 1:
            raise WireError("round_start")
        ordinal, tick = matches[0]
        return {"physical_row_ordinal": ordinal, "time1": tick}
