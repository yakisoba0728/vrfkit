"""Independently written input and inventory fixtures. All IDs are synthetic."""
import json
import struct
import unittest
from collections import Counter
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, read_parquet, run_cli
import extract_input_actions as tool
import extract_input_events as legacy
from input_event import decode
import inventory_slots as slots
from wire_bits import WireError
from wire_fixtures import BitWriter, FIELD_SCHEMA, conflicting_integer_overlays, field_row, packed

BUILD = "++Ares-Core+release-13.11"
EARLY = "++Ares-Core+release-13.05"
STATE = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"


def window(tag, bits, trailer=0):
    body = BitWriter().write(tag, 4).extend(bits)
    data, n = body.to_bytes()
    return packed(n) + data + bytes([trailer])


def timed(code, pressed, seconds):
    f = struct.pack("<f", seconds)
    return window(0, BitWriter().write(pressed, 1).write(code, 4).raw(f, 32))


def select(slot, index=0, *, early=False):
    slot_bits = 7 if early else 8
    return window(1, BitWriter().write(1, 1).write(slot, slot_bits).write(index, 10 - slot_bits))


def item(tag, guid, trailer=0):
    return window(tag, BitWriter().packed(guid), trailer)


def read(raw):
    return decode(raw, len(raw) * 8, BUILD)


