"""Match measured flash sources by opening references, never by actor order."""
from __future__ import annotations

import unittest

import pyarrow as pa
import pyarrow.parquet as pq

import support
from blind_assets import CONFIGS, DECOY, GUIDE
from blind_fixtures import actor
import blind_source_fixtures as f
from blind_sources import Sources
from wire_fixtures import FIELD_SCHEMA, field_row


class SourceTests(unittest.TestCase):
    def test_two_distinct_guide_actors_and_explicit_item(self):
        scene = f.Scene()
        sources = scene.run()
        self.assertEqual(list(sources.tracks), [120, 130])
        shot, flash = sources.tracks.values()
        self.assertEqual(shot["class_path"], f.HAWK)
        self.assertEqual((shot["open_ordinal"], shot["close_ordinal"]), (2, 3))
        self.assertEqual((shot["time_ms"], shot["close_ms"]), (120, 587))
        self.assertEqual(flash["class_path"], f.FLASH)
        self.assertEqual(flash["projectile_candidates"], [120])
        self.assertEqual(flash["shifted_projectiles"], [])
        self.assertEqual(shot["source_candidates"], [130])
        self.assertEqual((flash["projectile_net_guid"], shot["source_net_guid"]), (120, 130))
        self.assertEqual((flash["age_ms"], flash["gap_ms"]), (475, 8))
        self.assertEqual(flash["owner_row_ordinal"], 16)
        self.assertEqual(flash["instigator_row_ordinal"], 17)
        self.assertEqual(flash["owner_net_guid"], 104)
        self.assertEqual(flash["instigator_net_guid"], 100)
        self.assertEqual(flash["open_ordinal"], 4)
        self.assertIsNone(flash["close_ms"])
        self.assertEqual([r["physical_row_ordinal"] for r in sources.references], list(range(12, 18)))
        self.assertEqual({r["status"] for r in sources.references}, {"decoded"})
        binding = sources.connect(scene.entry, GUIDE)
        self.assertEqual(binding, dict(causer_net_guid=130, instigator_net_guid=100, owner_net_guid=104,
                                      body={"character_net_guid": 100, "player_state_net_guid": 44},
                                      item_net_guid=104, basis="source_owner", item_open_ordinal=1,
                                      item_owner_row_ordinal=12, item_instigator_row_ordinal=13,
                                      inventory=dict(item_net_guid=104, slot=5)))

    def test_decoy_separates_an_unopened_owner_from_an_owned_equippable(self):
        s = f.Scene(decoy=True)
        result = s.run().connect(s.entry, DECOY)
        self.assertEqual(result["basis"], "unique_inventory_item")
        self.assertEqual((result["owner_net_guid"], result["item_net_guid"]), (174, 104))
        self.assertEqual(result["inventory"]["slot"], 3)
        s.items = []
        self.assertIsNone(s.run().connect(s.entry, DECOY))
        s.items = [104, 108]
        s.add(actor(108, f.DECOY_ITEM, 7, 8, 4), 100)
        s.fields = s.fields[:2] + s.fields[-2:] + s.fields[2:-2]
        self.assertIsNone(s.run().connect(s.entry, DECOY))
        s.items = [104]
        self.assertEqual(s.run().connect(s.entry, DECOY)["item_net_guid"], 104)
        s.opens.append(actor(174, "alternate", 22))
        self.assertIsNone(s.run().connect(s.entry, DECOY))

    def test_replaced_reference_or_rejection_cannot_fall_back(self):
        for slot in (11, 13):
            for value in (0, 100, 102):
                scene = f.Scene()
                row = f.ref(scene.opens[1], slot, value)
                scene.fields.append(row | {"time_ms": 605, "packet_id": 20})
                self.assertIsNone(scene.run().connect(scene.entry, GUIDE))
        s = f.Scene()
        s.fields.append(f.ref(s.opens[1], 11, 0) | {"time_ms": 650, "packet_id": 25})
        self.assertIsNone(s.run().connect(s.entry, GUIDE))
        s.entry["first_parent_ordinal"] = 18
        s.body = lambda a, row, i: {"character_net_guid": 100}
        s.find = lambda *args: {"slot": 5}
        self.assertEqual(s.run().connect(s.entry, GUIDE)["item_net_guid"], 104)
        scene = f.Scene()
        scene.fields[-1]["compatible_checksum"] = 0
        invalid = scene.run()
        self.assertNotEqual(invalid.references[-1]["status"], "decoded")
        self.assertIsNone(invalid.references[-1]["raw_bits_hex"])
        self.assertIsNone(invalid.connect(scene.entry, GUIDE))

    def test_actor_declaration_wire_and_typed_column_checks(self):
        for change in (dict(group_path=f.HAWK), dict(actor_net_guid=120), dict(channel_index=5),
                       dict(field_name="Owner"), dict(field_name="Other"), dict(handle=11), dict(object_net_guid=106),
                       dict(bit_count=24), dict(value_i64=0), dict(value_bool=False), dict(compatible_checksum=0),
                       dict(value_i64=101, raw_bits=bytes([202])), dict(raw_bits=None), dict(packet_id=18)):
            s = f.Scene()
            s.fields[-1].update(change)
            with self.subTest(change=change):
                actual = s.run()
                self.assertNotEqual(actual.references[-1]["status"], "decoded")
                self.assertIsNone(actual.connect(s.entry, GUIDE))

    def test_opening_writes_must_be_single_and_before_the_blind(self):
        for change in ("second", "late", "ms", "null", "same", "future", "body", "owner", "other_body",
                       "late_item", "no_slot", "no_state", "ended", "population", "different_class", "invalid"):
            s = f.Scene()
            if change == "second":
                s.fields.append(s.fields[-1])
            elif change == "late":
                s.fields[-1]["packet_id"] += 1
            elif change == "ms":
                s.fields[-1]["time_ms"] += 1
            elif change == "null":
                s.fields[-1] = f.ref(s.opens[-1], 13, 0)
            elif change == "same":
                s.fields[-2] = f.ref(s.opens[-1], 11, 100)
            elif change == "future":
                s.entry["first_parent_ordinal"] = 17
                s.body = lambda *args: {"character_net_guid": 100}
                s.find = lambda *args: {"slot": 5}
            elif change == "body":
                s.opens[0]["class_path"] = "wrong"
            elif change == "owner":
                s.fields[-2] = f.ref(s.opens[-1], 11, 174)
            elif change == "other_body":
                s.fields[1] = f.ref(s.opens[1], 13, 102)
            elif change == "late_item":
                s.fields[:2], s.fields[-2:] = s.fields[-2:], s.fields[:2]
            elif change == "no_slot":
                s.items = []
            elif change == "no_state":
                s.body = lambda *args: None
            elif change == "ended":
                s.opens.append(actor(130, f.FLASH, 9, 609, 20, "close"))
            elif change == "population":
                s.entry["checkpoint_index"] = 0
            elif change == "different_class":
                s.entry["values"]["CausingActor"] = 120
            else:
                s.entry["invalidated_at"] = 92
            with self.subTest(change=change):
                self.assertIsNone(s.run().connect(s.entry, GUIDE))
        s = f.Scene()
        self.assertIsNone(s.run().connect(s.entry, DECOY))

    def test_flight_requires_reciprocal_uniqueness_and_packet_order(self):
        for change in ("time", "packet", "channel", "future", "close", "missing", "ambiguous", "reverse",
                       "owner", "instigator", "ordinal"):
            s = f.Scene()
            if change == "time":
                s.opens[3]["time_ms"] = 579
            elif change == "packet":
                s.opens[3]["packet_id"] = 19
            elif change == "channel":
                s.opens[3]["channel_index"] = 71
            elif change == "future":
                s.opens[3]["time_ms"] = 596
            elif change == "close":
                s.opens.pop(3)
            elif change == "missing":
                s.fields.pop(2)
            elif change == "ambiguous":
                s.add(actor(122, f.HAWK, 6, 321, 12), 104)
                second = s.opens.pop()
                s.opens[3:3] = [second, actor(122, f.HAWK, 6, 587, 17, "close")]
            elif change == "reverse":
                s.add(actor(132, f.FLASH, 10, 596, 20), 104)
            elif change == "owner":
                s.add(actor(108, f.GUIDE_ITEM, 10, 11, 5), 100)
                s.fields[2] = f.ref(s.opens[2], 11, 108)
            elif change == "instigator":
                s.opens.append(actor(114, GUIDE.body, 13, 11, 5))
                s.fields[3] = f.ref(s.opens[2], 13, 114)
            else:
                s.opens[3], s.opens[4] = s.opens[4], s.opens[3]
            with self.subTest(change=change):
                tracks = s.run().tracks
                self.assertIsNone(tracks[130]["projectile_net_guid"])
                self.assertIsNone(tracks[130]["age_ms"])
                self.assertIsNone(tracks[120]["source_net_guid"])

    def test_measured_edges_and_shifted_candidate(self):
        for gap in (0, 15):
            s = f.Scene()
            s.opens[3]["time_ms"] = 595-gap
            s.add(actor(122, f.HAWK, 4, 2200, 90), 104)
            s.opens.append(actor(122, f.HAWK, 4, 2590, 99, "close"))
            result = s.run().tracks[130]
            self.assertEqual(result["gap_ms"], gap)
            self.assertEqual(result["shifted_projectiles"], [122])

    def test_class_and_build_must_agree_even_with_unchanged_ids(self):
        s = f.Scene()
        self.assertIsNone(s.run().connect(s.entry, CONFIGS["BlindConfig_Phoenix_E_Flash_C"]))
        s.opens[1]["class_path"] = f.DECOY_ITEM
        for row in s.fields[:2]:
            row["group_path"] = f.DECOY_ITEM
        self.assertIsNone(s.run().connect(s.entry, GUIDE))
        for build in ("unknown", "++Ares-Core+release-12.10"):
            s = f.Scene()
            roster = s.run().roster
            roster.build = build
            records = Sources(roster, s, enumerate(s.fields, 12))
            self.assertIsNone(records.connect(s.entry, GUIDE))
            self.assertEqual({r["status"] for r in records.references}, {"blind_actor"})

    def test_both_provenance_links_must_predate_both_source_references(self):
        s = f.Scene()
        s.fields.insert(-1, s.fields.pop(0))
        self.assertIsNone(s.run().connect(s.entry, GUIDE))
        s = f.Scene()
        s.fields[4]["field_name"] = "Other"
        s.fields.insert(5, f.ref(s.opens[-1], 11, 104))
        self.assertIsNone(s.run().connect(s.entry, GUIDE))
        s = f.Scene()
        s.opens.append(actor(104, f.GUIDE_ITEM, 3, 600, 20, "close"))
        self.assertIsNone(s.run().connect(s.entry, GUIDE))

    def test_ambiguous_open_and_close_order(self):
        for case in ("same_packet", "reversed"):
            s = f.Scene()
            if case == "same_packet":
                s.opens[3]["packet_id"] = 8
            else:
                s.opens[2], s.opens[3] = s.opens[3], s.opens[2]
            tracks = s.run().tracks
            self.assertEqual(tracks[120]["status"], "blind_opening")
            self.assertIsNone(tracks[130]["projectile_net_guid"])


