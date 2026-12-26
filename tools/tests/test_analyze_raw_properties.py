"""Tests for the identifier-redacted raw-property corpus inventory."""
from __future__ import annotations

import io
import json
import subprocess
import unittest
from collections import Counter
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq


from support import TempDirTestCase, malformed_manifests, run_cli, write_rows
import analyze_raw_properties as raw_inventory


SCHEMA = pa.schema(
    [
        pa.field("packet_id", pa.uint32(), nullable=False),
        pa.field("channel_index", pa.uint32(), nullable=False),
        pa.field("actor_net_guid", pa.uint32(), nullable=False),
        pa.field("object_net_guid", pa.uint32(), nullable=True),
        pa.field("group_path", pa.string(), nullable=False),
        pa.field("handle", pa.uint32(), nullable=False),
        pa.field("field_name", pa.string(), nullable=True),
        pa.field("compatible_checksum", pa.uint32(), nullable=True),
        pa.field("bit_count", pa.uint32(), nullable=False),
        pa.field("raw_bits", pa.binary(), nullable=True),
        pa.field("value_i64", pa.int64(), nullable=True),
        pa.field("value_f64", pa.float64(), nullable=True),
        pa.field("value_bool", pa.bool_(), nullable=True),
        pa.field("value_str", pa.string(), nullable=True),
    ]
)


def row(
    *,
    packet: int,
    group: str | None,
    handle: int,
    name: str | None,
    bits: int,
    raw: bytes | None,
    value_i64: int | None = None,
) -> dict:
    return {
        "packet_id": packet,
        "channel_index": 2,
        "actor_net_guid": 3,
        "object_net_guid": 4,
        "group_path": group,
        "handle": handle,
        "field_name": name,
        "compatible_checksum": None,
        "bit_count": bits,
        "raw_bits": raw,
        "value_i64": value_i64,
        "value_f64": None,
        "value_bool": None,
        "value_str": None,
    }


