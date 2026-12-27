"""Guards for the spike-custody view: the owner classification, the one place
the script judges rather than reads a column (an `Owner` NetGUID is the player
carrying the spike, nobody, or a proxy walked back through its `Instigator`);
the plant-time carrier lookup; the failure conditions; and the whole join on a
synthetic export whose carrier is a reconnected player's earlier pawn."""
import contextlib
import json
import subprocess
import sys
import unittest
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, denied_stat, linked_output, read_parquet, refused_symlink, run_cli
from wire_fixtures import FIELD_SCHEMA, field_row, packed
import extract_spike_carrier as spike


PAWNS = {576: "gekko-uuid", 870: "other-uuid"}
GROUND = "/Game/Weapons/WeaponPickups/EquippableGroundPickup.EquippableGroundPickup_C"
PROJECTILE = "/Game/Weapons/WeaponPickups/EquippablePickupProjectile.EquippablePickupProjectile_C"
WINGMAN = "/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade.Pawn_Aggrobot_SeekerNade_C"


class ClassifyOwnerTests(unittest.TestCase):
    def test_a_manifest_character_carries_it_itself(self):
        self.assertEqual(
            spike.classify_owner(576, "/Game/Whatever.Pawn_C", PAWNS, {}),
            ("player", 576, ""))

    def test_a_ground_pickup_means_nobody_has_it(self):
        self.assertEqual(
            spike.classify_owner(999, GROUND, PAWNS, {}), ("loose", None, ""))

    def test_a_similarly_named_owner_is_not_classified_as_a_drop(self):
        self.assertEqual(spike.classify_owner(999, GROUND + "_Preview", PAWNS, {}),
                         ("unknown", None, ""))

    def test_a_drop_projectile_also_means_nobody_has_it(self):
        self.assertEqual(
            spike.classify_owner(999, PROJECTILE, PAWNS, {}),
            ("loose", None, ""))

    def test_a_proxy_resolves_through_its_own_instigator(self):
        """Gekko's Wingman really does carry and plant the spike."""
        kind, carrier, proxy = spike.classify_owner(
            5924, WINGMAN, PAWNS, {5924: 576})
        self.assertEqual((kind, carrier), ("proxy", 576))
        self.assertIn("Pawn_Aggrobot_SeekerNade", proxy)

    def test_a_proxy_whose_instigator_is_not_a_player_stays_unknown(self):
        """No guessing: an unrecognised chain is reported, not attributed."""
        self.assertEqual(
            spike.classify_owner(5924, WINGMAN, PAWNS, {5924: 4242}),
            ("unknown", None, ""))

    def test_neither_a_matching_suffix_nor_an_instigator_establishes_a_proxy(self):
        for path in (None, "/Game/Other.Other_C", "/Other/" + GROUND.split("/")[-1],
                     "/Other/" + PROJECTILE.split("/")[-1], "/Other/" + WINGMAN.split("/")[-1]):
            with self.subTest(path=path):
                self.assertEqual(spike.classify_owner(950, path, PAWNS, {950: 576}), ("unknown", None, ""))

    def test_an_owner_with_no_class_and_no_instigator_stays_unknown(self):
        self.assertEqual(
            spike.classify_owner(999, None, PAWNS, {}), ("unknown", None, ""))

    def test_the_player_check_wins_over_a_loose_looking_class(self):
        """A pawn in the manifest is the carrier whatever its class path says."""
        self.assertEqual(
            spike.classify_owner(576, GROUND, PAWNS, {}), ("player", 576, ""))


def interval(from_ms, to_ms, subject="gekko-uuid", pawn=576):
    return {"from_ms": from_ms, "to_ms": to_ms, "holder_kind": "player",
            "bomb_net_guid": 900, "owner_net_guid": pawn,
            "carrier_pawn_guid": pawn, "carrier_subject": subject,
            "via_proxy_class": "", "round_number": 1}


class CarrierAtTests(unittest.TestCase):
    """Who held the spike at a given instant -- the plant-time join."""

    def test_the_interval_covering_the_moment_is_the_carrier(self):
        held = [interval(0, 100), interval(100, 900), interval(900, 1000)]
        self.assertEqual(spike.carrier_at(held, 500), held[1])

    def test_an_open_ended_final_interval_still_covers_later_moments(self):
        """`to_ms` is None when the bomb actor never closed."""
        held = [interval(0, 100), interval(100, None)]
        self.assertEqual(spike.carrier_at(held, 99999), held[1])

    def test_a_moment_nobody_was_carrying_it_resolves_to_nobody(self):
        self.assertIsNone(spike.carrier_at([interval(0, 100)], 500))

    def test_no_intervals_at_all_resolves_to_nobody(self):
        self.assertIsNone(spike.carrier_at([], 500))

    def test_a_boundary_with_a_different_owner_is_unresolved(self):
        for kind in ("loose", "unknown", "player", "proxy"):
            with self.subTest(kind=kind):
                rows = [interval(100, 200), interval(200, 300, pawn=870)]
                rows[1]["holder_kind"] = kind
                self.assertIsNone(spike.carrier_at(rows, 200))

    def test_a_plant_tied_with_terminal_close_is_unresolved(self):
        self.assertIsNone(spike.carrier_at([interval(100, 200)], 200))

    def test_repeated_same_owner_writes_preserve_attribution(self):
        rows = [interval(100, 200), interval(200, 200), interval(200, 300)]
        self.assertEqual(spike.carrier_at(rows, 200), rows[-1])

    def test_a_zero_duration_noncarrier_preserves_boundary_ambiguity(self):
        rows = [interval(100, 200), interval(200, 200), interval(200, 300)]
        rows[1]["holder_kind"] = "loose"
        self.assertIsNone(spike.carrier_at(rows, 200))


