"""Selective smoke projection over unrelated actors, groups and movement ties."""
from __future__ import annotations

import math

import pyarrow as pa

from support import TempDirTestCase, rewrite_parquet
import test_smoke_fields as f
from test_extract_aim_targets import write
from test_smoke_geometry import movement
from wire_bits import WireError
from wire_fixtures import FIELD_SCHEMA, field_row
from movement_evidence import Actors
from smoke_stream import Samples, observed, spawns


def trace(*rows):
    return Samples(pa.Table.from_pylist(rows))


def at(t=200, a=10, p=9):
    return dict(character_net_guid=a, time_ms=t, packet_id=p)


class Stream(TempDirTestCase):
    def test_scoped_selection_keeps_name_and_identity_mutations(self):
        src, root = self.tmp(), f.roster()
        other = field_row(actor_net_guid=16, object_net_guid=None, field_name="Owner", time_ms=50, packet_id=15,
                          group_path="other", handle=11)
        machine = f.ref(20, 2, 26, obj=22, g=f.MACHINE)
        call = f.field(70, 3, g=f.MAGE+f.CNC)
        projectile = f.motion(30)
        pose = f.field(10, 58, b"\1", 1, value_bool=True)
        unrelated = [other, other | {"handle": 10}, other | {"handle": 2, "group_path": f.MACHINE},
                     machine | {"object_net_guid": 80, "actor_net_guid": 90}, other | {"handle": 58},
                     pose | {"handle": 58, "object_net_guid": 22, "field_name": "other"},
                     projectile | {"field_name": "216", "handle": 3},
                     projectile | {"field_name": "200", "handle": 15},
                     *[dict(other, actor_net_guid=80, object_net_guid=86, group_path="/Script/ShooterGame.AresAttributeSet",
                            field_name=name, handle=h) for h, name in ((10, "BaseValue"), (11, "CurrentValue"),
                                                                     (13, "CurrentValue"))]]
        selected = [machine, call, projectile, pose, f.ref(40, 11, 30), f.field(80, 0, g=f.WORLD+f.CNC)]
        damaged = [machine | {"object_net_guid": 44}, machine | {"actor_net_guid": 80},
                   machine | {"group_path": "other"}, machine | {"field_name": "other"},
                   machine | {"handle": 99}, call | {"field_name": "other"}, call | {"handle": 7},
                   call | {"group_path": "other"}, call | {"actor_net_guid": 40},
                   projectile | {"actor_net_guid": 44}, projectile | {"field_name": "other"},
                   projectile | {"group_path": "other"}, projectile | {"handle": 7},
                   projectile | {"object_net_guid": 88},
                   pose | {"field_name": "other"}, pose | {"handle": 59},
                   pose | {"group_path": "other"}, pose | {"actor_net_guid": 44}]
        rows = unrelated + [q for r in selected+damaged for q in (other, r)]
        write(src, "fields", rows, FIELD_SCHEMA)
        output = list(observed(src, root))
        self.assertEqual([q["physical_row_ordinal"] for q in output], list(range(len(unrelated)+1, len(rows), 2)))
        self.assertEqual([q["status"] == "decoded" for q in output], [True]*len(selected)+[False]*len(damaged))
        for r, o in zip(selected+damaged, output, strict=True):
            self.assertEqual(o["raw_bits_hex"], r["raw_bits"].hex() if r["raw_bits"] is not None else None)

    def test_spawn_tied_to_open_row_channel_and_finite_coordinates(self):
        src, root = self.tmp(), f.roster()
        rows = [dict(r, spawn_x=float(j), spawn_y=9., spawn_z=-1.) for j, r in enumerate(root.actors.opens.values())]
        write(src, "actors", rows+[rows[2] | {"event": "close"}])
        self.assertEqual(spawns(src, root.actors), {n: (n//10-1, 9., -1.) for n in (30, 40, 70, 80)})
        for change in (dict(actor_net_guid=31), dict(class_path=f.MAGE), dict(channel_index=22),
                       dict(packet_id=6), dict(time_ms=11), dict(spawn_y=None), dict(spawn_z=math.inf)):
            write(src, "actors", [*rows[:2], rows[2] | change, *rows[3:]])
            with self.assertRaises(WireError):
                spawns(src, root.actors)
        write(src, "actors", rows[1:])
        with self.assertRaises(WireError):
            spawns(src, root.actors)

    def test_string_and_boolean_spawn_axes_cannot_supply_smoke_trajectories(self):
        src = self.tmp()
        for bad in (True, "1"):
            opened = dict(f.roster().actors.opens[30], spawn_x=1., spawn_y=bad, spawn_z=-1.)
            write(src, "actors", [opened])
            with self.subTest(bad=bad), self.assertRaisesRegex(WireError, "smoke_spawn"):
                spawns(src, Actors([opened]))

    def test_waking_on_a_new_channel_preserves_the_initial_spawn_position(self):
        src, root = self.tmp(), f.roster()
        initial = dict(root.actors.opens[30], spawn_x=3., spawn_y=9., spawn_z=-1.)
        rows = [initial, dict(initial, event="dormant", packet_id=20, time_ms=400),
                dict(initial, packet_id=30, time_ms=650, channel_index=80, spawn_x=None)]
        write(src, "actors", rows)
        self.assertEqual(spawns(src, Actors(rows)), {30: (3., 9., -1.)})
        with self.assertRaises(WireError):
            spawns(src, Actors(rows[::2]))

    def test_dictionary_columns_match_plain_strings(self):
        root = f.roster()
        rows = [f.ref(20, 2, 26, obj=22, g=f.MACHINE), f.motion(30), f.field(10, 58, b"\1", 1, value_bool=True),
                f.ref(40, 11, 30), field_row(actor_net_guid=16, time_ms=50, packet_id=15)]
        opens = [dict(r, spawn_x=float(j), spawn_y=9., spawn_z=-1.) for j, r in enumerate(root.actors.opens.values())]
        opens += [opens[2] | {"event": "close"}, dict(opens[0], actor_net_guid=99, event=None, class_path=None)]
        plain, encoded = self.tmp(), self.tmp()
        write(plain, "fields", rows, FIELD_SCHEMA)
        write(encoded, "fields", rows, FIELD_SCHEMA)
        rewrite_parquet(encoded / "fields.parquet", "group_path", "field_name", row_group_size=2)
        for root_dir in (plain, encoded):
            write(root_dir, "actors", opens)
        rewrite_parquet(encoded / "actors.parquet", "class_path", "event", row_group_size=2)
        left = list(observed(plain, root))
        self.assertEqual(list(observed(encoded, root)), left)
        self.assertEqual(spawns(encoded, root.actors), spawns(plain, root.actors))

    def test_movement_sample_ties_and_shifted_latest_prior(self):
        s = trace(movement(1, 192), movement(2, 200), movement(3, 200),
                  movement(4, 2192), movement(5, 2201), movement(6, 200) | {"character_net_guid": 20})
        indices, match, before = s.pick(at())
        self.assertEqual(indices, [1])
        self.assertEqual((match["physical_row_ordinal"], match["pitch"], before["physical_row_ordinal"]), (1, 0., 0))
        self.assertEqual(s.pick(at(p=10)), ([1, 2], None, None))
        self.assertEqual(s.pick(at(p=6)), ([], None, None))
        self.assertEqual(s.pick(at(t=201)), ([], None, None))
        self.assertEqual(s.pick(at(t=199), shifted=True)[0], [3])
        self.assertEqual(s.pick(at(), shifted=True)[0], [3])
        self.assertEqual(s.pick(at(201), shifted=True)[0], [4])
        self.assertEqual(s.pick(at(210), shifted=True), ([], None, None))
        self.assertEqual(s.pick(at(a=None)), ([], None, None))
        indices, match, before = s.pick(at(a=20, p=20))
        self.assertEqual(indices, [5])
        self.assertIsNone(before)
        q = trace(movement(1, 192), movement(1, 192), movement(2, 200))
        self.assertIsNone(q.pick(at())[2])
        self.assertEqual(trace(movement(1, 2200), movement(2, 2200)).pick(at(), shifted=True)[0], [0, 1])

    def test_filtered_windows_keep_latest_shift_prior_ties_and_physical_indices(self):
        rows = [movement(1, 0), movement(2, 1), movement(3, 2), movement(4, 3),
                movement(5, 4), movement(6, 16), movement(7, 16), movement(8, 200),
                movement(9, 200), movement(10, 2192), movement(11, 2201)]
        root = self.tmp()
        for duplicate in (False, True):
            if duplicate:
                rows[6]["packet_id"] = rows[5]["packet_id"]
            write(root, "movement", rows)
            all_rows = Samples.read(root)
            subset = Samples.read(root, queries=[(10, 200), (10, 2200)])
            self.assertLess(len(subset.order), len(all_rows.order))
            for p, shifted in ((26, False), (28, False), (26, True)):
                want = all_rows.pick(at(p=p), shifted=shifted)
                self.assertEqual(subset.pick(at(p=p), shifted=shifted), want)
            self.assertEqual(subset.pick(at(p=26))[0], [7])
            self.assertEqual(subset.pick(at(p=26))[2] is None, duplicate)

    def test_unordered_unselected_character_still_fails(self):
        root = self.tmp()
        write(root, "movement", [movement(1, 300), movement(2, 200)])
        with self.assertRaisesRegex(WireError, "smoke_movement_order"):
            Samples.read(root, queries=[(12, 100)])

    def test_nonfinite_values_backwards_clocks_and_empty_history(self):
        with self.assertRaises(WireError):
            trace(movement(1, 202), movement(2, 200))
        for k in ("pitch", "yaw", "vel_y", "pos_z"):
            with self.assertRaises(WireError):
                trace(movement() | {k: math.nan}).pick(at())
        s = Samples(pa.Table.from_pylist([movement()]).slice(0, 0))
        self.assertEqual(s.pick(at()), ([], None, None))
        self.assertEqual(s.pick(at(), shifted=True), ([], None, None))
