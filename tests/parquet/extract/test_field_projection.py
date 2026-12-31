"""Native companions are optional. A supplied one must match the original wire."""
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from tests.support import effects, firing, ground
from tests.support.evidence import Window, delta, field, packed
from vrfkit_tools.extract import ground_volumes
from vrfkit_tools.parquet import Export, gameplay_effects as gas
from vrfkit_tools.parquet.ability_updates import DECLARED
from vrfkit_tools.parquet.field_projection import check_array, check_json
from vrfkit_tools.parquet.input_actions import Inputs
from vrfkit_tools.parquet.replication_schema import main_declarations
from vrfkit_tools.wire import WireError


class ProjectionTests(unittest.TestCase):
    def test_optional_json_checks_types_duplicates_signed_zero_and_other_columns(self):
        expected = {"a": [False, 1, -0.0]}
        check_json({}, expected, "conflict")
        check_json({"value_str": json.dumps(expected)}, expected, "conflict")
        for bad in ('{"a":[false,1,0.0]}', '{"a":[0,1,-0.0]}', '{"a":[false,true,-0.0]}',
                    '{"a":[false,1,-1e-900]}', '{"a":null,"a":[false,1,-0.0]}', "NaN", "[]"):
            with self.assertRaisesRegex(WireError, "conflict"):
                check_json({"value_str": bad}, expected, "conflict")
        with self.assertRaisesRegex(WireError, "conflict"):
            check_json({"value_str": json.dumps(expected), "value_i64": 0}, expected, "conflict")

    def test_input_companion_is_checked_before_association(self):
        rows = firing.calls() + firing.calls() + firing.calls()
        event = dict(kind="timed_button", tag=0, bit_length=41, pressed=True, code=0,
                     button_hint="primary", movement_time_seconds=0.5)
        rows[3]["value_str"] = json.dumps(event)
        rows[5]["value_str"] = json.dumps(dict(event, pressed=False))
        with TemporaryDirectory() as folder:
            export = Export.open(firing.firing_export(Path(folder) / "source", fields=rows))
            reader = Inputs(export, main_declarations(export.info))
            calls = list(reader.records())
        self.assertEqual([r["status"] for r in calls], ["decoded", "decoded", "input_data_overlay"])
        self.assertEqual(calls[0]["input"], event)
        self.assertEqual(calls[0]["input"], calls[1]["input"])
        self.assertEqual(calls[0]["data_parameter"]["raw_bits_hex"], calls[1]["data_parameter"]["raw_bits_hex"])

    def test_wrapped_and_direct_effects_validate_keys_changes_and_lengths(self):
        schema = gas.Schema(effects.GAS_LABELS[effects.GAS], gas.ACTIVE, 37)
        body = effects.gas_row(4)
        expected = gas.payload(body, schema, wrapped=False)
        change = dict(replication_id=99, definition_net_guid=13, duration=1.5, period=0.0, level=7.0,
                      stack_count=2, modified_attributes=[], evaluated_magnitudes=[], start_server_world_time=0.0,
                      chance_to_apply_to_target=1.0, context=dict(source_net_guid=4, causer_net_guid=8,
                                                                 extra_word=9, associated_net_guid=10))
        model = dict(array_replication_key=4, base_replication_key=3, deleted_replication_ids=[], changed_items=[change])
        self.assertEqual(gas.payload(dict(body, value_str=json.dumps(model)), schema, wrapped=False), expected)
        bits = body["bit_count"]
        raw, width = Window().put(1, 6).packed(bits).raw(body["raw_bits"], bits).done()
        envelope = dict(handle=1, payload_bits=bits, delta=model)
        row = dict(raw_bits=raw, bit_count=width, value_str=json.dumps(envelope))
        self.assertEqual(gas.payload(row, schema, wrapped=True), expected)
        for malformed in (dict(envelope, payload_bits=bits + 1), dict(envelope, handle=2),
                          dict(envelope, delta=dict(model, changed_items=[]))):
            with self.assertRaisesRegex(WireError, "effect_projection"):
                gas.payload(dict(row, value_str=json.dumps(malformed)), schema, wrapped=True)

    def test_nested_locations_verify_member_identity_and_parent_edit_index(self):
        position = (0.25, -0.0, 8.0)
        raw = delta((1, [(10, packed("3d", *position))]))
        location = dict(capacity=2, edits=[dict(index=1, members=[
            dict(handle=10, name=DECLARED[10][0], value=position)])])
        child = field("locations", bits=raw, value=json.dumps(location))
        check_array(child, DECLARED, "conflict", parent=9)
        parent = dict(capacity=3, edits=[dict(index=2, members=[
            dict(handle=9, name=DECLARED[9][0], value=location)])])
        root = field("casts", bits=delta((2, [(9, raw)])), value=json.dumps(parent))
        check_array(root, DECLARED, "conflict")
        for declared in ({**DECLARED, 10: ("other", DECLARED[10][1])},
                         {**DECLARED, 10: (DECLARED[10][0], 0)}):
            with self.assertRaisesRegex(WireError, "conflict"):
                check_array(root, declared, "conflict")
        parent["edits"][0]["index"] = 1
        with self.assertRaisesRegex(WireError, "conflict"):
            check_array(dict(root, value_str=json.dumps(parent)), DECLARED, "conflict")

    def test_ground_window_preserves_sparse_fields_and_refuses_a_spurious_default(self):
        bits = ground.change((7, [(24, packed("i", 23)), (25, (b"\1", 1))]))
        fragment = dict(replication_id=7, id=23, active=True)
        change = dict(array_replication_key=1, base_replication_key=0,
                      changed_items=[fragment], deleted_replication_ids=[])
        entry = dict(handle=0, bit_offset=17, bit_count=bits[1] - 17, delta=change)
        rows = [ground.window(bits), ground.window(bits, value_str=json.dumps([entry]))]
        fragment["status"] = 0
        rows.append(ground.window(bits, value_str=json.dumps([entry])))
        with TemporaryDirectory() as folder:
            source = Export.open(ground.ground_export(Path(folder) / "source", fields=rows))
            report = ground_volumes.build(source)
        self.assertEqual([row["status"] for row in report.streams["windows"]],
                         ["decoded_exact", "decoded_exact", "route_identity"])
        self.assertEqual(len(report.streams["items"]), 2)

    def test_only_nonempty_resize_only_arrays_can_spend_the_extra_zero(self):
        def resize(capacity, trailer, root=9):
            bits = Window().packed(capacity, 0)
            if trailer:
                bits.packed(0)
            row = field("array", bits=bits.done(), value=json.dumps(dict(capacity=capacity, edits=[])))
            check_array(row, DECLARED, "resize", parent=root)

        resize(0, False)
        resize(2, True)
        for capacity, trailer, root in [(0, True, 9), (2, False, 9), (2, True, 2)]:
            with self.assertRaisesRegex(WireError, "resize"):
                resize(capacity, trailer, root)
