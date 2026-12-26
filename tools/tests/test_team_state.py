"""Role, score, loadout and membership layouts on both sides of 13.02."""
from __future__ import annotations

import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from movement_evidence import Actors
from wire_bits import WireError
from wire_fixtures import array, field_row, packed
from team_state import Decoder

P = "++Ares-Core+release-"
EARLY, OLD, TRANSITION, NEW = (P + x for x in ("11.08", "13.01", "13.02", "13.11"))
BOMB = "/Game/GameModes/Bomb/BombGameState.BombGameState_C"
STATE = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
SWIFT = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_"
TEAM = "/Script/ShooterGame.BombTeamComponent"
BASE = "/Script/ShooterGame.BaseTeamState"
INFO = "/Script/ShooterGame.TeamExclusiveTeamInfo"
PC = "/Game/Characters/Test/Test_PC.Test_PC_C"
REG = {300: ("RedTeam", 100), 302: ("BlueTeam", 100), 28: ("BombTeam", 20), 38: ("BombTeam", 24)}
ROLES = (("TeamComponents", 3860219720), ("241", 3093653748), ("InitialRole", 3499119048),
         ("TeamRole", 1663795092), ("Wins", 2082629650), ("Points", 2410616530))
COST = (("TeamEconomy", 338800366), ("241", 2657880584), ("LoadoutValue", 2405257731),
        ("AverageLoadoutValue", 2984060070))
MEMBERS = (("TeamStates", 929598027), ("TeamStates", 3930476181))
WINNER = ("WinningTeam", 2491438094)


def aliases(swift):
    if swift:
        return (SWIFT + "GameState.Swiftplay_EoRCredits_GameState_C",
                SWIFT + "PlayerState.Swiftplay_EoRCredits_PlayerState_C")
    return BOMB, STATE


