"""A single complete movement window can encode two different rotators."""
import json
import math

from support import CONSOLE_CASES, TempDirTestCase, replace_column_value, run_cli, write_rows
from wire_fixtures import BitWriter, FIELD_SCHEMA, field_row
import check_spawn_rotations as check

GROUP = "/Game/Characters/Cable/S0/Ability_4/Projectile_NetToss_Underhand.Projectile_NetToss_Underhand_C"
DEGREES = 360 / 256
BYTE = (16 * DEGREES, 60 * DEGREES, 0.)
SHORT = ((16 + (1 << 8) + (60 << 9)) * 360 / 65536, 0., 0.)


def motion(axes=True, xyz=(1200, -6200, 850)):
    bits = BitWriter().write(0, 4).write(64 + 16, 7)
    for v in xyz:
        bits.write(v, 16)
    if axes == "short":
        bits.write(0, 1).write(1, 1).write(1024, 16).write(0, 1)
    elif axes:
        # Two byte components OR one short. Both stop at bit 78.
        bits.write(1, 1).write(16, 8).write(1, 1).write(60, 8).write(0, 1)
    else:
        bits.write(0, 3)
    bits.write(64 + 12, 7)
    for v in (200, 500, -10):
        bits.write(v, 12)
    return bits.to_bytes()


def sample(face=BYTE, *, axes=True, scale=1):
    coord = dict(time_ms=10, packet_id=7, channel_index=9, actor_net_guid=40)
    actor = dict(**coord, event="open", class_path=GROUP, spawn_x=1200. / scale,
                 spawn_y=-6200. / scale, spawn_z=850. / scale,
                 spawn_pitch=face[0], spawn_yaw=face[1], spawn_roll=face[2],
                 spawn_vx=200.2, spawn_vy=500.5, spawn_vz=-10.)
    raw, n = motion(axes)
    rendered = dict(location=dict(x=1200 / scale, y=-6200 / scale, z=850 / scale),
                    rotation=dict(zip(("pitch", "yaw", "roll"), face)),
                    linear_velocity=dict(x=200, y=500, z=-10),
                    angular_velocity=None, simulated_physics_sleep=False, rep_physics=False,
                    server_frame=None, server_physics_handle=None)
    field = field_row(**coord, group_path=GROUP, field_name="ReplicatedMovement", handle=10,
                      compatible_checksum=2749104612, bit_count=n, raw_bits=raw, value_str=json.dumps(rendered))
    return actor, field


