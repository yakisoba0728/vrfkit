"""Independent controls for two static Plummet preround panels.

These zero-bit commands cannot be identified from length or selector alone.
Require the opening writes and a separate game-state phase transition. A
stop needs its partner. A play needs a mapped interaction and user update.
"""
from __future__ import annotations

from collections import Counter, defaultdict
from contextlib import closing

import pyarrow as pa
import pyarrow.compute as pc

import extract_input_actions as actions
from atomic_io import load_manifest
from hold_interactions import CHANGES, USER, user_values
from level_evidence import level_identity
import rpc_signatures as sig
from recovered_rpcs import check_field
from wire_bits import PendingTuples, WireError, iter_selected, text_mask

COLUMNS = [*actions.COLUMNS, "value_f64", "value_bool", "value_str"]
PHASE = "MulticastSetPhase.NewPhase"
CLIENT_PHASE = "ClientGamePhaseBegin.NewPhase"
STATES = {
    "/Game/GameModes/Bomb/BombGameState.BombGameState_C",
    "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/"
    "Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C",
}


def check_phase(record, value, path, schema, reason):
    """One measured game-state phase, shared by the barrier and panel controls."""
    check_field(record, "value_i64", reason, expected=value)
    if (path not in STATES or record["group_path"] != path + sig.CNC or record["handle"] != 25
            or record["object_net_guid"] is not None or record["compatible_checksum"] != sig.PHASE[2]
            or record["bit_count"] != 8 or record["raw_bits"] != bytes([value])):
        raise WireError(reason)
    schema.require(record["group_path"], 25, "MulticastSetPhase", 1520891497)
    schema.require(sig.SHOOTER + "ShooterGameState:MulticastSetPhase", *sig.PHASE)


