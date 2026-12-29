"""Synthetic paired wall, trap, and continuous-effect state followed by a stop RPC."""
from .evidence import Window, actor, delta, export, field, packed, ref
from .match import CACHE, declarations


def asset(path):
    return f"/Game/Characters/{path}.{path.rsplit('/', 1)[1]}_C"


SCREEN = asset("Pandemic/S0/Ability_E/GameObject_Pandemic_E_SmokeScreenManager")
CLOUD = asset("Pandemic/S0/Ability_4/GameObject_Pandemic_4_SmokeZone")
ACTIVATE = asset("States/ActivatableActorComponent")
BOT = asset("Killjoy/S0/Ability_Q/Pawn_Killjoy_Q_StealthAlarmbot")
VENOM = "/Game/Characters/Pandemic/S0/Ability_4/FXC_Pandemic_GRN_Activate_and_Loop"
SERVER = b"DedicatedServerWorldSourceID\0"
BASE = "/Script/ShooterGame.EffectManagerComponent"
STOP = "MulticastStopContinuousEffect"
ROOT = "ServerActiveEffects"
CMD = "Multicast Destroy Smoke"
REGISTRY = [dict(net_guid=guid, path=name, outer_net_guid=parent) for guid, name, parent in (
    (4, "ActivatableActorComponent", 2), (12, "EffectManager", 10),
    (101, "FXC_Pandemic_GRN_Activate_and_Loop_C", 103), (103, VENOM, None))]
GROUPS = {
    SCREEN: {22: ("WallActivated", 1405358241)}, ACTIVATE: {2: ("IsActivated", 1939830999)},
    BOT: {61: ("IsBurrowed", 2671071791), 62: ("IsArmed", 3166326863)},
    CLOUD + CACHE: {0: (CMD, 4019404296)},
    BASE: {2: (ROOT, 3301618856), 3: ("EffectID", 1129645208), 4: ("SourceID", 1889256837),
           5: ("bLocalEffect", 188844999), 6: ("bTransient", 1050480628), 7: ("EffectType", 3979845188),
           8: ("WaitOnReplicationActor", 379828422), 29: ("249", 4117640325), 30: ("Translation", 2319708401),
           31: ("Scale3D", 1718874636), 32: ("Socket", 1606293411), 33: ("StartTimeStamp", 3801979459),
           34: ("AllianceFilter", 4140995033)},
    BASE + CACHE: {2: (STOP, 3464519559)},
    BASE + ":" + STOP: {0: ("EffectID", 2340855891), 1: ("SourceID", 3091751246), 2: ("bLocalEffect", 3706366729),
                       3: ("bTransient", 2114604817), 5: ("StopEffectType", 2591136279)},
}


def toggle(path, slot, enabled, ms, **options):
    name, crc = GROUPS[path][slot]
    guid = 8 if path == BOT else 2
    obj = 4 if path == ACTIVATE else None
    return {**field(name, ms, guid, enabled, group=path, handle=slot, checksum=crc,
                    bits=(bytes([enabled]), 1), object_net_guid=obj), **options}


def screen(ms, enabled):
    return [toggle(SCREEN, 22, enabled, ms), toggle(ACTIVATE, 2, enabled, ms)]


def source_name():
    return Window().put(0, 1).put(len(SERVER), 32).raw(SERVER).put(0, 32).done()


def opening(ms=300):
    values = {3: packed("q", 999), 4: source_name(), 5: (b"\0", 1), 6: (b"\0", 1), 7: ref(101), 8: ref(0),
              29: packed("ddd", 0, 0, 0), 30: packed("ddd", 0, 0, 0), 31: packed("ddd", 1, 1, 1),
              32: (b"\1\0", 9), 33: packed("f", 0.25), 34: (b"\x03", 3)}
    rows = [field(ROOT + "[0]." + GROUPS[BASE][h][0], ms, 10, bits=bits, group=BASE, handle=h, object_net_guid=12)
            for h, bits in values.items()]
    rows.append(field(ROOT, ms, 10, group=BASE, handle=2, object_net_guid=12, checksum=3301618856,
                      bits=delta((0, list(values.items())))))
    return rows


def stopped(ms=450):
    result = [field(CMD, ms, 10, group=CLOUD + CACHE)]
    for h, bits in ((0, packed("q", 999)), (1, source_name()), (2, (b"\0", 1)), (3, (b"\0", 1)), (5, (b"\1", 2))):
        name, crc = GROUPS[BASE + ":" + STOP][h]
        result.append(field(STOP + "." + name, ms, 10, group=BASE + CACHE, handle=2, checksum=crc, bits=bits,
                            object_net_guid=12))
    return result


def phase_export(root, *, rows=None, people=None, **changes):
    if rows is None:
        rows = [*screen(100, True), *screen(160, False), toggle(BOT, 61, True, 190),
                toggle(BOT, 61, False, 230), *opening(), *stopped()]
    if people is None:
        people = [actor(2, SCREEN), actor(8, BOT), actor(10, CLOUD)]
    return export(root, **{**dict(fields=rows, actors=people, manifest=declarations(GROUPS), net_guids=REGISTRY), **changes})


