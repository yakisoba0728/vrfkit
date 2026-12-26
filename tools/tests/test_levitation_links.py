"""Synthetic cross-stream controls for Paprika's force and item records."""
import struct

from support import TempDirTestCase, run_cli
from levitation_tracks import Scene
from replication_schema import Declarations
from wire_bits import WireError
from wire_fixtures import field_row, malformed_windows, packed, rpc_key_aliases
import levitation_force as force
import test_gameplay_effects as gas
import test_levitation as base

MANAGER = "/Script/ShooterGame.ForceModuleManagerComponent"
CNC = MANAGER + "_ClassNetCache"
APPLY = "NetMulticastApplyForceModule"
REMOVE = "NetMulticastRemoveForceModule"
PARAMS = [
    ("HandleNumber", 3336285386), ("ModuleType", 3263282135), ("Source", 1966913909),
    ("SourceLocation", 2621006269), ("Module", 739992589), ("Duration", 1815021954),
    ("Character", 1346692128), ("NetTimestamp", 259706372), ("RespawnNumber", 3960441757),
    ("ContextActor", 2032464971),
]
PACKAGE = "/Game/Characters/Paprika/S0/Ability_X/ForceModule_Paprika_Levitate_DOME"
CLASS = "ForceModule_Paprika_Levitate_DOME_C"
INVENTORY = "/Script/ShooterGame.AresInventory"
SLOT = "/Script/ShooterGame.ItemSlot"
ITEM = "/Test/Item.Item_C"
DECLARED = {
    **base.DECLARED,
    CNC: {1: (APPLY, 2950689375), 3: (REMOVE, 482270440)},
    MANAGER + ":" + APPLY: dict(enumerate(PARAMS)),
    MANAGER + ":" + REMOVE: dict(enumerate(PARAMS[:2])),
    ITEM: {11: ("Owner", 1022089157)},
    INVENTORY: {2: ("ItemSlots", 3092365079), 22: ("NewCurrentEquippable", 3387035138)},
    SLOT: {0: ("Contents", 914122246)},
}
REGISTRY = [(36, "ForceModuleManager", 20), (113, CLASS, 115), (115, PACKAGE, 0),
            (602, "InventoryComponent", 80)]


def parameter(i, value, removal=False):
    name, checksum = PARAMS[i]
    code = REMOVE if removal else APPLY
    raw, width = value if isinstance(value, tuple) else (value, len(value) * 8)
    return field_row(group_path=CNC, field_name=code + "." + name, handle=3 if removal else 1,
                     compatible_checksum=checksum, packet_id=68 if removal else 62,
                     time_ms=1810 if removal else 250, object_net_guid=36,
                     channel_index=10, actor_net_guid=20, raw_bits=raw, bit_count=width)


def forces():
    actors, rows = base.source()
    index = next(i for i, row in enumerate(rows) if row["field_name"] == "PlayerLevitatePositions")
    data = [struct.pack("<I", 41), (b"\0", 3), packed(300), struct.pack("<ddd", 200., -200., 480.),
            packed(113), struct.pack("<f", 4.0), packed(20), struct.pack("<f", 11.25), struct.pack("<i", 2)]
    rows[index:index] = [parameter(i, value) for i, value in enumerate(data)]
    rows[index + len(data) + 5:index + len(data) + 5] = [parameter(i, data[i], True) for i in range(2)]
    return actors, rows


