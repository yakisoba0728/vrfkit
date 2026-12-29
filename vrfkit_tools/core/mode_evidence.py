"""Independent build, identity and field checks shared by the two mode audits."""

from __future__ import annotations

import re
from collections import Counter, defaultdict
from collections.abc import Iterable
from dataclasses import dataclass
from enum import StrEnum
from operator import itemgetter

from .builds import BOMB_ROOT, GAME_STATES, SAMPLED_29, SWIFT_ROOT, releases
from .errors import InvalidInput
from .json_io import same_json as same
from .privacy import RELEASE_PREFIX, unsigned


class GameMode(StrEnum):
    BOMB = "Bomb"
    SWIFTPLAY = "Swiftplay"


KNOWN = tuple(m.value for m in GameMode)
STATE = dict(zip(KNOWN, GAME_STATES, strict=True))
PACKAGE = {"Bomb": BOMB_ROOT + "GameMode", "Swiftplay": SWIFT_ROOT + "GameMode"}
OBSERVED = {
    "Bomb": SAMPLED_29 - releases("13.09"),
    "Swiftplay": releases("11.06 13.01 13.02 13.04 13.05 13.09 13.10 13.11 china-13.11"),
}
STATE_SLOTS = {
    build: slots
    for slots, versions in {
        156: "11.06",
        158: "11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.03 12.04 12.05",
        161: "12.06 12.07 12.08 13.00 13.01",
        164: "12.09 12.10 12.11",
        149: "13.02",
        150: "13.04",
        154: "13.05 13.06",
        135: "13.08",
        142: "13.09 13.10 13.11 china-13.11",
    }.items()
    for build in releases(versions)
}
MODE = ("GameModeClass", 3576505449)
CANDIDATES = ("Team Deathmatch", "Deathmatch", "Skirmish", "Escalation", "Custom")
FINISH = ("score", "time", "elimination", "stage", "draw")
NEGATIVES = (
    "wrong_build",
    "neighbor_handle",
    "changed_crc",
    "wrong_receiver",
    "stale_actor",
    "array_shape",
    "omitted_value",
    "truncated_body",
)
OPS = frozenset(
    (
        "score",
        "finish",
        "warmup",
        "live",
        "clock",
        "pause",
        "reset",
        "modifiers",
        "join",
        "disconnect",
        "spawn",
        "death",
        "stage",
        "equip",
        "credit",
        "orb",
    )
)
MAX_PLAYERS = 256
MAX_WINDOWS = 65_536
_PATH = re.compile(r"/Game/(?:[A-Za-z_0-9]+/)*[A-Za-z_0-9]+")
_VERSION = re.compile(r"(?:china-)?(?:0|[1-9][0-9]*)\.[0-9]{2}")


class Refusal(InvalidInput):
    """Only a fixed reason and verified numeric enum codes may leave an audit."""

    exit_code = 1

    def __init__(self, reason: str, codes: Iterable[int] = ()) -> None:
        super().__init__(reason)
        self.reason = reason
        self.codes = tuple(sorted(set(codes)))


def ensure(condition: object, reason: str) -> None:
    if not condition:
        raise Refusal(reason)


def fields(value: object, names: str, reason: str = "shape") -> None:
    ensure(type(value) is dict and value.keys() == set(names.split()), reason)


def items(value: list, size: int | None = None, *, limit: int = MAX_WINDOWS) -> list:
    ensure(type(value) is list and len(value) <= limit, "shape")
    ensure(size is None or len(value) == size, "shape")
    return value


def number(value: int, *, minimum: int = 0, maximum: int = 0xFFFFFFFF) -> int:
    ensure(unsigned(value, min(maximum, 0xFFFFFFFF)) and value >= minimum, "number")
    return value


def require_profile(mode: str, build: str) -> tuple[str, str]:
    if isinstance(mode, GameMode):
        mode = mode.value
    ensure(type(mode) is str and type(build) is str and build in OBSERVED.get(mode, ()), "unverified_profile")
    return STATE[mode], PACKAGE[mode]


