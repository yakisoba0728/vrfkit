"""Generated round arrays, voting receipts, inventory, and purchase evidence."""
from .evidence import Window, actor, delta, export, field, packed, ref
from .match import GAME, IDENTITY, PAWN, STATE, basic_export, declarations, observed, snapshot

TEAM = "/Script/ShooterGame.BombTeamComponent"
INFO = "/Script/ShooterGame.OwnerExclusivePlayerInfo"
REQUEST = "/Script/ShooterGame.GunRequestComponent"
PURCHASE = "/Script/ShooterGame.PurchasedItemComponent"
MONEY = "/Script/ShooterGame.MoneyManagementComponent"
GUN = "/Game/Equippables/Guns/Sample.Sample_C"
RESULTS = {50: ("WinningTeam", 2491438094), 51: ("WinningTeamPoints", 4138790570),
           52: ("CompletionState", 1086860633), 81: ("RoundResults", 1690573007)}
WIN = ("WinningTeam", 1483079871)
ROLE = ("WinningTeamRole", 1956960439)
OUTCOME = ("RoundResult", 933158172)
CLASSIC = {**RESULTS, 82: WIN, 83: ROLE, 84: OUTCOME,
           85: ("EliminatedTeams", 2026293610), 86: ("EliminatedTeams", 2200299280)}
MODERN = {**RESULTS, 82: ("WinningTeamMode", 3386225255), 83: WIN, 84: ROLE,
          85: ("TeamResults", 2407415955), 86: ("TeamName", 1611505282), 87: ("TeamNumber", 2649477442),
          88: ("TeamRole", 2303278884), 89: ("TeamOutcome", 188413519), 91: OUTCOME}
CODE = {0: "elimination", 1: "defuse", 2: "detonate", 3: "time_expired", 5: "surrendered"}


def net(guid, path, outer=None):
    return dict(net_guid=guid, path=path, outer_net_guid=outer)


def bits(n, width):
    return Window().put(n, width).done()


def label(name):
    return Window().put(0, 1).put(len(name) + 1, 32).raw(name.encode() + b"\0").put(0, 32).done()


def member(path, schema, handle, actor, t, value, payload, obj=None):
    key, crc = schema[handle]
    return field(key, t, actor, value, group=path, handle=handle, checksum=crc, bits=payload, object_net_guid=obj)


def outcome(index=0, time=400, winner="Blue", code=0, *, classic=False, eliminated=None):
    number = 1 if winner == "Blue" else 2
    role = "attacker" if number == 1 else "defender"
    values = dict(RoundNumber=index, WinningTeam=winner, WinningTeamRole=role, RoundResult=CODE[code])
    if classic:
        leaves = [(82, label(winner)), (83, bits(number, 3)), (84, bits(code, 4))]
        if eliminated:
            leaves.append((85, delta((0, [(86, ref(eliminated))]))))
    else:
        teams = []
        values["WinningTeamMode"] = 1
        for i, team in enumerate(("Blue", "Red")):
            prefix = f"TeamResults[{i}].Team"
            status = 1 if team == winner else 2
            values.update({prefix + "Name": team, prefix + "Number": i + 1,
                           prefix + "Role": ("attacker", "defender")[i], prefix + "Outcome": status})
            teams.append((i, [(86, label(team)), (87, packed("I", i + 1)), (88, bits(i + 1, 3)), (89, bits(status, 3))]))
        leaves = [(82, bits(1, 3)), (83, label(winner)), (84, bits(number, 3)), (85, delta(*teams)), (91, bits(code, 4))]
    children = [field(f"RoundResults[{index}]." + key, time, 2, value, group=GAME) for key, value in values.items()]
    return [*children, member(GAME, RESULTS, 81, 2, time, None, delta((index, leaves)))]


def vote_paths(kind):
    parts = {"surrender": ("Surrender/SurrenderVote", "Surrender/SurrenderYesOption"),
             "draw": ("DrawVote/Vote_Draw_Round1", "DrawVote/VoteOption_Draw_DrawMatch"),
             "timeout": ("TimeoutVote", "TimeoutYesOption")}
    return tuple("/Game/Voting/" + s + "." + s.split("/")[-1] + "_C" for s in parts[kind])


