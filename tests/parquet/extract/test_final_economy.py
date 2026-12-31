"""Legacy and companion exports must describe the same physical writes."""
from __future__ import annotations

import json
import unittest
from collections import Counter
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace

import pyarrow as pa

from tests.stdlib.patch_fixture import catalog
from tests.support.economy import INFO, rewards
from tests.support.evidence import BUILD, Window, delta, export, field, packed, ref, schema
from tests.support.observations import label
from tests.support.spike import beep, defuse, plant, spike_export
from vrfkit_tools.core.economy_projection import check_array, check_omitted, check_word
from vrfkit_tools.core.errors import InvalidInput
from vrfkit_tools.extract import round_rewards, spike_interactions
from vrfkit_tools.extract._infrastructure import SPACE, World
from vrfkit_tools.ops import compare_patch
from vrfkit_tools.parquet import Export, bundle_packets, economy_fields, inventory_slots, spike_events
from vrfkit_tools.parquet import tactical_signals, team_state
from vrfkit_tools.parquet.player_identity import GAME
from vrfkit_tools.wire import InputError, WireError


def array(group, name, root, checksum, *edits, **options):
    raw = delta(*[(i, [(h, bits) for h, _, bits, _ in items]) for i, items in edits])
    entries = [dict(index=i, members=[dict(handle=h, name=k, value=v) for h, k, _, v in items])
               for i, items in edits]
    text = json.dumps(dict(capacity=max((i + 1 for i, _ in edits), default=0), edits=entries))
    return field(name, group=group, handle=root, checksum=checksum, bits=raw, value=text, **options)


def legacy(row):
    return dict(row, value_str=None, value_i64=None, value_f64=None, value_bool=None)


def omitted(name):
    return json.dumps(dict(method=name, omitted=True, arguments={}))


def bundle(rows, encoded=False):
    batch = pa.RecordBatch.from_pylist(rows, schema=schema("fields"))
    if encoded:
        batch = pa.record_batch([v.dictionary_encode() if pa.types.is_string(v.type) else v
                                 for v in batch.columns], names=batch.schema.names)
    return bundle_packets.load_fields([batch], {})


