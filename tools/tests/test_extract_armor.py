"""End-to-end armor evidence over synthetic, interleaved Parquet rows."""
import json
import struct
import unittest

import pyarrow as pa

from support import TempDirTestCase, run_cli, write_rows
from test_armor_sections import LIVE, call, scope
from test_armor_wire import (BASIC, BUILD, CNC, NATIVE, PLASMA, REGISTRY, body, command, direct,
                             full_pool, lives, opening, pool, preserved, source)
from wire_fixtures import BitWriter, CHECKPOINT_FIELD_SCHEMA, FIELD_SCHEMA, field_row, packed
import extract_armor as tool


def initial():
    return [
        source(PLASMA, 11, "Owner", 1022089157, packed(26), value_i64=26),
        source(PLASMA, 12, "215", 1710918439, b"\0", 3),
        source(PLASMA, 13, "Instigator", 220456479, packed(26), value_i64=26),
        source(NATIVE, 2, "bAlive", 622178691, b"\1", 1, value_bool=True),
        source(NATIVE, 5, raw=packed(200)),
        direct(body((0, BitWriter().packed(200)))),
        pool(50.),
    ]


def fixture(root, fields=None, corrupt=None):
    src = root / "export"
    src.mkdir()

    def write(key, rows, schema=None):
        write_rows(src / (key + ".parquet"), rows, schema, row_group_size=3)

    decl, sizes = scope()
    groups = [dict(path=g, fields=[dict(handle=h, name=n, compatible_checksum=c)
                                  for h, (n, c) in data.items()]) for g, data in decl.items()]
    doc = {"replay_build": BUILD, "net_field_export_groups": groups}
    (src / "manifest.json").write_text(json.dumps(doc), encoding="utf-8")
    phoenix = opening("/Game/Characters/Phoenix/Phoenix_PC.Phoenix_PC_C", 28)
    actors = [*LIVE, phoenix]
    registry = {**REGISTRY, 204: ("PreventDeathDamageSection", 28)}
    if fields is None:
        start = source(PLASMA + CNC, 4, "MulticastRegenStart")
        fields = [field_row(), *initial(), *(q for _, q in call()),
                  *[dict(q, time_ms=150) for q in (start, *lives(15.125), pool(49.875))],
                  source(NATIVE, 2, "bAlive", 622178691, b"\1", 1, value_bool=True,
                         actor_net_guid=28, object_net_guid=204),
                  preserved(command(0, 2)) | {"time_ms": 180}]
    guids = [dict(net_guid=g, path=n, outer_net_guid=o) for g, (n, o) in registry.items()]
    write("fields", fields, FIELD_SCHEMA)
    write("actors", actors)
    write("net_guids", guids)
    definitions, members, entries, openings, references = [], [], [], [], []
    for cp in (0, 1):
        for j, (g, data) in enumerate(decl.items()):
            definitions.append(dict(checkpoint_index=cp, ordinal=j, path_name_index=8 + j,
                                    group_path=g, declared_slots=sizes[g]))
            members.extend(dict(checkpoint_index=cp, group_ordinal=j, path_name_index=8 + j, handle=h,
                                rendered_name=name, compatible_checksum=crc) for h, (name, crc) in data.items())
        entries.extend(dict(q, checkpoint_index=cp, checkpoint_id="repeat") for q in
                       (field_row(), source(NATIVE, 3, raw=struct.pack("<f", 3.5 + cp)), pool(10. + cp)))
        openings.extend(dict(q, checkpoint_index=cp) for q in actors)
        references.extend(dict(q, checkpoint_index=cp) for q in guids)
    if corrupt:
        corrupt(definitions, members, entries, openings, references)
    write("checkpoint_fields", entries, CHECKPOINT_FIELD_SCHEMA)
    write("checkpoint_actors", openings)
    write("checkpoint_net_guids", references)
    write("checkpoint_export_groups", definitions)
    write("checkpoint_export_fields", members)
    return src


def read(out, name):
    return [json.loads(line) for line in (out / (name + ".ndjson")).read_text(encoding="utf-8").splitlines()]


