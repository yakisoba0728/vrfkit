"""`extract_active_effects.py`: a dormant actor is not despawned, and its
open-ended instance is counted as `went_dormant`; the classifier's keyword
false positives stay excluded."""
from __future__ import annotations

import contextlib
import io
import os
import unittest
from pathlib import Path
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import (DEEP_JSON, TempDirTestCase, denied_stat, read_parquet, refused_symlink, replace_column_value,
                     retained_parquet_readers, run_cli)
import ability_classes
import extract_active_effects as effects


def schema_of(path):
    """A file's schema through an owned reader, closed before it is compared."""
    with pq.ParquetFile(path, pre_buffer=False) as source:
        return source.schema_arrow


CLASS = "/Game/Characters/Pandemic/S0/Ability_Q/GameObject_Pandemic_Q_Smoke.GameObject_X_C"


def _export(tmp: Path, rows: list[tuple[int, str, int]]) -> Path:
    """Write a minimal `actors.parquet` of `(guid, event, time_ms)` rows."""
    n = len(rows)
    table = pa.table({
        "actor_net_guid": pa.array([r[0] for r in rows], pa.int64()),
        "event": pa.array([r[1] for r in rows], pa.string()),
        "time_ms": pa.array([r[2] for r in rows], pa.int64()),
        "class_path": pa.array([CLASS] * n, pa.string()),
        "spawn_x": pa.array([1.0] * n, pa.float64()),
        "spawn_y": pa.array([2.0] * n, pa.float64()),
        "spawn_z": pa.array([3.0] * n, pa.float64()),
    })
    out = tmp / "export"
    out.mkdir(parents=True, exist_ok=True)
    pq.write_table(table, out / "actors.parquet")
    return out


class DormantCloseTests(TempDirTestCase):
    def setUp(self):
        self.root = self.tmp()

    def test_same_tick_lifetime_uses_packet_order_and_the_class_from_the_open(self):
        export = _export(self.root, [(7, "open", 100), (7, "close", 100)])
        path = export / "actors.parquet"
        table = read_parquet(path).append_column("packet_id", [pa.array([2, 3])])
        table = table.set_column(3, "class_path", pa.array([CLASS, None]))
        pq.write_table(table.take([1, 0]), path)
        (instance,), tally = effects.build_with_tally(export)
        self.assertEqual((instance["duration_ms"], tally["closes_without_open"]), (0, 0))

        table = table.set_column(3, "class_path", pa.array([CLASS, CLASS]))
        pq.write_table(table.take([1, 0]), path)
        (instance,), tally = effects.build_with_tally(export)
        self.assertEqual((instance["duration_ms"], tally["closes_without_open"]), (0, 0))

    def test_dormant_wake_moves_the_channel_but_cannot_change_effect_class(self):
        export = _export(self.root, [(7, "open", 100), (7, "dormant", 200),
                                      (7, "open", 300), (7, "close", 400)])
        path = export / "actors.parquet"
        table = read_parquet(path).append_column("channel_index", [pa.array([3, 3, 8, 8])])
        pq.write_table(table, path)
        self.assertEqual(effects.build_with_tally(export)[0][0]["duration_ms"], 300)
        for key, values in (("class_path", [CLASS, CLASS, PHOENIX_WALL, PHOENIX_WALL]),
                            ("channel_index", [3, 3, 8, 3])):
            with self.subTest(key=key):
                pq.write_table(table.set_column(table.schema.get_field_index(key), key, pa.array(values)), path)
                with self.assertRaisesRegex(ValueError, "inconsistent actor class or channel"):
                    effects.build_with_tally(export)

    def assert_invalid_open(self, key, value):
        with self.subTest(key=key, value=value):
            export = _export(self.root, [(7, "open", 100)])
            replace_column_value(export / "actors.parquet", key, value)
            reason = "finite float32 spawn" if key.startswith("spawn_") else f"'{key}' must contain uint32"
            with self.assertRaisesRegex(ValueError, reason):
                effects.build_with_tally(export)

    def test_actor_keys_and_complete_finite_float32_spawns_are_required(self):
        for key, bad in (("actor_net_guid", -1), ("actor_net_guid", 7.), ("time_ms", 1.),
                         ("time_ms", 2**32), ("spawn_x", None), ("spawn_y", 1e100),
                         ("spawn_y", True), ("spawn_z", float("nan")), ("spawn_z", float("inf"))):
            self.assert_invalid_open(key, bad)

    def test_spawn_coordinates_must_round_trip_as_wire_float32(self):
        for value in (2**24 + 1, 1.0 + 2**-25, 2**-150):
            self.assert_invalid_open("spawn_x", value)

    def test_later_effect_event_requires_a_later_packet(self):
        export = _export(self.root, [(7, "open", 100), (7, "close", 200)])
        path = export / "actors.parquet"
        table = read_parquet(path)
        for packet in (3, 4):
            with self.subTest(packet=packet):
                pq.write_table(table.append_column("packet_id", [pa.array([4, packet])]), path)
                with self.assertRaisesRegex(ValueError, "inconsistent actor time and packet order"):
                    effects.build_with_tally(export)

    def test_completely_absent_spawn_is_distinct_from_a_partial_position(self):
        export = _export(self.root, [(7, "open", 100), (7, "close", 200)])
        for key in ("spawn_x", "spawn_y", "spawn_z"):
            replace_column_value(export / "actors.parquet", key, None)
        (instance,), _ = effects.build_with_tally(export)
        self.assertEqual([instance[key] for key in ("spawn_x", "spawn_y", "spawn_z")], [None] * 3)
        self.assertEqual(instance["duration_ms"], 100)

    def test_a_dormant_actor_does_not_end_its_effect_instance(self):
        """Dormancy is not destruction: the instance stays open-ended."""
        rows = effects.build_with_tally(_export(self.root, [(7, "open", 100), (7, "dormant", 500)]))[0]
        self.assertEqual(len(rows), 1)
        self.assertIsNone(rows[0]["close_ms"])
        self.assertIsNone(rows[0]["duration_ms"])

    def test_a_dormant_instance_is_counted_rather_than_quietly_open_ended(self):
        """The table alone cannot tell it from a row the export cut off."""
        out = _export(self.root, [(7, "open", 100), (7, "dormant", 500)])
        self.assertEqual(effects.build_with_tally(out)[1]["went_dormant"], 1)

    def test_a_real_close_still_ends_the_instance(self):
        rows = effects.build_with_tally(_export(self.root, [(7, "open", 100), (7, "close", 500)]))[0]
        self.assertEqual((rows[0]["close_ms"], rows[0]["duration_ms"]), (500, 400))
        self.assertEqual(
            effects.build_with_tally(_export(self.root, [(7, "open", 100), (7, "close", 500)]))[1]
            ["went_dormant"], 0)

    def test_an_actor_that_wakes_after_dormancy_keeps_one_instance(self):
        """Never gone: two instances would be a false despawn/respawn pair."""
        out = _export(self.root, [(7, "open", 100), (7, "dormant", 300), (7, "close", 900)])
        rows, tally = effects.build_with_tally(out)
        self.assertEqual(len(rows), 1)
        self.assertEqual((rows[0]["open_ms"], rows[0]["close_ms"]), (100, 900))
        self.assertEqual(tally["went_dormant"], 1)

    def test_a_wake_up_open_after_dormancy_does_not_start_a_second_instance(self):
        out = _export(self.root, [(7, "open", 100), (7, "dormant", 300), (7, "open", 400),
                                  (7, "dormant", 500), (7, "close", 900)])
        rows, tally = effects.build_with_tally(out)
        self.assertEqual(len(rows), 1)
        self.assertEqual((rows[0]["open_ms"], rows[0]["close_ms"]), (100, 900))
        self.assertEqual(tally["went_dormant"], 1)

    def test_a_second_open_without_dormancy_after_a_wake_splits_the_instance(self):
        out = _export(self.root, [(7, "open", 100), (7, "dormant", 200), (7, "open", 300),
                                  (7, "open", 400), (7, "close", 500)])
        rows, tally = effects.build_with_tally(out)
        self.assertEqual([(r["open_ms"], r["close_ms"]) for r in rows],
                         [(100, None), (400, 500)])
        self.assertEqual(tally["went_dormant"], 1)


