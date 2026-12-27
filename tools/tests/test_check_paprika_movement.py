"""Independent synthetic projectile, detonation and attached pickup anchors."""
import json
import struct

import pyarrow as pa
import pyarrow.parquet as pq

from support import (CONSOLE_CASES, TempDirTestCase, dictionary_columns, read_parquet,
                     replace_column_value, run_cli)
from wire_fixtures import BitWriter, CHECKPOINT_FIELD_SCHEMA, FIELD_SCHEMA, field_row, packed
import check_paprika_movement as check

ROOT = "/Game/Characters/Paprika/S0/Ability_"
PROXY = ROOT + "X/Actor_Paprika_X_ForceModuleProxy.Actor_Paprika_X_ForceModuleProxy_C"
E = ROOT + "E/Projectile_Paprika_E_RedirectPull_Underhand.Projectile_Paprika_E_RedirectPull_Underhand_C"
Q = ROOT + "Q/Projectile_Paprika_Q_RedirectFlash_Underhand.Projectile_Paprika_Q_RedirectFlash_Underhand_C"
PICK = "/Game/Weapons/WeaponPickups/EquippableGroundPickup.EquippableGroundPickup_C"
BLAST = "/Game/Abilities/GrenadeExplodeIndicator.GrenadeExplodeIndicator_C_ClassNetCache"
CNC = "_ClassNetCache"
MOVEMENT = "ReplicatedMovement"
INDICATOR = "MulticastTriggerExplodeIndicator.IndicatorLocation"


def field(g, n, h, checksum, a, t, raw, width=None, **more):
    return field_row(dict(time_ms=t, packet_id=t + 5, channel_index=a + 2, actor_net_guid=a,
                          group_path=g, field_name=n, handle=h, compatible_checksum=checksum,
                          raw_bits=raw, bit_count=width if width is not None else 8 * len(raw)), **more)


def movement(g, a, t, p, velocity, *, yaw_bits=None):
    bits = BitWriter().write(0, 4).write(64 + 19, 7)
    for x in p:
        bits.write(x, 19)
    width = yaw_bits or (16 if g == PROXY else 8)
    bits.write(0, 1).write(1, 1).write(1 << (width - 2), width).write(0, 1).write(64 + 17, 7)
    for x in velocity:
        bits.write(x, 17)
    value = dict(location=dict(zip("xyz", p)), linear_velocity=dict(zip("xyz", velocity)),
                 angular_velocity=None, rotation=dict(pitch=0, yaw=90, roll=0),
                 simulated_physics_sleep=False, rep_physics=False, server_frame=None, server_physics_handle=None)
    return field(g, MOVEMENT, 10, 2749104612, a, t, *bits.to_bytes(), value_str=json.dumps(value))


def point(x=1800, y=-2000.2, z=350):
    return struct.pack("<ddd", x, y, z)


def launch(g=E, a=100):
    rows = [
        field(g, "AttachParent", 4, 3846863854, a, 50, packed(0)),
        movement(g, a, 50, (1000, -2000, 350), (3500, 0, 0)),
        field(g, "Selected Point", 15, 2469525580, a, 50, point()),
        field(g + CNC, "MulticastStopProjectile", 9, None, a, 100, None, 0),
        field(BLAST, INDICATOR, 0, 2537364069, a, 100, point(1175.25), object_net_guid=700 + a),
    ]
    if g == Q:
        rows.append(movement(Q, a, 111, (1175, -2000, 350), (-1400, 0, 0)))
    return rows


def pickup(**kw):
    return [movement(PROXY, 40, 500, (-200, 900, 150), (0, 0, 0)),
            field(PICK, "AttachParent", 4, 3846863854, 80, 500, packed(40), **kw)]


def _write(path, table, columns=(), *, dictionary=False, row_group_size=None):
    if dictionary:
        table = dictionary_columns(table, *columns)
    pq.write_table(table, path, row_group_size=row_group_size)


