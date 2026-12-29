"""Anonymous spatial analytics from vrfview v1 and gameplay --json.

Cells are half-open, indexed by floor(cm / bin_cm). Movement counters and
centroids describe observed samples. Movement cell counts give distinct
input-rounds, once overall and once for each side present. Never interpolate.
Kill origins use the latest same-life pose up to 250 ms old. Deaths prefer
kill.at (impact location), falling back to the victim's recent pose. Plants
use only explicit objective coordinates. Opening duels are the earliest
identified non-self kills outside buy and post, excluding known teammates.
Ties keep source order. These choices precede side and phase filtering.

Phases are [start, live), [live, post), [post, end). Pre/post-plant subdivide
live play at the first plant (inclusive in post-plant). Gameplay v1 lacks map
identity, tracks and kill coordinates. Use --map to declare a common level
when pooling files without map metadata. Known map conflicts always fail.
Inputs count separately, even when the same document is supplied twice.
"""
from __future__ import annotations

import argparse
import gzip
import heapq
import io
import json
import math
import sys
import zlib
from contextlib import redirect_stderr
from dataclasses import dataclass, field
from pathlib import Path

if __package__:
    from . import atomic_io
else:
    import atomic_io


MAX_BYTES = 256 << 20  # per decompressed input
MAX_CELLS = 32768  # occupied cells per layer, never allocate the bounding rectangle
MAX_AXIS = 1_000_000
MAX_AGE_MS = 250
PHASES = ("buy", "live", "post", "pre-plant", "post-plant")
LAYERS = {
    "kills": "Kill origins", "deaths": "Death locations", "plants": "Spike plants",
    "first_blood": "First blood", "first_death": "First death", "movement": "Rounds present",
}
SITES = ("A", "B", "C", "unknown")
LEVELS = ("Ascent", "Bonsai", "Canyon", "Duality", "Foxtrot", "Infinity", "Jam",
          "Juliett", "Pitt", "Plummet", "Port", "Rook", "Triad")
PALETTE = ("#482878", "#3e4989", "#31688e", "#26828e", "#1f9e89", "#35b779", "#90d743", "#fde725")


def require(condition):
    if not condition:
        raise ValueError("invalid data or limit exceeded")


def unique(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs))
    return obj


def load(path):
    require(atomic_io.is_file(path))
    opener = gzip.open if path.suffix.lower() == ".gz" else open
    with opener(path, "rb") as stream:
        raw = stream.read(MAX_BYTES + 1)
    require(len(raw) <= MAX_BYTES)
    # Quarantine nonfinite JSON numbers at point level.
    return json.loads(raw.decode("utf-8"), object_pairs_hook=unique)


class MapError(ValueError):
    """Unconfirmed or inconsistent level."""


def level_name(value):
    if isinstance(value, dict):
        name = level_name(value.get("name"))
        url = value.get("url")
        if url is None:
            return name
        require(isinstance(url, str))
        parts = url.split("/")
        if len(parts) != 5 or parts[:3] != ["", "Game", "Maps"] or parts[3] != parts[4]:
            raise MapError()
        level = level_name(parts[-1])
        if name and name != level:
            raise MapError()
        return level
    if value is None:
        return None
    require(isinstance(value, str))
    key = value.strip().casefold()
    return None if key in ("", "unknown", "unknown map") else key


def clock(value):
    require(type(value) is int and 0 <= value <= 2**32)
    return value


def point(value):
    if not isinstance(value, (list, tuple)) or len(value) not in (2, 3):
        return None
    if not all(type(n) in (int, float) and abs(n) <= 2**53 - 1 for n in value):
        return None
    return value[0], value[1]


@dataclass
class Summary:
    located: int = 0
    unlocated: int = 0
    excluded: int = 0
    x: float = 0
    y: float = 0

    def observe(self, included, xy):
        if not included:
            self.excluded += 1
        elif xy is None:
            self.unlocated += 1
        else:
            self.located += 1
            self.x += xy[0]
            self.y += xy[1]

    def report(self):
        centroid = [self.x / self.located, self.y / self.located] if self.located else None
        return dict(located=self.located, unlocated=self.unlocated, excluded=self.excluded,
                    centroid_cm=centroid)


