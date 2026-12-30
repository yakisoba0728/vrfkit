"""Anonymous spatial statistics in centimetres, using half-open time windows."""

from __future__ import annotations

import heapq
import math
import os
from collections.abc import Iterable, Iterator
from dataclasses import dataclass, field
from typing import Any, TypeAlias

from ..core.errors import InvalidInput, check_limit, require, service
from ..core.json_io import BUNDLE_BYTES, PathArg, read_object
from ..core.privacy import TEAMS, unsigned
from .inputs import Match, rows
from .models import MapOptions, MapReport

MAX_BYTES = BUNDLE_BYTES
MAX_CELLS = 32_768
MAX_AXIS = 1_000_000
_MAX_COORDINATE = 2**53 - 1
_NUMERIC = (int, float)
MAX_AGE_MS = 250
PHASES = ("buy", "live", "post", "pre-plant", "post-plant")
SITES = ("A", "B", "C", "unknown")
LEVELS = (
    "Ascent",
    "Bonsai",
    "Canyon",
    "Duality",
    "Foxtrot",
    "Infinity",
    "Jam",
    "Juliett",
    "Pitt",
    "Plummet",
    "Port",
    "Rook",
    "Triad",
)
LAYERS = {
    "kills": "Kill origins",
    "deaths": "Death locations",
    "plants": "Spike plants",
    "first_blood": "First blood",
    "first_death": "First death",
    "movement": "Rounds present",
}
CUT, REVIVE, PLANT, SAMPLE, KILL = range(5)
ORDER = {"revive": REVIVE, "plant": PLANT, "kill": KILL}


class MapError(InvalidInput):
    public_message = "Map mismatch or missing common map declaration"


@dataclass(frozen=True, slots=True)
class Spatial:
    document: dict[str, Any] = field(repr=False)

    @property
    def level(self) -> str | None:
        name = level_name(self.document.get("map"))
        return next((k for k in LEVELS if k.casefold() == name), None)


SpatialSource: TypeAlias = Spatial | Match | PathArg | dict[str, Any]


def level_name(value: object) -> str | None:
    if isinstance(value, dict):
        name = level_name(value.get("name"))
        url = value.get("url")
        if url is None:
            return name
        require(isinstance(url, str))
        parts = url.split("/")
        if len(parts) != 5 or parts[:3] != ["", "Game", "Maps"] or parts[3] != parts[4]:
            raise MapError
        path_name = level_name(parts[3])
        if name and name != path_name:
            raise MapError
        return path_name
    if value is None:
        return None
    if not isinstance(value, str):
        raise MapError
    name = value.strip().casefold()
    return name if name not in ("", "unknown", "unknown map") else None


def _clock(time_ms: int) -> int:
    require(unsigned(time_ms, 2**32), "invalid clock")
    return time_ms


def _xy(x, y, z=0) -> tuple | None:
    # The map is two-dimensional, but a malformed height invalidates the sample.
    if (type(x) in _NUMERIC and abs(x) <= _MAX_COORDINATE
            and type(y) in _NUMERIC and abs(y) <= _MAX_COORDINATE
            and type(z) in _NUMERIC and abs(z) <= _MAX_COORDINATE):
        return x, y
    return None


def _point(value) -> tuple | None:
    return _xy(*value) if isinstance(value, (list, tuple)) and len(value) in (2, 3) else None


def _plant(row: dict) -> list:
    coordinates = [row.get("plant_x"), row.get("plant_y")]
    if row.get("plant_z") is not None:
        coordinates.append(row["plant_z"])
    return coordinates


