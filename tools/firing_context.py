"""Independent inventory, magazine, button and burst histories for firing plays.

Evidence can arrive after the play in the same tick. Keep both sides,
including releases, additional writes and explicit zeros.
"""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from collections import defaultdict
from operator import itemgetter

from reload_evidence import MAG, ORDER, _prior


def _reference(write, expected):
    if write is None:
        return None
    return {"row_ordinal": ORDER(write), "value": write["value"], "agrees": write["value"] == expected}


def _magazine(series, shot, at):
    prior = _prior(series, at)
    later = []
    i = bisect_right(series, shot["last_row_ordinal"], key=ORDER)
    while i < len(series) and series[i]["time_ms"] == shot["time_ms"]:
        if series[i]["packet_id"] >= shot["packet_id"]:
            later.append(series[i])
        i += 1
    after = later[0] if len(later) == 1 and later[0]["value"] is not None else None
    same = bool(prior and after and prior["object_net_guid"] == after["object_net_guid"])
    reported = shot["firing"]["ammo_remaining"]
    return {"previous_row_ordinal": ORDER(prior) if prior else None, "previous": prior["value"] if prior else None,
            "following_row_ordinals": [ORDER(r) for r in later], "following": after["value"] if after else None,
            "decrease": prior["value"] - after["value"] if same else None,
            "reported_agrees": after["value"] == reported if after and reported is not None else None,
            "omitted_then_zero": bool(after and reported is None and after["value"] == 0)}


def equipment(shot, inventory, roster):
    first = shot["first_row_ordinal"]
    firing = shot["firing"]
    pawn, item = firing["character_net_guid"], firing["weapon_net_guid"]
    at = {**shot, "physical_row_ordinal": first}
    body = roster.body(pawn, shot, first)
    player = firing["player_state_net_guid"]
    same_state = inventory.exact.get((item, firing["state_net_guid"], shot["time_ms"]), ())
    return {"body": body, "body_agrees": body["player_state_net_guid"] == player if body else None,
            "owner": _reference(_prior(inventory.owner.get(item, ()), at), pawn),
            "held": _reference(_prior(inventory.held.get(pawn, ()), at), item),
            "state_row_ordinals": [ORDER(series[j]) for series, j in same_state],
            "magazine": _magazine(inventory.resources.get((item, MAG), ()), shot, at)}


class Bursts:
    def __init__(self):
        self.previous = {}

    def observe(self, shot):
        """Compare the transmitted index to the previous shot on this weapon."""
        f = shot["firing"]
        key = f["character_net_guid"], f["weapon_net_guid"], f["player_state_net_guid"]
        previous = self.previous.get(key)
        self.previous[key] = shot
        same = agrees = delta = None
        if previous:
            prior = previous["firing"]
            same = f["state_net_guid"] == prior["state_net_guid"]
            delta = shot["time_ms"] - previous["time_ms"]
            if f["burst_shot_number"] is not None:
                agrees = (same and delta >= 0 and shot["packet_id"] >= previous["packet_id"]
                          and shot["first_row_ordinal"] > previous["last_row_ordinal"]
                          and f["burst_shot_number"] == (prior["burst_shot_number"] or 0) + 1)
        return {"previous_shot_row_ordinal": previous["first_row_ordinal"] if previous else None,
                "same_state": same, "gap_ms": delta, "number_agrees": agrees}


def _edge(record, row, i, roster):
    association = record["association"]
    if association["status"] != "mapped" or row["object_net_guid"] is not None:
        return None
    pawn = association["character_net_guid"]
    state = association["state_net_guid"]
    body = roster.body(pawn, row, i)
    if (not body or body["player_state_net_guid"] != state
            or body["spawned_row_ordinal"] != association["spawn_row_ordinal"]
            or roster.player_id(state, row, i) != record["player_id"]):
        return None
    return body


def _key(row, body, code):
    return (row["actor_net_guid"], row["channel_index"], body["player_state_net_guid"],
            body["character_net_guid"], body["spawned_row_ordinal"], code)


def _summary(edge, play, movement):
    if edge is None:
        return None
    stamp = edge["movement_time_seconds"]
    ticks = 128 * stamp - movement["timestamp"] if movement and stamp >= 0 else None
    return {**edge, "age_ms": play["time_ms"] - edge["time_ms"],
            "before_play": edge["row_ordinal"] < play["first_row_ordinal"],
            "input_minus_previous_ticks": ticks}


class Buttons:
    """Index only input calls independently mapped to the same live body."""

    def __init__(self):
        self.edges, self.at_time = defaultdict(list), defaultdict(list)
        self.rejections = []

    def add(self, record, roster):
        i = (record["data_parameter"] or record["player_parameter"])["physical_row_ordinal"]
        if record["status"] != "decoded":
            self.rejections.append(i)
            return record
        action = record["input"]
        if action["tag"] != 0 or action["code"] not in (0, 1):
            return None
        row = record["identity"]
        body = _edge(record, row, i, roster)
        if body:
            key = _key(row, body, action["code"])
            edge = {"row_ordinal": i, "pressed": action["pressed"], "time_ms": row["time_ms"],
                    "packet_id": row["packet_id"], "movement_time_seconds": action["movement_time_seconds"],
                    "release_batch_index": record.get("release_batch_index")}
            self.edges[key].append(edge)
            self.at_time[key, row["time_ms"]].append(edge)
        return {**record, "body": body}

    def context(self, play, movement, body):
        f, t = play["firing"], play["time_ms"]
        if (not body or body["player_state_net_guid"] != f["player_state_net_guid"]
                or body["character_net_guid"] != f["character_net_guid"]):
            return None
        result = {}
        for code, name in enumerate(("primary", "secondary")):
            key = _key(play, body, code)
            series = self.edges.get(key, ())
            ordinal = play["first_row_ordinal"]
            n = bisect_left(series, ordinal, key=itemgetter("row_ordinal"))
            prior = series[n - 1] if n else None
            if prior and (prior["time_ms"] > t or prior["packet_id"] > play["packet_id"]
                          or bisect_left(self.rejections, ordinal) != bisect_left(self.rejections, prior["row_ordinal"])):
                prior = None
            result[name] = {"previous": _summary(prior, play, movement),
                            "same_tick": [_summary(p, play, movement) for p in self.at_time.get((key, t), ())],
                            "plus_2s_press_row_ordinals": [e["row_ordinal"] for e in self.at_time.get((key, t + 2000), ())
                                                          if e["pressed"]]}
        return result