class AnalyzeExportTests(TempDirTestCase):
    def _write_export(self, root: Path, rows: list[dict], *, schema=SCHEMA, dictionary=False) -> None:
        (root / "manifest.json").write_text(
            json.dumps({"replay_build": "++Ares-Core+release-13.04"}),
            encoding="utf-8",
        )
        write_rows(root / "fields.parquet", rows, schema,
                   dictionary=("group_path", "field_name", "value_str", "value_i64", "handle", "bit_count")
                   if dictionary else ())

    def test_malformed_manifest_is_rejected(self):
        root = self.tmp()
        self._write_export(root, [])
        manifest = root / "manifest.json"
        self.assertEqual(raw_inventory.analyze_export(root, raw_inventory.Inventory(), 1), "13.04")
        valid = json.loads(manifest.read_bytes())
        cases = (*malformed_manifests(valid), ("nested build", json.dumps({"replay_build": [valid]})))
        for label, text in cases:
            with self.subTest(label=label):
                manifest.write_text(text, encoding="utf-8")
                with self.assertRaises(ValueError):
                    raw_inventory.analyze_export(root, raw_inventory.Inventory(), 1)

    def test_counts_only_unnamed_replicated_properties(self):
        rows = [
            row(packet=1, group="/private/group", handle=1, name="Typed", bits=8,
                raw=b"\x05", value_i64=5),
            row(packet=2, group="/private/group", handle=2, name="NamedRaw", bits=8,
                raw=b"\x06"),
            row(packet=3, group="/private/group", handle=3, name=None, bits=3,
                raw=b"\x00"),
            row(packet=4, group="/private/group", handle=3, name=None, bits=3,
                raw=b"\x05"),
            # RPC rows are not replicated properties and must not enter this tally.
            row(packet=5, group="/private/Rpc_ClassNetCache", handle=4, name=None,
                bits=8, raw=b"\xff"),
        ]
        root = self.tmp()
        self._write_export(root, rows)
        inventory = raw_inventory.Inventory()
        build = raw_inventory.analyze_export(root, inventory, replay_ordinal=1)

        self.assertEqual(build, "13.04")
        self.assertEqual(inventory.field_rows[build], 5)
        self.assertEqual(inventory.property_rows[build], 4)
        self.assertEqual(inventory.property_raw_only_rows[build], 3)
        self.assertEqual(inventory.named_raw_only_rows[build], 1)
        self.assertEqual(inventory.unnamed_rows[build], 2)
        self.assertEqual(inventory.unnamed_raw_rows[build], 2)
        self.assertEqual(inventory.unnamed_zero_rows[build], 1)
        self.assertEqual(inventory.unnamed_checksum_rows[build], 0)
        self.assertEqual(inventory.unnamed_sentinel_handle_rows[build], 0)
        self.assertEqual(inventory.unnamed_wrong_length_rows[build], 0)
        self.assertEqual(inventory.unnamed_widths[build], Counter({3: 2}))
        self.assertEqual(len(inventory.signatures), 1)
        recurrence = next(iter(inventory.signatures.values()))
        self.assertEqual(recurrence.rows, 2)
        self.assertEqual(recurrence.rows_by_build, Counter({"13.04": 2}))
        self.assertTrue(recurrence.payload_varied)

    def test_rpc_rows_of_an_unresolved_group_are_not_properties(self):
        """An unresolved ClassNetCache block keeps its leaf's bare group name."""
        rows = [row(packet=1, group="Leaf", handle=2**32 - 1, bits=8, raw=b"\x01",
                    name="__vrfkit_unresolved_class_net_cache_payload__"),
                row(packet=2, group="Leaf", handle=7, bits=8, raw=b"\x02", name="_cnc_h7"),
                row(packet=3, group="Leaf", handle=1, bits=8, raw=b"\x03", name="Real"),
                row(packet=4, group="Leaf", handle=2, bits=8, raw=b"\x04", name=None)]
        root = self.tmp()
        self._write_export(root, rows)
        inventory = raw_inventory.Inventory()
        build = raw_inventory.analyze_export(root, inventory, 1)
        self.assertEqual((inventory.field_rows[build], inventory.property_rows[build],
                          inventory.named_raw_only_rows[build], inventory.unnamed_raw_rows[build]),
                         (4, 2, 1, 1))

    def test_dictionary_columns_and_multiple_batches_keep_nulls_and_totals(self):
        group, rpc = "/private/group", "/private/Rpc_ClassNetCache"
        rows = [
            row(packet=1, group=group, handle=1, name="Named", bits=8,
                raw=b"\x00", value_i64=5),
            row(packet=2, group=group, handle=2**32 - 1, name=None, bits=3,
                raw=b"\x00"),
            row(packet=3, group=group, handle=2, name=None, bits=8, raw=b"\x05"),
            row(packet=4, group=rpc, handle=3, name=None, bits=8, raw=b"\xff"),
            row(packet=5, group=group, handle=3, name=None, bits=9, raw=b"\x01"),
            row(packet=6, group=group, handle=4, name=None, bits=8, raw=None),
        ]
        rows[1]["compatible_checksum"] = 77
        root = self.tmp()
        self._write_export(root, rows, dictionary=True)

        batches = []
        original = pq.ParquetFile.iter_batches

        def small_batches(self, *args, **kwargs):
            kwargs["batch_size"] = 2
            for batch in original(self, *args, **kwargs):
                batches.append(batch.num_rows)
                yield batch

        inventory = raw_inventory.Inventory()
        with mock.patch.object(pq.ParquetFile, "iter_batches", small_batches):
            build = raw_inventory.analyze_export(root, inventory, replay_ordinal=1)

        self.assertEqual(batches, [2, 2, 2])
        self.assertEqual(inventory.field_rows[build], 6)
        self.assertEqual(inventory.property_rows[build], 5)
        self.assertEqual(inventory.property_raw_only_rows[build], 3)
        self.assertEqual(inventory.named_raw_only_rows[build], 0)
        self.assertEqual(inventory.unnamed_rows[build], 4)
        self.assertEqual(inventory.unnamed_typed_rows[build], 0)
        self.assertEqual(inventory.unnamed_without_raw_rows[build], 1)
        self.assertEqual(inventory.unnamed_raw_rows[build], 3)
        self.assertEqual(inventory.unnamed_wrong_length_rows[build], 1)
        self.assertEqual(inventory.unnamed_zero_rows[build], 1)
        self.assertEqual(inventory.unnamed_byte_aligned_rows[build], 1)
        self.assertEqual(inventory.unnamed_checksum_rows[build], 1)
        self.assertEqual(inventory.unnamed_sentinel_handle_rows[build], 1)
        self.assertEqual(inventory.unnamed_widths[build], Counter({3: 1, 8: 1, 9: 1}))
        self.assertEqual(inventory.integrity_failures, 2)
        self.assertEqual(len(inventory.signatures), 3)
        self.assertEqual(len(inventory.block_shapes), 3)

    def test_null_group_path_is_rejected_before_counting(self):
        rows = [row(packet=1, group=None, handle=1, name=None, bits=8, raw=b"\x00")]
        schema = SCHEMA.set(SCHEMA.get_field_index("group_path"), pa.field("group_path", pa.string()))
        for dictionary in (False, True):
            with self.subTest(dictionary=dictionary):
                root = self.tmp()
                self._write_export(root, rows, schema=schema, dictionary=dictionary)
                inventory = raw_inventory.Inventory()
                with self.assertRaisesRegex(ValueError, "null group_path"):
                    raw_inventory.analyze_export(root, inventory, 1)
                self.assertEqual(inventory.field_rows["13.04"], 0)

    def test_unnamed_update_keys_and_bit_lengths_must_be_exact_unsigned_integers(self):
        base = row(packet=1, group="/G", handle=1, name=None, bits=1, raw=b"\1")
        columns = ("packet_id", "channel_index", "actor_net_guid", "object_net_guid",
                   "handle", "compatible_checksum", "bit_count")
        for name in columns:
            for typ, value in ((pa.float64(), 1.0), (pa.float64(), 1.5), (pa.bool_(), True),
                               (pa.int64(), -1), (pa.int64(), 1 << 32)):
                root = self.tmp()
                schema = SCHEMA.set(SCHEMA.get_field_index(name), pa.field(name, typ))
                self._write_export(root, [dict(base, **{name: value})], schema=schema)
                with self.subTest(column=name, value=value), self.assertRaisesRegex(ValueError, name):
                    raw_inventory.analyze_export(root, raw_inventory.Inventory(), 1)

    def test_unnamed_payload_variation_compares_only_meaningful_bits(self):
        for second, varied in ((b"\xf8", False), (b"\xf9", True)):
            rows = [row(packet=i, group="/G", handle=9, name=None, bits=3, raw=value)
                    for i, value in enumerate((b"\0", second))]
            root = self.tmp()
            self._write_export(root, rows)
            inventory = raw_inventory.Inventory()
            build = raw_inventory.analyze_export(root, inventory, 1)
            with self.subTest(varied=varied):
                self.assertEqual(inventory.unnamed_zero_rows[build], 2 - varied)
                signature, = inventory.signatures.values()
                self.assertEqual(signature.payload_varied, varied)
                self.assertEqual(inventory.integrity_failures, 0)

    def test_missing_raw_bits_is_a_visible_integrity_failure(self):
        rows = [
            row(packet=1, group="/private/group", handle=1, name=None, bits=0, raw=None)
        ]
        root = self.tmp()
        self._write_export(root, rows)
        inventory = raw_inventory.Inventory()
        raw_inventory.analyze_export(root, inventory, replay_ordinal=1)

        self.assertEqual(inventory.integrity_failures, 1)
        self.assertEqual(inventory.unnamed_raw_rows["13.04"], 0)

    def test_wrong_raw_byte_length_is_a_visible_integrity_failure(self):
        rows = [
            row(packet=1, group="/private/group", handle=1, name=None,
                bits=9, raw=b"\x01")
        ]
        root = self.tmp()
        self._write_export(root, rows)
        inventory = raw_inventory.Inventory()
        raw_inventory.analyze_export(root, inventory, replay_ordinal=1)

        self.assertEqual(inventory.integrity_failures, 1)
        self.assertEqual(inventory.unnamed_wrong_length_rows["13.04"], 1)

    def test_report_cannot_expose_structural_identifiers(self):
        private_group = "/private/account-derived/group"
        rows = [
            row(packet=991, group=private_group, handle=987654, name=None,
                bits=24, raw=b"\x01\x02\x03")
        ]
        root = self.tmp()
        self._write_export(root, rows)
        inventory = raw_inventory.Inventory()
        raw_inventory.analyze_export(root, inventory, replay_ordinal=1)

        report = raw_inventory.render_report(
            inventory,
            eligible_by_build=Counter({"13.04": 1}),
            selected_by_build=Counter({"13.04": 1}),
            excluded=0,
            recursive=False,
        )
        self.assertNotIn(private_group, report)
        self.assertNotIn("987654", report)
        self.assertNotIn("991", report)
        self.assertNotIn("010203", report)
        self.assertIn("24:1", report)

    def test_report_text_is_pinned(self):
        """Every line of the text report, from three exports over two builds.

        The fixture reaches each counter with a nonzero value, ties in the
        width and layout rankings (so their order is pinned too), an
        eligible build with nothing analyzed and an integrity failure; the
        empty report pins the other branch of every conditional line.
        """
        group, rpc = "/private/group", "/private/Rpc_ClassNetCache"
        exports = [
            ("13.04", [
                row(packet=1, group=group, handle=1, name="Typed", bits=8,
                    raw=b"\x05", value_i64=5),
                row(packet=1, group=group, handle=2, name="NamedRaw", bits=8, raw=b"\x06"),
                row(packet=2, group=group, handle=3, name=None, bits=3, raw=b"\x00"),
                row(packet=3, group=group, handle=3, name=None, bits=3, raw=b"\x05"),
                row(packet=3, group=group, handle=4, name=None, bits=16, raw=b"\x01\x02"),
                {**row(packet=4, group=group, handle=2**32 - 1, name=None, bits=8,
                       raw=b"\x07"), "compatible_checksum": 77},
                row(packet=5, group=rpc, handle=4, name=None, bits=8, raw=b"\xff"),
            ]),
            ("13.04", [row(packet=7, group=group, handle=3, name=None, bits=3, raw=b"\x05")]),
            ("13.05", [
                row(packet=9, group=group, handle=3, name=None, bits=3, raw=b"\x05"),
                row(packet=9, group=group, handle=5, name=None, bits=9, raw=b"\x01"),
                row(packet=10, group=group, handle=6, name=None, bits=8, raw=None),
                row(packet=11, group=group, handle=7, name=None, bits=8, raw=b"\x03",
                    value_i64=3),
            ]),
        ]
        inventory = raw_inventory.Inventory()
        td = self.tmp()
        for ordinal, (build, rows) in enumerate(exports, 1):
            root = td / str(ordinal)
            root.mkdir()
            (root / "manifest.json").write_text(
                json.dumps({"replay_build": f"++Ares-Core+release-{build}"}),
                encoding="utf-8",
            )
            pq.write_table(pa.Table.from_pylist(rows, schema=SCHEMA),
                           root / "fields.parquet")
            raw_inventory.analyze_export(root, inventory, replay_ordinal=ordinal)

        report = raw_inventory.render_report(
            inventory,
            eligible_by_build=Counter({"13.02": 2, "13.04": 2, "13.05": 1}),
            selected_by_build=Counter({"13.04": 2, "13.05": 1}),
            excluded=3,
            recursive=False,
        )
        self.assertEqual(report.splitlines(), [
            "=== Raw replicated-property inventory (identifier-redacted) ===",
            "corpus scope: 5 eligible replay(s); 3 replay(s) excluded by non-recursive discovery",
            "release-13.02: 2 eligible, 0 analyzed",
            "release-13.04: 2 eligible, 2 analyzed",
            "release-13.05: 1 eligible, 1 analyzed",
            "",
            "=== release-13.04 aggregate ===",
            "replays: 2",
            "field rows: 8",
            "replicated-property rows: 7",
            "raw-only property rows: 6 (85.71%)",
            "named raw-only / unnamed rows: 1 / 5",
            "unnamed rows preserving raw_bits: 5 (100.00%)",
            "unnamed typed / missing raw_bits: 0 / 0",
            "unnamed raw_bits with wrong byte length: 0",
            "unnamed rows with compatible checksum / sentinel handle: 1 / 1",
            "unnamed zero / nonzero payload rows: 1 / 4",
            "unnamed byte-aligned / non-byte-aligned rows: 2 / 3",
            "top unnamed widths (bits:rows): 3:3, 16:1, 8:1",
            "",
            "=== release-13.05 aggregate ===",
            "replays: 1",
            "field rows: 4",
            "replicated-property rows: 4",
            "raw-only property rows: 2 (50.00%)",
            "named raw-only / unnamed rows: 0 / 4",
            "unnamed rows preserving raw_bits: 3 (75.00%)",
            "unnamed typed / missing raw_bits: 1 / 1",
            "unnamed raw_bits with wrong byte length: 1",
            "unnamed rows with compatible checksum / sentinel handle: 0 / 0",
            "unnamed zero / nonzero payload rows: 0 / 3",
            "unnamed byte-aligned / non-byte-aligned rows: 1 / 2",
            "top unnamed widths (bits:rows): 3:1, 9:1, 8:1",
            "",
            "=== Anonymous structural recurrence ===",
            "field signatures: 5",
            "rows in repeated signatures: 4",
            "signatures seen in multiple replays / builds: 1 / 1",
            "repeated signatures with constant / varying payload: 0 / 1",
            "property updates containing unnamed rows: 6",
            "distinct unnamed layouts: 5",
            "updates in repeated layouts: 2",
            "layouts seen in multiple replays / builds: 1 / 0",
            "per-build structural reuse:",
            "  release-13.04: 3 signatures; 3/5 rows use a cross-build signature; "
            "3 layouts; 0/4 updates use a cross-build layout",
            "  release-13.05: 3 signatures; 1/3 rows use a cross-build signature; "
            "2 layouts; 0/2 updates use a cross-build layout",
            "top anonymous layouts (rank:updates,fields,replays,builds):",
            "  1:2,1,2,1",
            "  2:1,2,1,1",
            "  3:1,1,1,1",
            "  4:1,2,1,1",
            "  5:1,1,1,1",
            "",
            "integrity: FAIL -- unnamed property payload preservation violations: 2",
            "typing note: recurrence is structural evidence only; no field name or "
            "type is inferred.",
        ])

        empty = raw_inventory.render_report(
            raw_inventory.Inventory(),
            eligible_by_build=Counter({"13.04": 0}),
            selected_by_build=Counter(),
            excluded=0,
            recursive=True,
        )
        self.assertEqual(empty.splitlines(), [
            "=== Raw replicated-property inventory (identifier-redacted) ===",
            "corpus scope: 0 eligible replay(s); recursive",
            "release-13.04: 0 eligible, 0 analyzed",
            "",
            "=== Anonymous structural recurrence ===",
            "field signatures: 0",
            "rows in repeated signatures: 0",
            "signatures seen in multiple replays / builds: 0 / 0",
            "repeated signatures with constant / varying payload: 0 / 0",
            "property updates containing unnamed rows: 0",
            "distinct unnamed layouts: 0",
            "updates in repeated layouts: 0",
            "layouts seen in multiple replays / builds: 0 / 0",
            "per-build structural reuse:",
            "top anonymous layouts (rank:updates,fields,replays,builds):",
            "  none",
            "",
            "integrity: PASS -- every unnamed property row preserved exact-length raw_bits",
            "typing note: recurrence is structural evidence only; no field name or "
            "type is inferred.",
        ])

    def test_json_summary_is_versioned_and_cannot_expose_identifiers(self):
        private_group = "/private/account-derived/group"
        rows = [
            row(packet=991, group=private_group, handle=987654, name=None,
                bits=24, raw=b"\x01\x02\x03")
        ]
        root = self.tmp()
        self._write_export(root, rows)
        inventory = raw_inventory.Inventory()
        raw_inventory.analyze_export(root, inventory, replay_ordinal=1)

        document = raw_inventory.summary_document(
            inventory,
            eligible_by_build=Counter({"13.04": 1}),
            selected_by_build=Counter({"13.04": 1}),
            excluded=0,
            recursive=False,
        )
        encoded = json.dumps(document, sort_keys=True)
        self.assertEqual(document["schema_version"], 1)
        self.assertTrue(document["identifier_redacted"])
        self.assertFalse(document["typing_inference_performed"])
        self.assertNotIn(private_group, encoded)
        self.assertNotIn("987654", encoded)
        self.assertNotIn("991", encoded)
        self.assertNotIn("010203", encoded)
        self.assertEqual(
            document["builds"]["13.04"]["unnamed_widths_bits"], {"24": 1}
        )


