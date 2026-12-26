"""Synthetic CNC envelopes. All values, references and row coordinates are invented."""
import json
import math
import struct
import unittest

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, dictionary_columns, read_parquet, replace_column_value, run_cli
from check_checksum_types import chain_checksum, compatible_checksum, implied_parent
import check_rpc_frames
import extract_recovered_rpcs as extractor
import recovered_rpcs as rpc
import rpc_signatures as sig
from wire_bits import WireError
from wire_fixtures import BitWriter, FIELD_SCHEMA, array, field_row, packed

BUILD = "++Ares-Core+release-13.11"
EARLY = "++Ares-Core+release-11.06"
SHOOTER = "/Script/ShooterGame."
ARMOR = "/Game/Gear/BasicArmorAttachedDamageSection.BasicArmorAttachedDamageSection_C_ClassNetCache"
LIFE = SHOOTER + "DamageSectionComponent:MulticastNotifySetLife"
DAMAGE = {
    ARMOR: {0: ("MulticastClearDamageOwner", 3028079814), 1: ("MulticastSetNewDamageOwner", 3554924304),
            2: ("MulticastNotifySetLife", 34054743)},
    SHOOTER + "AttachedDamageSectionComponent:MulticastSetNewDamageOwner": {
        0: ("NewDamageOwner", 860202361)},
    LIFE: {0: ("NewLife", 483411744), 1: ("bNewAlive", 3653658445)},
}
MAP_CLASS = ("/Game/Characters/States/StateComponent_RangeLimited_MultiMapTargeting."
             "StateComponent_RangeLimited_MultiMapTargeting_C_ClassNetCache")
MAP_ARG = SHOOTER + "MapTargetingStateComponent:"
POINTS = "MulticastRespondToValidMapClick"
OLD_MAP = {MAP_CLASS: {0: ("ClientMapClosed", 1788383080), 2: (POINTS, 963423239)},
           MAP_ARG + POINTS: {0: ("WorldLocation", 2052180909), 1: ("WorldLocation", 3965480401)}}
NEW_MAP = {
    **OLD_MAP,
    MAP_CLASS: {0: ("ClientMapClosed", 1788383080), 1: ("MulticastClearClickedLocations", 3019433521),
                3: (POINTS, 963423239), 4: ("MulticastRespondToValidSingleMapClick", 3690958569),
                5: ("MulticastStopClickedLocationsFXCs", 1508343430)},
    MAP_ARG + "MulticastRespondToValidSingleMapClick": {0: ("ClickedLocation", 975869058)},
    MAP_ARG + "MulticastClearClickedLocations": {0: ("bShouldPlayFXC", 3845285)},
}
WEAPON = "Suppression_WaitUntilHitscanEquippableFiredState"
WEAPON_CLASS = "/Game/Characters/States/StateComponent_WaitUntilHitscanEquippableFired"
WEAPON_CLASS += ".StateComponent_WaitUntilHitscanEquippableFired_C"
WEAPON_DECLARATIONS = {
    WEAPON_CLASS + "_ClassNetCache": {0: ("OnWeaponFired", 3429669685)},
    WEAPON_CLASS + ":OnWeaponFired": {
        0: ("249", 3835149061), 1: ("Translation", 936101465), 2: ("Scale3D", 3465372300),
        3: ("DamageResponseList", 3486549140), 4: ("DamageResponseList", 3206886424),
    },
}


def vec(*xyz):
    return BitWriter().raw(struct.pack("<ddd", *xyz), 192)


def command(handle, bits, payload=None):
    """Caller supplies the exact handle width for the selected value."""
    return BitWriter().write(handle, bits).packed(len(payload) if payload else 0).extend(payload or BitWriter())


def body(*fields, checksum=False):
    b = BitWriter().write(checksum, 1)
    for h, data in fields:
        b.packed(h + 1).packed(len(data)).extend(data)
    return b.packed(0)


def read(leaf, envelope, declarations, slots=None, registry=None, build=BUILD):
    schema = rpc.Schema(build, declarations, slots or {})
    return rpc.decode(leaf, *envelope.to_bytes(), schema, registry or {})


