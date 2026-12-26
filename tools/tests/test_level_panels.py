"""Synthetic anonymous panel openings, adjacent calls and input captures."""
import json
import unittest

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, malformed_manifests
import extract_recovered_rpcs as reader
from level_panels import PanelEvidence
import test_hold_interactions as interaction
from test_recovered_rpcs import calls, command, fixture, read, unresolved
from wire_bits import WireError
from wire_fixtures import field_row, packed

BUILD = "++Ares-Core+release-13.05"
GYM = "/Game/Environment/Plummet/Blueprints/GymControlPanel.GymControlPanel_C"
CACHE = GYM + "_ClassNetCache"
GAME = "/Game/GameModes/Bomb/BombGameState.BombGameState_C"
PHASE = "/Script/ShooterGame.ShooterGameState:MulticastSetPhase"
CLIENT = "/Script/ShooterGame.AresPlayerController:ClientGamePhaseBegin"
PAWN = "/Example/Player.Example_PC_C"
DECL = {
    **interaction.NAMES,
    GYM: {3: ("216", 4109980037), 12: ("215", 1710918439)},
    CACHE: {0: ("PlaySequence", 3976706528), 1: ("StopSequence", 527431051)},
    interaction.USABLE: {1: ("bIsActive", 2967469237)},
    GAME + "_ClassNetCache": {25: ("MulticastSetPhase", 1520891497)},
    PHASE: {0: ("NewPhase", 3954716686)},
    interaction.CTRL: {**interaction.NAMES[interaction.CTRL], 20: ("ClientGamePhaseBegin", 2539044092)},
    CLIENT: {0: ("NewPhase", 3954716686)},
}
SLOTS = {CACHE: {2}, GYM: {15}, interaction.USABLE: {9}}
NAMES = {a: "MyButton_C_UAID_" + letter * 18 + "_" + "5" * 10 for a, letter in ((101, "A"), (111, "F"))}
REG = {
    101: (NAMES[101], 103), 111: (NAMES[111], 103),
    103: ("PersistentLevel", 105), 105: ("Plummet_Art_PreroundSequences", 107),
    109: ("Usable", 101), 119: ("Usable", 111), 202: ("InteractableUser", 200),
}


def call(actor, packet, tick, handle):
    return unresolved(NAMES[actor], command(handle, 1), None, actor_net_guid=actor,
                      packet_id=packet, time_ms=tick, channel_index=actor - 50)


def phase(tick, packet, value):
    return field_row(group_path=GAME + "_ClassNetCache", actor_net_guid=40, channel_index=12,
                     field_name="MulticastSetPhase.NewPhase", compatible_checksum=3954716686, handle=25,
                     raw_bits=bytes([value]), bit_count=8, time_ms=tick, packet_id=packet)


def panels(play=False, early=False):
    rows = [phase(100, 2, 3)]
    for packet, actor in enumerate(NAMES, 5):
        identity = dict(actor_net_guid=actor, channel_index=actor - 50, time_ms=200, packet_id=packet)
        for handle, word in ((3, 1), (12, 3)):
            rows.append(field_row(identity, group_path=NAMES[actor], handle=handle,
                                  bit_count=3, raw_bits=bytes([word])))
        rows.append(field_row(identity, group_path=interaction.USABLE, field_name="bIsActive",
                              object_net_guid=actor + 8, handle=1, compatible_checksum=2967469237,
                              bit_count=1, raw_bits=bytes([1]), value_bool=True))
    if play:
        rows.extend([interaction.field(interaction.PS, 14, interaction.i32(256), ms=300, packet=7),
                     interaction.field(interaction.PS, 198, packed(200), ms=300, packet=7)])
        play_call = call(101, 20, 5000, 0)
        press = interaction.capture(254, True, ms=4969 if early else 5000, packet=12 if early else 21)
        rows.extend([*press, play_call] if early else [play_call, *press])
        rows.append(interaction.field(interaction.USER, 4, interaction.i32(8), ms=5000, packet=23))
        rows.extend(interaction.capture(254, False, ms=5086, packet=29))
    rows.extend([call(111, 40, 12000, 1), call(101, 41, 12000, 1), phase(14992, 70, 4)])
    rows.append(field_row(phase(14992, 71, 4), field_name="ClientGamePhaseBegin.NewPhase",
                          actor_net_guid=20, channel_index=3, group_path=interaction.CTRL, handle=20))
    return rows


