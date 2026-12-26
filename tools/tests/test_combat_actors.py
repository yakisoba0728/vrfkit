"""Only earlier, unambiguous controller, player state and body links qualify."""
from __future__ import annotations

import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from effect_links import witness
from movement_evidence import Actors
from test_check_unique_ids import ONE, TWO, account, projection
from test_combat_reports import actor
from wire_fixtures import field_row, packed
import combat_actors as roster

BUILD = "++Ares-Core+release-13.05"
PS = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
PC = "/Game/Characters/Test/Test_PC.Test_PC_C"
OEPI = "/Script/ShooterGame.OwnerExclusivePlayerInfo"
SCORES = "/Script/ShooterGame.BasicCombatStatsComponent"
VALUES = {"UniqueId": (20, 1496955607), "PlayerState": (14, 3964024390), "PlayerId": (14, 2396673102),
          "Owner": (11, 1022089157), "SpawnedCharacter": (198, 1413303948),
          "AggregateKills": (2, 1809942570), "AggregateDeaths": (3, 2265733878),
          "AggregateAssists": (4, 4072814933)}
ACTORS = [actor(20, 3, PC), actor(30, 4, PS), actor(40, 6, OEPI), actor(80, 7, PC), actor(90, 8, PS),
          actor(100, 11, PC), actor(200, 9, PS), actor(202, 10, PS)]
PATHS = {r["actor_net_guid"]: r for r in ACTORS}
REGISTRY = {92: ("BasicCombatStatsComponent", 90), 32: ("BasicCombatStatsComponent", 30),
            206: ("BasicCombatStatsComponent", 200), 208: ("BasicCombatStatsComponent", 202)}


def declarations():
    result = {}
    for group, keys in ((PS, ("UniqueId", "SpawnedCharacter", "PlayerId", "Owner")), (PC, ("PlayerState",)),
                        (OEPI, ("Owner",)), (SCORES, ("AggregateKills", "AggregateDeaths", "AggregateAssists"))):
        result[group] = {VALUES[k][0]: (k, VALUES[k][1]) for k in keys}
    return result


def row(a, name, value, tm=30, pk=5):
    opened = PATHS[a]
    h, crc = VALUES[name]
    agg = name.startswith("Aggregate")
    if name == "UniqueId":
        data = account(value)
    elif agg or name == "PlayerId":
        data = struct.pack("<i", value)
    else:
        data = packed(value)
    return field_row(time_ms=tm, packet_id=pk, actor_net_guid=a, channel_index=opened["channel_index"],
                     group_path=SCORES if agg else opened["class_path"],
                     object_net_guid={90: 92, 30: 32, 200: 206, 202: 208}[a] if agg else None, field_name=name,
                     handle=h, compatible_checksum=crc, raw_bits=data, bit_count=len(data) * 8,
                     value_i64=None if name == "UniqueId" else value)


def records():
    return [row(30, "UniqueId", ONE), row(90, "UniqueId", TWO), row(90, "PlayerId", 4),
            row(30, "Owner", 150), row(40, "Owner", 150), row(90, "Owner", 152),
            row(30, "SpawnedCharacter", 20), row(20, "PlayerState", 30), row(80, "PlayerState", 90),
            row(90, "SpawnedCharacter", 80), row(100, "PlayerState", 90)]


def read(src=None, **options):
    idx = roster.Roster(options.get("build", BUILD), options.get("declared", declarations()),
                        options.get("registry", REGISTRY), Actors(ACTORS))
    output = []
    for i, r in enumerate(records() if src is None else src):
        output.append(idx.observe(i, r))
    return idx, output


AT = dict(time_ms=100, packet_id=12)