GIANTSLAYER = ("/Game/Characters/Deadeye/S0/Ability_X/Gun_Giantslayer/"
               "Gun_Deadeye_X_Giantslayer_Prototype_FIreRatePrototype."
               "Gun_Deadeye_X_Giantslayer_Prototype_FireRatePrototype_C")
BREACH_FLASH = ("/Game/Characters/Breach/S0/Ability_Q/Projectile_Breach_Q_ThroughWalls_Flash."
                "Projectile_Breach_Q_ThroughWalls_Flash_C")
PHOENIX_WALL = ("/Game/Characters/Phoenix/S0/Ability_Q/Production/"
                "Projectile_Phoenix_Q_FlameWall_ThroughWall."
                "Projectile_Phoenix_Q_FlameWall_ThroughWall_C")
ORBITAL_STRIKE = ("/Game/Characters/Sarge/S0/Ability_OrbitalStrike/"
                  "GameObject_Sarge_X_OrbitalStrike_Production."
                  "GameObject_Sarge_X_OrbitalStrike_Production_C")
ULT_ORB = "/Game/GameObjects/CollectibleOrbs/UltPointOrb.UltPointOrb_C"


class ClassifierTests(unittest.TestCase):
    """Substring keywords that match names they were not written for."""

    def test_chambers_ult_gun_is_not_an_effect(self):
        """'fire' inside 'FIreRate': an equippable, not a zone."""
        self.assertFalse(effects.is_effect_class(GIANTSLAYER))

    def test_breachs_flash_through_walls_is_not_a_wall(self):
        """'wall' inside 'ThroughWalls': a flash projectile, not an effect."""
        self.assertFalse(effects.is_effect_class(BREACH_FLASH))

    def test_classify_reads_the_name_the_filter_reads(self):
        """Not needed by the corpus: a 'ThroughWall' name with a real keyword
        is classified by that keyword, never as the wall the filter refused."""
        path = "/Game/Characters/X/S0/Ability_Q/Projectile_X_ThroughWall_Trap.Projectile_X_ThroughWall_Trap_C"
        self.assertTrue(effects.is_effect_class(path))
        self.assertEqual(effects.classify(path), "trap")

    def test_phoenixs_flame_wall_through_wall_is_still_a_wall(self):
        self.assertTrue(effects.is_effect_class(PHOENIX_WALL))
        self.assertEqual(effects.classify(PHOENIX_WALL), "wall")

    def test_brimstones_orbital_strike_is_a_damage_zone_not_an_orb(self):
        """'orb' inside 'OrbitalStrike', 4-9 s of area damage."""
        self.assertTrue(effects.is_effect_class(ORBITAL_STRIKE))
        self.assertEqual(effects.classify(ORBITAL_STRIKE), "damage_zone")

    def test_the_ult_orb_is_still_an_orb(self):
        self.assertTrue(effects.is_effect_class(ULT_ORB))
        self.assertEqual(effects.classify(ULT_ORB), "orb")


