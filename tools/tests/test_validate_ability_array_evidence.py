"""Fail-closed checks for the independent ability-array wire validator."""

from collections import Counter
import json
from pathlib import Path
import struct
import tempfile
import unittest
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, malformed_manifests, read_parquet, run_cli
import validate_ability_array_evidence as evidence
from wire_fixtures import BitWriter, array


def path_point(fields=((1, 32), (2, 192), (3, 192))):
    raw, count = array([(0, [(handle, width, bytes(width // 8)) for handle, width in fields])])
    return {"field_name": "MulticastSetPath.NetworkedProjectilePath", "handle": 0,
            "raw_bits": raw, "bit_count": count}


def prediction(times, indices=None):
    location = struct.pack("<3d", -2, 4.25, 13)
    slots = range(len(times)) if indices is None else indices
    raw, width = array((i, [(1, 32, struct.pack("<f", t)), (2, 192, location), (3, 192, bytes(24))])
                       for i, t in zip(slots, times, strict=True))
    return {"group_path": evidence.PATH[0], "field_name": evidence.PATH[1],
            "compatible_checksum": evidence.PATH[2], "raw_bits": raw, "bit_count": width}


class AbilityArrayEvidenceTests(unittest.TestCase):
    def test_path_times_are_relative_and_repeated_locations_and_zero_velocity_are_valid(self):
        path = evidence.projectile_path(prediction([0, 0.125, 1]))
        self.assertEqual([p.elapsed_seconds for p in path], [0, 0.125, 1])
        self.assertTrue(all(p.location == (-2, 4.25, 13) and p.velocity == (0, 0, 0) for p in path))
        self.assertEqual(evidence.projectile_path(prediction([0])), path[:1])

    def test_invalid_path_route_cannot_be_read_as_a_prediction(self):
        row = prediction([0])
        for key, value in (("group_path", "Other"), ("field_name", "Other"),
                           ("compatible_checksum", float(evidence.PATH[2])), ("compatible_checksum", 0)):
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, "route"):
                evidence.projectile_path({**row, key: value})

    def test_both_readers_reject_sparse_unordered_or_nonmonotonic_predictions(self):
        for row in (prediction([]), prediction([0], [1]), prediction([0, 1], [1, 0]),
                    prediction([0.125]), prediction([0, 0]), prediction([0, -1]),
                    prediction([0, 2, 1]), prediction([0, float("inf")]), prediction([float("nan")]),
                    {**prediction([0]), **path_point(((2, 192), (1, 32), (3, 192)))}):
            with self.subTest(width=row["bit_count"]):
                with self.assertRaises(ValueError):
                    evidence.projectile_path(row)
                with self.assertRaises(ValueError):
                    evidence.inspect(row, evidence.ROUTES[evidence.PATH])

    def test_high_bit_is_signed_only_for_effect_id(self):
        for handle, raw, expected in ((3, b"\xff" * 4, 2**32 - 1),
                                      (4, b"\xff" * 8, -1),
                                      (4, b"\0" * 7 + b"\x80", -(2**63))):
            with self.subTest(handle=handle, expected=expected):
                self.assertEqual(evidence.member_value(handle, raw, len(raw) * 8, False),
                                 ("value_i64", expected))

    def test_blind_empty_delta_admits_only_one_zero_trailer(self):
        key = next(key for key in evidence.ROUTES if key[1] == "ActiveBlinds")
        for raw in (b"\x02\0", b"\x02\0\0", b"\x04\0\0"):
            row = {"field_name": key[1], "raw_bits": raw, "bit_count": len(raw) * 8}
            self.assertEqual(evidence.inspect(row, evidence.ROUTES[key]), (0, Counter(), {}))
        for raw in (b"\x02\0\x01", b"\x02\0\x02", b"\x02\0\0\0"):
            row = {"field_name": key[1], "raw_bits": raw, "bit_count": len(raw) * 8}
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                evidence.inspect(row, evidence.ROUTES[key])

    def test_blind_sparse_delta_decodes_null_actor(self):
        key = next(key for key in evidence.ROUTES if key[1] == "ActiveBlinds")
        raw = b"\x02\x02\x18\x10\0\0\0"
        row = {"field_name": key[1], "raw_bits": raw, "bit_count": len(raw) * 8}
        count, members, children = evidence.inspect(row, evidence.ROUTES[key])
        self.assertEqual(count, 1)
        self.assertEqual(members, Counter({(11, 8): 1}))
        self.assertEqual(children, {"ActiveBlinds[0].CausingActor": (11, 8, b"\0", "value_i64", 0)})
        for altered in (raw + b"\0", raw[:4] + b"\x01" + raw[5:]):
            with self.subTest(raw=altered), self.assertRaises(ValueError):
                evidence.inspect({**row, "raw_bits": altered, "bit_count": len(altered) * 8}, evidence.ROUTES[key])

    def test_repeated_indices_and_padded_intpacked_cannot_pass_as_sparse_updates(self):
        root = evidence.BLINDS
        first = [(3, 32, bytes(4))]
        second = [(4, 64, bytes(8))]
        good, width = array([(0, first)])
        for raw, count in (array([(0, first), (0, second)]), array([(0, []), (0, [])]),
                           (bytes((good[0] | 1, 0)) + good[1:], width + 8),
                           array([(0, [(11, 16, b"\\x03\\x00")])])):
            row = {"field_name": root[1], "raw_bits": raw, "bit_count": count}
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                evidence.inspect(row, evidence.ROUTES[root])

    def test_complete_path_point_consumes_entire_window(self):
        key = next(key for key in evidence.ROUTES if "NetworkedProjectilePath" in key[1])
        count, members, children = evidence.inspect(path_point(), evidence.ROUTES[key])
        self.assertEqual(count, 1)
        self.assertEqual(members, Counter({(1, 32): 1, (2, 192): 1, (3, 192): 1}))
        self.assertEqual(len(children), 3)

    def test_changed_width_unknown_handle_and_suffix_are_rejected(self):
        key = next(key for key in evidence.ROUTES if "NetworkedProjectilePath" in key[1])
        spec = evidence.ROUTES[key]
        for row in (
            path_point(((1, 32), (2, 184), (3, 192))),
            path_point(((1, 32), (4, 192), (3, 192))),
            {**path_point(), "raw_bits": path_point()["raw_bits"] + b"\0", "bit_count": path_point()["bit_count"] + 8},
        ):
            with self.subTest(row=row["bit_count"]), self.assertRaises(ValueError):
                evidence.inspect(row, spec)

    def test_missing_terminator_or_truncated_member_is_rejected(self):
        key = next(key for key in evidence.ROUTES if "NetworkedProjectilePath" in key[1])
        spec = evidence.ROUTES[key]
        row = path_point()
        for width in (row["bit_count"] - 1, row["bit_count"] - 8, 16):
            with self.subTest(width=width), self.assertRaises(ValueError):
                evidence.inspect({**row, "bit_count": width}, spec)

    def test_missing_member_and_zero_width_unknown_are_rejected(self):
        key = next(key for key in evidence.ROUTES if "NetworkedProjectilePath" in key[1])
        spec = evidence.ROUTES[key]
        for row in (
            path_point(((1, 32), (2, 192))),
            path_point(((1, 32), (2, 192), (3, 192), (4, 0))),
        ):
            with self.subTest(raw=row["raw_bits"]), self.assertRaises(ValueError):
                evidence.inspect(row, spec)

    def test_a_payload_shorter_than_its_bit_count_is_a_reported_failure(self):
        """main() reports each row's ValueError and moves on; an `assert` would
        escape that handler, and vanish under `python -O`."""
        key = next(key for key in evidence.ROUTES if key[1] == "ActiveBlinds")
        row = {"field_name": key[1], "raw_bits": b"\x02", "bit_count": 16}
        with self.assertRaisesRegex(ValueError, "bit_count"):
            evidence.inspect(row, evidence.ROUTES[key])

    def test_an_int_packed_fifth_byte_past_32_bits_is_refused(self):
        """Only four bits of the fifth byte fit in a u32, the limit vrf-bitio
        and validate_type_evidence enforce."""
        self.assertEqual(evidence.Bits(b"\xff\xff\xff\xff\x1e", 40).int_packed(), 0xFFFFFFFF)
        with self.assertRaisesRegex(ValueError, "IntPacked"):
            evidence.Bits(b"\xff\xff\xff\xff\x20", 40).int_packed()

    def test_typed_comparison_fails_if_children_disappear_or_go_null(self):
        key = next(key for key in evidence.ROUTES if "NetworkedProjectilePath" in key[1])
        row = path_point()
        row.update({"time_ms": 1, "packet_id": 2, "channel_index": 3,
                    "actor_net_guid": 4, "object_net_guid": 5, "group_path": key[0]})
        _, _, expected = evidence.inspect(row, evidence.ROUTES[key])
        with self.assertRaisesRegex(ValueError, "emitted children"):
            evidence.compare_children(row, expected, [])
        emitted = []
        for name, (handle, width, raw, column, value) in expected.items():
            child = {key: row[key] for key in (
                "time_ms", "packet_id", "channel_index", "actor_net_guid", "object_net_guid", "group_path")}
            child.update({"field_name": name, "handle": 0, "compatible_checksum": None,
                          "bit_count": width, "raw_bits": raw, "value_i64": None,
                          "value_f64": None, "value_bool": None, "value_str": None})
            if column == "value_str" and isinstance(value, tuple):
                child[column] = "(" + ",".join(str(v) for v in value) + ")"
            else:
                child[column] = value
            emitted.append(child)
        evidence.compare_children(row, expected, emitted)
        evidence.compare_children(dict(row, handle=8), expected, [dict(c, handle=8) for c in emitted])
        first, vector = emitted[0], next(c for c in emitted if c["value_str"] is not None)
        others = [("time_ms", 9), ("packet_id", 9), ("channel_index", 9), ("actor_net_guid", 9),
                  ("object_net_guid", 9), ("group_path", "/Other")]
        cases = [(first, "field_name", "Other", "child path"),
                 *((first, column, value, "context differs") for column, value in others),
                 (first, "handle", 3, "wrong exported handle"),
                 (first, "compatible_checksum", 1, "top-level checksum"),
                 (first, "bit_count", 1, "raw window"), (first, "raw_bits", b"?", "raw window"),
                 (first, "value_f64", -1.0, "value -1.0 !="),
                 (first, "packet_id", 2.0, "packet_id|context"),
                 (first, "handle", False, "handle"),
                 (first, "bit_count", 32.0, "raw window"),
                 (first, "value_f64", False, "value_f64|value"),
                 (first, "value_f64", -0.0, "value"),
                 (vector, "value_str", "(-0,0,0)", "vector"),
                 (vector, "value_str", 123, "malformed vector"),
                 (vector, "value_str", "1,2,3", "malformed vector"),
                 (vector, "value_str", "(9,9,9)", "vector .* !="),
                 (first, "value_i64", 1, "multiple typed columns")]
        for child, column, value, message in cases:
            with (self.subTest(column=column, value=value), mock.patch.dict(child, {column: value}),
                  self.assertRaisesRegex(ValueError, message)):
                evidence.compare_children(row, expected, emitted)
        evidence.compare_children(row, expected, emitted)
        emitted[0]["value_f64"] = None
        with self.assertRaisesRegex(ValueError, "null typed value"):
            evidence.compare_children(row, expected, emitted)


PATH_KEY = next(key for key in evidence.ROUTES if "NetworkedProjectilePath" in key[1])
#: Independent literal manifest declaration for the path parameter group.
PATH_DECLARATION = (
    (0, "NetworkedProjectilePath", 2930105559),
    (1, "Timestamp", 428236735),
    (2, "248", 3297288707),
    (3, "Velocity", 3164680651),
)
CONTEXT = {"time_ms": 1, "packet_id": 2, "channel_index": 3, "actor_net_guid": 4, "object_net_guid": 5}


def export_rows(parent):
    """A path parent preceded by its emitted children, as vrfkit writes them."""
    _, _, expected = evidence.inspect(parent, evidence.ROUTES[PATH_KEY])
    rows = []
    for name, (_handle, width, raw, column, value) in expected.items():
        child = {"field_name": name, "handle": 1, "compatible_checksum": None,
                 "bit_count": width, "raw_bits": raw}
        child[column] = "(0,0,0)" if isinstance(value, tuple) else value
        rows.append(child)
    return rows + [{**parent, "handle": 1, "compatible_checksum": PATH_KEY[2]}]


def manifest_text(declaration=None, declared=True, groups=None):
    fields = declaration or [
        {"handle": h, "name": n, "compatible_checksum": c} for h, n, c in PATH_DECLARATION]
    if groups is None:
        groups = [{"path": evidence.PATH_GROUP, "fields": fields}] if declared else []
    return json.dumps({"net_field_export_groups": groups})


def write_export(export, rows, manifest, *, row_group_size=None):
    if manifest is not None:
        (export / "manifest.json").write_text(manifest, encoding="utf-8")
    types = {"compatible_checksum": pa.uint32(), "bit_count": pa.uint32(), "raw_bits": pa.binary(),
             "handle": pa.uint32(), "field_name": pa.string(), "value_i64": pa.int64(),
             "value_f64": pa.float64(), "value_bool": pa.bool_(), "value_str": pa.string()}
    pq.write_table(pa.table({
        "group_path": [r.get("group_path", PATH_KEY[0]) for r in rows],
        **{name: [value] * len(rows) for name, value in CONTEXT.items()},
        **{name: pa.array([row.get(name) for row in rows], kind) for name, kind in types.items()},
    }), export / "fields.parquet", row_group_size=row_group_size)


def run_main(rows, declared=True, flags=("--compare-typed", "--require-routes"), declaration=None, groups=None):
    """main() over one synthetic export: `(exit code, stdout)`."""
    with tempfile.TemporaryDirectory() as directory:
        export = Path(directory)
        write_export(export, rows, manifest_text(declaration, declared, groups))
        return run_cli(evidence.main, export, *flags)[:2]


BLIND_MEMBERS = (("BlindId", 2836858544), ("EffectID", 3321413110), ("SourceID", 4130766059),
                 ("bLocalEffect", 2802682995), ("bTransient", 815378154), ("InitialDuration", 1370668337),
                 ("StartNetMovementTime", 2358118895), ("BlindConfig", 4121438116), ("CausingActor", 2370661694))


def blind_export(export, effect_handle, source_handle, hardcoded_source=False):
    """One ActiveBlinds element (EffectID and SourceID) under the given handles."""
    handles = dict(zip((name for name, _ in BLIND_MEMBERS), (3, 4, 5, 6, 7, 8, 9, 10, 11)))
    handles.update(EffectID=effect_handle, SourceID=source_handle)
    if hardcoded_source:  # an engine name: flag bit, then its IntPacked index
        source, width = BitWriter().write(1, 1).write(0, 8), 9
    else:
        source, width = BitWriter().write(0, 1).write(29, 32), 297
        source.raw(b"a" * 28 + b"\0", 232).write(0, 32)
    raw, count = array([(0, [(effect_handle, 64, (7).to_bytes(8, "little")),
                             (source_handle, width, source.to_bytes()[0])])])
    declared = [{"handle": 2, "name": "ActiveBlinds", "compatible_checksum": evidence.BLINDS[2]}]
    declared += [{"handle": handles[n], "name": n, "compatible_checksum": c} for n, c in BLIND_MEMBERS]
    (export / "manifest.json").write_text(
        json.dumps({"net_field_export_groups": [{"path": evidence.BLINDS[0], "fields": declared}]}),
        encoding="utf-8")
    pq.write_table(pa.table({
        "group_path": [evidence.BLINDS[0]], "field_name": ["ActiveBlinds"],
        "compatible_checksum": pa.array([evidence.BLINDS[2]], pa.uint32()),
        "bit_count": pa.array([count], pa.uint32()), "raw_bits": pa.array([raw], pa.binary()),
    }), export / "fields.parquet")
    return export


class MainTests(TempDirTestCase):
    def test_shape_gate_retains_the_count_of_readable_parents(self):
        export = blind_export(self.tmp(), 4, 5)
        path = export / "fields.parquet"
        table = read_parquet(path)
        row = table.to_pylist()[0]
        for raw, status in [(bytes([2, 0]), "blind_profile_missing_zero"), (bytes([2, 0, 0]), "measured")]:
            parent = dict(row, raw_bits=raw, bit_count=len(raw) * 8)
            pq.write_table(pa.Table.from_pylist([parent], schema=table.schema), path)
            for strict in (False, True):
                args = ["--require-blind-shape"] if strict else []
                code, out, _ = run_cli(evidence.main, export, *args)
                self.assertEqual(code, int(strict and status != "measured"))
                self.assertIn("'ActiveBlinds': 1", out)
                self.assertIn(status, out)

    def test_a_hardcoded_source_name_is_read_at_its_own_width(self):
        export = blind_export(self.tmp(), effect_handle=5, source_handle=4, hardcoded_source=True)
        code, out, err = run_cli(evidence.main, export)
        self.assertEqual(code, 0, out + err)
        self.assertIn("('ActiveBlinds', 4, 9): 1", out)

    def test_relevant_rows_reads_dictionary_columns_in_physical_order(self):
        parent = path_point()
        child = PATH_KEY[1] + "[0].ElapsedSeconds"
        with tempfile.TemporaryDirectory() as directory:
            export = Path(directory)
            pq.write_table(pa.table({
                "group_path": pa.array([PATH_KEY[0]] * 4, pa.string()).dictionary_encode(),
                "field_name": pa.array([child, None, "Other", parent["field_name"]], pa.string()).dictionary_encode(),
                "compatible_checksum": pa.array([None, None, None, PATH_KEY[2]], pa.uint32()),
                "bit_count": pa.array([parent["bit_count"]] * 4, pa.uint32()),
                "raw_bits": pa.array([parent["raw_bits"]] * 4, pa.binary()),
                "handle": pa.array([1] * 4, pa.uint32()),
            }), export / "fields.parquet")
            base = ["group_path", "field_name", "compatible_checksum", "bit_count", "raw_bits"]
            plain = list(evidence.relevant_rows(export, False))
            self.assertEqual([row["field_name"] for row in plain], [parent["field_name"]])
            self.assertEqual(list(plain[0]), base)
            typed = list(evidence.relevant_rows(export, True))
            self.assertEqual([row["field_name"] for row in typed], [child, parent["field_name"]])
            self.assertEqual(list(typed[0]), base + ["handle"])

    def test_children_pair_with_the_parent_after_them(self):
        rows = export_rows(path_point())
        code, out = run_main(rows)
        self.assertIn("rows={'ActiveBlinds': 0, 'MulticastSetPath.NetworkedProjectilePath': 1} "
                      "elements={'MulticastSetPath.NetworkedProjectilePath': 1} "
                      "typed_children={'ActiveBlinds': 0, 'MulticastSetPath.NetworkedProjectilePath': 3}", out)
        self.assertIn("missing observed route", out)  # --require-routes: no ActiveBlinds row
        self.assertEqual(code, 1)
        self.assertEqual(run_main(rows, flags=["--compare-typed"])[0], 0)
        self.assertNotIn("orphan", out)
        self.assertNotIn("declaration", out)

    def test_filtered_out_row_breaks_physical_child_adjacency(self):
        rows = export_rows(path_point())
        for position in (1, 2, 3):
            with self.subTest(position=position):
                gap = dict(rows[0], field_name="Unrelated")
                code, out = run_main([*rows[:position], gap, *rows[position:]], flags=["--compare-typed"])
                self.assertEqual(code, 1)
                self.assertIn("noncontiguous array children", out)

    def test_empty_blind_delta_between_triples_but_never_inside_one(self):
        groups = json.loads(manifest_text())["net_field_export_groups"]
        path, label, crc = evidence.BLINDS
        members = [(label, crc), *BLIND_MEMBERS]
        groups.append({"path": path, "fields": [
            dict(handle=h, name=n, compatible_checksum=c) for h, (n, c) in enumerate(members, 2)]})
        empty = dict(group_path=path, field_name=label, compatible_checksum=crc,
                     handle=2, bit_count=16, raw_bits=b"\x02\0")
        rows = export_rows(path_point())
        code, out = run_main([*rows, empty, *rows], groups=groups)
        self.assertEqual(code, 0, out)
        code, out = run_main([*rows[:-1], empty, rows[-1]], groups=groups)
        self.assertEqual(code, 1)
        self.assertIn("noncontiguous array children", out)

    def test_adjacent_parents_can_span_batches_and_row_groups(self):
        directory = self.tmp()
        rows = export_rows(path_point())
        write_export(directory, rows + rows, manifest_text(), row_group_size=3)
        select = evidence.iter_selected
        with mock.patch.object(evidence, "iter_selected",
                               side_effect=lambda *a, **kw: select(*a, **kw, batch_size=1)):
            code, out, err = run_cli(evidence.main, directory, "--compare-typed")
        self.assertEqual((code, err), (0, ""), out)
        self.assertIn("NetworkedProjectilePath': 6", out)

    def test_bad_checksum_beside_a_good_parent_cannot_disappear(self):
        parent = export_rows(path_point())[-1]
        for checksum in (None, 0, PATH_KEY[2] - 1):
            with self.subTest(checksum=checksum):
                code, out = run_main([parent, dict(parent, compatible_checksum=checksum)], flags=())
                self.assertEqual(code, 1, out)
                self.assertIn("checksum", out)

    def test_a_typed_parent_cannot_verify_the_emitted_children(self):
        rows = export_rows(path_point())
        rows[-1]["value_bool"] = False
        code, out = run_main(rows, flags=("--compare-typed",))
        self.assertEqual(code, 1, out)
        self.assertIn("parent", out)

    def test_float_parent_context_and_keys_cannot_validate_by_numeric_equality(self):
        export = self.tmp()
        write_export(export, export_rows(path_point()), manifest_text())
        path = export / "fields.parquet"
        table = read_parquet(path)
        for key in (*CONTEXT, "handle", "compatible_checksum"):
            with self.subTest(key=key):
                index = table.column_names.index(key)
                pq.write_table(table.set_column(index, key, table[key].cast(pa.float64())), path)
                code, out, err = run_cli(evidence.main, export, "--compare-typed")
                self.assertEqual(code, 1, out + err)
                self.assertIn(key, out)

    def test_an_orphan_child_and_a_missing_declaration_fail(self):
        rows = export_rows(path_point())
        code, out = run_main(rows + rows[:1], declared=False)
        self.assertEqual(code, 1)
        self.assertIn("orphan children: {'ActiveBlinds': 0, 'MulticastSetPath.NetworkedProjectilePath': 1}", out)
        self.assertIn(f"declaration mismatch: '{evidence.PATH_GROUP}'", out)

    def test_malformed_manifests_fail_without_a_traceback(self):
        cases = (
            *malformed_manifests({"net_field_export_groups": []}),
            ("non-list groups", '{"net_field_export_groups": 5}'),
            ("non-dict group", '{"net_field_export_groups": [1]}'),
            ("non-string path", json.dumps({"net_field_export_groups": [{"path": 5, "fields": []}]})),
            ("non-dict field", json.dumps({"net_field_export_groups": [
                {"path": evidence.PATH_GROUP, "fields": [1]}]})),
            ("missing manifest", None),
        )
        with tempfile.TemporaryDirectory() as directory:
            export = Path(directory)
            write_export(export, [], None)
            for label, manifest in cases:
                with self.subTest(label=label):
                    path = export / "manifest.json"
                    if manifest is None:
                        path.unlink()
                    else:
                        path.write_text(manifest, encoding="utf-8")
                    code, out, err = run_cli(evidence.main, export)
                    self.assertEqual(code, 1)
                    self.assertIn("declaration mismatch", out)
                    self.assertNotIn("Traceback", out + err)

    def test_a_malformed_manifest_does_not_stop_later_exports(self):
        with tempfile.TemporaryDirectory() as directory:
            bad, good = Path(directory) / "bad", Path(directory) / "\u754c"
            bad.mkdir()
            good.mkdir()
            write_export(bad, [], "[]")
            write_export(good, export_rows(path_point()), manifest_text())
            code, out, err = run_cli(evidence.main, bad, good, "--compare-typed", encoding="cp1252")
        self.assertEqual(code, 1)
        self.assertNotIn("Traceback", out + err)
        self.assertIn(f"{bad}: rows=", out)
        self.assertIn(r"\u754c: rows=", out)
        self.assertIn("'MulticastSetPath.NetworkedProjectilePath': 1", out)

    def test_blind_members_are_mapped_by_declared_name_not_handle(self):
        """11.06 declares SourceID at handle 4 and EffectID at 5; 13.x swaps them."""
        for handles in ((4, 5), (5, 4)):
            with self.subTest(effect=handles[0], source=handles[1]):
                code, out, err = run_cli(evidence.main, blind_export(self.tmp(), *handles))
                self.assertEqual(code, 0, out + err)
                self.assertIn("'ActiveBlinds': 1", out)

    def test_a_blind_member_declared_at_two_handles_is_refused(self):
        export = blind_export(self.tmp(), 4, 5)
        manifest = json.loads((export / "manifest.json").read_text(encoding="utf-8"))
        fields = manifest["net_field_export_groups"][0]["fields"]
        source = next(f for f in fields if f["name"] == "SourceID")
        fields.append({**source, "handle": 12})
        (export / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
        code, out, err = run_cli(evidence.main, export)
        self.assertEqual(code, 1, out + err)
        self.assertIn("declared 2 times", out + err)

    def test_no_route_row_in_any_export_is_not_a_pass(self):
        root = self.tmp()
        write_export(root, [], manifest_text())
        code, out, _ = run_cli(evidence.main, root)
        self.assertEqual(code, 2, out)
        self.assertIn("nothing was checked", out)
        self.assertEqual(run_cli(evidence.main, root, "--require-routes")[0], 1)

    def test_an_unreadable_export_does_not_stop_later_exports(self):
        empty, good = self.tmp(), self.tmp()
        (empty / "manifest.json").write_text(manifest_text(), encoding="utf-8")
        write_export(good, export_rows(path_point()), manifest_text())
        code, out, err = run_cli(evidence.main, empty, good)
        self.assertEqual(code, 1, out)
        self.assertNotIn("Traceback", out + err)
        self.assertIn(f"{good}: rows=", out)

    def test_the_pinned_path_declarations_match_the_literal_manifest(self):
        self.assertEqual(
            {h: (n, c) for h, (n, c) in evidence.DECLARATIONS[PATH_KEY[1]][2].items()},
            {h: (n, c) for h, n, c in PATH_DECLARATION})

    def test_a_changed_path_member_declaration_fails(self):
        rows = export_rows(path_point())
        for handle in (1, 2, 3):
            with self.subTest(handle=handle):
                fields = [
                    {"handle": h, "name": n, "compatible_checksum": c}
                    for h, n, c in PATH_DECLARATION]
                fields[handle]["name"] = "Other"
                code, out = run_main(rows, flags=["--compare-typed"], declaration=fields)
                self.assertEqual(code, 1)
                self.assertIn(f"declaration mismatch: MulticastSetPath handle {handle}", out)

    def test_children_in_the_wrong_order_are_not_counted(self):
        rows = export_rows(path_point())
        code, out = run_main([rows[1], rows[0], *rows[2:]])
        self.assertEqual(code, 1)
        self.assertIn("child path", out)
        self.assertIn("typed_children={'ActiveBlinds': 0, 'MulticastSetPath.NetworkedProjectilePath': 0}", out)

    def test_ambiguous_or_coerced_path_declarations_fail(self):
        rows = export_rows(path_point())
        good = [{"handle": h, "name": n, "compatible_checksum": c} for h, n, c in PATH_DECLARATION]
        base = {"path": evidence.PATH_GROUP}
        def edit(match, **changes):
            return [{**f, **changes} if f["handle"] == match else f for f in good]
        cases = (
            ("duplicate group", [{**base, "fields": edit(1, name="Other")}, {**base, "fields": good}]),
            ("duplicate handle", [{**base, "fields": edit(1, name="Other") + good[1:2]}]),
            ("bool handle", [{**base, "fields": edit(1, handle=True)}]),
            ("float handle", [{**base, "fields": edit(1, handle=1.0)}]),
            ("integral float checksum", [{**base, "fields": edit(1, compatible_checksum=float(good[1]["compatible_checksum"]))}]),
        )
        for label, groups in cases:
            with self.subTest(label=label):
                code, out = run_main(rows, flags=["--compare-typed"], groups=groups)
                self.assertEqual(code, 1, out)
                self.assertIn("declaration mismatch", out)