class UnresolvedTests(unittest.TestCase):
    """No custody at all, or a plant with no carrier, fails the run."""

    PLANTED = {"group": ["spikePlanted"], "time1": [500]}

    def test_a_plant_with_a_carrier_resolves(self):
        self.assertEqual(
            spike.unresolved([interval(0, 900)], self.PLANTED), [])

    def test_a_plant_with_no_carrier_is_a_failure(self):
        problems = spike.unresolved([interval(0, 100)], self.PLANTED)
        self.assertTrue(problems)
        self.assertIn("500", " ".join(problems))

    def test_an_extraction_with_no_custody_at_all_is_a_failure(self):
        """An empty Parquet is not an answer."""
        problems = spike.unresolved([], {"group": [], "time1": []})
        self.assertTrue(problems)
        self.assertIn("no custody", " ".join(problems).lower())

    def test_every_unresolved_plant_is_named_not_just_the_first(self):
        events = {"group": ["spikePlanted", "spikePlanted"], "time1": [500, 700]}
        self.assertEqual(len(spike.unresolved([interval(0, 100)], events)), 2)

    def test_a_replay_with_custody_and_no_plants_is_not_a_failure(self):
        """Not every replay has a plant; only a plant that lost its carrier."""
        self.assertEqual(
            spike.unresolved([interval(0, 900)], {"group": [], "time1": []}), [])

    def test_a_plant_at_a_noncarrier_transition_is_unresolved(self):
        for kind in ("loose", "unknown"):
            with self.subTest(kind=kind):
                rows = [interval(100, 200), interval(200, 300)]
                rows[1]["holder_kind"] = kind
                events = {"group": ["spikePlanted"], "time1": [200]}
                self.assertEqual(len(spike.unresolved(rows, events)), 1)


BOMB = "/Game/Equippables/Bomb/BombEquippable.BombEquippable_C"
PLAYER_STATE = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
WRAITH = "/Game/Characters/Wraith/Wraith_PC.Wraith_PC_C"


