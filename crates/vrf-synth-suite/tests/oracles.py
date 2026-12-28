"""Hand-authored facts and integer clock math. This module never runs a consumer."""

from __future__ import annotations

import json
import math
from copy import deepcopy
from pathlib import Path


def decode(data):
    """Require UTF-8, unique object keys and finite numeric values."""

    def unique(items):
        record = dict(items)
        if len(record) != len(items):
            raise ValueError("duplicate JSON field")
        return record

    def finite(number):
        value = float(number)
        if not math.isfinite(value):
            raise ValueError("nonfinite JSON number")
        return value

    if isinstance(data, bytes):
        data = data.decode("utf8")
    return json.loads(data, object_pairs_hook=unique, parse_float=finite, parse_constant=finite)


FACTS = decode(Path(__file__).with_name("expectations.json").read_text(encoding="utf8"))
CASES = {
    name: dict(zip(FACTS["columns"], values, strict=True))
    for name, values in FACTS["cases"].items()
}
CONTROLS = FACTS["rejected_commands"]
CHECKS = set()


def equal(a, b):
    # A bool or a missing key is never a number, including the value zero.
    if type(a) in (float, int) and type(b) in (float, int):
        return a == b
    if type(a) is not type(b):
        return False
    if isinstance(a, dict):
        return a.keys() == b.keys() and all(equal(a[k], b[k]) for k in a)
    if isinstance(a, (list, tuple)):
        return len(a) == len(b) and all(equal(x, y) for x, y in zip(a, b))
    return a == b


def change(value):
    """Change one leaf, preserving cardinality wherever possible."""
    if isinstance(value, dict) and value:
        key = next(iter(value))
        return {**value, key: change(value[key])}
    if isinstance(value, list) and value:
        return [change(value[0]), *value[1:]]
    if isinstance(value, tuple) and value:
        return (change(value[0]), *value[1:])
    if isinstance(value, bool):
        return not value
    if value is None:
        return 0
    if isinstance(value, str):
        return value + "!"
    if isinstance(value, (int, float)):
        return value + 1
    return None


def check(label, actual, expected, *, at=()):
    """Require the fact, then run the same validator on a one-fact mutation."""
    if not equal(actual, expected):
        # Payloads, paths and refs must stay out of CI logs.
        raise AssertionError(f"{label} disagrees with the authored facts")
    altered = deepcopy(actual)
    if at:
        node = altered
        for key in at[:-1]:
            node = node[key]
        node[at[-1]] = change(node[at[-1]])
    else:
        altered = change(altered)
    if equal(altered, expected):
        raise AssertionError(f"{label} accepted its mutation")
    CHECKS.add(label)


def rounds(case):
    """Observed number, reset, start, live, post, side, winner and result."""
    for i in range(CASES[case]["played"]):
        reset, live, post = 1000, 2000, 11000
        side, winner, reason = "Red", "Blue", "time_expired"
        if case == "s3":
            reset, live, post = [(1000, 2000, 58000), (59000, 60000, 69000)][i]
            if i == 0:
                reason = "defuse"
        if case in ("s4", "switch-tie"):
            reset = 1000 + 5000 * i
            live, post = reset + 1000, reset + 4000
            if case == "switch-tie" and i:
                post = 11000
            if i:
                side, winner = "Blue", "Red"
            elif case == "s4":
                winner, reason = "Red", "elimination"
        if case in ("s7", "swift-cn", "overtime"):
            reset = 1000 + 2000 * i
            live, post = reset + 500, reset + 1500
            blue = i >= 4 if case != "overtime" else (12 <= i < 24 or i >= 24 and i % 2 == 1)
            if blue:
                side, winner = "Blue", "Red"
        if case == "award":
            reason = "surrendered"
        yield [i, reset, reset + 125, live, post, side, winner, reason]


ROUND_KEYS = (
    "round_number",
    "reset_ms",
    "start_ms",
    "buy_end_ms",
    "post_round_ms",
    "attacker_team",
    "winning_team",
    "result",
)


def round_table(case, source, table):
    # The compact report projection drops the reset column. NDJSON keeps it.
    keys = [k for k in ROUND_KEYS if source != "report" or k != "reset_ms"]
    expected = [[row[ROUND_KEYS.index(k)] for k in keys] for row in rounds(case)]
    check(
        case + "/" + source + "/rounds",
        [[r[k] for k in keys] for r in table],
        expected,
        at=(0, keys.index("winning_team")),
    )


