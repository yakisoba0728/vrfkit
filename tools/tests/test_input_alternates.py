"""An item can belong to a player's targeting or post-death pawn."""
from __future__ import annotations

import json

from support import TempDirTestCase, write_rows
from test_extract_item_sequences import BODY, ITEM, capture
from test_input_actions import EARLY, STATE, generate, row, state
from test_input_equipment import make_row, open_row
from test_life_events import round_start
from wire_fixtures import packed

import extract_item_sequences as app
from input_equipment import AlternateInventory, Equipment
from inventory_slots import InventoryState
from movement_evidence import Actors
from wire_bits import WireError

FORM, PS, CONTROLLER, INV, SLOT = 804, 72, 22, 206, 208
GEAR = "/Script/ShooterGame.AresInventory"
SINGLE = "/Script/ShooterGame.ItemSlot"
SMONK = ("/Game/Characters/Smonk/Smonk_PC.Smonk_PC_C",
         "/Game/Characters/Smonk/Smonk_PostDeath_PC.Smonk_PostDeath_PC_C")
RIFT = ("/Game/Characters/Rift/Rift_PC.Rift_PC_C",
        "/Game/Characters/Rift/S0/Ability_X/WorldTargeting/Rift_TargetingForm_PC.Rift_TargetingForm_PC_C")
FIELDS = {"Owner": (11, 1022089157), "Instigator": (13, 220456479), "PlayerState": (14, 3964024390),
          "SpawnedCharacter": (198, 1413303948), "PossessedCharacter": (199, 338293695)}
REGISTRY = {INV: ("InventoryComponent", FORM)}
AT = {"time_ms": 100, "packet_id": 10}


def fixture(paths=SMONK):
    body, form = paths
    groups = {BODY: body, FORM: form, PS: STATE, ITEM: "SyntheticItem"}
    actors = [open_row(guid, cls=path) for guid, path in groups.items()]
    declared = {path: {h: (name, crc) for name, (h, crc) in FIELDS.items()} for path in groups.values()}
    declared[GEAR] = {2: ("ItemSlots", 3092365079), 21: ("NewCurrentEquippable", 3387035138)}
    declared[SINGLE] = {0: ("Contents", 914122246)}

    def ref(actor, name, target):
        return row(groups[actor], name, *FIELDS[name], packed(target), actor, typed=target)

    rows = [ref(PS, "Owner", CONTROLLER), ref(BODY, "Owner", CONTROLLER), ref(FORM, "Owner", CONTROLLER),
            ref(PS, "SpawnedCharacter", BODY), ref(PS, "PossessedCharacter", FORM), ref(BODY, "PlayerState", PS),
            ref(FORM, "PlayerState", PS), ref(FORM, "Instigator", BODY), ref(ITEM, "Owner", FORM),
            ref(ITEM, "Instigator", FORM), row(GEAR, "ItemSlots", 2, 3092365079, packed(SLOT), FORM, INV),
            row(SINGLE, "Contents", 0, 914122246, packed(ITEM), FORM, SLOT)]
    return actors, declared, rows


def equip():
    return make_row(ITEM, actor=FORM, obj=INV, time=100, packet=10)


def proof(paths=SMONK, *, late=(), omit=(), updates=None, strip=None, at=AT, write_at=23, write=None):
    actors, declared, rows = fixture(paths)
    if strip:
        del declared[strip[0]][strip[1]]
    population = Actors(actors)
    alt = AlternateInventory(EARLY, declared, population, REGISTRY)
    for index, r in enumerate(rows):
        if index not in omit:
            alt.observe(index, dict(r, **(updates or {}).get(index, {})))
    for i, r in late:
        alt.observe(i, r)
    gear = Equipment(EARLY, declared, population, REGISTRY, [(write_at, write or equip())])
    return alt.match(gear, at, 25, 20, PS, BODY, ITEM)


