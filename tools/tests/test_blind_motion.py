"""Exact actor / tick windows, physical ordinals and prior crouch writes."""
from __future__ import annotations

from types import SimpleNamespace

from support import TempDirTestCase, write_rows
from blind_assets import DECOY, GUIDE
from blind_fixtures import BODY, MODERN, actor
from blind_motion import Motion
from movement_evidence import Actors
from wire_fixtures import FIELD_SCHEMA, field_row

HELD = "bCrouchHeld"
CRC = 1111509696
PHOENIX = "BlindConfig_Phoenix_E_Flash_C"


def roster():
    return SimpleNamespace(build=MODERN, actors=Actors([actor()]), declared={BODY: {58: (HELD, CRC)}})


def hold(**edits):
    return field_row(dict(actor_net_guid=200, channel_index=7, object_net_guid=None, time_ms=710, packet_id=40,
                          group_path=BODY, field_name=HELD, handle=58, compatible_checksum=CRC,
                          raw_bits=b"\1", bit_count=1, value_bool=True), **edits)


def sample(tick, **edits):
    step = tick - 127
    return dict(dict(time_ms=1000+8*step, packet_id=61+5*step, character_net_guid=200, timestamp=tick,
                     pos_x=0., pos_y=0., pos_z=0., yaw=0., pitch=0.), **edits)


def entry(**edits):
    body = {"character_net_guid": 200}
    return dict(dict(checkpoint_index=None, invalidated_at=None, actor_net_guid=200,
                     first_parent_ordinal=20, time_ms=1000, packet_id=60, config_path=PHOENIX,
                     participants=dict(target=dict(controlled_pawn=None, body=body)),
                     effects=dict(location=(1500., 0., 58.), play_row=10),
                     values=dict(StartNetMovementTime=1., InitialDuration=1.25, CausingActor=130)), **edits)


def observations(moves, fields=(), r=None):
    return Motion(r or roster(), enumerate(fields), enumerate(moves))


