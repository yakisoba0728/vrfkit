"""`extract_gunfight_state.py`: ammo, zoom and state-machine writes joined to the holder."""
from __future__ import annotations

import json
import struct
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import ExportTestCase, run_cli
from wire_fixtures import FIELD_SCHEMA, field_row, packed
from atomic_io import strict_json_loads
import extract_gunfight_state as gunfight

PS = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
VANDAL = "/Game/Equippables/Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C"
A = {"ps": 10, "pawn": 100, "subject": "subject-a"}
B = {"ps": 20, "pawn": 200, "subject": "subject-b"}
GUN, MAG, RESERVE, ZOOM, MACHINE = 300, 301, 302, 303, 304
IDLE, FIRING, CONTEXT = 401, 402, 403
NAMES = {MAG: "MagazineAmmo", RESERVE: "ReserveAmmo", IDLE: "IdleState", FIRING: "FiringState",
         CONTEXT: "SomeContext"}
ROUNDS = [(1000, 1), (5000, 2)]


def row(t, packet, actor, group, name, **kw):
    return field_row(time_ms=t, packet_id=packet, actor_net_guid=actor, group_path=group,
                     field_name=name, **kw)


def ammo(t, packet, component, amount, actor=GUN):
    return row(t, packet, actor, gunfight.AMMO_GROUP, gunfight.AMMO_FIELD, object_net_guid=component,
               value_i64=amount, bit_count=32)


def owner(t, packet, value, actor=GUN):
    return row(t, packet, actor, VANDAL, "Owner", value_i64=value, bit_count=16)


def zoom(t, packet, name, actor=GUN, component=ZOOM, **kw):
    return row(t, packet, actor, gunfight.ZOOM_GROUP, name, object_net_guid=component, **kw)


def machine(t, packet, name, actor=GUN, component=MACHINE, **kw):
    return row(t, packet, actor, gunfight.STATE_GROUP, name, object_net_guid=component, **kw)


