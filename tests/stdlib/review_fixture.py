"""Two artificial round intervals with a clock gap and explicit production controls."""

from __future__ import annotations

from copy import deepcopy

from vrfkit_tools import review


def core():
    manifest = {"replay_build": "sample", "quality": {"checkpoints_enabled": True}}
    return {
        "format": "vrfview",
        "version": 1,
        "map": {"name": "Example"},
        "players": [
            {"id": i, "label": f"Player {i}", "agent": None, "team": "Blue" if i <= 2 else "Red"}
            for i in (1, 2, 3)
        ],
        "rounds": [
            {"number": 1, "start": 50, "live": 100, "post": 870, "end": 1000, "winner": "Blue"},
            {"number": 2, "start": 1100, "live": 1250, "post": 1700, "end": 2000, "winner": "Red"},
        ],
        "tracks": [{"p": 2, "samples": [80, 5, 1, 0, 0, 0, 1110, -1, 0, 1, 1, 0], "cuts": [1110]}],
        "states": [{"t": 100, "p": 1, "ult": 3}, {"t": 400, "p": 1, "ult": 4}],
        "events": [
            {"t": 140, "kind": "wall", "p": 1, "end": 600},
            {"t": 500, "kind": "plant"},
            {"t": 820, "kind": "explode"},
        ],
        "provenance": {
            "source": "vrfkit",
            "projection": "enriched",
            "redacted": True,
            "build": "sample",
            "vrfkitVersion": "test",
            "manifest": manifest,
            "notes": [],
            "diagnostics": {},
            "extractors": {},
            "sampleHz": 12,
            "counts": {"rounds": 2, "kill": 0},
            "layers": {"rounds": "present", "kill": "empty"},
        },
    }


def enriched(profile=review.V1_20_BRIDGE, **data):
    bundle = core()
    bundle["review"] = {"revision": 1, **data}
    p = bundle["provenance"]
    for key in profile.families:
        value = data.get(key)
        size = 0 if value is None else 1 if key == "matchEnd" else len(value)
        p["layers"][key] = "present" if size else "empty" if key in data else "unavailable"
        p["counts"][key] = size
    if "wallPaths" in data:
        p["counts"]["wallVertices"] = sum(len(piece) for row in data["wallPaths"] for piece in row["pieces"])
    if profile == review.V1_20_BRIDGE:
        p["counts"]["spottedTargets"] = sum(len(row.get("targets", ())) for row in data.get("deathSpots", ()))
        p["counts"]["forecastPoints"] = sum(len(row["path"]) for row in data.get("forecasts", ()))
    return bundle


def complete(profile=review.V1_20_BRIDGE):
    members = {
        "wallPaths": [
            {
                "route": "screen",
                "p": 1,
                "pieces": [[[142, -0.0, 5, 2]], [[155, 1, 2, 3]]],
                "active": [{"t": 160, "end": 550}],
                "baseEvents": [0],
            }
        ],
        "gunRequests": [
            {"t": 51, "p": 2, "op": "make", "gun": "Phantom"},
            {"t": 62, "p": 2, "op": "cancel", "make": 0},
            {
                "t": 62,
                "p": 2,
                "op": "fulfill",
                "gun": "Phantom",
                "make": 0,
                "cancel": 1,
                "by": 1,
                "purchase": "exact",
            },
        ],
        "weaponDrops": [{"t": 70, "p": 1, "gun": "Phantom", "at": [1, 1, 1]}],
        "weaponPickups": [{"t": 74, "p": 2, "gun": "Phantom", "drop": 0}],
        "transfers": [{"t": 74, "from": 1, "to": 2, "gun": "Phantom", "pickup": 0, "request": 2}],
        "ultSteps": [
            {"t": 100, "p": 1, "held": 3, "acquired": 5},
            {"t": 400, "p": 1, "held": 4, "acquired": 6},
        ],
        "ultUses": [{"t": 520, "p": 1}, {"t": 520, "p": 1, "repeatOf": 0}],
        "orbPickups": [{"t": 350, "p": 1}],
        "skillLineage": [{"t": 142, "event": 0, "instigator": 2, "hops": 1}],
        "activeEffects": [{"t": 160, "end": 550, "event": 0, "signal": "screen"}],
        "transitions": [{"t": 100, "r": 1, "phase": "live"}, {"t": 840, "r": 1, "phase": "result"}],
        "votes": [
            {
                "t": 1420,
                "kind": "draw",
                "states": [{"t": 1420, "code": 1}, {"t": 1500, "code": 3}],
                "yes": 6,
                "no": 2,
                "needed": 5,
                "thresholdMet": True,
            }
        ],
        "timeouts": [{"t": 1050, "end": 1070}],
        "timerPauses": [{"t": 1060, "paused": True}],
        "matchEnd": {
            "t": 1510,
            "basis": "tiedWithoutWinner",
            "played": {"Red": 1, "Blue": 1},
            "awards": [],
            "vote": 0,
        },
        "spikeClocks": [
            {
                "t": 500,
                "event": 1,
                "samples": 5,
                "unreadable": 0,
                "increases": 0,
                "terminal": "exploded",
                "terminalAt": 820,
            }
        ],
    }
    if profile == review.V1_20_BRIDGE:
        members.update(
            deathSpots=[{"t": 1300, "caller": 2, "targets": [{"p": 3, "at": [8, 7, 6]}, {"at": [5, 4, 3]}]}],
            lastSeen=[{"t": 1320, "at": [1, -0.0, 2], "yaw": 359.9, "p": 1}],
            forecasts=[
                {
                    "t": t,
                    "object": 1,
                    "path": [
                        {"elapsedSeconds": 0, "at": [2, 3, 4]},
                        {"elapsedSeconds": 0.25, "at": [3, 4, 5]},
                    ],
                }
                for t in (1440, 1460)
            ],
            projectileRuns=[
                {"t": 1500, "object": 3, "samples": [[1500, 2, 3, 4], [1650, 4, 5, 6]]},
                {"t": 1810, "object": 4, "samples": [[1810, 2, 3, 4]]},
            ],
        )
    return enriched(profile, **members)


def independent(bundle):
    main = deepcopy(bundle)
    main["provenance"]["manifest"]["quality"]["checkpoints_enabled"] = False
    return main