class IntegrationTests(TempDirTestCase):
    def report(self, **kwargs):
        root = self.tmp()
        src = fixture(root, **kwargs)
        out = root / "report"
        doc = tool.extract(src, out)
        self.assertEqual(doc["input_sha256_before"], doc["input_sha256_after"])
        self.assertEqual(set(doc["output_sha256"]), {p.name for p in out.glob("*.ndjson")})
        self.assertEqual(json.loads((out / "receipt.json").read_text(encoding="utf-8")), doc)
        return out, doc

    def test_blueprint_owner_and_life_call_share_no_parameter_rows(self):
        path = BASIC + CNC
        fields = [source(path, 0, "MulticastClearDamageOwner"),
                  source(path, 1, "MulticastSetNewDamageOwner.NewDamageOwner", 860202361,
                         packed(200), value_i64=200),
                  *(dict(r, group_path=path) for r in lives(12.5))]
        out, receipt = self.report(fields=fields)
        self.assertEqual(receipt["counts"]["main_rows"], 4)
        self.assertEqual(receipt["counts"]["blueprint_parameters"], 3)
        self.assertEqual(receipt["counts"]["rejected"], 0)
        events = read(out, "observations")[:3]
        self.assertEqual([r["event"]["value"] for r in events], [0, 200, 12.5])
        self.assertEqual([len(r["parameters"]) for r in events], [1, 1, 2])

    def test_distinct_populations_and_raw_coordinates_across_row_groups(self):
        out, doc = self.report()
        self.assertEqual(doc["rejection_reasons"], {})
        counts = doc["counts"]
        self.assertEqual(counts["prevent_death_rows"], 1)
        self.assertEqual(counts["main_rows"], 11)
        self.assertEqual(counts["snapshot_rows"], 4)
        self.assertEqual(counts["damage_rows"], 3)
        self.assertEqual(counts["armor_elements"], 1)
        self.assertEqual(counts["corroborated_changes"], 1)
        self.assertEqual(counts["pool_agrees"], 1)
        self.assertEqual(counts["native_body"], 1)
        self.assertEqual(counts["native_property"], 1)
        self.assertEqual(counts["preserved"], 1)
        self.assertEqual(counts["damage_sum_agrees"], 1)
        self.assertEqual(counts["damage_sum_different"], 0)
        self.assertEqual(counts["rejected"], 0)
        observations = read(out, "observations")
        self.assertEqual([o["physical_row_ordinal"] for o in observations[:10]], [1, 3, 4, 5, 6, 7, 11, 12, 14, 16])
        self.assertEqual(observations[3]["parameters"][0]["raw_bits_hex"], packed(200).hex())
        self.assertEqual(observations[4]["event"]["value"], 200)
        self.assertEqual([r["physical_row_ordinal"] for r in observations[7]["parameters"]], [12, 13])
        cp = [r for r in observations if r["population"] == "checkpoint_fields"]
        self.assertEqual([r["checkpoint_id"] for r in cp], ["repeat"] * 4)
        self.assertEqual([r["checkpoint_index"] for r in cp], [0, 0, 1, 1])
        self.assertEqual([r["event"]["value"] for r in cp], [3.5, 10., 4.5, 11.])
        self.assertEqual([r["event"]["actor_open_ordinal"] for r in cp], [0, 0, 3, 3])
        self.assertEqual(len(read(out, "pool_steps")), 2)
        ownership, = read(out, "ownership")
        self.assertEqual(ownership["command_row_ordinals"], [6])
        self.assertEqual(read(out, "markers")[0]["kind"], "regen_start")
        change, = read(out, "changes")
        self.assertEqual(change["physical_row_ordinal"], 9)
        self.assertEqual(change["delta"], -10.)
        self.assertTrue(change["corroborated"])
        self.assertEqual(read(out, "pool_steps")[-1]["increase"], .125)
        dmg, = read(out, "damage")
        self.assertEqual([s["physical_row_ordinal"] for s in dmg["parameters"]], [8, 9, 10])

    def test_full_pool_then_flag_is_adjacent_even_across_row_groups(self):
        _, flag = lives(25.)
        out, doc = self.report(fields=[field_row(), pool(25.), full_pool(), flag, pool(50.)])
        self.assertFalse(doc["rejection_reasons"])
        self.assertEqual(doc["counts"]["omitted_life"], 1)
        record = read(out, "observations")[2]
        self.assertEqual(record["event"]["force_pool_row_ordinal"], 2)
        self.assertIsNone(record["event"]["value"])
        self.assertEqual(record["parameters"][0]["raw_bits_hex"], "01")
        step = read(out, "pool_steps")[-1]
        self.assertEqual(step["status"], "unknown_prior")
        self.assertIsNone(step["increase"])
        self.assertIsNone(step["residual"])
        out, doc = self.report(fields=[full_pool(), field_row(), flag, flag])
        self.assertEqual(doc["rejection_reasons"], {"armor_missing_amount": 2})
        self.assertEqual(doc["counts"]["omitted_life"], 0)

    def test_broken_checkpoint_declaration_does_not_fall_back_to_main_or_same_id(self):
        def corrupt(groups, members, *_):
            key = next(q["ordinal"] for q in groups if q["group_path"] == BASIC)
            row = next(q for q in members if q["checkpoint_index"] == 0 and q["group_ordinal"] == key
                       and q["rendered_name"] == "Life")
            row["compatible_checksum"] += 1

        out, doc = self.report(corrupt=corrupt)
        self.assertEqual(doc["counts"]["rejected"], 1)
        self.assertEqual(doc["rejection_reasons"], {"declaration_mismatch": 1})
        bad, _, good, _ = read(out, "observations")[-4:]
        self.assertIsNone(bad["event"])
        self.assertEqual(bad["parameters"][0]["raw_bits_hex"], struct.pack("<f", 3.5).hex())
        self.assertEqual(good["event"]["value"], 4.5)
        self.assertEqual(doc["counts"]["pool_agrees"], 1)

    def test_disagreeing_checkpoint_labels_cannot_authorize_an_armor_snapshot(self):
        for label in (None, "", "different"):
            def corrupt(groups, members, entries, *_):
                entries[1]["checkpoint_id"] = label

            with self.subTest(label=label), self.assertRaises(ValueError):
                self.report(corrupt=corrupt)

    def test_checkpoint_registry_labels_must_match_the_field_index(self):
        for table in range(4):
            def corrupt(groups, members, entries, opens, guids):
                for row in (groups, members, opens, guids)[table]:
                    row["checkpoint_id"] = "other"

            with self.subTest(table=table), self.assertRaises(ValueError):
                self.report(corrupt=corrupt)

    def test_invalid_calls_are_retained_and_exit_nonzero(self):
        fields = [*initial(), direct(BitWriter().write(0, 34)),
                  *(r for _, r in call()), *lives(1.25), pool(49.5)]
        fields[9] = {**fields[9], "bit_count": fields[9]["bit_count"] - 1}
        root = self.tmp()
        src = fixture(root, fields)
        out = root / "view"
        code, stdout, stderr = run_cli(tool.main, "--export-dir", src, "--out-dir", out)
        self.assertEqual((code, stderr), (1, ""))
        counts = json.loads(stdout.splitlines()[0])
        self.assertEqual((counts["rejected"], counts["rejected_damage"]), (1, 1))
        self.assertEqual(counts["pool_agrees"], 0)
        self.assertIsNone(read(out, "damage")[0]["event"])
        self.assertEqual(read(out, "damage")[0]["parameters"][1]["raw_bits_hex"], fields[9]["raw_bits"].hex())
        self.assertEqual(read(out, "observations")[6]["parameters"][0]["raw_bits_hex"], "00" * 5)
        self.assertEqual(read(out, "changes"), [])

    def test_omitted_array_and_nonarmor_windows_never_create_a_change(self):
        out, doc = self.report(fields=[r for _, r in call(entries=[])])
        counts = doc["counts"]
        self.assertEqual(counts["damage_no_array"], 1)
        self.assertEqual(counts["armor_elements"], 0)
        self.assertEqual(read(out, "changes"), [])
        self.assertIsNone(read(out, "damage")[0]["event"]["element_count"])

    def test_failed_observation_write_closes_the_reader(self):
        src = fixture(self.tmp())
        with self.assert_failed_write_closes_readers(tool, "observations.ndjson") as out:
            tool.extract(src, out)

    def test_output_protection_and_replay_local_main_registry(self):
        root = self.tmp()
        src = fixture(root)
        for out in [src, src / "nested", root]:
            with self.assertRaises(ValueError):
                tool.extract(src, out)

        def duplicate(groups, members, entries, opens, guids):
            guids.append(guids[0])

        with self.assertRaises(ValueError):
            self.report(corrupt=duplicate)

    def test_malformed_manifest_is_rejected(self):
        self.assert_rejects_bad_manifest(tool.extract, fixture(self.tmp()))