class ReconnectedCarrierTests(TempDirTestCase):
    """A later SpawnedCharacter replaces the pawn that planted the spike."""

    def export(self):
        root = self.tmp()
        # PlayerState 300 has a subject and no character, as some real ones do.
        (root / "manifest.json").write_text(json.dumps({"players": [
            {"actor_net_guid": 256, "subject": "reconnected", "character_net_guid": 45530},
            {"actor_net_guid": 300, "subject": "no-character", "character_net_guid": None}]}),
            encoding="utf-8")

        def field(time_ms, actor, group, name, value):
            return {"time_ms": time_ms, "packet_id": time_ms, "actor_net_guid": actor,
                    "object_net_guid": None, "group_path": group, "field_name": name,
                    "value_i64": value, "raw_bits": None}

        fields = [field(66, 256, PLAYER_STATE, "SpawnedCharacter", 1510),
                  field(100, 900, BOMB, "Owner", 1510),
                  field(300, 900, BOMB, "Owner", 950),
                  field(1851838, 256, PLAYER_STATE, "SpawnedCharacter", 0),
                  field(1948245, 256, PLAYER_STATE, "SpawnedCharacter", 45530),
                  field(1948300, 900, BOMB, "Owner", 45530)]
        pq.write_table(pa.Table.from_pylist(fields, schema=pa.schema([
            ("time_ms", pa.uint32()), ("packet_id", pa.uint32()),
            ("actor_net_guid", pa.uint32()), ("object_net_guid", pa.uint32()),
            ("group_path", pa.string()), ("field_name", pa.string()),
            ("value_i64", pa.int64()), ("raw_bits", pa.binary())])), root / "fields.parquet")
        actors = [{"time_ms": 66, "actor_net_guid": 1510, "event": "open", "class_path": WRAITH},
                  {"time_ms": 90, "actor_net_guid": 900, "event": "open", "class_path": BOMB},
                  {"time_ms": 290, "actor_net_guid": 950, "event": "open", "class_path": GROUND}]
        pq.write_table(pa.Table.from_pylist(actors, schema=pa.schema([
            ("time_ms", pa.uint32()), ("actor_net_guid", pa.uint32()),
            ("event", pa.string()), ("class_path", pa.string())])), root / "actors.parquet")
        events = {"group": ["roundStarted", "spikePlanted"], "time1": [50, 250],
                  "metadata": ["5", None]}
        pq.write_table(pa.table(events), root / "events.parquet")
        return root

    def test_an_earlier_pawn_of_a_reconnected_player_is_the_carrier(self):
        rows = spike.build(self.export())[0]
        first = rows[0]
        self.assertEqual((first["owner_net_guid"], first["holder_kind"]), (1510, "player"))
        self.assertEqual(first["carrier_subject"], "reconnected")
        self.assertIn("SpawnedCharacter history", first["carrier_identity_provenance"])
        self.assertEqual(rows[-1]["carrier_identity_provenance"],
                         "manifest.players.character_net_guid (SpawnedCharacter)")
        self.assertIsNone(rows[1]["carrier_identity_provenance"])

    def test_the_plant_by_the_earlier_pawn_resolves(self):
        rows, events = spike.build(self.export())[:2]
        self.assertEqual(spike.unresolved(rows, events), [])

    def test_a_loose_spike_has_no_carrier_subject(self):
        loose = spike.build(self.export())[0][1]
        self.assertEqual((loose["holder_kind"], loose["carrier_pawn_guid"]), ("loose", None))
        self.assertIsNone(loose["carrier_subject"])

    def test_proxy_changes_split_custody_without_retroactive_or_nested_attribution(self):
        root = self.export()
        actors = read_parquet(root / "actors.parquet")
        rows = actors.to_pylist()
        rows[-1]["class_path"] = WINGMAN
        rows.append(dict(rows[-1], time_ms=900, event="close", class_path=None))
        pq.write_table(pa.Table.from_pylist(rows, schema=actors.schema), root / "actors.parquet")
        fields = read_parquet(root / "fields.parquet")
        rows = fields.to_pylist()

        def instigator(t, pawn, obj=None):
            return dict(rows[2], actor_net_guid=950, object_net_guid=obj, group_path=WINGMAN,
                        field_name="Instigator", value_i64=pawn, time_ms=t, packet_id=t)

        rows.extend([instigator(400, 1510), instigator(450, 45530, obj=123),
                     instigator(500, 45530), instigator(600, 0), instigator(700, 1510)])
        pq.write_table(pa.Table.from_pylist(rows, schema=fields.schema), root / "fields.parquet")
        result = spike.build(root)[0]
        self.assertEqual([(r["from_ms"], r["carrier_pawn_guid"]) for r in result
                          if r["owner_net_guid"] == 950],
                         [(300, None), (400, 1510), (500, 45530), (600, None),
                          (700, 1510), (900, None)])
        self.assertIsNone(spike.carrier_at(result, 350))
        self.assertEqual(spike.carrier_at(result, 475)["holder_kind"], "proxy")
        self.assertIsNone(spike.carrier_at(result, 500))
        self.assertIsNone(spike.carrier_at(result, 650))
        self.assertIsNone(spike.carrier_at(result, 950))

    def test_late_same_packet_proxy_write_cannot_rewrite_the_previous_owner(self):
        log = [((100, 1, 3), 950), ((200, 2, 7), 870)]
        histories = {950: [((100, 1, 4), 576), ((200, 2, 8), 870)]}
        actors = {950: [((50, 0, -1), "open", WINGMAN)]}
        changes = list(spike._custody_changes(log, histories, None, actors, PAWNS))
        self.assertEqual([(pos[0], owner, pawn) for pos, owner, _, pawn, _, _ in changes],
                         [(100, 950, None), (100, 950, 576), (200, 870, 870)])

    def test_owner_after_bomb_close_does_not_publish_negative_duration(self):
        root = self.export()
        actors = read_parquet(root / "actors.parquet")
        rows = actors.to_pylist()
        rows.append(dict(rows[1], time_ms=250, event="close", class_path=None))
        pq.write_table(pa.Table.from_pylist(rows, schema=actors.schema), root / "actors.parquet")
        output = root / "custody.parquet"
        output.write_bytes(b"previous")
        code, _, err = run_cli(spike.main, "--export", root, "--out", output,
                               prog="extract_spike_carrier.py")
        self.assertEqual(code, 1)
        self.assertIn("follows actor close", err)
        self.assertEqual(output.read_bytes(), b"previous")

    def test_input_paths_and_symlink_aliases_are_refused_before_build(self):
        for name in ("fields.parquet", "actors.parquet", "manifest.json", "events.parquet",
                     "movement.parquet", "checkpoint_fields.parquet"):
            for alias in (False, True):
                with self.subTest(name=name, alias=alias):
                    root = self.export()
                    source = root / name
                    if not source.exists():
                        source.write_bytes(b"unread export input")
                    before = source.read_bytes()
                    target = root / "alias.parquet" if alias else source
                    link = refused_symlink(target, source, "resolve") if alias else contextlib.nullcontext()
                    with link, mock.patch.object(spike, "build", wraps=spike.build) as build:
                        code = run_cli(spike.main, "--export", root, "--out", target,
                                       prog="extract_spike_carrier.py")[0]
                    self.assertEqual(code, 1)
                    self.assertEqual(source.read_bytes(), before)
                    build.assert_not_called()

    def test_an_optional_input_cannot_be_created_as_a_directory(self):
        root = self.export()
        missing = root / "checkpoint_fields.parquet"
        code, _, err = run_cli(spike.main, "--export", root, "--out", missing / "derived.parquet",
                               prog="extract_spike_carrier.py")
        self.assertEqual(code, 1)
        self.assertIn("FAILED", err)
        self.assertFalse(missing.exists())

    def test_existing_analysis_and_hard_link_outputs_can_be_replaced(self):
        for hard_link in (False, True):
            with self.subTest(hard_link=hard_link):
                root = self.export()
                source, target = root / "fields.parquet", root / "spike_carrier.parquet"
                before = source.read_bytes()
                if hard_link:
                    context = linked_output(source, target)
                else:
                    target.write_bytes(b"previous analysis")
                    context = contextlib.nullcontext()
                with context:
                    code = run_cli(spike.main, "--export", root, "--out", target,
                                   prog="extract_spike_carrier.py")[0]
                    self.assertEqual(code, 0)
                    self.assertEqual(source.read_bytes(), before)
                    self.assertEqual(read_parquet(target).column_names, spike.SCHEMA.names)

    def test_cli_reports_unresolved_custody_at_and_after_the_drop(self):
        for plant_ms, expected in ((299, 0), (300, 1), (301, 1)):
            with self.subTest(plant_ms=plant_ms):
                root = self.export()
                pq.write_table(pa.table({"group": ["spikePlanted"],
                                        "time1": [plant_ms], "metadata": [None]}),
                               root / "events.parquet")
                target = root / "spike_carrier.parquet"
                result = subprocess.run(
                    [sys.executable, "-B", "-W", "error", spike.__file__,
                     "--export", str(root), "--out", str(target)],
                     capture_output=True, text=True, encoding="utf-8", errors="strict",
                     check=False)
                self.assertEqual(result.returncode, expected, result.stderr)
                self.assertEqual(read_parquet(target)["owner_net_guid"].to_pylist(),
                                 [1510, 950, 45530])

    def test_by_kind_prints_every_holder_kind_even_when_zero(self):
        root = self.export()
        out = root / "custody.parquet"
        code, stdout, err = run_cli(spike.main, "--export", root, "--out", out,
                                    prog="extract_spike_carrier.py")
        self.assertEqual(code, 0, err)
        counts = {}
        for line in stdout.splitlines():
            parts = line.split()
            if len(parts) == 2 and parts[0] in spike.HOLDER_KINDS:
                counts[parts[0]] = int(parts[1])
        self.assertEqual(counts, {"player": 2, "loose": 1, "proxy": 0, "unknown": 0})

    def test_cli_escapes_an_unencodable_output_path_after_publishing(self):
        root = self.export()
        out = root / "\uacb0\uacfc.parquet"
        code, stdout, err = run_cli(spike.main, "--export", root, "--out", out,
                                    prog="extract_spike_carrier.py", encoding="cp1252")
        self.assertEqual((code, err), (0, ""))
        self.assertEqual(read_parquet(out)["owner_net_guid"].to_pylist(), [1510, 950, 45530])
        self.assertIn(r"\uacb0\uacfc.parquet", stdout)

    def test_custody_requires_a_single_consistent_reference_projection(self):
        for name, group, actor, obj in (("Owner", BOMB, 900, None),
                                        ("Instigator", WINGMAN, 950, None),
                                        ("CurrentEquippable", "AresInventory", 1510, 1508),
                                        ("SpawnedCharacter", PLAYER_STATE, 256, None)):
            for wrong in ({"value_str": "1510"}, {"raw_bits": b"\x00", "bit_count": 8},
                          {"raw_bits": b"\xcd\x16", "bit_count": 15}):
                with self.subTest(field=name, wrong=wrong):
                    root = self.export()
                    path = root / "fields.parquet"
                    fields = read_parquet(path)
                    schema = fields.schema.append(pa.field("bit_count", pa.uint32())).append(
                        pa.field("value_str", pa.string()))
                    rows = fields.to_pylist()
                    rows.append(dict(rows[1], actor_net_guid=actor, object_net_guid=obj, field_name=name,
                                     group_path=group, **wrong))
                    pq.write_table(pa.Table.from_pylist(rows, schema=schema), path)
                    self.assert_export_refused(spike.main, root, root / "custody", prior=b"previous",
                                               prog="extract_spike_carrier.py")

    def test_self_instigator_is_allowed_but_self_owner_is_not(self):
        root = self.export()
        path = root / "fields.parquet"
        fields = read_parquet(path)
        schema = fields.schema.append(pa.field("bit_count", pa.uint32()))
        rows = fields.to_pylist()
        rows.append(dict(rows[1], actor_net_guid=1510, field_name="Instigator", group_path=WRAITH))
        for row in (rows[1], rows[-1]):
            row.update(raw_bits=b"\xcd\x16", bit_count=16)
        pq.write_table(pa.Table.from_pylist(rows, schema=schema), path)
        self.assertEqual(spike.build(root)[0][0]["carrier_pawn_guid"], 1510)
        rows[1].update(raw_bits=None, value_i64=900)
        pq.write_table(pa.Table.from_pylist(rows, schema=schema), path)
        with self.assertRaisesRegex(ValueError, "Owner"):
            spike.build(root)

    def test_proxy_inventory_does_not_cross_component_owners(self):
        for obj in (1510, 123):
            with self.subTest(obj=obj):
                root = self.export()
                path = root / "fields.parquet"
                fields = read_parquet(path)
                rows = fields.to_pylist()
                for actor in (1510, 45530):
                    rows.append(dict(rows[1], actor_net_guid=actor, object_net_guid=obj, value_i64=900,
                                     field_name="NewCurrentEquippable", group_path="AresInventory"))
                pq.write_table(pa.Table.from_pylist(rows, schema=fields.schema), path)
                with self.assertRaises(ValueError):
                    spike.build(root)

    def test_tied_start_numbers_apply_the_same_rule_for_legacy_and_word0(self):
        for field, numbers in (("word0", [6, 5]), ("metadata", ["6", "5"])):
            events = {"group": ["roundStarted"] * 2, "time1": [60, 60], field: numbers}
            with self.subTest(field=field):
                self.assertEqual(spike._round_starts(events), ([(60, 5), (60, 6)], 0))
                events[field] = [numbers[0], None]
                self.assertEqual(spike._round_starts(events), ([(60, None), (60, 6)], 1))

    def test_an_untyped_owner_row_is_refused_not_silently_dropped(self):
        root = self.export()
        table = read_parquet(root / "fields.parquet")
        rows = table.to_pylist()
        rows.append(dict(rows[1], time_ms=150, packet_id=150, value_i64=None))
        pq.write_table(pa.Table.from_pylist(rows, schema=table.schema), root / "fields.parquet")
        with self.assertRaisesRegex(ValueError, "no typed value"):
            spike.build(root)

    def test_an_untyped_instigator_row_is_refused_not_read_as_a_clear(self):
        root = self.export()
        table = read_parquet(root / "fields.parquet")
        rows = table.to_pylist()
        rows.append(dict(rows[1], actor_net_guid=950, group_path=WINGMAN, field_name="Instigator",
                         time_ms=350, packet_id=350, value_i64=None))
        pq.write_table(pa.Table.from_pylist(rows, schema=table.schema), root / "fields.parquet")
        with self.assertRaisesRegex(ValueError, "no typed value"):
            spike.build(root)

    def test_float_and_out_of_range_coordinates_cannot_create_ownership(self):
        for table, column in (("fields", "value_i64"), ("fields", "time_ms"), ("fields", "packet_id"),
                              ("fields", "actor_net_guid"), ("actors", "actor_net_guid"),
                              ("actors", "time_ms"), ("events", "time1")):
            with self.subTest(table=table, column=column):
                root = self.export()
                path = root / (table + ".parquet")
                rows = read_parquet(path)
                if table == "fields":
                    rows = rows.slice(1, 2)  # no unrelated SpawnedCharacter failure
                pq.write_table(rows.set_column(rows.column_names.index(column), column,
                                               rows[column].cast(pa.float64())), path)
                self.assert_export_refused(spike.main, root, root / "custody", prior=b"previous",
                                           prog="extract_spike_carrier.py")
        for name in ("Instigator", "Owner"):
            for value in (-1, 2**32):
                with self.subTest(name=name, value=value):
                    root = self.export()
                    path = root / "fields.parquet"
                    table = read_parquet(path)
                    rows = table.to_pylist()
                    rows.append(dict(rows[1], time_ms=160, field_name=name, value_i64=value))
                    pq.write_table(pa.Table.from_pylist(rows, schema=table.schema), path)
                    self.assert_export_refused(spike.main, root, root / "custody", prior=b"previous",
                                               prog="extract_spike_carrier.py")

    def test_missing_input_returns_failure_without_clobbering_previous_output(self):
        for name in ("manifest.json", "actors.parquet", "fields.parquet"):
            with self.subTest(name=name):
                root = self.export()
                (root / name).unlink()
                self.assert_export_refused(spike.main, root, root / "custody", prior=b"previous",
                                           prog="extract_spike_carrier.py")

    def test_invalid_event_times_and_noncanonical_legacy_round_numbers_do_not_alias(self):
        for time in (-1, 2**32):
            with self.subTest(time=time):
                root = self.export()
                pq.write_table(pa.table({"time1": [time], "group": ["roundStarted"], "metadata": ["1"]}),
                               root / "events.parquet")
                self.assert_export_refused(spike.main, root, root / "custody", prior=b"saved",
                                           prog="extract_spike_carrier.py")
        for value in ("+5", " 5", "0_5", "٥", "05", 5.0, True):
            with self.subTest(value=value):
                starts, malformed = spike._round_starts({"group": ["roundStarted"], "time1": [50],
                                                           "metadata": [value]})
                self.assertEqual((starts, malformed), ([(50, None)], 1))

    def test_a_reopened_bomb_starts_a_fresh_interval_after_the_gap(self):
        root = self.export()
        table = read_parquet(root / "actors.parquet")
        rows = table.to_pylist()
        rows += [dict(rows[1], event="close", time_ms=500), dict(rows[1], time_ms=1948200)]
        pq.write_table(pa.Table.from_pylist(rows, schema=table.schema), root / "actors.parquet")
        result = spike.build(root)[0]
        self.assertEqual([(r["from_ms"], r["to_ms"]) for r in result],
                         [(100, 300), (300, 500), (1948300, None)])
        self.assertIsNone(spike.carrier_at(result, 1000))

    def test_proxy_references_cannot_survive_a_wake_with_conflicting_actor_identity(self):
        for event, channel, path in (("dormant", 4, WINGMAN), ("close", 4, WINGMAN), ("open", 4, WRAITH)):
            with self.subTest(event=event), self.assertRaises(ValueError):
                root = self.export()
                actors = read_parquet(root / "actors.parquet").to_pylist()
                for row in actors:
                    row["channel_index"] = row["actor_net_guid"]
                proxy = actors[2]
                proxy["class_path"] = WINGMAN
                if event == "open":
                    actors.append(dict(proxy, event="dormant", time_ms=450))
                actors.append(dict(proxy, event=event, channel_index=channel, time_ms=500, class_path=path))
                pq.write_table(pa.Table.from_pylist(actors), root / "actors.parquet")
                spike.build(root)


    def test_proxy_wake_keeps_its_instigator_and_a_new_lifetime_does_not(self):
        for event, expected in [("dormant", 1510), ("close", None)]:
            with self.subTest(event=event):
                root = self.export()
                table = read_parquet(root / "actors.parquet")
                rows = table.to_pylist()
                rows[2]["class_path"] = WINGMAN
                rows += [dict(rows[2], event=event, time_ms=450), dict(rows[2], time_ms=500)]
                pq.write_table(pa.Table.from_pylist(rows, schema=table.schema), root / "actors.parquet")
                table = read_parquet(root / "fields.parquet")
                rows = table.to_pylist()
                rows += [dict(rows[2], time_ms=350, packet_id=350, actor_net_guid=950, group_path=WINGMAN,
                              field_name="Instigator", value_i64=1510)]
                pq.write_table(pa.Table.from_pylist(rows, schema=table.schema), root / "fields.parquet")
                result = spike.build(root)[0]
                self.assertEqual(spike.carrier_at(result, 400)["carrier_pawn_guid"], 1510)
                self.assertEqual((spike.carrier_at(result, 600) or {}).get("carrier_pawn_guid"), expected)

    def test_in_hand_respects_packet_and_row_order_on_a_handoff(self):
        for packet, insert_at, expected in ((299, 3, True), (300, 2, True), (300, 3, False), (301, 3, False)):
            with self.subTest(packet=packet, insert_at=insert_at):
                root = self.export()
                table = read_parquet(root / "fields.parquet")
                rows = table.to_pylist()
                rows.insert(insert_at, dict(rows[2], packet_id=packet, actor_net_guid=1510, value_i64=900,
                                            field_name="NewCurrentEquippable",
                                            group_path="/Script/ShooterGame.AresInventory"))
                pq.write_table(pa.Table.from_pylist(rows, schema=table.schema), root / "fields.parquet")
                self.assertEqual([r["in_hand"] for r in spike.build(root)[0]], [expected, False, False])

    def test_an_open_later_in_the_same_frame_can_name_a_loose_pickup_only(self):
        for time, expected in ((300, "loose"), (301, "unknown")):
            with self.subTest(time=time):
                root = self.export()
                path = root / "actors.parquet"
                actors = read_parquet(path).to_pylist()
                for r in actors:
                    r["packet_id"] = r["time_ms"]
                actors[2].update(time_ms=time, packet_id=301)
                pq.write_table(pa.Table.from_pylist(actors), path)
                self.assertEqual(spike.build(root)[0][1]["holder_kind"], expected)

    def test_equipping_before_ownership_in_the_same_frame_counts_until_cleared(self):
        for cleared in (False, True):
            with self.subTest(cleared=cleared):
                root = self.export()
                table = read_parquet(root / "fields.parquet")
                rows = table.to_pylist()
                equip = dict(rows[1], packet_id=98, actor_net_guid=1510, value_i64=900,
                             field_name="NewCurrentEquippable", group_path="/Script/ShooterGame.AresInventory")
                rows[1:1] = [equip, dict(equip, packet_id=99, value_i64=0)] if cleared else [equip]
                pq.write_table(pa.Table.from_pylist(rows, schema=table.schema), root / "fields.parquet")
                self.assertEqual(spike.build(root)[0][0]["in_hand"], not cleared)

    def test_a_bomb_owner_requires_the_exact_group_not_a_substring(self):
        root = self.export()
        table = read_parquet(root / "fields.parquet")
        rows = table.to_pylist()
        rows.insert(2, dict(rows[1], time_ms=150, group_path=BOMB + "_Preview", value_i64=0))
        pq.write_table(pa.Table.from_pylist(rows, schema=table.schema), root / "fields.parquet")
        self.assertEqual([r["from_ms"] for r in spike.build(root)[0]], [100, 300, 1948300])

    def test_a_selected_field_without_group_path_closes_the_input_when_it_fails(self):
        root = self.export()
        table = read_parquet(root / "fields.parquet")
        rows = table.to_pylist()
        rows.append(dict(rows[1], group_path=None, field_name="CurrentEquippable",
                         time_ms=150, packet_id=150))
        pq.write_table(pa.Table.from_pylist(rows, schema=table.schema), root / "fields.parquet")
        with self.assert_parquet_error(ValueError, "group_path"):
            spike.build(root)
        out = root / "custody.parquet"
        code, _, err = run_cli(spike.main, "--export", root, "--out", out, prog="extract_spike_carrier.py")
        self.assertEqual(code, 1)
        self.assertIn("group_path", err)
        self.assertFalse(out.exists())

    def test_duplicate_manifest_key_does_not_publish_custody(self):
        root = self.export()
        manifest = root / "manifest.json"
        text = manifest.read_text(encoding="utf-8")
        manifest.write_text('{"players":[],' + text.lstrip()[1:], encoding="utf-8")
        out = root / "custody.parquet"
        code, _, err = run_cli(spike.main, "--export", root, "--out", out, prog="extract_spike_carrier.py")
        self.assertEqual(code, 1)
        self.assertIn("duplicate JSON key", err)
        self.assertFalse(out.exists())

    def test_malformed_round_metadata_does_not_add_a_null_round(self):
        root = self.export()
        events = read_parquet(root / "events.parquet")
        pq.write_table(pa.concat_tables([events, pa.table({
            "group": ["roundStarted"], "time1": [200], "metadata": ["bad"]})]),
            root / "events.parquet")
        out = root / "custody.parquet"
        code, stdout, err = run_cli(spike.main, "--export", root, "--out", out,
                                    prog="extract_spike_carrier.py")
        self.assertEqual(code, 0, err)
        self.assertIn("malformed roundStarted metadata: 1", stdout)
        self.assertIn("  rounds 1,", stdout)

    def test_round_started_word0_is_the_round_number_not_metadata(self):
        root = self.export()
        pq.write_table(pa.table({
            "group": ["roundStarted", "spikePlanted"],
            "time1": pa.array([50, 250], pa.uint32()),
            "metadata": ["99", None],
            "word0": pa.array([5, None], pa.uint32()),
        }), root / "events.parquet")
        rows, _, malformed, _ = spike.build(root)
        self.assertEqual({r["round_number"] for r in rows}, {5})
        self.assertEqual(malformed, 0)

    def test_legacy_events_without_word0_still_read_metadata(self):
        root = self.export()
        rows, _, malformed, _ = spike.build(root)
        self.assertEqual({r["round_number"] for r in rows}, {5})
        self.assertEqual(malformed, 0)

    def test_round_number_requires_at_least_one_source(self):
        root = self.export()
        events = pa.table({"group": ["roundStarted"], "time1": [50], "word0": [0]})
        path = root / "events.parquet"
        pq.write_table(events, path)
        self.assertEqual({r["round_number"] for r in spike.build(root)[0]}, {0})
        pq.write_table(events.drop(["word0"]), path)
        with self.assertRaisesRegex(ValueError, "metadata"):
            spike.build(root)

    def test_unusable_word0_does_not_fall_back_to_metadata(self):
        for value in (None, 2**31, -1, True, "5"):
            with self.subTest(value=value):
                root = self.export()
                pq.write_table(pa.table({
                    "group": ["roundStarted"], "time1": [50],
                    "metadata": ["5"], "word0": [value],
                }), root / "events.parquet")
                rows, _, malformed, _ = spike.build(root)
                self.assertEqual({r["round_number"] for r in rows}, {None})
                self.assertEqual(malformed, 1)

    def test_missing_fields_packet_id_fails_cleanly(self):
        root = self.export()
        fields = read_parquet(root / "fields.parquet")
        pq.write_table(fields.drop(["packet_id"]), root / "fields.parquet")
        out = root / "custody.parquet"
        code, _, err = run_cli(spike.main, "--export", root, "--out", out,
                               prog="extract_spike_carrier.py")
        self.assertEqual(code, 1)
        self.assertIn("missing Parquet columns: packet_id", err)
        self.assertIn("FAILED:", err)
        self.assertFalse(out.exists())

    def test_null_event_time_fails_cleanly(self):
        for event in ({"group": ["roundStarted"], "metadata": ["5"]},
                      {"group": ["spikePlanted"], "metadata": [None]}):
            with self.subTest(group=event["group"][0]):
                root = self.export()
                pq.write_table(pa.table({
                    **event, "time1": pa.array([None], pa.uint32())}),
                    root / "events.parquet")
                out = root / "custody.parquet"
                code, _, err = run_cli(spike.main, "--export", root, "--out", out,
                                       prog="extract_spike_carrier.py")
                self.assertEqual(code, 1)
                self.assertIn(f"missing or invalid {event['group'][0]} time", err)
                self.assertIn("FAILED:", err)
                self.assertFalse(out.exists())

    def test_events_parquet_is_optional(self):
        root = self.export()
        (root / "events.parquet").unlink()
        rows, events, malformed, _ = spike.build(root)
        self.assertEqual(events, {})
        self.assertEqual(malformed, 0)
        self.assertEqual([r["owner_net_guid"] for r in rows], [1510, 950, 45530])
        self.assertTrue(all(r["round_number"] is None for r in rows))

    def test_denied_input_fails_cleanly_without_replacing_the_output(self):
        root = self.export()
        out = root / "custody.parquet"
        for name in ("events.parquet", "fields.parquet", "actors.parquet", "manifest.json"):
            with self.subTest(name=name), denied_stat(root / name):
                self.assert_export_refused(spike.main, root, out, prior=b"previous",
                                           prog="extract_spike_carrier.py")

    def test_actors_packet_id_is_used_when_present(self):
        root = self.export()
        actors = read_parquet(root / "actors.parquet")
        rows = actors.to_pylist()
        for row in rows:
            row["packet_id"] = row["time_ms"]
        rows.append(dict(rows[1], time_ms=1948300, packet_id=1948299, event="close",
                         class_path=None))
        schema = actors.schema.append(pa.field("packet_id", pa.uint32()))
        pq.write_table(pa.Table.from_pylist(rows, schema=schema), root / "actors.parquet")
        with self.assertRaisesRegex(ValueError, "follows actor close"):
            spike.build(root)

    def test_spawned_character_error_precedes_untyped_custody_error(self):
        root = self.export()
        table = read_parquet(root / "fields.parquet")
        rows = table.to_pylist()
        rows[0]["value_i64"] = -1
        untyped = dict(rows[1], time_ms=150, packet_id=150, value_i64=None)
        for ordered in ([*rows, untyped], [untyped, *rows]):
            pq.write_table(pa.Table.from_pylist(ordered, schema=table.schema), root / "fields.parquet")
            with self.assertRaisesRegex(ValueError, "SpawnedCharacter is not a u32 NetGUID"):
                spike.build(root)

    def test_equal_time_writes_keep_packet_then_physical_row_order(self):
        for packets in ((10, 20, 30), (10, 20, 20), (10, 30, 20)):
            with self.subTest(packets=packets):
                root = self.export()
                table = read_parquet(root / "fields.parquet")
                fields = table.to_pylist()
                for row, time, packet, owner in zip(
                        (fields[1], fields[2], fields[5]), (100, 200, 200),
                        packets, (1510, 45530, 1510)):
                    row.update(time_ms=time, packet_id=packet, value_i64=owner)
                pq.write_table(pa.Table.from_pylist(fields, schema=table.schema),
                               root / "fields.parquet")
                rows = spike.build(root)[0]
                final_owner = 45530 if packets == (10, 30, 20) else 1510
                self.assertEqual(spike.carrier_at(rows, 250)["owner_net_guid"], final_owner)
                self.assertEqual([r["owner_net_guid"] for r in rows],
                                 [1510, 1510, 45530] if final_owner == 45530
                                 else [1510, 45530, 1510])


