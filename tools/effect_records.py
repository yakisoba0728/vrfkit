"""Compare replay effect records to ordered spike RPCs and state writes.

The reliable sequence can contain a stop and a new start between two state
updates. Only attach a later write to the call interval that contains it.
A stop alone supplies no outcome. The replay clock and packet clock differ.
"""
from __future__ import annotations

from collections import defaultdict

from export_scan import is_u32
import spike_calls as wire
from wire_bits import WireError


def _one(items):
    return items[0] if len(items) == 1 else None


def _entry(rows):
    i, first = rows[0]
    return {"first": i, "last": rows[-1][0], "time_ms": first["time_ms"], "packet_id": first["packet_id"]}


def _row(entry):
    return entry["first"] if entry else None


def _value(entry):
    return entry["value"] if entry else None


def _later(a, b):
    # A rejected command still ends an interval. Its clocks may be malformed.
    return (a["last"] < b["first"] and is_u32(b["time_ms"]) and is_u32(b["packet_id"])
            and a["time_ms"] <= b["time_ms"] and a["packet_id"] <= b["packet_id"])


def _game(a, b):
    return a["actor"] == b["actor"] and a["object"] == b["object"]


def _record_fields(rec):
    return {"record_row_ordinal": _row(rec), "bomb_net_guid": rec["bomb"] if rec else None,
            "clock_ms": rec["ms"] if rec else None}