def _character(ability: str, name: str) -> str:
    agent = name.split("_")[1]
    return f"/Game/Characters/{agent}/S0/{ability}/{name}.{name}_C"


class MissedClassTests(unittest.TestCase):
    """Effect classes whose names carry none of the generic keywords."""

    def test_trapwires_bolts_and_patches_are_effects_of_their_family(self):
        for path, kind in (
                (_character("Ability_4", "GameObject_Gumshoe_4_TripWire"), "trap"),
                (_character("Ability_Q", "GameObject_Hunter_Q_SonarBolt"), "recon"),
                (_character("Ability_Q", "Projectile_Hunter_Q_RevealBolt"), "recon"),
                (_character("Ability_Q", "GameObject_Hunter_Q_SonarPing"), "recon"),
                (_character("Ability_4", "GameObject_Cashew_4_SonarPing"), "recon"),
                (_character("Ability_4", "Patch_Nox_BarbedWire"), "damage_zone"),
                (_character("Ability_4", "Patch_Cable_4_NetToss"), "slow"),
                (_character("Ability_4", "Patch_NetToss"), "slow"),
                (_character("Ability_C", "Patch_Aggrobot_C_ExplodeyPatch"), "damage_zone"),
                (_character("Ability_X", "Patch_Pandemic_X_Circular"), "smoke")):
            with self.subTest(path=path):
                self.assertTrue(effects.is_effect_class(path))
                self.assertEqual(effects.classify(path), kind)

    def test_a_trapwires_second_end_and_its_controller_are_not_second_instances(self):
        self.assertFalse(effects.is_effect_class(
            _character("Ability_E", "GameObject_Gumshoe_E_TripWire_SecondWire")))
        self.assertFalse(effects.is_effect_class(
            _character("Ability_4", "Ability_Gumshoe_4_TripWire")))

    def test_an_orb_that_leaves_a_patch_is_still_an_orb(self):
        orb = _character("Ability_X", "GameObject_Aggrobot_Reclaim_Orb_ExplodeyPatch")
        self.assertEqual(effects.classify(orb), "orb")

    def test_registry_has_unique_consistent_full_paths(self):
        classes = ability_classes.ABILITY_CLASSES
        self.assertEqual(len(classes), len(ability_classes._ASSETS))
        self.assertEqual(classes[GIANTSLAYER].actor_category, "ability_weapon")
        self.assertNotIn(GIANTSLAYER.replace("FIre", "Fire"), classes)
        for path, label in classes.items():
            with self.subTest(path=path):
                self.assertTrue(path.startswith("/Game/Characters/") and path.endswith("_C"))
                self.assertIn(label.ability_slot, ("Grenade", "Ability1", "Ability2", "Ultimate", "Passive"))
                self.assertEqual(effects.is_effect_class(path), label.effect_type is not None)
                if label.effect_type:
                    self.assertIn(label.effect_type, effects.EFFECT_TYPES)
                    self.assertNotIn(label.actor_category, {"ability", "ability_weapon", "proxy", "warning"})

    def test_all_four_roster_slots_have_distinct_ability_actors(self):
        classes = ability_classes.ABILITY_CLASSES
        for agent in ability_classes._REFERENCE:
            slots = {label.ability_slot for path, label in classes.items()
                     if path.split("/")[3] == agent and label.actor_category == "ability"}
            with self.subTest(agent=agent):
                self.assertEqual(slots - {"Passive"}, {"Grenade", "Ability1", "Ability2", "Ultimate"})
        for asset, expected in (("Q_CycloneBoost", "Updraft"), ("E_Dash", "Tailwind"),
                                ("E_Dash_Production", "Tailwind")):
            leaf = "Ability_Wushu_" + asset
            path = f"/Game/Characters/Wushu/S0/Ability_{asset[0]}/{leaf}.{leaf}_C"
            self.assertEqual(classes[path].ability_name, expected)

    def test_exact_roles_override_keywords_and_folder_letters(self):
        for folder, name, slot, role, family in (
                ("Ability_Q", "GameObject_Nox_WallTrap", "Ability1", "trap", "trap"),
                ("Ability_4", "Zone_Gumshoe_4_Cage", "Ability1", "smoke", "smoke"),
                ("Ability_Q", "GameObject_Gumshoe_Q_CageTrap", "Ability1", "deployable", "trap"),
                ("Ability_4", "GameObject_Sequoia_4_MovingCover_Slower", "Grenade", "wall", "wall"),
                ("Ability_4", "GameObject_Killjoy_4_BeeSwarm_Damage", "Grenade", "ground_zone", "damage_zone"),
                ("Ability_4", "Projectile_Cable_4_NetToss", "Ability2", "projectile", "slow")):
            with self.subTest(name=name):
                path = _character(folder, name)
                self.assertTrue(effects.is_effect_class(path))
                row = effects._row(1, (10, None, None, None, path), 20)
                self.assertEqual((row["ability_slot"], row["actor_category"], row["effect_type"]),
                                 (slot, role, family))

    def test_unknown_folders_and_known_controllers_do_not_create_effects(self):
        for path in (_character("Ability_MapTargetSmoke", "GameObject_Sarge_4_SmokeManager_Production"),
                     "/Game/Characters/AggroBot/S0/Ability_E/Projectile_E_Aggrobot_OrbSpawner."
                     "Projectile_E_Aggrobot_OrbSpawner_C",
                     "/Game/Characters/X/S0/Ability_Smoke/Actor.Actor_C",
                     "/Game/Characters/X/Unrelated/Smoke.Smoke_C",
                     "/Game/Weapons/Projectile_Fire.Projectile_Fire_C"):
            with self.subTest(path=path):
                self.assertFalse(effects.is_effect_class(path))