class SamplingTests(unittest.TestCase):
    def test_sample_spans_size_range_without_duplicates(self):
        candidates = [
            raw_inventory.ReplayCandidate(Path(f"private-{i}.vrf"), "13.04", i)
            for i in range(10)
        ]
        sampled = raw_inventory.stratified_sample(candidates, 4)
        self.assertEqual([item.size for item in sampled], [0, 3, 6, 9])
        self.assertEqual(len({item.path for item in sampled}), 4)

    def test_single_sample_selects_median_size(self):
        candidates = [
            raw_inventory.ReplayCandidate(Path(f"private-{i}.vrf"), "13.02", i)
            for i in range(5)
        ]
        sampled = raw_inventory.stratified_sample(candidates, 1)
        self.assertEqual(sampled[0].size, 2)


class BuildTests(unittest.TestCase):
    def test_parse_build_ignores_other_version_numbers(self):
        text = "Replay version: 5.3.2\nBranch: ++Ares-Core+release-13.04"
        self.assertEqual(raw_inventory.parse_build(text), "13.04")

    def test_only_one_complete_branch_may_select_a_build(self):
        for text in ("Branch: prerelease-13.01", "Branch: release-13.01x", "Branch: release-13.01.1",
                     "Name: release-13.01", "Branch: release-13.01\nBranch: release-13.01",
                     "Branch: release-\u0661\u0663.01", "Branch: release-13.01\nBranch: unknown"):
            with self.subTest(text=text):
                self.assertIsNone(raw_inventory.parse_build(text))
        self.assertEqual(raw_inventory.parse_build("  Branch:   ++Ares-Core+release-china-13.11\r\n"),
                         "china-13.11")
        self.assertEqual(raw_inventory.parse_build("release-9.10"), "9.10")

    def test_non_ascii_digits_cannot_select_a_private_label(self):
        with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            raw_inventory.parse_args(["vrfkit", "corpus", "--build", "\u0661\u0663.01"])

    def test_parse_build_requires_release_label(self):
        self.assertIsNone(raw_inventory.parse_build("Replay version: 5.3.2"))

    def test_cli_rejects_non_numeric_build_label_before_it_can_be_printed(self):
        error = io.StringIO()
        with redirect_stderr(error), self.assertRaises(SystemExit):
            raw_inventory.parse_args(
                ["vrfkit", "corpus", "--build", "/private/replay-name"]
            )
        self.assertNotIn("/private/replay-name", error.getvalue())

    def test_build_help_states_the_default_builds(self):
        """--help names the builds a default run samples."""
        printed = io.StringIO()
        with redirect_stdout(printed), self.assertRaises(SystemExit):
            raw_inventory.parse_args(["--help"])
        text = " ".join(printed.getvalue().split())
        self.assertIn(f"(default: the newest {raw_inventory.DEFAULT_BUILD_COUNT} builds found)", text)

    def test_invalid_sampling_limits_cannot_change_the_selected_population(self):
        inputs = [raw_inventory.ReplayCandidate(Path("replay.vrf"), "13.04", 8)]
        for limit in (False, True, -1, 0, 1.0):
            with self.subTest(limit=limit):
                with self.assertRaises(ValueError):
                    raw_inventory.stratified_sample(inputs, limit)
                with self.assertRaises(ValueError):
                    raw_inventory.newest_builds(["13.04", "13.05"], limit)

    def test_the_default_builds_are_the_newest_by_number(self):
        """Compared as text, 9.10 would outrank 13.06 and 13.2 would outrank 13.10."""
        labels = ["13.06", "9.10", "12.10", "13.05", "11.06", "13.06", "10.01"]
        self.assertEqual(raw_inventory.newest_builds(labels), ("12.10", "13.05", "13.06"))
        self.assertEqual(raw_inventory.newest_builds(["13.10", "13.2", "13.06"], 2), ("13.06", "13.10"))

    def test_china_builds_parse_and_validate(self):
        text = "Branch: ++Ares-Core+release-china-13.11"
        self.assertEqual(raw_inventory.parse_build(text), "china-13.11")
        args = raw_inventory.parse_args(["vrfkit", "corpus", "--build", "china-13.11", "--build", "13.10"])
        self.assertEqual(args.builds, ["china-13.11", "13.10"])
        for bad in ("china-", "cn-13.11", "china-13", "13.11.1"):
            with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit, msg=bad):
                raw_inventory.parse_args(["vrfkit", "corpus", "--build", bad])

    def test_newest_builds_orders_by_region_then_number(self):
        """A regional label must not crash the numeric sort, and 13.10 still beats 13.9."""
        labels = ["13.9", "china-13.11", "13.10", "china-13.2", "12.10"]
        self.assertEqual(
            raw_inventory.newest_builds(labels, 3), ("13.10", "china-13.2", "china-13.11")
        )
        self.assertEqual(raw_inventory.newest_builds(["china-13.11"]), ("china-13.11",))
        self.assertEqual(
            raw_inventory.build_sort_key("china-13.11"), ("china", 13, 11)
        )
        self.assertEqual(raw_inventory.build_sort_key("13.04"), ("", 13, 4))