GAS = "/Script/ShooterGame.AresAbilitySystemComponent"
SYSTEM = "AbilitiesAndBuffsComponent"
GAS_LABELS = {
    GAS: {26: ("Def", 570893483), 27: ("ModifiedAttributes", 3258848653), 33: ("Duration", 1438116795),
          34: ("Period", 3375425322), 35: ("ChanceToApplyToTarget", 1101390352), 36: ("DynamicGrantedTags", 1991420379),
          37: ("DynamicAssetTags", 4037501619), 38: ("Modifiers", 2195913871), 41: ("StackCount", 4254687405),
          42: ("GrantedAbilitySpecs", 2733838550), 45: ("EffectContext", 176308257), 46: ("Level", 2278404425),
          47: ("PredictionKey", 547449980), 48: ("GrantedAbilityHandles", 3806340731),
          51: ("StartServerWorldTime", 3431521511)},
    GAS + CACHE: {1: ("ActiveGameplayEffects", 1607966964)},
}


def gas_row(index, *, definition=13, start=0.0, base=None, deletion=False, **options):
    data = Window().put(1, 1).put(index, 32).put(index - 1 if base is None else base, 32)
    data.put(deletion, 32).put(not deletion, 32).put(99, 32)
    if not deletion:
        flags = Window().put(3, 9).put(3, 7).packed(4, 8).put(3, 2).put(9, 32).packed(10).done()
        cells = {26: ref(definition), 27: delta(), 33: packed("f", 1.5), 34: packed("f", 0),
                 35: packed("f", 1), 36: (b"\1", 1), 37: (b"\1", 1), 38: delta(), 41: packed("i", 2),
                 42: packed("H", 0), 45: flags, 46: packed("f", 7), 47: (b"\0", 2), 48: packed("H", 0),
                 51: packed("f", start)}
        for h, (raw, width) in cells.items():
            data.packed(h + 1, width).raw(raw, width)
        data.packed(0)
    return {**field("_cnc_h1", index * 20, 2, group=SYSTEM, handle=1, bits=data.done(), object_net_guid=6), **options}


def gas_export(root, rows, slots=37):
    from .match import PAWN, snapshot

    saved = snapshot(GAS_LABELS, [], [])
    for item, count in zip(saved["checkpoint_export_groups"], (63, slots)):
        item["declared_slots"] = count
    guids = [dict(net_guid=6, path=SYSTEM, outer_net_guid=2), dict(net_guid=13, path="Effect", outer_net_guid=15)]
    return export(root, manifest=declarations(GAS_LABELS), net_guids=guids, fields=rows, actors=[actor(2, PAWN)], **saved)


TIMER = "/Script/ShooterGame.SyncedTimerComponent"
TRAP = "/Script/ShooterGame.TrapComponent"
PROGRAMS = {
    TIMER + CACHE: {0: ("MulticastSetNetExpireTime", 3142790753), 1: ("MulticastSetTimerDuration", 223095281),
                    2: ("MulticastStopTimer", 3257744030)},
    TIMER + ":MulticastSetNetExpireTime": {0: ("NewNetExpireTime", 1476346269)},
    TIMER + ":MulticastSetTimerDuration": {0: ("NewDuration", 4069010149)},
    TRAP: {2: ("AuthCurrentState", 419838340)},
    TRAP + CACHE: {0: ("MulticastTransitionToState", 1108685700)},
    TRAP + ":MulticastTransitionToState": {0: ("NewState", 1194457553)},
}


def timer(name, obj, slot, seconds, ms=10):
    body = Window()
    if slot != 2:
        body.put(0, 1)
        if seconds is not None:
            body.packed(1, 32).raw(*packed("f", seconds))
        body.packed(0)
    data = Window().put(slot, 1 if slot == 1 else 2).packed(body.length).raw(*body.done())
    return field("__vrfkit_unresolved_class_net_cache_payload__", ms, 2, handle=0xffffffff,
                 group=name, bits=data.done(), object_net_guid=obj)


def trap_rows():
    return [field("MulticastTransitionToState.NewState", 30, 4, 2, group=TRAP + CACHE,
                  bits=(b"\2", 3), object_net_guid=8, checksum=1194457553),
            field("AuthCurrentState", 30, 4, 2, group=TRAP, bits=(b"\2", 3), object_net_guid=8,
                  handle=2, checksum=419838340)]


def programs_export(root, *, corrupt=None, traps=None):
    people = [actor(2, asset("Wushu/S0/Ability_4/GameObject_Wushu_4_SmokeZone"), time=10),
              actor(4, asset("Nox/S0/Ability_4/GameObject_Nox_BarbedWire"))]
    rows = []
    registry = [dict(net_guid=8, path="Trap", outer_net_guid=4)]
    for j, name in enumerate(["ExpandTimer", "ActiveTimer", "EndTelegraph", "ContractTimer", "DestroyTimer"]):
        obj = 10 + 2 * j
        registry.append(dict(net_guid=obj, path=name, outer_net_guid=2))
        rows.extend([timer(name, obj, 1, 0.5 if j else None), timer(name, obj, 0, j + 1)])
    rows.append(timer("ContractTimer", 16, 2, None, 20))
    if corrupt is not None:
        rows[corrupt]["value_i64"] = 5
    rows.extend(trap_rows() if traps is None else traps)
    return export(root, actors=people, manifest=declarations(PROGRAMS), fields=rows, net_guids=registry)
