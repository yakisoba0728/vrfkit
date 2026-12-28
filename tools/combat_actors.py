"""Earlier, reciprocal body and controller writes for combat observations.

A PlayerState write alone would also credit a drone or camera. Resolve the
combat report's account inside this module. Never export an account, its
raw bytes, or a stable hash of an individual account.
"""
from __future__ import annotations

from bisect import bisect_left
from collections import defaultdict

import check_unique_ids as accounts
from combat_reports import OWNER
from continuous_values import scalar
from effect_links import actor_ref, witness
from hold_interactions import SPAWN, state_value
from inventory_slots import BUILDS, row_reference
from player_identity import PLAYER_STATE_GROUPS
import team_history
import team_state
from wire_bits import WireError, check_typed_column, same_coordinates

SCORES = "/Script/ShooterGame.BasicCombatStatsComponent"
COUNTERS = {"AggregateKills": (2, 1809942570), "AggregateDeaths": (3, 2265733878),
            "AggregateAssists": (4, 4072814933)}
FIELDS = {"PlayerState": (14, 3964024390), "PlayerId": (14, 2396673102),
          "UniqueId": accounts.FIELDS["UniqueId"], **COUNTERS}


def relevant(row):
    group, name = row["group_path"] or "", row["field_name"]
    if name in COUNTERS:
        return group == SCORES
    if name == "PlayerState":
        return group.endswith("_PC_C")
    return ((group in PLAYER_STATE_GROUPS and name in ("Owner", "UniqueId", "PlayerId", SPAWN))
            or (group == OWNER and name == "Owner"))


class Roster:
    def __init__(self, build, declared, registry, actors):
        self.build, self.declared, self.registry, self.actors = build, declared, registry, actors
        self.states = {a for a, record in actors.opens.items() if record["class_path"] in PLAYER_STATE_GROUPS}
        self.history = defaultdict(list)
        self.counters = defaultdict(list)
        self.teams = team_history.History(team_state.Decoder(build, declared, registry, actors))

    def _value(self, row):
        actor, obj = row["actor_net_guid"], row["object_net_guid"]
        group, name = row["group_path"], row["field_name"]
        opening = self.actors.on_channel(row)
        if (self.build not in BUILDS or not opening or actor & 1 or not same_coordinates(row, row)
                or not relevant(row)):
            raise WireError("combat_actor")
        if name == "UniqueId" and row["value_i64"] is not None:
            raise WireError("combat_identity_columns")
        check_typed_column(row, "value_str" if name == "UniqueId" else "value_i64", "combat_columns")
        if name in COUNTERS:
            if (actor not in self.states or not obj or obj & 1
                    or self.registry.get(obj) != ("BasicCombatStatsComponent", actor)):
                raise WireError("combat_component")
        elif opening["class_path"] != group or obj is not None:
            raise WireError("combat_reference")
        if name == SPAWN:
            return state_value(row, self.declared, self.build)
        if name == "Owner":
            return actor_ref(row, self.declared)
        h, crc = FIELDS[name]
        if ((row["handle"], row["compatible_checksum"]) != (h, crc)
                or self.declared.get(group, {}).get(h) != (name, crc)):
            raise WireError("combat_declaration")
        if name == "PlayerState":
            return row_reference(row)
        if name == "UniqueId":
            return accounts.decode_checked(row["raw_bits"], row["bit_count"], row["value_str"])
        return scalar(row, "<i", "value_i64")

    def observe(self, i, row):
        actor, key = row["actor_net_guid"], row["field_name"]
        if row["group_path"] == team_state.TEAM:
            return self.teams.observe(i, row)
        if (key != "UniqueId" and row["group_path"] in PLAYER_STATE_GROUPS
                and row["handle"] == FIELDS["UniqueId"][0]):
            # This slot is still an invalidation of the last account,
            # even if a different name routed it into a reference reader.
            self.history[actor, "UniqueId"].append((i, row["time_ms"], row["packet_id"], None))
            value, status = None, "combat_identity_name"
        else:
            try:
                value, status = self._value(row), "decoded"
            except WireError as error:
                value, status = None, str(error)
        sample = witness(row, i, value)
        sample["status"] = status
        if key in COUNTERS:
            if value is not None:
                self.counters[actor, key, row["time_ms"]].append(sample)
        else:
            # A malformed later reference must not leave a stale link.
            self.history[actor, key].append((i, row["time_ms"], row["packet_id"], value))
        return sample

    def scores(self, actor, key, time_ms):
        return self.counters.get((actor, key, time_ms), [])

    def _prior(self, actor, key, row, i, target=None):
        seq = self.history.get((actor, key))
        if not seq:
            return None, None
        n = bisect_left(seq, (i,))
        if n:
            ordinal, time, packet, value = seq[n - 1]
            if (value is not None and time <= row["time_ms"] and packet <= row["packet_id"]
                    and (target is None or value == target)
                    and self.actors.at(actor, row)):
                return value, ordinal
        return None, None

    def _one(self, key, target, row, i):
        if not target:
            return None, None
        found = None
        for state in self.states:
            value, ordinal = self._prior(state, key, row, i, target)
            if value is None:
                continue
            if found is not None:
                return None, None
            found = (state, ordinal)
        return found if found is not None else (None, None)

    def resolve(self, subject, row, i):
        state, prior = self._one("UniqueId", subject, row, i)
        if state is not None:
            return {"player_state_net_guid": state, "identity_row_ordinal": prior}
        return None

    def body(self, pawn, row, i):
        state, prior = self._prior(pawn, "PlayerState", row, i)
        player, spawn = self._one(SPAWN, pawn, row, i)
        if state and state == player:
            return {"character_net_guid": pawn, "player_state_net_guid": state,
                    "player_state_row_ordinal": prior, "spawned_row_ordinal": spawn}
        return None

    def current_body(self, state, row, i):
        """Require earlier reciprocal player and pawn references for this state."""
        pawn, _ = self._prior(state, SPAWN, row, i)
        body = self.body(pawn, row, i) if pawn else None
        return body if body and body["player_state_net_guid"] == state else None

    def pawn_state(self, pawn, hit):
        """An instigator can have a PlayerState without being its current body."""
        state, ordinal = self._prior(pawn, "PlayerState", hit, hit["first_row_ordinal"])
        if state in self.states and self.actors.at(state, hit):
            return state, ordinal
        return None, None

    def reporter(self, actor, row, i):
        controller, owner = self._prior(actor, "Owner", row, i)
        state, prior = self._one("Owner", controller, row, i)
        if state is not None:
            return {"controller_net_guid": controller, "player_state_net_guid": state,
                    "owner_row_ordinal": owner, "player_owner_row_ordinal": prior}
        return None

    def player_id(self, state, row, i):
        return self._prior(state, "PlayerId", row, i)[0]
