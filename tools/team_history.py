"""Team evidence at a physical field boundary. Keep score writes independent.

A rejected scalar breaks that history. A rejected array could have changed
any member, so invalidate its whole scope until fresh writes replace it.
"""
from __future__ import annotations

from collections import defaultdict

from effect_links import witness
from reload_evidence import ORDER, _prior
import team_state as wire
from wire_bits import WireError

ROLES = {1: "attacker", 2: "defender"}
FACTS = ("InitialRole", "TeamRole", "Wins", "Points", "LoadoutValue", "AverageLoadoutValue")
COST = ("LoadoutValue", "AverageLoadoutValue")


class History:
    def __init__(self, decoder):
        self.decoder = decoder
        self.actors = decoder.actors
        self.games = [a for a, opening in self.actors.opens.items() if opening["class_path"] in wire.GAME]
        self.fields = defaultdict(list)
        self.members = defaultdict(list)

    def _membership(self, actor, entry):
        series = self.members[actor]
        value = entry["value"]
        current = {}
        if value is not None:
            if series and series[-1]["time_ms"] <= entry["time_ms"] and series[-1]["packet_id"] <= entry["packet_id"]:
                current = {i: v for i, v in series[-1]["value"].items() if i < value["length"]}
            for member in value["items"]:
                current[member["index"]] = member["PlayerState"], ORDER(entry)
        series.append({**entry, "value": current, "length": value["length"] if value else None})

    def observe(self, i, row):
        try:
            value, status = self.decoder.decode(row), "decoded"
        except WireError as exc:
            value, status = None, str(exc)
        entry = {**witness(row, i, value), "status": status}
        name, actor = row["field_name"], row["actor_net_guid"]
        if row["group_path"] == wire.TEAM:
            name = "241"
        if name == "TeamPlayerStates":
            self._membership(actor, entry)
        elif name in ("TeamComponents", "TeamEconomy"):
            if value is None:
                for index in (0, 1):
                    for _, _, key in wire.ARRAYS[name]:
                        self.fields[actor, name, index, key].append(entry)
            else:
                for item in value["items"]:
                    for key, v in item.items():
                        if key != "index":
                            self.fields[actor, name, item["index"], key].append({**entry, "value": v})
        else:
            self.fields[actor, name].append(entry)
        return entry

    def _get(self, at, *key):
        entry = _prior(self.fields.get(key, ()), at)
        return (entry["value"], ORDER(entry)) if entry else (None, None)

    def player_code(self, state, hit):
        """A consistent, earlier BombTeam code on a live PlayerState. Zero is a team."""
        entries = self.fields.get((state, "241"), ())
        if not entries or len({r["value"] for r in entries if r["value"] is not None}) != 1:
            return None
        at = {**hit, "physical_row_ordinal": hit["first_row_ordinal"]}
        entry = _prior(entries, at)
        if entry is None or not self.actors.at(state, at):
            return None
        return {"code": entry["value"], "row_ordinal": ORDER(entry)}

    def team(self, code, row, i):
        """Read only previously observed fields. A missing score remains null."""
        at = {**row, "physical_row_ordinal": i}
        live = [g for g in self.games if self.actors.at(g, at)]
        if len(live) != 1:
            return None
        game, = live
        rows = {}
        state = None
        if self.decoder.build in wire.INLINE:
            body = game, "TeamComponents", code
            economy = game, "TeamEconomy", code
            component, rows["TeamComponent"] = self._get(at, *body, "TeamComponent")
            cost_component, rows["EconomyComponent"] = self._get(at, *economy, "TeamComponent")
        else:
            refs, rows["TeamStates"] = self._get(at, game, "TeamStates")
            if refs is None:
                return None
            state = refs["items"][code]["TeamState"]
            opened = self.actors.at(state, at)
            if not opened or opened["class_path"] != wire.BASE:
                return None
            body = economy = (state,)
            component, rows["TeamComponent"] = self._get(at, state, "TeamComponent")
            cost_component = component
        if component is None or self.decoder.registry.get(component) != (wire.NAMES[code], game):
            return None

        values = {}
        for key in FACTS:
            if key in COST:
                pair = self._get(at, *economy, key) if cost_component == component else (None, None)
            else:
                pair = self._get(at, *body, key)
            values[key], rows[key] = pair
        return {"name": wire.NAMES[code].removesuffix("Team"), "role": ROLES.get(values["TeamRole"]),
                "team_component_net_guid": component, "team_state_net_guid": state,
                "game_state_net_guid": game, "rows": rows, **values}

    def _roster(self, state, team, at):
        rows, _ = self._get(at, team["game_state_net_guid"], "TeamStates")
        occurrences = []
        for target in rows["items"]:
            actor = target["TeamState"]
            snapshot = _prior(self.members.get(actor, ()), at)
            if not snapshot or len(snapshot["value"]) != snapshot["length"]:
                return None
            occurrences.extend((actor, i) for who, i in snapshot["value"].values() if who == state)
        if len(occurrences) == 1 and occurrences[0][0] == team["team_state_net_guid"]:
            return occurrences[0][1]
        return None

    def player(self, state, row, i):
        at = {**row, "physical_row_ordinal": i}
        code, marker = self._get(at, state, "241")
        if code is None or not self.actors.at(state, at):
            return None
        team = self.team(code, row, i)
        assigned, assignment = self._get(at, state, "AssignedTeamState")
        member = None
        if team and self.decoder.build not in wire.INLINE:
            member = self._roster(state, team, at)
            if member is None or assigned != team["team_state_net_guid"]:
                team = None
        basis = "unresolved" if team is None else "component" if member is None else "roster"
        return {"basis": basis, "code": code, "code_row_ordinal": marker, "team": team,
                "player_state_net_guid": state, "assignment_row_ordinal": assignment,
                "membership_row_ordinal": member}
