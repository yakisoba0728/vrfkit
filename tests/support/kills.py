"""Serialized KillData, projected leaves, and independently clocked death events."""
from .evidence import Window, actor, delta, field, packed, ref
from .match import PAWN, STATE, basic_export, observed, pair, snapshot

PATH = "/Script/ShooterGame.PlayerMatchStatsComponent"
SLOTS = {2: ("KillData", 1493759848), 3: ("Victim", 3990035472), 4: ("KillingEquippableClass", 2071131011),
         5: ("WeaponTheme", 1839952321), 6: ("AssistingPlayers", 1689463717), 7: ("AssistingPlayers", 1417448159),
         9: ("DamageType", 2992423760), 10: ("DamageTaken", 2001471495), 11: ("DamageRegion", 3229265809),
         12: ("GameTimeElapsed", 3684431363), 13: ("RoundTimestamp", 2328473242), 14: ("RoundNumber", 843024485),
         15: ("bDidKillTriggerFinisher", 2795684046)}


def update(ms, *, owner=6, victim=12, element=0, finish=False, partial=False, assists=(20, 22), damage=31):
    group = f"KillData[{element}]."
    entries = {}
    if not partial:
        theme = Window().put(1, 1).put(4, 32).raw(b"Sky\0").done()
        people = delta(*[(i, [(7, ref(v))]) for i, v in enumerate(assists)])
        entries = {3: (ref(victim), victim), 4: (ref(23), 23), 5: (theme, "Sky"), 6: (people, None), 9: (ref(damage), damage),
                   10: (packed("f", 55.0), 55.0), 11: (packed("B", 1), 1), 12: (packed("f", 4.25), 4.25),
                   13: (packed("f", 0.5), 0.5), 14: (packed("i", 0), 0)}
    entries[15] = ((bytes([int(finish)]), 1), finish)

    def make(h, bits, value, prefix=group):
        return field(prefix + SLOTS[h][0], ms, owner, value, bits=bits, handle=h, group=PATH, object_net_guid=16,
                     checksum=SLOTS[h][1] if h == 2 else None)

    result = []
    for h, (bits, value) in entries.items():
        result.append(make(h, bits, value))
        if h == 6:
            result.extend(make(7, ref(v), v, f"{group}AssistingPlayers[{i}].") for i, v in enumerate(assists))
    result.append(make(2, delta((element, [(k, v[0]) for k, v in entries.items()])), None, ""))
    return result


def kill_export(root, *, owner=6, lag=25, change=True, fields=None, deaths=None, more=(), **options):
    registry = [dict(net_guid=16, outer_net_guid=owner, path="PlayerMatchStatsComponent"),
                dict(net_guid=31, path="SampleDamage"), dict(net_guid=23, path="SampleClass")]
    if fields is None:
        fields = update(500 + lag, owner=owner)
        if change:
            fields += update(700, finish=True, partial=True, owner=owner)
    actors = [actor(12, STATE), actor(14, PAWN), actor(20, STATE), actor(22, STATE)]
    checkpoints = snapshot({PATH: SLOTS}, update(850, finish=True, owner=owner), actors[:2], registry[:1])
    if deaths is None:
        deaths = [observed("characterDeath", 500, 8, 14)]
    args = dict(fields=[*pair(12, 14, 205), *more, *fields], actors=actors, events=deaths, registry=registry,
                groups={PATH: SLOTS}, **checkpoints)
    return basic_export(root, **{**args, **options})
