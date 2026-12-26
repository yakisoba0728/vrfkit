"""Synthetic controller calls for footsteps, jump sounds and their emitters."""
import copy
import json
import struct
import unittest

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, dictionary_columns, read_parquet, run_cli
from wire_bits import WireError, iter_selected
from wire_fixtures import FIELD_SCHEMA, BitWriter, array, field_row, malformed_windows, packed
import test_input_actions as inputs
import movement_effects as wire
from movement_evidence import Actors
import extract_movement_effects as tool

BUILD = "++Ares-Core+release-13.11"
OLD = "++Ares-Core+release-11.08"
BASE = "/Script/ShooterGame.LocationalEffectManagerComponent"
CNC = BASE + "_ClassNetCache"
CALL = "ClientPlayOneShotEffectAtLocation"
ARGS = BASE + ":" + CALL
TAGS = "NetworkGameplayTagNodeIndex"
INVENTORY = "/Script/ShooterGame.AresInventory"
MEMBERS = {
    0: ("EffectContainer", 2464220081), 1: ("WaitOnReplicationActor", 320507500),
    2: ("FloatValues", 1776347100), 3: ("58", 2145146086), 4: ("Float", 3654548506),
    10: ("ObjectValues", 2603685570), 11: ("58", 1012937640), 12: ("100", 2873024973),
    22: ("248", 598402184), 23: ("249", 2526428638), 24: ("StartMovementTime", 2613419017),
}
NAMES = ("EffectContext", "Component", "Equippable", "Intensity", "Flag", "Material", "Count")
DECL = {CNC: {2: (CALL, 4095028357)}, ARGS: MEMBERS, TAGS: {
    n: ("FXC." + k, 0) for n, k in enumerate(NAMES, 220)}, INVENTORY: {22: ("NewCurrentEquippable", 3387035138)}}
LAUNCH = "/Game/Characters/_Core/FXC_JumpLaunch"
LAND = "/Game/Characters/_Core/FXC_JumpLand"
STEP = "/Game/Characters/_Core/FXC_Footstep"
WORLD = {
    22: ("LocationalEffectManager", 20), 42: ("Footsteps", 40),
    43: ("FXC_JumpLaunch_C", 45), 45: (LAUNCH, None), 47: ("FXC_JumpLand_C", 49),
    49: (LAND, None), 51: ("FXC_Footstep_C", 53), 53: (STEP, None),
    55: ("WrappedNoiseEventData", 57), 57: ("Default__FootstepsComponent", 59),
    59: ("/Script/ShooterGame", None), 60: ("InventoryComponent", 40),
}
CORE = "/Game/Characters/_Core/"
MODERN = CORE + "BaseReplayController.BaseReplayController_C"
JANUS = CORE + "BaseJanusController.BaseJanusController_C"
PAWN = "/Game/Characters/Test/Test_PC.Test_PC_C"
DECOY = "/Game/Characters/Stealth/S0/Ability_4/Pawn_Stealth_4_Decoy_V2.Pawn_Stealth_4_Decoy_V2_C"
ITEM = "/Game/Equippables/Test.Test_C"


def actors(pawn=PAWN, controller=MODERN):
    return [dict(actor_net_guid=guid, event="open", class_path=path, channel_index=channel,
                 packet_id=1, time_ms=20) for guid, path, channel in (
                     (20, controller, 3), (40, pawn, 5), (44, ITEM, 7))]


def values(tag, pairs, *, field=None, order=None):
    entries = []
    for i, (key, value) in enumerate(pairs):
        val = struct.pack("<f", value) if tag == 3 else packed(value)
        atoms = [(tag, len(packed(key)) * 8, packed(key)), (tag + 1, len(val) * 8, val)]
        entries.append((i, field(atoms) if field else atoms))
    return array([entries[i] for i in order] if order else entries)[0]


