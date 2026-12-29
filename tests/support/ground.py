"""Manually encoded simultaneous component prefixes and FastArray ground deltas."""
from __future__ import annotations

from .evidence import BUILD, Window, actor, delta, export, field, packed, ref
from .match import declarations, snapshot

CLASS = "/Script/DynamicVolume.GroundVolumeComponent"
CACHE = CLASS + "_ClassNetCache"
ROUTE = "__vrfkit_unresolved_class_net_cache_payload__"
TAIL = "__vrfkit_unparsed_rep_layout_tail__"
FIRE = "/Game/Characters/Phoenix/S0/Ability_4/Production/NewMolotov/Patch_Phoenix_MolotovFire.Patch_Phoenix_MolotovFire_C"
BOX = "/Game/Characters/Pandemic/S0/Ability_X/Patch_Pandemic_X_Circular.Patch_Pandemic_X_Circular_C"
COLUMNS = {
    1: ("bIsActive", 2967469237), 2: ("AttachParent", 4168371630), 4: ("AttachChildren", 810359350),
    5: ("AttachChildren", 204961225), 9: ("RelativeScale3D", 2597833350),
    14: ("bShouldBeAttached", 78135473), 19: ("VolumeMaxExtentShape", 3308540791),
    21: ("FinalCount", 2642881703), 24: ("253", 1175316786), 25: ("bIsActive", 518428974),
    26: ("Status", 2380676387), 27: ("ExteriorSegments", 3326329067),
    28: ("Begin", 3658211664), 29: ("End", 1988330146), 30: ("ConvexHullPoints", 3039966384),
    31: ("ConvexHullPoints", 2749781999), 32: ("ConvexHullCeilings", 3975907906),
    33: ("ConvexHullCeilings", 1547370894), 34: ("ConvexHullTravelDistances", 1031017464),
    35: ("ConvexHullTravelDistances", 1566128181), 36: ("TJunctions", 1038854951),
    37: ("X", 2123226522), 38: ("Y", 2134384775), 39: ("TravelDistance", 956522941),
    40: ("Ceiling", 1959526051), 41: ("Floor", 3454040167),
}
DECLARED = {CLASS: COLUMNS, CACHE: {0: ("FragmentInfo", 2225407835)}}


def array(slot, entries):
    return delta(*((index, [(slot, bits)]) for index, bits in enumerate(entries)))


def cell(*, step=160, status=1, code=0, x=0, active=True, points=None, distances=None, **changes):
    if points is None:
        points = [(0., 0., 5.), (step, 0., 5.), (step, step, 5.), (0., step, 5.)]
    if distances is None:
        distances = [0., 1., 2 ** 0.5, 1.]
    values = {
        24: packed("i", code), 25: (bytes([active]), 1), 26: (bytes([status]), 3),
        27: delta((0, [(28, packed("B", 1)), (29, packed("B", 2))])),
        30: array(31, [packed("3d", *point) for point in points]),
        32: array(33, [packed("f", 25.)] * len(points)),
        34: array(35, [packed("f", d) for d in distances]), 36: packed("H", 0),
        37: packed("i", x), 38: packed("i", 0), 39: packed("f", sum(distances) / len(distances)),
        40: packed("f", 25.), 41: packed("f", 5.),
    }
    values.update({int(key): value for key, value in changes.items()})
    return [(key, value) for key, value in values.items() if value is not None]


def change(*items, key=1, base=0, deletes=(), extra=0, handle=0):
    body = Window().put(1, 1).raw(packed("4i", key, base, len(deletes), len(items))[0])
    for number in deletes:
        body.put(number, 32)
    for number, members in items:
        body.put(number, 32)
        for index, (payload, width) in members:
            body.packed(index + 1, width).raw(payload, width)
        body.packed(0)
    body.put(0, extra)
    return Window().put(handle, 1).packed(body.length).raw(*body.done()).done()


def window(bits=None, *, box=False, tail=False, time=101, **options):
    row = field(TAIL if tail else ROUTE, time, 20, bits=bits or change((1, cell(step=200 if box else 160))),
                group=CLASS if box else "PatchVolume", handle=0 if tail else 0xffffffff, object_net_guid=200)
    return {**row, **options}


def prefix(*, box=False, radius=200., total=1):
    attrs = {1: (b"\x01", 1), 2: ref(202), 4: delta((0, [(5, ref(203))])),
             9: packed("3d", radius, radius, radius), 14: (b"\x01", 1), 19: ref(203), 21: packed("i", total)}
    if box:
        del attrs[9]
    rows = []
    for index, bits in attrs.items():
        name, checksum = COLUMNS[index] if box else (None, None)
        rows.append(field(name, 100, 20, bits=bits, group=CLASS if box else "PatchVolume",
                          handle=index, checksum=checksum, object_net_guid=200))
    return rows


def ground_export(root, *, box=False, fields=None, saved=(), build=BUILD, actors=None, guids=None,
                  schema=DECLARED, saved_schema=DECLARED, geometry=False, **options):
    if fields is None:
        fields = [window(box=box)]
    if geometry:
        fields = [*prefix(box=box), *fields]
    path = BOX if box else FIRE
    if actors is None:
        actors = [actor(20, path, 100, spawn_x=0., spawn_y=0., spawn_z=5., spawn_yaw=0.)]
    if guids is None:
        guids = [dict(net_guid=g, path=label, outer_net_guid=outer) for g, label, outer in
                 ((200, "GroundVolume" if box else "PatchVolume", 20), (202, "SceneRoot", 20),
                  (203, "BoxComponent_0" if box else "CapsuleComponent_0", 200))]
    checkpoint = snapshot(saved_schema, saved, [])
    return export(root, fields=fields, actors=actors, net_guids=guids, manifest=dict(declarations(schema), replay_build=build),
                  **{**checkpoint, **options})