class PoseTests(TempDirTestCase):
    def test_exact_clocks_repeat_and_displaced_control(self):
        out = self.tmp()
        fields = [field_row(field_name="other"), hold(actor_net_guid=204), hold(), hold(time_ms=2000, packet_id=90),
                  hold(time_ms=2001, packet_id=91, field_name="other")]
        # Move the last hold after the write in physical field order too.
        e = entry(first_parent_ordinal=3)
        write_rows(out / "fields.parquet", fields, FIELD_SCHEMA, row_group_size=1)
        moves = [sample(126), sample(127), sample(128, character_net_guid=204), sample(128),
                 sample(143), sample(144, yaw=180.), sample(128, time_ms=15000, packet_id=500)]
        write_rows(out / "movement.parquet", moves, row_group_size=2)
        motion = Motion.read(out, roster(), [e])
        self.assertEqual([r["physical_row_ordinal"] for r in motion.holds], [2, 3, 4])
        self.assertEqual(motion.holds[2]["status"], "movement_write_scope")
        self.assertEqual(motion.holds[0]["raw_bits_hex"], "01")
        result = motion.compare(e)
        self.assertEqual(result["pose"]["last_hold_ordinal"], 2)
        self.assertEqual(result["pose"]["height_cm"], 58.)
        a, b = result["aligned"], result["shifted"]
        self.assertEqual([x["movement_row_ordinal"] for x in a["samples"]], [1, 3])
        self.assertEqual([x["movement_row_ordinal"] for x in b["samples"]], [4, 5])
        self.assertEqual(a["view"]["duration_s"], 1.5)
        self.assertAlmostEqual(a["difference_s"], .25)
        self.assertAlmostEqual(b["difference_s"], .03-1.25)
        self.assertEqual(a["status"], "compared")
        self.assertEqual(b["tick"], 144)

    def test_motion_conflicts_do_not_choose_a_nearest_row(self):
        before, current = sample(127), sample(128)
        for rows in ([before], [current], [current, before], [before, current, current], [before, before, current],
                     [before, sample(128, time_ms=999)], [before, sample(128, time_ms=1300)],
                     [before, sample(128, packet_id=59)], [before, sample(128, character_net_guid=44)],
                     [before, sample(128, yaw=float("inf"))], [before, sample(128, pos_x=None)]):
            with self.subTest(rows=rows):
                aligned = observations(rows).compare(entry())["aligned"]
                self.assertIsNone(aligned["view"])
                self.assertIsNone(aligned["difference_s"])
        r = roster()
        r.actors.closes[200] = dict(time_ms=1001, packet_id=61, channel_index=7)
        self.assertIsNone(observations([before, current], r=r).compare(entry())["aligned"]["view"])

    def test_boolean_and_text_poses_do_not_become_angle_or_position_evidence(self):
        for name in ("pos_x", "pos_y", "pos_z", "yaw", "pitch"):
            for bad in (False, "0"):
                with self.subTest(name=name, value=bad):
                    pair = [sample(127), sample(128, **{name: bad})]
                    aligned = observations(pair, [hold()]).compare(entry())["aligned"]
                    self.assertEqual(aligned["status"], "invalid_sample")
                    self.assertIsNone(aligned["view"])

    def test_priors_only_direct_actor_only(self):
        moves = [sample(127), sample(128)]
        bad = hold(bit_count=2)
        for field in (bad, hold(value_i64=1), hold(value_bool=None), hold(raw_bits=b"\3"),
                      hold(compatible_checksum=1), hold(field_name="other"), hold(packet_id=62)):
            result = observations(moves, [field]).compare(entry())
            self.assertIsNone(result["pose"])
            self.assertIsNone(result["aligned"]["view"])
        motion = observations(moves, [hold(), bad])
        self.assertIsNone(motion.holds[1]["raw_bits_hex"])
        self.assertIsNotNone(motion.compare(entry(first_parent_ordinal=1))["aligned"]["view"])
        self.assertIsNone(motion.compare(entry())["aligned"]["view"])
        for e in (entry(checkpoint_index=0), entry(invalidated_at=21), entry(participants=None),
                  entry(participants=dict(target=None)), entry(effects=dict(location=None, play_row=None)),
                  entry(participants=dict(target=dict(controlled_pawn={"id": 8}, body={"character_net_guid": 200}))),
                  entry(participants=dict(target=dict(controlled_pawn=None, body={"character_net_guid": 2})))):
            self.assertIsNone(motion.compare(e))
        self.assertFalse(Motion.read(self.tmp(), roster(), [entry(checkpoint_index=0)]).holds)

    def test_dictionary_encoded_hold_names_select_the_same_rows(self):
        e = entry()
        fields = [field_row(), hold(actor_net_guid=204), hold(), hold(time_ms=2000, packet_id=90),
                  hold(time_ms=2001, packet_id=91, compatible_checksum=1)]
        moves = [sample(127), sample(128)]
        results = []
        for encoded in (False, True):
            out = self.tmp()
            write_rows(out / "fields.parquet", fields, FIELD_SCHEMA,
                       dictionary=("field_name",) if encoded else (), row_group_size=2)
            write_rows(out / "movement.parquet", moves, row_group_size=1)
            motion = Motion.read(out, roster(), [e])
            results.append((motion.holds, motion.compare(e)))
        self.assertEqual(results[0], results[1])
        self.assertEqual([r["physical_row_ordinal"] for r in results[0][0]], [2, 3, 4])

    def test_missing_group_path_closes_the_input(self):
        out = self.tmp()
        schema = FIELD_SCHEMA.remove(FIELD_SCHEMA.get_field_index("group_path"))
        write_rows(out / "fields.parquet", [hold()], schema)
        write_rows(out / "movement.parquet", [sample(127), sample(128)])
        with self.assert_parquet_error(KeyError, "group_path"):
            Motion.read(out, roster(), [entry()])

    def test_malformed_movement_integers_are_rejected(self):
        cases = [("time_ms", 1000.5), ("packet_id", -1), ("character_net_guid", 200.0),
                 ("timestamp", 127.0), ("timestamp", 2**32 + 127)]
        for column, value in cases:
            with self.subTest(column=column, value=value):
                out = self.tmp()
                write_rows(out / "fields.parquet", [hold()], FIELD_SCHEMA)
                write_rows(out / "movement.parquet", [sample(127) | {column: value}, sample(128)])
                with self.assert_parquet_error(ValueError):
                    Motion.read(out, roster(), [entry()])

    def test_age_and_heading_require_the_same_source(self):
        motion = observations([sample(127), sample(128)])
        guide = entry(config_path=GUIDE.config[0])
        decoy = entry(config_path=DECOY.config[0])
        track = dict(status="decoded", actor_net_guid=130, age_ms=0, class_path=GUIDE.causers[0],
                     projectile_net_guid=128)
        cue = dict(status="decoded", event=dict(source_net_guid=130, yaw_degrees=180.,
                                                container_path="FXC_Stealth_4_FlashExplosion_C"))
        for e in (guide, decoy):
            self.assertIsNone(motion.compare(e)["aligned"]["view"])
        view = motion.compare(guide, track=track)["aligned"]["view"]
        self.assertEqual(view["flight_ms"], 0)
        self.assertEqual(motion.compare(decoy, cue=cue)["aligned"]["view"]["heading_degrees"], 180.)
        for k, v in (("actor_net_guid", 132), ("status", "invalid"), ("projectile_net_guid", None),
                     ("class_path", "other")):
            self.assertIsNone(motion.compare(guide, track=track | {k: v})["aligned"]["view"])
        for k, v in (("source_net_guid", 132), ("container_path", "other")):
            other = dict(cue, event=cue["event"] | {k: v})
            self.assertIsNone(motion.compare(decoy, cue=other)["aligned"]["view"])