class PanelEvidence:
    def __init__(self, timeline, schema, registry, actors):
        self.timeline, self.schema = timeline, schema
        self.registry, self.actors = registry, actors
        self.openings = defaultdict(list)
        self.calls = defaultdict(list)
        self.phases = []
        self.client_phases = defaultdict(list)
        self.updates = defaultdict(list)
        self.inputs = defaultdict(list)

    @staticmethod
    def _mask(schema, registry):
        ids = pa.array([i for i, (name, _) in registry.items() if (name or "").startswith(sig.PANEL_PREFIX)],
                       pa.uint32())
        has_play = 0 in schema.declarations.get(sig.GYM + sig.CNC, {})

        phase_fields = pa.array([PHASE, CLIENT_PHASE])

        def mask(batch):
            select = pc.or_kleene(pc.is_in(batch.column("actor_net_guid"), ids),
                                   text_mask(batch, "field_name", pc.is_in, phase_fields))
            if has_play:
                select = pc.or_kleene(select, text_mask(batch, "group_path", pc.equal, USER))
            return select

        return mask, has_play

    @classmethod
    def pending(cls, schema, registry, limit_bytes):
        mask, has_play = cls._mask(schema, registry)
        fields = PendingTuples(mask, COLUMNS, limit_bytes=limit_bytes)
        inputs = actions.pending_rows(limit_bytes=limit_bytes) if has_play else None
        return fields, inputs

    @classmethod
    def read(cls, export, timeline, schema, registry, actors, *, pending=None):
        evidence = cls(timeline, schema, registry, actors)
        path = export / "fields.parquet"
        if pending is None:
            mask, has_play = cls._mask(schema, registry)
            rows, inputs = iter_selected(path, COLUMNS, mask), None
        else:
            fields, inputs = pending
            rows, has_play = fields.dict_rows(path), inputs is not None
        with closing(rows):
            evidence._observe(rows)
        if has_play:
            manifest = load_manifest(export)
            with closing(actions.observations(export, manifest, Counter(), Counter(), collected=inputs)) as records:
                for record in records:
                    data, mapped = record["input"], record["association"]
                    if data and data["tag"] == 10 and mapped["status"] == "mapped":
                        evidence.inputs[mapped["character_net_guid"]].append(record)
        return evidence

    def _observe(self, rows):
        for i, r in rows:
            actor = r["actor_net_guid"]
            if r["field_name"] == PHASE:
                self.phases.append((i, r))
            elif r["field_name"] == CLIENT_PHASE:
                self.client_phases[r["time_ms"]].append((i, r))
            elif r["group_path"] == USER:
                self.updates[r["time_ms"]].append((i, r))
            elif r["field_name"] == sig.UNRESOLVED:
                self.calls[r["time_ms"]].append((i, r))
            else:
                self.openings[actor, r["packet_id"]].append((i, r))

    def _opening(self, row, start):
        actor, packet = row["actor_net_guid"], start["packet_id"]
        fields = self.openings.get((actor, packet), ())
        if len(fields) != 3:
            raise WireError("panel_opening")
        for offset, (i, r) in enumerate(fields):
            if (i != fields[0][0] + offset or r["channel_index"] != row["channel_index"]
                    or r["time_ms"] != start["time_ms"]):
                raise WireError("panel_coordinates")
        for (_, r), h, value in zip(fields[:2], (3, 12), (1, 3)):
            check_field(r, None, "panel_opening")
            if (r["group_path"] != row["group_path"] or r["object_net_guid"] is not None
                    or r["field_name"] is not None or r["compatible_checksum"] is not None
                    or r["handle"] != h or r["bit_count"] != 3 or r["raw_bits"] != bytes([value])):
                raise WireError("panel_opening")
        active = fields[2][1]
        check_field(active, "value_bool", "panel_usable", expected=True)
        usable = active["object_net_guid"]
        if (active["group_path"] != sig.USABLE or active["field_name"] != "bIsActive"
                or active["handle"] != 1 or active["compatible_checksum"] != 2967469237
                or active["bit_count"] != 1 or active["raw_bits"] != bytes([1])
                or self.registry.get(usable) != ("Usable", actor)):
            raise WireError("panel_usable")
        return usable, [i for i, _ in fields]

    def _phase(self, row, ordinal):
        # Check the surrounding game-state writes in physical order.
        before = [(i, r) for i, r in self.phases if i < ordinal]
        after = [(i, r) for i, r in self.phases if i > ordinal]
        if not before or not after:
            raise WireError("panel_phase")
        i, first = before[-1]
        j, next_phase = after[0]
        for record, value in ((first, 3), (next_phase, 4)):
            check_phase(record, value, self.actors.get(record["actor_net_guid"]), self.schema, "panel_phase")
            if sum(r["time_ms"] == record["time_ms"] for _, r in self.phases) != 1:
                raise WireError("panel_phase")
        if (first["actor_net_guid"] != next_phase["actor_net_guid"]
                or first["channel_index"] != next_phase["channel_index"]
                or not first["time_ms"] < row["time_ms"] < next_phase["time_ms"]
                or not first["packet_id"] < row["packet_id"] < next_phase["packet_id"]):
            raise WireError("panel_phase")
        # On all observed 3 -> 4 transitions, the controller repeats the
        # phase in the next packet, with no intervening field window.
        client = self.client_phases.get(next_phase["time_ms"], ())
        if len(client) != 1:
            raise WireError("panel_client_phase")
        k, r = client[0]
        check_field(r, "value_i64", "panel_client_phase", expected=4)
        h = 21 if self.schema.build.endswith("13.11") else 20
        self.schema.require(actions.CONTROLLER, h, "ClientGamePhaseBegin", 2539044092)
        self.schema.require(sig.SHOOTER + "AresPlayerController:ClientGamePhaseBegin", *sig.PHASE)
        if (k != j + 1 or r["packet_id"] != next_phase["packet_id"] + 1
                or r["group_path"] != actions.CONTROLLER or r["handle"] != h
                or self.actors.get(r["actor_net_guid"]) != actions.CONTROLLER.removesuffix(sig.CNC)
                or r["object_net_guid"] is not None or r["compatible_checksum"] != sig.PHASE[2]
                or r["bit_count"] != 8 or r["raw_bits"] != bytes([4])):
            raise WireError("panel_client_phase")
        self.timeline.opening(r)
        return {"physical_row_ordinal": j, "time_ms": next_phase["time_ms"],
                "packet_id": next_phase["packet_id"], "phase_three_row_ordinal": i, "client_row_ordinal": k}

    def _pair(self, row, ordinal, level, usable):
        calls = self.calls.get(row["time_ms"], ())
        if len(calls) != 2:
            raise WireError("panel_pair")
        (i, a), (j, b) = calls
        if (j != i + 1 or b["packet_id"] != a["packet_id"] + 1 or ordinal not in (i, j)
                or a["actor_net_guid"] == b["actor_net_guid"] or a["channel_index"] == b["channel_index"]):
            raise WireError("panel_pair")
        index, other = (j, b) if ordinal == i else (i, a)
        check_field(other, None, "panel_pair")
        name = other["group_path"]
        if (name == row["group_path"] or sig.level_key(name) != sig.PANEL or other["handle"] != 0xffffffff
                or other["compatible_checksum"] is not None or other["bit_count"] != 9
                or other["raw_bits"] != bytes([1, 0])):
            raise WireError("panel_pair")
        sibling = level_identity(sig.PANEL, other["actor_net_guid"], other["object_net_guid"], name,
                                 self.registry, self.actors)
        peer, _ = self._opening(other, self.timeline.opening(other))
        if sibling["persistent_level_net_guid"] != level["persistent_level_net_guid"] or peer == usable:
            raise WireError("panel_pair")
        return index

    def _interaction(self, row, ordinal):
        time = row["time_ms"]
        updates = self.updates.get(time, ())
        if tuple(r["handle"] for _, r in updates) not in CHANGES:
            raise WireError("panel_user")
        values = user_values(updates, self.schema.declarations, self.registry, self.schema.build)
        index, update = updates[0]
        actor = update["actor_net_guid"]
        if (values.get("UseFinishType") not in (None, 1) or index <= ordinal
                or update["packet_id"] <= row["packet_id"] or not (self.actors.get(actor) or "").endswith("_PC_C")):
            raise WireError("panel_user")
        candidates = self.inputs.get(actor, ())
        presses = [j for j, event in enumerate(candidates) if time - 50 <= event["identity"]["time_ms"] <= time]
        if len(presses) != 1 or presses[0] + 1 == len(candidates):
            raise WireError("panel_input")
        press, release = candidates[presses[0]:presses[0] + 2]
        for event, edge in ((press, True), (release, False)):
            identity = event["identity"]
            if (event["input"]["code"] != 254 or event["input"]["pressed"] != edge
                    or event["player_id"] != press["player_id"] or event["association"] != press["association"]
                    or identity["object_net_guid"] is not None
                    or self.actors.get(identity["actor_net_guid"]) != actions.CONTROLLER.removesuffix(sig.CNC)
                    or any(identity[k] != press["identity"][k] for k in ("actor_net_guid", "channel_index"))):
                raise WireError("panel_input")
        delay = press["identity"]["time_ms"] - time
        end = release["identity"]["time_ms"] - time
        source = press["player_parameter"]["physical_row_ordinal"]
        packet = press["identity"]["packet_id"]
        if (not 0 < end <= 500 or release["identity"]["packet_id"] <= update["packet_id"]
                or release["player_parameter"]["physical_row_ordinal"] <= updates[-1][0]
                or press["data_parameter"]["physical_row_ordinal"] >= index or packet >= update["packet_id"]
                or (delay < 0 and (source >= ordinal or packet >= row["packet_id"]))
                or (not delay and (source != ordinal + 1 or packet != row["packet_id"] + 1))):
            raise WireError("panel_input")
        return {"character_net_guid": actor, "user_net_guid": update["object_net_guid"],
                "change_id": values["ChangeId"], "user_row_ordinals": [i for i, _ in updates],
                "press_offset_ms": delay, "release_offset_ms": end, "press": press, "release": release}

    def check(self, row, ordinal, call, level):
        usable, indices = self._opening(row, level["open"])
        phase = self._phase(row, ordinal)
        gap = phase["time_ms"] - row["time_ms"]
        partner, interaction = None, None
        if call["function_handle"] == 1:
            # 2,475 adjacent pairs precede phase four by 2983..2999 ms.
            # One corroborated pair in 13.05 precedes it by 3014 ms.
            if not 2983 <= gap <= 3014:
                raise WireError("panel_stop_time")
            partner = self._pair(row, ordinal, level, usable)
        else:
            if gap <= 3014 or len(self.calls.get(row["time_ms"], ())) != 1:
                raise WireError("panel_play_time")
            interaction = self._interaction(row, ordinal)
        return {"opening_row_ordinals": indices, "usable_net_guid": usable, "phase_four": phase,
                "paired_row_ordinal": partner, "interaction": interaction}
