"""Full damage comparison against synthetic direct-body and temporary calls."""
from __future__ import annotations

import copy
import json
import struct
import unittest

import pyarrow as pa
import pyarrow.parquet as pq

import support
from life_fixtures import EARLY, PREFIX
from life_history import Index
import life_damage
import life_stream
import temporary_signatures as temp_sig
from temporary_fixtures import DIRECT as TEMP_DIRECT, OLD as TEMP_OLD, POINT as TEMP_POINT, fixture, make
import test_damage_calls as d
from wire_bits import parse_array
from wire_fixtures import FIELD_SCHEMA, array, field_row, packed

BUILD = PREFIX + "13.01"
START = 128
LIFE_NAMES = ("ChangedComponent", "LifeResult", "DeltaLife", "bAliveAfterChange")


def _temp_crcs(fn):
    point = fn == temp_sig.POINT
    out = {}
    for item in temp_sig.DAMAGE:
        if item:
            name, base, point_crc = item
            out[name] = point_crc if point else base
    if point:
        for name, crc in temp_sig.EXTRA:
            out[name] = crc
    return out


def _temp_entry(r, fn, damage=True, gun=880):
    rows = make(r, fn, damage, gun=gun)
    stream = life_stream.Stream(r)
    stream.rows.extend(rows)
    entries = list(stream.calls())
    if len(entries) != 1 or entries[0]["status"] != "decoded":
        raise AssertionError("temporary fixture did not decode")
    return entries


def _main_life_rows(main_fn, parent, changes):
    children, entries = [], []
    for index, item in enumerate(changes):
        fields = []
        for offset, name in enumerate(LIFE_NAMES, 1):
            value = item[name]
            if name == "ChangedComponent":
                raw, width, column = packed(value), None, "value_i64"
                width = len(raw) * 8
            elif name in ("LifeResult", "DeltaLife"):
                raw, width, column = struct.pack("<f", value), 32, "value_f64"
            else:
                raw, width, column = (b"\1" if value else b"\0"), 1, "value_bool"
            fields.append((parent + offset, width, raw))
            children.append(field_row(
                field_name=f"{main_fn}.LifeChangeEvents[{index}].{name}",
                raw_bits=raw, bit_count=width, compatible_checksum=None, **{column: value}))
        entries.append((index, fields))
    raw, width = array(entries)
    return children, raw, width


def _modern(r, temp_entry, main_fn, build, temp_fn):
    decl = d.decl(build)
    r.declared.update(decl)
    r.registry[82] = ("DamageHandlerComponent", 300)
    template = d.rows(build=build, fn=main_fn, players=())
    crcs = _temp_crcs(temp_fn)
    windows = temp_entry["windows"]
    life_parent = next(h for h, (name, _) in decl[d.BASE + ":" + main_fn].items()
                       if name == "LifeChangeEvents")
    rows, life_index = [], None
    for row in template:
        suffix = row["field_name"].partition(".")[2]
        if suffix.startswith("LifeChangeEvents"):
            if life_index is None:
                life_index = len(rows)
            continue
        if suffix in crcs:
            window = next(w for w in windows
                          if w["field_name"].partition(".")[2] == suffix
                          and w["compatible_checksum"] == crcs[suffix])
            row = dict(row, raw_bits=bytes.fromhex(window["raw_bits_hex"]), bit_count=window["bit_count"])
        rows.append(row)
    children, raw, width = _main_life_rows(main_fn, life_parent, temp_entry["damage"]["LifeChangeEvents"])
    parent_row = next(row for row in template if row["field_name"] == main_fn + ".LifeChangeEvents")
    parent_row = dict(parent_row, raw_bits=raw, bit_count=width)
    insert = len(rows) if life_index is None else life_index
    rows[insert:insert] = children + [parent_row]
    for row in rows:
        row.update(time_ms=2400, packet_id=56, channel_index=6, actor_net_guid=300,
                   object_net_guid=82, group_path=d.CNC, handle=1 if main_fn == d.POINT else 0)
    return rows


def modern_fixture(fn=TEMP_POINT, build=BUILD, damage=True, gun=880):
    late = build in {PREFIX + "13.10", PREFIX + "13.11", PREFIX + "china-13.11"}
    r = fixture(fn, build, late=late)
    temp = _temp_entry(r, fn, damage, gun)
    main_fn = d.POINT if fn == TEMP_POINT else d.DIRECT
    rows = _modern(r, temp[0], main_fn, build, fn)
    return r, temp, rows