class ForceTests(TempDirTestCase):
    read = base.ReaderTests.read

    def test_force_coordinates_include_the_cache_and_exact_key_types(self):
        actors, rows = forces()
        fields = [row for row in rows if row["field_name"].startswith(APPLY)]
        args = (APPLY, Declarations(DECLARED), {36: ("ForceModuleManager", 20)}, Scene(actors, []))
        self.assertEqual(force._decode(list(enumerate(fields)), *args)["HandleNumber"], 41)
        for key, changed in rpc_key_aliases(fields):
            with self.subTest(key=key), self.assertRaises(WireError):
                force._decode(list(enumerate(changed)), *args)
        fields[-1]["group_path"] = "different"
        with self.assertRaises(WireError):
            force._decode(list(enumerate(fields)), *args)

    def test_force_center_needs_three_finite_coordinates(self):
        actors, rows = forces()
        scene = Scene(actors, [])
        scene.rows[None, 300, "PlayerLevitatePositions"].append({"packet_id": 63})
        fields = [row for row in rows if row["field_name"].startswith(APPLY)]
        fields[3]["raw_bits"] = struct.pack("<ddd", 1., -200., 480.)
        guids = {guid: (path, outer) for guid, path, outer in REGISTRY}

        def apply(center):
            zone = {"zone_net_guid": 300, "open": {"packet_id": 61, "position": center}}
            return force._apply([list(enumerate(fields))], zone, Declarations(DECLARED), guids, scene)

        self.assertEqual(apply([1, -200, 480])["SourceLocation"], (1., -200., 480.))
        for center in ([], [1, -200], [1, -200, 480, 0], [True, -200, 480], ["1", -200, 480], None):
            with self.subTest(center=center), self.assertRaisesRegex(WireError, "force_center"):
                apply(center)

    def test_force_remove_cannot_precede_its_apply_packet(self):
        actors, rows = forces()
        for row in rows:
            if row["field_name"].startswith(REMOVE):
                row["packet_id"] = 61
        code, rec, out = self.read(actors, rows, declarations=DECLARED, bindings=REGISTRY)
        self.assertEqual((code, rec["counts"]["force_removals"]), (1, 0))
        self.assertEqual(rec["rejection_reasons"], {"force_remove_order": 2})
        self.assertIsNone(out["zones"][0]["players"][0]["force"]["removed_at_ms"])

    def test_force_death_without_a_clock_is_not_a_nearby_observation(self):
        code, rec, out = self.read(*forces(), declarations=DECLARED, bindings=REGISTRY,
                                   deaths=((None, 20), (1799, 20)))
        self.assertEqual((code, rec["counts"]["force_deaths_within_50"]), (0, 1))
        observation = out["zones"][0]["players"][0]["force"]
        self.assertEqual((observation["death_row_ordinals"], observation["death_offsets_ms"]), ([2], [-11]))

    def test_death_link_rejects_a_fractional_clock(self):
        root = self.tmp()
        src = base.export(root, *forces(), declarations=DECLARED, bindings=REGISTRY, deaths=((1799.5, 20),))
        out = root / "out"
        code, text, error = run_cli(base.tool.main, "--export-dir", src, "--out-dir", out)
        self.assertEqual((code, text), (1, ""))
        self.assertIn("time1", error)
        self.assertFalse(out.exists())

    def test_force_overlay_and_zero_sign_must_match_raw(self):
        location = struct.pack("<ddd", -0., -200., 480.)
        zero = struct.pack("<f", -0.)
        for name, change, reason in (
            ("ModuleType", dict(value_bool=False), "force_overlay"),
            ("SourceLocation", dict(raw_bits=location, value_str="(0,-200,480)"), "force_vector_text"),
            ("Duration", dict(raw_bits=zero, value_f64=0.), "force_disagreement"),
            ("NetTimestamp", dict(raw_bits=zero, value_f64=0.), "force_disagreement"),
            ("valid", {}, None),
        ):
            with self.subTest(name=name):
                actors, rows = forces()
                next(a for a in actors if a["actor_net_guid"] == 300)["spawn_x"] = 0.
                fields = {r["field_name"]: r for r in rows if r["field_name"].startswith(APPLY)}
                fields[APPLY + ".SourceLocation"].update(raw_bits=location, value_str="(-0,-200,480)")
                fields[APPLY + ".NetTimestamp"].update(raw_bits=zero, value_f64=-0.)
                if change:
                    fields[APPLY + "." + name].update(change)
                code, rec, out = self.read(actors, rows, declarations=DECLARED, bindings=REGISTRY)
                if reason:
                    status = {r["status"] for r in out["windows"] if r["field_name"] in fields}
                    self.assertEqual((code, rec["counts"]["force_applies"], status), (1, 0, {reason}))
                else:
                    self.assertEqual(code, 0, rec)
                    force = out["zones"][0]["players"][0]["force"]
                    self.assertEqual(struct.pack("<3d", *force["source_location"]), location)
                    self.assertEqual(struct.pack("<f", force["net_timestamp"]), zero)

    def test_parameter_requires_the_declared_binary_window(self):
        for name, row, reason, expected in (
                ("SourceLocation", parameter(3, struct.pack("<ddd", 1., 2., 3.)), "force_vector_width", (1., 2., 3.)),
                ("Duration", parameter(5, struct.pack("<f", 4.)), "force_scalar_width", 4.),
                ("ModuleType", parameter(1, (bytes(1), 3)), "force_type", 0)):
            self.assertEqual(force._parameter(row, name), expected)
            for bad in malformed_windows(row):
                with self.subTest(name=name, row=bad), self.assertRaisesRegex(WireError, f"^{reason}$"):
                    force._parameter(bad, name)

    def test_parameter_overlay_requires_exact_parquet_type(self):
        rows = [r for r in forces()[1] if r["field_name"].startswith(APPLY)]
        for i, typed in (
            (0, {"value_i64": 41.0}), (1, {"value_i64": False}), (1, {"value_i64": 0.0}),
            (2, {"value_i64": 300.0}), (3, {"value_f64": 123.0}), (4, {"value_i64": 113.0}),
            (5, {"value_f64": 4}), (5, {"value_f64": 4., "value_i64": 999}),
            (6, {"value_bool": True}), (7, {"raw_bits": struct.pack("<f", 1.), "value_f64": True}),
            (8, {"value_i64": 2.0}),
        ):
            with self.subTest(i=i, typed=typed), self.assertRaisesRegex(WireError, "^force_overlay$"):
                force._parameter(rows[i] | typed, PARAMS[i][0])
        with self.assertRaisesRegex(WireError, "^reference_disagreement$"):
            force._parameter(rows[6] | {"value_i64": 21}, "Character")

    def test_concurrent_lists_do_not_duplicate_one_physical_call(self):
        actors, rows = forces()
        actors.append(base.actor(302, base.ZONE, 250, 61))
        rows.append(base.field(base.ZONE, 302, 15, 250, 63, base.players()))
        rows.sort(key=lambda r: (r["time_ms"], r["packet_id"]))
        code, rec, out = self.read(actors, rows, declarations=DECLARED, bindings=REGISTRY)
        self.assertEqual(code, 1)
        self.assertEqual(rec["counts"]["force_applies"], 0)
        self.assertEqual([zone["players"][0]["force_status"] for zone in out["zones"]],
                         ["unverified", "unverified"])
        applies = [r for r in out["windows"] if r["field_name"].startswith(APPLY)]
        self.assertEqual(len(applies), 9)
        self.assertEqual(len({r["physical_row_ordinal"] for r in applies}), 9)
        self.assertEqual({r["status"] for r in applies}, {"force_target_ambiguous"})

    def test_independent_removal_deletion_and_death(self):
        actors, rows = forces()
        changes = gas.fields()
        changes[33] = gas.number(4.)
        rows.append(gas.chained(gas.body(changes=[(7, changes.items())]), 250))
        rows.append(gas.chained(gas.body(key=3, base=2, changes=[], deleted=[7]), 1802))
        code, rec, out = self.read(actors, rows, declarations=DECLARED, bindings=REGISTRY,
                                   deaths=((1799, 20), (1808, 80), (1600, 20)), with_effects=True)
        self.assertEqual(code, 0, rec)
        player = out["zones"][0]["players"][0]
        self.assertEqual(player["force_status"], "verified")
        force = player["force"]
        self.assertEqual(force["handle_number"], 41)
        self.assertEqual(force["source_location"], [200., -200., 480.])
        self.assertEqual(force["duration_seconds"], 4.)
        self.assertEqual(force["observed_ms"], 1560)
        self.assertEqual(force["removed_at_ms"], 1810)
        self.assertEqual(force["death_offsets_ms"], [-11])
        self.assertEqual(len(force["apply_row_ordinals"]), 9)
        self.assertEqual(len(force["remove_row_ordinals"]), 2)
        effect, = player["effects"]
        self.assertEqual(effect["history"]["delete_time_ms"], 1802)
        self.assertEqual(effect["delete_minus_removal_ms"], -8)
        self.assertEqual(rec["counts"]["force_removals"], 1)
        self.assertEqual(rec["counts"]["force_deaths_within_50"], 1)
        self.assertEqual(len(out["windows"]), len(rows) - 2)

    def test_force_requires_complete_contiguous_declared_fields_and_the_exact_zone(self):
        for name, change in (("Source", dict(raw_bits=packed(302))), ("Character", dict(raw_bits=packed(80))),
                             ("ModuleType", dict(raw_bits=b"\2")), ("ModuleType", dict(bit_count=2)),
                             ("NetTimestamp", dict(raw_bits=struct.pack("<f", float("nan")))),
                             ("HandleNumber", dict(handle=3)), ("HandleNumber", dict(compatible_checksum=1)),
                             ("HandleNumber", dict(value_i64=42)), ("HandleNumber", dict(packet_id=61)),
                             ("Duration", dict(raw_bits=struct.pack("<f", 3.0))),
                             ("SourceLocation", dict(raw_bits=struct.pack("<ddd", 200.1, -200., 480.))),
                             ("SourceLocation", dict(value_str="(0,0,0)")), ("RespawnNumber", None)):
            actors, rows = forces()
            entry = next(r for r in rows if r["field_name"] == APPLY + "." + name)
            if change is None:
                rows.remove(entry)
            else:
                entry.update(change)
            code, receipt, out = self.read(actors, rows, declarations=DECLARED, bindings=REGISTRY)
            self.assertEqual(code, 1, (name, change))
            self.assertGreater(receipt["counts"]["rejected"], 0)
            player = out["zones"][0]["players"][0]
            self.assertEqual(player["force_status"], "unverified")
            self.assertIsNone(player["force"])
            bad = [x for x in out["windows"] if x["field_name"].startswith(APPLY)]
            self.assertEqual(len(bad), 8 if change is None else 9)
            self.assertTrue(all(x["raw_bits_hex"] for x in bad))

    def test_wrong_registry_or_parameter_members_do_not_borrow_a_force(self):
        wrong = {**DECLARED, MANAGER + ":" + APPLY: dict(enumerate(PARAMS[:-2]))}
        for decl, reg in ((wrong, REGISTRY), (DECLARED, REGISTRY[1:]), (DECLARED, REGISTRY[:2]),
                          (DECLARED, [(36, "ForceModuleManager", 80), *REGISTRY[1:]])):
            code, _, out = self.read(*forces(), declarations=decl, bindings=reg)
            self.assertEqual(code, 1)
            self.assertIsNone(out["zones"][0]["players"][0]["force"])

    def test_missing_or_different_remove_keeps_end_unknown(self):
        for mode in ("absent", "different"):
            actors, rows = forces()
            if mode == "absent":
                rows = [r for r in rows if not r["field_name"].startswith(REMOVE)]
            else:
                next(r for r in rows if r["field_name"] == REMOVE + ".HandleNumber").update(raw_bits=bytes(4))
            code, rec, out = self.read(actors, rows, declarations=DECLARED, bindings=REGISTRY)
            self.assertEqual(code, 0, rec)
            force = out["zones"][0]["players"][0]["force"]
            self.assertIsNotNone(force)
            self.assertIsNone(force["removed_at_ms"])
            self.assertIsNone(force["observed_ms"])
            self.assertEqual(force["death_offsets_ms"], [])

    def test_reused_or_malformed_remove_cannot_close_a_force(self):
        for mode in ("duplicated", "module_type", "before"):
            actors, rows = forces()
            selected = [r for r in rows if r["field_name"].startswith(REMOVE)]
            if mode == "duplicated":
                rows.extend(selected)
            elif mode == "module_type":
                selected[1]["raw_bits"] = b"\2"
            else:
                for r in selected:
                    r["time_ms"] = 248
            code, _, out = self.read(actors, rows, declarations=DECLARED, bindings=REGISTRY)
            self.assertEqual(code, 1)
            self.assertIsNone(out["zones"][0]["players"][0]["force"]["removed_at_ms"])


