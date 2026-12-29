"""Compare two gameplay JSON files, vrfview bundles or match-report directories.

Indices are zero-based. Players and tracks use baseline order, aligned by
local key when available. Events and samples use serialized order. Position
tolerance applies per axis, time tolerance to viewer timestamps (inclusive).
Yaw uses shortest angular distance and, like pitch, must match exactly.

Gameplay totals exclude self and known friendly kills. Deaths use resolved
victims and assists use linked KillData observations. Scoreboard credits may differ.
Match streams compare ordered canonical JSON rows, ignoring whitespace and
object key order. Only fixed field names and public metrics leave the tool.
Exit 0 for equivalent, 1 for differences or 2 for invalid input/output.
"""
from __future__ import annotations

import argparse
import gzip
import hashlib
import json
import math
import sys
import zlib
from collections import Counter, defaultdict
from decimal import Decimal
from pathlib import Path

if __package__:
    from . import aggregate_matches as schema, atomic_io
else:
    import aggregate_matches as schema
    import atomic_io

STREAMS = ("rounds", "contacts", "trades", "signals", "scoreboard", "ultimate_events")
RECEIPT_TABLES = ("counts", "source_counts", "participant_counts", "coverage", "rejection_reasons")
KINDS = ("gameplay", "vrfview", "match-report")
MISSING = object()
COUNTERS = frozenset((*schema.G_COUNTS, *schema.REPORT_COUNTS, *schema.SOURCE_COUNTS,
                      *schema.PARTICIPANTS, *schema.COVERAGE, "block_verdict", "skipped_checkpoints",
                      "partial_rows", "decode_errors", "unknown_events", "team_reports_supported",
                      "kill_data_supported", "kill_data_parents", "plants", "defuses", "kills", "assists",
                      "movement", "states", "events", "smoke", "wall", "projectile", "projectiles"))
LABELS = ("Blue", "Red", "attacker", "defender", *schema.PLAYED, "surrendered")


def require(condition):
    if not condition:
        raise ValueError


def number(value):
    require(type(value) in (int, float) and math.isfinite(value))
    return value


def count(value):
    require(type(value) is int and value >= 0)
    return value


def difference(a, b):
    # Avoid 1.1 - 1.0 exceeding an inclusive 0.1 tolerance through rounding.
    if a == b:
        return 0
    if type(a) is int and type(b) is int:
        return b - a
    return number(float(Decimal(str(b)) - Decimal(str(a))))


def rows(doc, key):
    items = doc[key]
    require(isinstance(items, list) and all(isinstance(item, dict) for item in items))
    return items


def read_object(path):
    require(atomic_io.is_file(path))
    with path.open("rb") as source:
        if source.peek(2).startswith(b"\x1f\x8b"):
            with gzip.GzipFile(fileobj=source) as compressed:
                data = compressed.read()
        else:
            data = source.read()
    doc = atomic_io.strict_json_loads(data.decode("utf-8"))
    require(isinstance(doc, dict))
    return doc


def stream_summary(path):
    require(atomic_io.is_file(path))
    digest = hashlib.sha256()
    size = 0
    for row in atomic_io.iter_json_objects(path):
        digest.update(json.dumps(row, sort_keys=True, separators=(",", ":")).encode("ascii"))
        digest.update(b"\n")
        size += 1
    return size, digest.digest()


def load(path):
    if atomic_io.is_dir(path):
        receipt = read_object(path / "receipt.json")
        require("counts" in receipt)
        for key in RECEIPT_TABLES:
            table = receipt.get(key, {})
            require(isinstance(table, dict))
            for value in table.values():
                count(value)
        match = None
        if atomic_io.path_exists(path / "match.json"):
            match = read_object(path / "match.json")
            count(match["confirmed_played_rounds"])
            for team in rows(match, "confirmed_teams"):
                count(team["played_round_wins"])
        else:
            require(receipt["counts"].get("analysis_withheld") == 1 or receipt.get("rejection_reasons"))
        streams = {key: stream_summary(path / f"{key}.ndjson") for key in STREAMS}
        return "match-report", (receipt, match, streams)

    doc = read_object(path)
    rows(doc, "players")
    if "format" in doc:
        require(doc["format"] == "vrfview" and count(doc["version"]) > 0)
        require(isinstance(doc["provenance"], dict))
        hz = doc["provenance"].get("sampleHz", doc.get("sampleHz"))
        require(count(hz) <= 1000)
        for track in rows(doc, "tracks"):
            count(track["p"])
            validate_track(track)
        rows(doc, "events")
        return "vrfview", doc
    # The match-report summary also carries schema_version, players and rounds.
    require("confirmed_teams" not in doc and "confirmed_played_rounds" not in doc)
    require(count(doc["schema_version"]) > 0)
    if "counts" in doc:
        require(isinstance(doc["counts"], dict))
        for key in schema.G_COUNTS:
            if key in doc["counts"]:
                count(doc["counts"][key])
    for player in doc["players"]:
        for key in ("kills", "deaths", "assists"):
            if key in player:
                count(player[key])
    for row in rows(doc, "rounds"):
        for key in ("round_number", "round_ordinal", "plant_ms", "defuse_ms", "explode_ms"):
            if row.get(key) is not None:
                count(row[key])
        if "events" in row:
            rows(row, "events")
    return "gameplay", doc