def legacy_temp():
    r = fixture(TEMP_OLD, EARLY)
    return _temp_entry(r, TEMP_OLD, True, 880)


def write_export(root, rows):
    source = root / "export"
    source.mkdir()
    data = [field_row(field_name="dummy") for _ in range(START)] + rows
    pq.write_table(pa.Table.from_pylist(data, schema=FIELD_SCHEMA),
                   source / "fields.parquet", row_group_size=3)
    return source


def make_index(count=2):
    resets = [dict(first_row_ordinal=1 + 2 * i, last_row_ordinal=2 + 2 * i,
                   time_ms=2200 + 100 * i, packet_id=50 + 3 * i,
                   target=dict(character_net_guid=300),
                   function="MulticastResetForRespawn", status="decoded")
              for i in range(count)]
    writes = [dict(physical_row_ordinal=2, time_ms=2250, packet_id=51,
                   actor_net_guid=300, object_net_guid=82, value=2, status="decoded")]
    return Index(resets, writes)


def mutate_life_leaf_raw(temp, fn, leaf_index, payload):
    window = next(w for w in temp["windows"] if w["field_name"] == fn + ".LifeChangeEvents")
    raw = bytes.fromhex(window["raw_bits_hex"])
    _, _, leaves = parse_array(raw, window["bit_count"])
    grouped = {}
    for position, (index, handle, width, data) in enumerate(leaves):
        if position == leaf_index:
            data = payload
        grouped.setdefault(index, []).append((handle, width, data))
    new_raw, new_width = array([(index, fields) for index, fields in sorted(grouped.items())])
    window["raw_bits_hex"] = new_raw.hex()
    window["bit_count"] = new_width