def spatial_input(doc: dict, report: bool) -> dict | None:
    """Compact report events to locations. A damager's origin cannot follow a different killer."""
    ident = "player_state_net_guid" if report else "actor_net_guid"
    players = [{"actor_net_guid": p[ident], "team": p.get("team")} for p in doc["players"]]
    rounds = []
    for row in doc["rounds"]:
        r = {
            key: row.get(key)
            for key in (
                "next_open_ms",
                "buy_end_ms",
                "post_round_ms",
                "attacker_team",
                "plant_ms",
                "plant_site",
                "plant_x",
                "plant_y",
                "plant_z",
            )
        }
        r["open_ms"] = next(
            (row[k] for k in ("open_ms", "reset_ms", "start_ms") if row.get(k) is not None), None
        )
        rounds.append(r)
    deaths = doc.get("deaths", [])
    if report:
        deaths = []
        for hit in doc.get("contacts", []):
            if not hit.get("fatal") or hit.get("death_ms") is None:
                continue
            k, v = hit.get("killer"), hit.get("victim")
            origin = hit.get("damage_origin") if k and k == hit.get("damager") else None
            deaths.append(
                {
                    "time_ms": hit["death_ms"],
                    "killer": {"player_state_ref": k},
                    "victim": {"player_state_ref": v},
                    "impact_location": hit.get("impact_location"),
                    "damage_origin": origin,
                    "round_status": "unplaced" if hit.get("round_number") is None else "resolved",
                }
            )
    if any(r["plant_ms"] is not None and _point(_plant(r)[:2]) for r in rounds) or any(
        _point(e.get("damage_origin")) or _point(e.get("impact_location")) for e in deaths
    ):
        return {
            "schema_version": 1,
            "map": doc.get("map"),
            "players": players,
            "rounds": rounds,
            "deaths": deaths,
        }
    return None


@service
def load_spatial(source: SpatialSource) -> Spatial:
    if isinstance(source, Spatial):
        return source
    if isinstance(source, Match):
        doc = spatial_input(source.document, source.report)
    elif isinstance(source, dict):
        doc = source
    else:
        doc = read_object(source, limit=MAX_BYTES)
    if not isinstance(doc, dict):
        raise MapError("missing spatial evidence")
    bundle = doc.get("format") == "vrfview"
    version = doc.get("version" if bundle else "schema_version")
    require((bundle or "format" not in doc) and type(version) is int and version == 1)
    return Spatial(doc)


@dataclass(frozen=True, slots=True)
class _Window:
    start_ms: int
    end_ms: int
    attack: str | None
    live_ms: int | None
    post_ms: int | None

    def matches(self, time_ms, phase, plant_ms):
        if phase is None:
            return True
        if self.post_ms is not None and time_ms >= self.post_ms:
            return phase == "post"
        if self.live_ms is None:
            return False
        if time_ms < self.live_ms:
            return phase == "buy"
        after = plant_ms is not None and time_ms >= plant_ms
        return phase == "live" or phase == ("post-plant" if after else "pre-plant")

    def role(self, team):
        if team not in TEAMS or self.attack not in TEAMS:
            return "unknown"
        return "attack" if team == self.attack else "defense"


def _windows(rounds: list[dict], viewer: bool) -> list[_Window]:
    windows: list[_Window] = []
    for i, row in enumerate(rows(rounds)):
        if viewer:
            start, stop = row["start"], row["end"]
            attack, live, post = row.get("attack"), row.get("live"), row.get("post")
        else:
            start, stop = row["open_ms"], row.get("next_open_ms")
            if stop is None:
                stop = rounds[i + 1]["open_ms"] if i + 1 < len(rounds) else 2**32
            attack, live, post = row.get("attacker_team"), row.get("buy_end_ms"), row.get("post_round_ms")
        require(_clock(start) < _clock(stop) and (not windows or windows[-1].end_ms <= start))
        if live is not None:
            require(start <= _clock(live) < stop)
        if post is not None:
            require((start if live is None else live) <= _clock(post) < stop)
        windows.append(_Window(start, stop, attack, live, post))
    return windows


def _native(doc: dict) -> Iterator[dict]:
    def actor(value):
        if value and value.get("status", "resolved") == "resolved":
            return value.get("player_state_ref")
        return None

    for r in doc["rounds"]:
        if r.get("plant_ms") is not None:
            index = r.get("plant_site")
            yield {
                "kind": "plant",
                "t": r["plant_ms"],
                "at": _plant(r),
                "site": SITES[index] if unsigned(index, 2) else "unknown",
            }
    for d in rows(doc["deaths"]):
        yield {
            "kind": "kill",
            "t": d["time_ms"],
            "p": actor(d.get("killer")),
            "target": actor(d.get("victim")),
            "ambiguous": d.get("round_status", "resolved") != "resolved",
            "origin": d.get("damage_origin"),
            "at": d.get("impact_location"),
        }


