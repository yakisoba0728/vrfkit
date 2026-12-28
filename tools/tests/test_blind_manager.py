"""Synthetic ActiveBlinds parent, child and duration checks."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import blind_fixtures as f
from blind_manager import shape_issue
from movement_evidence import Actors
import validate_ability_array_evidence as arrays
from wire_bits import WireError


class TestManager(unittest.TestCase):
    def test_fourth_slot_requires_one_complete_append_on_the_measured_build(self):
        build = f.PREFIX + "13.11"
        spec = arrays.ROUTES[arrays.BLINDS]
        item = f.item()
        append = [(3, item)]
        decoder = f.decoder(build)

        def check(rows, release, expected="blind_profile_capacity"):
            frame = decoder.array(rows)
            self.assertEqual(shape_issue(frame["size"], frame["writes"], frame["extra_zero"],
                                         build=release), expected)
            parsed, issue = arrays.inspect_blind(rows[-1][1], spec, build=release)
            self.assertEqual(parsed[0], len(frame["writes"]))
            self.assertEqual(issue, expected)

        rows = f.delta(4, append)
        check(rows, build, None)
        reordered = spec | {6: spec[7], 7: spec[6]}
        self.assertEqual(arrays.inspect_blind(rows[-1][1], reordered, build=build)[1], "blind_profile_capacity")
        for release in (None, f.PREFIX + "13.10", f.PREFIX + "china-13.11", f.PREFIX + "13.12"):
            with self.subTest(release=release):
                check(rows, release)
        for missing in item:
            with self.subTest(missing=missing):
                check(f.delta(4, [(3, {h: v for h, v in item.items() if h != missing})]), build)
        for changes in ([(2, item)], [(3, f.item(source=0))], [(0, item), *append]):
            check(f.delta(4, changes), build)
        check(f.delta(4, [], extra=True), build)
        check(f.delta(5, append), build)
        self.assertEqual(shape_issue(4, 1, False, build=build), "blind_profile_capacity")
        with self.assertRaises(ValueError):
            arrays.inspect_blind(f.delta(4, append, extra=True)[-1][1], spec, build=build)

    def test_readable_fourth_slot_needs_valid_literal_members(self):
        build = f.PREFIX + "13.11"
        flag = f.member(bytes([1]), "value_bool", True, 1)
        for item in (f.item(effect=-1), f.item(build=f.MIDDLE), f.item(duration=0), f.item(seconds=1.1),
                     f.item(source=423), f.item() | {6: flag}, f.item() | {7: flag},
                     f.item() | {10: f.item()[11]}):
            rows = f.delta(4, [(3, item)])
            with self.assertRaises(WireError):
                f.decoder(build).array(rows)
            parsed, issue = arrays.inspect_blind(rows[-1][1], arrays.ROUTES[arrays.BLINDS], build=build)
            self.assertEqual(len(parsed[2]), 9)
            self.assertEqual(issue, "blind_profile_capacity")

    def test_order_name_form_and_field_coordinates(self):
        for build, source, slot, bits in ((f.OLD, "0", 4, 9), (f.MIDDLE, "0", 5, 9),
                                          (f.MODERN, "DedicatedServerWorldSourceID", 5, 297)):
            decoder = f.decoder(build)
            rows = f.delta(build=build)
            frame = decoder.array(rows)
            self.assertEqual((frame["size"], frame["extra_zero"]), (1, False))
            self.assertEqual(list(frame["writes"]), [0])
            fields = frame["writes"][0]
            self.assertEqual(len(fields), 9)
            self.assertEqual(fields["SourceID"]["value"], source)
            self.assertEqual(fields["SourceID"]["handle"], slot)
            self.assertEqual(fields["SourceID"]["bit_count"], bits)
            self.assertEqual(fields["EffectID"]["value"], 84)
            self.assertEqual(fields["CausingActor"]["value"], 422)
            self.assertEqual(fields["BlindId"]["value"], 0)
            self.assertEqual(fields["InitialDuration"]["value"], 1.75)
            self.assertEqual(fields["StartNetMovementTime"]["value"], 4.25)
            self.assertEqual(fields["BlindId"]["row_ordinal"], 51 if build == f.MODERN else None)
            raw = int.from_bytes(rows[-1][1]["raw_bits"], "little")
            for name, leaf in fields.items():
                size, h = leaf["bit_count"], leaf["handle"]
                actual = raw >> leaf["start_bit"] & ((1 << size) - 1)
                self.assertEqual(actual, int.from_bytes(f.item(build=build)[h][0], "little"), name)

    def test_build_slots_and_declared_members(self):
        for build in (f.PREFIX + "13.03", f.PREFIX + "12.10", f.PREFIX + "12.11", f.PREFIX + "13.00"):
            with self.assertRaises(WireError):
                f.decoder(build).array(f.delta(0, []))
        for h, (n, c) in f.NAMES.items():
            for bad in (None, (n, c + 1), (n + "Other", c)):
                decl = f.declarations()
                if bad is None:
                    del decl[f.GROUP][h]
                else:
                    decl[f.GROUP][h] = bad
                with self.assertRaises(WireError):
                    f.decoder(declared=decl).array(f.delta())
        with self.assertRaises(WireError):
            f.decoder(f.OLD, declared=f.declarations()).array(f.delta(build=f.OLD))
        with self.assertRaises(WireError):
            f.decoder(f.MIDDLE).array(f.delta(build=f.OLD))

    def test_checkpoint_scope_and_channel(self):
        decoder = f.decoder(checkpoint_index=0, slots=15)
        rows = f.delta(checkpoint_index=0, checkpoint_id="synthetic")
        self.assertEqual(decoder.array(rows)["size"], 1)
        for key, value in (("checkpoint_index", 1), ("checkpoint_id", "elsewhere")):
            i, row = rows[0]
            with self.assertRaises(WireError):
                decoder.array([(i, row | {key: value}), *rows[1:]])
        for options in ({"checkpoint_index": 0, "slots": 14}, {"checkpoint_index": 1, "slots": 15},
                        {"checkpoint_index": 0}, {}):
            with self.assertRaises(WireError):
                f.decoder(**options).array(rows)
        for registry in ({}, {208: ("Other", 200)}, {208: ("BlindManagerComponent", 202)}):
            with self.assertRaises(WireError):
                f.decoder(registry=registry).array(f.delta())
        for actors in ([], [f.actor(channel=8)], [f.actor(time=81)], [f.actor(packet=5)],
                       [f.actor(), f.actor()], [f.actor(), f.actor(event="close")]):
            with self.assertRaises(WireError):
                f.decoder(actors=Actors(actors)).array(f.delta())

    def test_scalar_and_route(self):
        decoder = f.decoder()
        self.assertEqual(decoder.duration(f.longest(0.)), 0.)
        self.assertEqual(decoder.duration(f.longest(2.)), 2.)
        for value in (-.125, float("inf"), float("nan")):
            with self.assertRaises(WireError):
                decoder.duration(f.longest(value))
        for key, value in (("value_f64", None), ("value_f64", 0.), ("value_i64", 1), ("bit_count", 31),
                           ("group_path", "other"), ("field_name", "other"), ("compatible_checksum", 0), ("handle", 3)):
            with self.assertRaises(WireError):
                decoder.duration(f.longest(2.) | {key: value})
        for key, value in (("field_name", "other"), ("handle", 4), ("channel_index", 9),
                           ("compatible_checksum", 0), ("value_i64", 1), ("value_bool", False)):
            row = f.delta(build=f.OLD)[0][1]
            with self.assertRaises(WireError):
                f.decoder(f.OLD).array([(1, row | {key: value})])

    def test_reject_malformed_child_rows(self):
        decoder = f.decoder()
        rows = f.delta()
        for bad in ([], rows[:-1], rows[1:], rows[-1:], [rows[0], *rows], [*rows[:-1], (70, rows[-1][1])]):
            with self.assertRaises(WireError):
                decoder.array(bad)
        for i, (ordinal, row) in enumerate(rows[:-1]):
            key = next(k for k, x in row.items() if k.startswith("value_") and x is not None)
            for k, x in (("handle", 2), ("field_name", "other"), ("group_path", "other"),
                         ("object_net_guid", 212), ("actor_net_guid", 210), ("packet_id", 3), ("time_ms", 2),
                         ("channel_index", 2), ("compatible_checksum", 0), ("bit_count", 0),
                         ("raw_bits", b""), (key, None), (key, "bad"), ("value_f64" if key != "value_f64"
                                                                      else "value_bool", 1)):
                bad = rows.copy()
                bad[i] = ordinal, row | {k: x}
                with self.subTest(i=i, key=k), self.assertRaises(WireError):
                    decoder.array(bad)
        for i, (ordinal, row) in enumerate(rows[:-1]):
            key = next(k for k, x in row.items() if k.startswith("value_") and x is not None)
            bad = rows.copy()
            value = {"value_f64": 2., "value_i64": 1, "value_bool": True, "value_str": "0"}[key]
            bad[i] = ordinal, row | {key: value}
            with self.assertRaises(WireError):
                decoder.array(bad)

    def test_legacy_parent_has_no_child_to_correct_a_bad_leaf(self):
        decoder = f.decoder(f.OLD)
        item = f.item(build=f.OLD)
        for h, args in ((3, (bytes(5), 40)), (4, (b"\x03\0", 9)), (5, (bytes(8), 64)),
                        (5, (b"\xff" * 8, 64)), (6, (b"\1", 1)), (7, (b"\0", 2)),
                        (8, (bytes(4), 32)), (9, (f.item(seconds=-1.)[9][0], 32)),
                        (9, (f.item(seconds=1.1251)[9][0], 32)),
                        (10, (b"\x02", 8)), (10, (b"\x01\x04", 16)),
                        (11, (b"\x06", 8)), (11, (b"\x01\0", 16)),
                        (11, (b"\x01\x01\x01\x02", 32))):
            bad = {**item, h: (*args, None, None)}
            with self.subTest(h=h, args=args), self.assertRaises(WireError):
                decoder.array(f.delta(updates=[(0, bad)], build=f.OLD))
        for build in (f.OLD, f.MIDDLE):
            slot = 4 if build == f.OLD else 5
            bad = {**f.item(build=build), slot: f.item()[5]}
            with self.assertRaises(WireError):
                f.decoder(build).array(f.delta(updates=[(0, bad)], build=build))

    def test_root_terminator_and_sparse_indices(self):
        decoder = f.decoder()
        frame = decoder.array(f.delta(1, [], extra=True))
        self.assertEqual(frame, {"size": 1, "writes": {}, "extra_zero": True})
        self.assertEqual(decoder.array(f.delta(0, [])), {"size": 0, "writes": {}, "extra_zero": False})
        for raw in (b"\x02\0\x02", b"\x03\0\0", b"\x03\x40\0"):
            with self.assertRaises(WireError):
                decoder.array([(0, f.parent(raw_bits=raw, bit_count=24))])
        write = f.item()
        bad = [f.delta(1, [(1, write)]), f.delta(1, [(0, write), (0, write)]),
               f.delta(2, [(1, write), (0, write)]), f.delta(1, [(0, {})]), f.delta(extra=True),
               f.delta(1, [(0, {4: write[4], 3: write[3]})])]
        for rows in bad:
            with self.assertRaises(WireError):
                decoder.array(rows)
        rows = f.delta()
        last, parent = rows[-1]
        width, raw = parent["bit_count"], parent["raw_bits"]
        for n, data in ((width - 1, raw), (width + 1, raw), (width + 8, raw + b"\0"),
                        (width, raw[:-1] + bytes([raw[-1] | 128])), (width + 8, b"\3\0" + raw[1:])):
            with self.assertRaises(WireError):
                decoder.array([*rows[:-1], (last, parent | {"raw_bits": data, "bit_count": n})])

    def test_syntax_and_measured_shapes_are_distinct_across_capacities(self):
        decoder = f.decoder()
        spec = arrays.ROUTES[arrays.BLINDS]
        with self.assertRaisesRegex(ValueError, "route"):
            arrays.inspect_blind(dict(f.delta()[-1][1], field_name="Other"), spec)
        for size in (0, 1, 3, 4):
            for extra in (False, True):
                with self.subTest(size=size, extra=extra):
                    rows = f.delta(size, [], extra=extra)
                    parent = rows[-1][1]
                    frame = decoder.array(rows)
                    expected = ("blind_profile_capacity" if size > 3 else
                                "blind_profile_extra_zero" if not size and extra else
                                "blind_profile_missing_zero" if size and not extra else None)
                    self.assertEqual(shape_issue(frame["size"], frame["writes"], frame["extra_zero"]), expected)
                    self.assertEqual(arrays.inspect_blind(parent, spec)[1], expected)
                    self.assertEqual(arrays.inspect(parent, spec)[0], 0)
                    bad = dict(parent, raw_bits=parent["raw_bits"] + bytes([2]), bit_count=parent["bit_count"] + 8)
                    with self.assertRaises(WireError):
                        decoder.array([(1, bad)])
                    with self.assertRaises(ValueError):
                        arrays.inspect_blind(bad, spec)
            patch = [(max(0, size - 1), {11: f.item()[11]})]
            rows = f.delta(size, patch)
            if size:
                frame = decoder.array(rows)
                expected = "blind_profile_capacity" if size > 3 else None
                self.assertEqual(shape_issue(frame["size"], frame["writes"], frame["extra_zero"]), expected)
                self.assertEqual(arrays.inspect_blind(rows[-1][1], spec)[1], expected)
            else:
                with self.assertRaises(WireError):
                    decoder.array(rows)
            with self.assertRaises(WireError):
                decoder.array(f.delta(size, patch, extra=True))


class RecipientQueries(unittest.TestCase):
    def query(self, *, invalidated=False, rival=False, future=False):
        import blind_effect_fixtures as m
        import blind_manager as manager
        import blind_effects
        from blind_assets import GUIDE

        event = m.entry() | dict(moves=1, last_parent_ordinal=90, causer_clear={"parent_row_ordinal": 90})
        r = m.roster()
        source = f.actor(130, GUIDE.causers[0], 17, 110 if future else 50)
        r.actors = Actors([*m.fx.actors(), source])
        if invalidated:
            event.update(invalidated_at=100, end=None)
        calls = [m.command(), m.command(m.STOP)]
        if rival:
            calls.append(m.command(start=33))
        effects = blind_effects.Effects(r, [event], calls)
        positions = {i: manager.Position(i, ms, p, 3, 20, 28)
                     for i, ms, p in ((60, 100, 11), (90, 850, 22), (100, 850, 23))}
        records = {call["first_row_ordinal"]: call for call in effects.calls}
        value = manager._interval(event, positions, r, records, effects, GUIDE)
        return manager.Evidence(3, (value,), ())

    def test_row_cut_distinguishes_clear_move_and_same_time_departure(self):
        h = self.query()
        i, e = next(h.for_recipient(20))
        self.assertEqual((i, e.moves, e.play.first.row, e.stop.first.row), (0, 1, 20, 80))
        self.assertEqual([e.causer_at_row(r) for r in (59, 60, 90, 100)], [None, 130, 0, None])
        self.assertEqual(list(h.departures()), [(0, e.end)])
        self.assertEqual(e.stop.difference_ticks, 0)

    def test_competing_play_or_future_causer_cannot_erase_real_removal(self):
        for h in (self.query(rival=True), self.query(future=True)):
            self.assertEqual(len(list(h.departures())), 1)
            self.assertIsNone(h.intervals[0].play)
            self.assertIsNone(h.intervals[0].stop)

    def test_invalidated_membership_has_no_known_end(self):
        h = self.query(invalidated=True)
        self.assertFalse(list(h.departures()))
        self.assertIsNone(h.intervals[0].causer_at_row(100))
