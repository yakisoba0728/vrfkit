"""A controlled pawn is a distinct object with its own PlayerState write."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from combat_actors import Roster
import controlled_pawns as wire
from movement_evidence import Actors
from wire_fixtures import field_row, packed

BUILD = "++Ares-Core+release-13.11"
STATE = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
SWIFT = ("/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/"
         "Swiftplay_EoRCredits_PlayerState.Swiftplay_EoRCredits_PlayerState_C")
PC = "/Game/Characters/Hunter/Hunter_PC.Hunter_PC_C"
PAWN = "/Game/Characters/Hunter/S0/Ability_E/Drone/Pawn_Hunter_E_Drone.Pawn_Hunter_E_Drone_C"
OWNER, INST, PS, BODY = "Owner", "Instigator", "PlayerState", "SpawnedCharacter"
FIELDS = {OWNER: (11, 1022089157), INST: (13, 220456479), PS: (14, 3964024390), BODY: (198, 1413303948)}
CLASSES = {20: STATE, 24: STATE, 40: PC, 44: PC, 60: PAWN}


def row(a, key, v, i, *, classes=CLASSES, **changes):
    h, crc = FIELDS[key]
    data = packed(v)
    f = field_row(time_ms=i, packet_id=i, actor_net_guid=a, channel_index=a // 2, field_name=key, handle=h,
                  compatible_checksum=crc, group_path=classes[a], raw_bits=data, bit_count=len(data) * 8)
    return f | changes


def clock(i):
    return {"packet_id": i, "time_ms": i}


def prepare(*, classes=CLASSES, build=BUILD, omit=(), more=(), delta=None, stripped=None):
    opened = [dict(event="open", actor_net_guid=a, class_path=g, channel_index=a // 2, packet_id=1, time_ms=2)
              for a, g in classes.items()]
    actors = Actors([*opened, *more], include_static=True)
    decl = {g: {h: (k, crc) for k, (h, crc) in FIELDS.items()} for g in classes.values()}
    if stripped:
        del decl[classes[60]][stripped]
    roster = Roster(build, decl, {}, actors)
    result = wire.Possession(roster)
    events = [(9, 20, OWNER, 12), (10, 40, OWNER, 12), (11, 20, BODY, 40), (12, 40, PS, 20),
              (30, 60, OWNER, 12), (31, 60, INST, 40), (32, 60, PS, 20)]
    for i, a, key, value in events:
        if i not in omit:
            f = row(a, key, value, i, classes=classes) | (delta or {}).get(i, {})
            if key == BODY or (key == PS and a == 40):
                roster.observe(i, f)
            else:
                result.observe(i, f)
    return result


def find(**options):
    return prepare(**options).resolve(60, clock(50), 50)


class PawnTests(unittest.TestCase):
    def test_malformed_keys_or_typed_rivals_break_every_link_in_the_chain(self):
        for index in (9, 10, 30, 31, 32):
            for change in ({"value_bool": False}, {"value_f64": 0.}, {"value_str": ""},
                           {"channel_index": float({9: 10, 10: 20}.get(index, 30))}):
                with self.subTest(index=index, change=change):
                    self.assertIsNone(find(delta={index: change}))
        for key in ("handle", "compatible_checksum"):
            with self.subTest(key=key):
                self.assertIsNone(find(delta={32: {key: float(row(60, PS, 20, 32)[key])}}))

    def test_matching_sources_earlier_than_the_observation(self):
        h = prepare()
        self.assertIsNone(h.resolve(60, clock(32), 32))
        self.assertIsNone(h.resolve(60, clock(31), 50))
        self.assertIsNone(h.resolve(40, clock(50), 50))
        found = h.resolve(60, clock(32), 33)
        body = dict(character_net_guid=40, player_state_net_guid=20, player_state_row_ordinal=12,
                    spawned_row_ordinal=11)
        self.assertEqual(found, dict(source_body=body, pawn_net_guid=60, pawn_class=PAWN, pawn_open_ordinal=4,
                                     shared_owner_net_guid=12, pawn_owner_row_ordinal=30, body_owner_row_ordinal=10,
                                     state_owner_row_ordinal=9, pawn_player_state_row_ordinal=32,
                                     instigator_row_ordinal=31))
        self.assertEqual(list(h.registrations()), [dict(pawn_net_guid=60, player_state_row_ordinal=32, evidence=found)])
        self.assertEqual(find(classes=CLASSES | {20: SWIFT}), found)

    def test_pawn_families_and_source_classes(self):
        base = "/Game/Characters/"
        for agent, slot, pawn in (("Guide", "Q", "Pawn_Guide_Q_PossessableScout"),
                                  ("Gumshoe", "Q", "Pawn_Gumshoe_Q_PossessableCamera"),
                                  ("Gumshoe", "E", "Pawn_Gumshoe_E_PossessableCamera"),
                                  ("Cashew", "4", "Pawn_Cashew_4_Spider_LockOn"),
                                  ("AggroBot", "X", "Pawn_Aggrobot_RollyPolly")):
            cls = base + agent + "/S0/Ability_" + slot + "/" + pawn + "." + pawn + "_C"
            classes = CLASSES | {60: cls}
            self.assertIsNone(find(classes=classes))
            pc = base + agent + "/" + agent + "_PC." + agent + "_PC_C"
            self.assertEqual(find(classes=classes | {40: pc})["pawn_class"], cls)
            self.assertFalse(wire.relevant(row(60, OWNER, 12, 44, group_path=cls + "X")))

    def test_post_death_and_targeting_forms_have_character_suffixes(self):
        for agent, form in (("Smonk", "Smonk_PostDeath_PC.Smonk_PostDeath_PC_C"),
                            ("Rift", "S0/Ability_X/WorldTargeting/Rift_TargetingForm_PC.Rift_TargetingForm_PC_C")):
            root = "/Game/Characters/" + agent + "/"
            body = root + agent + "_PC." + agent + "_PC_C"
            classes = CLASSES | {40: body, 60: root + form}
            self.assertTrue(wire.relevant(row(60, PS, 20, 32, classes=classes)))
            self.assertFalse(wire.relevant(row(40, PS, 20, 12, classes=classes)))
            record = find(classes=classes)
            self.assertEqual(record["source_body"]["character_net_guid"], 40)
            self.assertEqual(record["pawn_net_guid"], 60)
            self.assertIsNone(find(classes=classes | {40: PC}))
            self.assertIsNone(find(classes=classes, omit=[31]))
            self.assertIsNone(find(classes=classes, delta={11: {"raw_bits": packed(60)}}))
            self.assertIsNone(find(classes=classes | {60: body}))

    def test_all_three_owners_and_both_directions(self):
        for i in (9, 10, 11, 12, 30, 31, 32):
            with self.subTest(omitted=i):
                self.assertIsNone(find(omit=(i,)))
                self.assertIsNone(find(delta={i: dict(compatible_checksum=0)}))
        for i, v in ((9, 14), (10, 14), (30, 14), (31, 44), (32, 24), (32, 0)):
            self.assertIsNone(find(delta={i: dict(raw_bits=packed(v))}))
        for owner in (0, 3, 20, 40, 60):
            with self.subTest(shared_owner=owner):
                self.assertIsNone(find(delta={i: dict(raw_bits=packed(owner)) for i in (9, 10, 30)}))
        h = prepare()
        h.roster.observe(41, row(24, BODY, 40, 41))
        self.assertIsNone(h.resolve(60, clock(50), 50))
        h = prepare()
        h.observe(40, row(24, OWNER, 12, 40))
        h.observe(41, row(60, PS, 24, 41))
        self.assertIsNone(h.resolve(60, clock(50), 50))
        h = prepare()
        h.roster.actors.opens[60]["class_path"] = PC
        self.assertIsNone(h.resolve(60, clock(50), 50))

    def test_rejected_latest_and_cleared_writes(self):
        for a, key, v in ((20, OWNER, 12), (40, OWNER, 12), (60, OWNER, 12), (60, INST, 40), (60, PS, 20)):
            for changes in (dict(handle=15), dict(channel_index=0), dict(time_ms=0), dict(object_net_guid=8),
                            dict(compatible_checksum=None), dict(group_path=SWIFT), dict(value_i64=2),
                            dict(bit_count=7), dict(raw_bits=packed(9))):
                with self.subTest(key=key, changes=changes):
                    h = prepare()
                    f = row(a, key, v, 41, **changes)
                    self.assertNotEqual(h.observe(41, f)["status"], "decoded")
                    self.assertIsNone(h.resolve(60, clock(50), 50))
            h = prepare()
            h.observe(41, row(a, key, 0, 41))
            self.assertIsNone(h.resolve(60, clock(50), 50))
            self.assertIsNotNone(h.resolve(60, clock(40), 40))
        h = prepare()
        h.observe(41, row(60, PS, 20, 41, handle=15))
        self.assertIsNone(list(h.registrations())[-1]["evidence"])

    def test_actor_lifetime_declarations_and_routes(self):
        for a in (60, 40, 20):
            end = dict(actor_net_guid=a, class_path=None, event="close", channel_index=a // 2, packet_id=45, time_ms=45)
            self.assertIsNone(find(more=(end,)))
        for handle in (11, 13, 14):
            self.assertIsNone(find(stripped=handle))
        h = prepare(build="unmeasured")
        self.assertNotEqual(h.observe(50, row(60, PS, 20, 50))["status"], "decoded")
        self.assertFalse(wire.relevant(row(40, INST, 20, 50)))
        self.assertFalse(wire.relevant(row(60, BODY, 20, 50)))
        self.assertTrue(wire.relevant(row(40, OWNER, 12, 50)))
        fake = prepare(classes=CLASSES | {61: PAWN})
        for bad in (row(60, PS, 20, 50, actor_net_guid=61), row(60, PS, 20, 50, actor_net_guid=62),
                    row(40, INST, 20, 50), row(20, OWNER, 12, 50, group_path=PC)):
            self.assertNotEqual(fake.observe(50, bad)["status"], "decoded")