class TallyTests(TempDirTestCase):
    def test_left_out_game_objects_and_orphan_closes_are_counted_and_printed(self):
        export = _export(self.tmp(), [(7, "close", 100), (8, "open", 200), (8, "close", 300), (9, "open", 400)])
        table = read_parquet(export / "actors.parquet")
        ping = _character("Ability_Q", "GameObject_Hunter_Q_Unclassified")
        classes = pa.array([CLASS, ping, ping, ping])
        pq.write_table(table.set_column(table.schema.get_field_index("class_path"), "class_path", classes),
                       export / "actors.parquet")
        rows, tally = effects.build_with_tally(export)
        self.assertEqual((rows, tally["closes_without_open"]), ([], 1))
        self.assertEqual(tally["skipped"], {"GameObject_Hunter_Q_Unclassified_C": 2})
        out = export.parent / "effects.parquet"
        code, stdout, _ = run_cli(effects.main, "--export", export, "--out", out)
        self.assertEqual(code, 0)
        for line in ("closes without an open, dropped: 1", "GameObject_ actors left out: 2",
                     "Patch_ actors left out: 0", "GameObject_Hunter_Q_Unclassified_C: 2"):
            self.assertIn(line, stdout)


    def test_companion_wire_ends_are_reported_separately_from_unmapped_classes(self):
        export = _export(self.tmp(), [(1, "open", 1), (2, "open", 2), (2, "close", 3)])
        second = _character("Ability_E", "GameObject_Gumshoe_E_TripWire_SecondWire")
        table = read_parquet(export / "actors.parquet")
        for path, count in ((_character("Ability_Q", "Projectile_Hunter_Q_New"), 1),
                            (_character("Ability_4", "Patch_Nox_BarbedWire"), 0)):
            pq.write_table(table.set_column(table.schema.get_field_index("class_path"), "class_path",
                                            pa.array([path, second, second])),
                           export / "actors.parquet")
            out = export.parent / "effects.parquet"
            code, stdout, _ = run_cli(effects.main, "--export", export, "--out", out)
            self.assertEqual(code, 0)
            self.assertIn(f"unmapped effect candidate classes: {count}", stdout)
            self.assertIn(f"Projectile_ actors left out: {count}", stdout)
            self.assertIn("companion tripwire ends: 1", stdout)
            self.assertEqual(read_parquet(out).num_rows, 1 - count)


class ActorKindTests(TempDirTestCase):
    """The table keeps a projectile and the zone it places as two rows, by
    design; `actor_kind` lets a consumer count one of them."""

    def test_actor_kind_is_the_class_leaf_prefix(self):
        for path, kind in (
                ("/Game/Characters/Wraith/S0/Ability_4/Projectile_Wraith_4_Smoke."
                 "Projectile_Wraith_4_Smoke_C", "projectile"),
                ("/Game/Characters/Wraith/S0/Ability_4/Zone_Wraith_4_Smoke."
                 "Zone_Wraith_4_Smoke_C", "zone"),
                (CLASS, "game_object"),
                ("/Game/Characters/Phoenix/S0/Ability_4/Production/NewMolotov/"
                 "Patch_Phoenix_MolotovFire.Patch_Phoenix_MolotovFire_C", "patch"),
                ("/Game/Characters/Hunter/S0/Ability_E/Drone/Pawn_Hunter_E_Drone."
                 "Pawn_Hunter_E_Drone_C", "pawn"),
                (ULT_ORB, "other")):
            with self.subTest(path=path):
                self.assertEqual(effects.actor_kind(path), kind)

    def test_every_row_carries_its_actor_kind(self):
        temp = self.tmp()
        export = _export(temp, [(7, "open", 100), (7, "close", 500)])
        with retained_parquet_readers() as readers:
            rows = effects.build_with_tally(export)[0]
            self.assertTrue(readers)
            self.assertTrue(all(reader.closed for reader in readers))
        self.assertEqual(rows[0]["actor_kind"], "game_object")
        self.assertIn("actor_kind", effects.SCHEMA.names)