@dataclass
class Layer(Summary):
    cells: dict = field(default_factory=dict)
    last_round: dict = field(default_factory=dict)

    def add(self, included, xy, side, size, presence_round=None):
        self.observe(included, xy)
        if not included or xy is None:
            return
        x, y = key = tuple(math.floor(n / size) for n in xy)
        require(max(abs(x), abs(y)) <= MAX_AXIS)
        if key not in self.cells:
            require(len(self.cells) < MAX_CELLS)
            self.cells[key] = dict(x=x, y=y, count=0, attack=0, defense=0, unknown=0)
        cell = self.cells[key]
        for metric in ("count", side):
            if presence_round is not None:
                if self.last_round.get((key, metric)) == presence_round:
                    continue
                self.last_round[key, metric] = presence_round
            cell[metric] += 1

    def export(self, top_k):
        rows = [self.cells[k] for k in sorted(self.cells)]
        hot = heapq.nsmallest(top_k, rows, key=lambda c: (-c["count"], c["x"], c["y"]))
        return dict(**self.report(), occupied=len(rows), cells=rows, hotspots=hot)


@dataclass
class Round:
    start: int
    end: int
    attack: str | None
    live: int | None
    post: int | None
    plant: int | None = None
    opened: bool = False

    def matches(self, t, phase):
        if phase is None:
            return True
        if self.post is not None and t >= self.post:
            return phase == "post"
        if self.live is None:
            return False
        if t < self.live:
            return phase == "buy"
        planted = self.plant is not None and t >= self.plant
        return phase in ("live", "post-plant" if planted else "pre-plant")

    def side(self, team):
        if team not in ("Blue", "Red") or self.attack not in ("Blue", "Red"):
            return "unknown"
        return "attack" if team == self.attack else "defense"


def gameplay_actor(identity):
    if identity and identity.get("status", "resolved") == "resolved":
        return identity.get("player_state_ref")
    return None


def gameplay_events(doc):
    for row in doc["rounds"]:
        if row.get("plant_ms") is not None:
            index = row.get("plant_site")
            site = SITES[index] if type(index) is int and 0 <= index < 3 else "unknown"
            coords = [row.get("plant_x"), row.get("plant_y")]
            if row.get("plant_z") is not None:
                coords.append(row["plant_z"])
            yield dict(kind="plant", t=row["plant_ms"], at=coords, site=site)
    for row in doc["deaths"]:
        yield dict(kind="kill", t=row["time_ms"], p=gameplay_actor(row.get("killer")),
                   target=gameplay_actor(row.get("victim")),
                   at=row.get("impact_location"), origin=row.get("damage_origin"),
                   ambiguous=row.get("round_status", "resolved") != "resolved")


def spatial_input(doc, report):
    """Keep only round boundaries, teams and events for subsequent pooling.

    Report coordinates describe fatal damage origins and impacts, never
    inferred player poses. Do not assign someone else's damage to a killer.
    """
    key = "player_state_net_guid" if report else "actor_net_guid"
    players = [dict(actor_net_guid=p[key], team=p.get("team")) for p in doc["players"]]
    fields = ("open_ms", "next_open_ms", "buy_end_ms", "post_round_ms", "attacker_team",
              "plant_ms", "plant_site", "plant_x", "plant_y", "plant_z")
    rounds = []
    for row in doc["rounds"]:
        r = {name: row.get(name) for name in fields}
        if r["open_ms"] is None:
            r["open_ms"] = row.get("reset_ms") if row.get("reset_ms") is not None else row.get("start_ms")
        rounds.append(r)
    deaths = doc.get("deaths", [])
    if report:
        deaths = []
        for hit in doc.get("contacts", []):
            if not hit.get("fatal") or hit.get("death_ms") is None:
                continue
            killer = hit.get("killer")
            origin = hit.get("damage_origin") if killer and hit.get("damager") == killer else None
            deaths.append(dict(time_ms=hit["death_ms"], damage_origin=origin,
                               impact_location=hit.get("impact_location"),
                               killer=dict(player_state_ref=killer),
                               victim=dict(player_state_ref=hit.get("victim")),
                               round_status="resolved" if hit.get("round_number") is not None else "unplaced"))
    if not (any(r["plant_ms"] is not None and point([r["plant_x"], r["plant_y"]]) for r in rounds)
            or any(point(d.get("damage_origin")) or point(d.get("impact_location")) for d in deaths)):
        return None
    return dict(schema_version=1, map=doc.get("map"), rounds=rounds, players=players, deaths=deaths)