def actors(swift=False):
    game, state = aliases(swift)
    classes = {20: state, 24: state, 100: game, 120: BASE, 124: BASE, 130: INFO, 134: INFO, 40: PC, 44: PC}
    return [dict(actor_net_guid=a, class_path=g, channel_index=a // 2, event="open", time_ms=8, packet_id=1)
            for a, g in classes.items()]


def schema(build=NEW, swift=False):
    game, state = aliases(swift)
    h = 3 if build in (P + "12.10", P + "12.11") else 2
    dec = {game: {50: WINNER}, state: {}, TEAM: {h: ("241", 965928656)}}
    if build in (OLD, EARLY, P + "12.10", P + "12.11"):
        start = 52 if build == EARLY else 55
        dec[game].update(enumerate(COST, start))
        dec[game].update(enumerate(ROLES, start + 5))
    else:
        dec[game].update(enumerate(MEMBERS, 52 if build == TRANSITION else 53))
        dec[state][26] = ("AssignedTeamState", 2746033454)
        dec[BASE] = {14: ("TeamPlayerStates", 980191012), 15: ("TeamPlayerStates", 3871860030),
                     17: ("TeamComponent", 2617938597), 18: ("InitialRole", 17080206),
                     19: ("TeamRole", 3396208747), 20: ("Wins", 1645329855), 21: ("Points", 438473869)}
        dec[INFO] = {11: ("Owner", 1022089157), 14: ("TeamState", 3819052822)}
        if build != TRANSITION:
            dec[game][51] = ("WinningTeamPoints", 4138790570)
        dec[BASE].update(enumerate((("LoadoutValue", 24429805), ("AverageLoadoutValue", 2482043809),
                                    ("TeamExclusiveTeamInfo", 2223100799)), 22 if build == TRANSITION else 23))
    return dec


def guid(value):
    data = packed(value)
    return len(data) * 8, data


def number(value):
    return 32, struct.pack("<i", value)


def role(value):
    return 3, bytes([value])


def cell(group, h, actor, payload, *, build=NEW, obj=None, swift=False, time=50):
    name, crc = schema(build, swift)[group][h]
    size, raw = payload
    return field_row(group_path=group, actor_net_guid=actor, object_net_guid=obj, channel_index=actor // 2,
                     time_ms=time, packet_id=time, handle=h, compatible_checksum=crc,
                     field_name=name, raw_bits=raw, bit_count=size)


def blob(h, items, *, build=OLD, swift=False):
    data, n = array([(index, [(h + i, *v) for i, v in values]) for index, values in items])
    return cell(aliases(swift)[0], h, 100, (n, data), build=build, swift=swift)


def refs(h, values, *, start=0):
    raw, n = array([(i, [(h, *guid(a))]) for i, a in enumerate(values, start)])
    return n, raw


def code(val, *, build=NEW, actor=20, h=2, swift=False):
    return cell(TEAM, h, actor, (8, bytes([val])), build=build, obj=28 if actor == 20 else 38, swift=swift)


def reader(build=NEW, *, swift=False, declared=None, reg=REG, roster=None):
    return Decoder(build, schema(build, swift) if declared is None else declared,
                   reg, Actors(actors(swift) if roster is None else roster))


class TeamTests(unittest.TestCase):
    def test_one_byte_matches_the_team_component_and_player_state_class(self):
        for build, h in ((EARLY, 2), (P + "12.10", 3), (P + "12.11", 3), (OLD, 2), (NEW, 2)):
            for swift in (False, True):
                engine = reader(build, swift=swift)
                for v in (0, 1):
                    self.assertEqual(engine.decode(code(v, build=build, h=h)), v)
        for change in (dict(actor_net_guid=24), dict(object_net_guid=38), dict(handle=3), dict(value_i64=1),
                       dict(field_name="Team"), dict(bit_count=7), dict(compatible_checksum=0),
                       dict(time_ms=7), dict(channel_index=30), dict(raw_bits=b"\2"), dict(value_bool=False)):
            with self.subTest(change=change), self.assertRaises(WireError):
                reader().decode(code(0) | change)
        for eng in (reader(reg=REG | {28: ("Other", 20)}), reader(reg=REG | {28: ("BombTeam", 24)}),
                    reader(roster=actors() + [actors()[0]]), reader(P + "future", declared=schema())):
            with self.assertRaises(WireError):
                eng.decode(code(0))

    def test_measurements_require_exact_coordinates_and_an_independent_component(self):
        record = code(1)
        for key in ("handle", "compatible_checksum", "object_net_guid"):
            with self.subTest(key=key), self.assertRaises(WireError):
                reader().decode(record | {key: float(record[key])})
        with self.subTest(case="self component"), self.assertRaises(WireError):
            reader(reg={**REG, 20: ("BombTeam", 20)}).decode(dict(record, object_net_guid=20))
        with self.subTest(case="self registry"), self.assertRaises(WireError):
            reader(reg={**REG, 100: ("RedTeam", 100)}).component(100)
        with self.subTest(case="self state"), self.assertRaises(WireError):
            reader().decode(cell(STATE, 26, 20, guid(20)))
        with self.subTest(case="self member"), self.assertRaises(WireError):
            reader().decode(cell(BOMB, 53, 100, refs(54, [100, 124])))

    def test_inline_team_members_and_sparse_changes(self):
        for build, h in ((EARLY, 57), (OLD, 60)):
            eng = reader(build)
            data = [(i, [(1, guid(300 + i * 2)), (2, role(1 + i)), (3, role(1 + i)),
                         (4, number(0)), (5, number(0))]) for i in range(2)]
            out = eng.decode(blob(h, data, build=build))
            self.assertEqual(out["length"], 2)
            self.assertEqual(out["items"], [{"index": j, "TeamComponent": 300 + j * 2, "InitialRole": j + 1,
                                             "TeamRole": j + 1, "Wins": 0, "Points": 0} for j in range(2)])
            change = eng.decode(blob(h, [(0, [(3, role(2))]), (1, [(3, role(1))])], build=build))
            self.assertEqual(change["items"], [{"index": 0, "TeamRole": 2}, {"index": 1, "TeamRole": 1}])
            delta = eng.decode(blob(h, [(1, [(4, number(13))])], build=build))
            self.assertEqual(delta["items"], [{"index": 1, "Wins": 13}])
            economy = eng.decode(blob(h - 5, [(1, [(1, guid(302)), (2, number(50)), (3, number(10))])], build=build))
            self.assertEqual(economy["items"], [{"index": 1, "TeamComponent": 302, "LoadoutValue": 50,
                                                 "AverageLoadoutValue": 10}])

    def test_modern_reciprocal_references_and_actor_members(self):
        for build, header, k in ((TRANSITION, 52, 22), (NEW, 53, 23)):
            for swift in (True, False):
                eng = reader(build, swift=swift)
                g, state = aliases(swift)
                writes = [(g, header, 100, refs(header + 1, [120, 124]), {
                    "length": 2, "items": [{"index": 0, "TeamState": 120}, {"index": 1, "TeamState": 124}]}),
                          (BASE, 14, 120, refs(15, [20, 0]), {
                              "length": 2, "items": [{"index": 0, "PlayerState": 20}, {"index": 1, "PlayerState": 0}]}),
                          (BASE, 14, 120, refs(15, [24], start=1), {
                              "length": 2, "items": [{"index": 1, "PlayerState": 24}]}),
                          (state, 26, 20, guid(120), 120), (BASE, 17, 120, guid(300), 300),
                          (BASE, 18, 120, role(1), 1), (BASE, 19, 120, role(2), 2),
                          (BASE, 20, 120, number(6), 6), (BASE, 21, 120, number(6), 6),
                          (BASE, k, 120, number(90), 90), (BASE, k + 1, 120, number(18), 18),
                          (BASE, k + 2, 120, guid(130), 130), (INFO, 11, 130, guid(120), 120),
                          (INFO, 14, 130, guid(120), 120), (g, 50, 100, guid(302), 302)]
                if build == NEW:
                    writes.append((g, 51, 100, number(13), 13))
                for group, h, a, data, expected in writes:
                    row = cell(group, h, a, data, build=build, swift=swift)
                    self.assertEqual(eng.decode(row), expected)
                    with self.assertRaises(WireError):
                        eng.decode(row | {"bit_count": row["bit_count"] - 1})

    def test_transition_has_null_writes_past_the_tenth_team_slot(self):
        def team(payload, build=TRANSITION):
            return reader(build).decode(cell(BASE, 14, 120, payload, build=build))

        for i in (10, 11, 12):
            payload = refs(15, [0], start=i)
            self.assertEqual(team(payload), {"length": i + 1, "items": [{"index": i, "PlayerState": 0}]})
            for bad in (refs(15, [20], start=i), refs(15, [0, 0], start=i-1), (payload[0]-1, payload[1])):
                with self.assertRaises(WireError):
                    team(bad)
            with self.assertRaises(WireError):
                team(payload, NEW)
        with self.assertRaises(WireError):
            team(refs(15, [0], start=13))
        # An explicit earlier index at the same length is a different shape.
        width, raw = refs(15, [0], start=11)
        with self.assertRaises(WireError):
            team((width, packed(13) + raw[1:]))
        self.assertEqual(team(refs(15, [20], start=9))["length"], 10)

    def test_eleven_slot_team_roster_and_repeated_null_suffix(self):
        def team(ids, start=0, build=TRANSITION):
            return reader(build).decode(cell(BASE, 14, 120, refs(15, ids, start=start), build=build))

        for n in (5, 6):
            group = list(range(200, 200 + n * 2, 2))
            zeros = [0] * (11 - n)
            full = group + zeros
            items = [{"index": i, "PlayerState": v} for i, v in enumerate(full)]
            self.assertEqual(team(full), {"length": 11, "items": items})
            self.assertEqual(team(zeros, n), {"length": 11, "items": items[n:]})
            for ids, start in ((full, 0), (zeros, n)):
                with self.assertRaises(WireError):
                    team(ids, start, NEW)
                with self.assertRaises(WireError):
                    team(ids + [0], start)
                width, raw = refs(15, ids, start=start)
                longer = (width, packed(12) + raw[1:])
                with self.assertRaises(WireError):
                    reader(TRANSITION).decode(cell(BASE, 14, 120, longer, build=TRANSITION))
            for bad in ([group[0]] + full[:-1], [0] + full[1:], [21] + full[1:], [20] + full[1:],
                        full[:-1] + [220], full[:-1] + [20], full[:2] + [0] + full[3:]):
                with self.assertRaises(WireError):
                    team(bad)
            with self.assertRaises(WireError):
                team(zeros[:-1] + [220], n)
        for n in (4, 7):
            with self.assertRaises(WireError):
                team([0] * (11 - n), n)
            with self.assertRaises(WireError):
                team(list(range(200, 200 + n * 2, 2)) + [0] * (11 - n))

    def test_only_declared_canonical_windows(self):
        item = blob(60, [(1, [(1, guid(302)), (3, role(2))])])
        old = reader(OLD)
        for row in (blob(60, [(0, [(3, role(1))])]), blob(60, [(1, [(3, role(7))])]),
                    blob(60, [(1, [(4, number(-1))])]), blob(60, [(1, [(1, guid(300))])]),
                    blob(60, [(1, [(1, guid(301))])]), blob(60, [(1, [(6, role(1))])]),
                    blob(60, [(1, [(5, number(0)), (4, number(0))])]),
                    item | {"raw_bits": b"\5\0" + item["raw_bits"][1:], "bit_count": item["bit_count"] + 8},
                    item | {"raw_bits": item["raw_bits"] + b"\0", "bit_count": item["bit_count"] + 8},
                    item | {"value_i64": 1}, item | {"object_net_guid": 28}):
            with self.assertRaises(WireError):
                old.decode(row)
        for h in (60, 61, 63):
            d = schema(OLD)
            key, crc = d[BOMB][h]
            d[BOMB][h] = key, crc ^ 1
            with self.assertRaises(WireError):
                reader(OLD, declared=d).decode(item)
        with self.assertRaises(WireError):
            reader(OLD, reg=REG | {302: ("BlueTeam", 20)}).decode(item)
        with self.assertRaises(WireError):
            reader().decode(item)
        with self.assertRaises(WireError):
            reader().decode(cell(BASE, 14, 120, refs(15, [21])))
        with self.assertRaises(WireError):
            reader().decode(cell(BOMB, 53, 100, refs(54, [120, 120])))
        with self.assertRaises(WireError):
            reader().decode(cell(BASE, 20, 120, number(2)) | {"value_i64": 3})

    def test_resolving_a_component_requires_a_single_game_state(self):
        other = actors()[2] | {"actor_net_guid": 102}
        opening = cell(BASE, 17, 120, guid(300))
        for eng in (reader(reg=REG | {300: ("TestTeam", 100)}), reader(reg=REG | {300: ("RedTeam", 20)}),
                    reader(roster=actors() + [actors()[2]])):
            with self.assertRaises(WireError):
                eng.decode(opening)
        with self.assertRaises(WireError):
            reader(reg=REG | {300: ("RedTeam", 102)}, roster=actors() + [other]).decode(
                cell(BOMB, 50, 100, guid(300)))
        with self.assertRaises(WireError):
            reader().decode(opening | {"value_i64": 302})
        with self.assertRaises(WireError):
            reader().decode(cell(BASE, 17, 20, guid(300)))
        with self.assertRaises(WireError):
            reader(reg=REG | {28: ("BombTeam", 40)}).decode(
                code(0) | {"actor_net_guid": 40, "channel_index": 20})

    def test_declaration_drift_empty_element_and_non_reference_parent(self):
        dec = schema()
        dec[TEAM][3] = dec[TEAM][2]
        with self.assertRaises(WireError):
            reader(declared=dec).decode(code(0) | {"handle": 3})
        with self.assertRaises(WireError):
            reader().decode(cell(BOMB, 53, 100, refs(54, [120, 0])))
        mixed = blob(60, [(0, []), (1, [(4, number(4))])])
        with self.assertRaises(WireError):
            reader(OLD).decode(mixed)
        with self.assertRaises(WireError):
            reader(OLD).decode(blob(60, [(1, [(4, number(4))])]) | {"value_i64": 4})
