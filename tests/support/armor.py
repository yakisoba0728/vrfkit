"""Independent armor call and section builders, including regeneration echoes."""
from .combat import BASE, CALL, DAMAGE
from .evidence import Window, actor, delta, export, field, packed, ref
from .match import CACHE, PAWN, declarations, snapshot
from .observations import bits, member, net
from .targeting import UNRESOLVED, envelope

BASIC = "/Game/Gear/BasicArmorAttachedDamageSection.BasicArmorAttachedDamageSection_C"
NATIVE = "/Script/ShooterGame.AttachedDamageSectionComponent"
PLASMA = "/Game/Gear/PlasmaArmor/PlasmaArmorItem.PlasmaArmorItem_C"
LIGHT = "/Game/Gear/LightArmorItem.LightArmorItem_C"
SET = "MulticastNotifySetLife"
BIND = "MulticastSetNewDamageOwner"
RESET = "MulticastSectionLifeChange"
POOL = "ForceRegenPoolUpdate"
LIFE = "/Script/ShooterGame.DamageSectionComponent:" + SET
SECTION = "AttachedDamageSection"
OWNER = {11: ("Owner", 1022089157), 13: ("Instigator", 220456479)}
SLOTS = {
    BASIC: {2: ("bAlive", 622178691), 3: ("Life", 962760191), 5: ("LastKnownDamageOwner", 205313645)},
    NATIVE: {2: ("bAlive", 622178691)}, NATIVE + CACHE: {2: (SET, 34054743)},
    BASIC + CACHE: {0: ("MulticastClearDamageOwner", 3028079814), 1: (BIND, 3554924304), 2: (SET, 34054743)},
    NATIVE + ":" + BIND: {0: ("NewDamageOwner", 860202361)},
    LIFE: {0: ("NewLife", 483411744), 1: ("bNewAlive", 3653658445)},
    PLASMA: {**OWNER, 15: ("CurrentRegenPool", 2095197785)},
    PLASMA + CACHE: {1: (POOL, 755830517), 2: ("MulticastOnPoolDepleted", 2089776919),
                     3: ("MulticastRegenEnd", 2315597037), 4: ("MulticastRegenStart", 3631489947),
                     5: ("MulticastShieldDepleted", 3928193208)},
    PLASMA + ":" + POOL: {0: ("RegenPool", 3985044800)},
    LIGHT: OWNER, LIGHT + CACHE: {0: ("OnArmorBreak", 2036006895)},
    BASE + CACHE: {0: (CALL, 3601293819), 8: (RESET, 1280092974)},
    BASE + ":" + CALL: DAMAGE,
    BASE + ":" + RESET: {0: ("LifeChangeEvents", 785272984), 1: ("ChangedComponent", 1916404200),
                         2: ("LifeResult", 2548634715), 3: ("DeltaLife", 1295195562), 4: ("bAliveAfterChange", 68895389),
                         10: ("LifeChangeEventIndex", 4106646596)},
}
WIDTHS = {PLASMA: 21, PLASMA + CACHE: 8, LIGHT: 15, LIGHT + CACHE: 2, BASIC: 7, NATIVE: 7, BASIC + CACHE: 3,
          NATIVE + CACHE: 3, LIFE: 3, NATIVE + ":" + BIND: 2, PLASMA + ":" + POOL: 2, BASE + CACHE: 9,
          BASE + ":" + CALL: 40, BASE + ":" + RESET: 12}


def bind(kind):
    if kind == "native":
        raw = Window().put(0, 1).packed(1, 16).raw(*ref(200)).packed(0).done()
        return field(None, 100, 20, group=NATIVE + CACHE, handle=1, bits=raw, object_net_guid=22)
    if kind == "preserved":
        return field(UNRESOLVED, 100, 20, group=SECTION, handle=0xffffffff,
                     bits=envelope(1, ref(200), count=3), object_net_guid=22)
    return field(BIND + ".NewDamageOwner", 100, 20, 200, group=BASIC + CACHE, handle=1,
                 bits=ref(200), checksum=860202361, object_net_guid=22)


