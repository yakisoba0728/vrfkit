"""Join FullBendPop evidence within a single replay.

An explicit item reference identifies each pickup. A zone surrounding a
pickup in time is only a candidate. Keep the two associations separate.
"""
from __future__ import annotations

from collections import defaultdict
import math

from domain_lifetimes import Dormancy
import levitation as wire
from wire_bits import WireError, finite_measurements


def _single(rows):
    return rows[0] if len(rows) == 1 else None


def _decoded(rows):
    row = _single(rows)
    return row if row and row["status"] == "decoded" else None


def _key(row):
    return row["time_ms"], row["packet_id"]


def _point(opened):
    xyz = opened["position"]
    return xyz if finite_measurements(xyz, size=3) else None


def _reject(row, reason):
    row.update(status=reason, value=None)


class Scene:
    """Index actor events and property observations by snapshot and NetGUID."""

    def __init__(self, events, windows):
        self.opens = defaultdict(list)
        self.closes = defaultdict(list)
        self.rows = defaultdict(list)
        self.proxies = {}
        self.woken = defaultdict(list)  # wake-up opens, which continue the lifetime (domain_lifetimes)
        self._index(events)
        for row in windows:
            key = row["checkpoint_index"], row["actor_net_guid"]
            self.rows[*key, row["field_name"]].append(row)
            if row["status"] != "decoded":
                continue
            opened = _single(self.opens[key])
            if (not opened or self.channel(row["actor_net_guid"], row, key[0]) != row["channel_index"]
                    or opened["class_path"] != row["group_path"].removesuffix("_ClassNetCache")
                    or _key(opened) > _key(row)):
                _reject(row, "actor_open")
            elif any(_key(end) < _key(row) for end in self.closes.get(key, ())):
                _reject(row, "actor_closed")
        for row in windows:
            if row["field_name"] == wire.POOL and row["status"] == "decoded":
                try:
                    self.pool(row)
                except WireError as error:
                    _reject(row, str(error))

    def _index(self, events):
        dormancy = Dormancy()
        for event in events:
            key = event.get("checkpoint_index"), event["actor_net_guid"]
            woke = dormancy.continues(key, event["event"])
            if woke and event["class_path"] == self.opens[key][-1]["class_path"]:
                self.woken[key].append(event)
            elif event["event"] == "open":
                self.opens[key].append(event)
            elif event["event"] == "close":
                self.closes[key].append(event)

    def channel(self, actor, moment, scope=None):
        """The channel in force at `moment`: the latest wake-up's, else the one open's."""
        for woke in reversed(self.woken.get((scope, actor), ())):
            if _key(woke) <= _key(moment):
                return woke["channel_index"]
        return self.opens[scope, actor][0]["channel_index"]

    def pool(self, row):
        """One whole list and exactly one matching reverse Owner per entry."""
        index, manager = row["checkpoint_index"], row["actor_net_guid"]
        if (len(self.rows[index, manager, wire.POOL]) != 1
                or _key(self.opens[index, manager][0]) != _key(row)):
            raise WireError("proxy_manager")
        verified = []
        for i, proxy in enumerate(row["value"]):
            owner = _decoded(self.rows[index, proxy, "Owner"])
            opened = _single(self.opens[index, proxy])
            if (not owner or not opened or opened["class_path"] != wire.PROXY
                    or _key(opened) != _key(owner) or owner["time_ms"] != row["time_ms"]
                    or owner["value"] != manager):
                raise WireError("proxy_owner")
            verified.append({"index": i, "proxy_net_guid": proxy, "owner_row_ordinal": owner["physical_row_ordinal"],
                             "actor_row_ordinal": opened["actor_row_ordinal"]})
        row["proxy_bindings"] = verified
        for item in verified:
            self.proxies[index, item["proxy_net_guid"]] = (row, item["index"])

    def opening(self, actor):
        return _single(self.opens.get((None, actor), ()))

    def close(self, actor):
        opened = self.opening(actor)
        end = _single(self.closes.get((None, actor), ()))
        if opened and end and self.channel(actor, end) == end["channel_index"] and _key(end) >= _key(opened):
            return end
        return None

    def series(self, actor, name):
        return self.rows.get((None, actor, name), ())

    def live_class(self, actor, event):
        opened = self.opening(actor)
        if not opened or _key(opened) > _key(event):
            return ""
        if any(_key(end) < _key(event) for end in self.closes.get((None, actor), ())):
            return ""
        return opened["class_path"] or ""

    def stop_calls(self, ability, throw, owner):
        """The omitted argument before a throw and explicit parameter after
        impact are different wire forms of one RPC. Both are required."""
        calls = self.series(ability, wire.SET_STOP)
        previous = [r for r in calls if r["physical_row_ordinal"] < throw["physical_row_ordinal"]]
        if not previous or previous[-1]["status"] != "decoded":
            return None
        setup = previous[-1]
        if setup["time_ms"] > throw["time_ms"]:
            return None
        for name in ("ProjectileThrown", wire.EXPLICIT_STOP):
            for row in self.series(ability, name):
                if (setup["physical_row_ordinal"] < row["physical_row_ordinal"] < throw["physical_row_ordinal"]
                        and row["value"] is not False):
                    return None
        confirm = _decoded([r for r in self.series(ability, wire.EXPLICIT_STOP) if r["time_ms"] == owner["time_ms"]])
        if not confirm or confirm["physical_row_ordinal"] <= owner["physical_row_ordinal"]:
            return None
        lo = confirm["physical_row_ordinal"]
        if any(throw["physical_row_ordinal"] < r["physical_row_ordinal"] < lo for r in calls):
            return None
        # A reset writes false to both flags before the next throw. End the
        # search at its preparation call, even when no next throw is seen.
        hi = next((r["physical_row_ordinal"] for r in calls if r["physical_row_ordinal"] > lo), math.inf)
        flag = _decoded([r for r in self.series(ability, "ProjectileStopped")
                         if lo < r["physical_row_ordinal"] < hi])
        if not flag or not flag["value"] or flag["time_ms"] < owner["time_ms"]:
            flag = None
        return {"setup_row_ordinal": setup["physical_row_ordinal"],
                "setup_to_throw_ms": throw["time_ms"] - setup["time_ms"],
                "stop_call_row_ordinal": lo, "flag_row_ordinal": flag["physical_row_ordinal"] if flag else None,
                "flag_delay_ms": flag["time_ms"] - owner["time_ms"] if flag else None}

    def cast(self, zone):
        """Confirm the stop with actor references, the throw flag and world position."""
        guid, start = zone["actor_net_guid"], zone["time_ms"]
        owner, inst = (_decoded(self.series(guid, k)) for k in ("Owner", "Instigator"))
        if not owner or not inst or _key(owner) != _key(zone) or _key(inst) != _key(zone):
            return None
        source, ability = inst["value"], owner["value"]
        if (not source or not ability or self.live_class(source, zone) != wire.PAWN
                or self.live_class(ability, zone) != wire.ABILITY):
            return None
        matches = []
        for (scope, projectile, name), windows in self.rows.items():
            if scope is not None or name != wire.STOP:
                continue
            stop = _decoded(windows)
            if not stop or stop["time_ms"] != start or stop["physical_row_ordinal"] >= owner["physical_row_ordinal"]:
                continue
            refs = [_decoded(self.series(projectile, n)) for n in ("Owner", "Instigator")]
            if any(not r or r["physical_row_ordinal"] >= stop["physical_row_ordinal"] for r in refs):
                continue
            if [r["value"] for r in refs] == [ability, source]:
                matches.append((stop, *refs))
        if len(matches) != 1:
            return None
        stop, projectile_owner, projectile_inst = matches[0]
        projectile = stop["actor_net_guid"]
        launched = self.opening(projectile)
        if _key(projectile_owner) != _key(launched) or _key(projectile_inst) != _key(launched):
            return None
        throw = _decoded([r for r in self.series(ability, "ProjectileThrown")
                          if r["time_ms"] == launched["time_ms"]])
        if not throw or not throw["value"] or throw["physical_row_ordinal"] >= stop["physical_row_ordinal"]:
            return None
        prior = {}
        for name in ("Owner", "Instigator", "CreatedByCharacter"):
            history = [r for r in self.series(ability, name)
                       if r["physical_row_ordinal"] < throw["physical_row_ordinal"]]
            if not history or history[-1]["value"] != source:
                return None
            prior[name] = history[-1]["physical_row_ordinal"]
        impact = self.series(projectile, wire.MOTION)
        center = _point(zone)
        if not impact or not impact[-1]["value"] or not center:
            return None
        last = impact[-1]
        pos = last["value"]["location"]
        gap = last["time_ms"] - start
        if (last["physical_row_ordinal"] <= stop["physical_row_ordinal"]
                or not 0 <= gap <= 2 * 1000 / 128 + 1
                or any(abs(x - y) > 0.56 for x, y in zip(center, pos))):
            return None
        calls = self.stop_calls(ability, throw, owner)
        if not calls:
            return None
        return {"ability_net_guid": ability, "caster_net_guid": source, "projectile_net_guid": projectile,
                "projectile_open": launched, "ability_row_ordinals": prior,
                "zone_owner_row_ordinal": owner["physical_row_ordinal"],
                "zone_instigator_row_ordinal": inst["physical_row_ordinal"],
                "projectile_owner_row_ordinal": projectile_owner["physical_row_ordinal"],
                "projectile_instigator_row_ordinal": projectile_inst["physical_row_ordinal"],
                "throw_row_ordinal": throw["physical_row_ordinal"], "stop_row_ordinal": stop["physical_row_ordinal"],
                "impact_row_ordinal": last["physical_row_ordinal"], "impact_offset_ms": gap,
                **calls}

    def zones(self):
        for (scope, actor), events in list(self.opens.items()):
            if scope is not None:
                continue
            for opened in events:
                if opened["class_path"] != wire.ZONE:
                    continue
                end = self.close(actor)
                rows = self.series(actor, wire.PLAYERS)
                if len(rows) > 1:
                    for row in rows:
                        if row["status"] == "decoded":
                            _reject(row, "multiple_position_windows")
                parent = _decoded(rows)
                if parent and parent["time_ms"] != opened["time_ms"]:
                    _reject(parent, "position_time")
                    parent = None
                players = parent["value"] if parent else None
                if players and any(not self.live_class(p["character_net_guid"], parent).endswith("_PC_C")
                                   for p in players):
                    _reject(parent, "player_actor")
                    players = None
                yield {"zone_net_guid": actor, "open": opened, "close": end,
                       "start_ms": opened["time_ms"], "end_ms": end["time_ms"] if end else None,
                       "position_status": ("decoded" if players else "unverified" if rows else "unreported"),
                       "position_row_ordinals": [r["physical_row_ordinal"] for r in rows],
                       "cast": self.cast(opened) if len(events) == 1 else None,
                       "players": [dict(p) for p in players] if players else None}

    def _items(self):
        """A new representation of an item needs a unique reference write."""
        result = defaultdict(list)
        for (scope, actor, name), rows in self.rows.items():
            if scope is not None or name not in ("MyEquippable", "MyEquippable_0"):
                continue
            value = _decoded(rows)
            if not value or not value["value"]:
                continue
            start, end = self.opening(actor), self.close(actor)
            if not start or value["time_ms"] != start["time_ms"]:
                continue
            result[value["value"]].append({"actor_net_guid": actor, "open": start, "close": end,
                                            "item_row_ordinal": value["physical_row_ordinal"]})
        return result

    def pickups(self, guids, zones):
        items = self._items()
        for (scope, actor, name), rows in list(self.rows.items()):
            if scope is not None or name != "AttachParent":
                continue
            for parent in rows:
                if not parent["value"]:
                    continue
                proxy, time = parent["value"], parent["time_ms"]
                if self.live_class(proxy, parent) != wire.PROXY:
                    _reject(parent, "attachment_proxy")
                    continue
                component = _decoded([r for r in self.series(actor, "AttachComponent") if _key(r) == _key(parent)])
                if not component or guids.get(component["value"]) != ("Sphere", proxy):
                    _reject(parent, "attachment_component")
                    continue
                if (None, proxy) not in self.proxies:
                    _reject(parent, "unverified_proxy")
                    continue
                manager, slot = self.proxies[None, proxy]
                item = _decoded(self.series(actor, "MyEquippable"))
                guid = item["value"] if item else None
                current = _single([e for e in items[guid] if e["actor_net_guid"] == actor])
                if (not current or _key(item) > _key(parent) or len(rows) != 1
                        or not self.live_class(guid, parent)):
                    _reject(parent, "pickup_identity")
                    continue
                closed = current["close"]
                release = _handoff(items[guid], closed, wire.AIR)
                landing = _handoff(items[guid], release["close"], wire.PICKUP) if release else None
                candidates = [z for z in zones if 0 <= time - z["start_ms"] < 4000
                              and (z["end_ms"] is None or time < z["end_ms"])]
                associated = _single(candidates)
                yield {"pickup_net_guid": actor, "item_net_guid": guid,
                       "item_class": (self.opening(guid) or {}).get("class_path"),
                       "proxy_net_guid": proxy, "manager_net_guid": manager["actor_net_guid"],
                       "manager_row_ordinal": manager["physical_row_ordinal"], "proxy_index": slot,
                       "attachment_row_ordinal": parent["physical_row_ordinal"],
                       "component_row_ordinal": component["physical_row_ordinal"],
                       "attachment_ms": time, "pickup": current, "release": release, "landing": landing,
                       "zone_time_candidates": [z["zone_net_guid"] for z in candidates],
                       "closed_after_zone_ms": (closed["time_ms"] - associated["start_ms"]
                                                if closed and associated else None),
                       "motion_rows": 0, "first_motion_before_attach": None, "release_distance": None}


