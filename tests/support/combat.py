"""Fully declared base-damage call and an independently serialized alarm."""
from .evidence import Window, actor, delta, field, packed, ref
from .kills import PATH, SLOTS, update
from .match import CACHE, GAME, PAWN, PHASES, STATE, basic_export, observed, pair

TEAM = "/Script/ShooterGame.BombTeamComponent"
BASE = "/Script/ShooterGame.DamageableComponent"
CALL = "MulticastNotifyDamage_Base"
DAMAGE = {
    0: ("DamageTaken", 2316259323), 1: ("DamageDealt", 335244414), 2: ("bDamageKilledTarget", 1228896670),
    3: ("bAliveAfterDamage", 1964615831), 4: ("EventInstigator", 1154088297), 5: ("DamageCauser", 2455349017),
    6: ("DamageOrigin", 1801693496), 7: ("EquippableUsed", 3217918666), 8: ("DamageIconOverride", 434003909),
    9: ("DamageType", 2026678879), 10: ("LifeChangeEvents", 771135212), 11: ("ChangedComponent", 1477578271),
    12: ("LifeResult", 1537455328), 13: ("DeltaLife", 4098809706), 14: ("bAliveAfterChange", 3883502598),
    16: ("EventInstigatorPawn", 3295323353), 17: ("DamagerPlayerState", 2156436059),
    18: ("KillCreditPlayerState", 2653195176), 19: ("RegionalDamage", 1857516780), 20: ("Character", 1975676705),
    21: ("NetTimestamp", 3459000585), 22: ("RespawnNumber", 2991234449), 23: ("LifeChangeEventIndex", 3814972267),
    24: ("VictimRespawnNumber", 564281702), 25: ("bEquippableUsedZoomed", 105352998),
    26: ("bEquippableUsedInFocusMode", 4176443325), 33: ("KillsForKiller", 2119060437),
    34: ("KillsForVictim", 2146627669), 35: ("DeathAnimMontage", 106995534),
    36: ("DeathMontageEffectOverride", 1712763745), 37: ("DeathMontageEffectOverrideContext", 2397897524),
    38: ("DeathMontageEffectOverrideIsQueued", 2973509700),
}
ALARM = "SoundTheAlarm"
SIGHT = "SpottedCharactersOnDeath"
PREFIX = ALARM + "." + SIGHT
GROUPS = {
    TEAM: {2: ("241", 965928656)}, BASE + CACHE: {0: (CALL, 3601293819)}, BASE + ":" + CALL: DAMAGE,
    GAME + CACHE: {**PHASES[GAME + CACHE], 4: (ALARM, 2360888472)},
    GAME + ":" + ALARM: {0: (SIGHT, 3592556648), 1: ("SpottedCharacter_1_" + "A" * 32, 2283422916),
                          2: ("CharacterPosition_2_" + "B" * 32, 18986202), 4: ("CallingCharacter", 2073560626)},
    PATH: SLOTS,
}
REGISTRY = [dict(net_guid=k, outer_net_guid=who, path=label) for k, who, label in (
    (16, 6, "PlayerMatchStatsComponent"), (18, 14, "Damageable"), (20, 14, "HealthDamageSection"),
    (22, 6, "BombTeam"), (24, 12, "BombTeam"), (31, None, "SampleDamage"))]


def damage(ms=500, packet=502, **values):
    inputs = {0: 55.0, 1: 55.0, 2: True, 3: False, 4: 4, 5: 8, 6: "(0,0,0)", 7: 0, 8: 0, 9: 31, 11: 20,
              12: 0.0, 13: -55.0, 14: False, 16: 8, 17: 6, 18: 6, 19: 1, 20: 14, 21: 0.5, 22: 1, 23: 2, 24: 1,
              25: False, 26: False, 33: 1, 34: 0, 35: 0, 36: 0, 37: 0, 38: False}
    payloads = {}
    for h, value in inputs.items():
        value = inputs[h] = values.get(DAMAGE[h][0], value)
        if h in (0, 1, 12, 13, 21):
            payloads[h] = packed("f", value)
        elif h in (2, 3, 14, 25, 26, 38):
            payloads[h] = bytes([int(value)]), 1
        elif h in (22, 23, 24, 33, 34):
            payloads[h] = packed("i", value)
        elif h == 6:
            payloads[h] = Window().put(1, 6).put(1, 1).put(0, 3).done()
        elif h == 19:
            payloads[h] = packed("B", value)
        else:
            payloads[h] = ref(value)
    payloads[10] = delta((0, [(h, payloads[h]) for h in range(11, 15)]))
    rows = []
    for h in (*range(10), 11, 12, 13, 14, 10, *range(16, 27), *range(33, 39)):
        label, checksum = DAMAGE[h]
        if 11 <= h <= 14:
            label, checksum = "LifeChangeEvents[0]." + label, None
        rows.append(field(CALL + "." + label, ms, 14, inputs.get(h), group=BASE + CACHE, handle=0, checksum=checksum,
                          bits=payloads[h], object_net_guid=18, packet_id=packet))
    return rows


def alarm(packet=501, visible=True, target=8, ms=500, caller=14):
    def row(key, bits, value=None, checksum=None):
        return field(key, ms, 2, value, group=GAME + CACHE, handle=4, bits=bits, checksum=checksum, packet_id=packet)

    rows = []
    if visible:
        at = packed("ddd", 250, -120, 30)
        rows.extend([row(PREFIX + "[0].SpottedCharacter", ref(target), target),
                     row(PREFIX + "[0].CharacterPosition", at, "(250,-120,30)"),
                     row(PREFIX, delta((0, [(1, ref(target)), (2, at)])), checksum=3592556648)])
    return [*rows, row(ALARM + ".CallingCharacter", ref(caller), caller, 2073560626)]


def combat_export(root, *, calls=None, events=None, fields=None, **options):
    if calls is None:
        calls = [*alarm(), *damage()]
    if events is None:
        events = [observed("characterDeath", 495, 8, 14)]
    teams = [field("241", 305, state, code, group=TEAM, handle=2, checksum=965928656,
                   bits=packed("B", code), object_net_guid=component) for state, code, component in ((6, 0, 22), (12, 1, 24))]
    kill = [dict(row, packet_id=503) for row in update(500, assists=())]
    extras = [*pair(12, 14, 205), *teams, *calls, *kill] if fields is None else fields
    config = dict(actors=[actor(12, STATE), actor(14, PAWN)], fields=extras, events=events, groups=GROUPS, registry=REGISTRY)
    return basic_export(root, **{**config, **options})
