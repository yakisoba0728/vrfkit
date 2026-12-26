"""Selected one-shot and continuous calls in the main actor population."""
from __future__ import annotations

import copy
import struct

from support import TempDirTestCase, write_rows
import movement_cue_fixtures as fx
import movement_cues as cues
import movement_input_fixtures as f
from wire_bits import WireError
from wire_fixtures import FIELD_SCHEMA, field_row, packed


class MovementCueTests(TempDirTestCase):
    def decode(self, rows, *, registry=fx.REG, build=f.BUILD, groups=fx.DECL):
        decoder = cues.Decoder(build, groups, registry, f.roster())
        return decoder.decode(list(enumerate(rows, 99)))

    def test_two_complete_routes_with_or_without_parameters(self):
        for shot in (False, True):
            for rich in (True, False):
                data = self.decode(fx.cue(shot, rich=rich))
                self.assertEqual(data["container_path"], fx.PORTAL if shot else fx.SLIDE)
                self.assertEqual(data["function"], fx.SHOT if shot else fx.PLAY)
                self.assertEqual(data["actor_class"], f.BODY)
                self.assertEqual(data["actor_open_ordinal"], 1)
                self.assertEqual(data["manager_net_guid"], 202)
                self.assertEqual(data["movement_tick"], 40)
                self.assertEqual(data["offset_ticks"], int(shot))
                self.assertEqual(data["start_movement_time"], 40 / 128)
                self.assertIs(data["is_slide"], not shot)

    def test_which_clock_belongs_to_the_cue(self):
        for leaf, offset in (("Stealth_E_Teleport_TeleportCast", 65), ("Sequoia_X_TeleportFromArena", 64),
                             ("Terra_E_RewindTime_UnequipDelay", -1), ("Deadeye_E_Teleport_Arrive", 0),
                             ("Teleporter_ProjectileTeleport_1P", 1)):
            name = "FXC_" + leaf
            package = ("/Game/Blueprints/Environment" if leaf.startswith("Teleporter") else
                       f"/Game/Characters/{leaf.split('_')[0]}/S0/Ability_{leaf.split('_')[1]}")
            reg = fx.REG | {145: (name + "_C", 147), 147: (package + "/" + name, None)}
            event = self.decode(fx.cue(True), registry=reg)
            self.assertEqual(event["offset_ticks"], offset)

    def test_reject_clock_damage_in_both_routes(self):
        for shot in (True, False):
            for raw in (0., -1., 3. / 256, float("nan"), float("inf"), 2. ** 25):
                rows = fx.cue(shot)
                rows[-2]["raw_bits"] = struct.pack("<f", raw)
                with self.assertRaises(WireError):
                    self.decode(rows)
            for change in ({"bit_count": 31}, {"value_f64": 2.}, {"compatible_checksum": 1},
                           {"packet_id": 8}, {"object_net_guid": 206}, {"channel_index": 33}):
                rows = fx.cue(shot)
                rows[-2].update(change)
                with self.assertRaises(WireError):
                    self.decode(rows)
            for i in (0, 1, 3, -2):
                rows = fx.cue(shot)
                del rows[i]
                with self.assertRaises(WireError):
                    self.decode(rows)
        with self.assertRaises(WireError):
            self.decode([])

    def test_manager_package_signature_and_scope(self):
        for reg in ({145: ("FXC_Other_C", 147)}, {147: ("/Game/Wrong/" + fx.PORTAL[:-2], None)},
                    {202: ("EffectManager", 300)}, {202: ("Other", 200)}, {202: ("EffectManager", None)}):
            with self.assertRaises(WireError):
                self.decode(fx.cue(True), registry=fx.REG | reg)
        for change in ({"actor_net_guid": 202}, {"object_net_guid": 0}, {"object_net_guid": 203},
                       {"channel_index": 40}, {"handle": 0}, {"group_path": "wrong"}):
            with self.assertRaises(WireError):
                self.decode([r | change for r in fx.cue(True)], registry=fx.REG | {203: ("EffectManager", 200)})
        for version in ("unrecognized", "++Ares-Core+release-12.11"):
            with self.assertRaises(WireError):
                self.decode(fx.cue(True), build=version)
        for group, slot in ((fx.CACHE, 1), (fx.BASE + ":" + fx.SHOT, 27), (fx.BASE + ":" + fx.SHOT, 12)):
            declared = copy.deepcopy(fx.DECL)
            del declared[group][slot]
            with self.assertRaises(WireError):
                self.decode(fx.cue(True, rich=True), groups=declared)
        for shot, pointer in ((True, 141), (False, 145)):
            rows = fx.cue(shot)
            rows[0]["raw_bits"] = packed(pointer)
            with self.assertRaisesRegex(WireError, "movement_cue_asset"):
                self.decode(rows)

    def test_one_shot_arguments_cannot_carry_foreign_values_or_self_owned_managers(self):
        for i, row in enumerate(fx.cue(True, rich=True)):
            rows = fx.cue(True, rich=True)
            rows[i]["value_bool"] = False
            with self.subTest(name=row["field_name"]), self.assertRaises(WireError):
                self.decode(rows)
        with self.assertRaises(WireError):
            self.decode([r | {"object_net_guid": 200} for r in fx.cue(True)],
                        registry=fx.REG | {200: ("EffectManager", 200)})

    def test_check_one_shot_members_other_than_clock(self):
        for i in range(len(fx.cue(True, rich=True))):
            rows = fx.cue(True, rich=True)
            rows[i]["raw_bits"] = b""
            with self.subTest(i=i), self.assertRaises(WireError):
                self.decode(rows)
        rows = fx.cue(True)
        with self.assertRaises(WireError):
            self.decode(rows[:-1])
        with self.assertRaises(WireError):
            self.decode(rows + rows[-1:])

    def select(self, fields, reg=fx.REG):
        p = self.tmp()
        write_rows(p / "fields.parquet", fields, FIELD_SCHEMA, row_group_size=3)
        return list(cues.selected(p, reg))

    def test_selection_shares_packet_and_handles_batches(self):
        shot, slide = fx.cue(True), fx.cue()
        unrelated = [r | {"packet_id": 10} for r in shot]
        unrelated[0]["raw_bits"] = packed(139)
        write = field_row(f.write())
        fields = [write, *unrelated, *shot, *slide, *shot]
        selected = self.select(fields)
        self.assertEqual([k for k, _ in selected], ["writes", "cues", "cues", "cues"])
        self.assertEqual([rows[0][0] for _, rows in selected],
                         [0, 1 + len(shot), 1 + 2 * len(shot), 1 + 2 * len(shot) + len(slide)])
        for (_, rows), expected in zip(selected[1:], (shot, slide, shot), strict=True):
            self.assertEqual([r for _, r in rows], expected)
        self.assertEqual(self.select(fields, {}), [("writes", [(0, write)])])
        damaged = shot[0] | {"field_name": "invalid"}
        self.assertEqual(self.select([damaged]), [("cues", [(0, damaged)])])
        hidden = write | {"field_name": "other"}
        self.assertEqual(self.select([hidden]), [("writes", [(0, hidden)])])
        for label, r in (("cues", shot[0]), ("writes", write)):
            damaged = r | {"compatible_checksum": 99}
            self.assertEqual(self.select([damaged]), [(label, [(0, damaged)])])

    def test_dictionary_columns_match_plain_strings(self):
        write = field_row(f.write())
        shot, slide = fx.cue(True), fx.cue()
        fields = [write, *shot, *slide, *shot, write | {"field_name": None, "raw_bits": None}]
        p = self.tmp()
        write_rows(p / "fields.parquet", fields, FIELD_SCHEMA, dictionary=("group_path", "field_name"),
                   row_group_size=3)
        for reg in (fx.REG, {}):
            with self.subTest(registry=bool(reg)):
                self.assertEqual(list(cues.selected(p, reg)), self.select(fields, reg))
        self.assertEqual([k for k, _ in self.select(fields)], ["writes", "writes", "cues", "cues", "cues"])

    def test_gap_and_wire_or_overlay_disagreement_are_visible(self):
        shot = fx.cue(True)
        for row in (shot[0] | {"value_i64": 0}, shot[0] | {"raw_bits": packed(139), "value_i64": 145}):
            [(label, rows)] = self.select([row, *shot[1:]])
            self.assertEqual(label, "cues")
            with self.assertRaises(WireError):
                self.decode([r for _, r in rows])
        [(label, rows)] = self.select([shot[0], field_row(), *shot[1:]])
        self.assertEqual((label, rows), ("cues", [(0, shot[0])]))