class CallTests(unittest.TestCase):
    def test_weapon_response_array_keeps_explicit_nulls_and_omission_distinct(self):
        xyz = [(0, vec(0.0, 0.0, -0.5)), (1, vec(20, 40, 90)), (2, vec(1.0, 1.0, 1.0))]
        rows = [[(4, 8, packed(0))]] * 2
        responses = BitWriter().raw(*array(list(enumerate(rows))))
        call = command(0, 1, body(*xyz, (3, responses)))
        result = read(WEAPON, call, WEAPON_DECLARATIONS)
        self.assertEqual(result["parameters"][-1]["value"], [0, 0])
        omitted = read(WEAPON, command(0, 1, body(*xyz)), WEAPON_DECLARATIONS)
        self.assertEqual([p["name"] for p in omitted["parameters"]], ["249", "Translation", "Scale3D"])
        for bad in (vec(1, 1, 1), vec(float("inf"), 0, 0)):
            with self.assertRaises(WireError):
                read(WEAPON, command(0, 1, body((0, bad), *xyz[1:])), WEAPON_DECLARATIONS)

        for bad in (packed(2), packed(0, 0)):
            entry = BitWriter().raw(*array([(0, [(4, len(bad) * 8, bad)])]))
            with self.assertRaises(WireError):
                read(WEAPON, command(0, 1, body(*xyz, (3, entry))), WEAPON_DECLARATIONS)

    def test_independent_parameter_type_checksums_and_transform_siblings(self):
        for name, kind, checksum in (
                ("NewLife", "float", 483411744), ("bNewAlive", "bool", 3653658445),
                ("NewDamageOwner", "UDamageableComponent*", 860202361),
                ("WorldLocation", "TArray", 2052180909), ("ClickedLocation", "FVector", 975869058),
                ("bShouldPlayFXC", "bool", 3845285), ("NewNetExpireTime", "float", 1476346269),
                ("NewDuration", "float", 4069010149), ("Event", "UAkAudioEvent*", 2578340958),
                ("ToSelf", "bool", 733345932), ("ToAllies", "bool", 1572189330),
                ("ToEnemies", "bool", 58381699), ("QueueTimeout", "double", 2140361407),
                ("AkSwitchArray", "TArray", 529631908), ("RandomSeed", "int32", 421145256),
                ("VictimCharacter", "AShooterCharacter*", 2912315680), ("ProjectileFired", "UClass*", 70747543),
                ("FiringLocation", "FVector", 3359985314), ("FiringDireciton", "FVector", 1978525106),
                ("DamageResponseList", "TArray", 3486549140)):
            self.assertEqual(compatible_checksum(name, kind), checksum, name)
        for name, item, checksum in (("WorldLocation", "FVector", 3965480401),
                                     ("DamageResponseList", "UDamageResponse*", 3206886424)):
            self.assertEqual(chain_checksum([(name, "TArray"), (name, item)]), checksum)
        implied = {implied_parent(checksum, name, kind) for checksum, name, kind in (
            (3835149061, "Rotation", "FQuat"), (936101465, "Translation", "FVector"),
            (3465372300, "Scale3D", "FVector"))}
        self.assertEqual(implied, {3345044533})
        self.assertNotEqual(implied_parent(3835149061, "Rotation", "FRotator"), 3345044533)

    def test_armor_set_clear_and_sparse_life_have_distinct_grammars(self):
        leaf = "AttachedDamageSection"
        clear = read(leaf, command(0, 2), DAMAGE, {ARMOR: {3}})
        self.assertEqual((clear["body_bit_count"], clear["parameters"]), (0, []))
        set_owner = command(1, 1, body((0, BitWriter().packed(880))))
        result = read(leaf, set_owner, DAMAGE, registry={880: ("DamageHandlerComponent", 32)})
        self.assertEqual(result["parameters"][0]["value"], {"net_guid": 880, "outer_net_guid": 32})
        with self.assertRaisesRegex(WireError, "damage_handler"):
            read(leaf, set_owner, DAMAGE, registry={880: ("Unrelated", 32)})
        alive = (1, BitWriter().write(1, 1))
        life = (0, BitWriter().raw(struct.pack("<f", 22.5), 32))
        full = read(leaf, command(2, 2, body(life, alive)), DAMAGE)
        sparse = read(leaf, command(2, 2, body(alive)), DAMAGE)
        self.assertEqual([(p["name"], p["value"], p["bit_offset"], p["bit_count"])
                          for p in full["parameters"]], [("NewLife", 22.5, 27, 32), ("bNewAlive", True, 75, 1)])
        self.assertEqual([(p["name"], p["value"]) for p in sparse["parameters"]], [("bNewAlive", True)])
        for call in (command(2, 2, body(life)), command(2, 2, body(alive, life)),
                     command(2, 2, body(alive, alive)), command(0, 2, body()), command(2, 2),
                     command(2, 2, body((1, BitWriter().write(0, 1)))),
                     command(2, 2, body(life, alive, checksum=True))):
            with self.assertRaises(WireError):
                read(leaf, call, DAMAGE)
        for value in (-2.5, math.inf, math.nan, 51.0):
            call = command(2, 2, body((0, BitWriter().raw(struct.pack("<f", value), 32)), alive))
            with self.assertRaises(WireError):
                read(leaf, call, DAMAGE)

    def test_two_map_layouts_and_optional_clear_parameter(self):
        leaf = "MapTargetingState"
        point = vec(100.25, -7.5, 25)
        coords = BitWriter().raw(*array([(0, [(1, 192, point.to_bytes()[0])]),
                                         (1, [(1, 192, vec(50, 100, 0).to_bytes()[0])])]))
        payload = body((0, coords))
        for handle, n, slots, decl, build in ((2, 2, 6, OLD_MAP, EARLY), (3, 4, 12, NEW_MAP, BUILD)):
            call = read(leaf, command(handle, n, payload), decl, {MAP_CLASS: {slots}}, build=build)
            self.assertEqual(call["parameters"][0]["value"], [[100.25, -7.5, 25.0], [50.0, 100.0, 0.0]])
            self.assertEqual(call["slot_evidence"], "checkpoints")
            with self.assertRaisesRegex(WireError, "slot_count_conflict"):
                read(leaf, command(handle, n, payload), decl, {MAP_CLASS: {6, 12}}, build=build)
        single = read(leaf, command(4, 3, body((0, point))), NEW_MAP)
        self.assertEqual(single["parameters"][0]["value"], [100.25, -7.5, 25])
        clear = read(leaf, command(1, 4, body()), NEW_MAP)
        self.assertEqual((clear["body_bit_count"], clear["parameters"]), (9, []))
        clear_fx = read(leaf, command(1, 4, body((0, BitWriter().write(1, 1)))), NEW_MAP)
        self.assertEqual(clear_fx["parameters"][0]["value"], True)
        self.assertEqual(read(leaf, command(5, 3), NEW_MAP)["body_bit_count"], 0)
        wrong = {**NEW_MAP, MAP_ARG + POINTS: {0: ("WorldLocation", 2052180909), 1: ("WorldLocation", 0)}}
        with self.assertRaisesRegex(WireError, "declaration_mismatch"):
            read(leaf, command(3, 4, payload), wrong)
        with self.assertRaises(WireError):
            read(leaf, command(2, 2, payload), NEW_MAP)
        for i, h, width in ((1, 1, 192), (0, 0, 192), (0, 1, 191)):
            broken = BitWriter().raw(*array([(i, [(h, width, point.to_bytes()[0])])]))
            with self.assertRaises(WireError):
                read(leaf, command(3, 4, body((0, broken))), NEW_MAP)

    def test_all_truncations_nonminimal_integers_residuals_and_wrong_signature(self):
        leaf = "AttachedDamageSection"
        call = command(2, 2, body((1, BitWriter().write(1, 1))))
        raw, n = call.to_bytes()
        schema = rpc.Schema(BUILD, DAMAGE, {})
        for m in range(n):
            with self.assertRaises(WireError):
                rpc.decode(leaf, raw[:(m + 7) // 8], m, schema, {})
        for bad in (command(0, 2).write(0, 1), command(0, 2).extend(command(0, 2)),
                    BitWriter().write(0, 2).write(1, 8).write(0, 8),
                    command(2, 2, BitWriter().write(0, 1).write(5, 8).write(0, 8).packed(1).write(1, 1).packed(0)),
                    command(2, 2, body((1, BitWriter().write(1, 2)))),
                    command(2, 2, body((1, BitWriter().write(1, 1))).write(0, 1))):
            with self.assertRaises(WireError):
                read(leaf, bad, DAMAGE)
        for decl in ({**DAMAGE, ARMOR: {2: ("MulticastNotifySetLife", 1)}},
                     {**DAMAGE, LIFE: {1: ("bNewAlive", 1)}},
                     {**DAMAGE, LIFE: {1: ("Unrelated", 3653658445)}}):
            with self.assertRaisesRegex(WireError, "declaration_mismatch"):
                read(leaf, call, decl)
        for build in ("13.11", "++Ares-Core+release-12.10", "++Ares-Core+release-99.99"):
            with self.assertRaisesRegex(WireError, "unvalidated_build"):
                read(leaf, call, DAMAGE, build=build)

    def test_timed_response_uses_base_cache_although_the_child_has_the_same_function(self):
        base = "/Game/Characters/States/StateComponent_WaitForKillOrAssist"
        parent = base + ".StateComponent_WaitForKillOrAssist_C"
        child = base + "_Smonk_Child.StateComponent_WaitForKillOrAssist_Smonk_Child_C"
        name = "MulticastKillOrAssist"
        decl = {0: (name, 2951381711)}
        params = parent + ":" + name
        cache = "_ClassNetCache"
        groups = {parent + cache: decl, child + cache: decl, params: {0: ("VictimCharacter", 2912315680)}}
        payload = command(0, 2, body((0, BitWriter().packed(21000))))
        for leaf, group in [("TimedWaitForKillOrAssistState", parent),
                            ("WaitForInitialKillOrAssistState", child),
                            ("FightingState_WaitForKillOrAssist", child)]:
            z = read(leaf, payload, groups)
            self.assertEqual((z["declaration_group"], z["parameter_group"]), (group + cache, params))
            with self.assertRaises(WireError):
                read(leaf, payload, {k: v for k, v in groups.items() if k != group + cache})
            with self.assertRaises(WireError):
                read(leaf, payload, groups, {group + cache: {2}})

    def test_kill_response_zero_and_omission_and_projectile_direction(self):
        root = "/Game/Characters/States/"
        state = "StateComponent_WaitForKillOrAssist"
        child = state + "_Smonk_Child"
        kill = {
            f"{root}{child}.{child}_C_ClassNetCache": {0: ("MulticastKillOrAssist", 2951381711)},
            f"{root}{state}.{state}_C:MulticastKillOrAssist": {
                0: ("VictimCharacter", 2912315680), 1: ("Response", 1483554659)},
        }
        leaf = "WaitForInitialKillOrAssistState"
        victim = (0, BitWriter().packed(20000))
        result = read(leaf, command(0, 2, body(victim, (1, BitWriter().write(0, 8)))), kill)
        self.assertEqual([p["value"] for p in result["parameters"]], [20000, 0])
        self.assertEqual(len(read(leaf, command(0, 2, body(victim)), kill)["parameters"]), 1)
        for bad in (body(victim, (1, BitWriter().write(1, 8))), body((0, BitWriter().packed(0))),
                    body((0, BitWriter().packed(201))), body((1, BitWriter().write(0, 8)))):
            with self.assertRaises(WireError):
                read(leaf, command(0, 2, bad), kill)
        cls, base = "FireProjectileMulticastWithManualError_StateComponent", "FireProjectileMulticast_StateComponent"
        daggers = {
            f"{root}{cls}.{cls}_C_ClassNetCache": {0: ("Multicast Fire Projectiles", 2592751992)},
            f"{root}{base}.{base}_C:Multicast Fire Projectiles": {
                0: ("ProjectileFired", 70747543), 1: ("FiringLocation", 3359985314),
                2: ("FiringDireciton", 1978525106)},
        }
        registry = {663: ("Projectile_Wushu_X_Dagger3_C", 665)}
        fields = [(0, BitWriter().packed(663)), (1, vec(20, 30, 40))]
        for direction in ((0.6, 0.8, 0), (0, 0, -1)):
            fire = command(0, 1, body(*fields, (2, vec(*direction))))
            params = read("ProjectileFireState", fire, daggers, registry=registry)["parameters"]
            self.assertEqual(params[0]["value"]["path"], registry[663][0])
            self.assertEqual(params[2]["value"], list(direction))
            with self.assertRaisesRegex(WireError, "static_reference"):
                read("ProjectileFireState", fire, daggers)
        bad = command(0, 1, body(*fields, (2, vec(0, 0, 0))))
        with self.assertRaisesRegex(WireError, "direction_norm"):
            read("ProjectileFireState", bad, daggers, registry=registry)

    def test_zero_bit_stop_and_omitted_duration(self):
        timer = SHOOTER + "SyncedTimerComponent"
        declarations = {
            timer + "_ClassNetCache": {0: ("MulticastSetNetExpireTime", 3142790753),
                                      1: ("MulticastSetTimerDuration", 223095281),
                                      2: ("MulticastStopTimer", 3257744030)},
            timer + ":MulticastSetNetExpireTime": {0: ("NewNetExpireTime", 1476346269)},
            timer + ":MulticastSetTimerDuration": {0: ("NewDuration", 4069010149)},
        }
        for handle, n in ((0, 2), (1, 1)):
            payload = body((0, BitWriter().raw(struct.pack("<f", 4.25), 32)))
            fields = read("ContractTimer", command(handle, n, payload), declarations)["parameters"]
            self.assertEqual(fields[0]["value"], 4.25)
        self.assertEqual(read("ExpandTimer", command(1, 1, body()), declarations)["parameters"], [])
        self.assertEqual(read("ContractTimer", command(2, 2), declarations)["function"], "MulticastStopTimer")
        for name, bad in (("ContractTimer", command(1, 1, body())), ("ExpandTimer", command(2, 2)),
                          ("NewTimer", command(2, 2)), ("ContractTimer", command(2, 2, body()))):
            with self.assertRaises(WireError):
                read(name, bad, declarations)

    def test_announcer_handle_shifts_boolean_width_and_nested_switch_declarations(self):
        voice = "/Game/Audio/VOComponent/CharacterVOComponents/AnnouncerVOComponent.AnnouncerVOComponent_C"
        args = "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToAll"
        path = "Play_VO_Announcer_Example"
        registry = {337: (path, 339), 339: ("/Example/" + path, None)}
        for version, tm, seed, priority in ((EARLY, 5, 12, 3577416193),
                                            ("++Ares-Core+release-12.07", 6, 13, 3577416193),
                                            (BUILD, 6, 14, 2146801015)):
            switches = [(tm + 3, 32, bytes(4)), (tm + 4, 32, bytes(4))]
            base = [(0, BitWriter().packed(337)), (1, BitWriter().write(3, 3))]
            base.extend((h, BitWriter().write(1, 1)) for h in (2, 3, 4))
            base.extend([(tm, BitWriter().raw(struct.pack("<d", 5.0), 64)),
                         (tm + 2, BitWriter().raw(*array([(0, switches)]))),
                         (seed, BitWriter().write(-321, 32))])
            envelope = command(1, 1, body(*base))
            fields = {
                0: ("Event", 2578340958), 1: ("Priority", priority), 2: ("ToSelf", 733345932),
                3: ("ToAllies", 1572189330), 4: ("ToEnemies", 58381699), tm: ("QueueTimeout", 2140361407),
                tm + 2: ("AkSwitchArray", 529631908), seed: ("RandomSeed", 421145256),
            }
            for h, name, checksum in sig.voice(version.removeprefix(sig.PREFIX)).nested:
                fields[h] = (name, checksum)
            decl = {voice + "_ClassNetCache": {1: ("TriggerVOLineToAll", 1677810941)}, args: fields}

            def announce(data, reg=registry):
                return read("DefenderAnnouncer", data, decl, registry=reg, build=version)

            self.assertEqual(len(envelope), 408)
            params = announce(envelope)["parameters"]
            self.assertEqual(params[0]["value"], {"net_guid": 337, "path": path})
            self.assertEqual(params[-1]["value"], -321)
            self.assertEqual(params[-2]["value"], [{"group_word": 0, "state_word": 0}])
            with self.assertRaisesRegex(WireError, "event_package"):
                announce(envelope, {337: (path, 500)})
            for replacement in (BitWriter().write(0, 1), BitWriter().write(1, 2)):
                with self.assertRaises(WireError):
                    announce(command(1, 1, body(*base[:2], (2, replacement), *base[3:])))
            fields.pop(tm + 3)
            with self.assertRaisesRegex(WireError, "declaration_mismatch"):
                announce(envelope)

    def test_layout_function_maps_are_fresh_and_isolated(self):
        for leaf, build in (("AttachedDamageSection", BUILD),
                            ("MapTargetingState", EARLY), ("MapTargetingState", BUILD),
                            ("ContractTimer", BUILD), ("DefenderAnnouncer", BUILD),
                            ("MyButton_C_UAID_" + "A" * 18 + "_" + "1" * 10, BUILD),
                            ("RespawningWallPlate2_2", BUILD),
                            ("AirBendingState", BUILD)):
            with self.subTest(leaf=leaf, build=build):
                first = sig.layout(leaf, build)[2]
                expected = first.copy()
                self.assertTrue(expected)
                try:
                    first.clear()
                    self.assertEqual(sig.layout(leaf, build)[2], expected)
                finally:
                    first.update(expected)


STATE = SHOOTER + "EquippableStateMachineComponent"
RESET = {STATE: {2: ("CurrentState", 4056670932)},
         STATE + "_ClassNetCache": {0: ("ClientResetStateMachine", 248682106)}}


def unresolved(leaf, bits, obj=40, **kw):
    raw, n = bits.to_bytes()
    return field_row(dict(actor_net_guid=22, object_net_guid=obj, group_path=leaf,
                          field_name="__vrfkit_unresolved_class_net_cache_payload__",
                          handle=0xffffffff, time_ms=940, packet_id=230, channel_index=26,
                          raw_bits=raw, bit_count=n), **kw)


def current(**kw):
    return field_row(dict(actor_net_guid=22, object_net_guid=40, group_path=STATE, field_name="CurrentState",
                          handle=2, compatible_checksum=4056670932, time_ms=940, packet_id=410,
                          channel_index=26, raw_bits=packed(904), bit_count=16), **kw)


def fixture(root, rows, *, slot_count=3, outer=22, declarations=None):
    export = root / "export"
    export.mkdir()
    names = declarations or {**RESET, **DAMAGE}
    groups = [{"path": path, "fields": [dict(handle=h, name=n, compatible_checksum=c)
                                        for h, (n, c) in fields.items()]} for path, fields in names.items()]
    (export / "manifest.json").write_text(json.dumps({"replay_build": BUILD, "net_field_export_groups": groups}),
                                          encoding="utf-8")

    def write(name, records, schema=None):
        pq.write_table(pa.Table.from_pylist(records, schema=schema), export / f"{name}.parquet")

    write("fields", rows, FIELD_SCHEMA)
    write("events", [dict(group="roundStarted", time1=10)])
    write("actors", [dict(actor_net_guid=22, event="open", class_path="Example.HeavyArmorItem_C")])
    write("net_guids", [dict(net_guid=n, path=p, outer_net_guid=o) for n, p, o in (
        (40, "ZoomStateMachine", 22), (904, "ZoomStateExample", outer), (42, "AttachedDamageSection", outer))])
    write("checkpoint_export_groups", [dict(group_path=ARMOR, declared_slots=slot_count),
                                       dict(group_path=STATE + "_ClassNetCache", declared_slots=1)])
    return export


def calls(out):
    return [json.loads(line) for line in (out / "calls.ndjson").read_text(encoding="utf-8").splitlines()]


class ExtractionTests(TempDirTestCase):
    def test_unresolved_window_needs_unprojected_bytes_and_integer_coordinates(self):
        schema = rpc.Schema(BUILD, DAMAGE, {ARMOR: {3}})
        row = unresolved("AttachedDamageSection", command(0, 2), 42)

        def read_observation(**changes):
            source = dict(row, **changes)
            reg = {source["object_net_guid"]: (sig.ARMOR, 22)}
            return extractor.observation(source, 3, schema, reg, {22: "HeavyArmorItem_C"})

        self.assertEqual(read_observation()["status"], "decoded")
        for key in ("actor_net_guid", "object_net_guid", "channel_index", "time_ms", "packet_id", "handle"):
            with self.subTest(key=key):
                self.assertIsNone(read_observation(**{key: float(row[key])})["call"])
        for edit in (dict(value_i64=0), dict(value_bool=False), dict(value_f64=0.), dict(value_str=""),
                     dict(object_net_guid=22), dict(checkpoint_index=0, checkpoint_id="cp")):
            with self.subTest(edit=edit):
                self.assertIsNone(read_observation(**edit)["call"])

    def test_wrong_state_projection_or_earlier_packet_cannot_corroborate_reset(self):
        reset = unresolved("ZoomStateMachine", command(0, 1))
        for edit in (dict(packet_id=229), dict(value_i64=903), dict(value_bool=False),
                     dict(value_str=""), dict(value_f64=904.)):
            with self.subTest(edit=edit):
                root = self.tmp()
                doc = extractor.extract(fixture(root, [reset, current(**edit)]), root / "out")
                self.assertEqual(doc["counts"]["rejected"], 1)
                (record,) = calls(root / "out")
                self.assertIsNone(record["state_observation"])

    def test_checkpoint_slot_counts_are_unsigned_integers(self):
        root = self.tmp()
        src = fixture(root, [], slot_count=3.)
        with self.assertRaises(ValueError):
            extractor.schema_for(src)

    def test_malformed_manifest_is_rejected(self):
        self.assert_rejects_bad_manifest(extractor.extract, fixture(self.tmp(), []))

    def test_blueprint_rows_are_counted_separately_from_preserved_envelopes(self):
        root = self.tmp()
        envelope = unresolved("AttachedDamageSection", command(0, 2), 42)
        marker = dict(envelope, group_path=ARMOR, field_name="MulticastClearDamageOwner",
                      handle=0, bit_count=0, raw_bits=None)
        src = fixture(root, [marker, envelope])
        receipt = extractor.extract(src, root / "out")
        self.assertEqual(receipt["counts"]["armor_cache_rows"], 1)
        self.assertEqual(receipt["counts"]["windows"], 1)
        recovered, = calls(root / "out")
        self.assertEqual(recovered["physical_row_ordinal"], 1)
        self.assertEqual(recovered["call"]["function"], "MulticastClearDamageOwner")

    def test_dictionary_routes_keep_physical_ordinals_and_state_joins(self):
        root = self.tmp()
        rows = [unresolved("UnsupportedGroup", command(0, 1)),
                unresolved("ZoomStateMachine", command(0, 1)), current(),
                unresolved("AttachedDamageSection", command(0, 2), 42)]
        src = fixture(root, rows)
        extractor.extract(src, root / "plain")
        for table, columns in (("fields", ["field_name", "group_path"]),
                               ("checkpoint_export_groups", ["group_path"])):
            path = src / f"{table}.parquet"
            pq.write_table(dictionary_columns(read_parquet(path), *columns), path, row_group_size=2)
        extractor.extract(src, root / "dict")
        self.assertEqual([r["physical_row_ordinal"] for r in calls(root / "dict")], [1, 3])
        self.assertEqual(calls(root / "dict"), calls(root / "plain"))
        self.assertEqual(list(calls(root / "dict")[0]["identity"]), [
            "time_ms", "packet_id", "channel_index", "actor_net_guid", "object_net_guid",
            "group_path", "field_name", "handle", "compatible_checksum", "bit_count"])
        self.assertEqual((root / "dict" / "calls.ndjson").read_bytes(),
                         (root / "plain" / "calls.ndjson").read_bytes())

    def test_null_group_path_fails_before_a_receipt_is_published(self):
        root = self.tmp()
        src = fixture(root, [])
        table = pa.table({"group_path": [ARMOR, None], "declared_slots": [3, 1]})
        pq.write_table(table, src / "checkpoint_export_groups.parquet")
        with self.assertRaisesRegex(ValueError, "checkpoint.*group_path"):
            extractor.extract(src, root / "out")
        self.assertFalse((root / "out").exists())

    def test_preserves_repeated_calls_and_attaches_the_later_observation_separately(self):
        root = self.tmp()
        reset = unresolved("ZoomStateMachine", command(0, 1))
        ignored = unresolved("UnsupportedGroup", command(0, 1))
        clear = unresolved("AttachedDamageSection", command(0, 2), 42)
        src = fixture(root, [ignored, reset, ignored, current(), clear, clear])
        out = root / "out"
        receipt = extractor.extract(src, out)
        self.assertEqual(receipt["input_sha256_before"], receipt["input_sha256_after"])
        self.assertEqual(receipt["counts"]["state_observations"], 1)
        self.assertEqual(receipt["functions"], {"ClientResetStateMachine": 1, "MulticastClearDamageOwner": 2})
        records = calls(out)
        self.assertEqual([r["physical_row_ordinal"] for r in records], [1, 4, 5])
        self.assertEqual(records[0]["state_observation"], {
            "state_net_guid": 904, "state_path": "ZoomStateExample", "packet_id": 410, "physical_row_ordinal": 3})
        self.assertEqual(records[0]["call"]["parameters"], [])
        self.assertIsNone(records[1]["state_observation"])
        self.assertEqual(records[1]["raw_bits_hex"], clear["raw_bits"].hex())
        with self.assertRaisesRegex(ValueError, "already exists"):
            extractor.extract(src, out)

    def test_missing_state_and_lookalike_calls_are_never_labeled(self):
        reset = unresolved("ZoomStateMachine", command(0, 1))
        for rows in ([reset], [current(), reset], [reset, current(), current()],
                     [reset, current(actor_net_guid=24)], [reset, current(channel_index=27)],
                     [reset, current(time_ms=941)], [reset, current(compatible_checksum=0)],
                     [reset, current(raw_bits=packed(906))],
                     [unresolved("ZoomStateMachine", command(1, 1)), current()]):
            root = self.tmp()
            doc = extractor.extract(fixture(root, rows), root / "out")
            self.assertEqual(doc["counts"]["rejected"], 1)
            (record,) = calls(root / "out")
            self.assertIsNone(record["call"])
            self.assertIsNone(record["state_observation"])

    def test_reset_after_same_tick_state_is_state_identity(self):
        root = self.tmp()
        rows = [current(), unresolved("ZoomStateMachine", command(0, 1))]
        extractor.extract(fixture(root, rows), root / "out")
        (record,) = calls(root / "out")
        self.assertEqual((record["status"], record["state_observation"]),
                         ("state_identity", None))

    def test_non_consecutive_time_groups_do_not_share_states(self):
        root = self.tmp()
        rows = [unresolved("ZoomStateMachine", command(0, 1)),
                current(),
                unresolved("AttachedDamageSection", command(0, 2), 42, time_ms=941),
                unresolved("ZoomStateMachine", command(0, 1))]
        extractor.extract(fixture(root, rows), root / "out")
        records = calls(root / "out")
        self.assertEqual([r["physical_row_ordinal"] for r in records], [0, 2, 3])
        self.assertIsNotNone(records[0]["state_observation"])
        self.assertEqual(records[2]["status"], "missing_or_ambiguous_state")

    def test_rejected_window_keeps_raw_and_other_call_still_decodes(self):
        for changes, options, reason in [
                ({"handle": 0}, {}, "route_identity"), ({"compatible_checksum": 1}, {}, "route_identity"),
                ({"bit_count": 9}, {}, "truncated"), ({"raw_bits": None}, {}, "invalid_window"),
                ({"actor_net_guid": 24}, {}, "component_identity"), ({}, {"slot_count": 4}, "slot_count_conflict"),
                ({}, {"declarations": RESET}, "declaration_mismatch")]:
            root = self.tmp()
            invalid = unresolved("AttachedDamageSection", command(0, 2), 42, **changes)
            src = fixture(root, [invalid, unresolved("ZoomStateMachine", command(0, 1)), current()], **options)
            out = root / "out"
            status, printed, _ = run_cli(extractor.main, "--export-dir", src, "--out-dir", out, prog="calls")
            self.assertEqual((status, json.loads(printed.splitlines()[0])["rejected"]), (1, 1))
            a, b = calls(out)
            self.assertEqual((a["status"], b["status"]), (reason, "decoded"))
            self.assertIsNone(a["call"])
            self.assertEqual(a["raw_bits_hex"], invalid["raw_bits"].hex() if invalid["raw_bits"] else None)

    def test_string_raw_bits_selected_fails_and_unselected_succeeds(self):
        root = self.tmp()
        src = fixture(root, [unresolved("UnsupportedGroup", command(0, 1)),
                             current(field_name="NotCurrentState")])
        replace_column_value(src / "fields.parquet", "raw_bits", "x")
        receipt = extractor.extract(src, root / "ok")
        self.assertEqual((receipt["counts"]["windows"], receipt["counts"]["rejected"]), (0, 0))
        # Keep another time group queued so exhaustion cannot mask a reader leak.
        src = fixture(self.tmp(), [unresolved("AttachedDamageSection", command(0, 2), 42),
                                   unresolved("ZoomStateMachine", command(0, 1), time_ms=941)])
        self.assert_rejects_nonbinary_window(extractor.extract, src)

    def test_no_guess_on_duplicate_main_declarations_or_bad_outer(self):
        root = self.tmp()
        rows = [unresolved("ZoomStateMachine", command(0, 1)), current(),
                unresolved("AttachedDamageSection", command(0, 2), 42)]
        src = fixture(root, rows, outer=24)
        result = extractor.extract(src, root / "out")
        self.assertEqual(result["rejection_reasons"], {"state_reference": 1, "component_identity": 1})
        path = src / "manifest.json"
        doc = json.loads(path.read_text(encoding="utf-8"))
        group = doc["net_field_export_groups"][0]
        group["fields"].append(group["fields"][0])
        path.write_text(json.dumps(doc), encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "repeated member"):
            extractor.extract(src, root / "conflict")
        self.assertFalse((root / "conflict").exists())

    def test_rejected_call_closes_export_reader(self):
        root = self.tmp()
        rows = [unresolved("AttachedDamageSection", command(0, 2), 42, actor_net_guid=24, time_ms=t)
                for t in (940, 941)]
        export = fixture(root, rows)
        path = export / "manifest.json"
        manifest = json.loads(path.read_text(encoding="utf-8"))
        manifest["net_field_export_groups"] = []
        manifest["quality"] = {"export_groups": 0, "net": {"packets": 0}, "unknown_chunks": 0,
                               "replay_data_trailing_bytes": 0, "frame_non_finite_times": 0}
        path.write_text(json.dumps(manifest), encoding="utf-8")
        trace = root / "trace.tsv"
        trace.write_text("vrfkit-field-exports\t1\nS\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\n", encoding="ascii")
        with self.assert_parquet_error(ValueError, "rejected call"):
            check_rpc_frames.check(export, trace)

    def test_unknown_health_owner_cannot_borrow_the_armor_life_layout(self):
        leaf = "HealthDamageSection"
        cache = SHOOTER + "ChildDamageSectionComponent_ClassNetCache"
        schema = rpc.Schema(BUILD, {cache: {0: DAMAGE[ARMOR][2]}, LIFE: DAMAGE[LIFE]}, {cache: {1}})
        row = unresolved(leaf, command(0, 1, body((1, BitWriter().write(1, 1)))))

        def status(actor):
            return extractor.observation(row, 5, schema, {40: (leaf, 22)}, {22: actor})["status"]

        self.assertEqual(status("GameObject_Thorne_E_Wall_Segment_Fortifying_C"), "decoded")
        self.assertEqual(status("LightArmorItem_C"), "actor_class")


WALL = "/Game/Interactable/WallPlates/RespawningWallPlate.RespawningWallPlate_C"
PLUM = "/Game/Environment/Plummet/Blueprints/RespawningPlummetShootable.RespawningPlummetShootable_C"
DIE = "/Game/Interactable/RespawningDestructible.RespawningDestructible_C:OnDie"
PHASE = {0: ("NewPhase", 3954716686)}
WALL_FIELDS = {
    WALL + "_ClassNetCache": {0: ("OnPhaseChangeEvent", 314737066), 1: ("OnDie", 2178076575),
                              2: ("RoundBeginBroadcast", 3486129426)},
    PLUM + "_ClassNetCache": {0: ("MulticastRoundBegin", 3153099415), 1: ("OnPhaseChangeEvent", 314737066),
                              2: ("OnDie", 2178076575), 3: ("RoundBeginBroadcast", 3486129426)},
    WALL + ":OnPhaseChangeEvent": PHASE, PLUM + ":OnPhaseChangeEvent": PHASE,
    SHOOTER + "ShooterGameState:MulticastSetPhase": PHASE,
    SHOOTER + "AresPlayerController:ClientGamePhaseBegin": PHASE,
    DIE: {0: ("DamageCauser", 60302591)},
}


class LevelTests(TempDirTestCase):
    def test_static_actor_evidence_is_not_a_component_or_an_arbitrary_level(self):
        name = "RespawningPlummetShootable3_UAID_" + "A" * 18 + "_" + "2" * 10
        level = {101: (name, 103), 103: ("PersistentLevel", 105), 105: ("Plummet_Gameplay", 107)}
        actor = {101: None}
        schema = rpc.Schema(BUILD, WALL_FIELDS, {PLUM + "_ClassNetCache": {4}})
        phase = command(1, 2, body((0, BitWriter().write(4, 8))))
        row = unresolved(name, phase, None, actor_net_guid=101)
        record = extractor.observation(row, 12, schema, level, actor)
        self.assertEqual(record["status"], "decoded")
        self.assertEqual(record["level"]["path"], "Plummet_Gameplay")
        self.assertIsNone(record["actor_class"])
        self.assertEqual(record["call"]["parameters"][0]["value"], 4)
        for changes, reg, classes in [
                ({"object_net_guid": 101}, level, actor), ({}, level, {}), ({}, level, {101: "SomeClass"}),
                ({}, {**level, 103: ("SomethingElse", 105)}, actor),
                ({}, {**level, 105: ("Triad_Gameplay", 107)}, actor),
                ({}, {**level, 101: ("Unrelated", 103)}, actor),
                ({"actor_net_guid": 100}, {**level, 100: (name, 103)}, {100: None}),
                ({"group_path": name + "0"}, {**level, 101: (name + "0", 103)}, actor)]:
            record = extractor.observation(dict(row, **changes), 12, schema, reg, classes)
            self.assertIsNone(record["call"])
            self.assertEqual(record["raw_bits_hex"], row["raw_bits"].hex())
        for val in (0, 1, 7):
            bad = command(1, 2, body((0, BitWriter().write(val, 8))))
            with self.assertRaises(WireError):
                read(name, bad, WALL_FIELDS, schema.checkpoint_slots)
        for group in (SHOOTER + "ShooterGameState:MulticastSetPhase",
                      SHOOTER + "AresPlayerController:ClientGamePhaseBegin"):
            with self.assertRaisesRegex(WireError, "declaration_mismatch"):
                read(name, phase, {**WALL_FIELDS, group: {}}, schema.checkpoint_slots)

    def test_zero_bit_death_command_and_later_optional_causer(self):
        name = "RespawningWallPlate2_2"
        slots = {WALL + "_ClassNetCache": {3}}
        old = "++Ares-Core+release-11.07"
        empty = command(1, 1)
        omitted = command(1, 1, body())
        explicit = command(1, 1, body((0, BitWriter().packed(2468))))
        early = read(name, empty, WALL_FIELDS, slots, build=old)
        self.assertEqual((early["function"], early["parameter_group"], early["body_bit_count"]),
                         ("OnDie", None, 0))
        late = read(name, omitted, WALL_FIELDS, slots)
        self.assertEqual((late["parameter_group"], late["body_bit_count"], late["parameters"]), (DIE, 9, []))
        self.assertEqual(read(name, explicit, WALL_FIELDS, slots)["parameters"][0]["value"], 2468)
        for call, build in ((empty, BUILD), (omitted, old), (explicit, old),
                            (command(1, 1, body((0, BitWriter().packed(133)))), BUILD)):
            with self.assertRaises(WireError):
                read(name, call, WALL_FIELDS, slots, build=build)
        with self.assertRaises(WireError):
            read(name, explicit, WALL_FIELDS)

    def test_switch_and_bomb_site_are_distinct_even_with_the_same_handle(self):
        switch = "/Game/Interactable/Switch_BlackMarket_2.Switch_BlackMarket_2_C"
        bomb = "/Game/GameModes/Bomb/BombDestination.BombDestination_C"
        activate = "MulticastActivateBombSiteEffects"
        cache = switch + "_ClassNetCache"
        bomb_cache = bomb + "_ClassNetCache"
        decl = {cache: {0: (" MulticastPlayAnimation", 845264923), 1: ("MulticastResetAnimation", 1810483604)},
                bomb_cache: {1: (activate, 3193933256), 2: ("MulticastCleanupActiveEffects", 3632722687)},
                bomb + ":" + activate: {0: ("BombLocation", 1543508200)}}
        slots = {cache: {4}, bomb_cache: {3}}
        click = command(1, 1, body((0, vec(321, -1, 44))))
        for name, typ, value in (("BombLocation", "FVector", 1543508200),
                                 ("DamageCauser", "AActor*", 60302591)):
            self.assertEqual(compatible_checksum(name, typ), value)
        self.assertEqual(read("BombDestination2_1", click, decl, slots)["parameters"][0]["value"],
                         [321.0, -1.0, 44.0])
        for h, name in ((0, " MulticastPlayAnimation"), (1, "MulticastResetAnimation")):
            result = read("B_Site_Door_Switch_0", command(h, 2), decl, slots)
            self.assertEqual(result["function"], name)
        with self.assertRaises(WireError):
            read("B_Site_Door_Switch_0", click, decl, slots)
        old = {**decl, cache: {1: ("BroadcastUseSound", 2564343136)}}
        self.assertEqual(read("B_Site_Door_Switch_0", command(1, 3), old, {cache: {6}},
                              build=EARLY)["function"], "BroadcastUseSound")
        with self.assertRaises(WireError):
            read("B_Site_Door_Switch_0", command(1, 3), old, {cache: {6}})

    def test_extractor_selects_both_level_routes_and_records_invalid_instance_name(self):
        name = "RespawningPlummetShootable3_UAID_" + "F" * 18 + "_" + "1" * 10
        records = [unresolved(g, command(2 if i == 0 else 3, 2), None, actor_net_guid=a)
                   for i, (g, a) in enumerate((("RespawningWallPlate2_2", 101), (name, 109), (name + "_", 109)))]
        root = self.tmp()
        src = fixture(root, records, declarations=WALL_FIELDS)
        pq.write_table(pa.table({"actor_net_guid": [101, 109], "event": ["open", "open"],
                                 "class_path": pa.array([None, None], type=pa.string())}), src / "actors.parquet")
        pq.write_table(pa.table({
            "net_guid": [101, 103, 105, 109, 111, 113],
            "path": ["RespawningWallPlate2_2", "PersistentLevel", "Triad_Gameplay",
                     name, "PersistentLevel", "Plummet_Gameplay"],
            "outer_net_guid": [103, 105, 107, 111, 113, 115]}), src / "net_guids.parquet")
        pq.write_table(pa.table({"group_path": [WALL + "_ClassNetCache", PLUM + "_ClassNetCache"],
                                 "declared_slots": [3, 4]}), src / "checkpoint_export_groups.parquet")
        result = extractor.extract(src, root / "out")
        self.assertEqual(result["functions"], {"RoundBeginBroadcast": 2})
        self.assertEqual(result["counts"]["rejected"], 1)
        self.assertEqual(len(calls(root / "out")), 3)
        pq.write_table(pa.table({"actor_net_guid": [101, 109, 109, 109], "event": ["open"] * 4,
                                 "class_path": [None, None, "Unexpected", None]}), src / "actors.parquet")
        result = extractor.extract(src, root / "conflicting")
        self.assertEqual(result["functions"], {"RoundBeginBroadcast": 1})


TRAP = SHOOTER + "TrapComponent"
TRANSITION = "MulticastTransitionToState"
TRAP_CACHE = TRAP + "_ClassNetCache"
TRAP_PARAMS = TRAP + ":" + TRANSITION
TRAP_DECL = {TRAP: {2: ("AuthCurrentState", 419838340)}, TRAP_CACHE: {0: (TRANSITION, 1108685700)},
             TRAP_PARAMS: {0: ("NewState", 1194457553)}}
TRAP_SLOTS = {TRAP: {4}, TRAP_CACHE: {1}, TRAP_PARAMS: {2}}


def transition(state, width=3):
    return command(0, 1, body((0, BitWriter().write(state, width))))


class TrapTests(TempDirTestCase):
    def test_transition_width_and_independent_state_declarations(self):
        for alias in ("TrapComp", "Trap Component"):
            result = read(alias, transition(5), TRAP_DECL, TRAP_SLOTS)
            self.assertEqual((result["function"], result["body_bit_count"]), (TRANSITION, 28))
            self.assertEqual(result["parameters"], [
                {"name": "NewState", "handle": 0, "compatible_checksum": 1194457553,
                 "value": 5, "bit_offset": 26, "bit_count": 3}])
            for group in TRAP_DECL:
                h, = TRAP_DECL[group]
                changed = {**TRAP_DECL, group: {h: (TRAP_DECL[group][h][0], 1)}}
                with self.assertRaisesRegex(WireError, "declaration_mismatch"):
                    read(alias, transition(4), changed, TRAP_SLOTS)
                for sizes in (set(), TRAP_SLOTS[group] | {7}):
                    with self.assertRaisesRegex(WireError, "slot_count_conflict"):
                        read(alias, transition(4), TRAP_DECL, {**TRAP_SLOTS, group: sizes})
            for broken in (transition(2, 2), transition(4, 4), transition(0), transition(1),
                           transition(7), command(0, 1, body()), command(1, 1, body())):
                with self.assertRaises(WireError):
                    read(alias, broken, TRAP_DECL, TRAP_SLOTS)
            with self.assertRaisesRegex(WireError, "unvalidated_build"):
                read(alias, transition(4), TRAP_DECL, TRAP_SLOTS, build=EARLY)
        with self.assertRaisesRegex(WireError, "unvalidated_build"):
            read("Trap Component", transition(4), TRAP_DECL, TRAP_SLOTS, build="++Ares-Core+release-12.03")

    def test_transition_rejects_unmeasured_actor_value_and_keeps_raw(self):
        root = self.tmp()
        rows = [unresolved("TrapComp", transition(v)) for v in (3, 6, 2)]
        rows.append(unresolved("Trap Component", transition(4), 42))
        src = fixture(root, rows, declarations=TRAP_DECL)
        pq.write_table(pa.table({"actor_net_guid": [22], "event": ["open"],
                                 "class_path": ["Example.GameObject_Nox_WallTrap_C"]}), src / "actors.parquet")
        pq.write_table(pa.table({"net_guid": [40, 42], "path": ["TrapComp", "Trap Component"],
                                 "outer_net_guid": [22, 22]}), src / "net_guids.parquet")
        pq.write_table(pa.table({"group_path": list(TRAP_SLOTS), "declared_slots": [4, 1, 2]}),
                       src / "checkpoint_export_groups.parquet")
        result = extractor.extract(src, root / "out")
        self.assertEqual(result["functions"], {TRANSITION: 2})
        self.assertEqual(result["rejection_reasons"], {"actor_class": 1, "trap_state": 1})
        records = calls(root / "out")
        self.assertEqual([r["raw_bits_hex"] for r in records], [row["raw_bits"].hex() for row in rows])
        self.assertEqual([r["call"]["parameters"][0]["value"] if r["call"] else None for r in records],
                         [3, None, 2, None])
        for alias, actor, good, bad in (
                ("TrapComp", "GameObject_Pine_Q_SeizeTrap_C", 6, 3),
                ("Trap Component", "GameObject_Nox_StealthingTrap_Flash_2_C", 6, 3)):
            for code, status in ((good, "decoded"), (bad, "trap_state")):
                row = unresolved(alias, transition(code))
                record = extractor.observation(row, 2, rpc.Schema(BUILD, TRAP_DECL, TRAP_SLOTS),
                                               {40: (alias, 22)}, {22: actor})
                self.assertEqual(record["status"], status)