def set_life(stamp, value, *, native=False, omit=False):
    path = (NATIVE if native else BASIC) + CACHE
    rows = []
    if not omit:
        rows.append(field(SET + ".NewLife", stamp, 20, value, group=path, handle=2,
                          checksum=483411744, bits=packed("f", value), object_net_guid=22))
    rows.append(field(SET + ".bNewAlive", stamp, 20, True, group=path, handle=2, checksum=3653658445,
                      bits=bits(1, 1), object_net_guid=22, packet_id=stamp + int(omit)))
    return rows


def pool(stamp, value):
    return member(PLASMA, SLOTS[PLASMA], 15, 20, stamp, value, packed("d", value))


def marker(slot, stamp):
    name = SLOTS[PLASMA + CACHE][slot][0]
    return field(name, stamp, 20, group=PLASMA + CACHE, handle=slot)


def loss(stamp, life=0., change=-25., *, attached=22, reset=False, tail=(), index=1):
    fn, h, begin = (RESET, 8, 1) if reset else (CALL, 0, 11)
    values = SLOTS[BASE + ":" + fn]

    def row(k, value, raw):
        name, crc = values[k]
        return field(fn + "." + name, stamp, 8, value, group=BASE + CACHE, handle=h,
                     checksum=crc, bits=raw, object_net_guid=200)

    entries = []
    for n, (component, amount, delta_life) in enumerate([(attached, life, change), *tail]):
        payloads = (ref(component), packed("f", amount), packed("f", delta_life), bits(int(amount > 0), 1))
        entries.append((n, list(enumerate(payloads, begin))))
    rows = [] if reset else [row(0, -change, packed("f", -change))]
    return [*rows, row(begin - 1, None, delta(*entries)), row(10 if reset else 23, index, packed("i", index))]


def armor_export(root, *, kind="blueprint", cut=False, light=False, decline=10., extra=(), saved=None, sizes=None):
    item = LIGHT if light else PLASMA
    actors = [actor(20, item), actor(8, PAWN)]
    registry = [net(22, SECTION, 20), net(200, "DamageHandlerComponent", 8)]
    rows = [member(item, SLOTS[item], slot, 20, 100, 8, ref(8)) for slot in (11, 13)]
    rows.extend([member(BASIC, SLOTS[BASIC], 2, 20, 100, True, bits(1, 1), 22),
                 member(BASIC, SLOTS[BASIC], 5, 20, 100, 200, ref(200), 22), bind(kind)])
    if not light:
        rows.append(pool(130, 50.))
    rows.extend(set_life(140, 25., native=kind == "native"))
    if cut:
        rows.append(field("bAlive", 165, 20, True, group=BASIC, handle=2, checksum=1, bits=bits(1, 1), object_net_guid=22))
    rows.extend(loss(190))
    if light:
        rows.append(field("OnArmorBreak", 190, 20, group=LIGHT + CACHE, handle=0, bits=bits(0, 9)))
    else:
        rows.extend([marker(5, 190), marker(4, 212), *loss(250, 10., 0., reset=True, index=2),
                     *set_life(250, 10.), pool(250, 50. - decline), marker(3, 251)])
    if saved is None:
        saved = [member(BASIC, SLOTS[BASIC], 3, 20, 135, 21., packed("f", 21.), 22),
                 field(None, 138, 20, group=NATIVE, bits=packed("f", 11.), handle=3, object_net_guid=22)]
    tables = snapshot(SLOTS, saved, actors, registry)
    for group in tables["checkpoint_export_groups"]:
        group["declared_slots"] = (WIDTHS | (sizes or {}))[group["group_path"]]
    return export(root, fields=[*rows, *extra], actors=actors, net_guids=registry, manifest=declarations(SLOTS), **tables)