class SubprocessTimeoutTests(TempDirTestCase):
    def test_inspect_and_export_pass_a_timeout(self):
        replay = raw_inventory.ReplayCandidate(Path("private.vrf"), "13.04", 1)
        with mock.patch.object(raw_inventory.subprocess, "run") as run:
            run.return_value = subprocess.CompletedProcess([], 0, stdout="Branch: release-13.04", stderr="")
            self.assertEqual(raw_inventory.inspect_build(Path("vrfkit"), replay.path), "13.04")
            self.assertEqual(run.call_args.kwargs["timeout"], raw_inventory.INSPECT_TIMEOUT_SECONDS)
            run.return_value = subprocess.CompletedProcess([], 1, stdout="", stderr="")
            with self.assertRaises(RuntimeError):
                raw_inventory.export_and_analyze(
                    Path("vrfkit"), replay, raw_inventory.Inventory(), 1
                )
            self.assertEqual(run.call_args.kwargs["timeout"], raw_inventory.EXPORT_TIMEOUT_SECONDS)

    def test_an_inspect_timeout_is_an_unreadable_header_not_a_traceback(self):
        expired = subprocess.TimeoutExpired(["vrfkit", "private.vrf"], 1)
        with mock.patch.object(raw_inventory.subprocess, "run", side_effect=expired):
            self.assertIsNone(raw_inventory.inspect_build(Path("vrfkit"), Path("private.vrf")))

    def test_an_export_timeout_is_reported_without_the_path(self):
        script = self.tmp() / "vrfkit.exe"
        script.write_bytes(b"")
        corpus = self.tmp()
        (corpus / "private-name.vrf").write_bytes(b"x")
        expired = subprocess.TimeoutExpired(["vrfkit", "private-name.vrf"], 1)
        error = io.StringIO()
        with mock.patch.object(raw_inventory, "inspect_build", return_value="13.04"), \
                mock.patch.object(raw_inventory, "export_and_analyze", side_effect=expired), \
                redirect_stderr(error):
            code = raw_inventory.main([str(script), str(corpus)])
        self.assertEqual(code, 1)
        self.assertIn("TimeoutExpired", error.getvalue())
        self.assertNotIn("private-name", error.getvalue())


