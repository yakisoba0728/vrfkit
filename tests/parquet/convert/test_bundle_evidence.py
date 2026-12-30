"""Loss accounting for nested properties, wire blobs and typed array pairs."""
from __future__ import annotations

import unittest

import pyarrow as pa

from tests.support.evidence import delta, field, packed, ref, schema
from tests.support.firing import tags
from tests.support.valplay import rpc
from vrfkit_tools.convert.valplay import Tally
from vrfkit_tools.parquet import bundle_packets as packets, bundle_payloads as payloads, bundle_shots as shots
from vrfkit_tools.wire import InputError


def fields(records):
    batch = pa.RecordBatch.from_pylist(records, schema=schema("fields"))
    return packets.load_fields([batch], {})


class GroupEvidence(unittest.TestCase):
    def test_array_restart_moves_children_to_the_second_call(self):
        data = fields([rpc("List[0].Count", 4), rpc("List", bits=(b"\1", 8)),
                       rpc("List[0].Count", 7), rpc("List", bits=(b"\2", 8))])
        _, groups, _ = packets.group_rows(data)
        self.assertEqual([groups.rows_of(i) for i in range(len(groups))], [[0, 1], [2, 3]])

    def test_bare_call_parameters_are_keyed_by_declaration(self):
        data = fields([rpc("A", 1), rpc("A", 2, crc=300), rpc("B", 3)])
        _, groups, _ = packets.group_rows(data)
        self.assertEqual(len(groups), 1)
        _, groups, _ = packets.group_rows(data, {("Notify.B", 202)})
        self.assertEqual(len(groups), 2)
        self.assertEqual(groups.rows_of(0), [0, 1])

    def test_ordinary_and_structured_call_losses_agree(self):
        plain = [rpc("Maybe"), rpc("A", 0), rpc("B", False), rpc("A", 2, crc=99),
                 rpc("Raw", bits=(b"\x01", 1))]
        for tail in ([], [rpc("Other", 3, value_bool=True)], [rpc("Nested[0].Item", 2)],
                     [dict(rpc("NoName"), field_name=None)]):
            data = fields(plain + tail)
            indices = list(range(data.n_rows))
            reference, observed = Tally(), Tally()
            self.assertEqual(payloads.rpc_events(data, indices, None, observed),
                             payloads._structured_rpc(data, indices, None, reference))
            self.assertEqual(reference, observed)
            self.assertEqual(observed["empty_rpc_parameters"], 1)
            self.assertEqual(observed["rpc_param_collisions"], 1)

    def test_sliced_dictionary_strings_and_nullable_bit_counts_agree_with_plain_rows(self):
        for nullable in (False, True):
            rows = [dict(rpc("Text", value), bit_count=None if nullable and i % 4 == 0 else i + 1)
                    for i, value in enumerate(("a", "", None, "b", "a") * 25)]
            batch = pa.RecordBatch.from_pylist(rows, schema=schema("fields"))
            index = batch.schema.get_field_index("value_str")
            parts = []
            for begin, length in ((1, 92), (93, 32)):
                piece = batch.slice(begin, length)
                columns = list(piece.columns)
                columns[index] = columns[index].dictionary_encode()
                parts.append(pa.RecordBatch.from_arrays(columns, names=batch.schema.names))
            with self.subTest(nullable=nullable):
                self.assertEqual(packets.load_fields(parts, {}), fields(rows[1:]))

    def test_null_dictionary_word_still_uses_the_raw_blob(self):
        batch = pa.RecordBatch.from_pylist([rpc("Raw", bits=(b"\x01", 1))], schema=schema("fields"))
        text = pa.DictionaryArray.from_arrays(pa.array([0]), pa.array([None], pa.string()))
        column = batch.schema.get_field_index("value_str")
        arrays = list(batch.columns)
        arrays[column] = text
        batch = pa.RecordBatch.from_arrays(arrays, names=batch.schema.names)
        data = packets.load_fields([batch], {})
        self.assertEqual(payloads.rpc_events(data, [0], None, Tally()),
                         (None, "Notify", {"Raw": {"BitCount": 1, "Data": "AQ=="}}))

    def test_projection_priority_and_collisions(self):
        rows = [field("bFlag", 10, 4, 17, value_bool=False), field("Flag", 10, 4, 20),
                field("Slot[2].Thing", 10, 4, True), field("Slot[2].Index", 10, 4, 12),
                field("Range[2]", 10, 4, 42), field("Missed[abc]", 10, 4, 7),
                field("x.y", 10, 4, 3), field("x", 10, 4, "value")]
        tally = Tally()
        result = payloads.property_payload(fields(rows), range(len(rows)), tally, "/Test")
        self.assertEqual(result["Flag"], 20)
        self.assertEqual(result["Slot"], [dict(Index=12, Thing=True)])
        self.assertEqual(result["Range"], [None, None, 42])
        self.assertEqual(result["x"], "value")
        for label in ("multi_typed_rows", "property_key_collisions", "payload_shape_conflicts", "unparsable_path_segments"):
            self.assertEqual(tally[label], 1)

    def test_combat_report_naming(self):
        group = "/Script/ShooterGame.CombatReportComponent"
        name = "Rounds[2].Reports[1].Interaction"
        data = dict(net_field_export_groups=[dict(path=group, fields=[dict(name="DamageRecieved", handle=7)])])
        labels = payloads.declared_names(data)
        identify = payloads.combat_report_leaf_name
        self.assertEqual(identify(group, name, 7, labels), "Rounds[2].Reports[1].DamageReceived")
        self.assertEqual(identify(group, name, 11, labels), "Rounds[2].Reports[1]._h11")
        self.assertEqual(identify(group, name, 11), "Rounds[2].Reports[1].Subject")
        path = "Rounds[2].RegionalDamageInteractions[1].bIsWallPen"
        self.assertEqual(identify(group, path, 72), "Rounds[2].Regions[1].IsWallPen")
        with self.assertRaises(InputError):
            payloads.declared_names(dict(net_field_export_groups=data["net_field_export_groups"] * 2))

    def test_required_blob_beats_projection(self):
        data = fields([field("RoundInfos", 10, 4, 99, bits=(b"\x01", 1)),
                       field("RoundInfos[0].Count", 10, 4, 0), field("Count", 10, 4, 0, bits=(b"\0", 1))])
        self.assertIsNone(data.raw_bits[2])
        result = payloads.property_payload(data, range(3), Tally(), "/Test")
        self.assertEqual(result["RoundInfos"], {"Data": "AQ==", "BitCount": 1, "TypeName": "TArray<FAresPlayerRoundInfo>"})
        with self.assertRaises(InputError):
            payloads.property_payload(fields([field("Bad[4096]", 10, 4, 0)]), [0], Tally(), "/Test")

    def test_effect_duplicates_and_independent_slots(self):
        trial = delta((0, [(7, ref(1)), (8, packed("f", 9)), (7, ref(5))]),
                      (1, [(7, ref(1)), (8, packed("f", 2))]),
                      (2, [(7, ref(1)), (8, packed("f", 3))]))
        tally = Tally()
        values = shots._decode_effect_blob(shots.EffectBlob(*trial), shots._EFFECT_FLOATS, {}, tally)
        self.assertEqual(values, {"1": 3.0})
        self.assertEqual(tally["effect_framing_deviations"], 1)
        self.assertEqual(tally["effect_duplicate_tags"], 1)
        self.assertEqual(tally["effect_half_read_pairs"], 1)

    def test_each_prefix_of_a_complete_vector_is_bounded(self):
        data, n = tags(11, [(4, packed("ddd", 1, 2, 3))])
        for width in range(n):
            tally = Tally()
            slots = shots._decode_effect_elements(data, width, shots._EFFECT_VECTORS, tally)
            self.assertLessEqual(len(slots), 1)
            self.assertEqual(tally["effect_framing_deviations"], 1, width)

    def test_fractional_counts_are_invalid(self):
        floats = shots.EffectBlob(*tags(7, [(1, packed("f", 1.5))]))
        ctx = shots.ShotContext({1: "FiringState.NumProjectiles"})
        with self.assertRaises(InputError):
            shots.build_shot_event(ctx, 0, 0, 0, None, 0, {}, shots.EffectBlobs(floats), Tally())

    def test_cyclic_outer_is_bounded(self):
        chain = {2: 4, 4: 2}
        self.assertIsNone(shots._resolve_equippable(2, chain, {}, {}))
        self.assertEqual(shots._resolve_fire_mode(2, "AltFire", chain, {})[0], "alternate")
        self.assertEqual(shots._resolve_fire_mode(2, None, chain, {})[0], "unknown")
