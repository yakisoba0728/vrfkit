"""Cursor positions and tactical map clicks, attributed at the first physical row."""
from __future__ import annotations

from bisect import bisect_right
from collections import Counter, defaultdict
from operator import itemgetter

from ..parquet import Export, targeting as model
from ..parquet.combat_abilities import check_array, check_cursor
from ..parquet.export_scan import read_round_starts
from ..parquet.player_identity import PendingBodies, manifest_players, owner_history
from ..parquet.reader import match_labels, owner_or_group, selected_names, union
from ..parquet.recovered_rpcs import UNRESOLVED
from ..wire import (GROUP_COORDINATES, VALUE_COLUMNS, InputError, check_typed_column, indexed_member, packed_guid,
                    parse_array, require_field_keys, require_u32_keys, same_number, valid_window, vector_double)

SINGLE = model.SINGLE.name + ".ClickedLocation"
MULTI = model.MULTI.name + ".WorldLocation"
CURSOR = "CursorWorldLocation"
ACTIONS = {model.CLEAR.name: "clear RPCs", model.STOP.name: "stop FX RPCs", model.CLOSE.name: "map closed RPCs"}
ORDER = itemgetter("time_ms", "packet_id", "actor_net_guid", "_order")
COLUMNS = (*GROUP_COORDINATES, "field_name", "handle", "bit_count", "raw_bits", *VALUE_COLUMNS)
COUNT_KEYS = (
    "cursor rows", "cursor rows from an unnamed group", "cursor rows without a usable vector",
    "unnamed group rows not read", "unresolved map targeting RPC payloads", "single click rows",
    "single click rows sharing a packet", "single click rows without a usable vector", "multi click calls",
    "multi click calls sharing a packet", "multi click child rows", "multi click windows",
    "multi click calls with child rows and a window (agreeing)",
    "multi click calls with child rows and a window (disagreeing)", "multi click calls read from child rows only",
    "multi click calls read from the window only", "multi click windows that did not decode",
    "multi click elements without a usable vector", *ACTIONS.values(), "map targeting unrecognised rows",
    "vector rows read from raw bits", "vector rows where typed and raw disagree", "vector rows that are not finite",
    "records without an owner write", "records whose owner is null", "records whose owner is zero",
    "records whose owner is not a player body", "records before the first round", "actors without an actors row",
    "actors with more than one class path", "rows out of packet order",
)


def _rows(source, recover, spawns):
    import pyarrow.compute as pc

    mask = owner_or_group((model.COMPONENT, model.GROUP, model.MAP))
    columns = COLUMNS
    if recover:
        columns = (*columns, "compatible_checksum")
        teleport = match_labels("group_path", [model.TELEPORT])
        payload = match_labels("field_name", [UNRESOLVED])
        mask = union(mask, lambda b: pc.and_kleene(teleport(b), payload(b)))
    return source.fields(columns=columns, mask=spawns.observe(mask))


def _point(value):
    return dict(zip("xyz", value if value is not None else (None,) * 3, strict=True))


def _vector(counts, text, raw, width):
    point, kind = vector_double(text, raw, width)
    key = {"raw": "vector rows read from raw bits", "disagree": "vector rows where typed and raw disagree",
           "nonfinite": "vector rows that are not finite"}.get(kind)
    if key:
        counts[key] += 1
    return point


def _window(raw, width, counts):
    local = Counter()
    try:
        delta = parse_array(raw, width, allowed={1}, canonical=True)
        if len(delta.leaves) != delta.elements or any(leaf.width != 192 for leaf in delta.leaves):
            raise InputError("expected one vector per location")
        locations = {leaf.index: _vector(local, None, leaf.payload, leaf.width) for leaf in delta.leaves}
    except (InputError, TypeError):
        counts["multi click windows that did not decode"] += 1
        return None, 0
    total = local.pop("vector rows read from raw bits", 0)
    counts.update(local)
    return locations, total


def _locations(record, counts):
    children, window = record.pop("children"), record.pop("window")
    values, reads = _window(*window, counts) if window else (None, 0)
    selected = children
    if children and values is not None:
        same = children.keys() == values.keys() and all(
            point is not None and values[i] is not None and all(map(same_number, point, values[i]))
            for i, point in children.items())
        detail = "agreeing" if same else "disagreeing"
        counts[f"multi click calls with child rows and a window ({detail})"] += 1
        source = "child rows and window agree" if same else "child rows (window disagrees)"
    elif children:
        counts["multi click calls read from child rows only"] += 1
        source = "child rows only"
    elif values is not None:
        counts["multi click calls read from the window only"] += 1
        counts["vector rows read from raw bits"] += reads
        source, selected = "window only", values
    else:
        source = "unreadable"
    counts["multi click elements without a usable vector"] += sum(p is None for p in selected.values())
    record.update(locations_source=source, locations=[_point(selected[k]) for k in sorted(selected)])