class EconomyProjectionTests(unittest.TestCase):
    def setUp(self):
        place = TemporaryDirectory()
        self.addCleanup(place.cleanup)
        self.root = Path(place.name) / "synthetic"

    def test_tracked_reward_child_unsigned_and_historical_signed_analysis(self):
        declared = {18: ("TrackedRewards", 976048801)}
        checksums = (580216021, 2586379184, 2291969118, 807455547, 2918708098,
                     357274855, 134101769, 3208797292, 3877719098)
        declared.update({h: ("Rewards", crc) for h, crc in enumerate(checksums, 19)})
        payload = packed("I", 2**32 - 1)
        child = field("TrackedRewards[1].Rewards", 2, 2, 2**32 - 1, handle=20, group=INFO, bits=payload)
        parent = array(INFO, "TrackedRewards", 18, 976048801, (1, [(20, "Rewards", payload, 2**32 - 1)]))

        def read(*rows):
            source = Export.open(rewards(self.root, owners=False, rows=rows, declared=declared))
            return round_rewards.build(source)

        expected = read(legacy(child), legacy(parent))
        self.assertEqual(expected.records[0]["rewards"][1], -1)
        self.assertEqual(expected, read(child, parent))
        self.assertEqual(expected, read(child, legacy(parent)))
        self.assertEqual(expected, read(legacy(child), parent))
        for invalid in (dict(child, value_i64=-1), dict(child, bit_count=31), dict(child, value_str="extra"),
                        dict(child, value_i64=1, raw_bits=packed("I", 1)[0]), dict(child, channel_index=17)):
            with self.subTest(changes=invalid.keys()), self.assertRaises(InputError):
                read(invalid, parent)
        with self.assertRaises(InputError):
            read(child)
        with self.assertRaises(WireError):
            check_word(dict(child, compatible_checksum=2586379184))
        with self.assertRaises(WireError):
            check_word(dict(child, value_i64=True))

    def test_reward_metadata_duplicate_names_and_all_nine_slots(self):
        tree = Window().put(0, 32).put(11, 8).raw(*label("Table")).put(4, 32).raw(b"Key\0").done()
        localized = dict(flags=0, history=11, kind="string_table", table=dict(name="Table", number=0), key="Key")
        for root in (18, 21):
            items = [(root + j, "Rewards", packed("I", j), j) for j in range(1, 10)]
            items.extend([(root + 10, "RewardName", label("A"), dict(name="A", number=0)),
                          (root + 11, "LocalizedRewardName", tree, localized),
                          (root + 12, "InstancesOfReward", packed("i", 0), 0),
                          (root + 13, "RewardGrantStrategy", (b"\1", 2), 1),
                          (root + 14, "Source", (b"\2", 3), 2)])
            row = array(INFO, "TrackedRewards", root, 976048801, (2, items))
            check_array(row, "reward")
            for key in ("handle", "name", "value"):
                data = json.loads(row["value_str"])
                data["edits"][0]["members"][7][key] = None
                with self.assertRaises(WireError):
                    check_array(dict(row, value_str=json.dumps(data)), "reward")
            with self.assertRaises(WireError):
                check_array(dict(row, value_str=row["value_str"].replace('"Key"', '"Other"')), "reward")

    def test_clear_and_resize_have_distinct_framing_and_strict_json(self):
        clear = array(INFO, "TrackedRewards", 18, 976048801)
        text = '{"capacity":1,"edits":[]}'
        resize = dict(clear, value_str=text, raw_bits=b"\2\0\0", bit_count=24)
        check_array(clear, "reward")
        check_array(resize, "reward")
        for invalid in (dict(resize, bit_count=16, raw_bits=b"\2\0"), dict(clear, value_str=text),
                        dict(resize, value_str=clear["value_str"]), dict(resize, value_bool=False),
                        dict(resize, handle=9), dict(resize, compatible_checksum=123),
                        dict(resize, value_str='{"edits":[],"capacity":1,"capacity":1}'),
                        dict(resize, value_str='{"edits":[],"capacity":true}'),
                        dict(resize, value_str='{"edits":[],"capacity":1.0}'),
                        dict(resize, value_str='{"edits":[],"capacity":NaN}')):
            with self.assertRaises(WireError):
                check_array(invalid, "reward")

    def test_drawbridge_clear_and_resize_preserve_the_v2_window(self):
        clear = array("Drawbridge6", None, 21, None)
        resize = dict(clear, value_str='{"capacity":1,"edits":[]}', raw_bits=b"\2\0\0", bit_count=24)
        for encoded in (False, True):
            actual = bundle([clear, resize], encoded)
            self.assertEqual(actual.typed, [None, None])
            self.assertEqual(actual.raw_bits, [b"\0\0", b"\2\0\0"])
            for invalid in (dict(resize, raw_bits=b"\2\0", bit_count=16),
                            dict(resize, raw_bits=b"\2\0\2"),
                            dict(resize, value_str=clear["value_str"]),
                            dict(clear, raw_bits=bytes(3), bit_count=24)):
                with self.assertRaises(WireError):
                    bundle([invalid], encoded)

    def test_signed_round_edits_keep_the_original_window(self):
        for root in (39, 42):
            items = [(root + 1, "RoundNumber", packed("i", 2), 2),
                     (root + 4, "EndOfRoundMoney", packed("i", -1), -1)]
            row = array(INFO, "RoundInfos", root, 2783881932, (2, items))
            for variant in (legacy(row), row):
                window, counts = economy_fields.Window(0, variant), Counter()
                window.add(variant, counts)
                result = window.changes({h: name for h, name, _, _ in items}, counts)
                self.assertEqual(result, {(2, "RoundNumber"): 2, (2, "EndOfRoundMoney"): -1})
            with self.assertRaises(WireError):
                window.add(dict(row, value_str=row["value_str"].replace("-1", "4294967295")), counts)

    def test_inventory_epochs_and_sparse_appends(self):
        slot = array(inventory_slots.MULTI, "MultiContents", 1, 3216223256,
                     (2, [(2, "MultiContents", ref(302), 302)]))
        for row in (slot, legacy(slot)):
            self.assertEqual(inventory_slots.slot_value(row, BUILD, 2), (3, [(2, 302)]))
        for invalid in (dict(slot, value_str=slot["value_str"].replace("302", "304")),
                        dict(slot, value_i64=302), dict(slot, other_typed=True)):
            with self.assertRaises(WireError):
                inventory_slots.slot_value(invalid, BUILD, 2)
        for version, h, start in (("12.03", 25, 0), ("12.04", 25, 14), ("13.09", 26, 15)):
            edits = []
            for j in (0, 1):
                if start:
                    leaves = [(h + 1, "TargetSlot", packed("B", start + j), start + j),
                              (h + 2, "AddedCompatibility", packed("B", j), j)]
                else:
                    leaves = [(h + 1, "SlotModifiers", ref(300 + j * 2), 300 + j * 2)]
                edits.append((j, leaves))
            row = array(inventory_slots.INVENTORY, "SlotModifiers", h, 94312920, *edits)
            build = "++Ares-Core+release-" + version
            self.assertEqual(inventory_slots.slot_modifiers(legacy(row), build),
                             inventory_slots.slot_modifiers(row, build))
            with self.assertRaises(WireError):
                inventory_slots.slot_modifiers(dict(row, value_str="{}"), build)

    def test_roster_and_playspace_keep_physical_children(self):
        group = team_state.BASE
        roster = array(group, "TeamPlayerStates", 14, 980191012,
                       (1, [(15, "TeamPlayerStates", ref(302), 302)]),
                       (5, [(15, "TeamPlayerStates", ref(0), 0)]), object_net_guid=None)
        actors = SimpleNamespace(on_channel=lambda row: dict(class_path=group))
        slots = {14: ("TeamPlayerStates", 980191012), 15: ("TeamPlayerStates", 3871860030)}
        decoder = team_state.Decoder(BUILD, {group: slots}, {}, actors)
        self.assertEqual(decoder.decode(roster), decoder.decode(legacy(roster)))
        with self.assertRaises(WireError):
            decoder.decode(dict(roster, value_str=roster["value_str"].replace("302", "0")))
        data = {2: ("AuthPlayspaces", 3019321445), 3: ("AuthPlayspaces", 2423962200)}
        world = World(SimpleNamespace(actors=actors, declared={SPACE: data}, registry={4: ("Playspace", 2)}))
        parent = array(SPACE, "AuthPlayspaces", 2, 3019321445,
                       (0, [(3, "AuthPlayspaces", ref(101), 101)]), object_net_guid=4)
        child = field("AuthPlayspaces[0].AuthPlayspaces", value=101, group=SPACE, handle=3,
                      bits=ref(101), object_net_guid=4)
        world.last = (1, child)
        self.assertEqual(world._space(2, parent), world._space(2, legacy(parent)))
        with self.assertRaises(WireError):
            world._space(2, dict(parent, value_str=parent["value_str"].replace("101", "1")))

    def test_match_point_uses_parameter_handle_and_checkpoint_slot(self):
        for path in GAME:
            for parent in (2, 92, 99, 111):
                method = parent == 2
                name = "TeamsOnMatchPoint"
                row = array(path + "_ClassNetCache" if method else path,
                            "MulticastEndRound." + name if method else name,
                            14 if method else parent, 3749552011 if method else 2574452279,
                            (0, [(parent + 1, name, packed("i", -1), -1)]))
                check_array(row, "teams")
                if method:
                    self.assertEqual(tactical_signals._full_delta(row, {3}),
                                     tactical_signals._full_delta(legacy(row), {3}))
                with self.assertRaises(WireError):
                    check_array(dict(row, value_str=row["value_str"].replace("-1", "1")), "teams")

    def test_beeps_match_all_clocks_without_defaulting_to_zero(self):
        def read(first):
            rows = [*plant(), first, *defuse()[1:]]
            return spike_interactions.build(Export.open(spike_export(self.root, rows=rows)), with_beeps=True)

        raw = beep(610)
        typed = dict(raw, value_str=omitted("MulticastBeep"))
        self.assertTrue(spike_events.empty_parameters(typed))
        self.assertEqual(read(raw), read(typed))
        for invalid in (dict(typed, value_str=omitted("PlayDoorSounds")), dict(typed, bit_count=8),
                        dict(typed, value_str=typed["value_str"].replace("true", "1")),
                        dict(typed, raw_bits=b"\0\2"), dict(typed, value_i64=0)):
            self.assertFalse(spike_events.empty_parameters(invalid))
            with self.assertRaises(InputError):
                read(invalid)

    def test_valplay_preserves_raw_objects_and_refuses_contradictions(self):
        window = "/Game/Interactable/WindowShield.WindowShield_C_ClassNetCache"
        plate = "/Game/Interactable/WallPlates/RespawningWallPlate.RespawningWallPlate_C_ClassNetCache"
        calls = [field(key, value=omitted(key), bits=(bytes(2), 9), group=group, handle=h)
                 for key, group, h in (("OnDie", plate, 1), ("PlayDoorSounds", window, 3))]
        for call in calls:
            check_omitted(call, "omitted")
            with self.assertRaises(WireError):
                check_omitted(dict(call, handle=0), "omitted")
        child = field("TrackedRewards[0].Rewards", value=0, handle=19, group=INFO, bits=packed("I", 0))
        parent = array(INFO, "TrackedRewards", 18, 976048801, (0, [(19, "Rewards", packed("I", 0), 0)]))
        rotated = field(None, group="Drawbridge6", handle=24, bits=(b"\1", 1), value=True)
        values = [child, parent, *calls, dict(beep(610), value_str=omitted("MulticastBeep")), rotated]
        unrelated = field("MulticastBeep", value="other", bits=(b"\0", 8))
        for encoded in (False, True):
            actual = bundle([*values, unrelated], encoded)
            expected = bundle([*map(legacy, values), unrelated], encoded)
            self.assertEqual(actual.typed, expected.typed)
            self.assertEqual(actual.typed[-1], "other")
            self.assertEqual(actual.raw_bits, expected.raw_bits)
            self.assertEqual(actual.flat_number, expected.flat_number)
            self.assertEqual(actual.has_bool, expected.has_bool)
            for invalid in (dict(child, value_i64=1), dict(parent, value_str="{}"),
                            dict(calls[0], raw_bits=None), dict(calls[1], value_bool=True),
                            dict(rotated, raw_bits=b"\3")):
                with self.assertRaises(WireError):
                    bundle([invalid], encoded)

    def test_patch_signatures_ignore_only_verified_table_companions(self):
        group = "Drawbridge6"
        raw_ref = array(group, None, 21, None, (0, [(22, "CharactersBeingPushed", ref(300), 300)]))
        data = [
            field(None, group=group, handle=3, bits=(b"\1", 3), value=1),
            field(None, group=group, handle=18, bits=(b"\2", 2), value=2),
            field(None, group=group, handle=19, bits=packed("f", -0.0), value=-0.0),
            field(None, group=group, handle=24, bits=(b"\1", 1), value=True),
            raw_ref,
            array(INFO, "TrackedRewards", 18, 976048801),
            dict(beep(610), value_str=omitted("MulticastBeep")),
        ]
        banner = field("Type", group=GAME[0], handle=98, checksum=2716306929, value=2, bits=(b"\2", 3))
        empty = export(self.root / "empty")
        before = export(self.root / "before", fields=[legacy(item) for item in data],
                        checkpoint_fields=[legacy(banner)])
        after = self.root / "after"
        routes = catalog()

        def report(rows=data, checkpoint=banner):
            export(after, fields=rows, checkpoint_fields=[checkpoint])
            return compare_patch(empty, after, catalog=routes)

        baseline = compare_patch(empty, before, catalog=routes)
        self.assertEqual(len(baseline["new_unparsed"]), len(data) + 1)
        self.assertEqual(report(), baseline)
        with self.assertRaises(InvalidInput):
            report(checkpoint=dict(banner, value_i64=3))
        with self.assertRaises(InvalidInput):
            report(checkpoint=dict(banner, raw_bits=b"\x82"))
        for bad in (dict(data[0], value_i64=2), dict(data[1], bit_count=3), dict(data[2], value_f64=0.0),
                    dict(data[3], value_bool=False), dict(raw_ref, value_str="{}"), dict(data[5], raw_bits=None)):
            with self.assertRaises(InvalidInput):
                report([bad])