class LifeDamageTests(support.TempDirTestCase):
    def read(self, r, temp, rows, index=None):
        return self.read_export(r, temp, write_export(self.tmp(), rows), index)

    @staticmethod
    def read_export(r, temp, source, index=None):
        return list(life_damage.read(source, r, index or make_index(), temp))

    def test_modern_point_match_and_life_comparison(self):
        r, temp, rows = modern_fixture()
        before = copy.deepcopy(temp)
        record, = self.read(r, temp, rows)
        self.assertEqual(temp, before)
        self.assertEqual(record["status"], "decoded")
        self.assertEqual(record["function"], d.POINT)
        self.assertEqual((record["first_row_ordinal"], record["last_row_ordinal"]), (START, START + len(rows) - 1))
        self.assertEqual((record["actor_net_guid"], record["packet_id"], record["time_ms"]), (300, 56, 2400))
        self.assertEqual((record["respawn_number"], record["victim_respawn_number"]), (2, 2))
        self.assertEqual(record["source_reset_count"], 2)
        self.assertTrue(record["life"]["reset_agrees"])
        self.assertTrue(record["life"]["inventory_agrees"])
        self.assertEqual(record["life"]["preceding_reset"], 3)
        self.assertEqual(record["temporary_rows"], [25])
        self.assertEqual(record["temporary_matches"][0]["kind"], "full")
        self.assertFalse(record["temporary_matches"][0]["partial"])
        self.assertEqual(record["temporary_full_rows"], [25])
        self.assertEqual(record["temporary_partial_rows"], [])
        json.dumps(record, allow_nan=False)

    def test_late_shifted_life_handles_compare_leaf_raw_bits(self):
        r, temp, rows = modern_fixture(build=d.LATE)
        record, = self.read(r, temp, rows)
        self.assertEqual(record["status"], "decoded")
        self.assertEqual(record["temporary_rows"], [25])
        self.assertEqual(record["temporary_matches"][0]["kind"], "full")

    def test_modern_base_match_and_disagreeing_reset_prefix(self):
        r, temp, rows = modern_fixture(fn=TEMP_DIRECT)
        record, = self.read(r, temp, rows, make_index(1))
        self.assertEqual(record["function"], d.DIRECT)
        self.assertEqual(record["temporary_rows"], [25])
        self.assertFalse(record["life"]["reset_agrees"])
        self.assertEqual(record["source_reset_count"], 1)

    def test_legacy_partial_requires_point_and_matches_only_outer_fields(self):
        temp = legacy_temp()
        r, _, rows = modern_fixture()
        record, = self.read(r, temp, rows)
        self.assertEqual(record["function"], d.POINT)
        self.assertEqual(record["temporary_rows"], [25])
        self.assertEqual(record["temporary_matches"][0]["kind"], "legacy_partial")
        self.assertTrue(record["temporary_matches"][0]["partial"])
        self.assertEqual(record["temporary_partial_rows"], [25])
        self.assertEqual(record["temporary_full_rows"], [])
        r2, _, rows2 = modern_fixture(fn=TEMP_DIRECT)
        record2, = self.read(r2, temp, rows2)
        self.assertEqual(record2["function"], d.DIRECT)
        self.assertEqual(record2["temporary_rows"], [])

    def test_swapped_target_dealer_and_wrong_time_or_packet_do_not_link(self):
        r, temp, rows = modern_fixture()
        source = write_export(self.tmp(), rows)
        variants = []
        for key, value in (("target", dict(temp[0]["target"], character_net_guid=301)),
                           ("target", dict(temp[0]["target"], player_state_net_guid=141)),
                           ("dealer", dict(temp[0]["dealer"], character_net_guid=300)),
                           ("time_ms", 2401), ("packet_id", 56), ("packet_id", 57),
                           ("dealer", None), ("function", temp_sig.DIRECT)):
            changed = copy.deepcopy(temp)
            changed[0][key] = value
            variants.append(changed)
        swapped = copy.deepcopy(temp)
        swapped[0]["target"], swapped[0]["dealer"] = swapped[0]["dealer"], swapped[0]["target"]
        variants.append(swapped)
        for changed in variants:
            record, = self.read_export(r, changed, source)
            self.assertEqual(record["temporary_rows"], [])

    def test_nonmatching_values_sections_and_raw_windows_do_not_link(self):
        r, temp, rows = modern_fixture()
        source = write_export(self.tmp(), rows)
        cases = []
        changed = copy.deepcopy(temp)
        changed[0]["damage"]["DamageTaken"] = 31.0
        cases.append(changed)
        changed = copy.deepcopy(temp)
        changed[0]["damage"]["LifeChangeEvents"][1]["DeltaLife"] = -11.0
        cases.append(changed)
        changed = copy.deepcopy(temp)
        changed[0]["damage"]["LifeChangeEvents"][0], changed[0]["damage"]["LifeChangeEvents"][1] = (
            changed[0]["damage"]["LifeChangeEvents"][1], changed[0]["damage"]["LifeChangeEvents"][0])
        cases.append(changed)
        changed = copy.deepcopy(temp)
        window = next(w for w in changed[0]["windows"] if w["field_name"] == TEMP_POINT + ".DamageTaken")
        window["raw_bits_hex"] = struct.pack("<f", 31.0).hex()
        cases.append(changed)
        changed = copy.deepcopy(temp)
        mutate_life_leaf_raw(changed[0], TEMP_POINT, 1, struct.pack("<f", -0.0))
        cases.append(changed)
        for candidate in cases:
            record, = self.read_export(r, candidate, source)
            self.assertEqual(record["temporary_rows"], [])

        changed_rows = [dict(row) for row in rows]
        row = next(row for row in changed_rows if row["field_name"] == d.POINT + ".DamageTaken")
        row["raw_bits"] = struct.pack("<f", 31.0)
        record, = self.read(r, temp, changed_rows)
        self.assertEqual(record["temporary_rows"], [])

    def test_repeated_equippable_uses_inner_checksum(self):
        r, temp, rows = modern_fixture()
        source = write_export(self.tmp(), rows)
        changed = copy.deepcopy(temp)
        outer = next(w for w in changed[0]["windows"]
                     if w["field_name"] == TEMP_POINT + ".EquippableUsed"
                     and w["compatible_checksum"] == temp_sig.END[0][1])
        outer["raw_bits_hex"] = "ff"
        outer["bit_count"] = 8
        changed[0]["windows"].reverse()
        record, = self.read_export(r, changed, source)
        self.assertEqual(record["temporary_rows"], [25])
        changed = copy.deepcopy(temp)
        inner = next(w for w in changed[0]["windows"]
                     if w["field_name"] == TEMP_POINT + ".EquippableUsed"
                     and w["compatible_checksum"] == _temp_crcs(TEMP_POINT)["EquippableUsed"])
        inner["raw_bits_hex"] = packed(881).hex()
        record, = self.read_export(r, changed, source)
        self.assertEqual(record["temporary_rows"], [])

    def test_later_or_overlapping_temporary_rows_are_never_prior(self):
        r, temp, rows = modern_fixture()
        source = write_export(self.tmp(), rows)
        for top in (START, START+1):
            record, = self.read_export(r, [dict(temp[0], last_row_ordinal=top)], source)
            self.assertEqual(record["temporary_rows"], [])

    def test_bad_section_windows_and_missing_values_disable_full_match(self):
        r, temp, rows = modern_fixture()
        source = write_export(self.tmp(), rows)
        for change in ("truncated", "missing", "checksum", "padding", "scalar"):
            changed = copy.deepcopy(temp)
            windows = changed[0]["windows"]
            parent = next(w for w in windows if w["field_name"] == TEMP_POINT + ".LifeChangeEvents")
            if change == "truncated":
                parent["raw_bits_hex"] = parent["raw_bits_hex"][:-2]
            elif change == "missing":
                windows.remove(parent)
            elif change == "checksum":
                parent["compatible_checksum"] += 1
            elif change == "padding":
                raw = bytearray.fromhex(parent["raw_bits_hex"])
                self.assertTrue(parent["bit_count"] % 8)
                raw[-1] |= 128
                parent["raw_bits_hex"] = raw.hex()
            else:
                del changed[0]["damage"]["DamageTaken"]
            with self.subTest(change=change):
                record, = self.read_export(r, changed, source)
                self.assertEqual(record["temporary_rows"], [])

    def test_ambiguous_temporaries_are_all_reported_in_ordinal_order(self):
        r, temp, rows = modern_fixture()
        second = copy.deepcopy(temp[0])
        second["first_row_ordinal"] = 40
        second["last_row_ordinal"] = 40 + (temp[0]["last_row_ordinal"] - temp[0]["first_row_ordinal"])
        second["packet_id"] = 54
        temporary = [second, temp[0]]
        before = copy.deepcopy(temporary)
        record, = self.read(r, temporary, rows)
        self.assertEqual(temporary, before)
        self.assertEqual(record["temporary_rows"], [25, 40])
        self.assertEqual([m["kind"] for m in record["temporary_matches"]], ["full", "full"])

    def test_malformed_direct_candidate_is_kept_without_rejected_bytes(self):
        r, temp, rows = modern_fixture()
        bad = [dict(row) for row in rows]
        row = next(row for row in bad if row["field_name"] == d.POINT + ".DamageTaken")
        row["compatible_checksum"] = 1
        record, = self.read(r, temp, bad)
        self.assertNotEqual(record["status"], "decoded")
        self.assertEqual(record["temporary_rows"], [])
        self.assertIsNone(record["parameters"])
        self.assertIsNone(record["life"])
        self.assertIsNone(record["source_reset_count"])
        self.assertIsNone(record["respawn_number"])
        self.assertNotIn("raw_bits_hex", json.dumps(record))
        for key in ("status", "first_row_ordinal", "last_row_ordinal", "actor_net_guid",
                    "packet_id", "time_ms", "function", "respawn_number",
                    "victim_respawn_number", "life", "source_reset_count", "temporary_rows"):
            self.assertIn(key, record)
        self.assertEqual(record["row_ordinals"], list(range(START, START + len(rows))))

    def test_non_direct_body_filtered_and_unbound_direct_body_rejected(self):
        r, temp, rows = modern_fixture()
        r.actors.opens[300]["class_path"] = d.PC
        self.assertEqual(self.read(r, temp, rows), [])
        r2, temp2, rows2 = modern_fixture()
        del r2.history[300, "PlayerState"]
        rejected, = self.read(r2, temp2, rows2)
        self.assertEqual(rejected["status"], "life_damage_body")
        self.assertIsNone(rejected["parameters"])
        self.assertIsNone(rejected["windows"])
        self.assertEqual(rejected["temporary_rows"], [])

    def test_wrong_inner_victim_and_dealer_state_never_link(self):
        r, temp, rows = modern_fixture()
        changed = copy.deepcopy(temp)
        changed[0]["dealer"]["player_state_net_guid"] += 2
        self.assertEqual(self.read(r, changed, rows)[0]["temporary_rows"], [])
        bad = [dict(row) for row in rows]
        item = next(row for row in bad if row["field_name"] == d.POINT + ".Character")
        item["raw_bits"] = packed(302)
        record, = self.read(r, temp, bad)
        self.assertEqual(record["status"], "life_damage_body")
        self.assertIsNone(record["parameters"])
        self.assertEqual(record["temporary_rows"], [])


if __name__ == "__main__":
    unittest.main()