def _owner(row, i):
    check_typed_column(row, "value_i64", "invalid Owner value_i64")
    value = row["value_i64"]
    if value is None:
        return None
    require_u32_keys(i, row, "Owner", "value_i64")
    raw, width = row["raw_bits"], row["bit_count"]
    if value and value == row["actor_net_guid"]:
        return None
    if raw is not None and (not valid_window(raw, width) or width % 8 or raw != packed_guid(value)):
        return None
    return value


class Records:
    def __init__(self, source, recover):
        self.cursor, self.clicks, self.actions = [], [], []
        self.owners = defaultdict(list)
        self.single, self.multi = set(), {}
        self.counts = Counter(dict.fromkeys(COUNT_KEYS, 0))
        self.recovery = model.Recovery(source) if recover else None
        self.windows, self.recovered = [], 0
        latest = -1
        self.spawns = PendingBodies()
        for i, row in _rows(source, recover, self.spawns):
            require_field_keys(i, row)
            for key in ("channel_index", "handle"):
                if row[key] is not None:
                    require_u32_keys(i, row, "fields", key)
            self.counts["rows out of packet order"] += row["packet_id"] < latest
            latest = max(latest, row["packet_id"])
            self._observe(i, row)
        for click in self.clicks:
            if "children" in click:
                _locations(click, self.counts)

    def _observe(self, i, row):
        name, path = row["field_name"], row["group_path"]
        actor, obj = row["actor_net_guid"], row["object_net_guid"]
        packet, ms = row["packet_id"], row["time_ms"]
        if name == "Owner" and obj is None:
            self.owners[actor].append(((packet, i), _owner(row, i)))
            return
        base = dict(_order=i, actor_net_guid=actor, component_net_guid=obj, packet_id=packet, time_ms=ms)
        key = actor, obj, packet, ms, row["channel_index"]
        if self.recovery and path in model.RECEIVERS and name == UNRESOLVED:
            self._recover(i, row, base)
        elif not obj:
            raise InputError(f"fields row {i} lacks a component GUID")
        elif path == model.MAP:
            if name == UNRESOLVED:
                self.counts["unresolved map targeting RPC payloads"] += 1
            elif name is None and row["handle"] == 2 and row["bit_count"] == 192:
                self.counts["cursor rows from an unnamed group"] += 1
                self._cursor(row, base, False)
            else:
                self.counts["unnamed group rows not read"] += 1
        elif path == model.COMPONENT and name == CURSOR:
            self._cursor(row, base, True)
        elif path == model.GROUP and name == SINGLE:
            self.counts["single click rows"] += 1
            self.counts["single click rows sharing a packet"] += key in self.single
            self.single.add(key)
            check_typed_column(row, "value_str", "invalid single click projection")
            point = _vector(self.counts, row["value_str"], row["raw_bits"], row["bit_count"])
            self.counts["single click rows without a usable vector"] += point is None
            method = "unreadable" if point is None else "raw bits" if row["value_str"] is None else "typed row"
            self.clicks.append(dict(base, kind="single", locations=[_point(point)], locations_source=method))
        elif path == model.GROUP and (name == MULTI or (name or "").startswith(MULTI + "[")):
            self._multiple(row, key, base)
        elif path == model.GROUP and name in ACTIONS:
            self._action(name, base)
        else:
            self.counts["map targeting unrecognised rows"] += 1

    def _cursor(self, row, base, named):
        if named:
            check_typed_column(row, "value_str", "invalid cursor projection")
        else:
            # Keep the unnamed cursor's raw-source counter after checking its companion.
            check_cursor(row)
        point = _vector(self.counts, row["value_str"] if named else None, row["raw_bits"], row["bit_count"])
        self.counts["cursor rows"] += 1
        self.counts["cursor rows without a usable vector"] += point is None
        self.cursor.append(dict(base, source="named" if named else "unnamed group", **_point(point)))

    def _action(self, name, base):
        self.counts[ACTIONS[name]] += 1
        self.actions.append(dict(base, rpc=name))

    def _recover(self, i, row, base):
        self.counts["unresolved map targeting RPC payloads"] += 1
        evidence = self.recovery.observe(i, row)
        self.windows.append(evidence)
        call = evidence["call"]
        if not call:
            return
        if call["function"] in ACTIONS:
            self._action(call["function"], base)
        else:
            arg, = call["parameters"]
            single = arg["name"] == "ClickedLocation"
            points = [arg["value"]] if single else arg["value"]
            self.recovered += 1
            self.clicks.append(dict(base, kind="single" if single else "multi", locations=[_point(p) for p in points],
                                    source_row_ordinal=i, locations_source="recovered ClassNetCache"))

    def _multiple(self, row, key, base):
        index, name = None, row["field_name"]
        if name != MULTI:
            self.counts["multi click child rows"] += 1
            try:
                index, leaf = indexed_member(name, MULTI)
            except InputError:
                leaf = None
            if leaf != "WorldLocation":
                self.counts["map targeting unrecognised rows"] += 1
                return
        if index is None:
            check_array(row, "invalid multi click projection")
        else:
            check_typed_column(row, "value_str", "invalid multi click projection")
        call = self.multi.get(key)
        if call is None or call["window"] is not None or index in call["children"]:
            self.counts["multi click calls sharing a packet"] += call is not None
            self.counts["multi click calls"] += 1
            call = self.multi[key] = dict(base, kind="multi", window=None, children={})
            self.clicks.append(call)
        if index is None:
            self.counts["multi click windows"] += 1
            call["window"] = row["raw_bits"], row["bit_count"]
        else:
            call["children"][index] = _vector(self.counts, row["value_str"], row["raw_bits"], row["bit_count"])

    def place(self, source, ordinals):
        bodies = self.spawns.resolve(source).subjects
        holder = owner_history(self.owners, bodies)
        times, rounds = read_round_starts(source)
        groups = self.cursor, self.clicks, self.actions
        ids = {row["actor_net_guid"] for rows in groups for row in rows}
        classes, conflicts = selected_names(source, ids, actors=True)
        self.counts["actors without an actors row"] = len(ids - classes.keys())
        self.counts["actors with more than one class path"] = len(conflicts)
        for rows in groups:
            rows.sort(key=ORDER)
            for row in rows:
                actor, i = row["actor_net_guid"], row.pop("_order")
                path = classes.get(actor)
                if ordinals:
                    row["source_row_ordinal"] = i
                n = bisect_right(times, row["time_ms"]) - 1
                self.counts["records before the first round"] += n < 0
                owner, subject = holder(actor, (row["packet_id"], i), self.counts)
                row.update(round_number=rounds[n] if n >= 0 else None, ability=path.rsplit("/", 1)[-1].rsplit(".", 1)[-1]
                           if path else None, actor_class_path=path, owner_net_guid=owner, subject=subject)