def rows(container=43, floats=((223, 1), (225, 7)), objects=None, yaw=16384):
    if objects is None:
        objects = ((220, 40), (221, 42), (222, 44), (65535, 55))
    turn = BitWriter().write(0, 1).write(bool(yaw), 1)
    if yaw:
        turn.write(yaw, 16)
    rotation, width = turn.write(0, 1).to_bytes()
    payloads = (packed(container), packed(0), values(3, floats), values(11, objects),
                struct.pack("<ddd", 8.25, 1.5, -2), rotation, struct.pack("<f", -1))
    result = []
    for h, r in zip((0, 1, 2, 10, 22, 23, 24), payloads):
        name, crc = MEMBERS[h]
        result.append(inputs.row(CNC, CALL + "." + name, 2, crc, r, actor=20, obj=22))
    result[5]["bit_count"] = width
    return result


def decoded(source=None, *, build=BUILD, decl=DECL, world=WORLD, events=None):
    decoder = wire.Decoder(build, decl, world, Actors(actors() if events is None else events))
    return decoder.decode(list(enumerate(rows() if source is None else source, 900)))


class MovementEffectTests(unittest.TestCase):
    def test_character_and_equipment_come_from_the_object_values(self):
        event = decoded()
        self.assertEqual((event["kind"], event["emitter_kind"]), ("jump_launch", "character"))
        self.assertEqual((event["actor_net_guid"], event["component_net_guid"]), (40, 42))
        self.assertEqual((event["actor_open_ordinal"], event["equippable_open_ordinal"]), (1, 2))
        self.assertEqual(event["equippable_net_guid"], 44)
        self.assertEqual(event["wrapped_noise_net_guid"], 55)
        self.assertEqual(event["position"], (8.25, 1.5, -2.))
        self.assertEqual(event["yaw_degrees"], 90.)
        self.assertEqual(event["material"], 7.)
        self.assertEqual(event["intensity"], 1.)
        self.assertIsNone(event["flag"])
        self.assertIsNone(event["count"])
        self.assertEqual(event["start_movement_time"], -1.)

    def test_absent_values_and_early_controller(self):
        source = rows(47, ((225, 22),), ((220, 40), (221, 42)), yaw=0)
        event = decoded(source, build=OLD, events=actors(controller=JANUS))
        self.assertEqual((event["kind"], event["yaw_degrees"]), ("jump_land", 0.))
        for name in ("intensity", "equippable_net_guid", "equippable_open_ordinal", "wrapped_noise_net_guid"):
            self.assertIsNone(event[name])
        self.assertEqual(decoded(rows(51, ((223, .5), (224, 1), (225, 3))))["flag"], 1.)
        self.assertEqual(decoded(rows(51, ((223, -1), (225, 3))))["intensity"], -1.)

    def test_noise_reference_changes_before_the_controller_does(self):
        both = actors(controller=JANUS)
        no_noise = rows(objects=((220, 40), (221, 42), (222, 44)))
        for version in ("12.00", "12.06"):
            build = "++Ares-Core+release-" + version
            self.assertEqual(decoded(build=build, events=both)["wrapped_noise_net_guid"], 55)
            with self.assertRaises(WireError):
                decoded(no_noise, build=build, events=both)
        with self.assertRaises(WireError):
            decoded(build=OLD, events=both)
        with self.assertRaises(WireError):
            decoded(no_noise)

    def test_decoy_count_and_second_component_do_not_create_a_player(self):
        fake = decoded(rows(51, ((225, 4), (226, 8))), events=actors(DECOY))
        self.assertEqual((fake["kind"], fake["emitter_kind"], fake["count"]), ("footstep", "decoy", 8.))
        alt = {**WORLD, 42: ("FootstepsStealthTheme_AlllyOnly", 40)}
        self.assertEqual(decoded(rows(47), events=actors(DECOY), world=alt)["component_path"], alt[42][0])
        with self.assertRaises(WireError):
            decoded(rows(47), world=alt)

    def test_tag_names_are_per_manifest(self):
        new_tags = {i + 35: value for i, value in DECL[TAGS].items()}
        source = rows(51, ((258, 1), (260, 17)), ((255, 40), (256, 42), (257, 44), (65535, 55)))
        with self.assertRaises(WireError):
            decoded(source)
        self.assertEqual(decoded(source, decl={**DECL, TAGS: new_tags})["material"], 17.)
        for h in (220, 221, 222, 223, 225):
            for value in (("FXC.Other", 0), (DECL[TAGS][h][0], 12)):
                with self.assertRaises(WireError):
                    decoded(decl={**DECL, TAGS: {**DECL[TAGS], h: value}})

    def test_repeated_arrays_still_check_length_raw_tags_and_exported_values(self):
        reader = wire.Decoder(BUILD, DECL, WORLD, Actors(actors()))
        reader.decode(list(enumerate(rows())))
        for change in ({"value_str": "[]"}, {"bit_count": 207},
                       {"raw_bits": values(3, [(230, 1), (225, 2)])}):
            altered = rows()
            altered[2].update(change)
            with self.assertRaises(WireError):
                reader.decode(list(enumerate(altered)))
        again = reader.decode(list(enumerate(rows(floats=((223, 1), (225, 2))))))
        self.assertEqual(again["material"], 2.)
        floats = rows()
        floats[2]["value_str"] = '[{"tag":223,"value":true},{"tag":225,"value":7}]'
        with self.assertRaises(WireError):
            reader.decode(list(enumerate(floats)))

    def test_bad_group_function_argument_and_array_child(self):
        for path in (CNC, ARGS):
            for h in DECL[path]:
                bad = copy.deepcopy(DECL)
                bad[path][h] = (DECL[path][h][0], 1)
                with self.assertRaises(WireError):
                    decoded(decl=bad)
        with self.assertRaises(WireError):
            decoded(build="++Ares-Core+release-99.99")

    def test_missing_extra_misordered_or_spliced_rows(self):
        source = rows()
        for bad in (source[1:], source[:-1], [*source, source[0]], [source[1], source[0], *source[2:]]):
            with self.assertRaises(WireError):
                decoded(bad)

        for k, v in (("group_path", "other"), ("handle", 0), ("channel_index", 6), ("time_ms", 80),
                     ("packet_id", 11), ("actor_net_guid", 42), ("object_net_guid", 88),
                     ("field_name", "Other.248"), ("compatible_checksum", 0)):
            bad = rows()
            bad[4][k] = v
            with self.assertRaises(WireError):
                decoded(bad)
        items = list(enumerate(source))
        items[5] = (19, source[5])
        with self.assertRaises(WireError):
            wire.Decoder(BUILD, DECL, WORLD, Actors(actors())).decode(items)

    def test_actor_scope_outer_and_static_package(self):
        for guid, value in ((22, ("LocationalEffectManager", 42)), (42, ("Footsteps", 44)),
                            (42, ("Other", 40)), (43, ("Unknown", 45)), (45, (LAND, None)),
                            (55, ("Other", 57)), (57, ("Default__FiringStateComponent", 59)),
                            (59, ("/Script/Other", None))):
            with self.assertRaises(WireError):
                decoded(world={**WORLD, guid: value})
        with self.assertRaises(WireError):
            decoded(events=actors(controller=JANUS))
        for i, name, value in ((0, "channel_index", 8), (0, "packet_id", 11), (1, "time_ms", 101)):
            events = actors()
            events[i][name] = value
            with self.assertRaises(WireError):
                decoded(events=events)
        for extra in (actors()[1], dict(actors()[1], event="close", time_ms=99, packet_id=9)):
            with self.assertRaises(WireError):
                decoded(events=[*actors(), extra])
        self.assertEqual(decoded(events=[*actors(), dict(actors()[1], event="dormant")])["actor_net_guid"], 40)

    def test_position_and_rotation_require_exact_binary_windows(self):
        for i, reason in ((4, "effect_position_width"), (5, "effect_rotation")):
            for bad in malformed_windows(rows()[i]):
                source = rows()
                source[i] = bad
                with self.subTest(row=bad), self.assertRaisesRegex(WireError, f"^{reason}$"):
                    decoded(source)

    def test_all_windows_consume_exactly_and_rotation_padding_is_zero(self):
        for i in range(7):
            for delta in (-1, 1, 8):
                bad = rows()
                r = bad[i]
                r["bit_count"] += delta
                r["raw_bits"] = (r["raw_bits"] + bytes(1))[:(r["bit_count"] + 7) // 8]
                with self.assertRaises(WireError):
                    decoded(bad)
        for idx, value in ((0, packed(43)[:-1] + b"\x57\0"), (1, packed(40)), (6, struct.pack("<f", 0.)),
                           (4, struct.pack("<ddd", 1, float("inf"), 3)), (5, bytes([3, 0, 1])),
                           (5, bytes([2, 0, 129]))):
            source = rows()
            source[idx].update(raw_bits=value, bit_count=19 if idx == 5 else len(value) * 8)
            with self.assertRaises(WireError):
                decoded(source)

    def test_array_framing_duplicates_sparse_writes_and_numeric_types(self):
        items = [(223, 1), (225, 2)]
        for raw in (values(3, items[::-1], order=[1, 0]), values(3, items, field=lambda a: a[::-1]),
                    values(3, items, field=lambda a: a + a), values(3, items, field=lambda a: a[:1]),
                    values(3, items, field=lambda a: [(6, *a[0][1:]), a[1]]),
                    values(3, [(223, 1), *items]), values(3, [(223, float("nan")), (225, 1)]),
                    values(3, [(225, 1.25)]), b"\x05\0" + values(3, items)[1:],
                    packed(3) + values(3, items)[1:]):
            source = rows()
            source[2].update(raw_bits=raw, bit_count=len(raw) * 8)
            with self.assertRaises(WireError):
                decoded(source)

    def test_typed_disagreements_do_not_override_the_wire(self):
        for i, key, value in ((0, "value_i64", 51), (1, "value_i64", 2), (2, "value_str", "[]"),
                              (3, "value_str", '[{"tag":220,"value":42}]'),
                              (4, "value_str", "(8.25,1.5,2)"), (5, "value_str", "rot(0,10,0)"),
                              (6, "value_f64", 0.)):
            bad = rows()
            bad[i][key] = value
            with self.assertRaises(WireError):
                decoded(bad)

    def test_no_foreign_projection_can_be_silently_ignored(self):
        for i in range(7):
            allowed = ("value_i64", "value_i64", "value_str", "value_str", "value_str", "value_str", "value_f64")[i]
            for k, v in (("value_i64", 0), ("value_f64", 0.), ("value_str", ""), ("value_bool", False)):
                if k != allowed:
                    bad = rows()
                    bad[i][k] = v
                    with self.subTest(i=i, key=k), self.assertRaises(WireError):
                        decoded(bad)

    def test_malformed_width_cannot_reuse_a_cached_array_or_match_the_sentinel(self):
        reader = wire.Decoder(BUILD, DECL, WORLD, Actors(actors()))
        reader.decode(list(enumerate(rows())))
        for i in (2, 3, 6):
            for change in malformed_windows(rows()[i]):
                bad = rows()
                bad[i] = change
                with self.subTest(i=i, change=change), self.assertRaises(WireError):
                    reader.decode(list(enumerate(bad)))

    def test_signed_zero_float_json_matches_rust_writer(self):
        # Rust push_f64 renders -0.0 as the JSON token "-0".
        for raw, token, agrees in ((-0., "-0", True), (0., "-0", False), (-0., "0", False)):
            source = rows(floats=((223, raw), (225, 7)))
            source[2]["value_str"] = '[{"tag":223,"value":%s},{"tag":225,"value":7}]' % token
            if agrees:
                self.assertEqual(struct.pack("<f", decoded(source)["intensity"]), struct.pack("<f", -0.))
            else:
                with self.assertRaisesRegex(WireError, "effect_array_text"):
                    decoded(source)

    def test_json_object_tags_and_guids_require_integers(self):
        objects = '[{"tag":220,"value":40},{"tag":221,"value":42},{"tag":222,"value":44},{"tag":65535,"value":55}]'
        source = rows()
        source[3]["value_str"] = objects
        self.assertEqual(decoded(source)["actor_net_guid"], 40)
        for text in (objects.replace('"tag":220', '"tag":220.0'),
                     objects.replace('"value":40', '"value":40.0')):
            bad = rows()
            bad[3]["value_str"] = text
            with self.assertRaisesRegex(WireError, "effect_array_text"):
                decoded(bad)


def sample(packet, tick, timestamp, vertical, *, actor=40, yaw=90., x=8.25, z=76.):
    return dict(character_net_guid=actor, time_ms=tick, packet_id=packet, timestamp=timestamp,
                pos_x=x, pos_y=1.5, pos_z=z, vel_x=400., vel_y=0., vel_z=vertical, yaw=yaw)


def equip(item=44):
    return inputs.row(INVENTORY, "NewCurrentEquippable", 22, 3387035138, packed(item), actor=40, obj=60)


def fixture(root, calls, *, before=None, moves=None, press=True, pawn=PAWN, tag=True):
    first = [dict(r, time_ms=88, packet_id=5) for r in inputs.state(pawn=40)]
    if before is None:
        before = [dict(equip(), time_ms=90, packet_id=6)]
    data = first + before + calls
    if press is not None:
        raw = inputs.window(3, BitWriter().write(int(press), 2))
        data += [dict(r, packet_id=11) for r in inputs.call(raw)]
    src = inputs.generate(root, data)
    path = src / "manifest.json"
    doc = json.loads(path.read_text(encoding="utf-8"))
    for group, members in DECL.items():
        if group == TAGS and not tag:
            continue
        doc["net_field_export_groups"].append(dict(path=group, fields=[
            dict(handle=h, name=name, compatible_checksum=crc) for h, (name, crc) in members.items()]))
    path.write_text(json.dumps(doc), encoding="utf-8")
    pq.write_table(pa.Table.from_pylist(actors(pawn)), src / "actors.parquet")
    guids = [dict(net_guid=i, path=n, outer_net_guid=p) for i, (n, p) in WORLD.items()]
    pq.write_table(pa.Table.from_pylist(guids), src / "net_guids.parquet")
    if moves is None:
        moves = [sample(9, 100, 88, 0., yaw=89.), sample(9, 100, 88, 0., actor=48),
                 sample(12, 108, 89, 665., x=12., z=81.)]
    pq.write_table(pa.Table.from_pylist(moves), src / "movement.parquet")
    return src


def records(out):
    return [json.loads(line) for line in (out / "effects.ndjson").read_text(encoding="utf-8").splitlines()]


class ExtractionTests(TempDirTestCase):
    def test_following_jump_press_shares_the_scan_and_preserves_fallback_order(self):
        source = fixture(self.tmp(), rows() + [dict(equip(), packet_id=12)])
        receipt, output = self.assert_fields_passes_and_fallback(tool.extract, source, 1, 2)
        self.assertEqual(receipt["counts"]["jump_with_press"], 1)
        event, = records(output)
        self.assertEqual(event["jump_presses"][0]["data_parameter"]["physical_row_ordinal"], 12)
        self.assertTrue(event["later_equipment"]["matches"])

    def test_failed_sound_write_closes_the_input_reader(self):
        source = fixture(self.tmp(), rows() + rows(47))
        with self.assert_failed_write_closes_readers(tool, "effects.ndjson") as out:
            tool.extract(source, out)

    def test_selected_window_requires_binary_data(self):
        self.assert_rejects_nonbinary_window(tool.extract, fixture(self.tmp(), rows(), before=[], press=None))

    def extract(self, calls, **kwargs):
        root = self.tmp()
        receipt = tool.extract(fixture(root, calls, **kwargs), root / "out")
        return receipt, records(root / "out")

    def test_same_pawn_movement_preceding_inventory_and_following_press(self):
        report, (event,) = self.extract(rows())
        self.assertEqual(report["counts"]["decoded"], 1)
        self.assertEqual(report["counts"]["jump_with_press"], 1)
        self.assertEqual(report["input_sha256_before"], report["input_sha256_after"])
        self.assertEqual(set(report["input_sha256_before"]),
                         {"actors.parquet", "movement.parquet", "net_guids.parquet", "fields.parquet", "manifest.json"})
        self.assertEqual(event["status"], "decoded")
        self.assertEqual(event["identity"]["actor_net_guid"], 20)
        self.assertEqual(event["event"]["actor_net_guid"], 40)
        self.assertEqual(event["event"]["equippable_class"], ITEM)
        self.assertEqual(event["equipment"]["physical_row_ordinal"], 2)
        self.assertTrue(event["equipment"]["matches"])
        self.assertEqual(event["jump_presses"][0]["data_parameter"]["physical_row_ordinal"], 11)
        movement = event["movement"]
        self.assertEqual(movement["previous"]["physical_row_ordinal"], 0)
        self.assertEqual(movement["next"]["physical_row_ordinal"], 2)
        self.assertTrue(movement["yaw_matches_next"])
        self.assertTrue(movement["upward_transition"])
        self.assertFalse(movement["landing_transition"])
        self.assertEqual(movement["previous_xy_distance_cm"], 0.)
        self.assertEqual([r["physical_row_ordinal"] for r in event["parameters"]], list(range(3, 10)))
        self.assertEqual(event["parameters"][5]["raw_bits_hex"], rows()[5]["raw_bits"].hex())

    def test_landing_and_release(self):
        moves = [sample(9, 100, 72, -512.), sample(12, 108, 73, 0., yaw=28.)]
        report, (event,) = self.extract(rows(47), moves=moves, press=False)
        self.assertEqual(report["counts"]["jump_with_press"], 0)
        self.assertEqual(event["jump_presses"], [])
        self.assertTrue(event["movement"]["landing_transition"])
        self.assertFalse(event["movement"]["upward_transition"])
        self.assertFalse(event["movement"]["yaw_matches_next"])

    def test_gap_reset_ambiguous_packet_and_nonfinite_samples(self):
        a, b = sample(9, 100, 88, 0.), sample(12, 108, 89, 650.)
        motion = tool.Movement(pa.Table.from_pylist([a, dict(b, yaw=float("nan"))]))
        self.assertIsNone(motion.bracket(40, rows()[0]))
        for moves in ([a], [b], [a, dict(b, character_net_guid=50)], [a, dict(b, timestamp=87)],
                      [a, dict(b, timestamp=90)], [a, dict(b, time_ms=126)], [a, a, b], [a, b, b],
                      [a, dict(b, packet_id=9)], [a, dict(b, yaw=float("nan"))]):
            _, (event,) = self.extract(rows(), moves=moves)
            self.assertEqual(event["status"], "decoded")
            self.assertIsNone(event["movement"])
        _, (event,) = self.extract(rows(51), pawn=DECOY)
        self.assertIsNone(event["movement"])
        self.assertEqual(event["jump_presses"], [])

    def test_equipment_is_preceding_and_invalidated_by_bad_writes(self):
        _, (event,) = self.extract(rows() + [equip()], before=[], press=None)
        self.assertIsNone(event["equipment"])
        self.assertEqual(event["jump_presses"], [])
        for bad in (dict(equip(), handle=21), dict(equip(), value_i64=98),
                    dict(equip(), object_net_guid=42), dict(equip(), compatible_checksum=12)):
            report, (event,) = self.extract(rows(), before=[equip(), bad])
            self.assertIsNone(event["equipment"])
            self.assertEqual(report["counts"]["invalid_equipment"], 1)
        _, (event,) = self.extract(rows(), before=[equip(0)])
        self.assertEqual(event["equipment"]["item_net_guid"], 0)
        self.assertFalse(event["equipment"]["matches"])

    def test_later_equipment_in_the_same_tick_keeps_its_own_order(self):
        late = dict(equip(), packet_id=12)
        report, (event,) = self.extract(rows() + [late], before=[equip(48)], press=None)
        self.assertFalse(event["equipment"]["matches"])
        self.assertEqual(event["equipment"]["item_net_guid"], 48)
        self.assertTrue(event["later_equipment"]["matches"])
        self.assertEqual(event["later_equipment"]["physical_row_ordinal"], 10)
        self.assertEqual(report["counts"]["later_equipment_matches"], 1)
        _, (event,) = self.extract(rows() + [late, dict(equip(0), packet_id=13)])
        self.assertTrue(event["equipment"]["matches"])
        self.assertFalse(event["later_equipment"]["matches"])
        self.assertEqual(event["later_equipment"]["physical_row_ordinal"], 11)
        for after in ([dict(late, time_ms=101)], [dict(late, packet_id=9)], [late, dict(late, handle=3)]):
            _, (event,) = self.extract(rows() + after)
            self.assertIsNone(event["later_equipment"])

    def test_dictionary_fields_keep_selection_and_nulls(self):
        root = self.tmp()
        src = fixture(root, rows())
        plain = tool.extract(src, root / "plain")
        path = src / "fields.parquet"
        pq.write_table(dictionary_columns(read_parquet(path), "field_name", "group_path"), path)
        encoded = tool.extract(src, root / "encoded")
        self.assertEqual(encoded["counts"], plain["counts"])
        self.assertEqual(encoded["effects_sha256"], plain["effects_sha256"])
        selected = [field_row(field_name=n, group_path=g, handle=h) for n, g, h in (
            (wire.CALL + ".EffectContainer", wire.CNC, 2), (tool.EQUIP, wire.CNC, 2),
            ("Other", "other", 2), (None, wire.CNC, 2), ("Other", "other", None))]
        table = pa.Table.from_pylist(selected, schema=FIELD_SCHEMA)
        pq.write_table(dictionary_columns(table, "field_name", "group_path"), path)
        self.assertEqual([i for i, _ in iter_selected(path, tool._COLUMNS, tool._mask)], [0, 1, 3])

    def test_identity_error_precedence_and_missing_keys(self):
        with self.assertRaisesRegex(WireError, "effect_declaration"):
            decoded(rows()[:1], decl={**DECL, CNC: {}})
        with self.assertRaisesRegex(WireError, "effect_parameters"):
            decoded(rows()[:1])
        bad = rows()
        del bad[0]["time_ms"]
        with self.assertRaises(KeyError):
            decoded(bad)
        bad = rows()
        del bad[1]["time_ms"]
        items = list(enumerate(bad, 900))
        items[1] = (19, bad[1])
        with self.assertRaisesRegex(WireError, "effect_member"):
            wire.Decoder(BUILD, DECL, WORLD, Actors(actors())).decode(items)

    def test_back_to_back_calls_and_missing_middle_row(self):
        body = rows()
        damaged = body[:3] + [field_row(field_name="gap", group_path="other", handle=0)] + body[4:]
        report, events = self.extract(rows(51) + damaged + rows(47))
        self.assertEqual(report["counts"]["parameter_rows"], 20)
        self.assertEqual(report["counts"]["decoded"], 2)
        self.assertEqual(report["counts"]["rejected"], 2)
        self.assertEqual([r["event"]["kind"] if r["event"] else None for r in events],
                         ["footstep", None, None, "jump_land"])
        self.assertEqual([r["raw_bits_hex"] for x in events[1:3] for r in x["parameters"]],
                         [r["raw_bits"].hex() for r in body[:3] + body[4:]])

    def test_rejection_cli_preserves_all_parameters_and_refuses_an_overwrite(self):
        root = self.tmp()
        src = fixture(root, rows(), tag=False)
        out = root / "out"
        status, stdout, _ = run_cli(tool.main, "--export-dir", src, "--out-dir", out)
        self.assertEqual(status, 1)
        self.assertIn("effect_tag", stdout)
        event, = records(out)
        self.assertIsNone(event["event"])
        self.assertEqual(len(event["parameters"]), 7)
        with self.assertRaises(ValueError):
            tool.extract(src, out)
        with self.assertRaises(ValueError):
            tool.extract(src, src / "new")

    def test_cli_rejects_corrupt_supporting_observations(self):
        for key, data in (
                ("invalid_equipment", [dict(equip(), value_bool=False)]),
                ("invalid_equipment", [dict(equip(), handle=99)]),
                ("input_errors", inputs.call(b"\x00"))):
            root = self.tmp()
            src = fixture(root, rows(), before=data)
            with self.subTest(key=key, data=data):
                status, stdout, _ = run_cli(tool.main, "--export-dir", src, "--out-dir", root / "out")
                self.assertEqual(status, 1)
                self.assertEqual(json.loads(stdout.splitlines()[0])[key], 1)
                event, = records(root / "out")
                self.assertIsNone(event["equipment"])
                self.assertEqual(event["status"], "decoded")

    def test_malformed_manifest_is_rejected(self):
        self.assert_rejects_bad_manifest(tool.extract, fixture(self.tmp(), []))