def vote_fixture(kind, *, threshold=1, yes=1, with_team=True):
    vote, option = vote_paths(kind)
    members = {15: ("CurrentState", 299573704), 16: ("Participants", 274764589),
               17: ("Participants", 498731255), 23: ("Requester", 1282042504)}
    yes_slots = {2: ("Votes", 3299783730), 3: ("VotesNeeded", 636732861)}
    declarations = {vote: members, option: yes_slots, TEAM: {2: ("241", 965928656)}}
    actors = [actor(6, STATE), actor(8, STATE), actor(10, vote)]
    registry = [net(12, option.split(".")[1][:-2], 10), net(14, "BombTeam", 6), net(16, "BombTeam", 8)]
    n = 2 if kind == "draw" else 1
    writes = [member(TEAM, declarations[TEAM], 2, 6 + i * 2, 10, i, bits(i, 8), 14 + i * 2)
              for i in range(n) if with_team]
    participants = delta(*[(i, [(17, ref(6 + i * 2))]) for i in range(n)])
    writes.extend([member(vote, members, 16, 10, 600, None, participants),
                   member(vote, members, 23, 10, 610, 6, ref(6)),
                   member(vote, members, 15, 10, 630, 1, bits(1, 3)),
                   member(option, yes_slots, 3, 10, 670, threshold, packed("i", threshold), 12),
                   member(vote, members, 15, 10, 700, 3, bits(3, 3)),
                   member(option, yes_slots, 2, 10, 700, yes, packed("i", yes), 12)])
    return declarations, actors, registry, writes


def results_export(root, *, kind="surrender", resend=False, classic=False, mutate=None, **voting):
    groups, actors, registry, votes = vote_fixture(kind, **voting)
    groups[GAME] = CLASSIC if classic else MODERN
    registry += [net(18, "BlueTeam", 2), net(20, "RedTeam", 2)]
    main = outcome(classic=classic, eliminated=20)
    rows = list(main)
    if resend:
        rows += outcome(0, 415, classic=classic, eliminated=20)
    events = [observed("roundStarted", 100, 0), observed("roundStarted", 420, 1)]
    if kind == "draw":
        rows.extend(outcome(1, 512, "Red", 1, classic=classic))
        rows.extend(votes)
        rows.append(member(GAME, RESULTS, 52, 2, 730, 6, bits(6, 4)))
    else:
        rows.extend(votes)
        rows.extend(outcome(1, 700, code=5, classic=classic))
        rows.extend([member(GAME, RESULTS, 50, 2, 700, 18, ref(18)), member(GAME, RESULTS, 51, 2, 700, 1, packed("i", 1)),
                     member(GAME, RESULTS, 52, 2, 700, 5, bits(5, 4))])
    rows.sort(key=lambda r: r["time_ms"])
    if mutate:
        mutate(rows)
    manifest = declarations(groups)
    if classic:
        manifest["replay_build"] = "++Ares-Core+release-13.05"
    return export(root, manifest=manifest, actors=[actor(2, GAME), *actors], fields=rows, events=events,
                  net_guids=registry, **snapshot({GAME: groups[GAME]}, main, [actor(2, GAME)], registry))


def timeout_export(root, *, complete=True, measured=True):
    groups, actors, registry, rows = vote_fixture("timeout")
    clock = {57: ("MatchTimeoutCallingPlayer", 333159265), 63: ("MatchTimeoutExpireTimeStamp", 4071635693),
             74: ("MatchTimeoutState", 1899373293), 70: ("bIsMatchTimerPaused", 3295680208)}
    groups[GAME] = clock
    cache = GAME + "_ClassNetCache"
    groups[cache] = {8: ("MulticastTimeoutEnding", 943640310)}
    for t, h, v in [(700, 57, 6), (700, 63, 4.), (700, 74, 1), (700, 70, True),
                    (800, 63, 10.), (800, 74, 2), (900, 8, None), (990, 57, 0), (990, 63, -1.), (990, 74, 0)]:
        if h == 8:
            if complete:
                rows.append(field("MulticastTimeoutEnding", t, group=cache, handle=8))
            continue
        payload = {57: lambda: ref(v), 63: lambda: packed("f", v), 74: lambda: bits(v, 3), 70: lambda: bits(v, 1)}
        rows.append(member(GAME, clock, h, 2, t, v, payload[h]()))
    data = declarations(groups)
    if measured:
        data["replay_build"] = "++Ares-Core+release-13.05"
    return export(root, manifest=data, actors=[actor(2, GAME), *actors], net_guids=registry, fields=rows)