class MeasuredCarrierTests(TempDirTestCase):
    def setUp(self):
        self.root = self.tmp()
        inv = "/Script/ShooterGame.AresInventory"
        routes = [(BOMB, "Owner", 11, 1022089157), (WINGMAN, "Instigator", 13, 220456479),
                  (inv, "NewCurrentEquippable", 22, 3387035138)]
        groups = [dict(path=group, fields=[dict(name=name, handle=h, compatible_checksum=crc)])
                  for group, name, h, crc in routes]
        manifest = dict(replay_build="++Ares-Core+release-13.11", net_field_export_groups=groups,
                        players=[dict(actor_net_guid=256, subject="p", character_net_guid=1510)])
        (self.root / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
        self.actors = [dict(actor_net_guid=a, class_path=path, event="open", channel_index=ch,
                            time_ms=1, packet_id=1) for a, ch, path in
                       [(900, 2, BOMB), (950, 3, WINGMAN), (1510, 4, WRAITH)]]
        self.fields = []
        for t, key, a, ch, obj, value in [(2, 0, 900, 2, None, 1510), (3, 2, 1510, 4, 1700, 900),
                                         (4, 1, 950, 3, None, 1510), (5, 0, 900, 2, None, 950)]:
            group, name, h, crc = routes[key]
            raw = packed(value)
            self.fields.append(field_row(time_ms=t, packet_id=t, channel_index=ch, actor_net_guid=a,
                                         object_net_guid=obj, group_path=group, field_name=name, value_i64=value,
                                         handle=h, compatible_checksum=crc, raw_bits=raw, bit_count=8 * len(raw)))

    def rows(self, *, actors=None, fields=None, outer=1510, label="InventoryComponent", strict=True):
        pq.write_table(pa.Table.from_pylist(self.actors if actors is None else actors), self.root / "actors.parquet")
        pq.write_table(pa.Table.from_pylist(self.fields if fields is None else fields, schema=FIELD_SCHEMA),
                       self.root / "fields.parquet")
        pq.write_table(pa.table({"net_guid": [1700], "path": [label], "outer_net_guid": [outer]}),
                       self.root / "net_guids.parquet")
        return spike.build(self.root, strict=strict)[0]

    def test_strict_and_candidate_intervals_are_labeled_separately(self):
        for strict, mode in [(False, "candidate"), (True, "measured")]:
            rows = self.rows(strict=strict)
            self.assertEqual([(r["holder_kind"], r["carrier_pawn_guid"], r["in_hand"], r["custody_evidence"])
                              for r in rows], [("player", 1510, True, mode), ("proxy", 1510, False, mode)])
        out = self.root / "strict.parquet"
        code, _, stderr = run_cli(spike.main, "--export", self.root, "--out", out, "--strict",
                                  prog="extract_spike_carrier.py")
        self.assertEqual((code, stderr), (0, ""))
        self.assertEqual(read_parquet(out).to_pylist(), rows)

    def test_every_strict_witness_requires_the_measured_member_and_channel(self):
        for i, row in enumerate(self.fields):
            for change in [dict(handle=1), dict(compatible_checksum=0), dict(channel_index=7),
                           dict(object_net_guid=None if i == 1 else 1700), dict(raw_bits=None)]:
                with self.subTest(i=i, change=change), self.assertRaises(ValueError):
                    self.rows(fields=[*self.fields[:i], dict(row, **change), *self.fields[i + 1:]])
        for case in [dict(label="MoneyComponent"), dict(outer=950)]:
            with self.subTest(case=case), self.assertRaises(ValueError):
                self.rows(**case)

    def test_only_a_wake_can_continue_a_measured_lifetime(self):
        first = self.actors[0]
        asleep = dict(first, time_ms=3, packet_id=3, event="dormant")
        wake = dict(first, time_ms=4, packet_id=4, channel_index=7)
        fields = [*self.fields[:-1], dict(self.fields[-1], channel_index=7)]
        self.assertEqual(self.rows(actors=[*self.actors, asleep, wake], fields=fields)[1]["holder_kind"], "proxy")
        for actors in [self.actors[1:], [*self.actors, asleep], [*self.actors, dict(asleep, event="close"), wake],
                       [*self.actors, dict(asleep, class_path="/Other"), wake]]:
            with self.subTest(actors=actors), self.assertRaises(ValueError):
                self.rows(actors=actors, fields=fields)

    def test_a_generic_instigator_and_alternate_bomb_path_cannot_create_custody(self):
        path = "/Game/Objects/A.A_C"
        actors = [self.actors[0], dict(self.actors[1], class_path=path), self.actors[2]]
        fields = [*self.fields[:2], dict(self.fields[2], group_path=path), self.fields[3]]
        for strict in (False, True):
            rows = self.rows(actors=actors, fields=fields, strict=strict)
            self.assertEqual((rows[1]["holder_kind"], rows[1]["carrier_pawn_guid"]), ("unknown", None))
        bad = [dict(self.fields[0], group_path="/Other/" + BOMB.split("/")[-1])]
        self.assertEqual(self.rows(fields=bad, strict=False), [])
        with self.assertRaisesRegex(ValueError, "Owner group"):
            self.rows(fields=bad)


class LeafTests(unittest.TestCase):
    def test_a_class_path_reduces_to_its_last_segment(self):
        self.assertEqual(
            spike.leaf("/Game/Equippables/Bomb/BombEquippable.BombEquippable_C"),
            "BombEquippable.BombEquippable_C")

    def test_an_absent_class_is_the_empty_string(self):
        self.assertEqual(spike.leaf(None), "")