def export(root, rows, *, spawn_time=500, spawn=(-200.5, 900.2, 149.9), parent=100,
           dictionary=False, row_group_size=None):
    (root / "manifest.json").write_text("{}", encoding="utf-8")
    _write(root / "fields.parquet", pa.Table.from_pylist(rows, schema=FIELD_SCHEMA),
           ("group_path", "field_name", "value_str"), dictionary=dictionary, row_group_size=row_group_size)
    actors = [dict(actor_net_guid=a, event="open", class_path=g, channel_index=a + 2,
                   time_ms=spawn_time if g == PICK else 0,
                   **dict(zip(("spawn_x", "spawn_y", "spawn_z"), spawn if g == PICK else (0., 0., 0.))))
              for a, g in ((100, E), (102, Q), (40, PROXY), (80, PICK))]
    _write(root / "actors.parquet", pa.Table.from_pylist(actors), ("class_path", "event"),
           dictionary=dictionary, row_group_size=row_group_size)
    _write(root / "net_guids.parquet",
           pa.table({"net_guid": [800, 802], "path": ["GrenadeExplodeIndicator"] * 2,
                     "outer_net_guid": [parent, 102]}), ("path",),
           dictionary=dictionary, row_group_size=row_group_size)
    return root


def noise():
    return [field(E, "OtherField", 4, 3846863854, 90, 90, packed(0)),
            field("Other", MOVEMENT, 10, 2749104612, 91, 91, packed(0)),
            field(None, MOVEMENT, 10, 2749104612, 92, 92, packed(0)),
            field(E, None, 10, 2749104612, 93, 93, packed(0))]


def snapshot(root, *, change=None, actor_change=None, duplicate=False, noise_rows=False,
             dictionary=False, row_group_size=None):
    export(root, pickup() + launch() + launch(Q, 102), dictionary=dictionary,
           row_group_size=row_group_size)
    actors = [dict(checkpoint_index=i, checkpoint_id="same", actor_net_guid=40, channel_index=42,
                   class_path=PROXY, event="open", time_ms=100, spawn_x=x, spawn_y=0., spawn_z=0.)
              for i, x in enumerate((0., 601.5))]
    rows = [dict(movement(PROXY, 40, 100, (x, 0, 0), (0, 0, 0)),
                 checkpoint_index=i, checkpoint_id="same")
            for i, x in enumerate((0, 602))]
    actors[1].update(actor_change or {})
    rows[1].update(change or {})
    if duplicate:
        actors.append(actors[1].copy())
    if noise_rows:
        actors += [dict(actors[0], actor_net_guid=90, class_path="Other"),
                   dict(actors[0], actor_net_guid=91, class_path=None)]
        rows += [dict(movement(PROXY, 40, 100, (0, 0, 0), (0, 0, 0)),
                      checkpoint_index=1, checkpoint_id="same", field_name="Other"),
                 dict(movement(PROXY, 40, 100, (0, 0, 0), (0, 0, 0)),
                      checkpoint_index=1, checkpoint_id="same", group_path="Other"),
                 dict(movement(PROXY, 40, 100, (0, 0, 0), (0, 0, 0)),
                      checkpoint_index=1, checkpoint_id="same", group_path=None),
                 dict(movement(PROXY, 40, 100, (0, 0, 0), (0, 0, 0)),
                      checkpoint_index=1, checkpoint_id="same", field_name=None)]
    _write(root / "checkpoint_actors.parquet", pa.Table.from_pylist(actors), ("class_path", "event"),
           dictionary=dictionary, row_group_size=row_group_size)
    _write(root / "checkpoint_fields.parquet", pa.Table.from_pylist(rows, schema=CHECKPOINT_FIELD_SCHEMA),
           ("group_path", "field_name", "value_str"), dictionary=dictionary, row_group_size=row_group_size)
    return root