class Records:
    def __init__(self, decoder, plants):
        self.decoder = decoder
        self.records = defaultdict(list)
        self.clocks = defaultdict(list)
        self.events = defaultdict(list)
        for index, time in plants:
            self.events[time].append(index)
        self.calls = []
        self.by_time = defaultdict(list)
        self.writes = defaultdict(list)

    def observe(self, rows):
        first = rows[0][1]
        time, actor = first["time_ms"], first["actor_net_guid"]
        try:
            decoded, status = self.decoder.decode(rows), "decoded"
        except WireError as exc:
            decoded, status = None, str(exc)
        if first["group_path"] == wire.CACHE:
            # Keep rejected calls as barriers. Never join across a broken stop.
            call = {**_entry(rows), "actor": actor, "object": first["object_net_guid"],
                    **(decoded or {"function": None})}
            self.calls.append(call)
            fn = wire.ROUTES.get(first["handle"], (None,))[0]
            self.by_time[fn, time].append(call)
        else:
            entry = {**_entry(rows), **decoded} if decoded else None
            self.writes[time, actor, first["field_name"]].append(entry)
        return decoded, status

    def effect(self, rows, event):
        kind = event["record_kind"]
        if kind not in ("tick", "defuse"):
            return
        rec = {**_entry(rows), "bomb": event["target_net_guid"], "ms": int(1000 * event["time_stamp"]),
               "context": event["objects"]["FXC.EffectContext"]}
        self.records[kind, rec["time_ms"]].append(rec)
        if kind == "tick":
            self.clocks[rec["ms"]].append(rec)

    def _record(self, call, kind):
        t = call["time_ms"]
        rec = _one(self.records.get((kind, t), ()))
        if (not rec or _one(self.by_time[call["function"], t]) is not call
                or rec["last"] >= call["first"] or rec["packet_id"] >= call["packet_id"]):
            return None
        if kind == "tick":
            opened = self.decoder.actors.at(rec["bomb"], rec)
            if not opened or opened["time_ms"] != t or rec["context"] != rec["bomb"]:
                return None
        elif rec["context"] != call["character_net_guid"]:
            return None
        return rec

    def _after(self, call, actor, name, limit=None):
        if not call or not actor:
            return None
        write = _one(self.writes.get((call["time_ms"], actor, name), ()))
        if write and _later(call, write) and (limit is None or _later(write, limit)):
            return write
        return None

    def plants(self):
        for call in self.calls:
            if call["function"] != wire.PLANT:
                continue
            rec = self._record(call, "tick")
            site = self._after(call, rec["bomb"], wire.SITE) if rec else None
            event = None
            if rec and len(self.clocks[rec["ms"]]) == 1:
                event = _one(self.events.get(rec["ms"], ()))
            yield {"plant_row_ordinal": _row(call), "time_ms": call["time_ms"], **_record_fields(rec),
                   "character_net_guid": call["character_net_guid"], "plant_event_ordinal": event,
                   "site_row_ordinal": _row(site),
                   "site_agrees": call["site"] == _value(site) if site and call["site"] is not None else None}

    def _sequence(self, i, start):
        """A checkpoint and a completion may each precede the next stop."""
        prev = start
        found = {}
        for fn in (wire.HALF, wire.DONE, wire.STOP):
            if i == len(self.calls):
                break
            command = self.calls[i]
            if command["function"] != fn:
                continue
            if (not _later(prev, command) or not _game(start, command)
                    or command.get("character_net_guid", start["character_net_guid"]) != start["character_net_guid"]):
                return {}, command
            prev = found[fn] = command
            i += 1
        return found, self.calls[i] if i < len(self.calls) else None

    def _attempt(self, i, start, plants):
        who = start["character_net_guid"]
        rec = self._record(start, "defuse")
        bomb = rec["bomb"] if rec else None
        parent = _one(plants.get(bomb, ()))
        if parent and (not _later(parent, start) or not _game(parent, start)):
            parent = None
        before = self.calls[i - 1] if i else None
        if before and (before["function"] != wire.STOP or before["time_ms"] != start["time_ms"]
                       or not _later(before, start) or not _game(before, start)):
            before = None

        sequence, limit = self._sequence(i + 1, start)
        check, done, stop = (sequence.get(k) for k in (wire.HALF, wire.DONE, wire.STOP))
        state = self._after(start, bomb, wire.STATE, stop or limit)
        user = self._after(start, bomb, wire.DEFUSER, stop or limit)
        using = self._after(start, who, wire.USING, stop or limit)
        clock = self._after(start, who, wire.CLOCK, stop or limit)
        if not using or self.decoder.registry.get(using["value"]) != ("Usable", bomb):
            using = None
        progress = self._after(check, bomb, wire.PROGRESS, limit)
        half = self._after(check, bomb, wire.SECTION, limit)
        flag = self._after(done, bomb, wire.FLAG, limit)
        full = self._after(done, bomb, wire.SECTION, limit)
        end = self._after(stop, bomb, wire.STATE, limit)
        return {
            "start_row_ordinal": _row(start), "start_time_ms": start["time_ms"], "character_net_guid": who,
            **_record_fields(rec), "plant_row_ordinal": _row(parent), "preceding_stop_row_ordinal": _row(before),
            "state_row_ordinal": _row(state) if _value(state) == 1 else None,
            "current_defuser_row_ordinal": _row(user) if _value(user) == who else None,
            "using_component_row_ordinal": _row(using),
            "using_clock_row_ordinal": _row(clock) if clock and clock["value"] >= 0 else None,
            "checkpoint_row_ordinal": _row(check), "checkpoint_progress_row_ordinal": _row(progress),
            "progress_agrees": check["progress"] == _value(progress) if progress else None,
            "checkpoint_section_row_ordinal": _row(half) if _value(half) == 1 else None,
            "defused_row_ordinal": _row(done), "defused_flag_row_ordinal": _row(flag) if _value(flag) else None,
            "defused_section_row_ordinal": _row(full) if _value(full) == 2 else None,
            "stop_row_ordinal": _row(stop), "stop_time_ms": stop["time_ms"] if stop else None,
            "duration_ms": stop["time_ms"] - start["time_ms"] if stop else None,
            "end_state_row_ordinal": _row(end), "end_state": _value(end),
        }

    def attempts(self):
        plants = defaultdict(list)
        for i, call in enumerate(self.calls):
            if call["function"] == wire.PLANT:
                rec = self._record(call, "tick")
                if rec:
                    plants[rec["bomb"]].append(call)
            elif call["function"] == wire.START:
                yield self._attempt(i, call, plants)
