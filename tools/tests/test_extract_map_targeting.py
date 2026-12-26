"""`extract_map_targeting.py`: map cursor tracks and confirmed ability map clicks."""
from __future__ import annotations

import json
import struct

import pyarrow as pa
import pyarrow.parquet as pq

from support import ExportTestCase, run_cli
from wire_fixtures import BitWriter, FIELD_SCHEMA, array, field_row
import extract_map_targeting as targeting

PS = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
SMOKE = "/Game/Characters/Smonk/Ability_Smonk_E_MapTargetSmokeV2.Ability_Smonk_E_MapTargetSmokeV2_C"
A = {"ps": 10, "pawn": 100, "subject": "subject-a"}
B = {"ps": 20, "pawn": 200, "subject": "subject-b"}
ABILITY, OTHER, COMPONENT = 300, 301, 2516
ROUNDS = [(1000, 0), (50000, 1)]
P1, P2, P3 = (10.5, -20.25, 30.0), (1.0, 2.0, 3.0), (-7.5, 8.5, 9.5)


def row(t, packet, actor, group, name, **kw):
    return field_row(time_ms=t, packet_id=packet, actor_net_guid=actor, group_path=group,
                     field_name=name, object_net_guid=kw.pop("object_net_guid", COMPONENT), **kw)


def vector(point, typed=True):
    out = {"bit_count": 192, "raw_bits": struct.pack("<3d", *point)}
    if typed:
        out["value_str"] = "(" + ",".join(repr(v) for v in point) + ")"
    return out


def cursor(t, packet, point, actor=ABILITY, typed=True):
    return row(t, packet, actor, targeting.COMPONENT_GROUP, targeting.CURSOR, handle=2,
               **vector(point, typed))


def single(t, packet, point, actor=ABILITY):
    return row(t, packet, actor, targeting.RPC_GROUP, targeting.SINGLE, **vector(point))


def multi(t, packet, points, actor=ABILITY, children=True, window=True):
    rows = []
    if children:
        rows += [row(t, packet, actor, targeting.RPC_GROUP, f"{targeting.MULTI}[{i}].WorldLocation",
                     **vector(p)) for i, p in enumerate(points)]
    if window:
        raw, count = array([(i, [(1, 192, struct.pack("<3d", *p))]) for i, p in enumerate(points)])
        rows.append(row(t, packet, actor, targeting.RPC_GROUP, targeting.MULTI, bit_count=count,
                        raw_bits=raw))
    return rows


def owner(t, packet, value, actor=ABILITY):
    return row(t, packet, actor, SMOKE, "Owner", value_i64=value, bit_count=16, object_net_guid=None)


def flat(*parts):
    out = []
    for part in parts:
        out.extend(flat(*part) if isinstance(part, list) else [part])
    return out


def write_recovery_tables(export, groups=(), slots=()):
    pq.write_table(pa.table({"actor_net_guid": [ABILITY], "event": ["open"],
                             "class_path": [SMOKE]}), export / "actors.parquet")
    pq.write_table(pa.table({"net_guid": [COMPONENT], "path": ["MapTargetingState"],
                             "outer_net_guid": [ABILITY]}), export / "net_guids.parquet")
    pq.write_table(pa.table({"group_path": pa.array(groups, pa.string()),
                             "declared_slots": pa.array(slots, pa.uint32())}), export / "checkpoint_export_groups.parquet")


