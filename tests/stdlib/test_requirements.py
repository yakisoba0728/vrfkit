"""Route choices must be proved by one physical schema with the correct receiver."""

from __future__ import annotations

import unittest
import zlib
from copy import deepcopy

from tests.stdlib.patch_fixture import BRANCHES, document, group
from tests.stdlib.test_core import snapshot
from vrfkit_tools.core.catalog import Declaration, load_catalog
from vrfkit_tools.core.declarations import Group
from vrfkit_tools.core.errors import InvalidInput
from vrfkit_tools.core.observations import Evidence
from vrfkit_tools.core.requirements import receiver
from vrfkit_tools.core.routing import verify_ready
from vrfkit_tools.ops import compare_patch

OWNER = "Header"
GUN = "/Game/Equippables/Guns/"
ONE, TWO = GUN + "One.One_C", GUN + "Two.Two_C"


def field(owner, slot, name, crc, alternative=0, **extras):
    return dict(
        group=owner, handle=slot, name=name, crc=crc, alternative=alternative, kind="property", **extras
    )


def spec(required, *, watch=None, groups=None):
    doc = snapshot()
    doc["builds"] = [BRANCHES[0]]
    doc["routes"] = [
        {
            "name": "probe",
            "branch": BRANCHES[0],
            "scope": "main",
            "profile": "test",
            "enabled": True,
            "required": required,
            "watch": watch or [],
            "groups": groups or [],
        }
    ]
    return doc


def compare(catalog, groups, *, before=None):
    left = document() | {"net_field_export_groups": groups if before is None else before}
    right = document() | {"net_field_export_groups": groups}
    return compare_patch(left, right, catalog=catalog)