def gameplay(case, doc):
    f = CASES[case]
    round_table(case, "G", doc["rounds"])
    branch = "china-13.11" if case == "swift-cn" else "13.11"
    check(case + "/G/branch", doc["replay_build"], "++Ares-Core+release-" + branch)
    coverage = doc["coverage"]
    check(
        case + "/G/transport",
        [coverage[k] for k in ("block_verdict", "skipped_checkpoints", "decode_errors")],
        ["passed", f["checkpoints"], 0],
    )
    check(
        case + "/G/ledger",
        [doc["counts"][k] for k in ("players", "played", "awarded", "deaths", "matched")],
        [f["roster"], f["played"], int(case == "award"), f["deaths"], f["matched"]],
    )
    check(
        case + "/G/bodies",
        [[p["actor_net_guid"], p["team"], p["character_net_guids"]] for p in doc["players"]],
        [
            [
                20 + 2 * i,
                "Red" if i < f["roster"] // 2 else "Blue",
                [40, 60] if case == "s1" and not i else [40 + 2 * i] if i < f["active"] else [],
            ]
            for i in range(f["roster"])
        ],
    )
    if case == "reuse":
        check(
            "reuse/G/ambiguity",
            [e["kill_data_status"] for e in doc["deaths"]],
            ["ambiguous"] * 2 + ["no_candidate"] * 5,
        )
    if case in ("duel", "lag", "s2"):
        if case == "s2":
            matches = ["no_candidate"] * 5 + ["matched"] * 3 + ["no_candidate"] * 2 + ["ambiguous"]
        else:
            matches = ["matched"] * 2 + ["no_candidate"] * (f["deaths"] - 2)
        check(case + "/G/kill-lag", [e["kill_data_status"] for e in doc["deaths"]], matches)
    if case == "s3":
        check(
            "s3/G/plant",
            [
                doc["rounds"][0][k]
                for k in (
                    "plant_ms",
                    "plant_custody_index",
                    "plant_attempts",
                    "defuse_taps",
                    "defuse_ms",
                    "defuser_guid",
                    "defuse_reached_half",
                )
            ],
            [48000, 3, 2, 2, 57500, 42, True],
        )
    if case == "s4":
        check(
            "s4/G/rewards",
            [
                [
                    r[k]
                    for k in (
                        "reward_name",
                        "player_state_net_guid",
                        "first_ms",
                        "instances",
                        "word_bits",
                        "end",
                    )
                ]
                for r in doc["rewards"]
            ],
            [["WinRound", 20, 4800, 1, [0, 3000, 0, 0, 0, 0, 0, 0, 0], "truncated"]],
            at=(0, 4, 1),
        )
    if case == "overtime":
        check(
            "overtime/G/echo",
            [doc["counts"][k] for k in ("repeated_named_rpcs", "unstarted_final_rounds")],
            [1, 1],
        )


def motion(doc, hz):
    first = FACTS["motion"]
    for p, key in enumerate(("first", "second")):
        track = doc["tracks"][p]
        # Only the unremarkable 6510 sample is inside a retained bin and
        # not adjacent to a discontinuity or a boundary.
        expected = [
            v
            for t, x, z in first[key]
            if not (hz and t == 6510)
            for v in (t, x, 100, z, 0 if t == 2500 else 90, 0)
        ]
        check(f"s1/{hz}/{key}", track["samples"], expected, at=(1,))
    for key in ("cuts", "gaps"):
        check(f"s1/{hz}/{key}", doc["tracks"][0][key], first[key])
    check(f"s1/{hz}/events", [[e["t"], e["kind"], e["p"]] for e in doc["events"]], first["events"])
    check(f"s1/{hz}/end", doc["rounds"][0]["end"], 12001)