def _track(track: dict) -> Iterator[tuple]:
    player, samples = _clock(track["p"]), track["samples"]
    require(isinstance(samples, list) and len(samples) % 6 == 0)
    for key in ("gaps", "cuts"):
        require(isinstance(track.get(key, []), list))
    cuts = iter(sorted(_clock(t) for k in ("gaps", "cuts") for t in track.get(k, [])))
    boundary, previous = next(cuts, None), -1
    for offset in range(0, len(samples), 6):
        time = _clock(samples[offset])
        require(previous < time)
        previous = time
        while boundary is not None and boundary <= time:
            yield boundary, CUT, player, None
            boundary = next(cuts, None)
        yield time, SAMPLE, player, _xy(samples[offset + 1], samples[offset + 2], samples[offset + 3])
    if boundary is not None:
        yield boundary, CUT, player, None


def _timeline(doc: dict, viewer: bool) -> Iterator[tuple]:
    events = []
    for event in rows(doc["events"]) if viewer else _native(doc):
        if event["kind"] not in ORDER:
            continue
        for key in ("p", "target"):
            if event.get(key) is not None:
                _clock(event[key])
        events.append((_clock(event["t"]), ORDER[event["kind"]], event.get("p"), event))
    tracks = rows(doc.get("tracks", [])) if viewer else []
    check_limit(len(tracks) <= 1024)
    require(len({t["p"] for t in tracks}) == len(tracks))
    events.sort(key=lambda event: event[:2])
    return heapq.merge(events, *(_track(t) for t in tracks), key=lambda event: event[:2])


class _Density:
    """Count observations separately from distinct input-round presence in a cell."""

    def __init__(self, size: float):
        self.size = size
        self.located = self.unlocated = self.excluded = 0
        self.x = self.y = 0
        self.cells: dict[tuple[int, int], dict[str, int]] = {}
        self.round = None
        self.seen: dict[tuple[int, int], set[str]] = {}

    def add(self, included, point, role=None, *, presence=None):
        if not included:
            self.excluded += 1
            return
        if point is None:
            self.unlocated += 1
            return
        self.located += 1
        self.x += point[0]
        self.y += point[1]
        if role is None:
            return
        key = math.floor(point[0] / self.size), math.floor(point[1] / self.size)
        check_limit(abs(key[0]) <= MAX_AXIS and abs(key[1]) <= MAX_AXIS)
        cell = self.cells.get(key)
        if cell is None:
            check_limit(len(self.cells) < MAX_CELLS)
            cell = self.cells[key] = {"x": key[0], "y": key[1], "count": 0, "attack": 0, "defense": 0, "unknown": 0}
        if presence is not None:
            # Samples arrive in clock order. A cell counts once per input round,
            # and each role in that cell also gets one independent witness.
            if self.round != presence:
                self.round = presence
                self.seen.clear()
            roles = self.seen.get(key)
            if roles is None:
                self.seen[key] = {role}
            else:
                if role not in roles:
                    roles.add(role)
                    cell[role] += 1
                return
        cell["count"] += 1
        cell[role] += 1

    def report(self, top_k=None):
        center = [self.x / self.located, self.y / self.located] if self.located else None
        data: dict = {
            "located": self.located,
            "unlocated": self.unlocated,
            "excluded": self.excluded,
            "centroid_cm": center,
        }
        if top_k is not None:
            ordered = [self.cells[key] for key in sorted(self.cells)]
            hottest = heapq.nsmallest(top_k, ordered, key=lambda c: (-c["count"], c["x"], c["y"]))
            data.update(occupied=len(ordered), cells=ordered, hotspots=hottest)
        return data