def _handoff(items, close, group):
    if not close:
        return None
    return _single([e for e in items if e["open"]["time_ms"] == close["time_ms"]
                    and e["open"]["packet_id"] > close["packet_id"] and e["open"]["class_path"] == group])


def attach_motion(windows, pickups, counts):
    """Include a same-tick first update before the attachment. Exclude
    updates after closure even when the timestamp is identical."""
    by_proxy = defaultdict(list)
    for pickup in pickups:
        by_proxy[pickup["proxy_net_guid"]].append(pickup)
    for row in windows:
        if row["group_path"] != wire.PROXY or row["field_name"] != wire.MOTION or not row["value"]:
            continue
        counts["motion_rows"] += 1
        candidates = []
        for pickup in by_proxy[row["actor_net_guid"]]:
            close = pickup["pickup"]["close"]
            if row["time_ms"] >= pickup["attachment_ms"] and (not close or _key(row) < _key(close)):
                candidates.append(pickup)
        pickup = _single(candidates)
        row["pickup_net_guid"] = pickup["pickup_net_guid"] if pickup else None
        if not pickup:
            counts["unbound_motion_rows"] += 1
            counts["ambiguous_motion_rows"] += len(candidates) > 1
            continue
        if not pickup["motion_rows"]:
            pickup["first_motion_before_attach"] = row["physical_row_ordinal"] < pickup["attachment_row_ordinal"]
        pickup["motion_rows"] += 1
        pickup["last_motion_row_ordinal"] = row["physical_row_ordinal"]
        launch = pickup["release"]
        if launch and (xyz := _point(launch["open"])):
            pickup["release_distance"] = math.dist(xyz, row["value"]["location"])