def bind(group, actor, obj, h, t, packet, guid):
    name, crc = DECLARED[group][h]
    raw = packed(guid)
    return field_row(group_path=group, field_name=name, handle=h, compatible_checksum=crc, packet_id=packet,
                     time_ms=t, object_net_guid=obj, actor_net_guid=actor, channel_index=actor // 2,
                     raw_bits=raw, bit_count=len(raw) * 8)


def transfers(ground=False):
    actors, rows = base.source()
    if not ground:
        actors = [a for a in actors if a["actor_net_guid"] != 108]
        rows = [r for r in rows if r["actor_net_guid"] != 108]
    rows.extend([bind(ITEM, 200, None, 11, 200, 50, 104), bind(ITEM, 200, None, 11, 4252, 74, 106),
                 bind(ITEM, 200, None, 11, 5000, 77, 108 if ground else 80)])
    if not ground:
        rows.extend([bind(INVENTORY, 80, 602, 2, 0, 2, 604), bind(SLOT, 80, 604, 0, 5000, 78, 200)])
    rows.sort(key=lambda r: (r["time_ms"], r["packet_id"]))
    return actors, rows


class TransferTests(TempDirTestCase):
    read = base.ReaderTests.read

    def test_same_item_owners_can_precede_a_ground_or_air_actor_within_the_tick(self):
        actors, rows = transfers(True)
        code, receipt, out = self.read(actors, rows, declarations=DECLARED, bindings=REGISTRY)
        self.assertEqual(code, 0)
        self.assertEqual(receipt["counts"]["reciprocal_items"], 3)
        picked = out["pickups"][0]
        for name in ("pickup", "release", "landing"):
            part = picked[name]
            evidence = rows[part["owner_row_ordinal"]]
            self.assertEqual(evidence["actor_net_guid"], 200)
            self.assertEqual(evidence["raw_bits"], packed(part["actor_net_guid"]))
        self.assertIsNone(picked["inventory_transfer"])

    def test_one_owner_and_the_receiving_characters_prior_slot_binding(self):
        actors, rows = transfers()
        code, receipt, out = self.read(actors, rows, declarations=DECLARED, bindings=REGISTRY)
        self.assertEqual(code, 0)
        self.assertEqual(receipt["counts"]["inventory_transfers"], 1)
        pickup, = out["pickups"]
        self.assertIsNone(pickup["landing"])
        transfer = pickup["inventory_transfer"]
        self.assertIsNotNone(transfer)
        self.assertEqual((transfer["character_net_guid"], transfer["slot_index"]), (80, 0))
        self.assertEqual((transfer["inventory_net_guid"], transfer["slot_net_guid"]), (602, 604))
        for key, name in (("slot", "ItemSlots"), ("contents", "Contents"), ("owner", "Owner")):
            self.assertEqual(rows[transfer[key + "_row_ordinal"]]["field_name"], name)
        self.assertEqual(len(out["windows"]), len(rows))

    def test_overlay_conflicts_in_slot_owner_or_contents_block_a_transfer(self):
        for name in ("ItemSlots", "Contents", "Owner"):
            actors, rows = transfers()
            row = next(r for r in reversed(rows) if r["field_name"] == name)
            row["value_bool"] = False
            with self.subTest(field=name):
                code, receipt, out = self.read(actors, rows, declarations=DECLARED, bindings=REGISTRY)
                self.assertEqual(code, 1)
                self.assertEqual(receipt["counts"]["inventory_transfers"], 0)
                self.assertIsNone(out["pickups"][0]["inventory_transfer"])

    def test_physically_earlier_slot_with_a_future_clock_is_not_a_prior_binding(self):
        for key, value in (("time_ms", 5001), ("packet_id", 79)):
            actors, rows = transfers()
            next(r for r in rows if r["field_name"] == "ItemSlots")[key] = value
            with self.subTest(key=key):
                _, receipt, out = self.read(actors, rows, declarations=DECLARED, bindings=REGISTRY)
                self.assertEqual(receipt["counts"]["inventory_transfers"], 0)
                self.assertIsNone(out["pickups"][0]["inventory_transfer"])

    def test_missing_ambiguous_or_stale_slots_remain_unresolved(self):
        for mode in ("missing", "changed", "wrong_inventory", "wrong_character", "earlier", "late", "duplicate"):
            actors, rows = transfers()
            slot = next(r for r in rows if r["field_name"] == "ItemSlots")
            contents = next(r for r in rows if r["field_name"] == "Contents")
            if mode == "missing":
                rows.remove(slot)
            elif mode == "changed":
                rows.insert(rows.index(contents), bind(INVENTORY, 80, 602, 2, 4800, 75, 610))
            elif mode == "wrong_inventory":
                slot["object_net_guid"] = 606
            elif mode == "wrong_character":
                contents.update(actor_net_guid=20, channel_index=10)
            elif mode == "earlier":
                contents["packet_id"] = 75
            elif mode == "late":
                contents["time_ms"] += 1
            else:
                rows.append(dict(contents))
            _, _, out = self.read(actors, rows, declarations=DECLARED, bindings=REGISTRY)
            self.assertIsNone(out["pickups"][0]["inventory_transfer"], mode)

    def test_conflicting_or_corrupt_reverse_writes_do_not_validate_item_edges(self):
        for change in ({"raw_bits": packed(108)}, {"compatible_checksum": 2}, {"object_net_guid": 210}):
            actors, rows = transfers(True)
            row = next(r for r in rows if r["group_path"] == ITEM and r["time_ms"] == 4252)
            row.update(change)
            code, receipt, out = self.read(actors, rows, declarations=DECLARED, bindings=REGISTRY)
            self.assertEqual(code, 1)
            self.assertEqual(receipt["counts"]["reciprocal_items"], 2)
            self.assertIsNone(out["pickups"][0]["release"]["owner_row_ordinal"])
            self.assertEqual(out["pickups"][0]["landing"]["actor_net_guid"], 108)