class GunfightFixture(ExportTestCase):
    def base_rows(self):
        return [row(1, 1, p["ps"], PS, "SpawnedCharacter", value_i64=p["pawn"], bit_count=16)
                for p in (A, B)] + [owner(1, 2, A["pawn"])]

    def write(self, rows, *, actors=None, rounds=ROUNDS):
        pq.write_table(pa.Table.from_pylist(sorted(rows, key=lambda r: (r["time_ms"], r["packet_id"])),
                                            schema=FIELD_SCHEMA), self.export / "fields.parquet")
        pq.write_table(pa.table({"net_guid": pa.array(list(NAMES), pa.uint32()),
                                 "path": list(NAMES.values())}), self.export / "net_guids.parquet")
        actors = {GUN: [VANDAL]} if actors is None else actors
        flat = [(guid, path) for guid, paths in actors.items() for path in paths]
        pq.write_table(pa.table({"actor_net_guid": pa.array([g for g, _ in flat], pa.uint32()),
                                 "class_path": [p for _, p in flat]}), self.export / "actors.parquet")
        pq.write_table(pa.table({
            "group": ["roundStarted"] * len(rounds), "time1": pa.array([t for t, _ in rounds], pa.uint32()),
            "word0": pa.array([n for _, n in rounds], pa.uint32())}), self.export / "events.parquet")
        manifest = {"replay_build": "++Ares-Core+release-test",
                    "players": [{"actor_net_guid": p["ps"], "subject": p["subject"],
                                 "character_net_guid": p["pawn"], "character_net_guids": [p["pawn"]]}
                                for p in (A, B)]}
        (self.export / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
        return self.export

    def build(self, rows, **kw):
        return gunfight.build(self.write([*self.base_rows(), *rows], **kw))

    def player(self, document, subject):
        return next(p for p in document["players"] if p["subject"] == subject)


class AmmoTests(GunfightFixture):
    def test_every_write_keeps_the_amount_it_replaced_and_names_its_resource(self):
        document = self.build([ammo(1100, 5, MAG, 25), ammo(1100, 5, RESERVE, 75), ammo(1200, 8, MAG, 24),
                               ammo(1300, 9, MAG, 23), ammo(1400, 12, MAG, 25)])
        magazine = [r for r in document["ammo"] if r["resource"] == "MagazineAmmo"]
        self.assertEqual([(r["amount"], r["previous_amount"], r["delta"]) for r in magazine],
                         [(25, None, None), (24, 25, -1), (23, 24, -1), (25, 23, 2)])
        self.assertEqual({r["subject"] for r in document["ammo"]}, {"subject-a"})
        self.assertEqual(magazine[0]["equippable_name"], "Vandal")
        self.assertEqual(magazine[0]["round_number"], 1)
        c = document["counts"]
        self.assertEqual((c["ammo rows"], c["ammo first writes"], c["ammo decreases"], c["ammo increases"]),
                         (5, 2, 2, 1))

    def test_the_player_summary_separates_direction_and_size_per_resource(self):
        document = self.build([ammo(1100, 5, MAG, 25), ammo(1200, 8, MAG, 22), ammo(1300, 9, MAG, 25),
                               ammo(1300, 9, RESERVE, 90), ammo(1400, 12, RESERVE, 65)])
        summary = self.player(document, "subject-a")["ammo"]
        self.assertEqual(summary["MagazineAmmo"], {"writes": 3, "decreases": 1, "decreased_by": 3,
                                                   "increases": 1, "increased_by": 3})
        self.assertEqual(summary["ReserveAmmo"], {"writes": 2, "decreases": 1, "decreased_by": 25,
                                                  "increases": 0, "increased_by": 0})
        self.assertEqual(self.player(document, "subject-b")["ammo"], {})

    def test_two_writes_of_one_component_in_a_packet_stay_two_records(self):
        document = self.build([ammo(1100, 5, MAG, 25), ammo(1200, 8, MAG, 24), ammo(1200, 8, MAG, 23)])
        self.assertEqual([(r["amount"], r["delta"]) for r in document["ammo"]],
                         [(25, None), (24, -1), (23, -1)])
        self.assertEqual(document["counts"]["ammo writes sharing a packet"], 1)

    def test_a_write_that_changes_nothing_is_kept_and_counted(self):
        document = self.build([ammo(1100, 5, MAG, 25), ammo(1200, 8, MAG, 25)])
        self.assertEqual([r["delta"] for r in document["ammo"]], [None, 0])
        self.assertEqual(document["counts"]["ammo writes that did not change the amount"], 1)
        self.assertEqual(self.player(document, "subject-a")["ammo"]["MagazineAmmo"]["decreases"], 0)

    def test_a_component_net_guids_does_not_name_is_unresolved_not_guessed(self):
        document = self.build([ammo(1100, 5, 999, 25)])
        self.assertIsNone(document["ammo"][0]["resource"])
        self.assertEqual(document["counts"]["ammo components without a resolvable name"], 1)
        self.assertIn("unresolved", self.player(document, "subject-a")["ammo"])

    def test_an_ammo_window_of_the_wrong_width_is_counted_and_has_no_amount(self):
        bad = row(1100, 5, GUN, gunfight.AMMO_GROUP, gunfight.AMMO_FIELD, object_net_guid=MAG,
                  bit_count=16, raw_bits=b"\x01\x00")
        document = self.build([bad])
        self.assertEqual(document["ammo"], [])
        self.assertEqual(document["counts"]["ammo rows without a usable value"], 1)

    def test_a_write_after_an_unreadable_one_has_no_previous_amount(self):
        bad = row(1200, 8, GUN, gunfight.AMMO_GROUP, gunfight.AMMO_FIELD, object_net_guid=MAG,
                  bit_count=16, raw_bits=b"\x01\x00")
        document = self.build([ammo(1100, 5, MAG, 25), bad, ammo(1300, 9, MAG, 23),
                               ammo(1400, 12, MAG, 22)])
        self.assertEqual([(r["previous_amount"], r["delta"]) for r in document["ammo"]],
                         [(None, None), (None, None), (23, -1)])
        counts = document["counts"]
        self.assertEqual((counts["ammo first writes"], counts["ammo writes after an unreadable one"]),
                         (1, 1))

    def test_an_untyped_32_bit_amount_is_read_from_its_bits_and_counted(self):
        untyped = row(1100, 5, GUN, gunfight.AMMO_GROUP, gunfight.AMMO_FIELD, object_net_guid=MAG,
                      bit_count=32, raw_bits=struct.pack("<i", -3))
        document = self.build([untyped])
        self.assertEqual(document["ammo"][0]["amount"], -3)
        self.assertEqual(document["counts"]["ammo integer rows read from raw bits"], 1)


class HolderTests(GunfightFixture):
    def test_player_history_shares_the_scan_with_a_bounded_fallback(self):
        source = self.write([*self.base_rows(), ammo(1100, 5, MAG, 25)])
        self.assert_shared_bodies(gunfight.build, source)

    def test_an_equippable_cannot_own_itself_or_share_a_component(self):
        with self.subTest(reason="self"), self.assertRaisesRegex(ValueError, "Owner"):
            self.build([owner(1500, 20, GUN), ammo(1600, 25, MAG, 24)])
        with self.subTest(reason="transfer"), self.assertRaisesRegex(ValueError, "component"):
            self.build([ammo(1500, 20, MAG, 25), ammo(1600, 25, MAG, 24, actor=GUN + 50)])

    def test_the_holder_is_the_owner_written_at_or_before_the_row(self):
        document = self.build([ammo(1100, 5, MAG, 25), owner(1500, 20, B["pawn"]), ammo(1600, 25, MAG, 24),
                               owner(1700, 30, A["pawn"]), ammo(1800, 35, MAG, 23)])
        self.assertEqual([r["subject"] for r in document["ammo"]], ["subject-a", "subject-b", "subject-a"])

    def test_an_owner_written_in_the_same_packet_applies_to_that_packet(self):
        for rows in ([owner(1500, 20, B["pawn"]), ammo(1500, 20, MAG, 24)],
                     [ammo(1500, 20, MAG, 24), owner(1500, 20, B["pawn"])]):
            self.assertEqual(self.build(rows)["ammo"][0]["subject"], "subject-b")

    def test_an_owner_of_zero_is_unowned_and_counted(self):
        document = self.build([owner(1500, 20, 0), ammo(1600, 25, MAG, 24)])
        self.assertIsNone(document["ammo"][0]["subject"])
        self.assertIsNone(document["ammo"][0]["owner_net_guid"])
        self.assertEqual(document["counts"]["records whose owner is zero"], 1)
        self.assertEqual(document["counts"]["records whose owner is null"], 0)

    def test_same_packet_owner_writes_keep_file_order_even_when_guid_decreases(self):
        document = self.build([owner(1500, 20, B["pawn"]), owner(1500, 20, A["pawn"]),
                               ammo(1600, 25, MAG, 24)])
        self.assertEqual(document["ammo"][0]["owner_net_guid"], A["pawn"])
        self.assertEqual(document["ammo"][0]["subject"], "subject-a")

    def test_a_null_owner_write_is_counted_separately_and_sorts_beside_an_int_owner(self):
        document = self.build([owner(1500, 20, B["pawn"]), owner(1500, 20, None),
                               ammo(1600, 25, MAG, 24)])
        self.assertIsNone(document["ammo"][0]["subject"])
        self.assertIsNone(document["ammo"][0]["owner_net_guid"])
        self.assertEqual(document["counts"]["records whose owner is null"], 1)
        self.assertEqual(document["counts"]["records whose owner is zero"], 0)

    def test_an_owner_that_is_not_a_player_body_is_kept_and_counted(self):
        document = self.build([owner(1500, 20, 777), ammo(1600, 25, MAG, 24)])
        record = document["ammo"][0]
        self.assertEqual((record["owner_net_guid"], record["subject"]), (777, None))
        self.assertEqual(document["counts"]["records whose owner is not a player body"], 1)

    def test_an_equippable_with_no_owner_write_is_counted(self):
        rows = [ammo(1100, 5, MAG, 25, actor=GUN + 50)]
        document = self.build(rows, actors={GUN: [VANDAL], GUN + 50: [VANDAL]})
        self.assertIsNone(document["ammo"][0]["subject"])
        self.assertEqual(document["counts"]["records without an owner write"], 1)

    def test_a_nested_owner_row_is_not_the_equippables_owner(self):
        nested = row(1500, 20, GUN, VANDAL, "Owner", object_net_guid=MAG, value_i64=B["pawn"])
        document = self.build([nested, ammo(1600, 25, MAG, 24)])
        self.assertEqual(document["ammo"][0]["subject"], "subject-a")

    def test_an_actor_with_two_class_paths_and_an_actor_without_one_are_counted(self):
        document = self.build([ammo(1100, 5, MAG, 25)], actors={GUN: [VANDAL, VANDAL + "2"]})
        self.assertEqual(document["counts"]["equippable actors with more than one class path"], 1)
        self.assertEqual((document["ammo"][0]["equippable_class_path"],
                          document["ammo"][0]["equippable_name"]), (None, None))
        document = self.build([ammo(1100, 5, MAG, 25)], actors={999: [VANDAL]})
        self.assertEqual(document["counts"]["equippable actors without an actors row"], 1)
        self.assertIsNone(document["ammo"][0]["equippable_class_path"])

    def test_rows_before_the_first_round_have_no_round_number(self):
        document = self.build([ammo(500, 3, MAG, 25), ammo(6000, 40, MAG, 24)])
        self.assertEqual([r["round_number"] for r in document["ammo"]], [None, 2])
        self.assertEqual(document["counts"]["records before the first round"], 1)

    def test_a_null_word0_round_boundary_ends_the_previous_round(self):
        self.write([*self.base_rows(), ammo(1500, 5, MAG, 25), ammo(2500, 6, MAG, 24),
                    ammo(3500, 7, MAG, 23)],
                   rounds=[(3000, 2), (3000, None), (1000, 1), (2000, None), (3000, 1)])
        document = gunfight.build(self.export)
        self.assertEqual([r["round_number"] for r in document["ammo"]], [1, None, 2])

    def test_malformed_round_events_are_rejected_and_other_groups_stay_ignored(self):
        self.write(self.base_rows())

        def events(group, time, number):
            pq.write_table(pa.table({"group": [group], "time1": [time], "word0": [number]}),
                           self.export / "events.parquet")

        cases = [(1.0, 1), (True, 1), (-1, 1), (2**32, 1), (None, 1),
                 (1000, 1.0), (1000, True), (1000, -1), (1000, 2**32)]
        for t, n in cases:
            with self.subTest(time1=t, word0=n):
                events("roundStarted", t, n)
                with self.assertRaises(ValueError):
                    gunfight.build(self.export)
        events("switchTeams", None, None)
        self.assertEqual(gunfight.build(self.export)["ammo"], [])

    def test_a_packet_that_goes_backwards_is_counted(self):
        rows = [ammo(1100, 9, MAG, 25), ammo(1200, 5, MAG, 24)]
        self.write(self.base_rows())
        # The writer sorts; the table is rewritten unsorted over it.
        pq.write_table(pa.Table.from_pylist([*self.base_rows(), *rows], schema=FIELD_SCHEMA),
                       self.export / "fields.parquet")
        self.assertEqual(gunfight.build(self.export)["counts"]["rows out of packet order"], 1)


class ZoomTests(GunfightFixture):
    def test_a_zoom_record_reads_every_member_and_keeps_the_enums_as_wire_integers(self):
        rows = [zoom(1100, 5, "TargetFov", value_f64=60.0, bit_count=32),
                zoom(1100, 5, "TargetZoomLevel", value_i64=1, bit_count=32),
                zoom(1100, 5, "SourceZoomLevel", value_i64=-1, bit_count=32),
                zoom(1100, 5, "TotalTransitionTimeDuration", value_f64=0.25, bit_count=32),
                zoom(1100, 5, "TransitionState", bit_count=2, raw_bits=b"\x02"),
                zoom(1100, 5, "CooldownOption", bit_count=2, raw_bits=b"\x01")]
        record = self.build(rows)["zoom"][0]
        self.assertEqual((record["target_fov"], record["target_zoom_level"], record["source_zoom_level"],
                          record["total_transition_time"]), (60.0, 1, -1, 0.25))
        self.assertEqual((record["transition_state"], record["cooldown_option"]), (2, 1))
        self.assertEqual(record["subject"], "subject-a")

    def test_a_member_that_was_not_sent_is_null_not_zero(self):
        record = self.build([zoom(1100, 5, "TargetFov", value_f64=60.0, bit_count=32)])["zoom"][0]
        for member in ("source_fov", "target_zoom_level", "transition_state", "cooldown_option",
                       "total_transition_time"):
            self.assertIsNone(record[member], member)

    def test_a_member_repeated_in_a_packet_opens_a_second_record(self):
        rows = [zoom(1100, 5, "TargetFov", value_f64=60.0, bit_count=32),
                zoom(1100, 5, "TargetZoomLevel", value_i64=1, bit_count=32),
                zoom(1100, 5, "TargetFov", value_f64=103.0, bit_count=32)]
        document = self.build(rows)
        self.assertEqual([(r["target_fov"], r["target_zoom_level"]) for r in document["zoom"]],
                         [(60.0, 1), (103.0, None)])
        self.assertEqual(document["counts"]["zoom writes sharing a packet"], 1)

    def test_two_components_in_one_packet_are_two_records(self):
        rows = [zoom(1100, 5, "TargetFov", value_f64=60.0, bit_count=32, component=ZOOM),
                zoom(1100, 5, "TargetFov", value_f64=70.0, bit_count=32, component=ZOOM + 10)]
        document = self.build(rows)
        self.assertEqual(sorted(r["target_fov"] for r in document["zoom"]), [60.0, 70.0])
        self.assertEqual(document["counts"]["zoom writes sharing a packet"], 0)

    def test_an_untyped_float_is_read_from_its_bits_and_a_bad_width_is_counted(self):
        rows = [zoom(1100, 5, "TargetFov", bit_count=32, raw_bits=struct.pack("<f", 0.5)),
                zoom(1100, 5, "SourceFov", bit_count=16, raw_bits=b"\x00\x00")]
        document = self.build(rows)
        self.assertEqual(document["zoom"][0]["target_fov"], 0.5)
        self.assertIsNone(document["zoom"][0]["source_fov"])
        c = document["counts"]
        self.assertEqual((c["zoom float rows read from raw bits"], c["zoom rows without a usable value"]),
                         (1, 1))

    def test_the_largest_finite_float_is_still_usable_typed_and_raw(self):
        limit = struct.unpack("<f", struct.pack("<I", 0x7F7FFFFF))[0]
        rows = [zoom(1100, 5, "TargetFov", value_f64=limit, bit_count=32),
                zoom(1100, 5, "SourceFov", value_f64=-limit, bit_count=32),
                zoom(1100, 5, "TargetFov1P", bit_count=32, raw_bits=struct.pack("<I", 0x7F7FFFFF)),
                zoom(1100, 5, "SourceFov1P", bit_count=32, raw_bits=struct.pack("<I", 0xFF7FFFFF))]
        document = self.build(rows)
        record = document["zoom"][0]
        self.assertEqual((record["target_fov"], record["source_fov"],
                          record["target_fov_1p"], record["source_fov_1p"]),
                         (limit, -limit, limit, -limit))
        c = document["counts"]
        self.assertEqual((c["zoom float rows read from raw bits"],
                          c["zoom rows without a usable value"]), (2, 0))

    def test_a_member_nobody_named_is_counted_not_dropped_silently(self):
        document = self.build([zoom(1100, 5, "Mystery", value_i64=1, bit_count=8)])
        self.assertEqual(document["zoom"], [])
        self.assertEqual(document["counts"]["zoom unrecognised members"], 1)

    def test_the_summary_tallies_the_raw_enum_values_without_naming_them(self):
        rows = [zoom(1100 + i, 5 + i, "TransitionState", bit_count=2, raw_bits=bytes([v]))
                for i, v in enumerate((0, 1, 2, 1))]
        summary = self.build(rows)["summary"]
        self.assertEqual(summary["zoom_transition_states"], {"0": 1, "1": 2, "2": 1})
        self.assertEqual(summary["zoom_cooldown_options"], {"null": 4})


class StateMachineTests(GunfightFixture):
    def test_a_transition_names_its_state_and_context_through_net_guids(self):
        rows = [machine(1100, 5, "CurrentState", value_i64=FIRING, bit_count=16),
                machine(1100, 5, "TransitionContext", value_i64=CONTEXT, bit_count=16),
                machine(1100, 5, "AuthStartWorldTime", value_f64=10.5, bit_count=32)]
        record = self.build(rows)["state_transitions"][0]
        self.assertEqual((record["state"], record["transition_context"], record["auth_start_world_time"]),
                         ("FiringState", "SomeContext", 10.5))
        self.assertEqual(record["subject"], "subject-a")

    def test_an_untyped_object_reference_is_decoded_from_its_packed_bits(self):
        bits = packed(FIRING)
        rows = [machine(1100, 5, "CurrentState", bit_count=8 * len(bits), raw_bits=bits)]
        document = self.build(rows)
        self.assertEqual(document["state_transitions"][0]["state"], "FiringState")
        self.assertEqual(document["counts"]["state machine object references read from raw bits"], 1)

    def test_a_reference_the_net_guids_do_not_name_keeps_its_guid_and_a_null_name(self):
        record = self.build([machine(1100, 5, "CurrentState", value_i64=987, bit_count=16)])[
            "state_transitions"][0]
        self.assertEqual((record["state_net_guid"], record["state"]), (987, None))

    def test_a_transition_without_a_context_has_a_null_context(self):
        record = self.build([machine(1100, 5, "CurrentState", value_i64=IDLE, bit_count=16)])[
            "state_transitions"][0]
        self.assertIsNone(record["transition_context_net_guid"])
        self.assertIsNone(record["transition_context"])

    def test_a_repeated_current_state_in_a_packet_is_two_transitions(self):
        rows = [machine(1100, 5, "CurrentState", value_i64=IDLE, bit_count=16),
                machine(1100, 5, "CurrentState", value_i64=FIRING, bit_count=16)]
        document = self.build(rows)
        self.assertEqual([r["state"] for r in document["state_transitions"]], ["IdleState", "FiringState"])
        self.assertEqual(document["counts"]["state machine writes sharing a packet"], 1)

    def test_reset_rpcs_are_counted_for_the_holder_and_states_are_tallied(self):
        rows = [machine(1100, 5, "CurrentState", value_i64=FIRING, bit_count=16),
                machine(1200, 8, "CurrentState", value_i64=FIRING, bit_count=16),
                row(1300, 9, GUN, gunfight.STATE_RPC_GROUP, gunfight.RESET_RPC, object_net_guid=MACHINE,
                    bit_count=0)]
        document = self.build(rows)
        a = self.player(document, "subject-a")
        self.assertEqual((a["state_records"], a["states"], a["state_machine_resets"]),
                         (2, {"FiringState": 2}, 1))
        self.assertEqual(document["counts"]["state machine reset RPCs"], 1)

    def test_a_state_machine_member_nobody_named_is_counted(self):
        document = self.build([machine(1100, 5, "Mystery", value_i64=1, bit_count=8)])
        self.assertEqual(document["state_transitions"], [])
        self.assertEqual(document["counts"]["state machine unrecognised members"], 1)

    def test_a_reset_without_an_owner_write_is_counted_like_other_records(self):
        document = self.build([row(1300, 9, GUN + 50, gunfight.STATE_RPC_GROUP, gunfight.RESET_RPC,
                                   object_net_guid=MACHINE, bit_count=0)],
                              actors={GUN: [VANDAL], GUN + 50: [VANDAL]})
        self.assertEqual(document["counts"]["records without an owner write"], 1)
        self.assertEqual(document["players"][-1]["state_machine_resets"], 1)

    def test_a_counter_added_by_players_is_checked_against_count_keys(self):
        original = gunfight._players

        def wrapped(*args, **kwargs):
            result = original(*args, **kwargs)
            args[-1]["sentinel"] = 1
            return result

        with mock.patch.object(gunfight, "_players", side_effect=wrapped):
            with self.assertRaisesRegex(ValueError, "sentinel"):
                self.build([ammo(1100, 5, MAG, 25)])


class CliTests(GunfightFixture):
    def test_the_cli_writes_json_and_prints_every_count_including_zeros(self):
        self.write([*self.base_rows(), ammo(1100, 5, MAG, 25), ammo(1200, 8, MAG, 24)])
        out = self.root / "gunfight_state.json"
        self.assert_json_counts(
            gunfight, out,
            "2 ammo write(s), 0 zoom record(s), 0 state transition(s) for 2 player(s)")

    def test_the_output_may_not_overwrite_its_inputs_or_its_source(self):
        self.write(self.base_rows())
        self.assert_output_aliases_refused(gunfight, "fields.parquet", "manifest.json")

    def test_float_registry_keys_are_refused_before_publishing(self):
        self.write([*self.base_rows(), ammo(1100, 5, MAG, 25)])
        self.assert_rejects_float_keys(gunfight, ("actors", "actor_net_guid"), ("net_guids", "net_guid"))

    def test_invalid_selected_coordinates_and_typed_values_cannot_claim_a_holder(self):
        self.write([owner(1100, 5, A["pawn"]), ammo(1200, 8, MAG, 25)])
        self.assert_rejects_float_keys(gunfight, *(("fields", k) for k in (
            "time_ms", "packet_id", "actor_net_guid", "object_net_guid", "value_i64")))
        for bad in (owner(1100, 5, -1), owner(1100, 5, 2**32),
                    dict(ammo(1100, 5, MAG, 20), value_bool=False),
                    dict(ammo(1100, 5, MAG, 22), value_f64=1.0),
                    ammo(1100, 5, MAG, 2**31),
                    machine(1100, 5, "CurrentState", value_i64=-1, bit_count=16)):
            with self.subTest(row=bad):
                self.write([bad])
                self.assert_export_refused(gunfight.main, self.export, self.root / "out", prior=b"saved")

    def test_absent_components_and_disagreeing_owner_ammo_and_state_values_fail_closed(self):
        for bad in (ammo(1100, 5, None, 22), zoom(1100, 5, "SourceFov", component=0, value_f64=0.),
                    dict(owner(1100, 5, 100), value_bool=False),
                    dict(owner(1100, 5, 100), bit_count=8, raw_bits=packed(101)),
                    dict(ammo(1100, 5, MAG, 22), raw_bits=struct.pack("<i", 23)),
                    zoom(1100, 5, "TargetFov", value_f64=-0.0, bit_count=32, raw_bits=bytes(4)),
                    zoom(1100, 5, "TransitionState", value_i64=1, bit_count=2, raw_bits=b"\x02"),
                    machine(1100, 5, "CurrentState", value_i64=IDLE, bit_count=16, raw_bits=packed(FIRING)),
                    machine(1100, 5, "CurrentState", value_i64=IDLE, bit_count=16, raw_bits=packed(1))):
            with self.subTest(row=bad):
                self.write([bad])
                self.assert_export_refused(gunfight.main, self.export, self.root / "out", prior=b"saved")

    def test_matching_raw_and_typed_scalars_preserve_zero_and_the_typed_source(self):
        doc = self.build([dict(ammo(1100, 5, MAG, 0), raw_bits=bytes(4)),
                          zoom(1100, 5, "TargetFov", value_f64=-0.0, bit_count=32,
                               raw_bits=struct.pack("<f", -0.0)),
                          machine(1100, 5, "CurrentState", value_i64=IDLE, bit_count=16,
                                  raw_bits=packed(IDLE))])
        self.assertEqual(doc["ammo"][0]["amount"], 0)
        self.assertEqual(struct.pack("<d", doc["zoom"][0]["target_fov"]), struct.pack("<d", -0.0))
        self.assertEqual(doc["state_transitions"][0]["state"], "IdleState")
        self.assertFalse(any(v for k, v in doc["counts"].items() if "read from raw bits" in k))

    def test_a_conflicting_or_late_component_path_is_not_resolved_by_file_order(self):
        for paths, expected in (["MagazineAmmo", "ReserveAmmo", "MagazineAmmo"], None), (
                [None, "MagazineAmmo"], "MagazineAmmo"):
            with self.subTest(paths=paths):
                self.write([*self.base_rows(), ammo(1100, 5, MAG, 25)])
                pq.write_table(pa.table({"net_guid": [MAG] * len(paths), "path": paths}),
                               self.export / "net_guids.parquet")
                document = gunfight.build(self.export)
                self.assertEqual(document["ammo"][0]["resource"], expected)
                self.assertEqual(document["counts"]["ammo components without a resolvable name"],
                                 int(expected is None))

    def test_non_finite_members_are_counted_and_written_as_json_null(self):
        variants = [dict(value_f64=value) for value in (float("inf"), float("-inf"), float("nan"))]
        # Both infinities, quiet NaN and signaling NaN on the wire.
        variants += [dict(raw_bits=struct.pack("<I", bits))
                     for bits in (0x7F800000, 0xFF800000, 0x7FC00000, 0x7F800001)]
        rows = self.base_rows()
        for packet, values in enumerate(variants, 5):
            rows += [zoom(1100, packet, "TargetFov", bit_count=32, **values),
                     machine(1100, packet, "AuthStartWorldTime", bit_count=32, **values)]
        self.write(rows)
        out = self.root / "gunfight_state.json"
        code, _, stderr = run_cli(gunfight.main, "--export", self.export, "--out", out)
        self.assertEqual(code, 0, stderr)
        document = strict_json_loads(out.read_text(encoding="utf-8"))
        for table, field, prefix in (("zoom", "target_fov", "zoom"),
                                     ("state_transitions", "auth_start_world_time", "state machine")):
            with self.subTest(table=table):
                self.assertEqual([r[field] for r in document[table]], [None] * len(variants))
                self.assertEqual(document["counts"][prefix + " rows without a usable value"], len(variants))
                self.assertEqual(document["counts"][prefix + " float rows read from raw bits"], 0)

    def test_an_export_that_lacks_a_table_fails_instead_of_printing_a_partial_result(self):
        self.write(self.base_rows())
        (self.export / "actors.parquet").unlink()
        out = self.root / "gunfight_state.json"
        code, stdout, stderr = run_cli(gunfight.main, "--export", self.export, "--out", out)
        self.assertEqual((code, stdout), (1, ""))
        self.assertIn("FAILED", stderr)
        self.assertFalse(out.exists())
