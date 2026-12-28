import json
import math
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, malformed_manifests, read_parquet, replace_column_value, run_cli
from wire_fixtures import FIELD_SCHEMA, BitWriter, field_row
import check_rep_movement_levels as levels

#: table.rs: PICKUP byte rotator, whole units; SEEKER short, two decimals.
#: scoped_types.rs: TURRET short, two decimals.
PICKUP = "/Game/Weapons/WeaponPickups/EquippablePickupProjectile.EquippablePickupProjectile_C"
SEEKER = ("/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade."
          "Pawn_Aggrobot_SeekerNade_C")
TURRET = ("/Game/Characters/Killjoy/S0/Ability_E/Pawn_Killjoy_E_Turret."
          "Pawn_Killjoy_E_Turret_C")
UNTYPED = "/Test/Projectile_Untyped.Projectile_Untyped_C"
PAWN = "/Test/Pawn_Untyped.Pawn_Untyped_C"
IRIS = "/Game/Characters/Iris/S0/Ability_E/GameObject_Iris_E_Smoke.GameObject_Iris_E_Smoke_C"
ACTORS = pa.schema([("time_ms", pa.uint32()), ("channel_index", pa.uint32()),
                    ("actor_net_guid", pa.uint32()), ("class_path", pa.string()),
                    ("event", pa.string()), ("spawn_x", pa.float32()),
                    ("spawn_y", pa.float32()), ("spawn_z", pa.float32())])


def movement(location, velocity=(0, 0, 0), *, scaled=True, yaw=None):
    """An FRepMovement payload: no flags, 20-bit packed location, a rotator
    with only a 16-bit yaw when given, packed velocity."""
    out = BitWriter().write(0, 4).write(20 | scaled << 6, 7)
    for value in location:
        out.write(value, 20)
    out.write(0, 1).write(yaw is not None, 1).write(yaw or 0, 16 if yaw is not None else 0)
    out.write(0, 1).write(20 | 64, 7)
    for value in velocity:
        out.write(value, 20)
    return out.to_bytes()


def write_export(root, opens, rows):
    """`opens` (time, channel, guid, group, spawn); `rows` (time, channel,
    guid, group, payload[, value_str])."""
    root.mkdir()
    (root / "manifest.json").write_text(json.dumps({"replay_build": "13.02"}), encoding="utf-8")
    pq.write_table(pa.Table.from_pylist([
        dict(zip(ACTORS.names, (t, c, g, group, "open", *spawn)))
        for t, c, g, group, spawn in opens], schema=ACTORS), root / "actors.parquet")
    pq.write_table(pa.Table.from_pylist([
        field_row(time_ms=t, channel_index=c, actor_net_guid=g, group_path=group,
                  field_name="ReplicatedMovement", compatible_checksum=2749104612,
                  raw_bits=raw, bit_count=bits, value_str=(*text, None)[0])
        for t, c, g, group, (raw, bits), *text in rows], schema=FIELD_SCHEMA),
        root / "fields.parquet")
    return root


def write_tiny(root):
    return write_export(root, [(100, 1, 10, UNTYPED, (1000, -2000, 300))],
                        [(100, 1, 10, UNTYPED, movement((1000, -2000, 300)))])


def rendering(point, angles=(0, 0, 0), **changes):
    data = dict(location=dict(zip("xyz", point)), linear_velocity=dict.fromkeys("xyz", 0), angular_velocity=None,
                rotation=dict(zip(("pitch", "yaw", "roll"), angles)), simulated_physics_sleep=False,
                rep_physics=False, server_frame=None, server_physics_handle=None)
    return json.dumps({**data, **changes})


