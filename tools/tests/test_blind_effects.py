"""Effect RPC matches require independent identity, time and packet evidence."""
from __future__ import annotations

import math
import struct
import unittest
from unittest import mock

from support import TempDirTestCase, write_rows
from blind_assets import DECOY, GUIDE
from blind_effect_fixtures import LOCATION, PLAY, REG, STOP, at, change, command, entry, fx, roster
import blind_effects as be
from wire_fixtures import FIELD_SCHEMA, field_row, packed


def read(*groups, event=None, build=fx.BUILD, registry=REG, entries=None):
    event = entry(build) if event is None else event
    return be.Effects(roster(build, registry), [event] if entries is None else entries, groups)


class CallTests(unittest.TestCase):
    def test_full_id_and_both_orders_with_separate_component_and_manager(self):
        for build in (fx.FIRST, fx.MIDDLE, fx.BUILD):
            event = entry(build, 2**38 + 7)
            play = command(build=build, n=2**38 + 7)
            stop = command(STOP, build, n=2**38 + 7)
            result = read(play, stop, event=event, build=build)
            one, two = result.calls
            self.assertEqual([one["status"], two["status"]], ["decoded"] * 2)
            self.assertEqual(one["event"]["manager_net_guid"], 22)
            self.assertEqual(two["event"]["effect_id"], 2**38 + 7)
            self.assertEqual(one["entry_candidates"], [0])
            self.assertEqual([w["physical_row_ordinal"] for w in one["windows"]], list(range(20, 33)))
            self.assertEqual(one["windows"][0]["raw_bits_hex"], packed(41).hex())
            self.assertEqual(two["windows"][-1]["raw_bits_hex"], struct.pack("<f", 1.75).hex())
            self.assertEqual(result.connect(event, GUIDE), dict(
                play_candidates=[20], stop_candidates=[80], play_row=20, stop_row=80, location=LOCATION,
                start_tick=128, start_difference=0, stop_time=1.75, stop_tick=224, nominal_ticks=96, stop_difference=0))
            self.assertIsNone(result.connect(event, DECOY)["play_row"])

    def test_missing_start_and_nonmonotone_tick_are_preserved(self):
        event = entry()
        event["values"]["StartNetMovementTime"] = 0.
        early = read(command(clock=False, controller=False), command(STOP), event=event)
        result = early.connect(event, GUIDE)
        self.assertEqual((result["play_row"], result["stop_row"]), (20, 80))
        self.assertIsNone(result["start_tick"])
        self.assertIsNone(result["start_difference"])
        self.assertIsNone(early.calls[0]["event"]["controller_net_guid"])
        self.assertEqual(result["stop_tick"], 224)
        event["values"].update(StartNetMovementTime=1.015625, InitialDuration=.751)
        stop = change(command(STOP), "StopMovementTime", raw_bits=struct.pack("<f", 1.), value_f64=1.)
        result = read(command(), stop, event=event).connect(event, GUIDE)
        self.assertEqual((result["start_difference"], result["nominal_ticks"]), (-2, math.ceil(.751*128)))
        self.assertEqual((result["stop_tick"], result["stop_difference"]), (128, -99))

    def test_negative_one_on_a_stop_is_a_literal_and_never_a_tick(self):
        def stopped(value):
            stop = change(command(STOP), "StopMovementTime", raw_bits=struct.pack("<f", value), value_f64=value)
            return read(command(), stop)

        pair = stopped(-1.)
        self.assertEqual(pair.calls[1]["status"], "decoded")
        result = pair.connect(entry(), GUIDE)
        self.assertEqual(result["stop_time"], -1.)
        self.assertEqual(result["stop_row"], 80)
        self.assertIsNone(result["stop_tick"])
        self.assertIsNone(result["stop_difference"])
        for value in (-1.5, -2., -1 / 128, 1 / 256, 2.**25):
            pair = stopped(value)
            self.assertEqual(pair.calls[1]["status"], "blind_effect_clock")
            self.assertIsNone(pair.connect(entry(), GUIDE)["stop_row"])

    def test_stop_cannot_close_a_different_manager_or_supply_an_end(self):
        for stop in (at(command(STOP), object_net_guid=32), at(command(STOP), packet_id=23),
                     at(command(STOP), time_ms=851), command(STOP, start=96), command(STOP, n=11),
                     at(command(STOP), actor_net_guid=24, channel_index=5, object_net_guid=26)):
            effects = read(command(), stop)
            self.assertEqual(effects.calls[1]["status"], "decoded")
            link = effects.connect(entry(), GUIDE)
            self.assertEqual(link["play_row"], 20)
            self.assertIsNone(link["stop_row"])
            self.assertIsNone(link["stop_difference"])
        no_end = entry() | {"end": None}
        for calls in ((command(),), (command(), command(STOP))):
            result = read(*calls, event=no_end).connect(no_end, GUIDE)
            self.assertEqual(result["play_row"], 20)
            self.assertIsNone(result["stop_row"])
            self.assertIsNone(result["stop_tick"])

    def test_numbers_keeps_typed_and_bytes_ids_but_ignores_nonbinary_raw(self):
        row = field_row(field_name=PLAY + ".EffectID", value_i64=9,
                        raw_bits=struct.pack("<q", 11), bit_count=64)
        self.assertEqual(be._numbers([(0, row)]), {9, 11})
        for bits in (0, 63, 64.0):
            self.assertEqual(be._numbers([(0, {**row, "bit_count": bits})]), {9, 11}, bits)
        for raw in (list(row["raw_bits"]), tuple(row["raw_bits"]), "12345678"):
            with self.subTest(raw=type(raw).__name__):
                self.assertEqual(be._numbers([(0, {**row, "raw_bits": raw})]), {9})

    def test_repeated_and_conflicting_ids_never_pick_a_winner(self):
        first = entry()
        second = first | {"entry_index": 1}
        calls = read(command(), command(STOP), entries=[first, second])
        self.assertEqual(calls.calls[1]["entry_candidates"], [0, 1])
        for event in (first, second):
            self.assertIsNone(calls.connect(event, GUIDE)["play_row"])
        for extra in (command(start=34), change(command(n=10, start=34), "EffectID", value_i64=9),
                      change(command(start=34), "EffectID", value_i64=10)):
            result = read(command(), extra, command(STOP)).connect(first, GUIDE)
            self.assertEqual(result["play_candidates"], [20, 34])
            self.assertIsNone(result["play_row"])
            self.assertIsNone(result["stop_row"])
        result = read(command(), command(STOP), command(STOP, start=90)).connect(first, GUIDE)
        self.assertEqual(result["stop_candidates"], [80, 90])
        self.assertEqual(result["play_row"], 20)
        self.assertIsNone(result["stop_row"])
        self.assertIsNone(read(command(STOP)).connect(first, GUIDE)["stop_row"])

    def test_entry_scope_identity_and_bounds(self):
        for change_set in (dict(time_ms=101), dict(packet_id=10), dict(channel_index=4), dict(actor_net_guid=24),
                           dict(invalidated_at=132), dict(checkpoint_index=0), dict(first_parent_ordinal=32)):
            event = entry() | change_set
            result = read(command(), command(STOP), event=event).connect(event, GUIDE)
            self.assertIsNone(result["play_row"], change_set)
            self.assertIsNone(result["stop_row"])
        for key, value in (("EffectID", 9 + 2**32), ("SourceID", "0"), ("bLocalEffect", True), ("bTransient", True)):
            event = entry()
            event["values"][key] = value
            self.assertIsNone(read(command(), event=event).connect(event, GUIDE)["play_row"], key)
        self.assertIsNone(read(command()).connect(entry(), None)["play_row"])

    def test_play_and_stop_parameter_scope(self):
        mutations = [
            command(STOP, code=True), command(STOP, clock=False),
            *(command(extra=[key]) for key in ("FloatValues", "ObjectValues", "AttachSocket")),
            change(command(), "Translation", raw_bits=struct.pack("<ddd", .5, 0., 0.), value_str="(.5,0,0)"),
            change(command(), "249", raw_bits=struct.pack("<ddd", .5, 0., 0.), value_str="(.5,0,0)"),
            change(command(), "Scale3D", raw_bits=bytes(24), value_str="(0,0,0)"),
            change(command(), "VectorValues", value_str="[]"),
            change(command(), "StartMovementTime", value_f64=-1., raw_bits=struct.pack("<f", -1.)),
            change(command(), "StartMovementTime", value_f64=1/256, raw_bits=struct.pack("<f", 1/256)),
            change(command(), "StartMovementTime",
                   value_f64=2.**25, raw_bits=struct.pack("<f", 2.**25)),
            change(command(), "ClientControllerThatTriggered", value_i64=0, raw_bits=packed(0)),
            change(command(), "ClientControllerThatTriggered", value_i64=101, raw_bits=packed(101)),
            change(command(), "AllianceFilter", value_i64=2, raw_bits=bytes([2])),
            change(command(), "WaitOnReplicationActor", value_i64=20, raw_bits=packed(20)),
            change(command(), "EffectContainer", value_i64=45, raw_bits=packed(45)),
            change(command(), "EffectID", value_bool=False),
            change(command(STOP), "bTransient", value_bool=True, raw_bits=bytes([1])),
            change(command(), "bLocalEffect", value_bool=True, raw_bits=bytes([1])),
            change(command(), "VectorValues", value_str=None),
            change(command(), "SourceID", value_str="0"),
            at(command(), channel_index=5),
            at(command(), group_path="elsewhere"),
        ]
        for omit in ("VectorValues", "AllianceFilter"):
            original = command()
            shortened = [r for _, r in original if not r["field_name"].endswith("." + omit)]
            mutations.append(list(enumerate(shortened, 20)))
        for i, rows in enumerate(mutations):
            with self.subTest(index=i):
                rec, = read(rows).calls
                self.assertNotEqual(rec["status"], "decoded")
                self.assertIsNone(rec["event"])
                self.assertEqual(len(rec["windows"]), len(rows))
                self.assertTrue(all("raw_bits_hex" not in w for w in rec["windows"]))
        altered = REG | {43: ("/Game/Other/" + GUIDE.effect[0][:-2], None)}
        self.assertEqual(read(command(), registry=altered).calls[0]["status"], "blind_effect_asset")
        unknown = read(command(), build=fx.PREFIX + "12.10")
        self.assertEqual(unknown.calls[0]["status"], "blind_effect_build")
        test = roster()
        test.declared[fx.TAGS][207] = "FXC.Other", 0
        q = be.Effects(test, [entry()], [command()])
        self.assertEqual(q.calls[0]["status"], "blind_effect_values")

    def test_a_stop_must_be_after_the_initial_delta(self):
        for packet, tm, index in ((11, 850, 80), (22, 100, 80), (22, 850, 60)):
            event = entry()
            event["end"]["time_ms"] = tm
            stop = at(command(STOP, start=index), packet_id=packet, time_ms=tm)
            result = read(command(), stop, event=event).connect(event, GUIDE)
            self.assertIsNone(result["stop_row"])