class MaskTests(unittest.TestCase):
    def test_dictionary_and_plain_masks_select_the_same_rows(self):
        damage = sorted(tool.sections.NAMES)[0]
        rows = [
            (BASIC, "any", 0),
            (PLASMA, "x", 11),
            (PLASMA, "Owner", 99),
            (PLASMA, "Other", 99),
            (tool.sections.CNC, damage, 0),
            (tool.sections.CNC, "Other", 0),
            ("/Other", "Owner", 11),
            (None, "Owner", 11),
            (PLASMA, None, None),
        ]
        groups, names, handles = map(pa.array, zip(*rows))
        columns = ["group_path", "field_name", "handle"]
        plain = pa.record_batch([groups, names, handles], names=columns)
        encoded = pa.record_batch([groups.dictionary_encode(), names.dictionary_encode(), handles], names=columns)
        for checkpoint, expected in (
                (False, [True, True, True, False, True, False, False, None, False]),
                (True, [True, True, True, False, False, False, False, False, False])):
            with self.subTest(checkpoint=checkpoint):
                self.assertEqual(tool._mask(plain, checkpoint).to_pylist(), expected)
                self.assertEqual(tool._mask(encoded, checkpoint).to_pylist(), expected)


if __name__ == "__main__":
    unittest.main()
