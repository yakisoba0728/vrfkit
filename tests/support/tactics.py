"""One complete tactical round with disjoint team, roster, notification and damage histories."""
from . import combat
from .evidence import actor, delta, export, field, packed, ref
from .match import CACHE, CONTROL, GAME, IDENTITY, PAWN, PHASES, STATE, declarations, observed, pair, points, snapshot
from .observations import MODERN, TEAM, bits, member, net, outcome

BASE = "/Script/ShooterGame.BaseTeamState"
KILL = "MulticastNotifyKilledEnemy"
KILL_MEMBER = {0: ("KillerCharacter", 2200017198), 1: ("KilledCharacter", 2683740638), 2: ("MultikillLevel", 3473214547)}
PARTICIPANTS = {112: ("RoundParticipantsInfos", 200612341), 113: ("RoundNumber", 2135048269),
                114: ("PenalizedPlayers", 2079537864), 115: ("PenalizedPlayers", 955739231)}
BASE_MEMBERS = {14: ("TeamPlayerStates", 980191012), 15: ("TeamPlayerStates", 3871860030),
                17: ("TeamComponent", 2617938597), 19: ("TeamRole", 3396208747)}
INDEX = {
    **IDENTITY, **PHASES, **combat.GROUPS,
    GAME: {**PARTICIPANTS, **MODERN, 53: ("TeamStates", 929598027), 54: ("TeamStates", 3930476181)},
    STATE: {**IDENTITY[STATE], 26: ("AssignedTeamState", 2746033454)},
    BASE: BASE_MEMBERS,
    PAWN + CACHE: {8: (KILL, 3815993089)},
    "/Script/ShooterGame.ShooterCharacter:" + KILL: KILL_MEMBER,
}


def participant(t=100, *, people=None, number=0):
    edits = []
    if number is not None:
        edits.append((113, packed("i", number)))
    if people is not None:
        players = delta(*[(n, [(115, ref(state))]) for n, state in enumerate(people)])
        edits.append((114, players))
    return member(GAME, PARTICIPANTS, 112, 2, t, None, delta((0, edits)))


def participants_export(root, *, main=None, saved=None):
    manifest = declarations({GAME: PARTICIPANTS})
    manifest["players"] = [dict(actor_net_guid=6), dict(actor_net_guid=12)]
    actors = [actor(2, GAME)]
    if main is None:
        main = [participant(), participant(230, people=[12], number=None)]
    if saved is None:
        saved = [participant(212, people=[12])]
    return export(root, actors=actors, fields=main, events=[observed("roundStarted", 100, 0)], manifest=manifest,
                  **snapshot({GAME: PARTICIPANTS}, saved, actors))


def phase(code, time):
    record = field("MulticastSetPhase.NewPhase", time, 2, code, group=GAME + CACHE, handle=25,
                   bits=packed("B", code), checksum=3954716686)
    named = {2: "ClientResetRound", 3: "ClientRoundStart", 4: "ClientBuyPhaseEnd"}
    if code not in named:
        return [record]
    return [record, field(named[code], time, 4, group=CONTROL + CACHE)]


def teams():
    writes = [member(GAME, INDEX[GAME], 53, 2, 30, None, delta((0, [(54, ref(40))]), (1, [(54, ref(42))])))]
    for index, (state, group, team, comp, role) in enumerate(((12, 40, 44, 24, 2), (6, 42, 46, 22, 1))):
        writes += [member(TEAM, INDEX[TEAM], 2, state, 31, index, bits(index, 8), comp),
                   member(STATE, INDEX[STATE], 26, state, 32, group, ref(group)),
                   member(BASE, BASE_MEMBERS, 14, group, 33, None, delta((0, [(15, ref(state))]))),
                   member(BASE, BASE_MEMBERS, 17, group, 34, team, ref(team)),
                   member(BASE, BASE_MEMBERS, 19, group, 35, role, bits(role, 3))]
    return sorted(writes, key=lambda r: r["time_ms"])


def notify(t=500):
    return [field(KILL + "." + key, t, 8, value, group=PAWN + CACHE, handle=8, checksum=crc,
                  bits=ref(value) if h != 2 else packed("i", value))
            for h, (key, crc) in KILL_MEMBER.items() for value in [(8, 14, 1)[h]]]


def tactical_export(root, *, penalties=True, bad=False, repeat=False, missing=False, same_time=False,
                    duplicate_use=False, unrouted=False, with_result=True):
    manifest = declarations(INDEX)
    manifest["players"] = [dict(actor_net_guid=6), dict(actor_net_guid=12)]
    registry = [*combat.REGISTRY, net(44, "RedTeam", 2), net(46, "BlueTeam", 2)]
    actors = [actor(2, GAME), actor(4, CONTROL), actor(6, STATE), actor(8, PAWN), actor(12, STATE), actor(14, PAWN),
              actor(40, BASE), actor(42, BASE)]
    rows = [*pair(stamp=11), *pair(12, 14, 18), *teams(), *phase(2, 60), *phase(3, 100)]
    if penalties:
        rows.append(participant(100, people=[12]))
    rows += [*phase(4, 160), points(200, False, 200), points(200, True, 420), *notify(), *combat.alarm(), *combat.damage()]
    if bad:
        rows[-1]["compatible_checksum"] = 0
    if repeat:
        rows.extend(combat.damage())
    if unrouted:
        rows.append(field("Other", 510, 2, group=GAME + CACHE, handle=25))
    rows.extend(phase(5, 600))
    if with_result:
        rows += outcome(time=600)
    events = [observed("roundStarted", 100, 0), observed("characterUltimateUsed", 430, 8)]
    if duplicate_use:
        events.append(events[-1])
    if not same_time:
        events.append(observed("spikePlanted", 480))
    if not missing:
        events.append(observed("characterDeath", 495, 8, 14))
    if same_time:
        events.append(observed("spikePlanted", 495))
    return export(root, actors=actors, fields=rows, events=events, manifest=manifest, net_guids=registry)