class AlternateTests(TempDirTestCase):
    def test_form_chains_preserve_slot_and_controller_witnesses(self):
        for paths in (SMONK, RIFT):
            with self.subTest(path=paths[0]):
                result = proof(paths)
                self.assertEqual(result["mode"], "alternate_between")
                self.assertEqual(result["possession"]["pawn_net_guid"], FORM)
                self.assertEqual(result["possession"]["source_body"]["character_net_guid"], BODY)
                self.assertEqual(result["possession"]["shared_owner_net_guid"], CONTROLLER)
                self.assertEqual(result["slot"]["slot_row_ordinal"], 10)
                self.assertEqual(result["slot"]["contents_row_ordinal"], 11)
                self.assertEqual(result["item_owner_row_ordinal"], 8)
                self.assertEqual(result["item_instigator_row_ordinal"], 9)
        self.assertIsNone(proof((SMONK[0], RIFT[1])))
        self.assertIsNone(proof((RIFT[0], SMONK[1])))

    def test_every_link_requires_time_channel_declaration_and_one_typed_value(self):
        for i in range(12):
            with self.subTest(i=i):
                self.assertIsNone(proof(omit=[i]))
                for edit in (dict(packet_id=11), dict(channel_index=4), dict(value_bool=True),
                             dict(compatible_checksum=7), dict(value_i64=0)):
                    with self.subTest(edit=edit):
                        self.assertIsNone(proof(updates={i: edit}))
        for key in ((STATE, 199), (SMONK[1], 14), ("SyntheticItem", 11), (GEAR, 2), (SINGLE, 0)):
            with self.subTest(key=key):
                self.assertIsNone(proof(strip=key))

    def test_missing_evidence_never_falls_back_to_later_physical_rows(self):
        _, _, rows = fixture()
        for i, observation in enumerate(rows):
            with self.subTest(i=i):
                self.assertIsNone(proof(omit=[i], late=[(25, observation)]))
                self.assertIsNone(proof(late=[(24, dict(observation, field_name="Lost"))]))
                self.assertIsNotNone(proof(late=[(26, dict(observation, field_name="Lost"))]))
                if i < 10:
                    self.assertIsNone(proof(late=[(24, dict(observation, object_net_guid=INV))]))

    def test_unique_slot_requires_inventory_identity_and_a_single_current_position(self):
        _, _, rows = fixture()
        inventory = InventoryState()
        inventory.observe(10, rows[10], EARLY)
        inventory.observe(11, rows[11], EARLY)
        for keys in ((FORM, INV, ITEM), (FORM, INV+2, ITEM), (float(FORM), INV, ITEM), (FORM, INV, 0)):
            witness = inventory.unique_item(*keys, at=(100, 10))
            self.assertEqual(bool(witness), keys[1] == INV and type(keys[0]) is int and keys[2] == ITEM)
        self.assertIsNone(inventory.unique_item(FORM, INV, ITEM, at=(100, 9)))
        inventory.observe(12, dict(rows[10], handle=3, compatible_checksum=15587442), EARLY)
        self.assertIsNone(inventory.unique_item(FORM, INV, ITEM))
        inventory.observe(13, dict(rows[10], raw_bits=packed(0), bit_count=8), EARLY)
        self.assertEqual(inventory.unique_item(FORM, INV, ITEM)["slot"], 1)

    def test_matching_item_and_controller_must_agree_and_are_not_reconstructed_from_slot(self):
        for i in (0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11):
            self.assertIsNone(proof(updates={i: dict(raw_bits=packed(30), bit_count=8, value_i64=30)}))
        _, _, rows = fixture()
        self.assertIsNone(proof(late=[(22, dict(rows[-1], raw_bits=packed(0), bit_count=8))]))
        self.assertIsNone(proof(updates={10: dict(object_net_guid=100)}))
        self.assertIsNone(proof(updates={11: dict(actor_net_guid=BODY)}))

    def test_equipment_write_boundary_is_separate_from_slot_and_owner_cutoff(self):
        self.assertIsNone(proof(write_at=19))
        self.assertEqual(proof(write_at=26)["mode"], "alternate_same_ms")
        self.assertIsNone(proof(write_at=26, write=dict(equip(), time_ms=101)))
        self.assertIsNone(proof(write_at=26, write=dict(equip(), packet_id=9)))
        self.assertIsNone(proof(write_at=23, write=dict(equip(), packet_id=11)))
        actors, declared, _ = fixture()
        alt = AlternateInventory(EARLY, declared, Actors(actors), REGISTRY)
        alt._advance(10)
        with self.assertRaisesRegex(WireError, "item_follow_order"):
            alt._advance(9)

    def test_parquet_projection_and_run_receipt_use_the_same_equipment_witness(self):
        root = self.tmp()
        actors, declared, rows = fixture(RIFT)
        records = [state()[0], *rows, *capture(ITEM), equip(), *capture(ITEM, 0)]
        export = generate(root, records, EARLY)
        manifest = export / "manifest.json"
        data = json.loads(manifest.read_bytes())
        for path, layout in declared.items():
            fields = [dict(handle=h, name=n, compatible_checksum=c) for h, (n, c) in layout.items()]
            data["net_field_export_groups"].append(dict(path=path, fields=fields))
        manifest.write_text(json.dumps(data), encoding="utf-8")
        write_rows(export / "actors.parquet", actors)
        write_rows(export / "net_guids.parquet",
                   [dict(net_guid=INV, path="InventoryComponent", outer_net_guid=FORM)])
        write_rows(export / "events.parquet", [round_start(10, 0)])
        out = root / "report"
        receipt = app.extract(export, out)
        proof = json.loads((out / "runs.ndjson").read_bytes())["following"]["confirmation"]
        self.assertEqual(receipt["runs"]["item"]["alternate_between"], 1)
        self.assertEqual(receipt["runs"]["item"]["unconfirmed"], 0)
        self.assertEqual(proof["equipment_row_ordinal"], 15)
        self.assertEqual(proof["slot"]["item_net_guid"], ITEM)
        self.assertEqual(proof["possession"]["pawn_class"], RIFT[1])