SMOKE = "/Game/Characters/Wushu/S0/Ability_4/Projectile_Wushu_4_Smoke.Projectile_Wushu_4_Smoke_C"
WALL_MANAGER = "/Game/Characters/Phoenix/Wall_Manager.Wall_Manager_C_ClassNetCache"
MOVEMENT = ('{"linear_velocity":{"x":643,"y":-766,"z":-29},"location":{"x":-339,"y":954,"z":515},'
            '"rotation":{"pitch":1.4,"yaw":310.78125,"roll":0}}')


class TracksTests(TempDirTestCase):
    """`--tracks` flattens movement rows; an untyped one stays, counted."""

    def _write_export(self, root):
        export = _export(root, [(7, "open", 100)])
        rows = [(SMOKE, "ReplicatedMovement", MOVEMENT), (SMOKE, "ReplicatedMovement", None),
                (WALL_MANAGER, "MulticastAddSmokeScreenPoint.Translation", "(1.5,-2,3)"),
                (SMOKE, "Other", "x")]
        pq.write_table(pa.table({
            "time_ms": [10, 20, 30, 40], "packet_id": [1, 2, 3, 4], "actor_net_guid": [5, 5, 6, 5],
            "group_path": [r[0] for r in rows], "field_name": [r[1] for r in rows],
            "value_str": pa.array([r[2] for r in rows], pa.string())}), export / "fields.parquet")
        return export

    def setUp(self):
        self.root = self.tmp()
        self.export = self._write_export(self.root)

    def test_movement_and_wall_points_flatten_and_untyped_rows_stay(self):
        rows, untyped = effects.tracks(self.export)
        keys = ("source", "class_name", "x", "y", "z", "vx", "vy", "vz", "yaw")
        self.assertEqual([tuple(r[k] for k in keys) for r in rows], [
            ("ReplicatedMovement", "Projectile_Wushu_4_Smoke_C", -339, 954, 515, 643, -766, -29, 310.78125),
            ("ReplicatedMovement", "Projectile_Wushu_4_Smoke_C", *[None] * 7),
            ("MulticastAddSmokeScreenPoint", "Wall_Manager_C", 1.5, -2.0, 3.0, *[None] * 4)])
        self.assertEqual(untyped, {"Projectile_Wushu_4_Smoke_C": 1})

    def _write_tracks(self, rows):
        pq.write_table(pa.table({
            "time_ms": list(range(len(rows))), "packet_id": list(range(len(rows))),
            "actor_net_guid": [5] * len(rows),
            "group_path": [r[0] for r in rows], "field_name": [r[1] for r in rows],
            "value_str": pa.array([r[2] for r in rows], pa.string())}), self.export / "fields.parquet")

    def test_a_track_without_group_path_closes_the_input_when_it_fails(self):
        self._write_tracks([(None, "ReplicatedMovement", MOVEMENT)])
        with self.assert_parquet_error(ValueError, "group_path"):
            effects.tracks(self.export)
        out, tracks = self.root / "effects.parquet", self.root / "tracks.parquet"
        code, _, err = run_cli(effects.main, "--export", self.export, "--out", out, "--tracks", tracks)
        self.assertEqual(code, 1)
        self.assertIn("group_path", err)
        self.assertFalse(out.exists() or tracks.exists())

    def test_non_finite_points_keep_their_row_and_clear_all_coordinates_in_parquet(self):
        wall = "MulticastAddSmokeScreenPoint.Translation"
        self._write_tracks([(SMOKE, "ReplicatedMovement", MOVEMENT),
                            (SMOKE, "ReplicatedMovement", MOVEMENT.replace("954", "NaN")),
                            (WALL_MANAGER, wall, "(1.5,-2,3)"), (WALL_MANAGER, wall, "(1,2,1e400)")])
        out = self.root / "tracks.parquet"
        code, stdout, stderr = run_cli(effects.main, "--export", self.export, "--out",
                                       self.root / "effects.parquet", "--tracks", out)
        self.assertEqual(code, 0, stderr)
        with pq.ParquetFile(out, pre_buffer=False) as source:
            rows = source.read().to_pylist()
        axes = ("x", "y", "z", "vx", "vy", "vz", "yaw")
        self.assertEqual([tuple(r[axis] for axis in axes) for r in rows], [
            (-339, 954, 515, 643, -766, -29, 310.78125), (None,) * 7,
            (1.5, -2., 3., None, None, None, None), (None,) * 7])
        self.assertIn("untyped rows, kept with null coordinates: 2", stdout)

    def test_malformed_or_foreign_vectors_are_counted_with_null_coordinates(self):
        bad = ["not json", "[1, 2]", '"text"', "{}", '{"location": 3}', "7", "null",
               '{"location": false, "linear_velocity":{"x":2}}',
               '{"location":{"x":1}, "rotation":[]}', '{"linear_velocity":0}',
               '{"location":{"x":"a"},"linear_velocity":[]}']
        for token in ("NaN", "Infinity", "-Infinity", "1e400", "-1e400", "9" * 400):
            bad.extend(MOVEMENT.replace(number, token) for number in ("-339", "954", "515", "643", "-766",
                                                                       "-29", "310.78125"))
        wall_bad = ["(1,2)", "(a,b,c)", "()", "(1,2,3,4)", "", "(nan,2,3)", "(1,inf,3)",
                    "1,2,3", "(1,2,3", "1,2,3)", "((1,2,3))",
                    "(1,2,-inf)", "(1e400,2,3)", "(1,2,1e400)"]
        rows = [(SMOKE, "ReplicatedMovement", value) for value in bad] + [
            (WALL_MANAGER, "MulticastAddSmokeScreenPoint.Translation", value) for value in wall_bad]
        self._write_tracks(rows)
        got, untyped = effects.tracks(self.export)
        self.assertEqual(len(got), len(rows), "a malformed row stays, never dropped")
        axes = ("x", "y", "z", "vx", "vy", "vz", "yaw")
        for row, (_, _, value) in zip(got, rows):
            with self.subTest(value=value):
                self.assertTrue(all(row[axis] is None for axis in axes), row)
        # "{}" is well formed JSON with no position: null, but not untyped.
        self.assertEqual(dict(untyped), {"Projectile_Wushu_4_Smoke_C": len(bad) - 1,
                                         "Wall_Manager_C": len(wall_bad)})

    def test_partial_coordinates_and_bad_rotations_do_not_publish_positions(self):
        bad = ['{"location":{"x":1,"z":2}}', MOVEMENT.replace('"x":643', '"x":null'),
               MOVEMENT.replace('"yaw":310.78125', '"yaw":null'),
               MOVEMENT.replace('"pitch":1.4', '"pitch":true')]
        self._write_tracks([(SMOKE, "ReplicatedMovement", text) for text in bad])
        rows, untyped = effects.tracks(self.export)
        self.assertEqual(sum(untyped.values()), len(bad))
        for row in rows:
            self.assertTrue(all(row[key] is None for key in ("x", "y", "z", "vx", "vy", "vz", "yaw")))

    def test_contradictory_track_projections_clear_the_whole_position(self):
        path = self.export / "fields.parquet"
        table = read_parquet(path)
        for key, val in (("value_bool", False), ("value_i64", 0), ("value_f64", 0.), ("object_net_guid", 2)):
            with self.subTest(key=key):
                pq.write_table(table.append_column(key, [pa.array([val] * 4)]), path)
                rows, untyped = effects.tracks(self.export)
                self.assertEqual(untyped, {"Projectile_Wushu_4_Smoke_C": 2, "Wall_Manager_C": 1})
                self.assertEqual([r["packet_id"] for r in rows], [1, 2, 3])
                for row in rows:
                    self.assertTrue(all(row[axis] is None for axis in ("x", "y", "z", "vx", "vy", "vz", "yaw")))

    def test_track_coordinates_need_unsigned_integer_ids_and_clocks(self):
        for key, bad in (("time_ms", -1), ("packet_id", 0.), ("actor_net_guid", 2**32)):
            with self.subTest(key=key):
                self._write_tracks([(SMOKE, "ReplicatedMovement", MOVEMENT)])
                replace_column_value(self.export / "fields.parquet", key, bad)
                with self.assertRaisesRegex(ValueError, f"'{key}' must contain uint32"):
                    effects.tracks(self.export)

    def test_rounded_track_coordinates_are_untyped_and_signed_zero_survives_parquet(self):
        import math

        self._write_tracks([(SMOKE, "ReplicatedMovement", MOVEMENT.replace("-339", str(number)))
                            for number in (2**53 + 1, -(2**53 + 1), 2**53 + 2, "-0")])
        target = self.root / "tracks.parquet"
        code, stdout, stderr = run_cli(effects.main, "--export", self.export, "--out",
                                       self.root / "effects.parquet", "--tracks", target)
        self.assertEqual(code, 0, stderr)
        rows = read_parquet(target).to_pylist()
        self.assertEqual(len(rows), 4)
        with self.subTest("loss"):
            self.assertIn("untyped rows, kept with null coordinates: 2", stdout)
        for row in rows[:2]:
            with self.subTest(time=row["time_ms"]):
                self.assertTrue(all(row[axis] is None for axis in effects.TRACK_AXES))
        self.assertEqual(rows[2]["x"], 2**53 + 2)
        self.assertEqual(math.copysign(1.0, rows[3]["x"]), -1.0)


    def test_invalid_movement_json_cannot_supply_a_plausible_track(self):
        for text in ('{"location":{"x":0,"x":1}}', '{"location":{"x":1},"other":1e309}', DEEP_JSON):
            with self.subTest(prefix=text[:32]):
                self._write_tracks([(SMOKE, "ReplicatedMovement", text)])
                rows, untyped = effects.tracks(self.export)
                self.assertEqual([r["x"] for r in rows], [None])
                self.assertEqual(sum(untyped.values()), 1)

    def test_non_text_tracks_are_kept_and_counted(self):
        self._write_tracks([(SMOKE, "ReplicatedMovement", None),
                            (WALL_MANAGER, "MulticastAddSmokeScreenPoint.Translation", None)])
        for value in (1, False, MOVEMENT.encode(), [1, 2, 3]):
            with self.subTest(value=value):
                replace_column_value(self.export / "fields.parquet", "value_str", value)
                rows, untyped = effects.tracks(self.export)
                self.assertEqual([row["time_ms"] for row in rows], [0, 1])
                self.assertEqual(untyped, {"Projectile_Wushu_4_Smoke_C": 1, "Wall_Manager_C": 1})
                for row in rows:
                    self.assertTrue(all(row[k] is None for k in ("x", "y", "z", "vx", "vy", "vz", "yaw")))

    def test_the_cli_writes_the_tracks_and_prints_the_untyped_count(self):
        out = self.root
        with contextlib.redirect_stdout(io.StringIO()) as stdout:
            code = effects.main(["--export", str(self.export), "--out", str(out / "effects.parquet"),
                                 "--tracks", str(out / "tracks.parquet")])
        self.assertEqual(code, 0)
        with pq.ParquetFile(out / "tracks.parquet", pre_buffer=False) as source:
            self.assertEqual(source.read().num_rows, 3)
        self.assertIn("untyped rows, kept with null coordinates: 1", stdout.getvalue())

    def test_cli_escapes_unencodable_output_paths_after_publishing(self):
        out, tracks = self.root / "\uacb0\uacfc.parquet", self.root / "\ud2b8\ub799.parquet"
        code, stdout, stderr = run_cli(effects.main, "--export", self.export,
                                       "--out", out, "--tracks", tracks, encoding="cp1252")
        self.assertEqual((code, stderr), (0, ""))
        self.assertEqual(read_parquet(out)["effect_type"].to_pylist(), ["smoke"])
        self.assertEqual(read_parquet(tracks).num_rows, 3)
        self.assertIn(r"\uacb0\uacfc.parquet", stdout)
        self.assertIn(r"\ud2b8\ub799.parquet", stdout)

    def test_an_output_naming_an_export_table_or_the_other_output_is_refused(self):
        inputs = {path: path.read_bytes() for path in self.export.iterdir()}
        for out, tracks in (("effects.parquet", self.export / "fields.parquet"),
                            (self.export / "actors.parquet", "tracks.parquet"), ("same", "same")):
            code = effects.main(["--export", str(self.export), "--out", str(self.root / out),
                                 "--tracks", str(self.root / tracks)])
            self.assertEqual(code, 1)
        self.assertEqual({path: path.read_bytes() for path in self.export.iterdir()}, inputs)

    def test_reserves_unread_and_optional_tables_before_writing_either_output(self):
        movement = self.export / "movement.parquet"
        movement.write_bytes(b"original movement")
        generated = self.export / "active_effects.parquet"
        before = {p: p.read_bytes() for p in self.export.iterdir()}
        for name in ("movement.parquet", "checkpoint_guid_entries.parquet", "manifest.json"):
            protected = self.export / name
            for out, tracks in ((protected, generated), (generated, protected)):
                with self.subTest(out=out, tracks=tracks):
                    code, stdout, stderr = run_cli(effects.main, "--export", self.export,
                                                   "--out", out, "--tracks", tracks)
                    self.assertEqual(code, 1)
                    self.assertIn("FAILED", stderr)
                    self.assertFalse(stdout)
                    self.assertEqual({p: p.read_bytes() for p in self.export.iterdir()}, before)

    def test_regenerates_both_derived_tables_inside_the_export(self):
        out = self.export / "active_effects.parquet"
        tracks = self.export / "actor_tracks.parquet"
        for _ in range(2):
            code, _, _ = run_cli(effects.main, "--export", self.export, "--out", out, "--tracks", tracks)
            self.assertEqual(code, 0)
        self.assertEqual(schema_of(out), effects.SCHEMA)
        self.assertEqual(schema_of(tracks), effects.TRACK_SCHEMA)
        self.assertEqual(set(self.export.iterdir()), {out, tracks, self.export / "fields.parquet",
                                                      self.export / "actors.parquet"})

    def test_denied_output_check_keeps_the_existing_table(self):
        out = self.root / "effects.parquet"
        out.write_bytes(b"previous")
        with denied_stat(out):
            code, stdout, err = run_cli(effects.main, "--export", self.export, "--out", out)
        self.assertEqual((code, stdout), (1, ""))
        self.assertIn("FAILED:", err)
        self.assertEqual(out.read_bytes(), b"previous")

    def test_denied_actors_read_is_reported_as_an_input_error(self):
        with denied_stat(self.export / "actors.parquet"):
            self.assert_export_refused(effects.main, self.export, self.root / "active.parquet", prior=b"old")

    def test_refuses_a_link_created_during_extraction(self):
        build = effects.build_with_tally
        for parent in (False, True):
            for option in ("single", "out", "tracks"):
                with self.subTest(parent=parent, option=option), contextlib.ExitStack() as stack:
                    root = self.tmp()
                    export = self._write_export(root)
                    link, other = root / "link", root / "other"
                    saved = export / "fields.parquet" if parent else root / "saved"
                    if not parent:
                        saved.write_bytes(b"previous")
                    before = saved.read_bytes()
                    target = link / saved.name if parent else link

                    def read(directory):
                        result = build(directory)
                        if parent:
                            stack.enter_context(refused_symlink(link, export, "resolve", directory=True))
                        else:
                            stack.enter_context(refused_symlink(link, saved, "lstat"))
                        return result

                    out, tracks = (other, target) if option == "tracks" else (target, other)
                    extra = () if option == "single" else ("--tracks", tracks)
                    with mock.patch.object(effects, "build_with_tally", read):
                        code, stdout, err = run_cli(effects.main, "--export", export, "--out", out, *extra)
                    self.assertEqual((code, stdout), (1, ""), err)
                    self.assertIn("aliases an input" if parent else "regular file", err)
                    self.assertEqual(saved.read_bytes(), before)
                    self.assertFalse(other.exists())

    def test_track_encoding_failure_preserves_both_previous_outputs(self):
        out, tracks = self.root / "effects.parquet", self.root / "tracks.parquet"
        out.write_bytes(b"old effects")
        tracks.write_bytes(b"old tracks")
        write = pq.write_table

        def fail_tracks(table, *args, **kwargs):
            if table.schema == effects.TRACK_SCHEMA:
                self.assertEqual(out.read_bytes(), b"old effects")
                raise OSError("track encoding failure")
            write(table, *args, **kwargs)

        with mock.patch.object(pq, "write_table", side_effect=fail_tracks):
            with self.assertRaisesRegex(OSError, "track encoding failure"):
                run_cli(effects.main, "--export", self.export, "--out", out, "--tracks", tracks)
        self.assertEqual((out.read_bytes(), tracks.read_bytes()), (b"old effects", b"old tracks"))
        self.assertEqual(set(self.root.iterdir()), {out, tracks, self.export})

    def test_second_publish_failure_rolls_back_the_first_file(self):
        out, tracks = self.root / "effects.parquet", self.root / "tracks.parquet"
        tracks.write_bytes(b"old tracks")
        replace = os.replace

        def refuse_tracks(src, dst):
            if Path(dst).resolve() == tracks.resolve():
                raise OSError("tracks in use")
            replace(src, dst)

        for prior in (False, True):
            if prior:
                out.write_bytes(b"old effects")
            with mock.patch.object(os, "replace", side_effect=refuse_tracks):
                with self.assertRaisesRegex(OSError, "tracks in use"):
                    run_cli(effects.main, "--export", self.export, "--out", out, "--tracks", tracks)
            self.assertEqual(tracks.read_bytes(), b"old tracks")
            if prior:
                self.assertEqual(out.read_bytes(), b"old effects")
            self.assertEqual(set(self.root.iterdir()), {tracks, self.export} | ({out} if prior else set()))