class MaterializedRoutes(unittest.TestCase):
    def test_scope_and_width_rejections(self):
        doc = spec([field(OWNER, 0, "Root", 1)])
        index = doc["overlay"]["entries"][0]
        for value in (True, 0, 3, -1):
            index["kind"] = value
            with self.assertRaises(InvalidInput):
                load_catalog(doc)
        for changes in (
            {"group": {"family": "Unknown"}},
            {"crc": 0},
            {"handle": 0xFFFFFFFF},
            {"alternative": True},
            {"alternative": 256},
            {"name": "Field_*"},
            {"spelling": ["int", 2]},
            {"kind": "Float"},
        ):
            data = spec([field(OWNER, 0, "Root", 1) | changes])
            with self.subTest(changes=changes), self.assertRaises(InvalidInput):
                load_catalog(data)
        for value in (0, 9):
            doc = spec([])
            doc["enums"][0]["width"] = value
            with self.assertRaises(InvalidInput):
                load_catalog(doc)
        doc = spec([])
        doc["tables"][0]["path"] = "reflection/tests/dormant.tsv"
        with self.assertRaises(InvalidInput):
            load_catalog(doc)

    def test_native_overlay_references_keep_distinct_type_parameters(self):
        doc = spec([])
        types = doc["field_types"]
        types.extend(
            (
                "VectorNetQuantize { scale: 1 }",
                "VectorNetQuantize { scale: 100 }",
                "RepMovement { rotation: ByteComponents, location: RoundWholeNumber }",
            )
        )
        doc["overlay"].update(
            entries=[{"group": "Owner", "name": "bFlag", "field_type": types[3]}],
            handles=[{"group": "Owner", "name": "bFlag", "handle": 1}],
            group_aliases=[["Alias", "Owner"]],
            checksums=[{"crc": 10, "field_type": types[4]}],
            scoped=[{"group": "Scope", "name": "Actor", "crc": 10, "field_type": types[5]}],
        )
        catalog = load_catalog(doc)
        self.assertEqual(catalog.resolve("Alias", None, 1, None), (types[3], "alias handle"))
        self.assertEqual(catalog.resolve("Owner", "Other", 1, 10), (types[4], "checksum table"))
        self.assertEqual(catalog.resolve("Scope", "Actor", 1, 10), (types[5], "scoped"))
        self.assertNotEqual(catalog.field_types[3], catalog.field_types[4])
        for value in ("VectorNetQuantize { scale: 3 }", "VectorNetQuantize", "Bool Other", None, 4):
            bad = deepcopy(doc)
            bad["overlay"]["checksums"][0]["field_type"] = value
            with self.subTest(value=value), self.assertRaises(InvalidInput):
                load_catalog(bad)
        doc["overlay"]["entries"][0]["group_path"] = "Other"
        with self.assertRaises(InvalidInput):
            load_catalog(doc)

    def test_malformed_injected_snapshots_are_not_partially_frozen(self):
        for metadata in ({"value": float("nan")}, {False: "key"}, {"key": object()}):
            with self.assertRaises(InvalidInput):
                load_catalog(spec([]) | {"extra": metadata})
        for group_name in ("\x7fOwner", "\u1234"):
            with self.assertRaises(InvalidInput):
                load_catalog(spec([field(group_name, 1, "Value", 2)]))

    def test_group_constraints_are_checked_for_internal_consistency(self):
        item = field(OWNER, 1, "Root", 2)
        guard = {"path": OWNER, "slots": 4, "holes": [0, 3]}
        for rule in (
            {"slots": 1, "holes": []},
            {"slots": None, "holes": []},
            {"holes": [4]},
            {"holes": [1]},
            {"holes": [2, 2]},
            {"holes": [3, 0]},
            {"holes": [False]},
        ):
            with self.subTest(rule=rule), self.assertRaises(InvalidInput):
                load_catalog(spec([item], groups=[guard | rule]))
        for invalid in (
            spec([item], groups=[guard, guard]),
            spec([item], watch=[item]),
            spec([item, item | {"alternative": 2, "crc": 3}]),
            spec([item], watch=[field(OWNER, 0, "Optional", 8, 2)]),
        ):
            with self.assertRaises(InvalidInput):
                load_catalog(invalid)

    def test_live_group_size_and_holes(self):
        entry = field(OWNER, 1, "Root", 2)
        for size in (4, None):
            contract = load_catalog(spec([entry], groups=[{"path": OWNER, "slots": size, "holes": [0, 3]}]))
            valid = group(OWNER, (1, "Root", 2)) | {"declared_slots": 4}
            self.assertEqual(compare(contract, [valid])["routes"]["probe"]["verdict"], "READY")
            for invalid in (
                group(OWNER, (1, "Root", 2)),
                valid | {"declared_slots": 3},
                group(OWNER, (1, "Root", 2), (3, "Used", 7)) | {"declared_slots": 4},
            ):
                row = compare(contract, [invalid])["routes"]["probe"]
                self.assertNotEqual(row["verdict"], "READY")
                self.assertFalse(row["witnesses"])

    def test_alternatives_share_only_the_zero_requirements(self):
        catalog = load_catalog(
            spec(
                [
                    field(OWNER, 0, "Root", 1),
                    field("A", 0, "Call", 2, 1),
                    field("B", 1, "Flag", 3, 1),
                    field("A", 0, "Call", 4, 2),
                    field("B", 1, "Flag", 5, 2),
                ]
            )
        )
        root = group(OWNER, (0, "Root", 1))
        for call, flag, valid in ((2, 3, True), (4, 5, True), (2, 5, False), (4, 3, False)):
            pair = [group("A", (0, "Call", call)), group("B", (1, "Flag", flag))]
            row = compare(catalog, [root, *pair])["routes"]["probe"]
            self.assertEqual(row["verdict"] == "READY", valid)
            self.assertEqual(row["witnesses"], ["main"] if valid else [])
            self.assertFalse(compare(catalog, pair)["routes"]["probe"]["witnesses"])

    def test_receiver_family_cannot_join_rows_from_different_groups(self):
        catalog = load_catalog(
            spec([field("@gun", 0, "Call", 2, family="gun"), field("@gun", 1, "Flag", 3, family="gun")])
        )
        receiver_a = group(ONE, (0, "Call", 2))
        receiver_b = group(TWO, (1, "Flag", 3))
        self.assertFalse(compare(catalog, [receiver_a, receiver_b])["routes"]["probe"]["witnesses"])
        valid = [group(ONE, (0, "Call", 2), (1, "Flag", 3))]
        self.assertEqual(compare(catalog, valid)["routes"]["probe"]["verdict"], "READY")
        changed = deepcopy(valid)
        changed[0]["fields"][1]["compatible_checksum"] += 1
        report = compare(catalog, changed, before=valid)
        self.assertEqual(report["routes"]["probe"]["verdict"], "CRC_CHANGED")
        self.assertEqual(report["scaffold"]["proposed_routes"]["probe"]["change_indices"], [0])
        self.assertNotIn(ONE, str(report))

    def test_receiver_paths_cannot_be_wildcards(self):
        for family, path in (
            ("gun", ONE),
            ("voice", "/Game/Audio/VOComponent/Stub_C_ClassNetCache"),
            ("character_except_mage", "/Game/Characters/Stub/Stub_PC.Stub_PC_C_ClassNetCache"),
        ):
            self.assertTrue(receiver(family, path))
            self.assertFalse(receiver(family, path + ":Other"))
            self.assertFalse(receiver(family, "Prefix" + path))
        self.assertFalse(
            receiver("character_except_mage", "/Game/Characters/Mage/Mage_PC.Mage_PC_C_ClassNetCache")
        )
        self.assertFalse(
            receiver("character_except_mage", "/Game/Characters/Stub/Stub_PC.Other_PC_C_ClassNetCache")
        )

    def test_generated_member_requires_exact_suffix_and_direct_checksum(self):
        name = "Entry_" + ("aB" * 16)
        direct = zlib.crc32((name.lower() + "uint32\0").encode("utf-32-le"))
        rule = field("A", 1, "Entry_*", 7, spelling=["UInt32", direct])
        catalog = load_catalog(spec([rule]))
        entry = catalog.profiles(BRANCHES[0])["probe"].required[0]
        self.assertTrue(entry.matches(Declaration("A", name, 1, 7, "Property")))
        self.assertFalse(entry.matches(Declaration("A", name, 1, 7, "Function")))
        valid = [group("A", (1, name, 7))]
        self.assertEqual(compare(catalog, valid)["routes"]["probe"]["verdict"], "READY")
        for bad in (name[1:], name + "0", name[:-1] + "x", name[:-1] + "1", name.lower()):
            report = compare(catalog, [group("A", (1, bad, 7))], before=valid)
            self.assertFalse(report["routes"]["probe"]["witnesses"])
            self.assertNotIn(name, str(report))

    def test_foreign_snapshot_and_forged_binding_cannot_pass_the_independent_check(self):
        doc = spec([field("A", 0, "Call", 2), field("B", 1, "Flag", 3)])
        doc["routes"][0]["scope"] = "checkpoint"
        catalog = load_catalog(doc)
        rules = catalog.profiles(BRANCHES[0], scope="checkpoint")
        first = Group("A", 2, (Declaration("A", "Call", 0, 2),), 0)
        second = Group("B", 2, (Declaration("B", "Flag", 1, 3),), 1)
        sample = Evidence(document())
        sample.declarations("checkpoint", iter((first, second)), rules)
        self.assertFalse(sample.witnesses)
        sample.witnesses.add(("checkpoint", "probe"))
        row = {"probe": {"verdict": "READY", "witnesses": ["checkpoint"], "reasons": []}}
        with self.assertRaises(InvalidInput):
            verify_ready("adjacent", sample, sample, row, catalog)


