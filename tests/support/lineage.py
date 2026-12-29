"""A pair of synthetic player states, a controlled drone and a child ability."""
from .evidence import actor, export, field, ref
from .match import PAWN, STATE, declarations

DRONE = "/Game/Characters/Hunter/S0/Ability_E/Drone/Pawn_Hunter_E_Drone.Pawn_Hunter_E_Drone_C"
CHILD = "/Game/Characters/Hunter/S0/Ability_Q/GameObject_Hunter_Q_SonarBolt.GameObject_Hunter_Q_SonarBolt_C"
SLOTS = {11: ("Owner", 1022089157), 13: ("Instigator", 220456479), 14: ("PlayerState", 3964024390),
         198: ("SpawnedCharacter", 1413303948)}
PATHS = {2: STATE, 4: STATE, 6: PAWN, 8: PAWN, 10: DRONE, 12: CHILD}
BINDINGS = ((2, 198, 6), (6, 14, 2), (4, 198, 8), (8, 14, 4))
CONTROL = ((6, 11, 100), (2, 11, 100), (10, 11, 100), (10, 13, 6))
NESTED = ((12, 11, 10), (12, 13, 10))


def lineage_export(root, rows=(*BINDINGS, *CONTROL, *NESTED, (10, 14, 2)), *, override=None, extra=()):
    meta = declarations({path: SLOTS for path in PATHS.values()})
    meta["players"] = [dict(actor_net_guid=key, character_net_guid=key + 4, subject=f"slot-{key}") for key in (2, 4)]
    records = []
    for index, entry in enumerate(rows):
        guid, slot, target, *time = entry
        label, crc = SLOTS[slot]
        sample = field(label, time[0] if time else 10, guid, target, bits=ref(target), group=PATHS[guid],
                       handle=slot, checksum=crc)
        records.append({**sample, **(override or {}).get(index, {})})
    return export(root, manifest=meta, actors=[*(actor(k, v) for k, v in PATHS.items()), *extra], fields=records)