class ActorGuidWidthTests(TempDirTestCase):
    """The export stores actor_net_guid as uint32; a GUID with the top bit set
    must survive into the output instead of wrapping negative or overflowing."""

    GUID = 0x8000_0001

    def test_the_schema_holds_every_uint32_guid(self):
        self.assertEqual(effects.SCHEMA.field("actor_net_guid").type, pa.int64())
        self.assertEqual(effects.TRACK_SCHEMA.field("actor_net_guid").type, pa.int64())

    def test_a_guid_above_int32_max_is_written_and_read_back_unchanged(self):
        root = self.tmp()
        export = root / "export"
        export.mkdir()
        n = 2
        pq.write_table(pa.table({
            "actor_net_guid": pa.array([self.GUID, 0xFFFF_FFFF], pa.uint32()),
            "event": pa.array(["open", "open"], pa.string()),
            "time_ms": pa.array([100, 200], pa.uint32()),
            "class_path": pa.array([CLASS] * n, pa.string()),
            "spawn_x": pa.array([1.0] * n, pa.float32()),
            "spawn_y": pa.array([2.0] * n, pa.float32()),
            "spawn_z": pa.array([3.0] * n, pa.float32())}), export / "actors.parquet")
        out = root / "effects.parquet"
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(effects.main(["--export", str(export), "--out", str(out)]), 0)
        with pq.ParquetFile(out, pre_buffer=False) as source:
            table = source.read()
        self.assertEqual(table.schema.field("actor_net_guid").type, pa.int64())
        self.assertEqual(sorted(table.column("actor_net_guid").to_pylist()), [self.GUID, 0xFFFF_FFFF])