class TargetingFixture(ExportTestCase):
    def base_rows(self):
        return [*(row(1, 1, p["ps"], PS, "SpawnedCharacter", value_i64=p["pawn"], bit_count=16,
                      object_net_guid=None) for p in (A, B)), owner(1, 2, A["pawn"])]

    def write(self, rows, *, actors=None, rounds=ROUNDS):
        pq.write_table(pa.Table.from_pylist(sorted(rows, key=lambda r: (r["time_ms"], r["packet_id"])),
                                            schema=FIELD_SCHEMA), self.export / "fields.parquet")
        actors = {ABILITY: [SMOKE]} if actors is None else actors
        flat_actors = [(guid, path) for guid, paths in actors.items() for path in paths]
        pq.write_table(pa.table({"actor_net_guid": pa.array([g for g, _ in flat_actors], pa.uint32()),
                                 "class_path": [p for _, p in flat_actors]}),
                       self.export / "actors.parquet")
        pq.write_table(pa.table({
            "group": ["roundStarted"] * len(rounds), "time1": pa.array([t for t, _ in rounds], pa.uint32()),
            "word0": pa.array([n for _, n in rounds], pa.uint32())}), self.export / "events.parquet")
        manifest = {"replay_build": "++Ares-Core+release-test", "net_field_export_groups": [],
                    "players": [{"actor_net_guid": p["ps"], "subject": p["subject"],
                                 "character_net_guid": p["pawn"], "character_net_guids": [p["pawn"]]}
                                for p in (A, B)]}
        (self.export / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
        return self.export

    def build(self, *parts, **kw):
        return targeting.build(self.write([*self.base_rows(), *flat(*parts)], **kw))

    def player(self, document, subject):
        return next(p for p in document["players"] if p["subject"] == subject)


def xyz(point):
    return {"x": point[0], "y": point[1], "z": point[2]}


class CursorTests(TargetingFixture):
    def test_a_cursor_sample_has_its_coordinates_caster_ability_and_round(self):
        document = self.build(cursor(2000, 5, P1), cursor(60000, 90, P2))
        first, second = document["cursor_samples"]
        self.assertEqual((first["x"], first["y"], first["z"]), P1)
        self.assertEqual((first["subject"], first["ability"], first["round_number"], first["source"]),
                         ("subject-a", "Ability_Smonk_E_MapTargetSmokeV2_C", 0, "named"))
        self.assertEqual(second["round_number"], 1)
        self.assertEqual(document["counts"]["cursor rows"], 2)

    def test_a_cursor_with_no_typed_string_is_read_from_its_raw_bits_and_counted(self):
        document = self.build(cursor(2000, 5, P1, typed=False))
        self.assertEqual(tuple(document["cursor_samples"][0][k] for k in "xyz"), P1)
        self.assertEqual(document["counts"]["vector rows read from raw bits"], 1)

    def test_a_typed_string_that_contradicts_the_raw_bits_is_counted(self):
        bad = cursor(2000, 5, P1)
        bad["value_str"] = "(1.0,2.0,3.0)"
        document = self.build(bad)
        self.assertEqual(document["counts"]["vector rows where typed and raw disagree"], 1)

    def test_an_unusable_raw_vector_cannot_be_hidden_by_a_finite_string(self):
        for label, raw, nonfinite in (
            ("one different bit", struct.pack("<3d", 10.500000000000002, *P1[1:]), 0),
            ("truncated", struct.pack("<d", P1[0]), 0),
            ("nonfinite", struct.pack("<3d", float("inf"), *P1[1:]), 1),
        ):
            with self.subTest(label):
                document = self.build(dict(cursor(2000, 5, P1), raw_bits=raw))
                sample, = document["cursor_samples"]
                self.assertEqual(tuple(sample[k] for k in "xyz"), (None,) * 3)
                counts = document["counts"]
                self.assertEqual(counts["cursor rows without a usable vector"], 1)
                self.assertEqual(counts["vector rows that are not finite"], nonfinite)
                self.assertEqual(counts["vector rows where typed and raw disagree"], 1 - nonfinite)

    def test_a_coordinate_that_is_not_finite_is_null_not_a_number(self):
        nan = cursor(2000, 5, (float("nan"), 1.0, 2.0), typed=False)
        document = self.build(nan)
        sample = document["cursor_samples"][0]
        self.assertEqual((sample["x"], sample["y"], sample["z"]), (None, None, None))
        c = document["counts"]
        self.assertEqual((c["vector rows that are not finite"], c["cursor rows without a usable vector"]),
                         (1, 1))

    def test_an_unnamed_group_row_on_the_cursor_handle_is_read_and_labelled(self):
        unnamed = row(2000, 5, ABILITY, targeting.UNNAMED_GROUP, None, handle=2, **vector(P1, typed=False))
        document = self.build(unnamed)
        sample = document["cursor_samples"][0]
        self.assertEqual((sample["source"], (sample["x"], sample["y"], sample["z"])), ("unnamed group", P1))
        c = document["counts"]
        self.assertEqual((c["cursor rows from an unnamed group"], c["cursor rows"]), (1, 1))

    def test_other_unnamed_group_rows_are_counted_and_not_read(self):
        other_handle = row(2000, 5, ABILITY, targeting.UNNAMED_GROUP, None, handle=3, **vector(P1, False))
        other_width = row(2001, 6, ABILITY, targeting.UNNAMED_GROUP, None, handle=2, bit_count=32,
                          raw_bits=b"\x00" * 4)
        payload = row(2002, 7, ABILITY, targeting.UNNAMED_GROUP, targeting.UNRESOLVED_PAYLOAD, handle=2**32 - 1,
                      bit_count=21, raw_bits=b"\x21\x01\x00")
        document = self.build(other_handle, other_width, payload)
        self.assertEqual(document["cursor_samples"], [])
        c = document["counts"]
        self.assertEqual((c["unnamed group rows not read"], c["unresolved map targeting RPC payloads"]), (2, 1))

    def test_the_player_summary_counts_samples_and_spans_per_ability(self):
        document = self.build(cursor(2000, 5, P1), cursor(2400, 9, P2), cursor(2600, 11, P3, actor=OTHER),
                              owner(1, 3, B["pawn"], actor=OTHER),
                              row(1, 4, OTHER, "/Game/Other.Other_C", "Owner", value_i64=B["pawn"], bit_count=16,
                                  object_net_guid=None),
                              actors={ABILITY: [SMOKE], OTHER: ["/Game/Other.Other_C"]})
        a = self.player(document, "subject-a")
        self.assertEqual((a["cursor_samples"], a["first_cursor_time_ms"], a["last_cursor_time_ms"]),
                         (2, 2000, 2400))
        self.assertEqual(a["abilities"], {"Ability_Smonk_E_MapTargetSmokeV2_C": {
            "cursor_samples": 2, "click_events": 0}})
        b = self.player(document, "subject-b")
        self.assertEqual((b["cursor_samples"], list(b["abilities"])), (1, ["Other_C"]))


class RecoveredClickTests(TargetingFixture):
    def make_export(self):
        def raw_call(handle, width, data=None, actor=ABILITY):
            arg = BitWriter()
            if data is not None:
                raw, n = data
                arg.write(0, 1).packed(1).packed(n).raw(raw, n).packed(0)
            bits = BitWriter().write(handle, width).packed(len(arg)).extend(arg)
            raw, n = bits.to_bytes()
            return row(2000, 8, actor, targeting.UNNAMED_GROUP, targeting.UNRESOLVED_PAYLOAD,
                       channel_index=3, bit_count=n, raw_bits=raw, handle=0xffffffff)

        click = raw_call(4, 3, (struct.pack("<ddd", *P1), 192))
        coords = array([(i, [(1, 192, struct.pack("<ddd", *p))]) for i, p in enumerate((P1, P2))])
        rows = [*self.base_rows(), cursor(1950, 7, P1), click, raw_call(3, 4, coords),
                raw_call(5, 3), dict(click, bit_count=243), owner(2000, 8, B["pawn"]), click,
                single(2500, 9, P3)]
        self.write(rows)
        cache = ("/Game/Characters/States/StateComponent_RangeLimited_MultiMapTargeting."
                 "StateComponent_RangeLimited_MultiMapTargeting_C_ClassNetCache")
        one, many = "MulticastRespondToValidSingleMapClick", "MulticastRespondToValidMapClick"
        declarations = {
            cache: [(3, many, 963423239), (4, one, 3690958569), (5, "MulticastStopClickedLocationsFXCs", 1508343430)],
            targeting.COMPONENT_GROUP + ":" + one: [(0, "ClickedLocation", 975869058)],
            targeting.COMPONENT_GROUP + ":" + many: [(0, "WorldLocation", 2052180909),
                                                      (1, "WorldLocation", 3965480401)],
        }
        path = self.export / "manifest.json"
        doc = json.loads(path.read_text(encoding="utf-8"))
        doc["replay_build"] = "++Ares-Core+release-13.11"
        doc["net_field_export_groups"] = [
            dict(path=p, fields=[dict(handle=h, name=n, compatible_checksum=c) for h, n, c in entries])
            for p, entries in declarations.items()]
        path.write_text(json.dumps(doc), encoding="utf-8")
        write_recovery_tables(self.export, [cache], [12])
        return click["raw_bits"]

    def test_opt_in_merges_confirmed_clicks_and_keeps_rejected_envelopes(self):
        raw = self.make_export()
        old = targeting.build(self.export)
        self.assertNotIn("recovery", old)
        self.assertEqual((old["schema_version"], old["summary"]["click_events"]), (1, 1))
        doc = targeting.build(self.export, recover_unresolved=True)
        self.assertEqual(doc["schema_version"], 2)
        self.assertEqual(doc["summary"]["click_locations"], 5)
        self.assertEqual([r["locations"] for r in doc["clicks"]],
                         [[xyz(P1)], [xyz(P1), xyz(P2)], [xyz(P1)], [xyz(P3)]])
        self.assertEqual([r["subject"] for r in doc["clicks"]],
                         ["subject-a", "subject-a", "subject-b", "subject-b"])
        self.assertEqual([r["source_row_ordinal"] for r in doc["clicks"][:3]], [4, 5, 9])
        recovered = doc["recovery"]
        self.assertEqual(recovered["rejected"], 1)
        self.assertEqual(recovered["decoded"], 4)
        self.assertEqual(recovered["windows"][3]["raw_bits_hex"], raw.hex())
        self.assertEqual(recovered["windows"][3]["status"], "call_length")
        self.assertEqual(self.player(doc, "subject-a")["stop_fx_rpcs"], 1)

    def test_cli_requires_checkpoint_groups_only_for_recovery(self):
        self.make_export()
        out = self.root / "targeting.json"
        args = ["--export", self.export, "--out", out]
        self.assertEqual(run_cli(targeting.main, *args, "--recover-unresolved")[0], 0)
        self.assertEqual(json.loads(out.read_text(encoding="utf-8"))["recovery"]["decoded"], 4)
        (self.export / "checkpoint_export_groups.parquet").unlink()
        self.assertEqual(run_cli(targeting.main, *args, "--recover-unresolved")[0], 1)
        self.assertEqual(run_cli(targeting.main, *args)[0], 0)
        self.assertEqual(json.loads(out.read_text(encoding="utf-8"))["schema_version"], 1)


class ClickTests(TargetingFixture):
    def test_opt_in_ordinals_index_the_first_source_row_before_sorting_by_time(self):
        src = self.write([*self.base_rows(), *multi(2000, 5, [P1, P2]), single(2000, 5, P3)])
        without = targeting.build(src)
        with_rows = targeting.build(src, include_ordinals=True)
        self.assertEqual([q.pop("source_row_ordinal") for q in with_rows["clicks"]], [3, 6])
        self.assertEqual(without, with_rows)

    def test_a_single_click_is_one_location_for_the_caster(self):
        document = self.build(single(2000, 5, P1))
        click = document["clicks"][0]
        self.assertEqual((click["kind"], click["locations"], click["subject"]),
                         ("single", [xyz(P1)], "subject-a"))
        self.assertEqual(self.player(document, "subject-a")["single_clicks"], 1)

    def test_two_single_clicks_in_one_packet_stay_two_events(self):
        document = self.build(single(2000, 5, P1), single(2000, 5, P2))
        self.assertEqual([c["locations"] for c in document["clicks"]], [[xyz(P1)], [xyz(P2)]])
        self.assertEqual(document["counts"]["single click rows sharing a packet"], 1)

    def test_a_multi_click_is_read_from_its_child_rows_and_its_window_and_they_agree(self):
        document = self.build(multi(2000, 5, [P1, P2]))
        click = document["clicks"][0]
        self.assertEqual((click["kind"], click["locations"], click["locations_source"]),
                         ("multi", [xyz(P1), xyz(P2)], "child rows and window agree"))
        c = document["counts"]
        self.assertEqual((c["multi click calls"], c["multi click calls with child rows and a window (agreeing)"],
                          c["multi click child rows"], c["multi click windows"]), (1, 1, 2, 1))
        self.assertEqual(self.player(document, "subject-a")["multi_click_locations"], 2)
        # The published vectors are the typed child rows: none came from raw bits.
        self.assertEqual(c["vector rows read from raw bits"], 0)

    def test_a_multi_click_with_only_a_window_is_decoded_from_its_bits(self):
        document = self.build(multi(2000, 5, [P1, P2], children=False))
        click = document["clicks"][0]
        self.assertEqual((click["locations"], click["locations_source"]),
                         ([xyz(P1), xyz(P2)], "window only"))
        self.assertEqual(document["counts"]["multi click calls read from the window only"], 1)
        self.assertEqual(document["counts"]["vector rows read from raw bits"], 2)

    def test_a_multi_click_with_only_child_rows_is_read_from_them(self):
        document = self.build(multi(2000, 5, [P1], window=False))
        click = document["clicks"][0]
        self.assertEqual((click["locations"], click["locations_source"]), ([xyz(P1)], "child rows only"))
        self.assertEqual(document["counts"]["multi click calls read from child rows only"], 1)

    def test_a_missing_coordinate_or_the_opposite_sign_of_zero_cannot_verify_a_window(self):
        for child, parent in (((-0., 2., 3.), (0., 2., 3.)),
                              ((float("nan"), 2., 3.), (float("inf"), 2., 3.))):
            with self.subTest(point=child):
                doc = self.build(multi(2000, 5, [child], window=False),
                                 multi(2000, 5, [parent], children=False))
                self.assertEqual(doc["clicks"][0]["locations_source"], "child rows (window disagrees)")
                self.assertEqual(doc["counts"]["multi click calls with child rows and a window (agreeing)"], 0)
                self.assertEqual(doc["counts"]["multi click calls with child rows and a window (disagreeing)"], 1)

    def test_a_click_window_needs_canonical_framing_and_one_vector_per_changed_index(self):
        exact = multi(2000, 5, [P1], children=False)[0]
        payload = struct.pack("<3d", *P1)
        for data, n in (array([(0, [(1, 192, payload)]), (1, [])]),
                        (b"\x03\x00" + exact["raw_bits"][1:], exact["bit_count"] + 8)):
            with self.subTest(width=n):
                doc = self.build(dict(exact, raw_bits=data, bit_count=n))
                self.assertEqual(doc["clicks"][0]["locations_source"], "unreadable")
                self.assertEqual(doc["counts"]["multi click windows that did not decode"], 1)
                self.assertEqual(doc["counts"]["vector rows read from raw bits"], 0)

    def test_a_single_click_reports_its_actual_coordinate_source(self):
        for change, source in (({"value_str": None}, "raw bits"),
                               ({"value_str": None, "raw_bits": None}, "unreadable")):
            with self.subTest(source=source):
                doc = self.build(dict(single(2000, 5, P1), **change))
                self.assertEqual(doc["clicks"][0]["locations_source"], source)

    def test_a_window_that_disagrees_with_its_child_rows_is_counted_and_the_children_kept(self):
        children = multi(2000, 5, [P1, P2], window=False)
        window = multi(2000, 5, [P1, P3], children=False)
        document = self.build(children, window)
        click = document["clicks"][0]
        self.assertEqual((click["locations"], click["locations_source"]),
                         ([xyz(P1), xyz(P2)], "child rows (window disagrees)"))
        self.assertEqual(document["counts"]["multi click calls with child rows and a window (disagreeing)"], 1)

    def test_a_window_that_does_not_decode_is_counted_and_has_no_locations(self):
        bad = row(2000, 5, ABILITY, targeting.RPC_GROUP, targeting.MULTI, bit_count=8, raw_bits=b"\xff")
        document = self.build(bad)
        click = document["clicks"][0]
        self.assertEqual((click["locations"], click["locations_source"]), ([], "unreadable"))
        self.assertEqual(document["counts"]["multi click windows that did not decode"], 1)

    def test_a_window_element_of_another_width_does_not_decode(self):
        raw, count = array([(0, [(1, 32, b"\x00\x00\x00\x00")])])
        bad = row(2000, 5, ABILITY, targeting.RPC_GROUP, targeting.MULTI, bit_count=count, raw_bits=raw)
        document = self.build(bad)
        self.assertEqual(document["counts"]["multi click windows that did not decode"], 1)

    def test_a_window_element_of_another_handle_does_not_decode(self):
        raw, count = array([(0, [(2, 192, struct.pack("<3d", *P1))])])
        bad = row(2000, 5, ABILITY, targeting.RPC_GROUP, targeting.MULTI, bit_count=count, raw_bits=raw)
        document = self.build(bad)
        click = document["clicks"][0]
        self.assertEqual((click["locations"], click["locations_source"]), ([], "unreadable"))
        self.assertEqual(document["counts"]["multi click windows that did not decode"], 1)

    def test_a_rejected_window_does_not_keep_earlier_vector_counters(self):
        raw, count = array([(0, [(1, 192, struct.pack("<3d", *P1))]),
                            (1, [(2, 192, struct.pack("<3d", *P2))])])
        bad = row(2000, 5, ABILITY, targeting.RPC_GROUP, targeting.MULTI, bit_count=count, raw_bits=raw)
        document = self.build(bad)
        self.assertEqual(document["counts"]["multi click windows that did not decode"], 1)
        self.assertEqual(document["counts"]["vector rows read from raw bits"], 0)

    def test_single_clicks_on_two_channels_in_one_packet_are_not_shared(self):
        rows = []
        for channel in (1, 2):
            r = single(2000, 5, P1)
            r["channel_index"] = channel
            rows.append(r)
        document = self.build(rows)
        self.assertEqual(document["counts"]["single click rows sharing a packet"], 0)

    def test_child_rows_and_a_window_in_another_packet_do_not_merge(self):
        document = self.build(multi(2000, 5, [P1], window=False),
                              multi(3000, 9, [P2], children=False))
        self.assertEqual([(c["locations"], c["locations_source"]) for c in document["clicks"]],
                         [([xyz(P1)], "child rows only"), ([xyz(P2)], "window only")])
        c = document["counts"]
        self.assertEqual((c["multi click calls"],
                          c["multi click calls with child rows and a window (disagreeing)"]), (2, 0))

    def test_a_repeated_element_index_in_one_packet_opens_a_second_call(self):
        document = self.build(multi(2000, 5, [P1], window=False), multi(2000, 5, [P2], window=False))
        self.assertEqual([c["locations"] for c in document["clicks"]], [[xyz(P1)], [xyz(P2)]])
        c = document["counts"]
        self.assertEqual((c["multi click calls"], c["multi click calls sharing a packet"]), (2, 1))

    def test_a_window_closes_its_call_so_the_next_packets_rows_open_a_new_one(self):
        document = self.build(multi(2000, 5, [P1, P2]), multi(2500, 9, [P3]))
        self.assertEqual([len(c["locations"]) for c in document["clicks"]], [2, 1])
        self.assertEqual(document["counts"]["multi click calls sharing a packet"], 0)

    def test_an_element_whose_vector_is_unusable_stays_null_and_is_counted(self):
        bad = row(2000, 5, ABILITY, targeting.RPC_GROUP, f"{targeting.MULTI}[0].WorldLocation",
                  bit_count=64, raw_bits=b"\x00" * 8)
        document = self.build(bad)
        self.assertEqual(document["clicks"][0]["locations"], [xyz((None, None, None))])
        self.assertEqual(document["counts"]["multi click elements without a usable vector"], 1)

    def test_a_malformed_child_name_is_counted_not_guessed(self):
        bad = row(2000, 5, ABILITY, targeting.RPC_GROUP, f"{targeting.MULTI}[x].WorldLocation", **vector(P1))
        document = self.build(bad)
        self.assertEqual(document["clicks"], [])
        self.assertEqual(document["counts"]["map targeting unrecognised rows"], 1)

    def test_noncanonical_click_indices_are_unrecognised_rows(self):
        for index in ("-0", "00", "²", "２", "0 ", "4096", "9" * 5000):
            with self.subTest(index=index[:10]):
                bad = row(2000, 5, ABILITY, targeting.RPC_GROUP,
                          f"{targeting.MULTI}[{index}].WorldLocation", **vector(P1))
                doc = self.build(bad)
                self.assertEqual(doc["clicks"], [])
                self.assertEqual(doc["counts"]["map targeting unrecognised rows"], 1)

    def test_the_clear_stop_and_close_rpcs_are_counted_per_player(self):
        document = self.build(
            row(2000, 5, ABILITY, targeting.RPC_GROUP, "MulticastClearClickedLocations", bit_count=9),
            row(2001, 6, ABILITY, targeting.RPC_GROUP, "MulticastStopClickedLocationsFXCs", bit_count=0),
            row(2002, 7, ABILITY, targeting.RPC_GROUP, "ClientMapClosed", bit_count=0),
            row(2003, 8, ABILITY, targeting.RPC_GROUP, "Mystery", bit_count=0))
        c = document["counts"]
        self.assertEqual((c["clear RPCs"], c["stop FX RPCs"], c["map closed RPCs"],
                          c["map targeting unrecognised rows"]), (1, 1, 1, 1))
        a = self.player(document, "subject-a")
        self.assertEqual((a["clear_rpcs"], a["stop_fx_rpcs"]), (1, 1))


class CasterTests(TargetingFixture):
    def test_player_history_shares_the_scan_with_a_bounded_fallback(self):
        source = self.write([*self.base_rows(), single(1100, 5, P1)])
        self.assert_shared_bodies(targeting.build, source)

    def test_the_caster_is_the_owner_written_at_or_before_the_row(self):
        document = self.build(single(2000, 5, P1), owner(2500, 10, B["pawn"]), single(3000, 15, P2),
                              owner(3500, 20, 0), single(4000, 25, P3))
        self.assertEqual([c["subject"] for c in document["clicks"]], ["subject-a", "subject-b", None])
        c = document["counts"]
        self.assertEqual(c["records whose owner is zero"], 1)
        self.assertEqual(c["records whose owner is null"], 0)

    def test_same_packet_owner_writes_keep_file_order_even_when_guid_decreases(self):
        document = self.build(owner(2500, 10, B["pawn"]), owner(2500, 10, A["pawn"]),
                              single(3000, 15, P1))
        self.assertEqual(document["clicks"][0]["owner_net_guid"], A["pawn"])
        self.assertEqual(document["clicks"][0]["subject"], "subject-a")

    def test_owner_at_the_physical_row_is_the_same_in_both_modes(self):
        for late, expected in ((True, "subject-a"), (False, "subject-b")):
            with self.subTest(late=late):
                rows = [cursor(3000, 15, P1), single(3000, 15, P2)]
                rows.insert(len(rows) if late else 0, owner(3000, 15, B["pawn"]))
                export = self.write([*self.base_rows(), *rows])
                # Recovery consults additional registries even without unresolved calls.
                write_recovery_tables(export)
                plain = targeting.build(export)
                recovered = targeting.build(export, recover_unresolved=True)
                for key in ("clicks", "cursor_samples"):
                    self.assertEqual([r["subject"] for r in plain[key]], [expected])
                    self.assertEqual(plain[key], recovered[key])
                    self.assertNotIn("_order", plain[key][0])

    def test_self_owner_cannot_link_map_clicks(self):
        doc = self.build(owner(2000, 5, ABILITY), single(2500, 8, P1))
        self.assertIsNone(doc["clicks"][0]["owner_net_guid"])
        self.assertEqual(doc["counts"]["records whose owner is null"], 1)

    def test_packed_owner_width_requires_an_integer(self):
        records = targeting._Records({}, None)
        for packet, width in enumerate((8, 8.0), 1):
            records.add(packet, dict(owner(2000, packet, 100), raw_bits=b"\xc8", bit_count=width))
        self.assertEqual(records.owner_writes[ABILITY], [((1, 1), 100), ((2, 2), None)])

    def test_a_disagreeing_owner_projection_breaks_the_previous_link(self):
        doc = self.build(dict(owner(2000, 5, B["pawn"]), raw_bits=b"\x00", bit_count=8),
                         cursor(2500, 8, P1))
        self.assertIsNone(doc["cursor_samples"][0]["subject"])
        self.assertEqual(doc["counts"]["records whose owner is null"], 1)

    def test_a_component_owner_does_not_overwrite_the_ability_owner(self):
        doc = self.build(row(2200, 7, ABILITY, targeting.COMPONENT_GROUP, "Owner", value_i64=B["pawn"]),
                         cursor(2500, 8, P1))
        self.assertEqual(doc["cursor_samples"][0]["subject"], A["subject"])
        self.assertEqual(doc["counts"]["map targeting unrecognised rows"], 1)

    def test_a_null_owner_write_is_counted_separately_and_sorts_beside_an_int_owner(self):
        document = self.build(owner(2500, 10, B["pawn"]), owner(2500, 10, None),
                              single(3000, 15, P1))
        self.assertIsNone(document["clicks"][0]["owner_net_guid"])
        self.assertIsNone(document["clicks"][0]["subject"])
        c = document["counts"]
        self.assertEqual(c["records whose owner is null"], 1)
        self.assertEqual(c["records whose owner is zero"], 0)

    def test_an_owner_that_is_no_body_and_an_actor_with_no_owner_are_counted(self):
        document = self.build(owner(1500, 4, 777), single(2000, 5, P1), single(2100, 6, P2, actor=OTHER),
                              actors={ABILITY: [SMOKE], OTHER: [SMOKE]})
        by_actor = {c["actor_net_guid"]: c for c in document["clicks"]}
        self.assertEqual((by_actor[ABILITY]["owner_net_guid"], by_actor[ABILITY]["subject"]), (777, None))
        c = document["counts"]
        self.assertEqual((c["records whose owner is not a player body"], c["records without an owner write"]),
                         (1, 1))

    def test_a_player_with_nothing_still_appears_with_zeros_and_the_unowned_row_is_listed_last(self):
        document = self.build(cursor(2000, 5, P1, actor=OTHER), actors={ABILITY: [SMOKE], OTHER: [SMOKE]})
        self.assertEqual([p["subject"] for p in document["players"]], ["subject-a", "subject-b", None])
        self.assertEqual(self.player(document, "subject-b")["cursor_samples"], 0)

    def test_a_row_before_the_first_round_and_an_actor_without_a_class_are_counted(self):
        document = self.build(cursor(500, 3, P1), actors={})
        sample = document["cursor_samples"][0]
        self.assertEqual((sample["round_number"], sample["ability"], sample["actor_class_path"]),
                         (None, None, None))
        c = document["counts"]
        self.assertEqual((c["records before the first round"], c["actors without an actors row"]), (1, 1))

    def test_a_null_word0_round_boundary_ends_the_previous_round(self):
        self.write([*self.base_rows(), cursor(1500, 5, P1), cursor(2500, 6, P2),
                    cursor(3500, 7, P3)], rounds=[(1000, 1), (2000, None), (3000, 2)])
        document = targeting.build(self.export)
        self.assertEqual([r["round_number"] for r in document["cursor_samples"]], [1, None, 2])

    def test_conflicting_class_paths_are_counted_and_never_guessed_in_either_order(self):
        for paths in ([SMOKE, SMOKE + "2"], [SMOKE + "2", SMOKE]):
            with self.subTest(paths=paths):
                document = self.build(cursor(2000, 5, P1), actors={ABILITY: paths})
                sample = document["cursor_samples"][0]
                self.assertEqual((sample["actor_class_path"], sample["ability"]), (None, None))
                c = document["counts"]
                self.assertEqual((c["actors with more than one class path"],
                                  c["actors without an actors row"]), (1, 0))

    def test_identical_duplicate_class_paths_are_not_a_conflict(self):
        document = self.build(cursor(2000, 5, P1), actors={ABILITY: [SMOKE, SMOKE]})
        sample = document["cursor_samples"][0]
        self.assertEqual((sample["actor_class_path"], sample["ability"]),
                         (SMOKE, "Ability_Smonk_E_MapTargetSmokeV2_C"))
        self.assertEqual(document["counts"]["actors with more than one class path"], 0)

    def test_a_present_actor_row_with_a_null_class_path_is_not_missing(self):
        present = self.build(cursor(2000, 5, P1), actors={ABILITY: [None], OTHER: [SMOKE]})
        missing = self.build(cursor(2000, 5, P1), actors={OTHER: [SMOKE]})
        self.assertEqual((present["counts"]["actors without an actors row"],
                          missing["counts"]["actors without an actors row"]), (0, 1))
        self.assertEqual((present["cursor_samples"][0]["actor_class_path"],
                          missing["cursor_samples"][0]["actor_class_path"]), (None, None))

    def test_a_packet_that_goes_backwards_is_counted(self):
        self.write(self.base_rows())
        rows = [*self.base_rows(), cursor(2000, 9, P1), cursor(2100, 5, P2)]
        pq.write_table(pa.Table.from_pylist(rows, schema=FIELD_SCHEMA), self.export / "fields.parquet")
        self.assertEqual(targeting.build(self.export)["counts"]["rows out of packet order"], 1)


class CliTests(TargetingFixture):
    def test_the_cli_writes_json_and_prints_every_count_including_zeros(self):
        self.write([*self.base_rows(), cursor(2000, 5, P1), *multi(2500, 9, [P1, P2])])
        out = self.root / "map_targeting.json"
        self.assert_json_counts(
            targeting, out,
            "1 cursor sample(s), 1 click event(s) (2 location(s))")

    def test_the_output_may_not_overwrite_its_inputs_or_its_source(self):
        self.write(self.base_rows())
        self.assert_output_aliases_refused(targeting, "fields.parquet", "manifest.json")

    def test_selected_clock_keys_and_values_cannot_alias_player_or_component_ids(self):
        self.write([dict(owner(1100, 4, A["pawn"]), channel_index=3),
                    dict(cursor(2000, 5, P1), channel_index=3)])
        self.assert_rejects_float_keys(targeting, *(("fields", k) for k in (
            "time_ms", "packet_id", "actor_net_guid", "object_net_guid", "channel_index", "value_i64")))
        for bad in (dict(owner(1100, 4, -1)), owner(1100, 4, 2**32),
                    dict(owner(1100, 4, A["pawn"]), value_bool=False),
                    dict(single(2000, 5, P1), value_f64=0.0),
                    dict(cursor(2000, 5, P1), object_net_guid=None),
                    dict(cursor(2000, 5, P1), object_net_guid=0),
                    dict(cursor(2000, 5, P1), value_i64=100)):
            with self.subTest(name=bad["field_name"]):
                self.write([bad])
                self.assert_export_refused(targeting.main, self.export, self.root / "out", prior=b"saved")

    def test_float_selected_actor_guids_are_refused(self):
        self.write([*self.base_rows(), cursor(2000, 5, P1)])
        self.assert_rejects_float_keys(targeting, ("actors", "actor_net_guid"))
