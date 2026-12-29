"""Closed Review v1 vocabulary and detached results."""

from __future__ import annotations

from dataclasses import dataclass, field
from enum import StrEnum
from typing import Any, TypedDict

from ..core.errors import InvalidInput

MAX_SAFE = (1 << 53) - 1
MAX_RECORDS = 65_536
MAX_SAMPLES = 262_144
MAX_PIECE = 8_192
MAX_GAP_MS = 150
FAMILIES = (
    "wallPaths",
    "gunRequests",
    "weaponDrops",
    "weaponPickups",
    "transfers",
    "ultSteps",
    "ultUses",
    "orbPickups",
    "skillLineage",
    "activeEffects",
    "transitions",
    "votes",
    "timeouts",
    "timerPauses",
    "matchEnd",
    "spikeClocks",
)
SPATIAL = ("deathSpots", "lastSeen", "forecasts", "projectileRuns")
NESTED = {"wallPaths": "wallVertices", "deathSpots": "spottedTargets", "forecasts": "forecastPoints"}
LOSSES = ("Rejected", "Unsupported", "Conflict", "Ambiguous", "NoLink")
DIAGNOSTICS = {f"review_{key}_{reason}": key for key in FAMILIES + SPATIAL for reason in LOSSES}
LAYERS = ("empty", "present", "partial", "unavailable")
EFFECTS = frozenset(["ability", "blind", "smoke", "ground", "trap", "wall", "patch", "cells", "ultimate"])
EVENTS = EFFECTS.union(
    [
        "kill",
        "revive",
        "damage",
        "shot",
        "carry",
        "drop",
        "planting",
        "plant",
        "fuse",
        "progress",
        "defusing",
        "defuse",
        "explode",
        "switch",
    ]
)
CORE_KEYS = EVENTS.union(
    [
        "players",
        "rounds",
        "teams",
        "movement",
        "respawnPoses",
        "loadouts",
        "identifiedDeaths",
        "summon",
        "mapCursor",
        "mapClicks",
        "actorMotion",
        "credits",
        "hp",
        "overheal",
        "temporary",
        "armor",
        "armorType",
        "regenPool",
        "weapon",
        "equippedSlot",
        "magazineAmmo",
        "reserveAmmo",
        "reloading",
        "ult",
        "ultReady",
        "assists",
    ]
)


class Profile(StrEnum):
    AUTO = "AUTO"
    V1_16 = "V1_16"
    V1_20_BRIDGE = "V1_20_BRIDGE"

    @property
    def families(self) -> tuple[str, ...]:
        if self is Profile.AUTO:
            return ()
        return FAMILIES + (SPATIAL if self is Profile.V1_20_BRIDGE else ())


AUTO = Profile.AUTO
V1_16 = Profile.V1_16
V1_20_BRIDGE = Profile.V1_20_BRIDGE


class Mode(StrEnum):
    STRICT = "strict"
    INSPECT = "inspect"


class Invalid(InvalidInput):
    """Only fixed validation reasons and known family names are safe to display."""

    exit_code = 1
    public_message = "review validation failed"

    def __init__(self, reason: str = "invalid", family: str | None = None):
        self.reason = reason
        self.family = family
        super().__init__(reason if family is None else f"{family} {reason}")


class PublicText(TypedDict):
    reward_names: list[str | None] | None
    ceremonies: list[str | None]


class Bundle(TypedDict, total=False):
    format: str
    version: int
    map: dict[str, Any]
    rounds: list[dict[str, Any]]
    players: list[dict[str, Any]]
    tracks: list[dict[str, Any]]
    events: list[dict[str, Any]]
    states: list[dict[str, Any]]
    provenance: dict[str, Any]
    review: dict[str, Any]


@dataclass(frozen=True, slots=True)
class Coverage:
    family: str
    layer: str | None
    count: int | None


@dataclass(frozen=True, slots=True)
class ReviewResult:
    review: dict[str, Any] | None = field(repr=False)
    warnings: tuple[tuple[str | None, str], ...]
    records: int = 0
    samples: int = 0
    profile: Profile = AUTO
    coverage: tuple[Coverage, ...] = ()
    quarantined: tuple[str, ...] = ()


@dataclass(frozen=True, slots=True)
class Observation:
    family: str
    index: int
    child: int | None
    t: int
    reveal: int | None
    display_round: int | None
    seekable: bool