def exact_reference(raw: bytes, width: int, projected: int | None = None) -> int:
    """The identity leaf contains a single minimally encoded unsigned object reference."""
    ensure(
        type(raw) is bytes and 1 <= len(raw) <= 5 and unsigned(width) and width == len(raw) * 8, "reference"
    )
    result = 0
    for index, byte in enumerate(raw):
        last = index == len(raw) - 1
        ensure(bool(byte & 1) != last and (not last or index == 0 or byte != 0), "reference")
        result |= (byte >> 1) << (index * 7)
    ensure(
        unsigned(result) and (projected is None or (unsigned(projected) and projected == result)), "reference"
    )
    return result


def target(registry: dict[int, tuple], ref: int) -> str:
    ensure(unsigned(ref) and ref > 1 and ref % 2 == 1, "reference")
    leaf, owner = registry.get(ref, (None, None))
    ensure(unsigned(owner) and owner > 1 and owner != ref and owner % 2 == 1, "reference")
    root, parent = registry.get(owner, (None, None))
    ensure(
        isinstance(root, str)
        and parent is None
        and root.startswith("/Game/")
        and leaf == root.rpartition("/")[2] + "_C",
        "target",
    )
    return root


def _payload(record: dict) -> bytes:
    width = number(record["width"], minimum=1, maximum=65536)
    body = record["raw"]
    ensure(
        type(body) is str and len(body) == 2 * ((width + 7) // 8) and re.fullmatch("[0-9a-f]+", body), "body"
    )
    data = bytes.fromhex(body)
    ensure(width % 8 == 0 or data[-1] < (1 << (width % 8)), "padding")
    return data


def _receiver(name: str) -> str:
    ensure(type(name) is str and name.isascii() and 0 < len(name) <= 512, "receiver")
    return name


@dataclass(frozen=True, slots=True, repr=False)
class Lifetime:
    receiver: str
    channel: int
    start: int
    stop: int | None


def lifetimes(rows: list) -> dict[int, Lifetime]:
    actors = {}
    channels = defaultdict(list)
    for row in items(rows):
        actor, receiver, channel, start, stop = items(row, 5)
        number(actor, minimum=1)
        number(start)
        ensure(actor not in actors and (stop is None or number(stop) > start), "lifetime")
        actors[actor] = Lifetime(_receiver(receiver), number(channel), start, stop)
        channels[channel].append((start, stop))
    for intervals in channels.values():
        bound = 0
        for start, stop in sorted(intervals, key=itemgetter(0)):
            ensure(bound is not None and start >= bound, "lifetime")
            bound = stop
    return actors


def _resolve(row: dict, receiver: str, actors: dict[int, Lifetime]) -> None:
    life = actors.get(number(row["actor"], minimum=1))
    channel, packet = number(row["channel"]), number(row["packet"])
    if life is None or (life.receiver, life.channel) != (receiver, channel):
        raise Refusal("receiver")
    ensure(life.start <= packet and (life.stop is None or packet < life.stop), "lifetime")


def identity(row: dict, actors: dict[int, Lifetime], provenance: dict) -> None:
    fields(row, "state actor channel packet name slots handle crc width raw objects", "identity")
    state, package, declaration = items(provenance["identity"], 3)
    ensure(type(package) is str and _PATH.fullmatch(package) and type(state) is str, "identity")
    base, _, leaf = state.partition(".")
    ensure(_PATH.fullmatch(base) and leaf == base.rpartition("/")[2] + "_C", "identity")
    ensure((row["state"], row["name"]) == (state, MODE[0]), "identity")
    _resolve(row, state, actors)
    ensure(sum(life.receiver == state for life in actors.values()) == 1, "ambiguous_state")
    binding = [number(row["slots"], minimum=1), number(row["handle"]), number(row["crc"], minimum=1)]
    ensure(binding[1] < binding[0] and same(binding, declaration), "declaration")
    objects = {}
    for entry in items(row["objects"]):
        guid, path, parent = items(entry, 3)
        ensure(number(guid, minimum=1) not in objects and type(path) is str, "registry")
        objects[guid] = (path, parent)
    ensure(target(objects, exact_reference(_payload(row), row["width"])) == package, "mode_mismatch")
    mode, build = provenance["ruleset"], provenance["build"]
    if mode in KNOWN:
        ensure(
            require_profile(mode, build) == (state, package) and binding == [STATE_SLOTS[build], 14, MODE[1]],
            "unverified_profile",
        )
    else:
        ensure(state not in STATE.values() and package not in PACKAGE.values(), "mode_mismatch")


def declarations(specs: dict) -> None:
    ensure(type(specs) is dict and specs and specs.keys() <= OPS, "declaration")
    sizes: dict[str, int] = {}
    crc: dict[tuple[str, int], int] = {}
    for spec in specs.values():
        fields(spec, "receiver slots handle crc width shape codes", "declaration")
        receiver = _receiver(spec["receiver"])
        handle, size = number(spec["handle"]), number(spec["slots"], minimum=1)
        checksum = number(spec["crc"], minimum=1)
        ensure(handle < size and sizes.setdefault(receiver, size) == size, "declaration")
        ensure(crc.setdefault((receiver, handle), checksum) == checksum, "declaration")
        number(spec["width"], minimum=1, maximum=65536)
        number(spec["shape"], minimum=1)
        codes = items(spec["codes"], limit=256)
        ensure(codes and len(set(map(number, codes))) == len(codes), "code")


def window(row: dict, specs: dict, actors: dict[int, Lifetime]) -> None:
    fields(row, "op t packet actor channel handle crc width shape raw used code args delta", "window")
    operation = row["op"]
    ensure(type(operation) is str and operation in specs, "declaration")
    spec = specs[operation]
    _resolve(row, spec["receiver"], actors)
    number(row["t"])
    for key in ("handle", "crc", "width", "shape"):
        ensure(number(row[key]) == spec[key], "window")
    _payload(row)
    ensure(number(row["used"]) == spec["width"], "unexplained_bits")
    code = number(row["code"])
    if code not in spec["codes"]:
        raise Refusal("unknown_code", [code])
    items(row["args"], 2 if operation == "score" else None, limit=MAX_PLAYERS + 1)
    ensure(row["delta"] is None or unsigned(row["delta"]), "delta")


def authority(info: dict, candidate: str, role: str) -> None:
    fields(
        info,
        "source capture ruleset queue variant settings region map build unit units rules identity",
        "provenance",
    )
    ensure(info["source"] in ("observer", "official"), "provenance")
    for name in ("capture", "variant", "settings", "map"):
        number(info[name], minimum=1)
    build = info["build"]
    ensure(
        type(build) is str
        and build.startswith(RELEASE_PREFIX)
        and _VERSION.fullmatch(build[len(RELEASE_PREFIX) :]),
        "build",
    )
    expected = "china" if build.startswith(RELEASE_PREFIX + "china-") else "global"
    ensure(info["region"] == expected, "region")
    mode, rules = info["ruleset"], info["rules"]
    custom = candidate == "Custom" and role != "control"
    ensure(info["queue"] == ("custom" if custom else "standard"), "queue")
    if custom or role == "control":
        require_profile(mode, build)
    else:
        ensure(mode == candidate, "ruleset")
    roster = items(info["units"], limit=MAX_PLAYERS)
    sizes = Counter(number(n, maximum=MAX_PLAYERS - 1) for n in roster)
    unit = info["unit"]
    ensure(
        unit in ("team", "player") and len(sizes) >= 2 and sizes.keys() == set(range(len(sizes))), "roster"
    )
    ensure(unit != "player" or roster == list(range(len(roster))), "roster")
    if mode == "Skirmish":
        fields(rules, "sizes spawn loadout victory", "variant")
        ensure(
            same(rules["sizes"], [sizes[n] for n in range(len(sizes))])
            and rules["spawn"] in ("round", "respawn")
            and rules["victory"] in FINISH,
            "variant",
        )
        number(rules["loadout"], minimum=1)
        return
    ensure(unit == ("player" if mode == "Deathmatch" else "team"), "scoring_unit")
    required = {"Team Deathmatch": "limit", "Deathmatch": "limit", "Escalation": "last_stage threshold"}
    fields(rules, required.get(mode, ""), "variant")
    for value in rules.values():
        number(value, minimum=1)
