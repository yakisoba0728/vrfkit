"""Independent actor and state observations for empty ClassNetCache calls.

A command and a replicated state write can be in different packets,
or name different objects. Keep them separate. See RECOVERED_RPCS.md.
"""
from __future__ import annotations

from bisect import bisect_left
from collections import defaultdict

import pyarrow as pa
import pyarrow.compute as pc

import rpc_signatures as sig
import state_rpc_signatures as routes
from wire_bits import ExactBits, WireError, iter_selected, read_parquet, rows_at, text_mask

MACHINES = {
    "Slide_State_Sliding": "Slide_StateMachine",
    "RewindMachine_ApplyForceModuleState": "RewindStateMachine",
    "RewindMachine_FindTeleportLocationState": "RewindStateMachine",
    "SelfResFindTeleportLocationState": "SelfResStateMachine",
    "PreventDeathState": "SelfResStateMachine",
    "WaitForReactivateState": "ProjectileStateMachine",
}
FOLLOWING = {
    "SelfResFindTeleportLocationState", "StartTeleportAndCheckDestination_TeleportStart",
    "RewindMachine_FindTeleportLocationState", "AirBendingState", "WaitForPossessedDeath",
    "Reclaim_WaitForReclaimStartState",
}
# Some response messages have no matching target write. These pairs name
# only the surrounding machine states. Neither is a command parameter.
NEIGHBORS = {
    ("AirBendingState", 1): {("CommitTime", "ReequipTime")},
    ("WaitForReactivate", 0): {
        ("UnequipState", "InactiveState"), ("UnequipState", None),
        ("UnequipDelayState_PostTeleport", "InactiveState"),
    },
    ("WaitForReactivateState", 0): {("ProjectileReactivationThrottleState", "SyncForFinishProjectileState")},
    ("Reclaim_WaitForReclaimStartState", 0): {
        ("SyncState_FinishUnequip", "InactiveState"), ("SyncState_FinishUnequip", None),
        ("UnequipDelayState", "UnequipState"), ("UnequipDelayState", "SyncState_FinishUnequip"),
    },
}
INITIALIZE = "MulticastInitialize.Num Chunks"
REDIRECT = "MulticastStartPostRedirectCosmeticTrail"


def _relation(row, command, before, after):
    leaf, target = row["group_path"], row["object_net_guid"]
    previous = before["state_path"]
    following = after and after["state_path"]
    if command == routes.RESET:
        # These three secondary machines have no CurrentState of their own.
        if after and after["offset_ms"] == 0:
            if not before["state_net_guid"] and following == "InactiveState":
                return "sibling_write"
        elif previous == "InactiveState":
            return "sibling_prior"
        raise WireError("sibling_reset")
    if before["state_net_guid"] == target:
        return "prior_target"
    if (leaf in FOLLOWING and after and after["offset_ms"] <= 16
            and after["state_net_guid"] == target):
        return "following_target"
    if (previous, following) in NEIGHBORS.get((leaf, command.handle), ()):
        if leaf == "Reclaim_WaitForReclaimStartState" or (after and after["offset_ms"] == 0):
            return "neighboring_states"
    raise WireError("state_target")