def _players(source, data):
    subjects = {p["subject"] for p in manifest_players(source.info) if p.get("subject")}
    table = defaultdict(lambda: dict(cursor_samples=0, first_cursor_time_ms=None, last_cursor_time_ms=None,
                                     single_clicks=0, multi_click_events=0, multi_click_locations=0,
                                     clear_rpcs=0, stop_fx_rpcs=0, abilities={}))
    for row in data.cursor + data.clicks:
        subject = row["subject"]
        subjects.add(subject)
        player = table[subject]
        stats = player["abilities"].setdefault(row["ability"] or "null", dict(cursor_samples=0, click_events=0))
        if "kind" in row:
            stats["click_events"] += 1
            if row["kind"] == "single":
                player["single_clicks"] += 1
            else:
                player["multi_click_events"] += 1
                player["multi_click_locations"] += len(row["locations"])
        else:
            stats["cursor_samples"] += 1
            if player["cursor_samples"] == 0:
                player["first_cursor_time_ms"] = row["time_ms"]
            player["cursor_samples"] += 1
            player["last_cursor_time_ms"] = row["time_ms"]
    for row in data.actions:
        if row["rpc"] != model.CLOSE.name:
            subjects.add(row["subject"])
            table[row["subject"]]["clear_rpcs" if row["rpc"] == model.CLEAR.name else "stop_fx_rpcs"] += 1
    for subject in sorted(subjects, key=lambda s: (s is None, s or "")):
        player = table[subject]
        yield dict(player, subject=subject, abilities=dict(sorted(player["abilities"].items())))


def build(source: Export, *, recover_unresolved=False, include_ordinals=False):
    data = Records(source, recover_unresolved)
    data.place(source, include_ordinals)
    summary = dict(cursor_samples=len(data.cursor), click_events=len(data.clicks),
                   click_locations=sum(len(row["locations"]) for row in data.clicks),
                   clicks_by_kind=dict(sorted(Counter(r["kind"] for r in data.clicks).items())),
                   clicks_by_ability=dict(sorted(Counter(r["ability"] or "null" for r in data.clicks).items())))
    result = dict(schema_version=1, build=source.info.get("replay_build"), counts=dict(data.counts), summary=summary,
                  cursor_samples=data.cursor, clicks=data.clicks, players=list(_players(source, data)))
    if data.recovery:
        decoded = sum(item["call"] is not None for item in data.windows)
        result.update(schema_version=2, recovery=dict(windows=data.windows, decoded=decoded,
                                                     rejected=len(data.windows) - decoded, clicks=data.recovered))
    return result