def gear_export(root, *, conflict=False, split=False, zero=False):
    rows = []
    reg = [net(20, "MagazineAmmo", 18), net(22, "StateMachine", 18), net(24, "InventoryComponent", 8),
           net(26, "Idle"), net(28, "ReloadState"), net(30, "ReloadStateEmpty"), net(32, "MoneyManagementComponent", 6)]

    def prop(path, key, who, component, *values):
        for time, value in values:
            rows.append(field(key, time, who, value, group=path, object_net_guid=component))

    prop("AmmoComponent", "AuthResourceAmount", 18, 20, (100, 3), (200, 2), (320, 9))
    prop("AresInventory", "CurrentEquippable", 8, 24, (100, 18), (390, 18), (440, None), (500, 0))
    prop("AresInventory", "NewCurrentEquippable", 8, 24, (90, 18), (190, 2), (190, 3))
    prop("EquippableStateMachineComponent", "CurrentState", 18, 22, (100, 26), (210, 28), (300, 30), (390, 26))
    prop("TimedBomb_C", "DefuseProgress", 16, None, (600, 0.), (700, 1.), (800, float("nan")), (900, 3.))
    prop("ReplayEffectComponent_ClassNetCache", "ReplayPlayContinuousEffectAtLocation.EffectID", 6, 22, (230, 2))
    prop(GUN + "_ClassNetCache", "MulticastPlayContinuousEffectFromClient.EffectID", 18, None, (201, 8))
    prop(STATE, "Owner", 6, None, (50, 4))
    prop(INFO, "Owner", 34, None, (60, 4))
    direct = {29: ("PlayerInfo", 2773443645)}
    rows.append(member(STATE, direct, 29, 12 if conflict else 6, 66, 34, ref(34)))
    prop(INFO, "RoundInfos[0].StartOfRoundMoney", 34, None, (105, 0 if zero else 1000))
    prop(INFO, "RoundInfos[0].EndOfRoundMoney", 34, None, (995, 300))
    prop(GAME, "TeamEconomy[0].LoadoutValue", 2, None, (125, 2000))
    prop(GAME, "TeamEconomy[0].AverageLoadoutValue", 2, None, (125, 400))
    prop(MONEY, "Money", 6, 32, (100, 1400), (315, 800), (425, 700))
    prop(PURCHASE, "Purchaseable", 18, 36, (295, 151))
    prop(PURCHASE, "PurchasingPlayerState", 18, 36, (300, 6))
    prop(PURCHASE, "PurchasableTransactionSource", 18, 36, (300, 3))
    groups = {STATE: direct}
    events = [observed("roundStarted", 85, 0), observed("switchTeams", 400, 1), observed("spikeDefused", 990, 8)]
    if split:
        events.insert(1, observed("roundStarted", 310, 1))
    rows.sort(key=lambda r: r["time_ms"])
    return export(root, manifest=declarations(groups), actors=[actor(6, STATE), actor(12, STATE), actor(34, INFO),
                  actor(8, PAWN), actor(8, PAWN, 750, "close")], net_guids=reg, fields=rows, events=events)


def request_export(root, *, foreign=False, missing_cancel=False, bad_crc=False):
    cache = REQUEST + "_ClassNetCache"
    routes = {0: ("NetMulticastCancelGunRequest", 4271824674), 1: ("NetMulticastFulfillGunRequest", 1564672233),
              2: ("NetMulticastMakeGunRequest", 1542813171)}
    groups = {cache: routes, TEAM: {2: ("241", 965928656)}, GUN: {11: ("Owner", 1022089157)},
              MONEY: {2: ("Money", 2437143533)}, PURCHASE: {2: ("Purchaseable", 1335589074),
                                                             4: ("PurchasingPlayerState", 1171100612)}}
    registry = [net(14, "BombTeam", 6), net(16, "BombTeam", 10), net(20, "GunRequestComponent", 6),
                net(22, "MoneyManagementComponent", 10), net(24, "PurchasedItemComponent", 18),
                net(155, "Default__Sample_C", 151), net(151, "/Game/Equippables/Guns/Sample")]
    rows = [member(TEAM, groups[TEAM], 2, 6, 260, 1, bits(1, 8), 14),
            member(TEAM, groups[TEAM], 2, 10, 260, int(not foreign), bits(int(not foreign), 8), 16),
            member(MONEY, groups[MONEY], 2, 10, 261, 900, packed("i", 900), 22)]
    args = {0: ("RequestedGun", 2534735593), 1: ("RequestState", 2305320373)}
    for h in (2, 0, 1):
        name = routes[h][0]
        gun, state = (155, 1) if h else (0, 0)
        params = {**args, 2: ("FulfillingPlayer", 570991431)} if h == 1 else args
        groups[REQUEST + ":" + name] = params
        if missing_cancel and not h:
            continue
        for k, (key, crc) in params.items():
            value, payload = [(gun, ref(gun)), (state, bits(state, 2)), (10, ref(10))][k]
            rows.append(field(name + "." + key, 285 if h == 2 else 310, 6, value, group=cache, bits=payload,
                              object_net_guid=20, handle=h, checksum=crc + int(bad_crc and h == 2 and k == 0)))
    rows += [member(GUN, groups[GUN], 11, 18, 310, 8, ref(8)),
             member(PURCHASE, groups[PURCHASE], 2, 18, 310, 155, ref(155), 24),
             member(PURCHASE, groups[PURCHASE], 4, 18, 310, 10, ref(10), 24),
             member(MONEY, groups[MONEY], 2, 10, 310, 100, packed("i", 100), 22)]
    return basic_export(root, actors=[actor(10, STATE), actor(18, GUN)], groups=groups, registry=registry, fields=rows)