class ReferenceSelection(support.TempDirTestCase):
    def test_keep_origin_and_member_corruption(self):
        export = self.tmp()
        s = f.Scene()
        gap = field_row(group_path="other", field_name="Owner", actor_net_guid=34)
        rows = [gap, *s.fields, gap, dict(s.fields[-1], field_name="Other"),
                dict(s.fields[0], handle=99), dict(s.fields[0], group_path="Other")]
        pq.write_table(pa.Table.from_pylist(rows, schema=FIELD_SCHEMA), export / "fields.parquet", row_group_size=3)
        reader = Sources.read(export, s.run().roster, s)
        self.assertEqual([r["physical_row_ordinal"] for r in reader.references], [1, 2, 3, 4, 5, 6, 8, 9, 10])
        self.assertEqual(sum(r["status"] == "decoded" for r in reader.references), 6)
        self.assertIsNone(reader.connect(s.entry, GUIDE))

    def test_dictionary_encoded_strings_select_the_same_rows(self):
        s = f.Scene()
        gap = field_row(group_path="other", field_name="Owner", actor_net_guid=34)
        rows = [gap, field_row(), *s.fields, gap, dict(s.fields[-1], field_name="Other"),
                dict(s.fields[0], handle=99), dict(s.fields[0], group_path="Other")]
        results = []
        for encoded in (False, True):
            export = self.tmp()
            table = pa.Table.from_pylist(rows, schema=FIELD_SCHEMA)
            if encoded:
                for name in ("group_path", "field_name"):
                    i = table.schema.get_field_index(name)
                    table = table.set_column(i, name, table[name].dictionary_encode())
            pq.write_table(table, export / "fields.parquet", row_group_size=3)
            reader = Sources.read(export, s.run().roster, s)
            results.append((reader.references, reader.tracks, reader.connect(s.entry, GUIDE)))
        self.assertEqual(results[0], results[1])
        self.assertEqual(len(results[0][0]), 9)
