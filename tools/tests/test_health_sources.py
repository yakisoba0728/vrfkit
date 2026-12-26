"""Prove every edge of direct, nested and already closed heal origins."""
from __future__ import annotations

import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import combat_actors
from movement_evidence import Actors
import test_combat_actors as roster
from test_health_history import call, HEAL, DECAY, CHANGE
from wire_fixtures import field_row, packed

import health_sources as src

ROOT = "/Game/Characters/"
HERO = ROOT + "Phoenix/Phoenix_PC.Phoenix_PC_C"
BASE = ROOT + "Phoenix/S0/Ability_Q/Production/"
AREA = BASE + "GameObject_Phoenix_Q_FlameWallManager_Production.GameObject_Phoenix_Q_FlameWallManager_Production_C"
PROJECTILE = BASE + "Projectile_Phoenix_Q_FlameWall_ThroughWall.Projectile_Phoenix_Q_FlameWall_ThroughWall_C"
WALL = BASE + "Ability_Phoenix_Q_FireballWall_Production.Ability_Phoenix_Q_FireballWall_Production_C"
FIRE = ROOT + "Phoenix/S0/Ability_4/Production/"
MOLTEN = FIRE + "NewMolotov/Patch_Phoenix_MolotovFire.Patch_Phoenix_MolotovFire_C"
ORB = FIRE + "Ability_Phoenix_4_Molotov_Production.Ability_Phoenix_4_Molotov_Production_C"
TIME = "ReplayLastTransformUpdateTimeStamp"
SLOTS = {"Owner": (11, 1022089157), "Instigator": (13, 220456479), TIME: (26, 1381193882)}
OPEN = {**roster.PATHS, 20: roster.actor(20, 3, HERO),
        **{a: roster.actor(a, a // 2, path)
           for a, path in ((210, ORB), (212, MOLTEN), (220, WALL), (222, PROJECTILE), (224, AREA))}}
CLOSE = dict(OPEN[222], event="close", time_ms=400, packet_id=11)


def sample(a, key, v, *, packet=6, time=40, **extra):
    marker = OPEN[a]
    data = struct.pack("<f", v) if key == TIME else packed(v)
    h, crc = SLOTS[key]
    row = field_row(actor_net_guid=a, channel_index=marker["channel_index"], object_net_guid=None,
                    group_path=marker["class_path"], field_name=key, raw_bits=data, bit_count=8 * len(data),
                    handle=h, compatible_checksum=crc, time_ms=time, packet_id=packet,
                    **{"value_f64" if key == TIME else "value_i64": v})
    return {**row, **extra}


def clock(tm=500, value=15.5, a=80, **extra):
    return sample(a, TIME, value, packet=16, time=tm, **extra)


def inputs():
    writes = [row.copy() for row in roster.records()[6:10]]
    writes[1]["group_path"] = HERO
    writes.extend([sample(20, "Owner", 150), sample(30, "Owner", 150)])
    for actor, owner in ((210, 20), (212, 210), (220, 20), (222, 220), (224, 222)):
        writes.extend([sample(actor, "Owner", owner), sample(actor, "Instigator", 20)])
    return list(enumerate(writes)) + [(602, clock())]


def sources(rows=None, *, extra=(CLOSE,), build=roster.BUILD, drop=None, opened=None, calls=()):
    paths = roster.declarations()
    paths[HERO] = paths[roster.PC].copy()
    for entry in OPEN.values():
        paths.setdefault(entry["class_path"], {}).update({h: (k, v) for k, (h, v) in SLOTS.items()})
    if drop is not None:
        del paths[drop[0]][drop[1]]
    actors = Actors([*(opened or OPEN).values(), *extra])
    view = src.Sources(combat_actors.Roster(build, paths, {}, actors), calls)
    seen = [view.observe(i, r) for i, r in (inputs() if rows is None else rows)]
    return view, seen


def event(cause=210, pawn=20, controller=150, fn=HEAL, seq=15, tm=500):
    item = call(seq, fn, [(84, 50., 2.)], time=tm, channel=7)
    params = item["parameters"]
    if fn == CHANGE:
        params["Character"] = 80
    else:
        if pawn is not None:
            params["EventInstigatorPawn"] = pawn
        if controller is not None:
            params["EventInstigator"] = controller
        if cause is not None:
            params["HealCauser" if fn == HEAL else "DecayCauser"] = cause
    return item


class TestSources(unittest.TestCase):
    def test_distinct_recipient_instigator_and_controller(self):
        reader, writes = sources()
        self.assertEqual({r["status"] for r in writes}, {"decoded"})
        self.assertEqual(writes[10]["value"], 20)
        self.assertEqual(writes[10]["raw_bits_hex"], packed(20).hex())
        for fn in (HEAL, DECAY):
            record = reader.describe(event(fn=fn))
            self.assertEqual(record["first_row_ordinal"], 450)
            self.assertEqual(record["recipient"], dict(character_net_guid=80, player_state_net_guid=90,
                                                       player_state_row_ordinal=2, spawned_row_ordinal=3))
            self.assertEqual(record["sender"], dict(character_net_guid=20, player_state_net_guid=30,
                                                    player_state_row_ordinal=1, spawned_row_ordinal=0))
            self.assertEqual(record["controller"], dict(controller_net_guid=150, body_owner_row_ordinal=4,
                                                        state_owner_row_ordinal=5))
            origin = record["origin"]
            self.assertEqual(origin["character_net_guid"], 20)
            self.assertEqual(origin["ability_net_guid"], 210)
            self.assertEqual(origin["steps"], [dict(actor_net_guid=210, class_path=ORB,
                                                    opened_actor_ordinal=list(OPEN).index(210),
                                                    prior_close_actor_ordinal=None, owner_net_guid=20,
                                                    owner_row_ordinal=6, instigator_row_ordinal=7)])

    def test_omitted_null_and_wrong_sender(self):
        reader, _ = sources()
        for k in (None, 0):
            out = reader.describe(event(k, k, k))
            self.assertIsNone(out["sender"])
            self.assertIsNone(out["controller"])
            self.assertIsNone(out["origin"])
            out = reader.describe(event(k))
            self.assertIsNotNone(out["controller"])
            self.assertIsNone(out["origin"])
        for pawn in (100, 80, 0):
            out = reader.describe(event(pawn=pawn))
            self.assertIsNone(out["origin"])
            self.assertIsNone(out["controller"])
        for controller in (100, 0, None):
            out = reader.describe(event(controller=controller))
            self.assertIsNone(out["controller"])
            self.assertIsNotNone(out["origin"])
        row = reader.describe(event(fn=CHANGE))
        self.assertIsNotNone(row["recipient"])
        for key in ("sender", "controller", "origin"):
            self.assertIsNone(row[key])

    def test_all_owners_and_instigators_required_even_after_projectile_close(self):
        for cause, chain, expected in ((212, [212, 210], [8, 6]), (224, [224, 222, 220], [14, 12, 10])):
            read, _ = sources()
            proof = read.describe(event(cause))["origin"]
            self.assertEqual(proof["ability_net_guid"], chain[-1])
            self.assertEqual([step["actor_net_guid"] for step in proof["steps"]], chain)
            self.assertEqual([step["owner_row_ordinal"] for step in proof["steps"]], expected)
            self.assertEqual([step["instigator_row_ordinal"] for step in proof["steps"]], [i+1 for i in expected])
            if cause == 224:
                self.assertEqual(proof["steps"][1]["prior_close_actor_ordinal"], len(OPEN))
                other, _ = sources(extra=[dict(CLOSE, packet_id=17, time_ms=600)])
                self.assertIsNone(other.describe(event(cause))["origin"]["steps"][1]["prior_close_actor_ordinal"])
                other, _ = sources(extra=[dict(CLOSE, packet_id=17, time_ms=500)])
                self.assertIsNone(other.describe(event(cause))["origin"]["steps"][1]["prior_close_actor_ordinal"])
                for t, p in ((510, 12), (470, 18)):
                    other, _ = sources(extra=[dict(CLOSE, packet_id=p, time_ms=t)])
                    self.assertIsNone(other.describe(event(cause))["origin"])
            for i in expected:
                for k in (i, i+1):
                    pairs = inputs()
                    for val in (0, 80, 220, 224):
                        a, key = pairs[k][1]["actor_net_guid"], pairs[k][1]["field_name"]
                        if pairs[k][1]["value_i64"] == val:
                            continue
                        pairs2 = pairs[:k] + [(k, sample(a, key, val))] + pairs[k+1:]
                        self.assertIsNone(sources(pairs2)[0].describe(event(cause))["origin"])
                    self.assertIsNone(sources(pairs[:k]+pairs[k+1:])[0].describe(event(cause))["origin"])

    def test_lifetime_and_class_are_part_of_the_chain(self):
        for ident in (20, 220, 222, 224):
            path = OPEN[ident]["class_path"]
            for change in (dict(class_path=path+"X"), dict(class_path=ORB), dict(packet_id=16), dict(time_ms=501)):
                records = {**OPEN, ident: dict(OPEN[ident], **change)}
                r, _ = sources(opened=records)
                self.assertIsNone(r.describe(event(224))["origin"])
            for bad in (dict(OPEN[ident]), dict(OPEN[ident], event="close", packet_id=4),
                        dict(OPEN[ident], event="close", channel_index=812)):
                r, _ = sources(extra=(bad,))
                self.assertIsNone(r.describe(event(224))["origin"])
            if ident != 222:
                r, _ = sources(extra=(dict(OPEN[ident], event="close", packet_id=7, time_ms=60),))
                self.assertIsNone(r.describe(event(224))["origin"])
        self.assertIsNone(sources()[0].describe(event(220))["origin"])
        self.assertIsNone(sources()[0].describe(event(222))["origin"])

    def test_noninteger_channels_cannot_supply_a_unique_transform_clock(self):
        read, writes = sources([(602, clock(channel_index=7.0))])
        self.assertEqual(writes[0]["status"], "health_evidence_actor")
        self.assertIsNone(read.describe(event())["clock_basis"])

    def test_clock_must_be_unique_allow_later_packet_only_in_same_tick(self):
        read, writes = sources()
        self.assertEqual(writes[-1]["value"], 15.5)
        self.assertEqual(writes[-1]["raw_bits_hex"], struct.pack("<f", 15.5).hex())
        out = read.describe(event())
        self.assertEqual(out["clock_rows"], [602])
        self.assertEqual(out["transform_time"], 15.5)
        self.assertEqual(out["clock_basis"], "unique")
        self.assertEqual(out["clock_row_ordinal"], 602)
        self.assertIsNone(read.describe(event(tm=499))["transform_time"])
        self.assertIsNone(read.describe(dict(event(), channel_index=4))["clock_basis"])
        rejected, _ = sources([(602, clock(handle=22))])
        self.assertIsNone(rejected.describe(event())["clock_basis"])
        self.assertIsNone(rejected.describe(event())["clock_row_ordinal"])
        for row in (clock(), clock(value=15.75), clock(handle=22)):
            read, _ = sources(inputs()+[(612, row)])
            out = read.describe(event())
            self.assertEqual(out["clock_rows"], [602, 612])
            self.assertIsNone(out["transform_time"])
        for row in (clock(tm=501), clock(a=20)):
            read, _ = sources(inputs()[:-1]+[(612, row)])
            out = read.describe(event())
            self.assertEqual(out["clock_rows"], [])
            self.assertIsNone(out["transform_time"])

    def test_utility_clock_does_not_make_a_player(self):
        for hero, slot, cls in (("Pine", "E", "Pawn_Pine_E_RadEater"),
                                ("AggroBot", "Q", "Pawn_Aggrobot_SeekerNade")):
            path = f"/Game/Characters/{hero}/S0/Ability_{slot}/{cls}.{cls}_C"
            row = clock(group_path=path)
            opened = {**OPEN, 80: dict(OPEN[80], class_path=path)}
            decl = {path: {26: (TIME, 1381193882)}}
            reader = src.Sources(combat_actors.Roster(roster.BUILD, decl, {}, Actors(opened.values())))
            self.assertTrue(reader.relevant(row))
            self.assertFalse(reader.relevant(dict(row, field_name="PlayerState")))
            self.assertEqual(reader.observe(400, row)["value"], 15.5)
            proof = reader.describe(event(fn=CHANGE))
            self.assertIsNone(proof["recipient"])
            self.assertEqual(proof["clock_row_ordinal"], 400)

    def test_repeated_clock_needs_an_ordered_bijection(self):
        for fn in (HEAL, DECAY):
            calls = [event(fn=fn, seq=15), event(fn=fn, seq=17)]
            rows = [(463, clock()), (523, dict(clock(value=15.75), packet_id=18))]
            reader, _ = sources(rows, calls=calls)
            for cmd, (i, row) in zip(calls, rows):
                out = reader.describe(cmd)
                self.assertEqual(out["clock_basis"], "alternating")
                self.assertEqual(out["clock_rows"], [463, 523])
                self.assertEqual(out["clock_row_ordinal"], i)
                self.assertEqual(out["transform_time"], row["value_f64"])
            for stream in (calls[:1], calls[::-1], calls+[event(fn=fn, seq=19)],
                           [event(fn=CHANGE, seq=15), event(fn=CHANGE, seq=17)],
                           [event(fn=HEAL, seq=15), event(fn=DECAY, seq=17)],
                           [calls[0], dict(calls[1], status="rejected")],
                           [calls[0], dict(calls[1], channel_index=2)],
                           [calls[0], dict(calls[1], first_row_ordinal=463)],
                           [calls[0], dict(calls[1], packet_id=16)],
                           [calls[0], dict(calls[1], packet_id=18)],
                           [calls[0], dict(calls[1], last_row_ordinal=523)]):
                bad, _ = sources(rows, calls=stream)
                for cmd in stream:
                    got = bad.describe(cmd)
                    self.assertIsNone(got["clock_basis"])
                    self.assertIsNone(got["clock_row_ordinal"])
                    self.assertIsNone(got["transform_time"])
            for row in (clock(value=15.5), clock(value=15.25), clock(handle=25)):
                bad, _ = sources([rows[0], (523, dict(row, packet_id=18))], calls=calls)
                self.assertIsNone(bad.describe(calls[0])["transform_time"])
            self.assertIsNone(reader.describe(event(fn=fn, seq=16))["clock_basis"])

    def test_two_heals_before_each_clock_leave_all_four_unpaired(self):
        calls = [event(seq=j) for j in (14, 15, 17, 18)]
        rows = [(463, clock()), (556, dict(clock(value=15.75), packet_id=19))]
        reader, _ = sources(rows, calls=calls)
        for value in calls:
            out = reader.describe(value)
            self.assertEqual(out["clock_rows"], [463, 556])
            self.assertIsNone(out["clock_row_ordinal"])
            self.assertIsNone(out["transform_time"])

    def test_independent_reciprocal_body_and_controller_witnesses(self):
        for i in range(6):
            pairs = inputs()
            read, _ = sources(pairs[:i]+pairs[i+1:])
            result = read.describe(event())
            self.assertEqual(result["recipient"] is None, i in (2, 3))
            self.assertEqual(result["sender"] is None, i in (0, 1))
            self.assertEqual(result["controller"] is None, i not in (2, 3))
            self.assertIsNotNone(result["origin"])
        for a in (20, 30):
            for v in (0, 100):
                read, _ = sources(inputs()[:-1]+[(99, sample(a, "Owner", v))])
                self.assertIsNone(read.describe(event())["controller"])

    def test_earlier_valid_only_and_rejection_cuts(self):
        entries = inputs()[:-1]
        for n, field in ((4, "controller"), (5, "controller"), (6, "origin"), (7, "origin")):
            for attr, val in (("packet_id", 17), ("time_ms", 501)):
                row = dict(entries[n][1], **{attr: val})
                read, _ = sources(entries + [(300, row)])
                self.assertIsNone(read.describe(event())[field])
            original = entries[n][1]
            bad = sample(original["actor_net_guid"], original["field_name"], 80)
            for index in (450, 500):
                read, _ = sources(entries + [(index, bad)])
                self.assertIsNotNone(read.describe(event())[field])
            for val in (0, 80):
                different = sample(original["actor_net_guid"], original["field_name"], val)
                read, _ = sources(entries + [(200, different)])
                self.assertIsNone(read.describe(event())[field])

    def test_invalid_write_is_preserved_but_proves_nothing(self):
        for n, key in ((4, "controller"), (5, "controller"), (6, "origin"), (7, "origin"), (-1, "transform_time")):
            pairs = inputs()[:-1]
            index, row = inputs()[n]
            checks = [("bit_count", 3), ("compatible_checksum", 0), ("channel_index", 17),
                      ("group_path", "other"), ("group_path", WALL), ("object_net_guid", 32), ("handle", 17),
                      ("value_bool", False), ("value_str", ""), ("value_i64", 9),
                      ("value_f64", 23.)]
            if n == -1:
                checks.extend([("raw_bits", struct.pack("<f", float("nan"))), ("value_f64", 15)])
            else:
                checks.extend([("value_i64", float(row["value_i64"])),
                               ("raw_bits", packed(row["value_i64"]+1))])
            for attr, val in checks:
                with self.subTest(index=index, attr=attr, val=val):
                    invalid = dict(row, **{attr: val})
                    read, seen = sources(pairs+[(97, invalid)])
                    self.assertNotEqual(seen[-1]["status"], "decoded")
                    self.assertIsNone(seen[-1]["value"])
                    self.assertEqual(seen[-1]["raw_bits_hex"], invalid["raw_bits"].hex())
                    self.assertIsNone(read.describe(event())[key])
            for options in (dict(drop=(row["group_path"], row["handle"])), dict(build=roster.BUILD+"X")):
                read, seen = sources(**options)
                self.assertNotEqual(seen[n]["status"], "decoded")
                self.assertIsNone(read.describe(event())[key])

    def test_select_only_required_history(self):
        read, _ = sources()
        for _, row in inputs():
            self.assertTrue(read.relevant(row))
        for row in (roster.records()[0], sample(90, "Instigator", 20), sample(80, "Instigator", 20),
                    sample(80, "Owner", 150), sample(210, TIME, 0.5), sample(30, TIME, 1.5),
                    sample(210, "Owner", 20, actor_net_guid=800), sample(20, "Owner", 150, field_name=None)):
            self.assertFalse(read.relevant(row))
        for x in (sample(210, "Owner", 21, value_i64=None), sample(30, "Owner", 151)):
            self.assertNotEqual(read.observe(720, x)["status"], "decoded")

    def test_observe_records_and_retained_evidence_ignore_input_mutation(self):
        pairs = inputs()[:-1] + [(602, clock(value=10.015625))]
        read, seen = sources(pairs)
        original, proof = dict(seen[6]), read.describe(event())
        self.assertEqual(proof["transform_time"], 10.015625)
        for _, row in pairs:
            row.update(actor_net_guid=999, field_name="Owner", time_ms=0, packet_id=0, channel_index=0,
                       group_path="mutated", raw_bits=b"", value_i64=0, value_f64=float("nan"))
        self.assertEqual(seen[6], original)
        self.assertEqual(read.describe(event()), proof)

    def test_redacted_protected_slot_cuts_history_without_leaking_bits(self):
        raw = b"\xde\xad\xbe\xef"
        protected = dict(sample(30, "Owner", 150), group_path=roster.PS, handle=20,
                         compatible_checksum=1496955607, raw_bits=raw, bit_count=8 * len(raw))
        read, seen = sources(inputs() + [(97, protected)])
        self.assertTrue(seen[-1]["redacted"])
        self.assertIsNone(seen[-1]["value"])
        self.assertIsNone(seen[-1]["raw_bits_hex"])
        self.assertNotIn(raw.hex(), repr((seen, read.__dict__)))
        proof = read.describe(event())
        self.assertIsNone(proof["controller"])
        self.assertIsNotNone(proof["origin"])


if __name__ == "__main__":
    unittest.main()
