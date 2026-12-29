"""Properties and parameters must be witnessed at the measured owner and slot."""
from __future__ import annotations

import json
import unittest
from unittest.mock import patch

from tests.support.catalog import CLASS, FN, GENERATED, INHERITED, contract
from vrfkit_tools.parquet import _catalog, reflection_schema as reflection
from vrfkit_tools.parquet.replication_schema import Declarations
from vrfkit_tools.wire import InputError, WireError


class ContractTests(unittest.TestCase):
    def test_snapshot_and_payload_vectors(self):
        data = _catalog.parse(json.dumps(contract()).encode())
        self.assertEqual(len(data.valplay["events"]), 7)
        self.assertEqual(len(data.tables), 2)
        self.assertEqual(next(iter(data.enums.values())).codes, {0, 2})

    def test_missing_scope_conflicts_and_bad_coordinates(self):
        for change in (
            lambda c: c.update(schema_version=True),
            lambda c: c.pop("tables"),
            lambda c: c["builds"].reverse(),
            lambda c: c["routes"][0].update(scope="other"),
            lambda c: c["routes"].append(dict(c["routes"][0])),
            lambda c: c["tables"][0].update(path="../properties.tsv"),
            lambda c: c["tables"][0]["rows"][0].pop(),
            lambda c: c["tables"][0]["rows"][0].__setitem__(-1, "Z" * 29),
            lambda c: c["enums"][0].update(width=0),
            lambda c: c["enums"][0].update(codes=[1, 8]),
            lambda c: c["enums"][0].update(crc=1),
            lambda c: c["overlay"]["handles"][0].update(name="Unbound"),
            lambda c: c["overlay"]["entries"][0].update(field_type="Missing"),
            lambda c: c["valplay"]["events"].pop(),
            lambda c: c["valplay"]["events"][0]["payload"].__setitem__(0, 0),
            lambda c: c["valplay"]["events"][0].update(time_ms=1252),
            lambda c: c["valplay"].update(class_net_cache_suffix="other"),
        ):
            data = contract()
            change(data)
            with self.assertRaises(InputError):
                _catalog.parse(json.dumps(data))
        with self.assertRaises(InputError):
            _catalog.parse('{"schema_version":1,' + json.dumps(contract())[1:])

    def test_unavailable_and_non_signature_tables(self):
        with patch.object(_catalog, "load", return_value=_catalog.parse(json.dumps(contract()))):
            for name in ("../test", "unknown"):
                with self.assertRaises(InputError):
                    list(reflection.rows(name))
            with self.assertRaises(InputError):
                list(reflection.bindings("spellings", "unknown", 201, saved=False))


class ResolutionTests(unittest.TestCase):
    def setUp(self):
        snapshot = _catalog.parse(json.dumps(contract()))
        reader = patch.object(_catalog, "load", return_value=snapshot)
        reader.start()
        self.addCleanup(reader.stop)
        for loader in (reflection._index, reflection._spellings):
            loader.cache_clear()
            self.addCleanup(loader.cache_clear)
        self.row = dict(compatible_checksum=100, field_name="Count", group_path=CLASS, handle=2,
                        actor_net_guid=2, object_net_guid=None)
        self.declared = Declarations({CLASS: {2: ("Count", 100)}}, {})

    def lookup(self, *, saved=False, index=0, **changes):
        return reflection.resolve("properties", dict(self.row, **changes), reflection.BUILDS[index],
                                  self.declared, saved=saved)

    def rpc(self):
        self.row.update(compatible_checksum=200, field_name="Notify.Value", group_path=FN, handle=0, object_net_guid=4)
        self.declared = Declarations({FN: {0: ("Notify", 300)}, INHERITED: {1: ("Value", 200), 2: (GENERATED, 201)}},
                                     {FN: 2, INHERITED: 3})

    def test_scope_build_and_handle_boundary(self):
        binding = self.lookup()
        self.assertEqual((binding.field_group, binding.field_handle), (CLASS, 2))
        self.assertIsNone(self.lookup(compatible_checksum=400))
        self.assertIsNone(reflection.resolve("properties", self.row, "unknown", self.declared, saved=True))
        with self.assertRaisesRegex(WireError, "field_declaration"):
            self.lookup(index=1)
        with self.assertRaises(WireError):
            self.lookup(index=1, saved=True)
        self.declared.slots[CLASS] = 4
        self.assertEqual(self.lookup(index=1, saved=True), binding)
        self.assertEqual(self.lookup(index=2, saved=True), binding)
        with self.assertRaises(WireError):
            self.lookup(saved=True)
        for fields in ({"handle": True}, {"actor_net_guid": False}, {"object_net_guid": 3},
                       {"field_name": "Other"}, {"group_path": "Other"}, {"saved": 1}):
            with self.assertRaises(WireError):
                self.lookup(**fields)
        self.declared.members[CLASS][4] = "Overflow", 101
        with self.assertRaises(WireError):
            self.lookup()

    def test_inherited_parameter_and_ambiguous_receivers(self):
        self.rpc()
        binding = self.lookup()
        self.assertEqual((binding.field_group, binding.field_handle), (INHERITED, 1))
        for obj in (0, 2, None, True):
            with self.assertRaises(WireError):
                self.lookup(object_net_guid=obj)
        self.declared.members["Another:Notify"] = {}
        with self.assertRaises(WireError):
            self.lookup()
        self.declared.members[CLASS + ":Notify"] = {1: ("Value", 200)}
        self.assertEqual(reflection.parameter_group(self.declared.members, FN, "Notify"), CLASS + ":Notify")
        with self.assertRaises(WireError):
            self.lookup()

    def test_no_duplicate_parameter_or_foreign_slot(self):
        self.rpc()
        self.declared.members[INHERITED][0] = "Value", 200
        with self.assertRaises(WireError):
            self.lookup()
        del self.declared.members[INHERITED][0]
        self.declared.slots[INHERITED] = 4
        with self.assertRaises(WireError):
            self.lookup()
        del self.declared.slots[INHERITED]
        with self.assertRaises(WireError):
            self.lookup(index=2, saved=True)
        self.declared.members[FN][0] = "Notify", 301
        with self.assertRaises(WireError):
            self.lookup()

    def test_generated_names_need_the_full_checksum_and_actual_declaration(self):
        self.rpc()
        match = self.lookup(field_name="Notify." + GENERATED, compatible_checksum=201)
        self.assertEqual(match.field_handle, 2)
        for label in (GENERATED[:-1], GENERATED + "0", GENERATED[:-1] + "0", GENERATED[:-1] + "G", "Flags_1_*"):
            self.declared.members[INHERITED][2] = label, 201
            with self.assertRaises(WireError):
                self.lookup(field_name="Notify." + label, compatible_checksum=201)
