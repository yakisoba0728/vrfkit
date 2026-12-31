"""RPC arguments use the receiver's method slot and the declaring owner's member."""
import json
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

from tests.support.evidence import export, field
from tests.support.match import declarations, snapshot
from vrfkit_tools.parquet.validate_type_evidence import load_specifications, validate
from vrfkit_tools.wire import InputError

OWNER = "/Base:Notify"
FIRST = "/First_ClassNetCache"
SECOND = "/Second_ClassNetCache"
METHODS = {FIRST: {3: ("Notify", 10)}, SECOND: {5: ("Notify", 10)}}
SPEC = dict(group=OWNER, field="Ready", type="Bool", checksum=20)
LABEL = "/Base:Notify::Ready::checksum=20"


def argument(receiver, handle, **options):
    return field("Notify.Ready", group=receiver, handle=handle, value=True,
                 bits=(b"\x01", 1), checksum=20) | options


class ScopedTypeEvidence(unittest.TestCase):
    def setUp(self):
        self.base = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.root = self.base / "export"
        path = self.base / "spec.json"
        path.write_bytes(json.dumps({"entries": [SPEC | {"comment": "scoped"}]}).encode())
        self.specs = load_specifications(path)

    def test_inherited_receivers_require_declared_method_and_parameter_checksum(self):
        groups = {**METHODS, OWNER: {1: ("Ready", 20)}}
        rows = [argument(FIRST, 3), argument(SECOND, 5), argument(FIRST, 5),
                argument(SECOND, 5, compatible_checksum=21), argument(SECOND, 5, field_name="Notify.Other")]
        export(self.root, manifest=declarations(groups), fields=rows)
        literal = dict(group=FIRST, field="Notify.Ready", type="Bool", checksum=20)
        result = validate(self.root, [*self.specs, literal], compare_typed=True)
        self.assertEqual(self.specs, [SPEC])
        self.assertEqual(result["missing"], [])
        self.assertEqual(result["failure_count"], 0)
        self.assertEqual(result["typed_mismatch_count"], 0)
        self.assertEqual(result["fields"][LABEL]["wire_keys"],
                         {"handle=3,checksum=20,bits=1": 1, "handle=5,checksum=20,bits=1": 1})
        # Literal receiver evidence is independent of method declarations.
        self.assertEqual(result["fields"][FIRST + "::Notify.Ready::checksum=20"]["rows"], 2)

    def test_direct_override_and_ambiguous_inheritance(self):
        groups = {**METHODS, OWNER: {1: ("Ready", 20)}, "/First:Notify": {2: ("Ready", 20)}}
        export(self.root, manifest=declarations(groups), fields=[argument(FIRST, 3), argument(SECOND, 5)])
        result = validate(self.root, [*self.specs, SPEC | {"group": "/First:Notify"}])
        self.assertEqual(result["missing"], [LABEL])
        self.assertEqual(result["fields"]["/First:Notify::Ready::checksum=20"]["rows"], 1)
        for change in ({OWNER: {1: ("Ready", 21)}}, {OWNER: {1: ("Other", 20)}},
                       {OWNER: {1: ("Ready", 20), 2: ("Ready", 20)}},
                       {OWNER: {1: ("Ready", 20)}, "/First:Notify": {2: ("Other", 21)}}):
            with self.subTest(change=change):
                export(self.root, manifest=declarations(METHODS | change), fields=[argument(FIRST, 3)])
                self.assertEqual(validate(self.root, self.specs)["missing"], [LABEL])

    def test_method_handles_are_local_to_each_export_and_checkpoint(self):
        groups = {**METHODS, OWNER: {1: ("Ready", 20)}}
        changed = groups | {FIRST: {3: ("Other", 15), 8: ("Notify", 10)}}
        rows = [argument(FIRST, 3), argument(FIRST, 8)]
        a = snapshot(groups, rows, [], scope=0)
        b = snapshot(changed, rows, [], scope=1)
        saved = {key: a[key] + b[key] for key in a}
        export(self.root, manifest=declarations(groups), fields=rows, **saved)
        export(self.base / "second", manifest=declarations(changed), fields=[argument(FIRST, 3)])
        result = validate(self.base, self.specs, compare_typed=True)
        self.assertEqual(result["fields"][LABEL]["wire_keys"],
                         {"handle=3,checksum=20,bits=1": 2, "handle=8,checksum=20,bits=1": 1})
        self.assertEqual(result["typed_mismatch_count"], 0)
        saved["checkpoint_fields"][0]["checkpoint_id"] = "different"
        export(self.root, **saved)
        with self.assertRaisesRegex(InputError, "checkpoint_id"):
            validate(self.root, self.specs)
