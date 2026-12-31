"""Reveal-time observations and allowlisted public gameplay labels."""

from __future__ import annotations

from bisect import bisect_right
from typing import Any, Protocol

from ..core.privacy import allowed
from .checks import array, fields
from .models import AUTO, Bundle, Observation, Profile, PublicText
from .validation import read_review


class GameplayDocument(Protocol):
    @property
    def document(self) -> dict[str, Any]: ...


REWARDS = (
    "Kill",
    "Death",
    "SP1-K3 Inititated",
    "BombDefused",
    "GameStart",
    "OvertimeStart",
    "RoundNumStart",
    "MissingPlayer(s)",
    "PistolWinBonus",
    "WinRound",
    "LoseRound",
    "StrikeRecovery",
    "LoseSaveRoundAttacker",
    "LoseSaveRoundDefender",
)
CEREMONIES = tuple(
    name + "Ceremony_C" for name in ("Ace", "Closer", "Clutch", "Default", "Flawless", "TeamAce", "Thrifty")
)


def project_gameplay_text(match: GameplayDocument | dict[str, Any]) -> PublicText:
    """Keep unknown labels null at their original positions, including absent rewards."""
    doc = fields(getattr(match, "document", match), "rounds")
    rewards = doc.get("rewards")
    return {
        "reward_names": None
        if rewards is None
        else [allowed(fields(row).get("reward_name"), REWARDS) for row in array(rewards)],
        "ceremonies": [allowed(fields(row).get("ceremony"), CEREMONIES) for row in array(doc["rounds"])],
    }


def observations(bundle: Bundle, *, profile: Profile | str = AUTO) -> list[Observation]:
    """Return stable source ordinals with separate seek and reveal clocks, in milliseconds."""
    checked = read_review(bundle, profile=profile)
    review = checked.review
    if not review:
        return []
    rounds = bundle["rounds"]
    starts = [r["start"] for r in rounds]
    output = []

    def display(t):
        n = bisect_right(starts, t)
        if n and (t < rounds[n - 1]["end"] or n == len(rounds) and t == rounds[-1]["end"]):
            return n
        return None

    def result_clock(n, time_ms):
        post = rounds[n - 1].get("post")
        if post is None:
            if n == len(rounds):
                return None
            post = starts[n]
        return int(max(post, time_ms))

    end = review.get("matchEnd", {})
    finish = result_clock(len(rounds), end["t"]) if end else None
    for name in checked.profile.families:
        if name not in review:
            continue
        rows = (end,) if name == "matchEnd" else review[name]
        for index, row in enumerate(rows):
            if name == "votes":
                states = row["states"]
                passed = next((s["t"] for s in states if s["code"] == 3), states[-1]["t"])
                for j, state in enumerate(states):
                    t = reveal = state["t"]
                    if end.get("vote") == index and t >= passed:
                        reveal = None if finish is None else max(t, finish)
                    n = display(t)
                    output.append(Observation(name, index, j, t, reveal, n, n is not None))
                continue
            stamp = int(row["pieces"][0][0][0]) if name == "wallPaths" else row["t"]
            n = display(stamp)
            reveal = stamp
            if name == "matchEnd":
                reveal = finish
            elif name == "transitions" and row["phase"] == "result":
                reveal = result_clock(row["r"], stamp)
            elif name == "spikeClocks":
                reveal = result_clock(n, row.get("terminalAt", stamp))
            output.append(Observation(name, index, None, stamp, reveal, row.get("r", n), n is not None))
            if name == "wallPaths":
                for j, window in enumerate(row.get("active", [])):
                    t = window["t"]
                    output.append(Observation(name, index, j, t, t, display(t), True))
            elif name == "projectileRuns":
                # Forecasts are available at publication. Each measured sample reveals at its own tick.
                for j, vertex in enumerate(row["samples"]):
                    t = int(vertex[0])
                    output.append(Observation(name, index, j, t, t, display(t), True))
    return sorted(output, key=lambda obs: obs.t)
