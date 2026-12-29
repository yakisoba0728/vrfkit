"""Synthetic named and anonymous map targeting calls in both known envelope widths."""
from .evidence import Window, actor, delta, export, field, packed, ref
from .effects import asset
from .match import CACHE, PAWN, STATE, declarations, observed, pair, snapshot

COMPONENT = "/Script/ShooterGame.MapTargetingStateComponent"
MAP = "MapTargetingState"
TELEPORT = "ChooseTeleportSpot_StateComponent"
ABILITY = asset("Smonk/S0/Ability_E/MapTargetSmoke/Ability_Smonk_E_MapTargetSmokeV2")
ULTIMATE = asset("Wraith/S0/Ability_X/Ability_Wraith_X_GlobalTeleport")
CURSOR = "CursorWorldLocation"
SINGLE = "MulticastRespondToValidSingleMapClick"
MULTI = "MulticastRespondToValidMapClick"
UNRESOLVED = "__vrfkit_unresolved_class_net_cache_payload__"
CLEAR = "MulticastClearClickedLocations"
CLOSE = "ClientMapClosed"
STOP = "MulticastStopClickedLocationsFXCs"
RECEIVER = asset("States/StateComponent_RangeLimited_MultiMapTargeting") + CACHE
OTHER = asset("States/ChooseMapLocationOnNavMesh_StateComponent") + CACHE
FUNCTIONS = {0: (CLOSE, 1788383080), 1: (CLEAR, 3019433521), 3: (MULTI, 963423239),
             4: (SINGLE, 3690958569), 5: (STOP, 1508343430)}
GROUPS = {RECEIVER: FUNCTIONS, OTHER: FUNCTIONS, COMPONENT + ":" + SINGLE: {0: ("ClickedLocation", 975869058)},
          COMPONENT + ":" + MULTI: {0: ("WorldLocation", 2052180909), 1: ("WorldLocation", 3965480401)},
          COMPONENT + ":" + CLEAR: {0: ("bShouldPlayFXC", 3845285)}}
POINT = (1., 2., 3.)


def owner(ms, value, guid=10):
    return field("Owner", ms, guid, value, bits=ref(value), group=ABILITY if guid == 10 else ULTIMATE)


def target(label, ms, point=POINT, group=COMPONENT + CACHE, **kwargs):
    bits = kwargs.pop("bits", packed("ddd", *point) if point else None)
    text = str(point) if point and label else None
    return {**field(label, ms, 10, text, bits=bits, group=group, handle=2, object_net_guid=12), **kwargs}


def points(*positions):
    return delta(*[(i, [(1, packed("ddd", *p))]) for i, p in enumerate(positions)])


def envelope(slot, value=None, *, count=12, extra=0):
    params = Window()
    if slot not in (0, 5):
        params.put(0, 1)
        if value is not None:
            params.packed(1, value[1]).raw(*value)
        params.packed(0)
    outer = Window()
    mask = 1
    while (slot % mask) + mask < count:
        outer.put(bool(slot & mask), 1)
        mask *= 2
    return outer.packed(params.length + extra).raw(*params.done()).done()


def recovered(slot, value=None, *, teleport=False, ms=600, **opts):
    path = TELEPORT if teleport else MAP
    actor_id = 14 if teleport else 10
    return field(UNRESOLVED, ms, actor_id, group=path, handle=0xffffffff,
                 bits=envelope(slot, value, **opts), object_net_guid=actor_id + 2)


def native():
    return [target(CURSOR, 275, group=COMPONENT), target(None, 300, group=MAP),
            target(SINGLE + ".ClickedLocation", 325), target(SINGLE + ".ClickedLocation", 325, value_str=None),
            target(MULTI + ".WorldLocation[0].WorldLocation", 350),
            target(MULTI + ".WorldLocation", 350, None, bits=points(POINT)), target(CLEAR, 450, None)]


def commands():
    return [recovered(0), recovered(1, (bytes([1]), 1)), recovered(1), recovered(5),
            recovered(3, points(POINT, (4., 5., 6.))), recovered(4, packed("ddd", *POINT), teleport=True)]


def targeting_export(root, *, rows=None, slots=12, groups=None, **changes):
    if rows is None:
        rows = [*native(), *commands()]
    people = [actor(8, PAWN), actor(6, STATE), actor(10, ABILITY), actor(14, ULTIMATE)]
    registry = [dict(net_guid=12, outer_net_guid=10, path=MAP), dict(net_guid=16, outer_net_guid=14, path=TELEPORT)]
    info = dict(declarations(groups or GROUPS), players=[dict(actor_net_guid=6, character_net_guid=8, subject="slot-0")])
    snapshots = snapshot({RECEIVER: {}, OTHER: {}}, [], [])
    for group in snapshots["checkpoint_export_groups"]:
        group["declared_slots"] = slots
    data = dict(fields=[*pair(), owner(230, 8), owner(240, 8, 14), *rows], actors=people, manifest=info,
                events=[observed("roundStarted", 100, 0)], net_guids=registry, **snapshots)
    return export(root, **{**data, **changes})
