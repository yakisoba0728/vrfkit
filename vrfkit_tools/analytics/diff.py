"""Comparison by local roster key and serialized event order, without disclosing keys."""

from __future__ import annotations

import hashlib
import json
import math
from collections import Counter, defaultdict
from decimal import Decimal
from pathlib import Path

from ..core import atomic_io as io
from ..core.errors import InvalidInput, require, service
from ..core.json_io import RECEIPT_BYTES, PathArg, dumps, read_object
from ..core.privacy import PLAYED, TEAMS
from . import schema
from .inputs import Match, rows
from .models import Difference, DiffReport
from .schema import COUNTERS, EVENT_FIELDS

ABSENT = object()
METRICS = ("counts", "source_counts", "participant_counts", "coverage", "rejection_reasons")
PUBLIC = (*TEAMS, "attacker", "defender", *PLAYED, "surrendered")
TIMES = ("t", "start", "end", "timeMs", "startMs", "endMs", "time_ms", "start_ms", "end_ms")
LEDGER = ("deaths", "kill_data", "events", "custody")


def _count(n):
    require(type(n) is int and n >= 0)
    return n


def _number(n):
    require(type(n) in (int, float) and math.isfinite(n))
    return n


def _delta(a, b):
    if a == b:
        return 0
    if type(a) is type(b) is int:
        return b - a
    return _number(float(Decimal(str(b)) - Decimal(str(a))))


def _project(key, value):
    if value is ABSENT:
        return "missing"
    if value is None or type(value) in (bool, int, float):
        return value
    if (
        key.endswith((".team", ".winning_team", ".attacker_team", ".winning_role", ".result"))
        and value in PUBLIC
    ):
        return value
    return "redacted"