class MainTests(TempDirTestCase):
    def run_main(self, raw, exported="13.04", *flags):
        """main() over one replay, with vrfkit's inspect and export replaced."""
        root = self.tmp()
        script, corpus = root / "vrfkit.exe", root / "corpus"
        script.write_bytes(b"")
        corpus.mkdir()
        (corpus / "a.vrf").write_bytes(b"x")

        def vrfkit(cmd, **_kwargs):
            if cmd[1] == "export":
                out = Path(cmd[cmd.index("--out") + 1])
                out.mkdir()
                (out / "manifest.json").write_text(json.dumps(
                    {"replay_build": f"++Ares-Core+release-{exported}"}), encoding="utf-8")
                write_rows(out / "fields.parquet", [
                    row(packet=1, group="/G", handle=1, name=None, bits=8, raw=raw)], SCHEMA)
            return subprocess.CompletedProcess(cmd, 0, stdout="Branch: release-13.04", stderr="")

        with mock.patch.object(raw_inventory.subprocess, "run", side_effect=vrfkit):
            return run_cli(raw_inventory.main, script, corpus, "--format", "json", *flags)

    def test_the_exit_code_is_the_payload_integrity_verdict(self):
        for raw, expected in ((b"\x05", 0), (b"\x05\x06", 1), (None, 1)):
            with self.subTest(raw=raw):
                code, out, err = self.run_main(raw)
                self.assertEqual(code, expected, err)
                self.assertIn(f'"passed": {str(not expected).lower()}', out)
                self.assertIn(f'"payload_preservation_violations": {expected}', out)

    def test_every_explicitly_selected_build_needs_an_input(self):
        code, output, error = self.run_main(b"\5", "13.04", "--build", "13.04", "--build", "13.05")
        self.assertEqual((code, output), (2, ""))
        self.assertIn("13.05", error)
        self.assertNotIn(".vrf", error)

    def test_a_header_embedded_in_the_manifest_is_not_a_build(self):
        code, output, error = self.run_main(b"\5", exported="13.04\nBranch: release-13.04")
        self.assertEqual((code, output), (1, ""))
        self.assertIn("ValueError", error)

    def test_a_build_that_changed_between_inspect_and_export_fails(self):
        code, out, err = self.run_main(b"\x05", exported="13.05")
        self.assertEqual((code, out), (1, ""))
        self.assertIn("RuntimeError", err)