def public(field, value):
    if value is MISSING:
        return "missing"
    if value is None or type(value) in (int, float, bool):
        return value
    if field.endswith((".team", ".winning_team", ".attacker_team", ".winning_role", ".result")):
        if value in LABELS:
            return value
    return "redacted"


class Diff:
    def __init__(self, position, time):
        self.position = position
        self.time = time
        self.changes = []
        self.maxima = {}

    def check(self, field, a, b, *, private=False):
        if a == b and isinstance(a, bool) == isinstance(b, bool):
            return
        item = {"field": field}
        if not private:
            item.update(baseline=public(field, a), candidate=public(field, b))
            if item["baseline"] == item["candidate"] == "redacted":
                item = {"field": field}
            if type(a) in (float, int) and type(b) in (float, int):
                item["delta"] = difference(a, b)
        self.changes.append(item)

    def fields(self, prefix, a, b, keys, *, private=False):
        for key in keys:
            self.check(prefix + key, a.get(key, MISSING), b.get(key, MISSING),
                       private=private or key.endswith(("_guid", "_ref")))

    def counters(self, prefix, a, b):
        require(isinstance(a, dict) and isinstance(b, dict))
        # Unknown names (including rejection keys) can themselves be private.
        for i, key in enumerate(sorted(a.keys() | b.keys())):
            name = key if key in COUNTERS else f"other[{i}]"
            self.check(f"{prefix}.{name}", a.get(key, MISSING), b.get(key, MISSING),
                       private=key not in COUNTERS and prefix != "receipt.rejection_reasons")

    def pairs(self, field, a, b, key=None):
        """Compare common keys without shifting every subsequent player on deletion."""
        self.check(field + ".count", len(a), len(b))
        if key is None or not all(key in row for group in (a, b) for row in group):
            for i, (left, right) in enumerate(zip(a, b)):
                yield f"{field}[{i}]", left, right
            return
        left, right = ({row[key]: row for row in group} for group in (a, b))
        require(len(left) == len(a) and len(right) == len(b))
        for i, k in enumerate(dict.fromkeys((*left, *right))):
            path = f"{field}[{i}]"
            if k in left and k in right:
                yield path, left[k], right[k]
            else:
                self.check(path + ".present", k in left, k in right)
                if field == "tracks":
                    self.check(path + ".samples.count", *(len(group[k]["samples"]) // 6 if k in group
                                                          else 0 for group in (left, right)))

    def timestamp(self, field, a, b):
        if a is None or b is None or a is MISSING or b is MISSING:
            self.check(field, a, b)
            return
        delta = abs(difference(number(a), number(b)))
        self.maximum("time_ms", delta)
        if delta > self.time:
            self.check(field, a, b)

    def maximum(self, key, delta):
        self.maxima[key] = max(delta, self.maxima.get(key, 0))


def resolved(identity):
    require(isinstance(identity, dict))
    if identity.get("status", "resolved") == "resolved":
        return identity.get("player_state_ref")


def ledger(doc):
    teams = {p.get("actor_net_guid"): p.get("team") for p in doc["players"]}
    totals = defaultdict(Counter)
    credited = set()
    groups = defaultdict(lambda: defaultdict(list))
    for key in ("deaths", "kill_data", "events", "custody"):
        if key not in doc:
            continue
        for index, row in enumerate(rows(doc, key)):
            if row.get("round_number") is not None:
                count(row["round_number"])
            if "time_ms" in row:
                count(row["time_ms"])
            groups[row.get("round_number")][key].append(row)
            if key == "deaths":
                killer, victim = resolved(row["killer"]), resolved(row["victim"])
                if victim is not None:
                    totals[victim]["deaths"] += 1
                if killer != victim and not (teams.get(killer) in ("Blue", "Red")
                                             and teams[killer] == teams.get(victim)):
                    if killer is not None:
                        totals[killer]["kills"] += 1
                    credited.add(index)
            if key == "kill_data" and row.get("matched_death") in credited:
                death = doc["deaths"][count(row["matched_death"])]
                if (death.get("observation_index", index) != index
                        or death.get("kill_data_status", "matched") != "matched"):
                    continue
                assistants = row.get("assisting_players", [])
                require(isinstance(assistants, list))
                for ref in set(assistants):
                    totals[ref]["assists"] += 1
    return totals, groups