class SelectionTests(TempDirTestCase):
    def test_failed_split_closes_the_packet_reader(self):
        def fail(rows, build):
            next(rows)
            raise ValueError("split failed")

        with mock.patch.object(be.fx, "grouped", fail), self.assert_parquet_error(ValueError, "split failed"):
            self.select([command()])

    def test_failed_decode_closes_the_packet_reader(self):
        with mock.patch.object(be, "_decode", side_effect=ValueError("decode failed")):
            with self.assert_parquet_error(ValueError, "decode failed"):
                self.select([command(), command(STOP)])

    def select(self, batches, *, entries=None, reg=REG, build=fx.BUILD, group_size=4):
        out = self.tmp()
        rows = [row for group in batches for _, row in group]
        write_rows(out / "fields.parquet", rows, FIELD_SCHEMA, row_group_size=group_size)
        return be.Effects.read(out, roster(build, reg), [entry(build)] if entries is None else entries)

    def test_both_orders_and_two_back_to_back_calls_across_row_groups(self):
        unrelated = change(command(n=5), "EffectContainer", value_i64=45, raw_bits=packed(45))
        for build in (fx.FIRST, fx.BUILD):
            calls = [unrelated, command(build=build), command(build=build, n=11), command(STOP, build),
                     command(STOP, build, n=11), command(STOP, build, n=5)]
            result = self.select(calls, build=build)
            self.assertEqual([r["first_row_ordinal"] for r in result.calls], [13, 26, 39])
            self.assertEqual([r["last_row_ordinal"] for r in result.calls], [25, 38, 43])
            self.assertEqual([r["entry_candidates"] for r in result.calls], [[0], [], [0]])
            self.assertEqual([r["event"]["effect_id"] for r in result.calls], [9, 11, 9])
            self.assertEqual(result.connect(entry(build), GUIDE)["play_row"], 13)
        empty = self.select([unrelated], entries=[], reg={})
        self.assertEqual(empty.calls, [])
        self.assertEqual(self.select([unrelated]).calls, [])
        just_snapshot = entry() | {"checkpoint_index": 3}
        self.assertEqual(self.select([command(STOP)], entries=[just_snapshot]).calls, [])

    def test_raw_and_typed_conflicts_survive_both_marker_searches(self):
        for name, changes in (("EffectContainer", (dict(value_i64=45), dict(raw_bits=packed(45)),
                                                    dict(field_name=PLAY + ".Other"), dict(compatible_checksum=4))),
                              ("EffectID", (dict(value_i64=11), dict(raw_bits=struct.pack("<q", 11)),
                                            dict(field_name=STOP + ".Other"), dict(compatible_checksum=101)))):
            for edit in changes:
                stop = name == "EffectID"
                rows = change(command(STOP if stop else PLAY), name, **edit)
                result = self.select([rows], entries=[entry()] if stop else [])
                with self.subTest(name=name, edit=edit):
                    rec, = result.calls
                    self.assertNotEqual(rec["status"], "decoded")
                    self.assertEqual(rec["entry_candidates"], [0] if stop else [])

    def test_gap_and_typed_null_never_join_pieces(self):
        play = command()
        play.insert(4, (3, field_row(time_ms=100, packet_id=10)))
        result = self.select([play])
        self.assertEqual([len(w["windows"]) for w in result.calls], [4, 9])
        self.assertTrue(all(r["status"] != "decoded" for r in result.calls))
        self.assertIsNone(result.connect(entry(), GUIDE)["play_row"])
        for key in ("EffectContainer", "EffectID"):
            rows = change(command(STOP if key == "EffectID" else PLAY), key, value_i64=None)
            rec, = self.select([rows], entries=[] if key == "EffectContainer" else [entry()]).calls
            self.assertEqual(rec["status"], "report_columns")

    def test_dictionary_encoded_strings_select_same_calls(self):
        rows = [field_row(), *[row for group in (command(), command(STOP)) for _, row in group],
                field_row(field_name=PLAY + ".EffectID", compatible_checksum=0, value_i64=9,
                          raw_bits=struct.pack("<q", 9), packet_id=23)]
        results = []
        for encoded in (False, True):
            out = self.tmp()
            write_rows(out / "fields.parquet", rows, FIELD_SCHEMA,
                       dictionary=("group_path", "field_name") if encoded else (), row_group_size=4)
            effects = be.Effects.read(out, roster(), [entry()])
            results.append((effects.calls, effects.connect(entry(), GUIDE)))
        self.assertEqual(results[0], results[1])
        self.assertEqual([r["status"] == "decoded" for r in results[0][0]], [True, True, False])

    def test_corrupt_duplicate_still_competes_by_function_slot(self):
        duplicate = change(command(STOP), "EffectID", field_name="Other.EffectID")
        result = self.select([command(), command(STOP), duplicate])
        link = result.connect(entry(), GUIDE)
        self.assertEqual(link["play_row"], 0)
        self.assertEqual(link["stop_candidates"], [13, 18])
        self.assertIsNone(link["stop_row"])
        self.assertNotEqual(result.calls[-1]["status"], "decoded")