class ActorTests(unittest.TestCase):
    def test_wire_key_aliases_cannot_bind_a_roster_or_assign_an_aggregate(self):
        for record in [*records(), row(30, "AggregateKills", 4)]:
            for key in ("handle", "compatible_checksum", "channel_index", "object_net_guid"):
                if record[key] is None:
                    continue
                damaged = dict(record, **{key: float(record[key])})
                with self.subTest(name=record["field_name"], key=key):
                    idx, out = read([damaged])
                    self.assertNotEqual(out[0]["status"], "decoded")
                    self.assertFalse(idx.counters)
                    if record["field_name"] == "UniqueId":
                        self.assertTrue(out[0]["redacted"])
                        self.assertIsNone(out[0]["raw_bits_hex"])

    def test_misnamed_or_misrouted_account_windows_have_only_coordinates(self):
        original = row(90, "UniqueId", TWO)
        protected = {"BombPlayerState_C": (20, 23), "Swiftplay_EoRCredits_PlayerState_C": (20, 23),
                     "BaseObserverPlayerState_C": (20, 23), "Comp_AbilityStatisticsReplicator_C": (2, 3),
                     "Bomb_CombatReportComponent_C": (2, 4, 10, 11)}
        for suffix, slots in protected.items():
            changed = dict(original, field_name="Owner", group_path="/Game/Example." + suffix)
            for h in slots:
                item = witness(dict(changed, handle=h), 12, TWO)
                self.assertEqual((item["physical_row_ordinal"], item["handle"], item["bit_count"]), (12, h, 408))
                self.assertTrue(item["redacted"])
                self.assertIsNone(item["raw_bits_hex"])
                self.assertIsNone(item["value"])
            for h in ({4, 8, 13} if suffix.startswith("Comp_") else {14}):
                public = witness(dict(changed, handle=h, bit_count=8, raw_bits=b"\0"), 12, 0)
                self.assertEqual((public["raw_bits_hex"], public["value"]), ("00", 0))
        for field in ("UniqueId", "Subject", "AbilityCastsThisRound", "Rounds"):
            item = witness(dict(original, group_path=None, field_name=field, handle=0), 12, TWO)
            self.assertTrue(item["redacted"])
            self.assertNotIn(TWO, repr(item))
            self.assertNotIn(account(TWO).hex(), repr(item))
        sample = witness(dict(original, field_name="Other", group_path=None, raw_bits=b"*", bit_count=8), 12, None)
        self.assertEqual(sample["raw_bits_hex"], "2a")

    def test_witness_rejects_malformed_raw_bits_and_keeps_redaction(self):
        original = row(90, "Owner", 150)
        for bad in ("not-bytes", 1.5):
            with self.subTest(raw_bits=bad):
                with self.assertRaises(ValueError):
                    witness(dict(original, raw_bits=bad), 12, 0)
                private = witness(dict(original, field_name="UniqueId", raw_bits=bad), 12, TWO)
                self.assertTrue(private["redacted"])
                self.assertIsNone(private["raw_bits_hex"])
                self.assertNotIn(TWO, repr(private))
        self.assertIsNone(witness(dict(original, raw_bits=None), 12, None)["raw_bits_hex"])

    def test_witness_cannot_classify_a_malformed_group_path_as_public(self):
        original = row(90, "Owner", 150)
        for group in (0, 1, b"PlayerState_C"):
            with self.subTest(group=group), self.assertRaises(ValueError):
                witness(dict(original, group_path=group), 12, 0)

    def test_accepts_canonical_typed_unique_id_and_keeps_redaction(self):
        typed = projection(subject=ONE)
        src = [dict(row(30, "UniqueId", ONE), value_str=typed), *records()[1:]]
        idx, out = read(src)
        self.assertEqual({r["status"] for r in out}, {"decoded"})
        self.assertEqual(idx.resolve(ONE, AT, 1), {"player_state_net_guid": 30,
                                                   "identity_row_ordinal": 0})
        for private in (ONE, TWO, typed, account(ONE).hex(), account(TWO).hex()):
            self.assertNotIn(private, repr(out))

    def test_rejects_disagreeing_typed_unique_id_without_leaking(self):
        bad_values = [
            projection(prefix=7), projection(prefix=249), projection(kind="Steam"),
            projection(subject=TWO),
            '{"prefix":248,"type":"Riot"}',
            '{"prefix":248,"type":"Riot","id":"' + ONE + '","extra":1}',
            '{"prefix":248,"prefix":248,"type":"Riot","id":"' + ONE + '"}',
            '{"prefix":248.0,"type":"Riot","id":"' + ONE + '"}',
            '{"prefix":"248","type":"Riot","id":"' + ONE + '"}',
            '{"prefix":248,"type":"Riot","id":248}',
            '{"type":"Riot","prefix":248,"id":"' + ONE + '"}',
            '{"prefix": 248, "type": "Riot", "id": "' + ONE + '"}',
            "{not json", "[]", "null",
        ]
        for bad in bad_values:
            with self.subTest(bad=bad[:40]):
                idx, out = read([dict(row(30, "UniqueId", ONE), value_str=bad)])
                self.assertNotEqual(out[0]["status"], "decoded")
                self.assertIsNone(out[0]["value"])
                self.assertIsNone(idx.resolve(ONE, AT, 1))
                for private in (ONE, TWO, bad, account(ONE).hex()):
                    self.assertNotIn(private, repr(out))

    def test_other_typed_columns_remain_fail_closed(self):
        typed = projection()
        for extra in ({"value_i64": 1}, {"value_bool": True}, {"value_f64": 1.0}):
            with self.subTest(extra=extra):
                idx, out = read([dict(row(30, "UniqueId", ONE), value_str=typed, **extra)])
                self.assertNotEqual(out[0]["status"], "decoded")
                self.assertIsNone(idx.resolve(ONE, AT, 1))
                self.assertNotIn(typed, repr(out))
        for item in records():
            if item["field_name"] == "UniqueId":
                continue
            with self.subTest(field=item["field_name"], actor=item["actor_net_guid"]):
                idx, out = read([dict(item, value_str=typed)])
                self.assertNotEqual(out[0]["status"], "decoded")
                self.assertNotIn(typed, repr(out))

    def test_renamed_identity_cuts_an_earlier_binding(self):
        for name in ("Renamed", "Owner", "SpawnedCharacter"):
            idx, out = read(records() + [dict(row(90, "UniqueId", TWO), field_name=name)])
            self.assertTrue(out[-1]["redacted"])
            self.assertEqual(out[-1]["status"], "combat_identity_name")
            self.assertIsNotNone(idx.resolve(TWO, AT, 11))
            self.assertIsNone(idx.resolve(TWO, AT, 12))
            self.assertIsNotNone(idx.resolve(ONE, AT, 12))

    def test_priors_only_redacted_in_both_forms(self):
        idx, out = read()
        self.assertEqual({r["status"] for r in out}, {"decoded"})
        self.assertNotIn(ONE, repr(out))
        self.assertNotIn(account(TWO).hex(), repr(out))
        self.assertIsNone(idx.resolve(TWO, AT, 1))
        self.assertEqual(idx.resolve(TWO, AT, 2), {"player_state_net_guid": 90, "identity_row_ordinal": 1})
        self.assertIsNone(idx.resolve(TWO, dict(time_ms=29, packet_id=10), 8))
        self.assertIsNone(idx.resolve(TWO, dict(time_ms=100, packet_id=4), 8))
        self.assertIsNone(idx.resolve("absent", AT, 100))
        self.assertEqual(idx.body(80, AT, 11), {"player_state_net_guid": 90, "player_state_row_ordinal": 8,
                                               "spawned_row_ordinal": 9, "character_net_guid": 80})
        self.assertIsNone(idx.body(100, AT, 11))
        self.assertIsNone(idx.body(80, AT, 9))
        self.assertIsNone(idx.reporter(40, AT, 4))
        self.assertEqual(idx.reporter(40, AT, 6), {"controller_net_guid": 150, "player_state_net_guid": 30,
                                                   "owner_row_ordinal": 4, "player_owner_row_ordinal": 3})
        self.assertEqual(idx.player_id(90, AT, 4), 4)

    def test_supersession_clear_and_conflict(self):
        idx, out = read(records() + [row(90, "SpawnedCharacter", 0), row(90, "Owner", 150),
                                     row(30, "UniqueId", TWO), row(40, "Owner", 0)])
        self.assertIsNotNone(idx.body(80, AT, 11))
        self.assertIsNone(idx.body(80, AT, 12))
        self.assertIsNotNone(idx.reporter(40, AT, 12))
        self.assertIsNone(idx.reporter(40, AT, 13))
        self.assertIsNone(idx.reporter(40, AT, 15))
        self.assertIsNone(idx.resolve(ONE, AT, 14))
        self.assertIsNone(idx.resolve(TWO, AT, 14))
        self.assertEqual(out[-1]["value"], 0)
        idx, _ = read(records() + [row(30, "SpawnedCharacter", 80)])
        self.assertIsNone(idx.body(80, AT, 12))

    def test_invalid_write_cuts_its_stream_and_does_not_leak(self):
        for actor_id, name, value, check in ((90, "UniqueId", TWO, lambda s: s.resolve(TWO, AT, 12)),
                                              (80, "PlayerState", 90, lambda s: s.body(80, AT, 12)),
                                              (90, "SpawnedCharacter", 80, lambda s: s.body(80, AT, 12)),
                                              (40, "Owner", 150, lambda s: s.reporter(40, AT, 12)),
                                              (90, "PlayerId", 4, lambda s: s.player_id(90, AT, 12))):
            for key, item in (("bit_count", 3), ("compatible_checksum", 2), ("handle", 0),
                              ("object_net_guid", 42), ("channel_index", 77), ("group_path", "other")):
                with self.subTest(name=name, key=key):
                    idx, out = read(records() + [row(actor_id, name, value) | {key: item}])
                    self.assertNotEqual(out[-1]["status"], "decoded")
                    self.assertIsNone(check(idx))
                    self.assertNotIn(account(TWO).hex(), repr(out))

    def test_only_complete_declared_actor_writes(self):
        for item in records():
            bad = declarations()
            del bad[item["group_path"]][item["handle"]]
            self.assertNotEqual(read([item], declared=bad)[1][0]["status"], "decoded")
            self.assertNotEqual(read([item], build=BUILD + "X")[1][0]["status"], "decoded")
            self.assertNotEqual(read([item | {"packet_id": 0}])[1][0]["status"], "decoded")
            self.assertNotEqual(read([item | {"value_i64": 561}])[1][0]["status"], "decoded")

    def test_aggregate_writes_preserve_multiple_values_and_delays(self):
        src = [row(90, "AggregateAssists", 2), row(90, "AggregateAssists", 3),
               row(90, "AggregateDeaths", 4), row(90, "AggregateAssists", 5, tm=31)]
        idx, out = read(src)
        self.assertEqual([r["value"] for r in out], [2, 3, 4, 5])
        self.assertEqual([r["physical_row_ordinal"] for r in idx.scores(90, "AggregateAssists", 30)], [0, 1])
        self.assertEqual(idx.scores(90, "AggregateKills", 30), [])
        self.assertEqual(idx.scores(90, "AggregateDeaths", 30)[0]["value"], 4)
        for reg in ({}, {92: ("BasicCombatStatsComponent", 30)}, {92: ("PlayerMatchStatsComponent", 90)}):
            idx, out = read(src, registry=reg)
            self.assertNotEqual(out[0]["status"], "decoded")
            self.assertEqual(idx.scores(90, "AggregateAssists", 30), [])
        self.assertNotEqual(read([src[0] | {"value_i64": 123}])[1][0]["status"], "decoded")

    def test_one_boundaries_for_missing_simultaneous_and_conflicting_history(self):
        idx = roster.Roster(BUILD, declarations(), REGISTRY, Actors(ACTORS))
        at = dict(AT)
        self.assertEqual(idx._one("UniqueId", ONE, at, 1), (None, None))
        self.assertEqual(idx._one("UniqueId", 0, at, 1), (None, None))
        idx.history[30, "UniqueId"].append((3, 100, 12, ONE))
        self.assertEqual(idx._one("UniqueId", ONE, at, 3), (None, None))
        self.assertEqual(idx._one("UniqueId", ONE, at, 4), (30, 3))
        self.assertEqual(idx._one("UniqueId", ONE, dict(at, time_ms=99), 4), (None, None))
        self.assertEqual(idx._one("UniqueId", ONE, dict(at, packet_id=11), 4), (None, None))
        idx.history[90, "UniqueId"].append((4, 100, 12, ONE))
        self.assertEqual(idx._one("UniqueId", ONE, at, 4), (30, 3))
        self.assertEqual(idx._one("UniqueId", ONE, at, 5), (None, None))
        idx.history[30, "UniqueId"].append((5, 100, 12, TWO))
        idx.history[90, "UniqueId"].clear()
        self.assertEqual(idx._one("UniqueId", ONE, at, 6), (None, None))
        self.assertEqual(idx._one("UniqueId", TWO, at, 6), (30, 5))
        idx.history[30, "UniqueId"].append((6, 100, 12, None))
        self.assertEqual(idx._one("UniqueId", TWO, at, 7), (None, None))

    def test_one_checks_live_actor_lifetime_and_history_without_caching(self):
        idx = roster.Roster(BUILD, declarations(), REGISTRY, Actors(ACTORS))
        at = dict(AT)
        idx.history[30, "UniqueId"].append((1, 100, 12, ONE))
        idx.history[90, "UniqueId"].append((2, 100, 12, ONE))
        self.assertEqual(idx._one("UniqueId", ONE, at, 3), (None, None))
        idx.actors.conflicts.add(30)
        self.assertEqual(idx._one("UniqueId", ONE, at, 3), (90, 2))
        idx.actors.conflicts.clear()
        idx.actors.closes[30] = dict(packet_id=12, time_ms=100, channel_index=4)
        self.assertEqual(idx._one("UniqueId", ONE, at, 3), (None, None))
        idx.actors.closes[30]["channel_index"] = 99
        self.assertEqual(idx._one("UniqueId", ONE, at, 3), (90, 2))
        del idx.actors.closes[30]
        idx.history.pop((90, "UniqueId"))
        self.assertEqual(idx._one("UniqueId", ONE, at, 3), (30, 1))
        del idx.history[30, "UniqueId"]
        self.assertEqual(idx._one("UniqueId", ONE, at, 3), (None, None))

    def test_same_checksum_in_another_class_cannot_create_a_roster_link(self):
        bad = declarations()
        bad[OEPI][14] = ("PlayerState", 3964024390)
        idx, out = read(records() + [row(40, "PlayerState", 90)], declared=bad)
        self.assertNotEqual(out[-1]["status"], "decoded")
        self.assertIsNone(idx.body(40, AT, 12))
        for sample in (*records(), row(90, "AggregateAssists", 3)):
            self.assertNotEqual(read([sample | {"value_bool": True}])[1][0]["status"], "decoded")