EVENT_FIELDS = ("time_ms", "from_ms", "to_ms", "kind", "type", "round_status", "kill_data_status",
                "kill_data_candidates", "replication_lag_ms", "observation_index", "matched_death",
                "damage_taken", "damage_region", "triggered_finisher", "victim_ref", "actor_net_guid",
                "carrier_player_state_guid", "carrier_pawn_guid", "owner_net_guid", "bomb_net_guid",
                "object_net_guid", "revises", "in_hand", "holder_kind", "round_timestamp",
                "game_time_elapsed", "candidate_deaths", "damage_type_ref", "killing_equippable_class_ref",
                "t", "amount", "site", "event_row_ordinal", "round_event_row_ordinal")


def events(diff, prefix, a, b):
    for path, x, y in diff.pairs(prefix, a, b):
        diff.fields(path + ".", x, y, EVENT_FIELDS)
        diff.fields(path + ".", x, y, ("assisting_players",), private=True)
        for role in ("killer", "victim"):
            if isinstance(x.get(role), dict) and isinstance(y.get(role), dict):
                diff.fields(f"{path}.{role}.", x[role], y[role],
                            ("pawn_ref", "player_state_ref", "status", "mapping_time_ms", "actor_open_row"))
            else:
                diff.fields(path + ".", x, y, (role,), private=True)


def gameplay(diff, a, b):
    diff.fields("", a, b, ("schema_version", "replay_build", "build", "map", "map_name",
                           "spike_plants", "spike_defuses"))
    for key in ("counts", "coverage"):
        diff.counters(key, a.get(key, {}), b.get(key, {}))
    (left, first), (right, second) = ledger(a), ledger(b)
    for path, x, y in diff.pairs("players", a["players"], b["players"], "actor_net_guid"):
        diff.fields(path + ".", x, y, ("team", "kills", "deaths", "assists", "kda"))
        for key in ("kills", "deaths", "assists"):
            diff.check(f"{path}.observed.{key}", left[x.get("actor_net_guid")][key],
                       right[y.get("actor_net_guid")][key])

    # Reward names and payload words may carry opaque replay data.
    rewards = [rows(d, "rewards") if "rewards" in d else [] for d in (a, b)]
    for path, x, y in diff.pairs("rewards", *rewards):
        diff.fields(path + ".", x, y, ("first_ms", "last_ms", "instances"))
        diff.fields(path + ".", x, y, ("info_net_guid", "player_state_net_guid", "slot", "end",
                                       "reward_name", "grant_strategy", "source", "word_bits"), private=True)

    for key in ("plant", "defuse"):
        diff.check(f"spike.{key}s", *(sum(r.get(key + "_ms") is not None for r in d["rounds"])
                                     for d in (a, b)))
    for key in ("rounds", "awarded"):
        groups = [rows(doc, key) if key in doc else [] for doc in (a, b)]
        for path, x, y in diff.pairs(key, *groups):
            diff.fields(path + ".", x, y, (*schema.G_ROUND, "winner", "outcome", "plants", "defuses"))
            if key == "rounds":
                events(diff, path + ".events", x.get("events", []), y.get("events", []))
                lx, ry = x.get("round_number"), y.get("round_number")
                compare_group(diff, path, first.pop(lx, {}) if lx is not None else {},
                              second.pop(ry, {}) if ry is not None else {})
    for i, key in enumerate(dict.fromkeys((*first, *second))):
        compare_group(diff, f"unplaced[{i}]", first.get(key, {}), second.get(key, {}))


def compare_group(diff, path, a, b):
    for key in ("deaths", "kill_data", "events", "custody"):
        label = "global_events" if key == "events" else key
        events(diff, f"{path}.{label}", a.get(key, []), b.get(key, []))


def validate_track(track):
    values = track["samples"]
    require(isinstance(values, list) and len(values) % 6 == 0)
    for i, value in enumerate(values):
        if i % 6 == 0:
            count(value)
        else:
            number(value)
    for key in ("cuts", "gaps"):
        times = track.get(key, [])
        require(isinstance(times, list))
        for t in times:
            count(t)


