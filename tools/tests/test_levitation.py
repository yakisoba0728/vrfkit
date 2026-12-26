"""Synthetic Paprika actor chains, sparse evidence and malformed arrays."""
import json
import struct
import unittest

from support import TempDirTestCase, run_cli
from wire_fixtures import BitWriter, CHECKPOINT_FIELD_SCHEMA, array, field_row, packed
from wire_bits import WireError
from levitation_tracks import _point
from replication_schema import Declarations
import test_gameplay_effects as gas
import levitation as wire
import extract_levitation as tool

BUILD = "++Ares-Core+release-13.11"
ROOT = "/Game/Characters/Paprika/S0/Ability_X/"
PROXY = ROOT + "Actor_Paprika_X_ForceModuleProxy.Actor_Paprika_X_ForceModuleProxy_C"
MANAGER = ROOT + "GameObject_Paprika_X_ForceProxyManager.GameObject_Paprika_X_ForceProxyManager_C"
ZONE = ROOT + "GameObject_Paprika_X_LevitateZone.GameObject_Paprika_X_LevitateZone_C"
ABILITY = ROOT + "Ability_Paprika_X_FullBendPop.Ability_Paprika_X_FullBendPop_C"
PROJECTILE = ROOT + "Projectile_Paprika_X_FullBendPop.Projectile_Paprika_X_FullBendPop_C"
CNC = PROJECTILE + "_ClassNetCache"
CAST_CNC = ABILITY + "_ClassNetCache"
CALL = "SetProjectileStopped"
EXPLICIT = CALL + ".ProjectileStopped"
CASTER = "/Game/Characters/Paprika/Paprika_PC.Paprika_PC_C"
GROUND = "/Game/Weapons/WeaponPickups/EquippableGroundPickup.EquippableGroundPickup_C"
AIR = "/Game/Weapons/WeaponPickups/EquippablePickupProjectile.EquippablePickupProjectile_C"
OWNER = ("Owner", 1022089157)
INST = ("Instigator", 220456479)
MOVEMENT = ("ReplicatedMovement", 2749104612)
# Blueprint member names are part of the replay's class declaration.
DECLARED = {
    ZONE: {11: OWNER, 13: INST, 15: ("PlayerLevitatePositions", 2706379034),
           16: ("Player_7_CC00A49C4B7A458C3CE7938755B2F214", 1627709180),
           17: ("PlayerStartLocation_2_B9B755D44B50F1D00D7990974B8D850E", 1653133176),
           18: ("FloorLocation_4_74DD49CD44F45354927282A6890622F6", 824292044)},
    MANAGER: {14: ("Proxies", 3196290948), 15: ("Proxies", 220253179)},
    PROXY: {10: MOVEMENT, 11: OWNER},
    ABILITY: {11: OWNER, 13: INST, 58: ("CreatedByCharacter", 2035145197),
              60: ("ProjectileStopped", 3683495701), 61: ("ProjectileThrown", 1709054407)},
    PROJECTILE: {10: MOVEMENT, 11: OWNER, 13: INST},
    CNC: {3: ("MulticastStopProjectile", 3372807587)},
    CAST_CNC: {1: (CALL, 180298000)},
    ABILITY + ":" + CALL: {0: ("ProjectileStopped", 3683495701)},
    GROUND: {4: ("AttachParent", 3846863854), 9: ("AttachComponent", 924082277),
             15: ("MyEquippable", 1963593980)},
    AIR: {16: ("MyEquippable_0", 3821026743)},
}
POOL = list(range(400, 440, 2))
START = (201.25, -93.75, 224.)
FLOOR = (201.25, -93.75, 119.5)


def ref(h, value):
    raw = packed(value)
    return h, 8 * len(raw), raw


def point(h, xyz):
    return h, 192, struct.pack("<ddd", *xyz)


def players(ids=(20,), *, start=START, floor=FLOOR):
    return array([(i, [ref(16, value), point(17, start), point(18, floor)]) for i, value in enumerate(ids)])


def proxies(ids=POOL):
    return array([(i, [ref(15, value)]) for i, value in enumerate(ids)])


