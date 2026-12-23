"""Cross-check component and controller commands against initial effect state.

Compare observations after indexing every main-stream start. Checkpoints
never create a start. Preserve repeated stops and later updates as evidence
without inferring when an effect actually ceased to apply.
"""
from __future__ import annotations

from collections import defaultdict

import continuous_effects as effects
from effect_snapshots import ROOT
from effect_updates import RECORD, UPDATE
import location_effects as location

FLAGS = ("source_id", "local", "transient")
OWNER = ("target_net_guid", "manager_net_guid", "target_open_ordinal")
CONTAINER = ("container_net_guid", "container_path", "container_package")
START = (effects.PLAY, effects.CLIENT, location.PLAY)
STOP = (effects.STOP, location.STOP)
MATCHES = ("same_manager", "replay_controller", "location_update", "controller_id", "snapshot", "sparse_snapshot")


def _entry(rows, event, function):
    ordinal, first = rows[0]
    info = {"function": function, "first_row_ordinal": ordinal, "last_row_ordinal": rows[-1][0],
            "time_ms": first["time_ms"], "packet_id": first["packet_id"],
            "checkpoint_index": first.get("checkpoint_index"),
            "effect_id": event["effect_id"], **{key: event[key] for key in FLAGS}}
    if function in location.ROUTES:
        info.update(target_net_guid=first["actor_net_guid"], manager_net_guid=first["object_net_guid"],
                    target_open_ordinal=event["controller_open_ordinal"])
    else:
        info.update({key: event[key] for key in OWNER + ("target_class",)})
    if function in START or function == ROOT:
        info.update({key: event[key] for key in CONTAINER})
    if function == effects.PLAY:
        info["context_net_guid"] = event.get("context_net_guid")
    if function == ROOT:
        info.update(array_index=event["index"], parent_row_ordinal=event["parent_row_ordinal"],
                    first_row_ordinal=event["first_row_ordinal"], last_row_ordinal=event["last_row_ordinal"],
                    start_time_stamp=event["start_time_stamp"])
    elif function != UPDATE:
        info["movement_time"] = event["movement_time"]
        if function == effects.STOP:
            info["stop_effect_type"] = event["stop_effect_type"]
    return info


def _basis(start, observed):
    checkpoint = observed["checkpoint_index"] is not None
    if start["time_ms"] > observed["time_ms"]:
        return "unordered"
    if not checkpoint and (start["last_row_ordinal"] >= observed["first_row_ordinal"]
                           or start["packet_id"] > observed["packet_id"]):
        return "unordered"
    if any(observed[k] != start[k] and not (checkpoint and observed[k] is None) for k in FLAGS):
        return "different_identity"
    if checkpoint:
        # Numeric class references and open ordinals belong to separate registries.
        if (start["function"] == location.PLAY
                or any(start[k] != observed[k] for k in ("target_net_guid", "manager_net_guid", "target_class"))):
            return "different_manager"
        if any(start[k] != observed[k] for k in ("container_path", "container_package")):
            return "different_type"
        if start["function"] == ROOT and start["start_time_stamp"] != observed["start_time_stamp"]:
            return "different_time_stamp"
        return "sparse_snapshot" if any(observed[k] is None for k in FLAGS) else "snapshot"

    if start["function"] == location.PLAY:
        # ReplayEffect and LocationalEffectManager are siblings on one controller.
        if (start["target_net_guid"] == observed["target_net_guid"]
                and start["target_open_ordinal"] == observed["target_open_ordinal"]):
            same = start["manager_net_guid"] == observed["manager_net_guid"]
            if same and observed["function"] == location.STOP:
                return "replay_controller"
            if not same and observed["function"] == UPDATE:
                return "location_update"
        return "different_manager"
    if observed["function"] == location.STOP:
        # The controller stop has no reference to the source manager.
        return "controller_id"
    return "same_manager" if all(start[k] == observed[k] for k in OWNER) else "different_manager"


class Timeline:
    def __init__(self):
        self.starts = defaultdict(list)
        self.pending = []

    def command(self, rows, event):
        fn = event["function"]
        if fn == RECORD:
            return
        entry = _entry(rows, event, fn)
        if fn in START:
            self.starts[entry["effect_id"]].append(entry)
        else:
            self.pending.append(entry)

    def snapshot(self, rows, state):
        for item in state["items"]:
            entry = _entry(rows, {**state, **item}, ROOT)
            if entry["checkpoint_index"] is None:
                self.starts[entry["effect_id"]].append(entry)
            else:
                self.pending.append(entry)

    def links(self):
        prior = {}
        for observed in self.pending:
            key = observed["effect_id"]
            choices = self.starts.get(key, ())
            if len(choices) == 1:
                basis = _basis(choices[0], observed)
            else:
                basis = "ambiguous" if choices else "unmatched"
            anchor = choices[0] if basis in MATCHES else None
            linked = anchor is not None and observed["checkpoint_index"] is None
            yield {"basis": basis, "candidate_count": len(choices), "anchor": anchor, "observation": observed,
                   "prior_stop_row_ordinal": prior.get(key) if linked else None}
            if linked and observed["function"] in STOP:
                prior[key] = observed["first_row_ordinal"]
