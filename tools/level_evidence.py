"""Independent observations required by selected static actor RPC routes."""
from __future__ import annotations

from collections import defaultdict

import rpc_signatures as sig
from wire_bits import WireError, read_parquet


class LevelEvidence:
    def __init__(self, actors, events):
        self.actors = defaultdict(list)
        self.rounds = defaultdict(list)
        for ordinal, row in enumerate(actors):
            self.actors[row["actor_net_guid"]].append((ordinal, row))
        for ordinal, row in enumerate(events):
            if row["group"] == "roundStarted":
                self.rounds[row["time1"]].append(ordinal)

    @classmethod
    def read(cls, export, registry):
        if not any(name in sig.AUDIO_LEVELS for name, _ in registry.values()):
            return cls((), ())
        actors = read_parquet(export / "actors.parquet",
                              columns=["actor_net_guid", "time_ms", "packet_id", "channel_index", "event"])
        events = read_parquet(export / "events.parquet", columns=["time1", "group"])
        return cls(actors.to_pylist(), events.to_pylist())

    def opening(self, row):
        candidates = self.actors[row["actor_net_guid"]]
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