class WireTests(unittest.TestCase):
    def test_exact_complete_arrays(self):
        self.assertEqual(wire.positions(*players((20, 128))), [
            {"index": i, "character_net_guid": g, "player_start": START, "floor": FLOOR}
            for i, g in enumerate((20, 128))])
        self.assertEqual(wire.proxies(*proxies()), POOL)
        for decode, (raw, n) in ((wire.positions, players()), (wire.proxies, proxies())):
            for k in range(n):
                with self.assertRaises(WireError):
                    decode(raw[:(k + 7) // 8], k)
            for changed, size in ((raw + b"\0", n + 1), (raw[:-1], n),
                                  (bytes((raw[0] | 1, 0)) + raw[1:], n + 8)):
                with self.assertRaises(WireError):
                    decode(changed, size)

    def test_array_shape_members_references_and_geometry(self):
        for ids in ([], POOL[:-1], [0] + POOL[1:], [401] + POOL[1:], [402] + POOL[1:]):
            with self.assertRaises(WireError):
                wire.proxies(*proxies(ids))
        raw, width = players()
        for value in (players(()), players((20, 20)), players((0,)), players((21,)),
                      (raw[:1] + packed(2) + raw[2:], width),
                      (raw[:-2] + packed(1) + raw[-1:], width), (raw[:-1] + packed(1), width),
                      players((20, 22, 24, 26, 28, 30)),
                      players(start=(float("nan"), 2., 3.)), players(floor=(1., 2., 3.)),
                      players(floor=(*START[:2], START[2] + 1)),
                      array([(1, [ref(16, 20), point(17, START), point(18, FLOOR)])]),
                      array([(0, [ref(16, 20), point(17, START)])]),
                      array([(0, [ref(16, 20), point(18, FLOOR), point(17, START)])]),
                      array([(0, [ref(16, 20), point(17, START), point(17, FLOOR)])]),
                      array([(0, [(16, 16, packed(20) + b"\0"), point(17, START), point(18, FLOOR)])]),
                      array([(0, [ref(16, 20), (17, 96, bytes(12)), point(18, FLOOR)])])):
            with self.subTest(shape=value[1]), self.assertRaises(WireError):
                wire.positions(*value)


def motion(x):
    out = BitWriter().write(0, 4).write(64 + 12, 7)
    for v in (x, -200, 480):
        out.write(v, 12)
    return out.write(0, 3).write(65, 7).write(0, 3).to_bytes()


def field(group, actor, h, time, packet, data, **changes):
    name, checksum = DECLARED[group][h]
    raw, bits = data if isinstance(data, tuple) else (packed(data), len(packed(data)) * 8)
    return field_row(dict(group_path=group, actor_net_guid=actor, handle=h, channel_index=actor // 2,
                          field_name=name, compatible_checksum=checksum, bit_count=bits,
                          raw_bits=raw, time_ms=time, packet_id=packet), **changes)


def actor(guid, group, time, packet, event="open", x=200):
    return dict(actor_net_guid=guid, class_path=group, time_ms=time, packet_id=packet, event=event,
                channel_index=guid // 2, spawn_x=float(x), spawn_y=-200., spawn_z=480.)


def pool():
    actors = [actor(40, MANAGER, 0, 3), *(actor(g, PROXY, 0, i + 5) for i, g in enumerate(POOL))]
    fields = [field(MANAGER, 40, 14, 0, 3, proxies()),
              *(field(PROXY, g, 11, 0, i + 5, 40) for i, g in enumerate(POOL))]
    return actors, fields


def source():
    actors, rows = pool()
    actors.extend([
        actor(20, "/Test/Example_PC.Example_PC_C", 0, 1), actor(80, CASTER, 0, 2),
        actor(34000, ABILITY, 0, 4), actor(100, PROJECTILE, 100, 41),
        actor(300, ZONE, 250, 61), actor(300, ZONE, 7250, 83, "close"),
        actor(104, GROUND, 200, 51), actor(104, GROUND, 4252, 73, "close"),
        actor(106, AIR, 4252, 74, x=335), actor(106, AIR, 5000, 76, "close"),
        actor(108, GROUND, 5000, 77), actor(200, "/Test/Item.Item_C", 0, 28),
    ])
    rows.extend([
        field(ABILITY, 34000, 11, 0, 4, 80), field(ABILITY, 34000, 13, 0, 4, 80),
        field(ABILITY, 34000, 58, 0, 4, 80),
        field(CAST_CNC, 34000, 1, 10, 30, (b"\0\0", 9), compatible_checksum=None),
        field(ABILITY, 34000, 61, 100, 40, (b"\1", 1)),
        field(PROJECTILE, 100, 11, 100, 41, 34000), field(PROJECTILE, 100, 13, 100, 41, 80),
        field(GROUND, 104, 15, 200, 51, 200),
        field(CNC, 100, 3, 250, 60, (None, 0), compatible_checksum=None),
        field(ZONE, 300, 11, 250, 61, 34000), field(ZONE, 300, 13, 250, 61, 80),
        field(CAST_CNC, 34000, 1, 250, 62, (b"\1", 1), field_name=EXPLICIT,
              compatible_checksum=3683495701),
        field(PROJECTILE, 100, 10, 250, 62, motion(200)), field(ZONE, 300, 15, 250, 63, players()),
        field(PROXY, 400, 10, 250, 64, motion(284)), field(GROUND, 104, 4, 250, 65, 400),
        field(GROUND, 104, 9, 250, 65, 701), field(ABILITY, 34000, 60, 256, 66, (b"\1", 1)),
        field(PROXY, 400, 10, 4244, 72, motion(335)), field(PROXY, 400, 10, 4252, 75, motion(0)),
        field(AIR, 106, 16, 4252, 75, 200), field(GROUND, 108, 15, 5000, 77, 200),
    ])
    return actors, rows


def sample(guid=20, time=250, packet=59):
    return dict(time_ms=time, packet_id=packet, character_net_guid=guid,
                pos_x=START[0] + 0.5, pos_y=START[1], pos_z=START[2])


def export(root, actors, rows, *, declarations=DECLARED, snapshots=(), movement=None, parent=400, build=BUILD,
           bindings=(), deaths=()):
    # Reuse the GAS fixture's declarations, independently built item and
    # two snapshots with repeated names. All application IDs are synthetic.
    manifest, tables = gas.fixture(rows, build=build)
    manifest["net_field_export_groups"].extend([
        {"path": path, "fields": [{"handle": h, "name": n, "compatible_checksum": c}
                                  for h, (n, c) in fields.items()]}
        for path, fields in declarations.items()])

    tables["actors"] = (actors, None)
    guids, _ = tables["net_guids"]
    for row in guids:
        if row["net_guid"] == 321:
            row["path"] = "Default__Buff_Paprika_X_BigLevitate_C"
    tables["net_guids"] = ([*guids, dict(net_guid=701, path="Sphere", outer_net_guid=parent),
                            *(dict(net_guid=i, path=n, outer_net_guid=p) for i, n, p in bindings)], None)
    tables["movement"] = ([sample()] if movement is None else movement, None)
    tables["events"] = ([dict(group="roundStarted", time1=0, word1=None),
                         *(dict(group="characterDeath", time1=t, word1=i) for t, i in deaths)], None)
    groups, _ = tables["checkpoint_export_groups"]
    fields, _ = tables["checkpoint_export_fields"]
    cp_actors, cp_rows = [], []
    for i, (opens, windows) in enumerate(snapshots):
        cp_actors.extend(dict(a, checkpoint_index=i) for a in opens)
        cp_rows.extend(dict(r, checkpoint_index=i, checkpoint_id="repeated") for r in windows)
        for k, path in enumerate([MANAGER, PROXY], 50):
            groups.append(dict(checkpoint_index=i, ordinal=k, path_name_index=k, group_path=path,
                               declared_slots=max(declarations[path]) + 1))
            for h, (n, c) in declarations[path].items():
                fields.append(dict(checkpoint_index=i, group_ordinal=k, path_name_index=k,
                                   handle=h, rendered_name=n, compatible_checksum=c))
    tables["checkpoint_export_groups"] = (groups, None)
    tables["checkpoint_export_fields"] = (fields, None)
    tables["checkpoint_actors"] = (cp_actors or [dict(actor(2, "Example", 0, 0), checkpoint_index=0)], None)
    tables["checkpoint_fields"] = (cp_rows, CHECKPOINT_FIELD_SCHEMA)
    return gas.write_fixture(root, manifest, tables)


class ReaderTests(TempDirTestCase):
    def read(self, actors, rows, *, with_effects=False, **options):
        root = self.tmp()
        src = export(root, actors, rows, **options)
        out = root / "out"
        args = ["--export-dir", src, "--out-dir", out]
        if with_effects:
            args.append("--with-effects")
        code, text, err = run_cli(tool.main, *args)
        self.assertTrue(text, err)
        receipt = json.loads((out / "receipt.json").read_text(encoding="utf-8"))
        self.assertEqual(receipt["input_sha256_before"], receipt["input_sha256_after"])
        values = {}
        for name in ("windows", "zones", "pickups"):
            lines = (out / f"{name}.ndjson").read_text(encoding="utf-8").splitlines()
            values[name] = [json.loads(line) for line in lines]
        return code, receipt, values

    def test_same_tick_different_packets_and_exact_same_item_handoff(self):
        actors, rows = source()
        rows.insert(0, field_row())
        rows.append(gas.chained(gas.body(), 250))
        code, receipt, out = self.read(actors, rows, snapshots=(pool(), pool()), with_effects=True)
        self.assertEqual(code, 0, receipt)
        self.assertEqual(receipt["counts"]["verified_proxies"], 60)
        zone, = out["zones"]
        self.assertEqual(zone["zone_net_guid"], 300)
        self.assertEqual(zone["end_ms"], 7250)
        self.assertEqual(zone["position_status"], "decoded")
        cast = zone["cast"]
        self.assertIsNotNone(cast)
        self.assertEqual((cast["caster_net_guid"], cast["ability_net_guid"], cast["projectile_net_guid"]),
                         (80, 34000, 100))
        self.assertEqual(cast["flag_delay_ms"], 6)
        self.assertEqual(cast["setup_to_throw_ms"], 90)
        self.assertEqual(rows[cast["stop_call_row_ordinal"]]["field_name"], EXPLICIT)
        self.assertEqual(rows[cast["setup_row_ordinal"]]["field_name"], CALL)
        self.assertEqual(cast["impact_offset_ms"], 0)
        player, = zone["players"]
        self.assertEqual(player["player_start"], list(START))
        self.assertEqual(player["movement"]["distance"], 0.5)
        self.assertEqual(player["movement"]["movement_row_ordinal"], 0)
        self.assertEqual(len(player["effects"]), 1)
        effect, = player["effects"]
        self.assertEqual(effect["definition_path"], "Default__Buff_Paprika_X_BigLevitate_C")
        self.assertEqual(effect["physical_row_ordinal"], len(rows) - 1)
        self.assertEqual(effect["replication_id"], 7)
        pickup, = out["pickups"]
        self.assertEqual([pickup[k + "_net_guid"] for k in ("pickup", "proxy", "manager", "item")],
                         [104, 400, 40, 200])
        self.assertEqual(pickup["zone_time_candidates"], [300])
        self.assertIsNotNone(pickup["release"])
        self.assertIsNotNone(pickup["landing"])
        self.assertEqual(pickup["release"]["actor_net_guid"], 106)
        self.assertEqual(pickup["landing"]["actor_net_guid"], 108)
        self.assertEqual(pickup["closed_after_zone_ms"], 4002)
        self.assertEqual(pickup["motion_rows"], 2)
        self.assertTrue(pickup["first_motion_before_attach"])
        self.assertEqual(pickup["release_distance"], 0.)
        self.assertEqual(receipt["counts"]["unbound_motion_rows"], 1)
        main = [q for q in out["windows"] if q["population"] == "fields"]
        self.assertEqual(len(main), len(rows) - 2)
        for entry in main:
            original = rows[entry["physical_row_ordinal"]]["raw_bits"]
            self.assertEqual(entry["raw_bits_hex"], original.hex() if original else None)

    def test_unreported_positions_and_censored_ends_remain_unknown(self):
        actors, rows = source()
        actors = [x for x in actors if x["event"] != "close"]
        rows = [r for r in rows if r["field_name"] != "PlayerLevitatePositions"]
        code, _, out = self.read(actors, rows)
        self.assertEqual(code, 0)
        zone, = out["zones"]
        self.assertEqual(zone["position_status"], "unreported")
        self.assertIsNone(zone["players"])
        self.assertIsNone(zone["end_ms"])
        self.assertIsNone(out["pickups"][0]["release"])
        self.assertIsNone(out["pickups"][0]["landing"])
        self.assertIsNone(out["pickups"][0]["closed_after_zone_ms"])

    def test_movement_cannot_come_from_another_character_time_or_a_later_packet(self):
        for candidates in ([sample(guid=80), sample(time=251), sample(packet=64)],
                           [sample(), sample()], [sample(packet=None)]):
            code, _, out = self.read(*source(), movement=candidates)
            self.assertEqual(code, 0)
            player, = out["zones"][0]["players"]
            self.assertIsNone(player["movement"])
            self.assertIsNone(player["effects"])

    def test_boolean_or_text_movement_coordinates_cannot_supply_a_distance(self):
        for value in (True, "1"):
            code, receipt, out = self.read(*source(), movement=[dict(sample(), pos_y=value)])
            self.assertEqual(code, 0)
            self.assertEqual(receipt["counts"]["movement_matches"], 0)
            self.assertIsNone(out["zones"][0]["players"][0]["movement"])

    def test_spawn_geometry_needs_three_numbers(self):
        for pos in ((False, 1., 0.), (1.,), (1., 2., 3., 4.), (1., "0", 2.)):
            with self.subTest(position=pos):
                self.assertIsNone(_point({"position": pos}))

    def test_same_time_alone_cannot_supply_a_cast_or_item_transfer(self):
        for name, actor_id, replacement in (("Instigator", 100, 20), ("CreatedByCharacter", 34000, 20),
                                            ("Owner", 300, 20), ("MyEquippable_0", 106, 20),
                                            ("MyEquippable", 108, 80)):
            actors, rows = source()
            row, = [x for x in rows if x["field_name"] == name and x["actor_net_guid"] == actor_id]
            raw = packed(replacement)
            row.update(raw_bits=raw, bit_count=len(raw) * 8)
            code, _, out = self.read(actors, rows)
            self.assertEqual(code, 0)
            if name.startswith("MyEquippable"):
                pickup = out["pickups"][0]
                self.assertIsNone(pickup["landing"])
                self.assertEqual(pickup["release"] is None, actor_id == 106)
            else:
                self.assertIsNone(out["zones"][0]["cast"])

    def test_repeated_snapshot_ids_never_supply_a_missing_reverse_owner(self):
        a, fields = pool()
        for wrong in (fields[:-1], [*fields, fields[-1]], [*fields[:-1], dict(fields[-1], packet_id=62)]):
            code, receipt, out = self.read(*source(), snapshots=((a, wrong), pool()))
            self.assertEqual(code, 1)
            self.assertEqual(receipt["rejection_reasons"]["proxy_owner"], 1)
            self.assertEqual(receipt["counts"]["verified_proxies"], 40)
            parents = [r for r in out["windows"] if r["field_name"] == "Proxies"]
            self.assertEqual([r["checkpoint_index"] for r in parents], [None, 0, 1])
            self.assertEqual([r["status"] for r in parents], ["decoded", "proxy_owner", "decoded"])
            self.assertIsNone(parents[1]["value"])
            self.assertEqual(parents[1]["raw_bits_hex"], proxies()[0].hex())

    def test_rejected_windows_survive_the_round_trip(self):
        for change in (dict(handle=99), dict(object_net_guid=102), dict(compatible_checksum=0),
                       dict(channel_index=611), dict(actor_net_guid=100), dict(raw_bits=b"\0", bit_count=8)):
            actors, rows = source()
            array_row, = [r for r in rows if r["field_name"] == "PlayerLevitatePositions"]
            array_row.update(change)
            code, rec, data = self.read(actors, rows)
            self.assertEqual(code, 1, change)
            self.assertGreater(rec["counts"]["rejected"], 0)
            rejected, = [obs for obs in data["windows"] if obs["field_name"] == "PlayerLevitatePositions"]
            self.assertEqual(rejected["raw_bits_hex"], array_row["raw_bits"].hex())
            self.assertIsNone(rejected["value"])
            self.assertIsNone(data["zones"][0]["players"])

    def test_an_omitted_call_and_later_reset_do_not_mask_the_preceding_stop(self):
        actors, rows = source()
        rows.extend([field(CAST_CNC, 34000, 1, 8000, 90, (b"\0\0", 9), compatible_checksum=None),
                     field(ABILITY, 34000, 60, 8000, 91, (b"\0", 1)),
                     field(ABILITY, 34000, 61, 8000, 91, (b"\0", 1))])
        code, rec, out = self.read(actors, rows)
        self.assertEqual(code, 0)
        self.assertEqual(out["zones"][0]["cast"]["flag_delay_ms"], 6)
        self.assertEqual(rec["counts"]["setup_calls"], 2)
        self.assertEqual(rec["counts"]["explicit_stops"], 1)
        omitted = [r for r in out["windows"] if r["field_name"] == CALL]
        self.assertEqual([r["value"] for r in omitted], [{"parameter_present": False}] * 2)

    def test_explicit_stop_needs_the_call_and_parameter_declarations(self):
        for group in (CAST_CNC, ABILITY + ":" + CALL):
            code, _, out = self.read(*source(), declarations={k: v for k, v in DECLARED.items() if k != group})
            self.assertEqual(code, 1)
            self.assertIsNone(out["zones"][0]["cast"])
        for name, change in ((EXPLICIT, dict(raw_bits=b"\0")), (EXPLICIT, dict(compatible_checksum=None)),
                             (CALL, dict(bit_count=8, raw_bits=b"\0")), (CALL, dict(raw_bits=b"\2\0")),
                             (CALL, dict(raw_bits=b"\1\0")), (CALL, dict(raw_bits=b"\0\x80"))):
            actors, rows = source()
            next(r for r in rows if r["field_name"] == name).update(change)
            code, _, out = self.read(actors, rows)
            self.assertEqual(code, 1, (name, change))
            self.assertIsNone(out["zones"][0]["cast"])

    def test_absent_duplicate_or_late_explicit_stop_cannot_supply_a_cast(self):
        for mode in ("absent", "duplicate", "late"):
            actors, rows = source()
            confirm = next(r for r in rows if r["field_name"] == EXPLICIT)
            if mode == "absent":
                rows.remove(confirm)
            elif mode == "duplicate":
                rows.insert(rows.index(confirm), dict(confirm))
            else:
                confirm["time_ms"] += 1
            code, _, out = self.read(actors, rows)
            self.assertEqual(code, 0)
            self.assertIsNone(out["zones"][0]["cast"])

    def test_cast_needs_projectile_opening_references_and_a_matching_last_position(self):
        for name, change in (("Owner", dict(packet_id=42)), ("Instigator", dict(packet_id=42)),
                             ("ReplicatedMovement", dict(time_ms=267)),
                             ("ReplicatedMovement", dict(raw_bits=motion(201)[0]))):
            actors, rows = source()
            next(r for r in rows if r["field_name"] == name and r["actor_net_guid"] == 100).update(change)
            code, _, out = self.read(actors, rows)
            self.assertEqual(code, 0)
            self.assertIsNone(out["zones"][0]["cast"])

    def test_fields_after_actor_close_and_torn_down_targets_do_not_match(self):
        actors, rows = source()
        actors.extend([actor(100, PROJECTILE, 250, 61, "close"),
                       actor(20, "/Test/Example_PC.Example_PC_C", 225, 55, "close")])
        code, rec, out = self.read(actors, rows)
        self.assertEqual(code, 1)
        self.assertEqual(rec["rejection_reasons"], {"actor_closed": 1, "player_actor": 1})
        self.assertIsNone(out["zones"][0]["cast"])
        self.assertIsNone(out["zones"][0]["players"])

    def test_typed_aliases_cannot_override_the_selected_window(self):
        for name, key, value in (
            ("PlayerLevitatePositions", "value_f64", 0.0), ("Proxies", "value_bool", False),
            ("Owner", "value_str", ""), ("Instigator", "value_f64", 0.),
            ("ReplicatedMovement", "value_i64", 0), ("MulticastStopProjectile", "value_str", ""),
            ("SetProjectileStopped", "value_bool", False), ("ProjectileThrown", "value_i64", 1),
        ):
            actors, rows = source()
            row = next(r for r in rows if r["field_name"] == name)
            row[key] = value
            with self.subTest(field=name, column=key):
                code, receipt, out = self.read(actors, rows)
                self.assertEqual(code, 1)
                self.assertEqual(receipt["rejection_reasons"]["levitation_projection"], 1)
                record = next(r for r in out["windows"] if r["field_name"] == name)
                self.assertIsNone(record["value"])
                self.assertEqual(record["raw_bits_hex"], row["raw_bits"] and row["raw_bits"].hex())

    def test_rpc_and_flag_widths_and_coordinates_are_exact_wire_integers(self):
        args = (BUILD, Declarations(DECLARED))
        for field in ("ProjectileThrown", "MulticastStopProjectile", "SetProjectileStopped", "Owner"):
            row = next(r for r in source()[1] if r["field_name"] == field)
            self.assertIsNotNone(wire.decode(row, *args))
            for key in ("time_ms", "packet_id", "actor_net_guid", "channel_index", "bit_count", "handle"):
                with self.subTest(field=field, key=key), self.assertRaises(WireError):
                    wire.decode(dict(row, **{key: float(row[key])}), *args)
        stop = next(r for r in source()[1] if r["field_name"] == "MulticastStopProjectile")
        for width in (None, False):
            with self.subTest(width=width), self.assertRaises(WireError):
                wire.decode(dict(stop, bit_count=width), *args)

    def test_malformed_rpc_argument_overrides_never_match(self):
        for name, change in (("MulticastStopProjectile", dict(bit_count=1, raw_bits=b"\0")),
                             ("ProjectileThrown", dict(value_bool=False)),
                             ("ProjectileThrown", dict(bit_count=2, raw_bits=b"\1"))):
            actors, rows = source()
            next(r for r in rows if r["field_name"] == name).update(change)
            code, rec, out = self.read(actors, rows)
            self.assertEqual(code, 1)
            self.assertEqual(rec["counts"]["rejected"], 1)
            self.assertIsNone(out["zones"][0]["cast"])

    def test_handoffs_require_one_later_open_on_the_same_tick(self):
        for mode in ("earlier", "same_packet", "later_tick", "ambiguous"):
            actors, rows = source()
            if mode == "ambiguous":
                actors.append(actor(110, AIR, 4252, 76))
                rows.append(field(AIR, 110, 16, 4252, 76, 200))
            else:
                opened = next(a for a in actors if a["actor_net_guid"] == 106 and a["event"] == "open")
                if mode == "later_tick":
                    opened["time_ms"] += 1
                    next(r for r in rows if r["actor_net_guid"] == 106)["time_ms"] += 1
                else:
                    opened["packet_id"] = 73 if mode == "same_packet" else 72
            code, _, out = self.read(actors, rows)
            self.assertEqual(code, 0)
            self.assertIsNone(out["pickups"][0]["release"], mode)
            self.assertIsNone(out["pickups"][0]["landing"])

    def test_one_proxy_can_move_different_items_without_sharing_tracks(self):
        actors, rows = source()
        actors.extend([actor(110, GROUND, 5200, 81), actor(202, "/Test/Item.Item_C", 0, 29)])
        rows.extend([field(GROUND, 110, 15, 5200, 81, 202), field(GROUND, 110, 4, 5200, 81, 400),
                     field(GROUND, 110, 9, 5200, 81, 701), field(PROXY, 400, 10, 5200, 82, motion(390))])
        code, rec, out = self.read(actors, rows)
        self.assertEqual(code, 0)
        first, second = out["pickups"]
        self.assertEqual((first["motion_rows"], second["motion_rows"]), (2, 1))
        self.assertEqual(first["release_distance"], 0.)
        self.assertIsNone(second["release"])
        self.assertEqual(second["zone_time_candidates"], [])
        self.assertEqual(out["windows"][-1]["pickup_net_guid"], 110)
        self.assertEqual(rec["counts"]["ambiguous_motion_rows"], 0)
        actors = [a for a in actors if not (a["actor_net_guid"] == 104 and a["event"] == "close")]
        _, rec, out = self.read(actors, rows)
        self.assertEqual(rec["counts"]["ambiguous_motion_rows"], 1)
        self.assertIsNone(out["windows"][-1]["pickup_net_guid"])

    def test_empty_zone_or_overlapping_zone_does_not_identify_a_pickup(self):
        actors, rows = source()
        original = next(a for a in actors if a["actor_net_guid"] == 300 and a["event"] == "close")
        original.update(time_ms=250, packet_id=67)
        rows = [r for r in rows if r["field_name"] != "PlayerLevitatePositions"]
        _, _, out = self.read(actors, rows)
        self.assertEqual(out["pickups"][0]["zone_time_candidates"], [])
        original.update(time_ms=7000, packet_id=83)
        actors.append(actor(302, ZONE, 250, 62))
        _, _, out = self.read(actors, rows)
        self.assertEqual(out["pickups"][0]["zone_time_candidates"], [300, 302])
        self.assertIsNone(out["pickups"][0]["closed_after_zone_ms"])

    def test_duplicated_position_list_and_preopening_fields_are_retained(self):
        actors, rows = source()
        parents = [r for r in rows if r["field_name"] == "PlayerLevitatePositions"]
        rows.append(dict(parents[0]))
        code, rec, out = self.read(actors, rows)
        self.assertEqual(code, 1)
        self.assertEqual(rec["rejection_reasons"]["multiple_position_windows"], 2)
        self.assertEqual(out["zones"][0]["position_status"], "unverified")
        parents[0]["packet_id"] = 59
        code, rec, out = self.read(actors, rows[:-1])
        self.assertEqual(code, 1)
        self.assertEqual(rec["rejection_reasons"]["actor_open"], 1)
        self.assertIsNone(out["zones"][0]["players"])

    def test_wrong_effect_reference_and_late_lift_are_not_same_tick_lifts(self):
        for mismatch in ("time", "caster", "ability", "causer"):
            actors, rows = source()
            data = gas.fields()
            data[45] = (BitWriter().write(3, 9).write(3, 7)
                        .packed(20 if mismatch == "caster" else 80).packed(302 if mismatch == "causer" else 300)
                        .write(3, 2).write(2, 32).packed(34002 if mismatch == "ability" else 34000))
            rows.append(gas.chained(gas.body(changes=[(7, data.items())]), 251 if mismatch == "time" else 250))
            code, rec, out = self.read(actors, rows, with_effects=True)
            self.assertEqual(code, 0)
            self.assertEqual(rec["effects"]["same_tick_lifts"], 0)
            player, = out["zones"][0]["players"]
            self.assertEqual(len(player["effects"]), int(mismatch == "time"))

    def test_every_array_leaf_needs_a_declaration_and_a_valid_member_name(self):
        for group, h in ((ZONE, 16), (ZONE, 17), (ZONE, 18), (MANAGER, 15)):
            n, c = DECLARED[group][h]
            for new in ((n, c ^ 1), (n[:-1] + "0" if not n.endswith("0") else n[:-1] + "1", c)):
                declared = {**DECLARED, group: {**DECLARED[group], h: new}}
                code, rec, _ = self.read(*source(), declarations=declared)
                self.assertEqual(code, 1)
                self.assertTrue(rec["rejection_reasons"])

    def test_bad_sphere_binding_unmeasured_branch_and_wrong_rendering(self):
        code, rec, out = self.read(*source(), parent=402)
        self.assertEqual(code, 1)
        self.assertEqual(rec["rejection_reasons"]["attachment_component"], 1)
        self.assertEqual(out["pickups"], [])
        code, rec, _ = self.read(*source(), build="++Ares-Core+release-13.12")
        self.assertEqual(code, 1)
        self.assertEqual(set(rec["rejection_reasons"]), {"unvalidated_build"})
        for kwargs in (dict(value_str="{}"), dict(compatible_checksum=None), dict(raw_bits=None, bit_count=1)):
            actors, fields = source()
            next(r for r in fields if r["field_name"] == "ReplicatedMovement").update(kwargs)
            code, rec, result = self.read(actors, fields)
            self.assertEqual(code, 1)
            self.assertIsNone(result["zones"][0]["cast"])
            self.assertGreater(rec["counts"]["rejected"], 0)

    def test_actor_join_keys_are_checked_in_each_population(self):
        from support import replace_column_value

        for table in ("actors", "checkpoint_actors"):
            for key, value in (("actor_net_guid", 300.), ("time_ms", 250.), ("channel_index", True),
                               ("packet_id", 1 << 32), ("event", b"open"), ("class_path", b"Proxy")):
                with self.subTest(table=table, key=key):
                    src = export(self.tmp(), *source(), snapshots=(pool(),))
                    replace_column_value(src / f"{table}.parquet", key, value)
                    with self.assertRaisesRegex(ValueError, key):
                        list(tool._events(src, table != "actors", {}))

    def test_movement_integers_require_exact_uint32(self):
        for change in ({"packet_id": 58.5}, {"packet_id": -1},
                       {"time_ms": 250.0}, {"character_net_guid": 20.0}):
            root = self.tmp()
            src = export(root, *source(), movement=[{**sample(), **change}])
            out = root / "out"
            with self.subTest(change=change):
                code, _, err = run_cli(tool.main, "--export-dir", src, "--out-dir", out)
                self.assertEqual(code, 1, (change, err))
                self.assertFalse(out.exists())

    def test_malformed_manifest_is_rejected(self):
        self.assert_rejects_bad_manifest(tool.extract, export(self.tmp(), *source()))