class CorpusDiscoveryTests(TempDirTestCase):
    def test_inaccessible_cli_inputs_do_not_leak_paths_before_discovery(self):
        script = self.tmp() / "vrfkit.exe"
        script.write_bytes(b"")
        corpus = self.tmp()
        for target in (script, corpus):
            original = Path.stat

            def inaccessible(path, **options):
                if path == target:
                    raise PermissionError("private/input/path")
                return original(path, **options)

            with self.subTest(target=target), mock.patch.object(Path, "stat", inaccessible):
                code, out, err = run_cli(raw_inventory.main, script, corpus)
                self.assertNotEqual(code, 0)
                self.assertEqual(out, "")
                self.assertTrue(err)
                self.assertNotIn("private/input/path", err)

    def test_discovery_permission_error_is_a_controlled_redacted_failure(self):
        script = self.tmp() / "vrfkit.exe"
        script.write_bytes(b"")
        corpus = self.tmp()
        (corpus / "private-A-IDENTIFIER.vrf").write_bytes(b"x")
        with mock.patch.object(raw_inventory.corpus_scan, "discover",
                               side_effect=PermissionError("private-A-IDENTIFIER")):
            code, out, err = run_cli(raw_inventory.main, script, corpus)
            self.assertEqual((code, out), (1, ""))
            self.assertIn("PermissionError", err)
            self.assertIn("redacted", err)
            self.assertNotIn("private-A-IDENTIFIER", err)
            self.assertNotIn("Traceback", err)