class RotationTests(TempDirTestCase):
    def check(self, actors, fields, *args, dictionary=False, row_group_size=None):
        root = self.tmp()
        (root / "manifest.json").write_text("{}", encoding="utf-8")
        write_rows(root / "actors.parquet", actors,
                   dictionary=("class_path", "event") if dictionary else (), row_group_size=row_group_size)
        write_rows(root / "fields.parquet", fields, FIELD_SCHEMA,
                   dictionary=("group_path", "field_name", "value_str") if dictionary else (),
                   row_group_size=row_group_size)
        code, out, err = run_cli(check.main, root, *args)
        self.assertTrue(out, err)
        return code, json.loads(out)

    def test_dictionary_encoded_columns_and_row_groups_match_plain(self):
        actor, field = sample()
        other_actor, other_field = sample()
        other_actor["actor_net_guid"] = other_field["actor_net_guid"] = 42
        actors, fields = [actor, other_actor], [field, other_field, dict(field, time_ms=12)]
        plain = self.check(actors, fields, "--compare-typed")
        self.assertEqual(self.check(actors, fields, "--compare-typed", dictionary=True,
                                    row_group_size=1), plain)

    def test_partial_or_nonfinite_spawn_anchors_are_skipped(self):
        actor, field = sample()
        actors, fields = [actor], [field]
        for i, change in enumerate((dict(spawn_x=None), dict(spawn_vy=math.inf),
                                    dict(spawn_pitch=math.nan), dict(spawn_vz=-math.inf)), 1):
            bad_actor, bad_field = sample()
            bad_actor.update(change, actor_net_guid=40 + i)
            bad_field["actor_net_guid"] = 40 + i
            actors.append(bad_actor)
            fields.append(bad_field)
        code, doc = self.check(actors, fields)
        self.assertEqual((code, doc["rows"], doc["joins"], doc["rejected"]), (0, 5, 1, 0))
        self.assertEqual(doc["supported"], [["byte", 1]])

    def test_either_width_can_fit_the_same_bits_but_only_one_matches_the_spawn(self):
        for angle, expected, scale in ((BYTE, "byte", 1), (SHORT, "short", 100)):
            actor, field = sample(angle, scale=scale)
            code, doc = self.check([actor], [field, dict(field, time_ms=12)], "--compare-typed")
            self.assertEqual(code, 0, doc)
            self.assertEqual(doc["supported"], [[expected, scale]])
            self.assertEqual(doc["both_exact"], 2)
            self.assertEqual(doc["different_angles"], 2)
            self.assertEqual(doc["joins"], 1)
            self.assertEqual(doc[expected]["angles"], 1)
            self.assertEqual(doc["short" if expected == "byte" else "byte"]["angles"], 0)

    def test_malformed_coordinates_and_rival_projections_are_not_spawn_evidence(self):
        actor, field = sample()
        for source, column, invalid in (
                ("actors", "time_ms", 10.), ("actors", "spawn_roll", False),
                ("fields", "packet_id", 7.), ("fields", "handle", 10.),
                ("fields", "compatible_checksum", 2749104612.), ("fields", "value_f64", 0.)):
            with self.subTest(source=source, column=column):
                root = self.tmp()
                (root / "manifest.json").write_text("{}", encoding="utf-8")
                write_rows(root / "actors.parquet", [actor])
                write_rows(root / "fields.parquet", [field], FIELD_SCHEMA)
                replace_column_value(root / (source + ".parquet"), column, invalid)
                code, out, err = run_cli(check.main, root, "--compare-typed")
                self.assertNotEqual(code, 0, out + err)
                self.assertNotIn("Traceback", err)

    def test_incomplete_angle_or_velocity_triples_cannot_prove_a_width(self):
        for sample in ((), (0, 0), (0, 0, False), (0, 0, 0, 0)):
            with self.subTest(sample=sample):
                self.assertFalse(check._angles_match(sample, (0, 0, 0), 16))
                self.assertFalse(check._vector_match((0, 0, 0), sample, 1))

    def test_angles_use_circular_rounding_and_allow_the_independent_spawn_quantum(self):
        actor, field = sample()
        actor["spawn_roll"] = 360 - 360 / 512 - 0.002
        self.assertEqual(self.check([actor], [field])[0], 0)
        actor["spawn_roll"] -= 0.002
        self.assertEqual(self.check([actor], [field])[0], 1)

    def test_equal_or_neither_width_is_insufficient(self):
        actor, field = sample((0., 0., 0.), axes=False)
        code, doc = self.check([actor], [field])
        self.assertEqual((code, doc["different_angles"]), (1, 0))
        self.assertEqual(doc["supported"], [["byte", 1], ["short", 1]])
        actor, field = sample((100., 72., 81.))
        self.assertEqual(self.check([actor], [field])[1]["supported"], [])

    def test_no_cross_actor_channel_time_packet_or_class_witness(self):
        actor, field = sample()
        for key in ("time_ms", "channel_index", "actor_net_guid", "packet_id"):
            self.assertEqual(self.check([actor], [dict(field, **{key: 90})])[0], 1)
        self.assertEqual(self.check([dict(actor, class_path=GROUP + "Other")], [field])[0], 1)
        self.assertEqual(self.check([actor, actor], [field])[0], 1)
        self.assertEqual(self.check([dict(actor, spawn_pitch=None)], [field])[0], 1)
        self.assertEqual(self.check([actor], [dict(field, packet_id=6), field])[0], 1)
        raw, n = motion(xyz=(10, -10, 0))
        close = dict(actor, spawn_x=10., spawn_y=-10., spawn_z=0.)
        self.assertEqual(self.check([close], [dict(field, raw_bits=raw, bit_count=n)])[0], 1)

    def test_every_join_must_agree_and_the_export_cannot_choose_a_width(self):
        first, field = sample()
        second, other = sample(SHORT)
        second["actor_net_guid"] = other["actor_net_guid"] = 42
        code, doc = self.check([first, second], [field, other])
        self.assertEqual((code, doc["joins"], doc["supported"]), (1, 2, []))
        actor, empty = sample((0., 0., 0.), axes=False)
        code, doc = self.check([actor], [empty], "--compare-typed")
        self.assertEqual((code, len(doc["supported"])), (1, 2))

    def test_the_supported_width_must_consume_later_unjoined_rows(self):
        actor, field = sample()
        raw, n = motion(axes="short")
        other = dict(field, raw_bits=raw, bit_count=n, time_ms=50, packet_id=42)
        code, doc = self.check([actor], [field, other])
        self.assertEqual(doc["byte"]["exact"], 1)
        self.assertEqual(doc["short"]["exact"], 2)
        self.assertEqual((code, doc["supported"]), (1, []))

    def test_a_single_bad_component_identity_or_window_cannot_pass(self):
        actor, field = sample()
        for change in (dict(spawn_vy=500.57), dict(spawn_x=1201.), dict(spawn_roll=120.)):
            self.assertEqual(self.check([dict(actor, **change)], [field])[0], 1)
        for change in (dict(bit_count=field["bit_count"] - 1), dict(handle=11),
                       dict(compatible_checksum=0), dict(object_net_guid=42)):
            broken = dict(field, **change)
            self.assertEqual(self.check([actor], [field, broken])[0], 1)
        before = dict(field, value_str=None)
        self.assertEqual(self.check([actor], [before])[0], 0)
        self.assertEqual(self.check([actor], [before], "--compare-typed")[0], 1)
        self.assertEqual(self.check([actor], [dict(field, value_str=sample(SHORT)[1]["value_str"])],
                                    "--compare-typed")[0], 1)

    def test_matching_length_string_raw_bits_is_a_controlled_rejection(self):
        actor, field = sample()
        root = self.tmp()
        (root / "manifest.json").write_text("{}", encoding="utf-8")
        write_rows(root / "actors.parquet", [actor])
        write_rows(root / "fields.parquet", [field], FIELD_SCHEMA)
        replace_column_value(root / "fields.parquet", "raw_bits", "a" * len(field["raw_bits"]))
        code, out, err = run_cli(check.main, root)
        self.assertEqual((code, err), (1, ""))
        doc = json.loads(out)
        self.assertEqual((doc["rows"], doc["rejected"]), (1, 1))

    def test_missing_root_escapes_on_a_restricted_console(self):
        root = self.tmp()
        for encoding, name, escaped in CONSOLE_CASES:
            with self.subTest(encoding=encoding):
                code, out, err = run_cli(check.main, root / name, encoding=encoding)
                self.assertEqual((code, out, "Traceback" in err), (2, "", False))
                self.assertIn(escaped, err)