def source(root, rows, *, registry=REG, declarations=DECL, build=BUILD):
    src = fixture(root, rows, declarations=declarations)
    manifest = src / "manifest.json"
    doc = json.loads(manifest.read_text(encoding="utf-8"))
    doc["replay_build"] = build
    manifest.write_text(json.dumps(doc), encoding="utf-8")
    actors = [(101, 200, 5, 51, None), (111, 200, 6, 61, None), (40, 0, 1, 12, GAME),
              (20, 0, 1, 3, interaction.CTRL.removesuffix("_ClassNetCache")), (90, 0, 1, 3, interaction.PS),
              (200, 0, 1, 3, PAWN)]
    pq.write_table(pa.Table.from_pylist([dict(actor_net_guid=a, time_ms=t, packet_id=p, channel_index=ch,
                                               class_path=g, event="open") for a, t, p, ch, g in actors]),
                   src / "actors.parquet")
    pq.write_table(pa.Table.from_pylist([dict(net_guid=a, path=n, outer_net_guid=p)
                                         for a, (n, p) in registry.items()]), src / "net_guids.parquet")
    pq.write_table(pa.table({"group_path": list(SLOTS), "declared_slots": [2, 15, 9]}),
                   src / "checkpoint_export_groups.parquet")
    return src


def report(root, rows, **kwargs):
    receipt = reader.extract(source(root, rows, **kwargs), root / "report")
    return receipt, calls(root / "report")


class SignatureTests(unittest.TestCase):
    def test_exact_instance_path_and_nonoptional_declarations(self):
        name = NAMES[101]
        self.assertEqual(read(name, command(0, 1), DECL, SLOTS, build=BUILD)["function"], "PlaySequence")
        self.assertEqual(read(name, command(1, 1), DECL, SLOTS)["function"], "StopSequence")
        with self.assertRaises(WireError):
            read(name, command(0, 1), DECL, SLOTS)
        for group in SLOTS:
            with self.assertRaises(WireError):
                read(name, command(1, 1), DECL, {**SLOTS, group: {2, 9}})
            with self.assertRaisesRegex(WireError, "declaration_mismatch"):
                read(name, command(1, 1), {**DECL, group: {}}, SLOTS)
        for wrong in (name + "1", name.lower(), "MyButton_C", name[:-1]):
            with self.assertRaises(WireError):
                read(wrong, command(1, 1), DECL, SLOTS)
        with self.assertRaises(WireError):
            read(name, command(1, 1).write(0, 1), DECL, SLOTS)