class CompanionContractTests(unittest.TestCase):
    @staticmethod
    def contract():
        owner = "/Script/Example.Player"
        rule = field(owner, 1, "flag", 5, codes={"width": 2, "values": [0]})
        doc = spec([rule], groups=[{"group": owner, "slots": 3, "holes": [0]}])
        saved = deepcopy(doc["routes"][0])
        saved["scope"] = "checkpoint"
        saved["required"][0]["codes"]["values"] = [3]
        doc["routes"].append(saved)
        doc["enums"][0]["codes"] = doc["enums"][0].pop("observed")
        doc["expansions"] = [
            {
                "group": None,
                "name": "Array",
                "crc": 10,
                "kind": "property",
                "exact_members": False,
                "coverage": [1],
                "label": "Array value",
            }
        ]
        doc["component_aliases"] = [
            {
                "instance": "Instance",
                "component": "Probe",
                "group": owner,
                "name": "flag",
                "kind": "property",
                "crc": 5,
                "handle": 1,
                "coverage": [2],
                "declared": True,
                "placed": False,
            }
        ]
        doc["browser_policy"] = {
            "builds": doc["builds"].copy(),
            "schema": 1,
            "abi": 1,
            "bundleVersion": 1,
            "sampleHz": 12,
            "limits": {"events": 256},
            "keys": {"event": ["kind", "t"]},
            "redacted": True,
            "maps": [{"name": "Test", "url": "/Game/Maps/Test"}, {"name": "Unknown map"}],
            "agents": [],
            "weapons": [],
            "armor": [],
            "eventKinds": [],
            "hitRegions": [],
            "layerStatuses": [],
            "teams": [],
            "results": [],
        }
        name = b"Example\x00"
        payload = bytes([4, 0, 0, 0, len(name), 0, 0, 0]) + name + bytes([0, 0, 128, 63])
        doc["valplay"] = {
            "schema_version": 2,
            "class_net_cache_suffix": "_ClassNetCache",
            "unresolved_class_net_cache_payload_field_name": "unknown",
            "event_payload_time_tolerance_ms": 1.001,
            "events": [
                {
                    "group": "example",
                    "word_count": 0,
                    "payload_tag": 4,
                    "time_ms": 1000,
                    "payload_name": "Example",
                    "payload": list(payload),
                }
            ],
        }
        return doc

    def test_browser_policy_can_preserve_regional_names_for_shared_columns(self):
        doc = self.contract()
        measured = BRANCHES[0]
        regional = measured.replace("release-", "release-china-")
        for names in ([measured], [measured, regional]):
            with self.subTest(names=names):
                doc["browser_policy"]["builds"] = names
                self.assertEqual(tuple(load_catalog(doc).builds), (measured,))
        for names in ([regional], [regional, measured], [measured, regional, regional],
                      [measured, regional.replace("13.10", "13.09")],
                      [measured, regional.replace("13.10", "13.07")]):
            with self.subTest(names=names), self.assertRaises(InvalidInput):
                doc["browser_policy"]["builds"] = names
                load_catalog(doc)

    def test_companion_domain_is_constrained_by_build_and_scope(self):
        spec = self.contract()
        contract = load_catalog(spec)
        for scope, code in (("main", 0), ("checkpoint", 3)):
            route = contract.profiles(BRANCHES[0], scope=scope)["probe"]
            self.assertTrue(route.enabled)
            domain = route.required[0].codes
            self.assertTrue(domain.accepts(code, bit_count=2))
            self.assertFalse(domain.accepts(code, bit_count=3))
            self.assertFalse(domain.accepts(3 - code, bit_count=2))
            self.assertFalse(domain.accepts(False, bit_count=2))
        spec["routes"][0]["required"][0]["codes"]["values"] = []
        updated = load_catalog(spec).profiles(BRANCHES[0])["probe"]
        self.assertFalse(any(updated.required[0].codes.accepts(code, bit_count=2) for code in range(4)))
        self.assertEqual(contract.snapshot["routes"][0]["required"][0]["codes"]["values"], (0,))

    def test_inconsistent_release_matrix_or_companion_sections_are_rejected(self):
        for nested, value in (
            (("routes", 0, "required", 0, "codes", "values"), [0, 0]),
            (("routes", 0, "required", 0, "codes", "width"), 3),
            (("routes", 0, "required", 0, "codes", "values"), [1]),
            (("routes", 0, "required", 0, "family"), "gun"),
            (("routes", 0, "groups", 0, "group"), "@gun"),
            (("browser_policy", "builds"), ["missing"]),
            (("component_aliases", 0, "coverage"), [4]),
            (("expansions", 0, "coverage"), [1, 1]),
            (("valplay", "events", 0, "word_count"), 1),
            (("valplay", "events", 0, "payload_tag"), 2),
            (("valplay", "events", 0, "time_ms"), 1005),
            (("valplay", "events", 0, "payload", 0), -1),
        ):
            doc = self.contract()
            row = doc
            for key in nested[:-1]:
                row = row[key]
            row[nested[-1]] = value
            with self.subTest(nested=nested), self.assertRaises(InvalidInput):
                load_catalog(doc)
        for missing in ("browser_policy", "valplay", "expansions", "component_aliases", "routes"):
            doc = self.contract()
            if missing == "routes":
                doc[missing].pop()
            else:
                del doc[missing]
            with self.subTest(missing=missing), self.assertRaises(InvalidInput):
                load_catalog(doc)

    def test_a_globally_known_code_can_be_invalid_in_one_scope(self):
        catalog = load_catalog(self.contract())
        owner = "/Script/Example.Player"
        layout = [group(owner, (1, "flag", 5)) | {"declared_slots": 3}]
        baseline = document() | {"net_field_export_groups": layout, "checkpoint_export_groups": layout}
        code = {
            "stream": "main",
            "group_path": owner,
            "field_name": "flag",
            "handle": 1,
            "checksum": 5,
            "code": 3,
            "bit_count": 2,
        }
        for update, main, saved in (
            ({}, "HOLD", "READY"),
            ({"stream": "checkpoint"}, "READY", "READY"),
            ({"stream": "checkpoint", "code": 0}, "READY", "HOLD"),
            ({"bit_count": 3, "code": 0}, "HOLD", "READY"),
        ):
            target = baseline | {"enum_codes": [code | update]}
            data = compare_patch(baseline, target, catalog=catalog)
            self.assertFalse(data["enum_codes"][0]["outside_observed"])
            for key, status in (("probe_main", main), ("probe_checkpoint", saved)):
                row = data["routes"][key]
                self.assertEqual(row["verdict"], status)
                self.assertEqual("route_code_outside_domain" in row["reasons"], status == "HOLD")