def movement(diff, path, left, right):
    a, b = left["samples"], right["samples"]
    diff.check(path + ".samples.count", len(a) // 6, len(b) // 6)
    for key in ("cuts", "gaps"):
        for point, x, y in diff.pairs(f"{path}.{key}", left.get(key, []), right.get(key, [])):
            diff.timestamp(point, x, y)

    # Keep the worst sample for each channel, even on long divergent tracks.
    for offset, (name, metric, tolerance) in enumerate((
            ("t", "time_ms", diff.time), ("x", "coordinate_cm", diff.position),
            ("y", "coordinate_cm", diff.position), ("z", "coordinate_cm", diff.position),
            ("yaw", "yaw_deg", 0), ("pitch", "pitch_deg", 0))):
        peak, index = 0, None
        for i in range(offset, min(len(a), len(b)), 6):
            delta = abs(difference(a[i], b[i]))
            if name == "yaw":
                delta = abs(math.remainder(delta, 360))
            if delta > peak:
                peak, index = delta, i
        diff.maximum(metric, peak)
        if peak > tolerance:
            diff.changes.append({"field": f"{path}.samples[{index // 6}].{name}",
                                 "baseline": a[index], "candidate": b[index], "max_abs_delta": peak})


TIMES = ("t", "start", "end", "timeMs", "startMs", "endMs", "time_ms", "start_ms", "end_ms")


def vector_change(diff, path, left, right):
    if left is None or right is None:
        diff.check(path, left, right, private=True)
        return
    require(isinstance(left, list) and isinstance(right, list) and len(left) == len(right) == 3)
    for axis, before, after in zip("xyz", left, right, strict=True):
        delta = abs(difference(number(before), number(after)))
        diff.maximum("coordinate_cm", delta)
        if delta > diff.position:
            diff.check(f"{path}.{axis}", before, after)


def viewer_events(diff, key, a, b):
    groups = [rows(doc, key) if key in doc else [] for doc in (a, b)]
    for group in groups:
        for item in group:
            if key == "events":
                count(item["t"])
            else:
                require(any(item.get(k) is not None for k in TIMES))
            for k in TIMES:
                if item.get(k) is not None:
                    number(item[k])
    if key == "events":
        for kind in ("smoke", "wall", "projectile"):
            diff.check(f"events.{kind}.count", *(sum(e.get("kind") == kind for e in g) for g in groups))
        diff.check("events.projectileCount", *(sum(count(e.get("projectileCount", 0)) for e in g)
                                               for g in groups))
    for path, x, y in diff.pairs(key, *groups):
        diff.fields(path + ".", x, y, ("kind", "projectileCount", "amount", "taken",
                                       "lethal", "head", "wallbang", "zoomed", "active"))
        diff.fields(path + ".", x, y, ("p", "target", "caster", "credit", "site", "weapon",
                                       "hitRegion", "effectAgent"), private=True)
        for field in ("at", "vector"):
            vector_change(diff, f"{path}.{field}", x.get(field), y.get(field))
        for field, left, right in diff.pairs(path + ".extraVectors", x.get("extraVectors", []),
                                             y.get("extraVectors", [])):
            vector_change(diff, field, left, right)
        for k in TIMES:
            if k in x or k in y:
                diff.timestamp(f"{path}.{k}", x.get(k, MISSING), y.get(k, MISSING))


def vrfview(diff, a, b):
    diff.fields("", a, b, ("format", "version", "map", "sampleHz"))
    x, y = a["provenance"], b["provenance"]
    metadata = ("source", "projection", "build", "vrfkitVersion", "redacted", "sampleHz", "notes")
    tables = ("counts", "tables", "diagnostics", "layers", "manifest")
    diff.fields("provenance.", x, y, metadata)
    for key in tables:
        diff.counters("provenance." + key, x.get(key, {}), y.get(key, {}))
    extra = (x.keys() | y.keys()) - set(metadata + tables)
    diff.check("provenance.other", *({k: d[k] for k in extra if k in d} for d in (x, y)), private=True)
    for path, left, right in diff.pairs("players", a["players"], b["players"], key="id"):
        diff.fields(path + ".", left, right, ("team", "agent"))
    states = [rows(d, "states") if "states" in d else [] for d in (a, b)]
    for path, left, right in diff.pairs("states", *states):
        diff.timestamp(path + ".t", count(left["t"]), count(right["t"]))
        diff.fields(path + ".", left, right, ("p", "hp", "overheal", "regenPool", "armor", "armorType",
                                            "credits", "weapon", "magazineAmmo", "reserveAmmo", "reloading",
                                            "ult", "assists", "equippedSlot"), private=True)
    for path, left, right in diff.pairs("rounds", a.get("rounds", []), b.get("rounds", [])):
        diff.fields(path + ".", left, right, ("number", "sourceNumber", "attack", "winner", "result",
                                              "scoreAward", "hasPlayedResult"))
        diff.check(path + ".loadouts", left.get("loadouts", []), right.get("loadouts", []), private=True)
        for field in ("start", "live", "post", "end"):
            diff.timestamp(path + "." + field, left.get(field), right.get(field))
    tracks = a["tracks"], b["tracks"]
    diff.check("tracks.samples.count", *(sum(len(row["samples"]) // 6 for row in group) for group in tracks))
    for path, left, right in diff.pairs("tracks", *tracks, key="p"):
        movement(diff, path, left, right)
    for key in ("events", "smokes", "walls", "projectiles"):
        viewer_events(diff, key, a, b)


def match_report(diff, baseline, candidate):
    a, left, streams = baseline
    b, right, other = candidate
    diff.fields("receipt.", a, b, ("schema_version", "replay_build"))
    for key in RECEIPT_TABLES:
        diff.counters("receipt." + key, a.get(key, {}), b.get(key, {}))
    diff.check("match.present", left is not None, right is not None)
    if left is not None and right is not None:
        diff.fields("match.", left, right, ("confirmed_played_rounds", "score_awards", "confirmed_scores"))
        teams = left["confirmed_teams"], right["confirmed_teams"]
        for path, x, y in diff.pairs("match.confirmed_teams", *teams, key="team"):
            diff.fields(path + ".", x, y, ("team", "played_round_wins", "attack_wins", "defense_wins", "score"))
    for key in STREAMS:
        diff.check(f"streams.{key}.rows", streams[key][0], other[key][0])
        diff.check(f"streams.{key}.digest", streams[key][1], other[key][1], private=True)


def render(report, style):
    if style == "json":
        return json.dumps(report, indent=2, allow_nan=False) + "\n"
    markdown = style == "markdown"
    heading, bullet = ("# ", "- ") if markdown else ("", "  ")
    lines = [f"{heading}{report['kind']} comparison (baseline vs candidate)",
             "", "Equivalent" if report["equivalent"] else f"{len(report['differences'])} differences"]
    for key, value in report["max_deltas"].items():
        lines.append(f"{bullet}max {key} = {value}")
    for item in report["differences"]:
        field = item["field"]
        text = bullet + (f"`{field}`" if markdown else field)
        if "baseline" in item:
            text += f"  {item['baseline']} -> {item['candidate']}"
            if "delta" in item:
                text += f" (delta {item['delta']:+})"
            if "max_abs_delta" in item:
                text += f" (max absolute delta {item['max_abs_delta']})"
        else:
            text += " changed"
        lines.append(text)
    return "\n".join(lines) + "\n"


class Parser(argparse.ArgumentParser):
    def error(self, message):
        # argparse normally echoes raw arguments (including paths).
        raise ValueError


def main(argv=None):
    parser = Parser(prog="replay_diff.py", description=__doc__, allow_abbrev=False,
                    formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--kind", choices=KINDS, help="default: auto-detect both inputs")
    parser.add_argument("--format", choices=("text", "markdown", "json"), default="text")
    parser.add_argument("--output", type=Path, metavar="FILE")
    parser.add_argument("--pos-tol-cm", type=float, default=0)
    parser.add_argument("--time-tol-ms", type=float, default=0)
    error = "invalid arguments (see --help)"
    try:
        args = parser.parse_args(argv)
        require(number(args.pos_tol_cm) >= 0 and number(args.time_tol_ms) >= 0)
        error = "invalid baseline"
        kind, a = load(args.baseline)
        error = "invalid candidate"
        other, b = load(args.candidate)
        error = "incompatible formats"
        require(kind == other and args.kind in (None, kind))
        error = "invalid comparison data"
        diff = Diff(args.pos_tol_cm, args.time_tol_ms)
        {"gameplay": gameplay, "vrfview": vrfview, "match-report": match_report}[kind](diff, a, b)
        report = {"kind": kind, "equivalent": not diff.changes, "differences": diff.changes,
                  "max_deltas": diff.maxima}
        result = render(report, args.format)
        error = "could not write output"
        if args.output is not None:
            atomic_io.refuse_input_path(args.output, (args.baseline, args.candidate))
            atomic_io.atomic_write_text(args.output, result)
        else:
            sys.stdout.write(result)
        return int(bool(diff.changes))
    except (OSError, ValueError, TypeError, KeyError, AttributeError, OverflowError,
            RecursionError, EOFError, zlib.error):
        print(f"replay_diff: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