class LevelTests(TempDirTestCase):
    def run_tool(self, opens, rows, *flags):
        code, out, err = run_cli(levels.main, write_export(self.tmp() / "e", opens, rows),
                                 *flags)
        table = {line.split(" | ")[-1]: line.split(" | ") for line in out.splitlines()
                 if line.startswith(("Projectile_", "Pawn_", "Equippable"))}
        return code, table, out + err

    def assert_invalid(self, root):
        code, out, err = run_cli(levels.main, root, encoding="cp1252")
        self.assertEqual(code, 2, out + err)
        self.assertIn("FAILED:", err)
        self.assertNotIn("Traceback", out + err)

    def test_broken_clock_or_field_identity_cannot_create_a_level_witness(self):
        for source, key, wrong in (
                ("actors", "actor_net_guid", 10.), ("actors", "channel_index", True),
                ("fields", "channel_index", 1.), ("fields", "actor_net_guid", 10.),
                ("fields", "time_ms", 100.), ("fields", "group_path", None),
                ("fields", "group_path", ""), ("fields", "compatible_checksum", 2749104612.),
                ("fields", "value_str", False), ("fields", "value_i64", 1),
                ("fields", "object_net_guid", 10), ("fields", "handle", 10.)):
            with self.subTest(source=source, key=key):
                root = write_tiny(self.tmp() / "e")
                replace_column_value(root / (source + ".parquet"), key, wrong)
                self.assert_invalid(root)

    def test_a_join_requires_its_own_class_unique_open_and_matching_packet_if_present(self):
        spawn = (100, 1, 10, UNTYPED, (1000, 0, 0))
        motion = (100, 1, 10, UNTYPED, movement((1000, 0, 0)))
        for actors in ([spawn, spawn], [(*spawn[:3], PAWN, spawn[-1])]):
            with self.subTest(actors=actors):
                root = write_export(self.tmp() / "e", actors, [motion])
                self.assert_invalid(root)
        root = write_export(self.tmp() / "e", [spawn], [motion])
        actors = root / "actors.parquet"
        pq.write_table(read_parquet(actors).append_column("packet_id", pa.array([22])), actors)
        replace_column_value(root / "fields.parquet", "packet_id", 23)
        self.assert_invalid(root)
        replace_column_value(root / "fields.parquet", "packet_id", 22)
        self.assertEqual(run_cli(levels.main, root)[0], 0)

    def test_a_failed_first_read_cannot_be_replaced_with_a_later_row_or_bridge_a_speed_pair(self):
        first = movement((1000, 0, 0), (1000, 0, 0))
        rows = [(50, 1, 10, UNTYPED, first), (100, 1, 10, UNTYPED, (b"\0", 3)),
                (100, 1, 10, UNTYPED, first), (200, 1, 10, UNTYPED, movement((1100, 0, 0)))]
        code, table, out = self.run_tool([(100, 1, 10, UNTYPED, (1000, 0, 0)),
                                          (200, 1, 10, UNTYPED, (1100, 0, 0))], rows)
        self.assertEqual(code, 0, out)
        self.assertEqual((table[UNTYPED][3], table[UNTYPED][8]), ("1 (1)", "1.00 (1)"))

    def test_class_names_print_on_redirected_windows_consoles(self):
        root = write_export(self.tmp() / "e", [], [(100, 1, 10, "/Test/결과_C", movement((0, 0, 0)))])
        code, out, err = run_cli(levels.main, root, encoding="cp1252")
        self.assertEqual((code, err), (0, ""))
        self.assertIn(r"\uacb0\uacfc_C", out)

    def test_the_join_measures_each_class_level_and_rotator(self):
        code, table, out = self.run_tool(
            opens=[(100, 1, 10, UNTYPED, (1000, -2000, 300)),
                   (100, 2, 20, PAWN, (1234.5, 50, 60)),
                   (100, 3, 30, UNTYPED, (20, 10, 0)),  # |spawn| < 50
                   (100, 4, 40, UNTYPED, (900, 900, 900))],  # no row at its time
            rows=[(100, 2, 21, PAWN, movement((1, 1, 1))),  # reused channel, other actor
                  (100, 1, 10, UNTYPED, movement((1000, -2000, 300))),
                  (100, 1, 10, UNTYPED, movement((5, 5, 5))),  # not the first row
                  (1000, 5, 50, UNTYPED, movement((3000, 0, 0), (1000, 0, 0))),
                  (1100, 5, 50, UNTYPED, movement((3100, 0, 0))),  # 100 units in 0.1 s
                  (100, 2, 20, PAWN, movement((123450, 5000, 6000), yaw=512)),
                  (100, 3, 30, UNTYPED, movement((20, 10, 0))),
                  (300, 4, 40, UNTYPED, movement((900, 900, 900)))])
        self.assertEqual(code, 0, out)
        untyped, pawn = table[UNTYPED], table[PAWN]
        self.assertEqual(untyped[1:9], ["6", "0", "1 (1)", "1", "0", "1.0000/1.0000/1.0000",
                                        "0.0000", "1.00 (1)"], out)
        self.assertEqual(untyped[11], "untyped, RoundWholeNumber, rotator either")
        self.assertEqual(pawn[3], "1 (1)", out)
        self.assertEqual(pawn[9], "0/1/1/0", out)
        self.assertEqual(pawn[11], "untyped, RoundTwoDecimals, rotator RepMovementShort")

    def test_one_compact_accumulator_per_class_preserves_scaled_speed_and_worst_axis(self):
        root = write_export(self.tmp() / "e",
                            [(t, 1, 10, UNTYPED, (100 + t, 0, 0)) for t in (0, 100, 200)],
                            [(t, 1, 10, UNTYPED, movement((1000 + 10*t, 0, int(t == 100)),
                                                         (1000, 0, 0))) for t in (0, 100, 200)])
        stats = {}
        with mock.patch.object(levels, "ClassStats", wraps=levels.ClassStats) as created:
            self.assertEqual(levels.read_export(root, stats, levels.Counter(), set()), 3)
            self.assertEqual(created.call_count, 1)
        s = stats[UNTYPED]
        self.assertEqual((s.joins.typecode, s.steps.typecode, len(s.joins), len(s.steps)),
                         ("d", "d", 3, 2))
        result = levels.measure(s)
        self.assertEqual(result["level"], "RoundOneDecimal")
        self.assertEqual(result["worst"], 0.1)
        self.assertTrue(result["clean"])
        self.assertEqual(result["speed"], math.hypot(1000, 1) / 0.1 / 10 / 1000)

    def test_a_declared_class_must_measure_its_own_level(self):
        spawn = (1500, -700, 200)
        for group, payload, verdict, want in (
            (PICKUP, movement(spawn), "typed, agrees", 0),
            (PICKUP, movement((150000, -70000, 20000)),
             "FAILED: declared RoundWholeNumber, measured RoundTwoDecimals", 1),
            (PICKUP, movement((1503, -700, 200)),
             "FAILED: declared RoundWholeNumber, measured not clean", 1),
            # short-only: a rotator read as Byte would fail on consumption instead
            (TURRET, movement(spawn, yaw=512),
             "FAILED: declared RoundTwoDecimals, measured RoundWholeNumber", 1),
        ):
            with self.subTest(group=group, verdict=verdict):
                code, table, out = self.run_tool(
                    [(100, 1, 10, group, spawn)], [(100, 1, 10, group, payload, "{}")])
                self.assertEqual((code, table[group][2], table[group][11]),
                                 (want, "1", verdict), out)

    def test_a_declared_rotator_must_consume_every_row(self):
        for payload, counts in ((movement((1500, -700, 200), yaw=512), "0/1/1/0"),
                                ((b"", 3), "0/0/1/1")):
            with self.subTest(counts=counts):
                code, table, out = self.run_tool(
                    [(100, 1, 10, PICKUP, (1500, -700, 200))],
                    [(100, 1, 10, PICKUP, movement((1500, -700, 200))),
                     (200, 1, 10, PICKUP, payload)])
                self.assertEqual(table[PICKUP][9], counts, out)
                self.assertEqual((code, table[PICKUP][11]),
                                 (1, "FAILED: ByteComponents does not consume every row"), out)

    def test_typed_comparison_requires_the_declared_scale_and_every_member_without_a_spawn(self):
        raw = movement((1500, -700, 200))
        p = (15, -7, 2)
        root = write_export(self.tmp() / "e", [], [(100, 1, 10, TURRET, raw, rendering(p))])
        path = root / "fields.parquet"
        replace_column_value(path, "handle", 10)
        self.assertEqual(run_cli(levels.main, root, "--compare-typed")[0], 0)
        for text in (rendering((1500, -700, 200)), rendering((15, -7, 2.01)), rendering(p, server_frame=0),
                     rendering(p, simulated_physics_sleep=True), rendering(p, angles=(1, 0, 0)), "{}", "bad"):
            with self.subTest(text=text):
                replace_column_value(path, "value_str", text)
                code, out, err = run_cli(levels.main, root, "--compare-typed")
                self.assertEqual((code, err), (1, ""))
                self.assertIn("1 of 1 typed values disagree", out)

    def test_two_valid_readings_with_different_angles_do_not_override_the_declared_width(self):
        data = BitWriter().write(0, 4).write(64 + 12, 7)
        for v in (1500, -700, 200):
            data.write(v, 12)
        for value, width in ((1, 1), (16, 8), (1, 1), (60, 8), (0, 1)):
            data.write(value, width)
        payload = data.write(65, 7).write(0, 3).to_bytes()
        p = (15, -7, 2)
        short = rendering(p, (170.244140625, 0, 0))
        byte = rendering(p, (22.5, 84.375, 0))
        root = write_export(self.tmp() / "e", [], [(100, 1, 10, TURRET, payload, short)])
        path = root / "fields.parquet"
        replace_column_value(path, "handle", 10)
        code, out, _ = run_cli(levels.main, root, "--compare-typed")
        self.assertEqual(code, 0, out)
        self.assertIn("1 conflicting layouts", out)
        replace_column_value(path, "value_str", byte)
        self.assertEqual(run_cli(levels.main, root, "--compare-typed")[0], 1)

    def test_rendering_checks_identity_and_keeps_saved_values_out_of_speed_and_spawn_measurements(self):
        raw = movement((0, 0, 0))
        root = write_export(self.tmp() / "e", [], [(100, 1, 10, TURRET, raw, rendering((0, 0, 0)))])
        path = root / "fields.parquet"
        self.assertEqual(run_cli(levels.main, root, "--compare-typed")[0], 1)
        replace_column_value(path, "handle", 10)
        cp = root / "checkpoint_fields.parquet"
        saved = (read_parquet(path).append_column("checkpoint_index", pa.array([2]))
                 .append_column("checkpoint_id", pa.array(["one"])))
        pq.write_table(saved, cp)
        code, out, _ = run_cli(levels.main, root, "--checkpoints", "--compare-typed")
        self.assertEqual(code, 0, out)
        self.assertIn("checkpoint: 1 classes, 1 rows, 1 compared, 0 mismatches", out)
        for column, change in (("handle", 12), ("compatible_checksum", 0), ("value_str", rendering((1, 0, 0)))):
            pq.write_table(saved, cp)
            replace_column_value(cp, column, change)
            code, _, err = run_cli(levels.main, root, "--checkpoints", "--compare-typed")
            self.assertEqual(code, 1, column)
            self.assertIn("checkpoint", err)
            self.assertEqual(run_cli(levels.main, root, "--compare-typed")[0], 0)
        pq.write_table(pa.concat_tables([saved, saved.set_column(saved.column_names.index("checkpoint_id"),
                                                             "checkpoint_id", pa.array(["another"]))]), cp)
        self.assertEqual(run_cli(levels.main, root, "--checkpoints")[0], 2)

    def test_stationary_is_stricter_than_both_widths_consuming_the_row(self):
        spawn = (1500, -700, 200)
        base = BitWriter().write(0, 4).write(64 + 12, 7)
        for v in spawn:
            base.write(v, 12)
        def payload(angles):
            bits = BitWriter().raw(*base.to_bytes())
            for v, n in angles:
                bits.write(v, n)
            return bits.write(65, 7).write(0, 3).to_bytes()
        valid = payload([(0, 3)])
        ambiguous = payload([(1, 1), (16, 8), (1, 1), (60, 8), (0, 1)])
        self.assertEqual(levels.declared_types()[IRIS], ("Stationary", "RoundWholeNumber"))
        for raw, want in [(valid, 0), (ambiguous, 1), (movement(spawn), 1)]:
            self.assertEqual(levels.decode(*raw)[2], "either")
            code, _, out = self.run_tool([(100, 1, 10, IRIS, spawn)], [(100, 1, 10, IRIS, raw, "{}")])
            self.assertEqual(code, want, out)
            self.assertIn("stationary layout" if want else "typed, agrees", out)
        code, _, out = self.run_tool([(100, 1, 10, IRIS, spawn)], [(100, 1, 10, IRIS, valid)])
        self.assertEqual(code, 1, out)
        self.assertIn("1 of 1 rows have no typed value", out)

    def test_spawn_joins_require_three_finite_coordinates(self):
        for bad in (None, math.inf, -math.inf, math.nan):
            with self.subTest(bad=bad):
                spawns = [(bad, 1000, 0), (1000, bad, 0), (1000, 0, bad), (1000, 0, 0)]
                code, table, out = self.run_tool(
                    [(100, i, 10*i, UNTYPED, p) for i, p in enumerate(spawns, 1)],
                    [(100, i, 10*i, UNTYPED, movement((1000, 0, 0))) for i in range(1, 5)])
                self.assertEqual(code, 0, out)
                self.assertEqual(table[UNTYPED][1:9], ["4", "0", "1 (1)", "0", "0",
                                                      "1.0000/1.0000/1.0000", "0.0000", "? (0)"], out)

    def test_an_unscaled_row_does_not_vote(self):
        """Whole units at any level: joined, it would read SEEKER as whole."""
        code, table, out = self.run_tool(
            [(100, 1, 10, SEEKER, (1500, -700, 200))],
            [(100, 1, 10, SEEKER, movement((1500, -700, 200), scaled=False, yaw=512), "{}")])
        self.assertEqual((code, table[SEEKER][3], table[SEEKER][5], table[SEEKER][11]),
                         (0, "0 (0)", "1", "typed, no joins"), out)

    def test_a_declared_class_must_be_typed_on_every_row(self):
        """A null typed column on a declared class is the overlay not running,
        whatever level the raw bits measure."""
        spawn = (1500, -700, 200)
        for texts, verdict, want in (
            (("{}", "{}"), "typed, agrees", 0),
            (("{}", None), "FAILED: 1 of 2 rows have no typed value", 1),
            ((None, None), "FAILED: 2 of 2 rows have no typed value", 1),
        ):
            with self.subTest(texts=texts):
                code, table, out = self.run_tool(
                    [(100, 1, 10, PICKUP, spawn)],
                    [(t, 1, 10, PICKUP, movement(spawn), text)
                     for t, text in zip((100, 200), texts)])
                self.assertEqual((code, table[PICKUP][11]), (want, verdict), out)

    def test_an_untyped_class_needs_no_typed_value(self):
        code, table, out = self.run_tool([], [(100, 1, 10, UNTYPED, movement((5, 5, 5)))])
        self.assertEqual((code, table[UNTYPED][2]), (0, "0"), out)

    def test_require_all_fails_on_a_typed_class_with_no_row(self):
        rows = [(100, 1, 10, PICKUP, movement((1500, -700, 200)), "{}")]
        declared = {PICKUP: ("ByteComponents", "RoundWholeNumber"),
                    SEEKER: ("ShortComponents", "RoundTwoDecimals")}
        with mock.patch.object(levels, "declared_types", return_value=declared):
            code, _table, out = self.run_tool([], rows)
            self.assertEqual(code, 0, out)
            self.assertIn("typed classes with no row: 1", out)
            self.assertIn("typed classes with no join: 1", out)
            code, _table, out = self.run_tool([], rows, "--require-all")
            self.assertEqual(code, 1, out)
            self.assertIn("1 typed classes with no row: Pawn_Aggrobot_SeekerNade_C", out)
            del declared[SEEKER]
            code, _table, out = self.run_tool([], rows, "--require-all")
            self.assertEqual(code, 1, out)
            self.assertIn("1 typed classes with no join: EquippablePickupProjectile_C", out)
            code, _table, out = self.run_tool(
                [(100, 1, 10, PICKUP, (1500, -700, 200))], rows, "--require-all")
            self.assertEqual(code, 0, out)
            self.assertIn("typed classes with no join: 0", out)

    def test_paprika_classes_are_explicitly_deferred_to_their_own_coordinate_check(self):
        from check_paprika_movement import CLASSES
        rows = [(100, i, 50 + i, group, movement((200, -20, 0)), "{}")
                for i, group in enumerate(CLASSES)]
        declared = {group: ("ByteComponents", "RoundWholeNumber") for group in CLASSES}
        with mock.patch.object(levels, "declared_types", return_value=declared):
            code, _, out = self.run_tool([], rows, "--require-all")
        self.assertEqual(code, 0, out)
        self.assertIn("3 require check_paprika_movement.py", out)

    def test_no_export_or_no_row_exits_2(self):
        self.assertEqual(run_cli(levels.main, self.tmp())[0], 2)
        code, _table, out = self.run_tool([(100, 1, 10, PICKUP, (1500, -700, 200))], [])
        self.assertEqual(code, 2, out)
        self.assertIn("ReplicatedMovement rows 0", out)

    def test_a_malformed_manifest_exits_2(self):
        root = write_tiny(self.tmp() / "e")
        cases = (*malformed_manifests({"replay_build": "13.02"}),
                 ("list build", '{"replay_build":["13.02"]}'),
                 ("numeric build", '{"replay_build":123}'),
                 ("null build", '{"replay_build":null}'))
        for name, text in cases:
            with self.subTest(name):
                (root / "manifest.json").write_text(text, encoding="utf-8")
                self.assert_invalid(root)

    def test_unreadable_input_exits_2(self):
        cases = {
            "missing manifest": lambda root: (root / "manifest.json").unlink(),
            "missing actors": lambda root: (root / "actors.parquet").unlink(),
            "corrupt actors": lambda root: (root / "actors.parquet").write_bytes(b"not parquet"),
            "corrupt fields": lambda root: (root / "fields.parquet").write_bytes(b"not parquet"),
        }
        for name, damage in cases.items():
            with self.subTest(name):
                root = write_tiny(self.tmp() / "\u754c")
                damage(root)
                self.assert_invalid(root)

    def test_missing_replay_build_keeps_its_fallback(self):
        root = write_tiny(self.tmp() / "e")
        (root / "manifest.json").write_text("{}", encoding="utf-8")
        code, out, err = run_cli(levels.main, root)
        self.assertEqual(code, 0, out + err)
        self.assertIn("builds 1", out)