class InspectFailureCliTests(TempDirTestCase):
    def _cli(self, failure):
        script = self.tmp() / "vrfkit.exe"
        script.write_bytes(b"")
        corpus = self.tmp()
        (corpus / "private-name.vrf").write_bytes(b"x")
        with mock.patch.object(raw_inventory.subprocess, "run", side_effect=failure):
            return run_cli(raw_inventory.main, script, corpus)

    def test_inspect_spawn_failure_is_counted_unreadable_without_the_path(self):
        private = "/private/corpus/private-name.vrf"
        for failure in (
            FileNotFoundError(2, "No such file or directory", private),
            PermissionError(13, "Permission denied", private),
        ):
            with self.subTest(type(failure).__name__):
                code, out, err = self._cli(failure)
                self.assertEqual(code, 1)
                self.assertEqual(out, "")
                self.assertEqual(
                    err,
                    "ERROR: 1 replay header(s) unreadable; identifiers redacted\n",
                )
                self.assertNotIn("private", err)
                self.assertNotIn("Traceback", err)

    def test_a_replay_vanishing_after_inspect_is_redacted(self):
        def inspect_then_remove(cmd, **_kwargs):
            Path(cmd[2]).unlink()
            return subprocess.CompletedProcess(cmd, 0, stdout="Branch: release-13.04", stderr="")
        code, out, err = self._cli(inspect_then_remove)
        self.assertEqual((code, out), (1, ""))
        self.assertIn("source identifier redacted", err)
        self.assertNotRegex(err, "private-name|Traceback")

    def test_invalid_utf8_inspect_output_is_loud_without_a_traceback_or_path(self):
        failure = UnicodeDecodeError("utf-8", b"\xff", 0, 1, "invalid start byte")
        code, out, err = self._cli(failure)
        self.assertEqual(code, 1)
        self.assertEqual(out, "")
        self.assertIn("UnicodeDecodeError", err)
        self.assertIn("UTF-8", err)
        self.assertIn("redacted", err)
        self.assertNotIn("private", err)
        self.assertNotIn("Traceback", err)

    def test_inspect_oserror_is_unreadable_and_invalid_utf8_stays_loud(self):
        with mock.patch.object(
            raw_inventory.subprocess,
            "run",
            side_effect=PermissionError(13, "Permission denied", "/private/private.vrf"),
        ):
            self.assertIsNone(
                raw_inventory.inspect_build(Path("vrfkit"), Path("private.vrf"))
            )
        failure = UnicodeDecodeError("utf-8", b"\xff", 0, 1, "invalid start byte")
        with mock.patch.object(raw_inventory.subprocess, "run", side_effect=failure):
            with self.assertRaises(UnicodeDecodeError):
                raw_inventory.inspect_build(Path("vrfkit"), Path("private.vrf"))
