"""Attached-section identity, pool steps and preservation of rejected inputs."""
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from tests.support.armor import BASIC, CACHE, LIGHT, NATIVE, PLASMA, POOL, armor_export, loss, set_life
from tests.support.evidence import export, field, packed, ref
from tests.support.isolated import invoke, read_stream, receipt
from tests.support.observations import bits
from vrfkit_tools.extract import armor, write_view
from vrfkit_tools.parquet import Export, armor_sections
from vrfkit_tools.wire import InputError


class ArmorTests(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve() / "source"

    def read(self, **opts):
        return armor.build(Export.open(armor_export(self.root, **opts)))

    def test_cached_section_members_are_read_only(self):
        for name in armor_sections.ROUTES:
            members, _, _, index = armor_sections._signature(name, "13.11")
            with self.subTest(name=name), self.assertRaises(TypeError):
                members[index] = ("changed", 0)
            self.assertEqual(members[index][0], armor_sections.INDEX)

    def test_ownership_and_pool_in_isolation(self):
        root = armor_export(self.root)
        (root / "events.parquet").unlink()
        folder = invoke("armor", root)
        info = receipt(folder)
        self.assertEqual(len(info["input_sha256_before"]), 9)
        self.assertEqual(info["counts"]["snapshot_life"], 2)
        self.assertEqual(info["counts"]["snapshot_native_property"], 1)
        self.assertEqual(info["counts"]["armor_elements"], 2)
        self.assertEqual(info["counts"]["corroborated_changes"], 2)
        self.assertEqual(info["counts"]["shield_depleted_damage"], 1)
        self.assertEqual(info["counts"]["plus_2s_shield_depleted_damage"], 0)
        item, = read_stream(folder, "ownership")
        self.assertEqual(item["command_row_ordinals"], [4])
        self.assertEqual(item["plus_2s_command_row_ordinals"], [])
        self.assertEqual(item["pairs"], [dict(owner_row_ordinal=0, instigator_row_ordinal=1)])
        self.assertEqual(item["section_net_guid"], 22)
        self.assertEqual(item["character_net_guid"], 8)
        step = read_stream(folder, "pool_steps")[-1]
        self.assertEqual(step["status"], "agrees")
        self.assertEqual(step["residual"], 0.0)
        self.assertEqual(step["life_writes"][0]["echo_row_ordinals"], [13])

    def test_preserved_native_and_blueprint_parameter_windows(self):
        for kind, source in (("blueprint", "blueprint_parameters"), ("native", "native_body"),
                             ("preserved", "preserved")):
            with self.subTest(kind=kind):
                data = self.read(kind=kind)
                self.assertFalse(data.problems)
                owner = data.streams["observations"][4]["event"]
                self.assertEqual(owner["source"], source)
                self.assertEqual(owner["value"], 200)
                self.assertEqual(owner["character_net_guid"], 8)
                self.assertEqual(data.counts["same_tick_pair"], 1)
                self.assertEqual(data.counts["pool_agrees"], 1)

    def test_snapshot_does_not_supply_prior_life(self):
        with_snapshot = self.read()
        without = self.read(saved=[])
        for key in ("ownership", "changes", "markers", "pool_steps"):
            self.assertEqual(with_snapshot.streams[key], without.streams[key])
        self.assertEqual(with_snapshot.streams["changes"][0]["previous_residual"], 0.0)

    def test_light_break_and_no_plasma_steps(self):
        data = self.read(light=True)
        self.assertEqual(data.counts["break_damage"], 1)
        self.assertEqual(data.streams["pool_steps"], [])
        self.assertEqual(data.streams["markers"][0]["kind"], "break")

    def test_break_and_hidden_owner_projections_must_agree_with_raw_evidence(self):
        owner = field(None, 300, 20, group=NATIVE, handle=5, object_net_guid=22, bits=ref(200))
        marker = field("OnArmorBreak", 310, 20, group=LIGHT + CACHE, handle=0, bits=bits(0, 9))
        clear = field(None, 140, 20, group=NATIVE, handle=5, object_net_guid=22, bits=ref(0))
        raw = self.read(light=True, extra=[owner, marker], saved=[clear])
        typed = self.read(light=True, extra=[dict(owner, value_i64=200), dict(marker, value_bool=True)],
                          saved=[dict(clear, value_i64=0)])
        self.assertFalse(typed.problems)
        self.assertEqual(typed.counts, raw.counts)
        self.assertEqual(typed.streams["markers"], raw.streams["markers"])
        for bad, reason in ((dict(owner, value_i64=0), "reference_disagreement"),
                            (dict(marker, value_bool=False), "armor_typed_value"),
                            (dict(marker, value_i64=1), "armor_typed_value"),
                            (dict(marker, value_bool=True, raw_bits=b"\0\2"), "armor_marker")):
            with self.subTest(reason=reason):
                self.assertIn(reason, self.read(light=True, extra=[bad]).problems)

    def test_rejection_cuts_ownership_and_is_preserved(self):
        data = self.read(cut=True)
        self.assertEqual(data.problems, ("armor_member_identity",))
        self.assertEqual(data.counts["corroborated_changes"], 0)
        self.assertIsNone(data.streams["changes"][0]["previous_life"])
        failure, = [r for r in data.streams["observations"] if r["status"] != "decoded"]
        self.assertIsNone(failure["event"])
        self.assertEqual(failure["parameters"][0]["raw_bits_hex"], "01")

    def test_pool_disagreement_is_a_measurement(self):
        data = self.read(decline=9.)
        self.assertFalse(data.problems)
        self.assertEqual(data.counts["pool_different"], 1)
        self.assertEqual(data.streams["pool_steps"][-1]["residual"], -1.)

    def test_reject_incomplete_life_out_of_range_and_bad_index(self):
        self.assertIn("armor_slots", self.read(sizes={BASIC: 6}).problems)
        for extra, reason in ((set_life(360, 0., omit=True), "armor_missing_amount"),
                              (set_life(360, 26.), "armor_life_range"),
                              (loss(350, index=0), "armor_damage_event_index"),
                              (loss(350, attached=0), "armor_damage_null"),
                              (loss(350, tail=[(22, 1., -1.)]), "armor_damage_reference")):
            report = self.read(extra=extra)
            self.assertIn(reason, report.problems)
            self.assertEqual(report.counts["rejected"] + report.counts["rejected_damage"], 1)

    def test_adjacent_force_pool_allows_omitted_amount_without_imputing_it(self):
        force = field(POOL + ".RegenPool", 360, 20, 50., bits=packed("d", 50.), handle=1,
                      checksum=3985044800, group=PLASMA + CACHE)
        result = self.read(extra=[force, *set_life(360, 0., omit=True)])
        self.assertEqual(result.counts["omitted_life"], 1)
        self.assertIsNone(result.streams["pool_steps"][-1]["life_writes"][0]["value"])
        self.assertFalse(result.problems)

    def test_empty_and_missing_checkpoints(self):
        folder = invoke("armor", export(self.root))
        self.assertEqual(len(receipt(folder)["output_sha256"]), 6)
        self.assertEqual(read_stream(folder, "ownership"), [])
        (self.root / "checkpoint_fields.parquet").unlink()
        with self.assertRaises(InputError):
            write_view(self.root, view="armor", out=folder.parent / "no-checkpoint")