class StateEvidence:
    def __init__(self, registry, actors):
        self.registry, self.actors = registry, actors
        self.lifetimes = defaultdict(list)
        self.histories = defaultdict(list)
        self.chunks = defaultdict(list)
        self.peers = {}

    @classmethod
    def read(cls, export, registry, actors, columns):
        result = cls(registry, actors)
        ids = {owner for name, owner in registry.values() if name in routes.PROFILES and owner}
        ids.update(a for a, path in actors.items() if path in routes.COVERS)
        if not ids:
            return result
        selected = pa.array(sorted(ids), pa.uint32())
        openings = read_parquet(export / "actors.parquet",
                                columns=["actor_net_guid", "time_ms", "packet_id", "channel_index", "event"])
        positions = pc.indices_nonzero(pc.is_in(openings.column("actor_net_guid"), selected))
        for i, row in rows_at(openings, positions, 0):
            result.lifetimes[row["actor_net_guid"]].append((i, row))
        names = pa.array(["CurrentState", sig.UNRESOLVED, routes.TRIGGER.name, INITIALIZE, REDIRECT])

        def mask(batch):
            return pc.and_(pc.is_in(batch.column("actor_net_guid"), selected),
                           text_mask(batch, "field_name", pc.is_in, names))

        for i, row in iter_selected(export / "fields.parquet", [*columns, "value_i64"], mask,
                                    probe_columns=["actor_net_guid", "field_name"]):
            actor = row["actor_net_guid"]
            if row["field_name"] == "CurrentState":
                machine = registry.get(row["object_net_guid"], (None, None))[0]
                result.histories[actor, machine].append((i, row))
            elif row["field_name"] == INITIALIZE:
                result.chunks[actor].append((i, row))
            else:
                result.peers[i] = row
        return result

    def _open(self, row, *, allow_open_packet=False):
        actor = row["actor_net_guid"]
        entries = self.lifetimes.get(actor, ())
        if not actor or actor & 1 or len(entries) not in (1, 2):
            raise WireError("state_lifetime")
        i, start = entries[0]
        if (start["event"] != "open" or start["channel_index"] != row["channel_index"]
                or start["packet_id"] > row["packet_id"] or start["time_ms"] > row["time_ms"]
                or (not allow_open_packet and start["packet_id"] == row["packet_id"])):
            raise WireError("state_lifetime")
        if len(entries) == 2:
            end = entries[-1][1]
            if (end["event"] != "close" or end["channel_index"] != row["channel_index"]
                    or end["packet_id"] < row["packet_id"] or end["time_ms"] < row["time_ms"]):
                raise WireError("state_lifetime")
        return {"physical_row_ordinal": i, "time_ms": start["time_ms"], "packet_id": start["packet_id"]}

    def _state(self, row, event, path, direction):
        i, field = event
        # Initial RepLayout writes can share the actor's opening packet.
        self._open(field, allow_open_packet=True)
        actor = row["actor_net_guid"]
        machine = field["object_net_guid"]
        delay = field["time_ms"] - row["time_ms"]
        if (not machine or machine & 1 or self.registry.get(machine) != (path, actor)
                or field["group_path"] != sig.STATE or field["handle"] != 2
                or (field["field_name"], field["compatible_checksum"]) != sig.CURRENT
                or field["channel_index"] != row["channel_index"] or delay * direction < 0
                or (field["packet_id"] - row["packet_id"]) * direction < 0):
            raise WireError("machine_identity")
        bits = ExactBits(field["raw_bits"], field["bit_count"])
        target = bits.packed()
        bits.finish()
        name, outer = self.registry.get(target, (None, None))
        if (field["value_i64"] not in (None, target) or target & 1
                or (target and (not name or outer != actor))):
            raise WireError("machine_target")
        return {"physical_row_ordinal": i, "time_ms": field["time_ms"], "packet_id": field["packet_id"],
                "offset_ms": delay, "object_net_guid": machine, "state_net_guid": target,
                "state_path": name if target else None, "raw_bits_hex": field["raw_bits"].hex()}

    def _machine(self, row, ordinal, command, schema):
        schema.require(sig.STATE, 2, *sig.CURRENT)
        path = MACHINES.get(row["group_path"], "EquippableStateMachine")
        history = self.histories.get((row["actor_net_guid"], path), ())
        index = bisect_left(history, (ordinal,))
        if not index:
            raise WireError("missing_prior_state")
        before = self._state(row, history[index - 1], path, -1)
        after = self._state(row, history[index], path, 1) if index < len(history) else None
        machine = before["object_net_guid"]
        if machine == row["object_net_guid"] or (after and machine != after["object_net_guid"]):
            raise WireError("machine_identity")
        return {"path": path, "object_net_guid": machine, "before": before, "after": after,
                "relation": _relation(row, command, before, after)}

    @staticmethod
    def _empty(peer, leaf, time):
        if (not peer or peer["time_ms"] != time or peer["group_path"] != leaf
                or peer["field_name"] != sig.UNRESOLVED or peer["handle"] != 0xffffffff
                or peer["compatible_checksum"] is not None or peer["bit_count"] != 9
                or peer["raw_bits"] != bytes(2)):
            raise WireError("empty_command_peer")

    def _covers(self, row, ordinal):
        start = ordinal - 2 * routes.COVERS.index(row["group_path"])
        indices = [start, start + 2, start + 4]
        previous = -1
        for i, leaf in zip(indices, routes.COVERS):
            peer = self.peers.get(i)
            self._empty(peer, leaf, row["time_ms"])
            if (peer["object_net_guid"] is not None or self.actors.get(peer["actor_net_guid"]) != leaf
                    or peer["packet_id"] <= previous):
                raise WireError("cover_group")
            self._open(peer)
            previous = peer["packet_id"]
        return indices

    def _chunk(self, row, ordinal, schema, start):
        entries = self.chunks.get(row["actor_net_guid"], ())
        if len(entries) != 1:
            raise WireError("chunk_initialization")
        i, init = entries[0]
        path = routes.WAVE
        old = schema.build == sig.PREFIX + "12.00"
        h = 1 if old else 0
        schema.require(path + sig.CNC, h, "MulticastInitialize", 3928731764)
        schema.require(path + ":MulticastInitialize", 2, "Num Chunks", 3080839618)
        if (schema.checkpoint_slots.get(path + sig.CNC) != {2 if old else 3}
                or schema.checkpoint_slots.get(path + ":MulticastInitialize") != {9}):
            raise WireError("slot_count_conflict")
        if (i >= ordinal or not start["packet_id"] < init["packet_id"] < row["packet_id"]
                or init["time_ms"] != start["time_ms"] or init["channel_index"] != row["channel_index"]
                or init["object_net_guid"] is not None or init["group_path"] != path + sig.CNC
                or init["handle"] != h or init["compatible_checksum"] != 3080839618
                or init["bit_count"] != 32):
            raise WireError("chunk_initialization")
        bits = ExactBits(init["raw_bits"], 32)
        count = bits.i32()
        if count <= 0 or init["value_i64"] not in (None, count):
            raise WireError("chunk_count")
        return {"physical_row_ordinal": i, "packet_id": init["packet_id"],
                "time_ms": init["time_ms"], "count": count}

    def _projectile(self, row, ordinal, schema, actor_class):
        leaf = row["group_path"]
        if leaf == routes.MARKER:
            offset, distance = -1, -1
        elif leaf == routes.LOOP:
            offset, distance = 6, 2
        elif leaf == routes.PRE and self.peers.get(ordinal - 1, {}).get("group_path") == routes.POST:
            offset, distance = -1, -1
        else:
            offset, distance = 1, 1
        i = ordinal + offset
        peer = self.peers.get(i)
        if (not peer or peer["actor_net_guid"] != row["actor_net_guid"]
                or peer["channel_index"] != row["channel_index"] or peer["time_ms"] != row["time_ms"]
                or peer["packet_id"] != row["packet_id"] + distance):
            raise WireError("projectile_peer")
        self._open(peer, allow_open_packet=True)
        actor, obj = row["actor_net_guid"], peer["object_net_guid"]
        name, owner = self.registry.get(obj, (None, None))
        if leaf == routes.POST or (leaf == routes.PRE and offset == -1):
            other = routes.PRE if leaf == routes.POST else routes.POST
            self._empty(peer, other, row["time_ms"])
            if not obj or obj & 1 or name != other or owner != actor:
                raise WireError("projectile_peer")
            return {"redirect_row": i}
        if (peer["bit_count"] != 0 or peer["raw_bits"] is not None
                or peer["compatible_checksum"] is not None):
            raise WireError("projectile_peer")
        if leaf == routes.PRE:
            h = 3 if actor_class.endswith("_Underhand_C") else 2
            schema.require(actor_class + sig.CNC, h, REDIRECT, 31225981)
            if (obj is not None or peer["group_path"] != actor_class + sig.CNC
                    or peer["field_name"] != REDIRECT or peer["handle"] != h):
                raise WireError("redirect_start")
            return {"redirect_row": i}
        if (not obj or obj & 1 or name not in (routes.COSMETIC, routes.COSMETIC + "1") or owner != actor
                or peer["field_name"] != routes.TRIGGER.name or peer["handle"] != 0
                or peer["group_path"] != routes.TRIGGER.path + sig.CNC):
            raise WireError("projectile_trigger")
        return {"trigger_row": i}

    def check(self, row, ordinal, call, schema):
        actor_class = self.actors.get(row["actor_net_guid"])
        command = routes.require_actor(row["group_path"], schema.build.removeprefix(sig.PREFIX),
                                       actor_class, call["function_handle"])
        start = self._open(row)
        result = {"open": start}
        if command == routes.COVER:
            result["cover_rows"] = self._covers(row, ordinal)
        elif command == routes.COUNTDOWN:
            result["initialization"] = self._chunk(row, ordinal, schema, start)
        elif command == routes.TRIGGER:
            result.update(self._projectile(row, ordinal, schema, actor_class))
        else:
            result["machine"] = self._machine(row, ordinal, command, schema)
        return result