class AnchorTests(TempDirTestCase):
    def run_check(self, rows, *args, **kw):
        status, out, err = run_cli(check.main, export(self.tmp(), rows, **kw), *args)
        self.assertTrue(out, err)
        return status, json.loads(out)

    def test_anchor_projections_must_agree_with_their_own_raw_windows(self):
        for index, change in ((0, dict(value_i64=40)),
                              (0, dict(raw_bits=b"\x01\x00", bit_count=16)),
                              (0, dict(value_f64=0.0)),
                              (2, dict(value_str="(1800,-2000.2,351)")),
                              (3, dict(value_bool=False)),
                              (4, dict(value_str="(0,0,0)"))):
            with self.subTest(index=index, change=change):
                rows = launch()
                rows[index].update(change)
                status, doc = self.run_check(rows, "--compare-typed")
                self.assertEqual((status, doc["rejected"]), (1, 1))
        rows = launch()
        rows[0]["value_i64"] = 0
        rows[2]["value_str"] = "(1800,-2000.2,350)"
        self.assertEqual(self.run_check(rows, "--compare-typed")[0], 0)

    def test_geometry_never_accepts_missing_nonfinite_or_boolean_axes(self):
        start, end, velocity = (0, 0, 0), (1, 0, 0), (20, 0, 0)
        for point in ((1, 0), (1, 0, float("nan")), (1, 0, False)):
            with self.subTest(point=point):
                self.assertFalse(check.impact_fit(start, velocity, point, 1, 50))
                self.assertFalse(check.segment_fit(start, end, point, 1))
                self.assertFalse(check.point_fit(end, point, 1))
                self.assertFalse(check.aim_fit(start, velocity, point, 1))
        self.assertFalse(check.aim_fit(start, start, end, 1))

    def test_conflicting_checkpoint_label_or_aliased_movement_key_rejects_the_witness(self):
        for source, key, wrong in (
                ("checkpoint_fields", "checkpoint_id", "conflict"),
                ("checkpoint_actors", "actor_net_guid", 40.),
                ("checkpoint_fields", "channel_index", 42.),
                ("checkpoint_fields", "handle", 10.),
                ("checkpoint_fields", "compatible_checksum", 2749104612.),
                ("checkpoint_fields", "value_bool", False)):
            with self.subTest(source=source, key=key):
                root = snapshot(self.tmp())
                replace_column_value(root / (source + ".parquet"), key, wrong)
                code, out, err = run_cli(check.main, root, "--checkpoints", "--compare-typed")
                self.assertNotEqual(code, 0, out + err)
                self.assertNotIn("Traceback", err)

    def test_aliased_main_keys_and_rival_movement_values_cannot_support_an_anchor(self):
        for key, value in (("actor_net_guid", 100.), ("channel_index", 102.), ("time_ms", 50.),
                           ("packet_id", 55.), ("handle", 10.), ("value_bool", False)):
            with self.subTest(key=key):
                root = export(self.tmp(), [launch()[1]])
                replace_column_value(root / "fields.parquet", key, value)
                code, out, err = run_cli(check.main, root, "--compare-typed")
                self.assertNotEqual(code, 0, out + err)

    def test_broken_main_actor_coordinates_cannot_escape_the_rejection_counter(self):
        root = export(self.tmp(), [launch()[1]])
        replace_column_value(root / "fields.parquet", "actor_net_guid", [100])
        code, out, err = run_cli(check.main, root)
        self.assertEqual((code, err), (1, ""))
        self.assertEqual(json.loads(out)["rejected"], 1)

    def test_independent_anchors_and_wrong_level_controls(self):
        rows = launch() + launch(Q, 102) + pickup()
        status, doc = self.run_check(rows, "--require-all", "--compare-typed")
        self.assertEqual(status, 0, doc)
        for group in (E, Q, PROXY):
            summary = doc["classes"][group]
            self.assertEqual([summary["anchor_" + scale] for scale in ("1", "10", "100")], [1, 0, 0])
            self.assertEqual(summary["one_width"], summary["rows"])
            self.assertEqual(summary["anchors"], 1)
        self.assertEqual(doc["classes"][E]["aim_1"], 1)

    def test_an_anchor_matching_no_scale_fails_without_require_all(self):
        """One good anchor cannot hide a miss; a Pull miss that the previous
        motion's segment brackets is the measured exception (DATA.md)."""
        status, doc = self.run_check(launch() + pickup(), spawn=(50000., 50000., 50000.))
        counts = doc["classes"][PROXY]
        self.assertEqual((status, counts["anchor_unmatched"], counts["contradictions"]), (1, 1, 0))
        status, doc = self.run_check(launch() + pickup())
        self.assertEqual((status, doc["classes"][PROXY]["anchor_unmatched"],
                          doc["classes"][E]["anchor_bracketed"]), (0, 0, 0))
        rows = launch()
        rows.insert(3, movement(E, 100, 92, (1147, -2000, 350), (3500, 0, 0)))
        for x, bracketed in ((1140.25, 1), (1010, 0)):
            with self.subTest(x=x):
                rows[-1].update(raw_bits=point(x))
                status, doc = self.run_check(rows)
                counts = doc["classes"][E]
                self.assertEqual((status, counts["anchor_unmatched"], counts["anchor_bracketed"]),
                                 (1 - bracketed, 1, bracketed))

    def test_dictionary_and_sparse_row_groups_match_plain(self):
        rows = launch() + launch(Q, 102) + pickup() + noise()
        expected = self.run_check(rows, "--require-all", "--compare-typed")
        for dictionary, row_group_size in ((True, None), (False, 1), (True, 1)):
            with self.subTest(dictionary=dictionary, row_group_size=row_group_size):
                got = self.run_check(rows, "--require-all", "--compare-typed",
                                     dictionary=dictionary, row_group_size=row_group_size)
                self.assertEqual(got, expected)
        args = ("--checkpoints", "--compare-typed", "--require-all")
        expected = run_cli(check.main, snapshot(self.tmp(), noise_rows=True), *args)
        self.assertEqual(expected[0], 0, expected[2])
        for dictionary, row_group_size in ((True, None), (False, 1), (True, 1)):
            with self.subTest(checkpoint=True, dictionary=dictionary, row_group_size=row_group_size):
                got = run_cli(check.main, snapshot(self.tmp(), noise_rows=True,
                                                   dictionary=dictionary,
                                                   row_group_size=row_group_size), *args)
                self.assertEqual(got, expected)

    def test_matching_length_string_raw_bits_is_a_controlled_rejection(self):
        rows = [movement(E, 100, 50, (1000, -2000, 350), (3500, 0, 0))]
        root = export(self.tmp(), rows)
        replace_column_value(root / "fields.parquet", "raw_bits", "a" * len(rows[0]["raw_bits"]))
        status, out, err = run_cli(check.main, root)
        self.assertEqual((status, err), (1, ""))
        doc = json.loads(out)
        self.assertEqual((doc["rejected"], doc["classes"][E]["rows"]), (1, 1))

    def test_missing_root_escapes_on_a_restricted_console(self):
        root = self.tmp()
        for encoding, name, escaped in CONSOLE_CASES:
            with self.subTest(encoding=encoding):
                code, out, err = run_cli(check.main, root / name, encoding=encoding)
                self.assertEqual((code, out, "Traceback" in err), (2, "", False))
                self.assertIn(escaped, err)

    def test_missing_field_columns_are_input_errors(self):
        root = export(self.tmp(), launch())
        path = root / "fields.parquet"
        pq.write_table(read_parquet(path).drop(["group_path"]), path)
        status, _, err = run_cli(check.main, root)
        self.assertEqual(status, 2)
        self.assertIn("missing Parquet columns", err)
        root = snapshot(self.tmp())
        path = root / "checkpoint_fields.parquet"
        pq.write_table(read_parquet(path).drop(["field_name"]), path)
        status, _, err = run_cli(check.main, root, "--checkpoints")
        self.assertEqual(status, 2)
        self.assertIn("missing Parquet columns", err)

    def test_checkpoint_proxy_uses_the_open_in_that_snapshot_and_excludes_the_origin(self):
        status, out, err = run_cli(check.main, snapshot(self.tmp()), "--checkpoints", "--compare-typed",
                                   "--require-all")
        self.assertEqual(status, 0, err)
        counts = json.loads(out)["checkpoint_proxy"]
        self.assertEqual([counts[k] for k in ("rows", "compared", "one_width")], [2, 2, 2])
        self.assertEqual([counts[k] for k in ("anchors", "anchor_1", "anchor_10", "anchor_100")], [1, 1, 0, 0])
        for kw in (dict(change=dict(checkpoint_index=2)), dict(change=dict(channel_index=41)),
                   dict(change=dict(time_ms=102)), dict(change=dict(compatible_checksum=1)),
                   dict(change=dict(object_net_guid=40)), dict(actor_change=dict(class_path=PICK)),
                   dict(duplicate=True), dict(change=dict(value_str=None))):
            with self.subTest(kw=kw):
                status, _, _ = run_cli(check.main, snapshot(self.tmp(), **kw), "--checkpoints", "--compare-typed")
                self.assertEqual(status, 1)
        # Wrong divisor can still give a perfect fit at the wrong scale.
        status, out, _ = run_cli(check.main, snapshot(self.tmp(), actor_change=dict(spawn_x=60.2)),
                                 "--checkpoints")
        self.assertEqual(status, 1)
        self.assertEqual(json.loads(out)["checkpoint_proxy"]["contradictions"], 1)
        status, out, _ = run_cli(check.main, snapshot(self.tmp(), actor_change=dict(spawn_x=100.)),
                                 "--checkpoints", "--require-all")
        self.assertEqual(status, 1)
        self.assertEqual(json.loads(out)["checkpoint_proxy"]["anchor_1"], 0)

    def test_saved_frame_uses_last_main_window_through_time_and_reports_the_later_control(self):
        root = snapshot(self.tmp(), dictionary=True, row_group_size=1)
        path = root / "fields.parquet"
        rows = read_parquet(path).to_pylist()
        changes = [movement(PROXY, 40, t, (x, 0, 0), (0, 0, 0)) for t, x in ((90, 1), (100, 0), (110, 602))]
        _write(path, pa.Table.from_pylist([*changes, *rows], schema=FIELD_SCHEMA),
               ("group_path", "field_name", "value_str"), dictionary=True, row_group_size=1)
        code, result, err = run_cli(check.main, root, "--compare-main", "--compare-typed")
        self.assertEqual((code, err), (1, ""))
        counts = json.loads(result)["checkpoint_history"]
        self.assertEqual([counts[k] for k in ("saved", "origin", "same_ms", "prior_equal", "prior_different",
                                              "next_available", "next_equal")], [2, 1, 2, 1, 1, 2, 1])
        for table in ("actors", "fields"):
            target = root / f"checkpoint_{table}.parquet"
            data = read_parquet(target)
            times = pa.array([100, 111], pa.uint32())
            pq.write_table(data.set_column(data.column_names.index("time_ms"), "time_ms", times), target)
        code, result, err = run_cli(check.main, root, "--compare-main", "--compare-typed", "--require-all")
        self.assertEqual((code, err), (0, ""))
        self.assertEqual(json.loads(result)["checkpoint_history"]["prior_equal"], 2)

    def test_later_movement_and_another_export_cannot_replace_a_missing_predecessor(self):
        roots = [snapshot(self.tmp()) for _ in range(2)]
        path = roots[0] / "fields.parquet"
        first = movement(PROXY, 40, 85, (602, 0, 0), (0, 0, 0))
        rows = read_parquet(path).to_pylist()
        pq.write_table(pa.Table.from_pylist([first, *rows], schema=FIELD_SCHEMA), path)
        code, out, err = run_cli(check.main, *roots, "--compare-main")
        self.assertEqual((code, err), (1, ""))
        c = json.loads(out)["checkpoint_history"]
        self.assertEqual([c[k] for k in ("prior_equal", "prior_missing", "prior_different", "next_available")],
                         [1, 2, 1, 4])
        pq.write_table(pa.Table.from_pylist([*rows, first], schema=FIELD_SCHEMA), path)
        code, _, err = run_cli(check.main, roots[0], "--compare-main")
        self.assertEqual(code, 2)
        self.assertIn("disordered", err)

    def test_checkpoint_history_keeps_actor_identity_and_exact_width(self):
        stats = check.Counter()
        history = check.ProxyHistory(stats)
        prior = movement(PROXY, 40, 10, (0, 0, 0), (0, 0, 0))
        history.observe(prior)
        point, velocity = (0, 0, 0), (0, 0, 1)
        history.compare(dict(prior, actor_net_guid=42), point, velocity)
        history.compare(dict(prior, bit_count=prior["bit_count"]-1), point, velocity)
        self.assertEqual((stats["prior_missing"], stats["prior_different"], stats["moving"]), (1, 1, 2))

    def test_proxy_needs_the_open_at_the_time_of_the_parent_write(self):
        for kw in (dict(time_ms=501), dict(channel_index=81), dict(raw_bits=packed(42))):
            rows = pickup()
            rows[1].update(kw)
            _, doc = self.run_check(rows)
            self.assertEqual(doc["classes"][PROXY]["anchors"], 0)
        _, doc = self.run_check(pickup(), spawn_time=470)
        self.assertEqual(doc["classes"][PROXY]["anchors"], 0)
        status, doc = self.run_check(pickup(), spawn=(-20., 90., 15.))
        self.assertEqual(status, 1)
        self.assertEqual(doc["classes"][PROXY]["anchor_10"], 1)

    def test_no_join_to_similar_component_different_stop_or_wrong_packet(self):
        for edits in (dict(time_ms=101), dict(channel_index=200), dict(actor_net_guid=102)):
            rows = launch()
            rows[-1].update(edits)
            _, doc = self.run_check(rows)
            self.assertEqual(doc["classes"][E]["anchors"], 0)
        _, doc = self.run_check(launch(), parent=102)
        self.assertEqual(doc["classes"][E]["anchors"], 0)
        for i in (0, 2):
            rows = launch()
            rows[i]["packet_id"] += 1
            _, doc = self.run_check(rows)
            self.assertEqual(doc["classes"][E]["aim_1"], 0)
        _, doc = self.run_check([field(E, "AttachParent", 4, 3846863854, 100, 50, packed(88)), *launch()])
        self.assertEqual(doc["classes"][E]["aim_1"], 0)
        _, doc = self.run_check(launch() + launch()[-1:])
        self.assertEqual(doc["classes"][E]["anchors"], 0)

    def test_bad_width_padding_and_checksum_fail(self):
        for i, changes in ((2, dict(compatible_checksum=0)), (0, dict(bit_count=7)),
                           (4, dict(raw_bits=point(y=float("nan")))), (1, dict(bit_count=1))):
            rows = launch()
            rows[i].update(changes)
            status, doc = self.run_check(rows)
            self.assertEqual(status, 1)
            self.assertGreater(doc["rejected"], 0)
        rows = launch()
        rows[1] = movement(E, 100, 50, (1000, -2000, 350), (3500, 0, 0), yaw_bits=16)
        self.assertEqual(self.run_check(rows)[0], 1)

    def test_typed_rendering_must_use_whole_units(self):
        rows = pickup()
        shown = json.loads(rows[0]["value_str"])
        for k in "xyz":
            shown["location"][k] /= 100
        rows[0]["value_str"] = json.dumps(shown)
        status, doc = self.run_check(rows, "--compare-typed")
        self.assertEqual(status, 1)
        self.assertEqual(doc["classes"][PROXY]["typed_mismatches"], 1)
        rows[0]["value_str"] = None
        self.assertEqual(self.run_check(rows, "--compare-typed")[0], 1)
        self.assertEqual(self.run_check(pickup(), "--require-all")[0], 1)

    def test_pull_indicator_can_precede_the_final_position(self):
        rows = launch()
        rows.insert(3, movement(E, 100, 92, (1147, -2000, 350), (3500, 0, 0)))
        rows[-1].update(raw_bits=point(1140.25))
        keys = ("anchors", "anchor_1", "pairs", "pair_1", "pair_10", "pair_100",
                "segments", "segment_1", "segment_10", "segment_100", "overlap_1")
        status, doc = self.run_check(rows, "--compare-typed")
        self.assertEqual(status, 0, doc)
        self.assertEqual([doc["classes"][E][k] for k in keys], [1, 0, 1, 1, 0, 0, 1, 1, 0, 0, 0])
        # Both projections can fit a point in the last rounded position.
        rows[-1].update(raw_bits=point(1147.25))
        status, doc = self.run_check(rows)
        self.assertEqual([doc["classes"][E][k] for k in keys], [1, 1, 1, 1, 0, 0, 1, 1, 0, 0, 1])
        rows[-1].update(raw_bits=point(1175.25))
        _, doc = self.run_check(rows)
        self.assertEqual([doc["classes"][E][k] for k in keys], [1, 1, 1, 1, 0, 0, 1, 0, 0, 0, 0])
        # Inside the segment but far too early for the stop clock.
        rows[-1].update(raw_bits=point(1010))
        _, doc = self.run_check(rows)
        self.assertEqual([doc["classes"][E][k] for k in keys], [1, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0])

    def test_pull_needs_adjacent_ordered_packets_with_equal_velocity(self):
        for change in ("same_packet", "same_time", "different_speed", "too_old", "intervening",
                       "stop_packet", "marker_packet", "stop_time"):
            rows = launch()
            rows.insert(3, movement(E, 100, 92, (1147, -2000, 350), (3500, 0, 0)))
            rows[-1].update(raw_bits=point(1140.25))
            if change == "same_packet":
                rows[1]["packet_id"] = rows[3]["packet_id"]
            elif change == "same_time":
                rows[1]["time_ms"] = rows[3]["time_ms"]
            elif change == "different_speed":
                rows[1] = movement(E, 100, 50, (1000, -2000, 350), (3499, 0, 0))
            elif change == "too_old":
                rows[3].update(time_ms=246, packet_id=251)
                for r in rows[-2:]:
                    r.update(time_ms=255, packet_id=260)
            elif change == "intervening":
                rows.insert(3, movement(E, 100, 65, (1052, -2000, 350), (3499, 0, 0)))
            elif change == "stop_time":
                rows[3]["time_ms"] = rows[-1]["time_ms"]
            else:
                rows[-2 if change == "stop_packet" else -1]["packet_id"] = rows[3]["packet_id"]
            _, doc = self.run_check(rows)
            self.assertEqual(doc["classes"][E]["pairs"], 0, change)
            self.assertEqual(doc["classes"][E]["segments"], 0, change)

    def test_boundary_and_wrong_scale_on_the_previous_motion(self):
        for scale in (1, 10, 100):
            rows = launch()
            for i in (-2, -1):
                rows[i].update(time_ms=250, packet_id=255)
            rows[-1].update(raw_bits=point(1690, -2000))
            rows[1] = movement(E, 100, 50, (1000 * scale, -2000 * scale, 350 * scale), (3500, 0, 0))
            rows.insert(3, movement(E, 100, 248, (1693 * scale, -2000 * scale, 350 * scale), (3500, 0, 0)))
            del rows[2]  # Isolate the indicator checks from the launch aim.
            status, doc = self.run_check(rows)
            counts = doc["classes"][E]
            self.assertEqual(status, int(scale != 1))
            self.assertEqual(counts["pair_" + str(scale)], 1)
            self.assertEqual(counts["segment_" + str(scale)], 1)
            self.assertEqual(counts["overlap_1"], 0)
            self.assertEqual(counts["contradictions"], 2 * int(scale != 1))

    def test_one_segment_fraction_has_to_fit_all_three_packed_axes(self):
        start, end = (10, 110, 0), (110, 10, 0)
        for p, scale, ok in [((25., 96., .5), 1, True), ((25., 96.01, .5), 1, False),
                             ((25., 94., -.5), 1, True), ((25., 93.99, -.5), 1, False),
                             ((25., 95., .5001), 1, False), ((2.5, 9.5, 0), 10, True),
                             ((2.5, 9.5, 0), 100, False), ((9.49, 110, 0), 1, False),
                             ((111, 9, 0), 1, False), ((20, 90, 0), 1, False)]:
            self.assertEqual(check.segment_fit(start, end, p, scale), ok, p)
            self.assertEqual(check.segment_fit(end, start, p, scale), ok, p)
        self.assertFalse(check.segment_fit(start, start, start, 1))

    def test_timed_line_fit_requires_one_common_flight_time_and_a_nonzero_velocity(self):
        p = (1000, -2000, 350)
        for v, d, gap, expected in (
                ((3500, 0, 0), (1175.51, -2000, 350), 50, True),
                ((3500, 0, 0), (1175, -1999, 350), 50, False),
                ((3500, 0, 0), (1175, -2000, 350), 2000, False),
                ((0, 0, 0), p, 0, False),
                ((-2600, 2000, 0), (870, -1900, 350), 50, True),
                ((-2600, 2000, 0), (870, -1920, 350), 50, False)):
            self.assertEqual(check.impact_fit(p, v, d, 1, gap), expected)

    def test_timed_line_fit_handles_half_velocity_touching_zero(self):
        p = (0, 0, 0)
        for v, d, scale, expected in (
                ((0.5, 0, 0), (-0.5, 0, 0), 1, True),
                ((0.5, 0, 0), (-0.500001, 0, 0), 1, False),
                ((0.5, 0, 0), (-0.499999, 0, 0), 1, True),
                ((-0.5, 0, 0), (0.5, 0, 0), 1, True),
                ((-0.5, 0, 0), (0.500001, 0, 0), 1, False),
                ((-0.5, 0, 0), (0.499999, 0, 0), 1, True),
                ((0.5 + 1e-9, 0, 0), (-0.500001, 0, 0), 1, False),
                ((0.5 + 1e-9, 0, 0), (-0.499999, 0, 0), 1, True),
                ((0.5 - 1e-9, 0, 0), (-0.500001, 0, 0), 1, False),
                ((0.5 - 1e-9, 0, 0), (-0.499999, 0, 0), 1, True),
                ((0.5, 0, 0), (-0.05, 0, 0), 10, True),
                ((0.5, 0, 0), (-0.051, 0, 0), 10, False)):
            self.assertEqual(check.impact_fit(p, v, d, scale, 50), expected, (v, d, scale))