class PanelTests(TempDirTestCase):
    def test_objects_states_panels_controls_and_commands_share_one_scan(self):
        # The barrier tracks phases and the state machine tracks commands
        # on actor 101. Neither changes the panel's independent evidence.
        registry = {**REG, 211: ("SoundBarrierMarker7", 103),
                    212: ("StartTeleportAndCheckDestination_TeleportExecute", 101)}
        src = source(self.tmp(), panels(True), registry=registry)
        receipt, _ = self.assert_fields_passes_and_fallback(
            reader.extract, src, 1, 5, limit="extract_recovered_rpcs.PENDING_LIMIT")
        self.assertEqual(receipt["functions"], {"PlaySequence": 1, "StopSequence": 2})

    def test_malformed_manifest_is_refused_and_absent_is_fine_without_play(self):
        src = fixture(self.tmp(), [], declarations=DECL)
        manifest, play = src / "manifest.json", reader.Schema(BUILD, DECL, {})
        original = manifest.read_bytes()
        manifest.unlink()
        no_play = reader.Schema(BUILD, {**DECL, CACHE: {1: DECL[CACHE][1]}}, {})
        PanelEvidence.read(src, None, no_play, {}, {})
        for label, text in malformed_manifests(json.loads(original)):
            with self.subTest(label=label):
                manifest.write_text(text, encoding="utf-8")
                with self.assertRaises(ValueError):
                    PanelEvidence.read(src, None, play, {}, {})

    def test_stop_requires_an_independent_second_panel_and_later_phase(self):
        rows = panels()
        receipt, records = report(self.tmp(), rows)
        self.assertEqual(receipt["functions"], {"StopSequence": 2})
        left, right = records
        for a, b in ((left, right), (right, left)):
            panel = a["level"]["panel"]
            self.assertEqual(panel["paired_row_ordinal"], b["physical_row_ordinal"])
            self.assertEqual(panel["phase_four"]["time_ms"], 14992)
            self.assertEqual(panel["usable_net_guid"], a["identity"]["actor_net_guid"] + 8)
            self.assertEqual(a["call"]["body_bit_count"], 0)
            self.assertIsNone(panel["interaction"])

    def test_phase_boundaries_can_be_just_over_three_seconds(self):
        for gap in (2983, 3014):
            src = panels()
            for r in src[-2:]:
                r["time_ms"] = 12000 + gap
            receipt, records = report(self.tmp(), src)
            self.assertEqual(receipt["functions"], {"StopSequence": 2})
            for record in records:
                phase_four = record["level"]["panel"]["phase_four"]
                self.assertEqual(phase_four["client_row_ordinal"], len(src) - 1)
                self.assertEqual(phase_four["time_ms"], 12000 + gap)
        for gap in (2982, 3015):
            src = panels()
            for r in src[-2:]:
                r["time_ms"] = 12000 + gap
            self.assertEqual(report(self.tmp(), src)[0]["rejection_reasons"], {"panel_stop_time": 2})

    def test_client_phase_is_in_the_very_next_packet_and_row(self):
        for change in ({"packet_id": 72}, {"channel_index": 4}, {"time_ms": 14993}, {"actor_net_guid": 40},
                       {"group_path": GAME + "_ClassNetCache"}, {"object_net_guid": 42},
                       {"handle": 21}, {"compatible_checksum": 1}, {"bit_count": 7},
                       {"raw_bits": bytes([3])}, {"value_i64": 3}):
            src = panels()
            src[-1].update(change)
            with self.subTest(change=change):
                self.assertEqual(report(self.tmp(), src)[0]["counts"]["rejected"], 2)
        src = panels()
        unrelated = field_row(src[-2], field_name="Unrelated")
        for bad in (src[:-1], src + [src[-1]], src[:-1] + [unrelated, src[-1]]):
            self.assertEqual(report(self.tmp(), bad)[0]["counts"]["rejected"], 2)
        for path in (interaction.CTRL, CLIENT):
            self.assertEqual(report(self.tmp(), src, declarations={**DECL, path: {}})[0]["counts"]["rejected"], 2)

    def test_controller_phase_slot_moved_on_the_last_two_branches(self):
        src = panels()
        src[-1]["handle"] = 21
        decl = {**DECL, interaction.CTRL: {21: ("ClientGamePhaseBegin", 2539044092)}}
        for build in ("++Ares-Core+release-13.11", "++Ares-Core+release-china-13.11"):
            receipt, _ = report(self.tmp(), src, declarations=decl, build=build)
            self.assertEqual(receipt["functions"], {"StopSequence": 2})
        self.assertEqual(report(self.tmp(), src, declarations=decl)[0]["counts"]["rejected"], 2)

    def test_damaged_open_pair_or_phase_never_supplies_a_stop(self):
        for index, change in ((1, {"handle": 12}), (2, {"bit_count": 2}), (3, {"object_net_guid": 119}),
                              (3, {"raw_bits": bytes([0])}), (3, {"channel_index": 1}),
                              (-4, {"handle": 1}), (-4, {"raw_bits": bytes([3, 0])}),
                              (-3, {"time_ms": 12001}), (-3, {"packet_id": 42}),
                              (-3, {"raw_bits": bytes([1, 2])}), (-2, {"time_ms": 17000}),
                              (-2, {"raw_bits": bytes([3])}), (-2, {"compatible_checksum": 7})):
            rows = panels()
            rows[index].update(change)
            receipt, records = report(self.tmp(), rows)
            self.assertEqual(receipt["counts"]["rejected"], 2, (index, change))
            self.assertEqual([r["raw_bits_hex"] for r in records], [r["raw_bits"].hex() for r in rows[-4:-2]])
        for rows in (panels()[:-3] + panels()[-2:], panels()[:-2], panels() + [panels()[-2]]):
            receipt, records = report(self.tmp(), rows)
            self.assertTrue(records)
            self.assertEqual(receipt["counts"]["decoded"], 0)

    def test_optional_projections_cannot_override_panel_or_phase_windows(self):
        for i, name, value in ((1, "value_str", ""), (3, "value_i64", 1), (0, "value_bool", False),
                               (-2, "value_f64", 4.), (-1, "value_str", "4")):
            rows = panels()
            rows[i][name] = value
            with self.subTest(index=i):
                receipt, _ = report(self.tmp(), rows)
                self.assertEqual(receipt["counts"]["rejected"], 2)
        rows = panels(True)
        rows[12]["value_str"] = "8"
        receipt, _ = report(self.tmp(), rows)
        self.assertEqual(receipt["functions"], {"StopSequence": 2})
        self.assertEqual(receipt["rejection_reasons"], {"typed_disagreement": 1})

    def test_press_order_is_explicit_and_the_character_update_is_separate(self):
        for early in (False, True):
            receipt, (play, a, b) = report(self.tmp(), panels(True, early))
            self.assertEqual(receipt["functions"], {"PlaySequence": 1, "StopSequence": 2})
            self.assertEqual(play["call"]["parameters"], [])
            interaction = play["level"]["panel"]["interaction"]
            self.assertEqual(interaction["character_net_guid"], 200)
            self.assertEqual(interaction["change_id"], 8)
            self.assertEqual(interaction["press_offset_ms"], -31 if early else 0)
            self.assertEqual(interaction["release_offset_ms"], 86)
            self.assertNotEqual(a["physical_row_ordinal"], b["physical_row_ordinal"])

    def test_play_rejects_foreign_character_bad_input_or_wrong_clock(self):
        for index, change in ((7, {"raw_bits": interaction.i32(258)}), (8, {"raw_bits": packed(204)}),
                              (10, {"time_ms": 5100}), (10, {"packet_id": 24}),
                              (11, {"raw_bits": interaction.capture(1, True)[1]["raw_bits"]}),
                              (12, {"handle": 5}), (12, {"time_ms": 5001}),
                              (12, {"actor_net_guid": 204}), (12, {"raw_bits": bytes(4)}),
                              (14, {"raw_bits": interaction.capture(1, False)[1]["raw_bits"]})):
            rows = panels(True)
            rows[index].update(change)
            receipt, (play, a, b) = report(self.tmp(), rows)
            self.assertEqual(receipt["functions"], {"StopSequence": 2})
            self.assertIsNone(play["call"], (index, change))
            self.assertEqual(play["raw_bits_hex"], rows[9]["raw_bits"].hex())

    def test_mapped_edges_must_bracket_the_update_on_the_replay_controller(self):
        for start, count, patch in ((13, 2, {"packet_id": 23}), (10, 2, {"actor_net_guid": 200}),
                                    (10, 2, {"object_net_guid": 202}), (13, 2, {"channel_index": 4})):
            rows = panels(True)
            for row in rows[start:start + count]:
                row.update(patch)
            receipt, (play, _, _) = report(self.tmp(), rows)
            self.assertEqual(receipt["functions"], {"StopSequence": 2})
            self.assertIsNone(play["call"])