def _accumulate(doc, index, layers, sites, side, phase):
    viewer = doc.get("format") == "vrfview"
    teams = {}
    for player in rows(doc.get("players", [])):
        pid = _clock(player["id" if viewer else "actor_net_guid"])
        require(pid not in teams)
        teams[pid] = player.get("team")
    windows = _windows(doc["rounds"], viewer)
    current, planted, opened = 0, None, False
    dead: set[int] = set()
    poses: dict[int, tuple[int, tuple[float, float]]] = {}

    def recent(pid, now):
        if pid in poses and now - poses[pid][0] <= MAX_AGE_MS:
            return poses[pid][1]
        return None

    for time, priority, actor, event in _timeline(doc, viewer):
        while current < len(windows) and windows[current].end_ms <= time:
            current, planted, opened = current + 1, None, False
            dead.clear()
            poses.clear()
        window = windows[current] if current < len(windows) and windows[current].start_ms <= time else None
        if priority in (CUT, REVIVE):
            if priority == REVIVE:
                dead.discard(actor)
            poses.pop(actor, None)
            continue
        if priority == PLANT and window and planted is None:
            planted = time
        in_phase = window is not None and window.matches(time, phase, planted)
        role = window.role(teams.get(actor)) if window else "unknown"
        if priority == SAMPLE:
            alive = bool(window) and actor not in dead
            if alive:
                poses[actor] = time, event
            layers["movement"].add(
                alive and in_phase and side in (None, role), event, role, presence=(index, current)
            )
        elif priority == PLANT:
            include = in_phase and side in (None, "attack")
            point, site = _point(event.get("at")), event.get("site")
            sites[site if site in SITES else "unknown"].add(include, point)
            layers["plants"].add(include, point, "attack")
        else:
            target = event.get("target")
            victim = window.role(teams.get(target)) if window else "unknown"
            valid = bool(window) and not event.get("ambiguous")
            first = (
                window is not None
                and valid
                and not opened
                and actor is not None
                and target is not None
                and actor != target
                and (teams.get(actor) is None or teams.get(actor) != teams.get(target))
                and (window.live_ms is None or time >= window.live_ms)
                and (window.post_ms is None or time < window.post_ms)
            )
            opened |= first
            origin = recent(actor, time) if viewer else _point(event.get("origin"))
            impact = recent(target, time) if event.get("at") is None else _point(event["at"])
            for name, opener, context, xy in (
                ("kills", "first_blood", role, origin),
                ("deaths", "first_death", victim, impact),
            ):
                include = valid and in_phase and side in (None, context)
                layers[name].add(include, xy, context)
                if first:
                    layers[opener].add(include, xy, context)
            if target is not None and window:
                dead.add(target)
                poses.pop(target, None)
    return len(windows)


@service
def map_analytics(
    source: SpatialSource | Iterable[SpatialSource],
    *,
    options: MapOptions | None = None,
    bin_cm: float = 200.0,
    side: str | None = None,
    round_phase: str | None = None,
    top_k: int = 5,
    map_name: str | None = None,
) -> MapReport:
    """Count sparse cells with optional side and phase restrictions."""
    if options is not None:
        require(
            type(options) is MapOptions
            and (bin_cm, top_k, side, round_phase, map_name) == (200, 5, None, None, None)
        )
        bin_cm, top_k = options.bin_cm, options.top_k
        side, round_phase, map_name = options.side, options.round_phase, options.map_name
    require(type(bin_cm) in (int, float) and 0.01 <= bin_cm <= 1_000_000)
    require(type(top_k) is int and 1 <= top_k <= 100)
    require(side in (None, "attack", "defense") and round_phase in (None, *PHASES))
    layers = {key: _Density(bin_cm) for key in LAYERS}
    sites = {key: _Density(bin_cm) for key in SITES}
    declared = level = level_name(map_name)
    inputs = [source] if isinstance(source, (Spatial, Match, str, os.PathLike, dict)) else source
    count = rounds = 0
    for item in inputs:
        doc = load_spatial(item).document
        observed = level_name(doc.get("map")) or declared
        if (level is not None and level != observed) or (count and level is None):
            raise MapError
        level = observed
        rounds += _accumulate(doc, count, layers, sites, side, round_phase)
        count += 1
        del doc
    require(count)
    return {
        "format": "vrfkit.map_analytics",
        "version": 1,
        "map": next((key for key in LEVELS if key.casefold() == level), None),
        "inputs": count,
        "rounds": rounds,
        "bin_cm": bin_cm,
        "side": side,
        "round_phase": round_phase,
        "layers": {name: layer.report(top_k) for name, layer in layers.items()},
        "sites": {name: site.report() for name, site in sites.items()},
    }


@service
def render_svg(report: MapReport) -> str:
    """Render six layers using common equal-axis bounds. Only measured quantities enter markup."""
    from .svg import draw

    return draw(report, LAYERS, PHASES)