def viewer(case, hz, doc):
    f, source = CASES[case], f"{case}/N{hz}"
    provenance = doc["provenance"]
    check(
        source + "/identity",
        [doc["format"], doc["version"], provenance["redacted"], provenance["sampleHz"]],
        ["vrfview", 1, True, hz],
    )
    check(
        source + "/players",
        [[p["id"], p["label"]] for p in doc["players"]],
        [[i, f"Player {i}"] for i in range(1, f["roster"] + 1)],
    )
    check(source + "/tracks", [r["p"] for r in doc["tracks"]], list(range(1, f["active"] + 1)))
    check(
        source + "/rounds",
        [
            [
                r[k]
                for k in (
                    "sourceNumber",
                    "start",
                    "live",
                    "post",
                    "attack",
                    "winner",
                    "result",
                    "hasPlayedResult",
                    "scoreAward",
                )
            ]
            for r in doc["rounds"]
        ],
        [
            [i, a, b, c, x, y, z, case != "award", case == "award"]
            for i, a, _, b, c, x, y, z in rounds(case)
        ],
    )
    events = doc["events"]

    def select(kind, *keys):
        return [[e.get(k) for k in keys] for e in events if e["kind"] == kind]

    if case == "s1":
        motion(doc, hz)
    if case == "rival-armor":
        check(
            source + "/withheld",
            [[r["t"], r["armor"]] for r in doc["states"] if "armor" in r],
            [[1300, None], [1400, None]],
            at=(0, 1),
        )
        check(
            source + "/shield-conflict",
            [
                provenance["layers"]["armor"],
                provenance["layers"]["regenPool"],
                provenance["diagnostics"]["invalidShield"],
                [s for s in doc["states"] if "regenPool" in s],
            ],
            ["unavailable", "unavailable", 9, []],
        )
    if case in ("rays", "sparse-ray"):
        sparse = case == "sparse-ray"
        check(
            source + "/shot",
            select(
                "shot",
                "t",
                "p",
                "at",
                "projectileCount",
                "vector",
                "extraVectors",
                "ammo",
                "weapon",
            ),
            [[3000, 1, [10, 100, 150], 2, [1, 0, 0], [[0, -1, 0]], 24, "Vandal"]],
            at=(0, 5, 0, 1),
        )
        check(
            source + "/ray-profile",
            [
                provenance["layers"]["shot"],
                provenance["diagnostics"]["projectiles"],
                provenance["diagnostics"].get("refusedLocationPlay", 0),
            ],
            ["partial" if sparse else "present", 2, int(sparse)],
        )
    if case == "reuse":
        check(
            source + "/lethal",
            select("kill", "t", "p", "target"),
            [
                [3000, 1, 4],
                [3020, 1, 4],
                [4000, 5, 5],
                *[[t, 2, 6] for t in (5000, 6000, 7000, 8000)],
            ],
        )
        check(
            source + "/hits",
            select("damage", "t", "p", "target"),
            [[3040, 1, 4], [4000, 5, 5], *[[t, 2, 6] for t in (5100, 6101, 6900, 7899)]],
        )
        check(
            source + "/position-window",
            [e["t"] for e in events if e["kind"] == "kill" and "at" in e],
            [4000, 5000, 7000],
            at=(2,),
        )
        check(
            source + "/withheld",
            [
                provenance["diagnostics"][key]
                for key in ("ambiguousKillDamage", "unmatchedKillDamage")
            ],
            [2, 4],
        )
    if case in ("s2", "duel", "lag"):
        killers = FACTS["killers"] if case == "s2" else [1] * f["deaths"]
        check(
            source + "/damage-clocks",
            [e["t"] for e in events if e["kind"] == "damage"],
            FACTS["hit_times"][: 12 if case == "s2" else f["deaths"]],
        )
        check(
            source + "/kill-credits",
            select("kill", "t", "p", "target"),
            [[FACTS["kill_times"][i], p, FACTS["victims"][i]] for i, p in enumerate(killers)],
            at=(0, 1),
        )
        if case == "s2":
            check(
                source + "/unique-hit",
                [e["t"] for e in events if e["kind"] == "kill" and "at" in e],
                [8000, 8500, 9500],
            )
    if case == "s3":
        carry = select("carry", "t", "end", "p")
        check(source + "/carry", carry, FACTS["carry"], at=(2, 2))
        check(source + "/attempts", select("planting", "t", "p"), [[45000, 2], [47000, 1]])
        check(
            source + "/progress",
            select("progress", "t", "section", "seconds"),
            FACTS["progress"],
            at=(1, 1),
        )
        check(source + "/defusing", select("defusing", "t", "active", "p"), FACTS["defuse"])
        check(source + "/terminal", select("defuse", "t", "p"), [[57500, 2]])
        check(
            source + "/carry-cuts",
            [doc["tracks"][0]["cuts"], doc["tracks"][1]["gaps"]],
            [[43500], [44200]],
        )
        for t, holders in [(44100, [2]), (44099, [1]), (45000, []), (44101, [2]), (44099, [1])]:
            check(f"{source}/seek/{t}", [p for lo, hi, p in carry if lo <= t < hi], holders)
    if case == "s4":
        for key, wanted in FACTS["gear"].items():
            check(
                source + "/" + key,
                [[r["t"], r["p"], r[key]] for r in doc["states"] if key in r],
                wanted,
                at=(0, 2),
            )
        check(
            source + "/armor-coverage",
            [provenance["layers"][k] for k in ("armor", "regenPool")],
            ["partial", "partial"],
        )
    if case == "s5":
        check(
            source + "/casts",
            select("ability", "t", "p", "slot", "at"),
            FACTS["casts"],
            at=(1, 3, 0),
        )
        check(
            source + "/blinds",
            select("blind", "t", "end", "effectAgent", "target"),
            FACTS["blinds"],
        )
        check(
            source + "/availability",
            [provenance["layers"][key] for key in ("patch", "ground", "wall", "smoke")],
            ["unavailable"] * 4,
        )
    if case in ("s7", "swift-cn"):
        check(source + "/switch", select("switch", "t"), [[8750]])
        check(source + "/reset", doc["tracks"][0].get("cuts"), [1800])
        check(
            source + "/revive",
            select("revive", "t", "p", "caster"),
            [[2600, 2, 1]] if case == "s7" else [],
        )
        check(
            source + "/unknown",
            provenance["diagnostics"].get("unknownRevive", 0),
            int(case == "swift-cn"),
        )
    if case == "overtime":
        check(
            source + "/overtime",
            select("switch", "t"),
            [[750 + 2000 * i] for i in [12, *range(24, 40)]],
        )
    if case == "switch-tie":
        check(source + "/tied-switch", select("switch", "t"), [[6125]])
    if case == "s6":
        check(
            source + "/main-money",
            [[r["p"], r["t"], r["credits"]] for r in doc["states"] if "credits" in r],
            [[1, 1500, 800]],
        )
    if case in ("s8", "award", "short-handed"):
        check(source + "/no-phantom-events", events, [])
