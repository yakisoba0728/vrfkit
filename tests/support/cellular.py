"""A slow-field grid followed by a causer update, a pulse and a footstep."""
from __future__ import annotations

from .effects import GAS, GAS_LABELS, SYSTEM, gas_row
from .evidence import BUILD, actor, delta, export, field, packed, ref
from .ground import BOX
from .match import CACHE, PAWN, declarations, snapshot

SLOW = "/Game/Characters/Thorne/S0/Ability_4/Patch_Thorne_4_SlowField_Production.Patch_Thorne_4_SlowField_Production_C"
FOOT = "FXC_Thorne_4_SlowFieldFootsteps_Production_C"
PACKAGE = "/Game/Characters/Thorne/S0/Ability_4/" + FOOT[:-2]
GRID = "NetMulticastUpdateNodeGrid"
PULSE = "CallPlayerMovingInSlowField"
SHOT = "MulticastPlayOneShotEffect"
BASE = "/Script/ShooterGame.EffectManagerComponent"
PARAMS = "/Script/ShooterGame.CellularPatch:" + GRID
LAYOUT = dict(enumerate(zip(
    ("X", "Y", "X", "Y", "LowestNode", "HeighestNode", "MaxDistance", "NodeArray", "FloorZ",
     "CeilingZ", "Distance", "Normal", "bEdgePoint", "Status"),
    (2015810256, 2039689165, 1675081106, 1650608271, 640684540, 2293516150, 934544349,
     303536822, 613356914, 1009425482, 2487721383, 3801603171, 2228541529, 2922277532), strict=True)))
LAYOUT.update({15: ("bPatchIsValid", 87046630), 16: ("LineSize", 1192550726)})
ARGS = {0: ("EffectContainer", 2464220081), 1: ("WaitOnReplicationActor", 320507500), 10: ("ObjectValues", 2603685570),
        11: ("58", 1012937640), 12: ("100", 2873024973), 22: ("249", 747197698), 23: ("Translation", 2235276067),
        24: ("Scale3D", 2983776962), 27: ("StartMovementTime", 2613419017), 28: ("AllianceFilter", 2270825073)}
GROUPS = {SLOW + CACHE: {3: (GRID, 29324730), 0: (PULSE, 3422081457)}, BOX + CACHE: {1: (GRID, 29324730)},
          SLOW + ":" + PULSE: {0: ("PlayerMovingInSlowField", 2424469202)}, PARAMS: LAYOUT,
          BASE + CACHE: {1: (SHOT, 1392462116)}, BASE + ":" + SHOT: ARGS,
          "NetworkGameplayTagNodeIndex": {12: ("FXC.EffectContext", 0)}, **GAS_LABELS}
UP = (32768, 32768, 65535)
MAX_FLOAT = float.fromhex("0x1.fffffep+127")


def node(distance=0., status=3, floor=3., ceiling=10., normal=UP, edge=False):
    return [(8, packed("f", floor)), (9, packed("f", ceiling)), (10, packed("f", distance)),
            (11, packed("3H", *normal)), (12, (bytes([edge]), 1)), (13, (bytes([status]), 3))]


def grid(*, path=SLOW, valid=True, cols=2, rows=2, nodes=None, distance=None, time=10, low=3., high=10.):
    if nodes is None:
        nodes = [node(i % cols + i // cols) for i in range(cols * rows)]
    if distance is None:
        distance = cols + rows - 2
    if not valid:
        cols = rows = 1
        distance, low, high = 0, MAX_FLOAT, -MAX_FLOAT
    values = [packed("i", v) for v in [0, 0, cols - 1, rows - 1]]
    values.extend(packed("f", v) for v in [low, high, distance])
    if valid:
        values.append(delta(*enumerate(nodes)))
    pairs = [*enumerate(values), (15, (bytes([valid]), 1)), (16, packed("i", cols))]
    return [field(GRID + "." + LAYOUT[h][0], time, 8, group=path + CACHE, handle=1 if path == BOX else 3,
                  bits=bits, checksum=LAYOUT[h][1]) for h, bits in pairs]


def pulse(empty=False, **options):
    if empty:
        return field(PULSE, 30, 8, group=SLOW + CACHE, bits=(b"\0\0", 9), **options)
    return field(PULSE + ".PlayerMovingInSlowField", 30, 8, True, group=SLOW + CACHE, bits=(b"\1", 1),
                 checksum=2424469202, **options)


def shot(*, guid=17, patch=8, tag=12, clock=1., alliance=3, wait=0):
    result = []
    objects = delta((0, [(11, ref(tag)), (12, ref(patch))]))
    for key, value, bits in (
        (0, guid, ref(guid)), (1, wait, ref(wait)), (10, None, objects), (22, None, packed("3d", 0., 0., 0.)),
        (23, None, packed("3d", 0., 0., 0.)), (24, None, packed("3d", 1., 1., 1.)),
        (27, clock, packed("f", clock)), (28, alliance, (bytes([alliance]), 3)),
    ):
        label, crc = ARGS[key]
        result.append(field(SHOT + "." + label, 30, 2, value, bits=bits, checksum=crc, handle=1,
                            group=BASE + CACHE, object_net_guid=4))
    return result


def samples():
    return [dict(time_ms=t, packet_id=t, character_net_guid=2, pos_x=30., pos_y=45., pos_z=6., yaw=90.,
                 vel_x=3., vel_y=4., vel_z=0. if t == 31 else -250., timestamp=128 if t == 31 else 127)
            for t in (29, 31)]


def cellular_export(root, *, build=BUILD, fields=None, groups=GROUPS, saved=(), path=SLOW, pawn=PAWN,
                    yaw=0., movement=None, definition="Default__Debuff_Thorne_SlowField_C", **options):
    registry = [dict(net_guid=k, path=label, outer_net_guid=outer) for k, label, outer in
                ((4, "EffectManager", 2), (6, SYSTEM, 2), (13, definition, 15), (17, FOOT, 19), (19, PACKAGE, None))]
    actors = [actor(2, pawn), actor(8, path, spawn_x=0., spawn_y=0., spawn_z=3., spawn_yaw=yaw)]
    cp = snapshot(GAS_LABELS, saved, actors, registry)
    for record in cp["checkpoint_export_groups"]:
        record["declared_slots"] = 63 if record["group_path"] == GAS else 37
    if fields is None:
        fields = [*grid(path=path), gas_row(1), pulse(), *shot()]
    data = dict(manifest=dict(declarations(groups), replay_build=build), actors=actors, net_guids=registry,
                fields=fields, movement=samples() if movement is None else movement, **cp)
    return export(root, **{**data, **options})