class PayloadTests(unittest.TestCase):
    def test_reference_overlays_must_be_integers_even_when_numerically_equal(self):
        for guid, alias in ((0, False), (1, True), (256, 256.0)):
            raw = packed(guid)
            with self.subTest(alias=alias):
                self.assertEqual(slots.reference(raw, len(raw) * 8, guid), guid)
                with self.assertRaisesRegex(WireError, "reference_disagreement"):
                    slots.reference(raw, len(raw) * 8, alias)
                row = {"raw_bits": raw, "bit_count": len(raw) * 8, "value_i64": guid}
                self.assertEqual(slots.row_reference(row), guid)
                self.assertEqual(slots.row_reference(dict(row, value_i64=None)), guid)
                with self.assertRaisesRegex(WireError, "reference_disagreement"):
                    slots.row_reference(dict(row, value_i64=alias))

    def test_sequence_steps_are_button_changes_at_the_same_time(self):
        words = []
        for code in range(15):
            raw = timed(code, False, 12.75)
            n, tag, flag, _, combined = legacy.decode_window(raw, 64)
            self.assertEqual((n, tag, flag), (41, 0, 0))
            words.append(combined)
            result = read(raw)
            self.assertEqual(result["code"], code)
            self.assertEqual(result["movement_time_seconds"], 12.75)
            self.assertFalse(result["pressed"])
        self.assertEqual(words, list(range(words[0], words[0] + 15)))
        self.assertEqual(result["button_hint"], "crouch")
        self.assertEqual(read(timed(0, True, -1.0))["movement_time_seconds"], -1.0)
        self.assertIsNone(read(timed(4, False, 1.5))["button_hint"])

    def test_item_reference_consumes_the_legacy_fifth_bit(self):
        for tag, guid in ((4, 0), (4, 666), (4, 24000), (8, 666), (8, 24000)):
            raw = item(tag, guid)
            self.assertEqual(legacy.decode_window(raw, len(raw) * 8)[2], int(guid > 127))
            self.assertEqual(read(raw)["item_net_guid"], guid)
        self.assertTrue(read(item(4, 0, 1))["trailer"])
        self.assertFalse(read(item(4, 666))["trailer"])

    def test_slot_jump_and_interaction(self):
        self.assertEqual(read(select(13, 1)), dict(kind="slot_button", tag=1, bit_length=15,
                                                  pressed=True, slot=13, item_index=1))
        for state in (0, 1):
            self.assertEqual(read(window(3, BitWriter().write(state, 2)))["pressed"], bool(state))
            for code in (1, 254):
                result = read(window(10, BitWriter().write(code, 8).write(state, 1)))
                self.assertEqual((result["code"], result["pressed"]), (code, bool(state)))
        self.assertFalse(read(window(10, BitWriter().write(255, 9)))["pressed"])

    def test_all_selection_words_and_both_edges_by_build(self):
        common = {i: (i, 0) for i in range(16)}
        early = common | {140: (12, 1), 268: (12, 2), 141: (13, 1), 269: (13, 2), 397: (13, 3)}
        shifted = common | {269: (13, 1), 525: (13, 2), 270: (14, 1), 526: (14, 2)}
        shifted_1311 = shifted | {782: (14, 3)}
        for versions, expected in ((("12.08", "12.09", "13.01", "13.02", "13.04", "13.05", "13.06"), early),
                                   (("13.10",), shifted),
                                   (("13.11",), shifted_1311),
                                   (("12.10", "12.11", "13.00", "13.08", "13.09", "china-13.11"), common)):
            for version in versions:
                for edge in (0, 1):
                    accepted = {}
                    for word in range(1024):
                        raw = struct.pack("<I", 30 | (1 << 8) | (edge << 12) | (word << 13))
                        try:
                            value = decode(raw, 32, "++Ares-Core+release-" + version)
                        except WireError as exc:
                            self.assertEqual(str(exc), "slot_range")
                        else:
                            self.assertIs(value["pressed"], bool(edge))
                            accepted[word] = value["slot"], value["item_index"]
                    self.assertEqual(accepted, expected, (version, edge))

    def test_bad_length_tag_timing_reference_and_variant_fail_closed(self):
        for raw in (b"", b"\x83\0\0", window(2, BitWriter().write(0, 2)),
                    window(3, BitWriter().write(2, 2)), window(3, BitWriter().write(1, 1)),
                    window(10, BitWriter().write(511, 9)), window(10, BitWriter().write(0, 9)),
                    timed(0, True, -0.5), timed(0, True, float("nan")), timed(15, False, 3.0),
                    item(4, 667), item(4, 200, 2), item(8, 0), item(8, 666, 1),
                    window(4, BitWriter().write(1, 8).write(0, 8)),
                    window(4, BitWriter().packed(666).write(0, 8)),
                    select(16), select(13, 3), select(0, 1)):
            with self.subTest(length=len(raw)), self.assertRaises(WireError):
                read(raw)

    def test_prefix_padding_and_short_windows_are_rejected(self):
        for raw in (timed(0, True, 22.75), select(0), window(3, BitWriter().write(1, 2)),
                    item(4, 888, 1), item(8, 34000), window(10, BitWriter().write(510, 9))):
            width = len(raw) * 8
            read(raw)
            for n in range(width):
                with self.assertRaises(WireError):
                    decode(raw[:(n + 7) // 8], n, BUILD)
            for bit in [0, *range(8 + (raw[0] >> 1), width - 8)]:
                bad = bytearray(raw)
                bad[bit // 8] ^= 1 << (bit % 8)
                with self.assertRaises(WireError):
                    read(bytes(bad))
            with self.assertRaises(WireError):
                read(raw + b"\0")


def row(group, name, handle, checksum, raw, actor=20, obj=None, typed=None):
    return field_row(time_ms=100, packet_id=10, channel_index=3, actor_net_guid=actor,
                     object_net_guid=obj, group_path=group, field_name=name, handle=handle,
                     compatible_checksum=checksum, bit_count=len(raw) * 8, raw_bits=raw, value_i64=typed)


def call(raw, pid=256):
    return [
        row(tool.CONTROLLER, legacy.PLAYER_ID, 0, 2396673102, struct.pack("<i", pid), typed=pid),
        row(tool.CONTROLLER, legacy.EVENT_DATA, 0, 2690731358, raw),
    ]


def state(actor=72, pawn=802):
    return [row(STATE, "PlayerId", 14, 2396673102, struct.pack("<i", 256), actor),
            row(STATE, "SpawnedCharacter", 198, 1413303948, packed(pawn), actor, typed=pawn)]


def generate(root, rows, build=BUILD, checksum=2690731358):
    export = root / "source"
    export.mkdir()
    args = [dict(handle=0, name="PlayerID", compatible_checksum=2396673102),
            dict(handle=1, name="InputEventData", compatible_checksum=checksum)]
    rpc = [dict(handle=0, name=legacy.RPC, compatible_checksum=1158893449)]
    groups = [dict(path=tool.CONTROLLER, fields=rpc), dict(path=tool.ARGUMENTS, fields=args)]
    (export / "manifest.json").write_text(json.dumps(dict(replay_build=build, net_field_export_groups=groups)),
                                          encoding="utf-8")
    pq.write_table(pa.Table.from_pylist(rows, schema=FIELD_SCHEMA), export / "fields.parquet")
    actors = [dict(event="open", actor_net_guid=666, class_path="ExampleItem"),
              dict(event="open", actor_net_guid=256, class_path="Unrelated")]
    pq.write_table(pa.Table.from_pylist(actors), export / "actors.parquet")
    return export


def actions(out):
    return [json.loads(line) for line in (out / "actions.ndjson").read_text(encoding="utf-8").splitlines()]


class ExtractionTests(TempDirTestCase):
    def test_selected_window_requires_binary_data(self):
        self.assert_rejects_nonbinary_window(tool.extract, generate(self.tmp(), call(item(8, 666))))

    def test_decode_failure_closes_the_input_reader(self):
        src = generate(self.tmp(), [*state(), *call(item(8, 666))])
        with mock.patch.object(tool, "_record", side_effect=TypeError("bad row")):
            with self.assert_parquet_error(TypeError, "bad row"):
                tool.extract(src, self.tmp() / "report")

    def test_failed_action_write_closes_the_reader(self):
        pair = call(item(8, 666))
        src = generate(self.tmp(), [*state(), *pair, *pair])
        with self.assert_failed_write_closes_readers(tool, "actions.ndjson") as out:
            tool.extract(src, out)

    def test_same_packet_and_repeated_item_references_stay_distinct(self):
        root = self.tmp()
        pair = call(item(8, 666))
        rows = [*state(), *pair, *pair, *call(timed(6, True, 1.0))]
        src = generate(root, rows)
        out = root / "result"
        doc = tool.extract(src, out)
        self.assertEqual(doc["input_sha256_before"], doc["input_sha256_after"])
        self.assertEqual(doc["counts"]["resolved_characters"], 3)
        self.assertEqual(doc["tags"]["8"], 2)
        first, second, third = actions(out)
        self.assertEqual(first["input"]["item_class"], "ExampleItem")
        self.assertEqual(first["input"], second["input"])
        self.assertEqual([r["data_parameter"]["physical_row_ordinal"] for r in actions(out)], [3, 5, 7])
        self.assertEqual(third["input"]["button_hint"], "drop")
        self.assertEqual(third["association"], dict(status="mapped", state_net_guid=72,
                         character_net_guid=802, state_id_row_ordinal=0, spawn_row_ordinal=1))
        with self.assertRaisesRegex(ValueError, "already exists"):
            tool.extract(src, out)

    def test_associations_use_only_preceding_unambiguous_states(self):
        root = self.tmp()
        pair = call(select(0))
        rows = [*pair, *state(), *pair, state(pawn=0)[1], *pair, state(pawn=804)[1], *pair,
                *state(actor=74), *pair]
        doc = tool.extract(generate(root, rows), root / "result")
        self.assertEqual(doc["counts"]["unresolved_characters"], 3)
        self.assertEqual([r["association"]["status"] for r in actions(root / "result")],
                         ["unknown_player_id", "mapped", "cleared", "mapped", "ambiguous_player_id"])
        self.assertEqual(actions(root / "result")[3]["association"]["character_net_guid"], 804)

    def test_associations_cannot_use_later_timestamps_even_with_a_lower_physical_ordinal(self):
        binding = row(slots.INVENTORY, "ItemSlots", 2, 3092365079, packed(900), 802, 810)
        value = row(slots.SINGLE, "Contents", 0, 914122246, packed(666), 802, 900)
        for key, n in (("time_ms", 101), ("packet_id", 12)):
            for i in range(4):
                with self.subTest(column=key, row=i):
                    root = self.tmp()
                    rows = [*state(), dict(binding), dict(value), *call(select(0))]
                    rows[i][key] = n
                    tool.extract(generate(root, rows), root / "result")
                    action, = actions(root / "result")
                    self.assertEqual(action["status"], "decoded")
                    self.assertNotIn("item_net_guid", action["slot_observation"] or {})
                    if i < 2:
                        self.assertNotEqual(action["association"]["status"], "mapped")

    def test_a_state_on_another_object_never_supplies_a_character(self):
        for key, bad in (("object_net_guid", 710), ("time_ms", None), ("actor_net_guid", 0)):
            with self.subTest(column=key):
                root = self.tmp()
                rows = [dict(write, **{key: bad}) for write in state()]
                result = tool.extract(generate(root, [*rows, *call(select(0))]), root / "result")
                self.assertEqual(result["counts"]["resolved_characters"], 0)
                self.assertEqual(result["counts"]["invalid_state_rows"], 2)

    def test_damaged_state_and_inventory_do_not_reuse_previous_values(self):
        root = self.tmp()
        binding = row(slots.INVENTORY, "ItemSlots", 2, 3092365079, packed(900), 802, 810)
        value = row(slots.SINGLE, "Contents", 0, 914122246, packed(666), 802, 900)
        pair = call(select(0))
        rows = [*state(), binding, value, *pair, dict(value, value_i64=668), *pair,
                value, dict(binding, compatible_checksum=1), *pair,
                dict(state()[1], raw_bits=None), *pair]
        result = tool.extract(generate(root, rows), root / "result")
        self.assertEqual(result["counts"]["invalid_state_rows"], 1)
        self.assertEqual(result["counts"]["invalid_inventory_rows"], 2)
        r = actions(root / "result")
        self.assertEqual(r[0]["slot_observation"]["item_class"], "ExampleItem")
        self.assertEqual(r[1]["slot_observation"]["status"], "unknown_contents")
        self.assertEqual(r[2]["slot_observation"]["status"], "unknown_slot")
        self.assertIsNone(r[3]["slot_observation"])

    def test_multi_item_selection_uses_the_observed_slot_and_index(self):
        root = self.tmp()
        binding = row(slots.INVENTORY, "ItemSlots", 15, 1245407178, packed(900), 802, 810)
        raw = packed(2, 1, 3, 16, 660, 0, 2, 3, 16, 666, 0, 0)
        value = row(slots.MULTI, "MultiContents", 1, 3216223256, raw, 802, 900)
        rows = [*state(), binding, value, *call(select(13, 1)), *call(select(13, 2)),
                dict(value, value_i64=666), *call(select(13, 1))]
        doc = tool.extract(generate(root, rows), root / "result")
        first, second, conflicting = actions(root / "result")
        self.assertEqual(first["slot_observation"]["item_net_guid"], 666)
        self.assertEqual(second["slot_observation"]["status"], "index_unavailable")
        self.assertEqual(conflicting["slot_observation"]["status"], "unknown_contents")
        self.assertEqual(doc["counts"]["invalid_inventory_rows"], 1)

    def test_identical_selection_bits_choose_different_items_after_the_slot_shift(self):
        binding = row(slots.INVENTORY, "ItemSlots", 15, 1245407178, packed(900), 802, 810)
        raw = packed(3, 1, 3, 16, 660, 0, 2, 3, 16, 662, 0, 3, 3, 16, 664, 0, 0)
        contents = row(slots.MULTI, "MultiContents", 1, 3216223256, raw, 802, 900)
        choice = select(13, 2, early=True)
        self.assertEqual(choice, select(13, 1))
        for branch, index, expected in ((EARLY, 2, 664), (BUILD, 1, 662)):
            with self.subTest(branch=branch):
                root = self.tmp()
                src = generate(root, [*state(), binding, contents, *call(choice)], build=branch)
                tool.extract(src, root / "result")
                record, = actions(root / "result")
                self.assertEqual(record["input"]["item_index"], index)
                self.assertEqual(record["slot_observation"]["item_net_guid"], expected)
                self.assertEqual(record["data_parameter"]["raw_bits_hex"], choice.hex())

    def test_nonzero_selection_requires_a_measured_layout_and_clean_intervening_bits(self):
        for branch, choice in ((BUILD, select(13, 1, early=True)), (BUILD, select(12, 1)),
                               (EARLY, select(13, 2)), (EARLY, select(14, 1, early=True)),
                               ("++Ares-Core+release-13.09", select(13, 1)),
                               ("++Ares-Core+release-china-13.11", select(14, 1))):
            with self.subTest(branch=branch):
                root = self.tmp()
                src = generate(root, [*state(), *call(choice)], build=branch)
                tool.extract(src, root / "result")
                record, = actions(root / "result")
                self.assertIsNone(record["input"])
                self.assertIsNone(record["slot_observation"])
                self.assertEqual(record["data_parameter"]["raw_bits_hex"], choice.hex())

    def test_sparse_replacement_preserves_the_unwritten_third_item_only_after_a_complete_write(self):
        def change(n, *refs):
            raw = packed(n)
            for i, guid in enumerate(refs):
                raw += packed(i + 1, 3, 16, guid, 0)
            return row(slots.MULTI, "MultiContents", 1, 3216223256, raw + packed(0), 802, 900)

        root = self.tmp()
        binding = row(slots.INVENTORY, "ItemSlots", 15, 1245407178, packed(900), 802, 810)
        update = change(3, 704, 706)
        rows = [*state(), binding, update, *call(select(13, 2)), change(3, 660, 662, 666), update,
                *call(select(13)), *call(select(13, 1)), *call(select(13, 2)),
                change(4, 750), update, *call(select(13, 2))]
        result = tool.extract(generate(root, rows), root / "out")
        first, a, b, c, last = [r["slot_observation"] for r in actions(root / "out")]
        self.assertEqual([first["status"], last["status"]], ["unknown_contents"] * 2)
        self.assertEqual(result["association_errors"], {"inventory_members": 3})
        self.assertEqual([(r["item_net_guid"], r["contents_row_ordinal"]) for r in (a, b, c)],
                         [(704, 7), (706, 7), (666, 6)])

    def test_first_item_replacement_of_two_or_three_keeps_each_unwritten_origin(self):
        def change(count, first, *refs):
            raw = packed(count)
            for i, guid in enumerate(refs, first):
                raw += packed(i + 1, 3, 16, guid, 0)
            return row(slots.MULTI, "MultiContents", 1, 3216223256, raw + packed(0), 802, 900)

        for size in (2, 3):
            root = self.tmp()
            binding = row(slots.INVENTORY, "ItemSlots", 15, 1245407178, packed(900), 802, 810)
            update = change(size, 0, 704)
            original = [660, 662, 666][:size]
            rows = [*state(), binding, update, *call(select(13)), change(size, 0, *original), update]
            for i in range(size):
                rows.extend(call(select(13, i)))
            rows.extend([change(size, 1, 750), *call(select(13))])
            result = tool.extract(generate(root, rows), root / "out")
            first, *current, last = [r["slot_observation"] for r in actions(root / "out")]
            self.assertEqual([first["status"], last["status"]], ["unknown_contents"] * 2)
            self.assertEqual([(r["item_net_guid"], r["contents_row_ordinal"]) for r in current],
                             [(704, 7), (662, 6), (666, 6)][:size])
            self.assertEqual(result["association_errors"], {"inventory_members": 2})

    def test_sparse_appends_preserve_item_origins_and_require_a_complete_prefix(self):
        root = self.tmp()
        binding = row(slots.INVENTORY, "ItemSlots", 15, 1245407178, packed(900), 802, 810)

        def change(n, *refs):
            raw = packed(n)
            for i, guid in enumerate(refs, n - len(refs)):
                raw += packed(i + 1, 3, 16, guid, 0)
            return row(slots.MULTI, "MultiContents", 1, 3216223256, raw + packed(0), 802, 900)

        primary, secondary = call(select(13)), call(select(13, 1))
        rows = [*state(), binding, change(1, 660), change(2, 666), *primary, *secondary,
                change(0), *primary, change(2, 666), *secondary, change(1, 668), *primary,
                change(3, 670), *primary]
        result = tool.extract(generate(root, rows), root / "out")
        a, b, empty, missing, reset, gap = [r["slot_observation"] for r in actions(root / "out")]
        self.assertEqual(result["association_errors"], {"inventory_members": 2})
        self.assertEqual((a["item_net_guid"], a["contents_row_ordinal"]), (660, 3))
        self.assertEqual((b["item_net_guid"], b["contents_row_ordinal"]), (666, 4))
        self.assertEqual(empty["status"], "index_unavailable")
        self.assertEqual(missing["status"], "unknown_contents")
        self.assertEqual(reset["item_net_guid"], 668)
        self.assertEqual(gap["status"], "unknown_contents")

    def test_invalid_build_declaration_and_metadata_keep_raw_windows(self):
        raw = item(8, 666)
        for change, options, reason in [
                ({}, {"build": "++Ares-Core+release-99.99"}, "unvalidated_build"),
                ({}, {"build": "++Ares-Core+release-12.10"}, "unvalidated_variant"),
                ({}, {"checksum": 0}, "rpc_declaration"),
                ({"handle": 2}, {}, "route_identity"),
                ({"compatible_checksum": 0}, {}, "route_identity"),
                ({"bit_count": len(raw) * 8 - 1}, {}, "input_width")]:
            root = self.tmp()
            p, d = call(raw)
            src = generate(root, [p, dict(d, **change)], **options)
            out = root / "result"
            status, stdout, _ = run_cli(tool.main, "--export-dir", src, "--out-dir", out, prog="actions")
            self.assertEqual((status, json.loads(stdout.splitlines()[0])["rejected"]), (1, 1))
            (record,) = actions(out)
            self.assertEqual(record["status"], reason)
            self.assertIsNone(record["input"])
            self.assertEqual(bytes.fromhex(record["data_parameter"]["raw_bits_hex"]), raw)

    def test_ambiguous_or_coercible_controller_declarations_do_not_authorize_a_decode(self):
        for defect in ("repeat_group", "repeat_handle", "boolean", "float"):
            root = self.tmp()
            src = generate(root, call(select(0)))
            path = src / "manifest.json"
            doc = json.loads(path.read_bytes())
            groups = doc["net_field_export_groups"]
            fields = groups[0]["fields"]
            if defect == "repeat_group":
                groups.append(groups[0])
            elif defect == "repeat_handle":
                fields.append(fields[0])
            elif defect == "boolean":
                fields[0]["handle"] = False
            else:
                fields[0]["compatible_checksum"] = 1158893449.0
            path.write_text(json.dumps(doc), encoding="utf-8")
            with self.subTest(defect=defect), self.assertRaises(ValueError):
                tool.extract(src, root / "result")
            self.assertFalse((root / "result").exists())

    def test_a_capture_cannot_use_the_same_guid_for_actor_and_subobject(self):
        root = self.tmp()
        rows = [dict(r, object_net_guid=r["actor_net_guid"]) for r in call(select(0))]
        self.assert_rejected_parameters(generate(root, rows), root / "result", 1)

    def test_item_classes_require_text_and_unsigned_actor_identifiers(self):
        for key, kind in (("actor_net_guid", pa.float64()), ("class_path", pa.binary()), ("event", pa.binary())):
            with self.subTest(key=key):
                root = self.tmp()
                src = generate(root, call(item(8, 666)))
                path = src / "actors.parquet"
                table = read_parquet(path)
                table = table.set_column(table.schema.get_field_index(key), key, table[key].cast(kind))
                pq.write_table(table, path)
                with self.assertRaisesRegex(ValueError, key):
                    tool.extract(src, root / "result")
                self.assertFalse((root / "result").exists())

    def test_identical_missing_coordinates_cannot_establish_a_call(self):
        root = self.tmp()
        coords = ("time_ms", "packet_id", "actor_net_guid", "channel_index")
        rows = [dict(r, **{key: None}) for key in coords for r in call(select(0))]
        self.assert_rejected_parameters(generate(root, rows), root / "result", len(coords))

    def test_typed_identifiers_never_coerce_to_controller_coordinates(self):
        for column in ("time_ms", "packet_id", "channel_index", "actor_net_guid", "handle", "compatible_checksum"):
            root = self.tmp()
            src = generate(root, call(select(0)))
            path = src / "fields.parquet"
            table = read_parquet(path)
            table = table.set_column(table.schema.get_field_index(column), column, table[column].cast(pa.float64()))
            pq.write_table(table, path)
            with self.subTest(column=column):
                self.assert_rejected_parameters(src, root / "result", 1)

    def test_signed_player_ids_and_window_error_order(self):
        p, d = call(select(0), pid=-(1 << 31))
        bad = dict(p, compatible_checksum=0)
        root = self.tmp()
        rows = [p, d, bad, d, dict(bad, raw_bits=b""), d, dict(p, bit_count=31), d]
        tool.extract(generate(root, rows), root / "result")
        records = list(actions(root / "result"))
        self.assertEqual(records[0]["player_id"], -(1 << 31))
        self.assertEqual([r["status"] for r in records], [
            "decoded", "player_id_identity", "invalid_window", "player_id_identity"])

    def test_field_mask_handles_nulls_unknowns_and_dictionary_slices(self):
        known = [tool.PLAYER_ID, tool.EVENT_DATA, "PlayerId", "SpawnedCharacter",
                 "ItemSlots", "Contents", "MultiContents"]
        values = pa.array([*known, None, "Unrelated"])
        indexed = pa.DictionaryArray.from_arrays(
            pa.array([0, 1, None, 2, 3, 4, 5, 6, 7, 8], type=pa.int8()),
            pa.array([*known, None, "Unrelated"]))
        for column in (values, indexed):
            for part in (column, column.slice(1), column.slice(2, 5)):
                batch = pa.record_batch([part], names=["field_name"])
                self.assertEqual([bool(v) for v in tool._mask(batch).to_pylist()],
                                 [value in known for value in part.to_pylist()])

    def test_null_field_names_are_skipped_and_unknown_state_handles_rejected(self):
        root = self.tmp()
        rows = [dict(state()[0], handle=15), dict(state()[1], handle=199),
                dict(state()[0], field_name=None), *call(select(0))]
        doc = tool.extract(generate(root, rows), root / "result")
        self.assertEqual(doc["association_errors"], {"state_id_handle": 1, "spawn_identity": 1})
        self.assertEqual((doc["counts"]["state_rows"], doc["counts"]["invalid_state_rows"],
                          doc["counts"]["decoded"]), (2, 2, 1))

    def test_intervening_rows_and_coordinate_changes_break_pairs(self):
        root = self.tmp()
        p, d = call(timed(1, False, 2.0))
        gap = dict(p, field_name="Unrelated")
        rows = [p, gap, d, p, dict(d, packet_id=11), dict(p, object_net_guid=99), d,
                dict(p, value_i64=99), d, *call(select(1))]
        doc = tool.extract(generate(root, rows), root / "result")
        self.assertEqual(doc["rejection_reasons"], {"missing_player_id": 3, "missing_data": 3,
                                                   "player_id_disagreement": 1})
        self.assertEqual(doc["counts"]["parameter_rows"], 10)
        self.assertEqual(doc["counts"]["decoded"], 1)
        records = actions(root / "result")
        self.assertEqual(sum(r["player_parameter"] is not None for r in records), 5)
        self.assertEqual(sum(r["data_parameter"] is not None for r in records), 5)

    def assert_rejected_parameters(self, export, out, count):
        doc = tool.extract(export, out)
        records = actions(out)
        self.assertEqual((doc["counts"]["decoded"], doc["counts"]["rejected"]), (0, count))
        self.assertEqual(len(records), count)
        for record in records:
            self.assertIn(record["status"], doc["rejection_reasons"])
            self.assertIsNone(record["player_id"])
            self.assertIsNone(record["input"])
            self.assertTrue(record["player_parameter"]["raw_bits_hex"])
            self.assertTrue(record["data_parameter"]["raw_bits_hex"])

    def test_only_player_id_can_have_a_typed_integer(self):
        root = self.tmp()
        p, d = call(select(0))
        pairs = [(row, d) for row in conflicting_integer_overlays(p)]
        pairs.extend([(p, dict(d, value_i64=0)), (p, dict(d, value_bool=False))])
        rows = [r for pair in pairs for r in pair]
        self.assert_rejected_parameters(generate(root, rows), root / "result", len(pairs))

    def test_wrong_value_i64_types_make_player_id_unusable(self):
        for pid, kind in ((256, pa.float64()), (1, pa.bool_()), (0, pa.bool_())):
            with self.subTest(pid=pid, kind=kind):
                root = self.tmp()
                export = generate(root, call(select(0), pid=pid))
                path = export / "fields.parquet"
                table = read_parquet(path)
                index = table.schema.get_field_index("value_i64")
                pq.write_table(table.set_column(index, "value_i64", table["value_i64"].cast(kind)), path)
                self.assert_rejected_parameters(export, root / "result", 1)

    def test_conflicts_invalidate_preceding_state_and_inventory(self):
        root = self.tmp()
        binding = row(slots.INVENTORY, "ItemSlots", 2, 3092365079, packed(900), 802, 810)
        value = row(slots.SINGLE, "Contents", 0, 914122246, packed(666), 802, 900)
        pair = call(select(0))
        pid, spawn = state()
        rows = [pid, spawn, binding, value, *pair, dict(value, value_f64=0.), *pair,
                value, dict(binding, value_str=""), *pair, dict(spawn, value_bool=False), *pair,
                dict(pid, value_bool=True), *pair]
        doc = tool.extract(generate(root, rows), root / "result")
        a, b, c, d, e = actions(root / "result")
        self.assertEqual(a["slot_observation"]["item_class"], "ExampleItem")
        self.assertEqual(b["slot_observation"]["status"], "unknown_contents")
        self.assertEqual(c["slot_observation"]["status"], "unknown_slot")
        self.assertEqual(d["association"]["status"], "no_character_observed")
        self.assertEqual(e["association"]["status"], "unknown_player_id")
        self.assertEqual((doc["counts"]["invalid_inventory_rows"], doc["counts"]["invalid_state_rows"]), (2, 2))
        self.assertEqual(sum(doc["association_errors"].values()), 4)

    def test_legacy_exports_still_check_each_present_value_column(self):
        root = self.tmp()
        player, data = call(select(0))
        player["value_str"] = "256"
        export = generate(root, [*state(), player, data])
        path = export / "fields.parquet"
        partial = read_parquet(path).drop(["value_bool", "value_f64"])
        pq.write_table(partial.drop(["value_str"]), path)
        doc = tool.extract(export, root / "result")
        record, = actions(root / "result")
        self.assertEqual((record["status"], record["player_id"]), ("decoded", 256))
        self.assertEqual(record["association"]["status"], "mapped")
        self.assertEqual((doc["rejection_reasons"], doc["association_errors"]), ({}, {}))
        pq.write_table(partial, path)
        self.assert_rejected_parameters(export, root / "partial", 1)

    def test_shared_and_overflow_scans_keep_a_partial_legacy_conflict(self):
        player, data = call(select(0))
        rows = [player, data, dict(player, value_str=""), data]
        export = generate(self.tmp(), rows)
        path = export / "fields.parquet"
        pq.write_table(read_parquet(path).drop(["value_bool", "value_f64"]), path)
        manifest = json.loads((export / "manifest.json").read_bytes())
        for budget in (4096, 0):
            with self.subTest(budget=budget), mock.patch.object(tool, "PENDING_LIMIT", budget):
                pending = tool.pending_rows()
                list(tool.iter_selected(path, ["field_name"], tool._mask, collect=[pending]))
                self.assertEqual(pending.overflow, budget == 0)
                records = tool.observations(export, manifest, Counter(), Counter(), collected=pending)
                self.assertEqual([r["status"] for r in records], ["decoded", "player_id_disagreement"])

    def test_join_tally_keeps_rejected_and_unrequested_calls_in_the_denominator(self):
        jump = window(3, BitWriter().write(1, 2))
        p, d = call(select(0))
        rows = [*state(), *call(jump), p, d, dict(p, value_i64=25), d, p, field_row(field_name="gap"), d]
        src = generate(self.tmp(), rows)
        manifest = json.loads((src / "manifest.json").read_bytes())
        counts = Counter()
        selected = list(tool.observations(src, manifest, counts, Counter(), want=lambda v: v["tag"] == 3))
        self.assertEqual(counts["calls"], 5)
        self.assertEqual([r["status"] for r in selected],
                         ["decoded", "player_id_disagreement", "missing_data", "missing_player_id"])

    def test_input_join_selects_accepted_calls_only_after_validating_every_window(self):
        raw = window(3, BitWriter().write(1, 2))
        p, d = call(select(0))
        rows = [*state(), *call(raw), p, d, dict(p, value_i64=25), d,
                p, dict(d, bit_count=1), p, field_row(field_name="gap"), d, *call(raw)]
        src = generate(self.tmp(), rows)
        manifest = json.loads((src / "manifest.json").read_bytes())
        all_records = list(tool.observations(src, manifest, Counter(), Counter()))
        want = lambda value: value["tag"] == 3 and value["pressed"]
        records, errors, fields = tool.following_fields(
            src, manifest, ["field_name"], tool._mask, want, list)
        self.assertEqual(errors, {})
        self.assertEqual([r["status"] for r in records], [
            "decoded", "player_id_disagreement", "input_width", "missing_data", "missing_player_id", "decoded"])
        self.assertEqual(records, [r for r in all_records if not r["input"] or want(r["input"])])
        self.assertEqual([i for i, _ in fields], [i for i, r in enumerate(rows) if r["field_name"] != "gap"])

    def test_malformed_manifest_is_rejected(self):
        self.assert_rejects_bad_manifest(tool.extract, generate(self.tmp(), []))


def release_list(extended, shifted, *, jump=True, code255=True):
    # Only the repeated core is required in the timed portion.
    entries = [timed(k, False, 8.75) for k in range(15) if k not in (2, 6)]
    slots = list(range(16)) if extended else [0, 1, 4, 5, 8, 9, 10, 14 if shifted else 13]
    if extended and shifted:
        slots.append(0)
    entries.extend(window(1, BitWriter().write(0, 1).write(s, 7).write(0, 3)) for s in slots)
    if extended and jump:
        entries.append(window(3, BitWriter().write(0, 2)))
    if code255:
        entries.append(window(10, BitWriter().write(255, 9)))
    return entries


def ordered_calls(entries):
    return [dict(row, packet_id=100 + i) for i, raw in enumerate(entries) for row in call(raw)]


class ReleaseTests(TempDirTestCase):
    def report(self, events, *, shifted=True, edits=None):
        rows = ordered_calls(events)
        if edits:
            edits(rows)
        root = self.tmp()
        build = BUILD if shifted else "++Ares-Core+release-13.08"
        export = generate(root, rows, build)
        directory = root / "report"
        receipt = tool.extract(export, directory)
        batches = [json.loads(s) for s in (directory / "release_batches.ndjson").read_text(encoding="utf-8").splitlines()]
        records = actions(directory)
        self.assertEqual([r["data_parameter"]["raw_bits_hex"] for r in records],
                         [v.hex() for v in events])
        self.assertEqual(receipt["counts"]["calls"], len(events))
        self.assertEqual(receipt["release_counts"]["batches"], len(batches))
        return batches, records

    def test_adjacent_batches_keep_every_window_and_mark_repeated_slot_zero(self):
        for shifted in (False, True):
            for jump in (False, True):
                with self.subTest(shifted=shifted, jump=jump):
                    a = release_list(False, shifted, code255=False)
                    b = release_list(True, shifted, jump=jump)
                    events = [timed(0, True, 8.0), *a, *b, select(3)]
                    (compact, extended), records = self.report(events, shifted=shifted)
                    self.assertEqual((compact["family"], compact["first_action_index"]), ("compact", 1))
                    self.assertEqual(compact["action_count"], len(a))
                    self.assertEqual(compact["slots"][-1], 14 if shifted else 13)
                    self.assertEqual(compact["timed_codes"], [k for k in range(15) if k not in (2, 6)])
                    self.assertFalse(compact["interaction_release"])
                    self.assertEqual(extended["family"], "extended")
                    self.assertEqual(extended["action_count"], len(b))
                    self.assertEqual(extended["first_player_row_ordinal"], (len(a) + 1) * 2)
                    self.assertEqual(extended["last_data_row_ordinal"], (len(events) - 1) * 2 - 1)
                    self.assertEqual(extended["slots"], list(range(16)) + ([0] if shifted else []))
                    self.assertEqual(extended["trailing_slot_zero"], shifted)
                    self.assertEqual(extended["jump_release"], jump)
                    self.assertTrue(extended["interaction_release"])
                    self.assertEqual([r.get("release_batch_index") for r in records],
                                     [None, *([0] * len(a)), *([1] * len(b)), None])
                    self.assertEqual(sum(bool(r.get("trailing_slot_zero")) for r in records), int(shifted))

    def test_wrong_branch_boundary_and_ambiguous_suffix_are_not_inferred(self):
        entries = release_list(True, True)
        short = release_list(False, True, code255=False)
        for data, shifted in ((entries, False), (release_list(True, False), True),
                              (entries[:-1], True), (short, False), (short[:-1], True),
                              ([timed(k, False, 8.75) for k in range(15)], True)):
            with self.subTest(size=len(data), shifted=shifted):
                self.assertEqual(self.report(data, shifted=shifted)[0], [])
        (compact,), _ = self.report(release_list(False, True))
        self.assertTrue(compact["interaction_release"])

    def test_mutating_a_mandatory_release_breaks_the_group(self):
        entries = release_list(True, True)
        for code in (4, 5, 7, 8, 9, 10, 11, 12, 13):
            missing = entries.copy()
            missing.remove(timed(code, False, 8.75))
            self.assertEqual(self.report(missing)[0], [])
        for raw in (timed(8, False, 8.5), timed(8, True, 8.75), timed(7, False, 8.75),
                    select(0), window(1, BitWriter().write(0, 1).write(14, 8).write(1, 2))):
            data = entries.copy()
            data[data.index(timed(8, False, 8.75))] = raw
            self.assertEqual(self.report(data)[0], [])

    def test_coordinates_player_and_physical_gaps_are_checked(self):
        entries = release_list(False, False)
        k = entries.index(timed(9, False, 8.75)) * 2

        def different_player(rows):
            rows[k].update(raw_bits=struct.pack("<i", 300), value_i64=300)

        def change(**values):
            def apply(rows):
                rows[k].update(values)
                rows[k + 1].update(values)
            return apply

        def gap(rows):
            rows.insert(k, {**rows[k], "field_name": "Unrelated"})

        for edit in (different_player, gap, change(channel_index=9), change(actor_net_guid=2),
                     change(packet_id=1000), change(time_ms=99)):
            self.assertEqual(self.report(entries, shifted=False, edits=edit)[0], [])

    def test_incomplete_capture_coordinates_cannot_confirm_a_batch(self):
        events = release_list(False, True)
        for field in ("time_ms", "packet_id", "actor_net_guid", "channel_index"):
            def remove_coordinate(rows):
                for row_ in rows:
                    row_[field] = None
            with self.subTest(field=field):
                self.assertEqual(self.report(events, edits=remove_coordinate)[0], [])