class Diff:
    def __init__(self, position: float = 0, time: float = 0):
        require(_number(position) >= 0 and _number(time) >= 0)
        self.position, self.time = position, time
        self.changes: list[Difference] = []
        self.maxima: dict = {}

    def check(self, path, a, b, *, private=False):
        if a == b and (type(a) is bool) == (type(b) is bool):
            return
        item = Difference(field=path)
        if not private:
            x, y = _project(path, a), _project(path, b)
            if x != "redacted" or y != "redacted":
                item["baseline"], item["candidate"] = x, y
            if type(a) in (int, float) and type(b) in (int, float):
                item["delta"] = _delta(a, b)
        self.changes.append(item)

    def fields(self, prefix, left, right, keys, *, private=False):
        for key in keys:
            hidden = private or key.endswith(("_ref", "_guid"))
            self.check(prefix + key, left.get(key, ABSENT), right.get(key, ABSENT), private=hidden)

    def counters(self, path, left, right):
        require(isinstance(left, dict) and isinstance(right, dict))
        for i, key in enumerate(sorted(left.keys() | right.keys())):
            label = key if key in COUNTERS else f"other[{i}]"
            hidden = key not in COUNTERS and path != "receipt.rejection_reasons"
            self.check(f"{path}.{label}", left.get(key, ABSENT), right.get(key, ABSENT), private=hidden)

    def pairs(self, path, left, right, *, key=None):
        self.check(path + ".count", len(left), len(right))
        if key is None or any(key not in row for seq in (left, right) for row in seq):
            for i, (x, y) in enumerate(zip(left, right, strict=False)):
                yield f"{path}[{i}]", x, y
            return
        a, b = ({row[key]: row for row in items} for items in (left, right))
        require(len(a) == len(left) and len(b) == len(right), "duplicate comparison key")
        for i, ident in enumerate(dict.fromkeys((*a, *b))):
            field = f"{path}[{i}]"
            if ident in a and ident in b:
                yield field, a[ident], b[ident]
            else:
                self.check(field + ".present", ident in a, ident in b)
                if path == "tracks":
                    self.check(
                        field + ".samples.count",
                        *(len(group.get(ident, {}).get("samples", [])) // 6 for group in (a, b)),
                    )

    def timestamp(self, path, x, y):
        if x is None or y is None or x is ABSENT or y is ABSENT:
            self.check(path, x, y)
            return
        difference = abs(_delta(_number(x), _number(y)))
        self.maximum("time_ms", difference)
        if difference > self.time:
            self.check(path, x, y)

    def maximum(self, metric, value):
        self.maxima[metric] = max(value, self.maxima.get(metric, 0))


def ledger(doc: dict) -> tuple[dict, dict]:
    def resolved(actor):
        require(isinstance(actor, dict))
        return actor.get("player_state_ref") if actor.get("status", "resolved") == "resolved" else None

    teams = {p.get("actor_net_guid"): p.get("team") for p in doc["players"]}
    totals: defaultdict[int | None, Counter[str]] = defaultdict(Counter)
    by_round: defaultdict[int | None, defaultdict[str, list[dict]]] = defaultdict(lambda: defaultdict(list))
    credited = set()
    for table in LEDGER:
        for i, row in enumerate(rows(doc.get(table, []))):
            n = row.get("round_number")
            if n is not None:
                _count(n)
            if "time_ms" in row:
                _count(row["time_ms"])
            by_round[n][table].append(row)
            if table == "deaths":
                k, v = resolved(row["killer"]), resolved(row["victim"])
                if v is not None:
                    totals[v]["deaths"] += 1
                if k != v and (teams.get(k) not in TEAMS or teams[k] != teams.get(v)):
                    credited.add(i)
                    if k is not None:
                        totals[k]["kills"] += 1
            elif table == "kill_data" and row.get("matched_death") in credited:
                death = doc["deaths"][_count(row["matched_death"])]
                if (
                    death.get("kill_data_status", "matched") == "matched"
                    and death.get("observation_index", i) == i
                ):
                    refs = row.get("assisting_players", [])
                    require(isinstance(refs, list))
                    for p in set(refs):
                        totals[p]["assists"] += 1
    return totals, by_round


def _events(diff, name, left, right):
    for path, x, y in diff.pairs(name, left, right):
        diff.fields(path + ".", x, y, EVENT_FIELDS)
        diff.fields(path + ".", x, y, ("assisting_players",), private=True)
        for role in ("killer", "victim"):
            if isinstance(x.get(role), dict) and isinstance(y.get(role), dict):
                diff.fields(
                    f"{path}.{role}.",
                    x[role],
                    y[role],
                    ("pawn_ref", "player_state_ref", "status", "mapping_time_ms", "actor_open_row"),
                )
            else:
                diff.fields(path + ".", x, y, (role,), private=True)


def _gameplay(diff, left, right):
    def grouped(path, a, b):
        for key in LEDGER:
            field = "global_events" if key == "events" else key
            _events(diff, f"{path}.{field}", a.get(key, []), b.get(key, []))

    diff.fields(
        "",
        left,
        right,
        ("schema_version", "replay_build", "build", "map", "map_name", "spike_plants", "spike_defuses"),
    )
    for key in ("counts", "coverage"):
        diff.counters(key, left.get(key, {}), right.get(key, {}))
    before, first = ledger(left)
    after, second = ledger(right)
    for path, x, y in diff.pairs("players", left["players"], right["players"], key="actor_net_guid"):
        diff.fields(path + ".", x, y, ("team", "kills", "deaths", "assists", "kda"))
        for stat in ("kills", "deaths", "assists"):
            diff.check(
                f"{path}.observed.{stat}",
                before[x.get("actor_net_guid")][stat],
                after[y.get("actor_net_guid")][stat],
            )
    for path, x, y in diff.pairs("rewards", *(rows(doc.get("rewards", [])) for doc in (left, right))):
        diff.fields(path + ".", x, y, ("first_ms", "last_ms", "instances"))
        diff.fields(
            path + ".",
            x,
            y,
            (
                "info_net_guid",
                "player_state_net_guid",
                "slot",
                "end",
                "reward_name",
                "grant_strategy",
                "source",
                "word_bits",
            ),
            private=True,
        )
    for event in ("plant", "defuse"):
        diff.check(
            f"spike.{event}s",
            *(sum(r.get(event + "_ms") is not None for r in doc["rounds"]) for doc in (left, right)),
        )
    for table in ("rounds", "awarded"):
        for path, x, y in diff.pairs(table, *(rows(doc.get(table, [])) for doc in (left, right))):
            diff.fields(path + ".", x, y, (*schema.G_ROUND, "winner", "outcome", "plants", "defuses"))
            if table == "rounds":
                _events(diff, path + ".events", x.get("events", []), y.get("events", []))
                a, b = x.get("round_number"), y.get("round_number")
                grouped(
                    path,
                    first.pop(a, {}) if a is not None else {},
                    second.pop(b, {}) if b is not None else {},
                )
    for i, n in enumerate(dict.fromkeys((*first, *second))):
        grouped(f"unplaced[{i}]", first.get(n, {}), second.get(n, {}))


def _track(diff, path, left, right):
    a, b = left["samples"], right["samples"]
    diff.check(path + ".samples.count", len(a) // 6, len(b) // 6)
    for key in ("cuts", "gaps"):
        for label, x, y in diff.pairs(f"{path}.{key}", left.get(key, []), right.get(key, [])):
            diff.timestamp(label, x, y)
    channels = (
        ("t", "time_ms", diff.time),
        *((k, "coordinate_cm", diff.position) for k in "xyz"),
        ("yaw", "yaw_deg", 0),
        ("pitch", "pitch_deg", 0),
    )
    for offset, (key, metric, tolerance) in enumerate(channels):
        peak, worst = 0, None
        for i in range(offset, min(len(a), len(b)), 6):
            change = abs(_delta(a[i], b[i]))
            if key == "yaw":
                change = abs(math.remainder(change, 360))
            if change > peak:
                peak, worst = change, i
        diff.maximum(metric, peak)
        if worst is not None and peak > tolerance:
            diff.changes.append(
                Difference(
                    field=f"{path}.samples[{worst // 6}].{key}",
                    baseline=a[worst],
                    candidate=b[worst],
                    max_abs_delta=peak,
                )
            )


def _vector(diff, path, a, b):
    if a is None or b is None:
        diff.check(path, a, b, private=True)
        return
    require(isinstance(a, list) and isinstance(b, list) and len(a) == len(b) == 3)
    for axis, x, y in zip("xyz", a, b, strict=True):
        change = abs(_delta(_number(x), _number(y)))
        diff.maximum("coordinate_cm", change)
        if change > diff.position:
            diff.check(f"{path}.{axis}", x, y)


def _viewer(diff, left, right):
    diff.fields("", left, right, ("format", "version", "map", "sampleHz"))
    a, b = left["provenance"], right["provenance"]
    meta = ("source", "projection", "build", "vrfkitVersion", "redacted", "sampleHz", "notes")
    tables = ("counts", "tables", "diagnostics", "layers", "manifest")
    diff.fields("provenance.", a, b, meta)
    for key in tables:
        diff.counters("provenance." + key, a.get(key, {}), b.get(key, {}))
    other = set(a).union(b).difference(meta, tables)
    diff.check("provenance.other", *({k: d[k] for k in other if k in d} for d in (a, b)), private=True)

    def pairs(name, key=None):
        return diff.pairs(name, left.get(name, []), right.get(name, []), key=key)

    for path, x, y in pairs("players", "id"):
        diff.fields(path + ".", x, y, ("team", "agent"))
    for path, x, y in pairs("states"):
        diff.timestamp(path + ".t", x["t"], y["t"])
        diff.fields(
            path + ".",
            x,
            y,
            (
                "p",
                "hp",
                "overheal",
                "regenPool",
                "armor",
                "armorType",
                "credits",
                "weapon",
                "magazineAmmo",
                "reserveAmmo",
                "reloading",
                "ult",
                "assists",
                "equippedSlot",
            ),
            private=True,
        )
    for path, x, y in pairs("rounds"):
        diff.fields(
            path + ".",
            x,
            y,
            ("number", "sourceNumber", "attack", "winner", "result", "scoreAward", "hasPlayedResult"),
        )
        diff.check(path + ".loadouts", x.get("loadouts", []), y.get("loadouts", []), private=True)
        for field in ("start", "live", "post", "end"):
            diff.timestamp(path + "." + field, x.get(field), y.get(field))
    diff.check(
        "tracks.samples.count", *(sum(len(t["samples"]) // 6 for t in doc["tracks"]) for doc in (left, right))
    )
    for path, x, y in pairs("tracks", "p"):
        _track(diff, path, x, y)
    for kind in ("smoke", "wall", "projectile"):
        diff.check(
            f"events.{kind}.count",
            *(sum(row.get("kind") == kind for row in doc["events"]) for doc in (left, right)),
        )
    diff.check(
        "events.projectileCount",
        *(sum(_count(e.get("projectileCount", 0)) for e in d["events"]) for d in (left, right)),
    )
    for table in ("events", "smokes", "walls", "projectiles"):
        for path, x, y in pairs(table):
            diff.fields(
                path + ".",
                x,
                y,
                (
                    "kind",
                    "projectileCount",
                    "ammo",
                    "burst",
                    "seconds",
                    "section",
                    "slot",
                    "amount",
                    "taken",
                    "lethal",
                    "head",
                    "wallbang",
                    "zoomed",
                    "active",
                ),
            )
            diff.fields(
                path + ".",
                x,
                y,
                ("p", "target", "caster", "credit", "site", "weapon", "hitRegion", "effectAgent"),
                private=True,
            )
            for key in ("at", "vector"):
                _vector(diff, f"{path}.{key}", x.get(key), y.get(key))
            for key, v, w in diff.pairs(
                path + ".extraVectors", x.get("extraVectors", []), y.get("extraVectors", [])
            ):
                _vector(diff, key, v, w)
            for key in TIMES:
                if key in x or key in y:
                    diff.timestamp(f"{path}.{key}", x.get(key, ABSENT), y.get(key, ABSENT))


def _report(diff, left, right):
    a, x, streams = left
    b, y, other = right
    diff.fields("receipt.", a, b, ("schema_version", "replay_build"))
    for key in METRICS:
        diff.counters("receipt." + key, a.get(key, {}), b.get(key, {}))
    diff.check("match.present", x is not None, y is not None)
    if x is not None and y is not None:
        diff.fields("match.", x, y, ("confirmed_played_rounds", "score_awards", "confirmed_scores"))
        for path, first, second in diff.pairs(
            "match.confirmed_teams", x["confirmed_teams"], y["confirmed_teams"], key="team"
        ):
            diff.fields(
                path + ".",
                first,
                second,
                ("team", "played_round_wins", "attack_wins", "defense_wins", "score"),
            )
    for key in streams:
        diff.check(f"streams.{key}.rows", streams[key][0], other[key][0])
        diff.check(f"streams.{key}.digest", streams[key][1], other[key][1], private=True)


def _read_report(root):
    receipt = read_object(root / "receipt.json", limit=RECEIPT_BYTES)
    require("counts" in receipt)
    for key in METRICS:
        table = receipt.get(key, {})
        require(isinstance(table, dict))
        for value in table.values():
            _count(value)
    match = None
    if io.path_exists(root / "match.json"):
        match = read_object(root / "match.json")
        _count(match["confirmed_played_rounds"])
        for team in rows(match["confirmed_teams"]):
            _count(team["played_round_wins"])
    else:
        require(receipt["counts"].get("analysis_withheld") == 1 or receipt.get("rejection_reasons"))
    streams = {}
    for key in schema.STREAMS[:-1]:
        path = root / (key + ".ndjson")
        require(io.is_file(path))
        digest, count = hashlib.sha256(), 0
        for record in io.iter_json_objects(path):
            count += 1
            digest.update(json.dumps(record, sort_keys=True, separators=(",", ":"), allow_nan=False).encode())
            digest.update(b"\n")
        streams[key] = count, digest.digest()
    return receipt, match, streams


def _validate_viewer(doc):
    require(doc["format"] == "vrfview" and _count(doc["version"]) > 0)
    require(isinstance(doc["provenance"], dict))
    require(_count(doc["provenance"].get("sampleHz", doc.get("sampleHz"))) <= 1000)
    for track in rows(doc["tracks"]):
        _count(track["p"])
        data = track["samples"]
        require(isinstance(data, list) and len(data) % 6 == 0)
        for i, n in enumerate(data):
            (_number if i % 6 else _count)(n)
        for name in ("cuts", "gaps"):
            times = track.get(name, [])
            require(isinstance(times, list))
            for time in times:
                _count(time)
    for row in rows(doc.get("states", [])):
        _count(row["t"])
    for row in rows(doc.get("rounds", [])):
        for k in ("start", "live", "post", "end"):
            if row.get(k) is not None:
                _number(row[k])
    require("events" in doc)
    for table in ("events", "smokes", "walls", "projectiles"):
        for event in rows(doc.get(table, [])):
            if table == "events":
                _count(event["t"])
            else:
                require(any(event.get(k) is not None for k in TIMES))
            for key in TIMES:
                if event.get(key) is not None:
                    _number(event[key])
            extras = event.get("extraVectors", [])
            require(isinstance(extras, list))
            for point in (event.get("at"), event.get("vector"), *extras):
                if point is not None:
                    require(isinstance(point, list) and len(point) == 3)
                    for axis in point:
                        _number(axis)


def _load(source):
    if isinstance(source, Match):
        require(not source.report)
        doc = source.document
    elif isinstance(source, dict):
        doc = source
    elif io.is_dir(source):
        return "match-report", _read_report(Path(source))
    else:
        require(io.is_file(source))
        doc = read_object(source)
    players = rows(doc["players"])
    if "format" in doc:
        _validate_viewer(doc)
        return "vrfview", doc
    require(not {"confirmed_teams", "confirmed_played_rounds"}.intersection(doc))
    require(_count(doc["schema_version"]) > 0)
    counts = doc.get("counts", {})
    require(isinstance(counts, dict))
    for key in set(schema.G_COUNTS).intersection(counts):
        _count(counts[key])
    for row in players:
        for key in ("kills", "deaths", "assists"):
            if key in row:
                _count(row[key])
    for row in rows(doc["rounds"]):
        for key in ("round_number", "round_ordinal", "plant_ms", "defuse_ms", "explode_ms"):
            if row.get(key) is not None:
                _count(row[key])
        rows(row.get("events", []))
    return "gameplay", doc


@service
def replay_diff(
    baseline: PathArg | Match | dict,
    candidate: PathArg | Match | dict,
    *,
    kind: str | None = None,
    position_tolerance_cm: float = 0,
    time_tolerance_ms: float = 0,
    pos_tol_cm: float | None = None,
    time_tol_ms: float | None = None,
) -> DiffReport:
    """Compare like profiles. Positions use inclusive per-axis tolerances, yaw wraps at 360 degrees."""
    try:
        require(
            (pos_tol_cm is None or position_tolerance_cm == 0)
            and (time_tol_ms is None or time_tolerance_ms == 0)
        )
        diff = Diff(
            position_tolerance_cm if pos_tol_cm is None else pos_tol_cm,
            time_tolerance_ms if time_tol_ms is None else time_tol_ms,
        )
        first, a = _load(baseline)
        second, b = _load(candidate)
        require(first == second and kind in (None, first), "incompatible comparison profiles")
        {"gameplay": _gameplay, "vrfview": _viewer, "match-report": _report}[first](diff, a, b)
        return {
            "kind": first,
            "equivalent": not diff.changes,
            "differences": diff.changes,
            "max_deltas": diff.maxima,
        }
    except (KeyError, TypeError, AttributeError, OverflowError, IndexError, RecursionError):
        raise InvalidInput("invalid comparison data") from None


def render(report: DiffReport, *, format: str = "text") -> str:
    require(format in ("json", "text", "markdown"))
    if format == "json":
        return dumps(report, sort_keys=False)
    markdown = format == "markdown"
    heading, bullet = ("# ", "- ") if markdown else ("", "  ")
    title = f"{heading}{report['kind']} comparison (baseline vs candidate)"
    result = "Equivalent" if report["equivalent"] else f"{len(report['differences'])} differences"
    lines = [title, "", result, *(f"{bullet}max {k} = {v}" for k, v in report["max_deltas"].items())]
    for item in report["differences"]:
        key = item["field"]
        line = bullet + (f"`{key}`" if markdown else key)
        if "baseline" not in item:
            line += " changed"
        else:
            line += f"  {item['baseline']} -> {item['candidate']}"
            if "delta" in item:
                line += f" (delta {item['delta']:+})"
            if "max_abs_delta" in item:
                line += f" (max absolute delta {item['max_abs_delta']})"
        lines.append(line)
    return "\n".join(lines) + "\n"
