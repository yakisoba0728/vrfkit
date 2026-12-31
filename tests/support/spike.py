"""BombEvents and TimedBomb encoded independently of the state machine."""
from .evidence import actor, export, field, packed, ref
from .match import CACHE, GAME, PAWN, STATE, declarations, observed, pair

BOMB = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C"
BASE = "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C"
SITE = "/Game/GameModes/Bomb/BombDestination.BombDestination_C" + CACHE
BEEP = "MulticastBeep"
TIMER = "TimeRemainingToExplode"
TICK = "BombTickState"
ROUTES = {
    "BombDefuseStartRPC": (4, 1686851053, [("Defuser", 1324040165)]),
    "BombDefuseStopRPC": (5, 3965614756, []),
    "BombDefusedRPC": (2, 1471924892, [("DefusingCharacter", 2403630779)]),
    "BombDefuseCheckpointReachedRPC": (1, 1958841084, [("Defuser", 1324040165), ("CheckpointNumber", 4019761052),
                                                       ("Progress", 1974666688)]),
    "BombPlantStartRPC": (12, 4239199107, [("Planter", 3204108415), ("PlantSite", 2721616182)]),
    "BombPlantCancelRPC": (9, 2895353423, [("PlantSite", 2721616182)]),
    "BombPlantedRPC": (10, 3683940085, [("PlantLocation", 2873175244), ("BombPlanter", 2737763130),
                                       ("PlantSite", 2721616182)]),
    "BombExplodedRPC": (7, 945187375, [("PlantSite", 2721616182)]),
}
GROUPS = {
    BASE + CACHE: {h: (name, crc) for name, (h, crc, _) in ROUTES.items()},
    **{BASE + ":" + name: dict(enumerate(args)) for name, (_, _, args) in ROUTES.items() if args},
    BOMB: {15: (TIMER, 513457490), 16: ("PlantedAtSite", 1767712565), 17: ("BombHasBeenDefused", 3575627530),
           18: ("BombDefuseState", 1734112453), 19: ("CurrentDefuser", 199454979), 20: ("DefuseProgress", 195753536),
           22: ("CurrentDefuseSection", 899085191), 23: ("BombInitializeComplete", 10)},
    BOMB + CACHE: {1: (BEEP, 3522596993)},
    "/Game/GameModes/Bomb/PlantedBomb.PlantedBomb_C:MulticastBeep": {0: (TICK, 1266963872)},
}
POSITION = ("(8,9,10)", packed("ddd", 8, 9, 10))


def rpc(name, ms, *values, **changes):
    fn = "Bomb" + name + "RPC"
    h, _, args = ROUTES[fn]
    def one(label, bits=None, value=None, crc=None):
        row = field(label, ms, 2, value, group=BASE + CACHE, handle=h, object_net_guid=10, checksum=crc, bits=bits)
        return {**row, **changes}
    if not values:
        return [one(fn, (bytes(2), 9) if args else None)]
    rows = []
    for i, (value, bits) in enumerate(values):
        member, crc = args[i]
        rows.append(one(fn + "." + member, bits, value, crc))
    return rows


def prop(h, ms, value, **changes):
    key, crc = GROUPS[BOMB][h]
    if h in (17, 23):
        bits = bytes([value]), 1
    elif h in (16, 18):
        bits = bytes([value]), 2
    elif h == 19:
        bits = ref(value)
    else:
        bits = packed("i" if h == 22 else "d", value)
    return {**field(key, ms, 12, value, group=BOMB, bits=bits, handle=h, checksum=crc), **changes}


def beep(ms, code=None):
    label = BEEP if code is None else BEEP + "." + TICK
    bits = (bytes(2), 9) if code is None else (bytes([code]), 3)
    return field(label, ms, 12, code, bits=bits, group=BOMB + CACHE, handle=1,
                 checksum=1266963872 if code is not None else None)


def plant(guid=8):
    who = guid, ref(guid)
    return [*rpc("PlantStart", 300, who), *rpc("Planted", 600, POSITION, who),
            field("MulticastActivateBombSiteEffects.BombLocation", 600, 101, POSITION[0], group=SITE, bits=POSITION[1]),
            prop(23, 600, True), prop(15, 600, 21.)]


def defuse(guid=8):
    who = guid, ref(guid)
    return [beep(610), prop(15, 700, 20.), beep(710, 1), prop(15, 750, 19.),
            *rpc("DefuseStart", 800, who), prop(19, 800, guid), prop(18, 800, 1),
            prop(20, 900, 3.5), *rpc("DefuseCheckpointReached", 900, who, (1, packed("i", 1)), (3.5, packed("d", 3.5))),
            prop(22, 900, 1), *rpc("Defused", 1000, who), *rpc("DefuseStop", 1000),
            prop(18, 1000, 2), prop(20, 1000, 7.), prop(22, 1000, 2), prop(17, 1000, True)]


def spike_export(root, *, rows=None, close=1200, extra=(), **changes):
    registry = [dict(net_guid=10, outer_net_guid=2, path="Comp_BombEvents"), dict(net_guid=101, path="BombDestination_A")]
    people = [actor(2, GAME), actor(6, STATE), actor(8, PAWN), actor(12, BOMB, time=600), *extra]
    if close:
        people.append(actor(12, BOMB, close, "close"))
    fields = [*pair(), *(rows if rows is not None else [*plant(), *defuse()])]
    info = dict(declarations(GROUPS), players=[dict(actor_net_guid=6, character_net_guid=8, subject="slot-0")])
    data = dict(fields=fields, actors=people, events=[observed("roundStarted", 100, 0)], net_guids=registry, manifest=info)
    return export(root, **{**data, **changes})