def rounds_for(rows, bundle):
    require(isinstance(rows, list))
    rounds = []
    for i, row in enumerate(rows):
        if bundle:
            r = Round(clock(row["start"]), clock(row["end"]), row.get("attack"),
                      row.get("live"), row.get("post"))
        else:
            end = row.get("next_open_ms")
            if end is None:
                end = rows[i + 1]["open_ms"] if i + 1 < len(rows) else 2**32
            r = Round(clock(row["open_ms"]), clock(end), row.get("attacker_team"),
                      row.get("buy_end_ms"), row.get("post_round_ms"))
        require(r.start < r.end and (not rounds or rounds[-1].end <= r.start))
        if r.live is not None:
            require(r.start <= clock(r.live) < r.end)
        if r.post is not None:
            require((r.live or r.start) <= clock(r.post) < r.end)
        rounds.append(r)
    return rounds


# Within a timestamp invalidate stale poses, apply revives, mark plant phase,
# then read positions before retiring the victim. Preserve source order for ties.
CUT, REVIVE, PLANT, SAMPLE, KILL = range(5)
ORDER = {"revive": REVIVE, "plant": PLANT, "kill": KILL}


def track_stream(track):
    p = clock(track["p"])
    samples = track["samples"]
    require(isinstance(samples, list) and len(samples) % 6 == 0)
    boundaries = sorted(clock(t) for key in ("cuts", "gaps") for t in track.get(key, []))
    previous = -1
    cuts = iter(boundaries)
    boundary = next(cuts, None)
    for i in range(0, len(samples), 6):
        t = clock(samples[i])
        require(t > previous)
        previous = t
        while boundary is not None and boundary <= t:
            yield boundary, CUT, p, None
            boundary = next(cuts, None)
        yield t, SAMPLE, p, point(samples[i + 1:i + 4])
    if boundary is not None:
        yield boundary, CUT, p, None


def timeline(doc, bundle):
    require(isinstance(doc["events" if bundle else "deaths"], list))
    events = doc["events"] if bundle else gameplay_events(doc)
    rows = []
    for event in events:
        kind = event["kind"]
        if kind in ORDER:
            for key in ("p", "target"):
                if event.get(key) is not None:
                    clock(event[key])
            rows.append((clock(event["t"]), ORDER[kind], event.get("p"), event))
    tracks = doc.get("tracks", []) if bundle else []
    require(isinstance(tracks, list) and len(tracks) <= 1024)
    require(len({track["p"] for track in tracks}) == len(tracks))
    streams = (track_stream(track) for track in tracks)
    return heapq.merge(sorted(rows, key=lambda e: e[:2]), *streams, key=lambda e: e[:2])


def recent(poses, pid, t):
    if pid in poses and t - poses[pid][0] <= MAX_AGE_MS:
        return poses[pid][1]
    return None


def accumulate(doc, layers, sites, index, size, side, phase):
    bundle = doc.get("format") == "vrfview"
    version = doc["version"] if bundle else doc["schema_version"]
    require(type(version) is int and version == 1 and (bundle or "format" not in doc))
    teams = {}
    players = doc.get("players", [])
    require(isinstance(players, list))
    for player in players:
        pid = clock(player["id" if bundle else "actor_net_guid"])
        require(pid not in teams)
        teams[pid] = player.get("team")
    rounds = rounds_for(doc["rounds"], bundle)
    active = 0
    dead = set()
    poses = {}
    for t, order, p, event in timeline(doc, bundle):
        while active < len(rounds) and t >= rounds[active].end:
            active += 1
            dead.clear()
            poses.clear()
        r = rounds[active] if active < len(rounds) and t >= rounds[active].start else None
        if order in (CUT, REVIVE):
            if order == REVIVE:
                dead.discard(p)
            poses.pop(p, None)
            continue
        if order == PLANT and r and r.plant is None:
            r.plant = t
        in_phase = r is not None and r.matches(t, phase)
        role = r.side(teams.get(p)) if r else "unknown"
        if order == SAMPLE:
            alive = r is not None and p not in dead
            if alive:
                poses[p] = (t, event)
            layers["movement"].add(alive and in_phase and side in (None, role),
                                   event, role, size, (index, active))
            continue
        if order == PLANT:
            site = event.get("site")
            included = in_phase and side in (None, "attack")
            at = point(event.get("at"))
            sites[site if site in SITES else "unknown"].observe(included, at)
            layers["plants"].add(included, at, "attack", size)
            continue
        target = event.get("target")
        victim = r.side(teams.get(target)) if r else "unknown"
        valid = r is not None and not event.get("ambiguous")
        opening = (valid and not r.opened and p is not None and target is not None
                   and p != target and (teams.get(p) is None or teams.get(p) != teams.get(target))
                   and (r.live is None or t >= r.live) and (r.post is None or t < r.post))
        if opening:
            r.opened = True
        origin = recent(poses, p, t) if bundle else point(event.get("origin"))
        death = point(event["at"]) if event.get("at") is not None else recent(poses, target, t)
        for name, first, actor_side, xy in (
                ("kills", "first_blood", role, origin), ("deaths", "first_death", victim, death)):
            included = valid and in_phase and side in (None, actor_side)
            layers[name].add(included, xy, actor_side, size)
            if opening:
                layers[first].add(included, xy, actor_side, size)
        if target is not None and r:
            dead.add(target)
            poses.pop(target, None)
    return len(rounds)


def analyze(documents, *, bin_cm=200.0, side=None, round_phase=None, top_k=5, map_name=None):
    require(type(bin_cm) in (int, float) and 0.01 <= bin_cm <= 1_000_000)
    require(type(top_k) is int and 1 <= top_k <= 100)
    require(side in (None, "attack", "defense") and round_phase in (None, *PHASES))
    layers = {name: Layer() for name in LAYERS}
    sites = {name: Summary() for name in SITES}
    declared = level_name(map_name)
    level = declared
    matches = rounds = 0
    for doc in documents:
        require(isinstance(doc, dict))
        observed = level_name(doc.get("map")) or declared
        if (level and observed != level) or (matches and not level):
            raise MapError()
        level = observed
        rounds += accumulate(doc, layers, sites, matches, bin_cm, side, round_phase)
        matches += 1
        del doc  # Release the decoded tracks before loading the next document.
    require(matches)
    return dict(format="vrfkit.map_analytics", version=1,
                map=next((n for n in LEVELS if n.casefold() == level), None),
                inputs=matches, rounds=rounds, bin_cm=bin_cm, side=side, round_phase=round_phase,
                layers={name: layer.export(top_k) for name, layer in layers.items()},
                sites={name: site.report() for name, site in sites.items()})


def render_svg(report):
    """Six panels share equal-axis world bounds (+Y up) and independent peaks."""
    layers = report["layers"]
    cells = [c for layer in layers.values() for c in layer["cells"]]
    x0 = min((c["x"] for c in cells), default=0)
    y1 = max((c["y"] for c in cells), default=0)
    width = max((c["x"] for c in cells), default=0) - x0 + 1
    height = y1 - min((c["y"] for c in cells), default=0) + 1
    unit = min(304 / width, 250 / height, 32)

    def position(grid_x, grid_y):
        x = 176 - width * unit / 2 + (grid_x - x0) * unit
        y = 182 - height * unit / 2 + (y1 + 1 - grid_y) * unit
        return x, y

    lines = [
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1120 850" '
        'font-family="sans-serif" font-size="13" fill="#d6e3ed">',
        '<title>Spatial densities and round coverage</title>',
        '<rect width="1120" height="850" fill="#090f19"/>',
        '<text x="24" y="39" font-size="24" font-weight="bold">Spatial heatmaps</text>',
        f'<text x="24" y="65">{report["rounds"]} rounds / {report["bin_cm"]:g} cm cells / '
        f'{report["side"] or "both sides"} / {report["round_phase"] or "all phases"}</text>',
        '<text x="649" y="38">Low</text><text x="970" y="38">Panel peak</text>',
        '<circle cx="687" cy="60" r="6" stroke="#fff" fill="none"/>',
        '<text x="702" y="65">Top cells</text><text x="970" y="65">+X right / +Y up</text>',
        '<path d="M795 60h12 M801 54v12" stroke="#ffac96" stroke-width="2"/>',
        '<text x="815" y="65">Opening centroid</text>',
    ]
    for i, color in enumerate(PALETTE):
        lines.append(f'<rect x="{691 + 33*i}" y="25" width="33" height="14" fill="{color}"/>')
    for i, (name, title) in enumerate(LAYERS.items()):
        layer = layers[name]
        peak = max((c["count"] for c in layer["cells"]), default=0)
        lines.extend([
            f'<g transform="translate({16 + i % 3 * 368} {87 + i // 3 * 378})">',
            '<rect width="352" height="362" rx="12" fill="#121e2d"/>',
            f'<text x="18" y="31" font-size="18" font-weight="bold">{title}</text>',
            f'<text x="333" y="30" text-anchor="end">Peak {peak}</text>',
            '<rect x="14" y="47" width="324" height="270" rx="5" fill="#09121e"/>',
            f'<text x="18" y="344">{layer["located"]} located / {layer["unlocated"]} unlocated'
            f' / {layer["excluded"]} excluded</text>',
        ])
        if not peak:
            lines.append('<text x="176" y="182" text-anchor="middle">No located observations</text>')
        for c in layer["cells"]:
            x, y = position(c["x"], c["y"] + 1)
            color = PALETTE[(c["count"] * len(PALETTE) - 1) // peak]
            lines.append(f'<rect x="{x:.5f}" y="{y:.5f}" width="{unit:.5f}" height="{unit:.5f}" '
                         f'fill="{color}"><title>{c["count"]}</title></rect>')
        for c in layer["hotspots"]:
            x, y = position(c["x"] + 0.5, c["y"] + 0.5)
            lines.append(f'<circle cx="{x:.4f}" cy="{y:.4f}" '
                         f'r="{max(4, unit * 0.68):.3f}" stroke="#fff" fill="none"/>')
        if name in ("first_blood", "first_death") and layer["centroid_cm"]:
            cx, cy = layer["centroid_cm"]
            px, py = position(cx / report["bin_cm"], cy / report["bin_cm"])
            lines.append(f'<path transform="translate({px:.4f} {py:.4f})" '
                         'd="M-7 0h14 M0 -7v14" stroke="#ffac96" stroke-width="2"/>')
        lines.append('</g>')
    return "\n".join(lines + ["</svg>", ""])


class PrivateParser(argparse.ArgumentParser):
    def error(self, message):
        self.exit(2, "Invalid arguments. See --help for usage.\n")


def publish(args, report):
    svg = render_svg(report) if args.format != "json" else None
    out = args.output
    if out is None:
        if svg is None:
            print(json.dumps(report, allow_nan=False))
        else:
            sys.stdout.write(svg)
        return
    atomic_io.refuse_input_path(out, args.inputs)
    # Suppress path-bearing cleanup/rollback warnings from atomic_io.
    with redirect_stderr(io.StringIO()):
        if args.format == "both":
            base = out.with_suffix("") if out.suffix.lower() in (".svg", ".json") else out
            first, second = (base.with_name(base.name + ext) for ext in (".json", ".svg"))
            for target in (first, second):
                atomic_io.refuse_input_path(target, args.inputs)
            with atomic_io.staged_pair(first, second) as (a, b):
                atomic_io.atomic_write_json(a, report, allow_nan=False)
                atomic_io.atomic_write_text(b, svg)
        elif svg is None:
            atomic_io.atomic_write_json(out, report, allow_nan=False)
        else:
            atomic_io.atomic_write_text(out, svg)


def main(argv=None):
    parser = PrivateParser(prog="map_analytics", description=__doc__, allow_abbrev=False,
                           formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("inputs", nargs="+", type=Path, help="JSON or gzip JSON documents")
    parser.add_argument("--bin-cm", type=float, default=200.0, help="cell size 0.01 to 1000000 cm (default 200)")
    parser.add_argument("--top-k", type=int, default=5, help="hotspots per layer (1 to 100)")
    parser.add_argument("--side", choices=("attack", "defense"))
    parser.add_argument("--round-phase", choices=PHASES)
    parser.add_argument("--map", dest="map_name", help="declare the level for unnamed inputs")
    parser.add_argument("--format", choices=("json", "svg", "both"), default="json")
    parser.add_argument("--output", type=Path, help="default stdout, required stem for both (.json and .svg)")
    args = parser.parse_args(argv)
    if args.format == "both" and args.output is None:
        parser.error("missing output")
    try:
        report = analyze(map(load, args.inputs), bin_cm=args.bin_cm, top_k=args.top_k,
                         side=args.side, round_phase=args.round_phase, map_name=args.map_name)
        publish(args, report)
    except MapError:
        print("Map mismatch or missing common map declaration.", file=sys.stderr)
        return 1
    except (OSError, EOFError, zlib.error, TypeError, KeyError, ValueError, AttributeError,
            OverflowError, RecursionError):
        print("Invalid input, resource limit or output failure.", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
