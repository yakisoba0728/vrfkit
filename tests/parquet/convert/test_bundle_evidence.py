"""Loss accounting for nested properties, wire blobs and typed array pairs."""
from __future__ import annotations

import json
import unittest

import pyarrow as pa

from tests.support.evidence import Window, delta, field, packed, ref, schema
from tests.support.firing import calls, tags
from tests.support.observations import label
from tests.support.valplay import rpc
from vrfkit_tools.convert.valplay import Tally
from vrfkit_tools.parquet import bundle_packets as packets, bundle_payloads as payloads, bundle_shots as shots
from vrfkit_tools.wire import InputError


def fields(records):
    batch = pa.RecordBatch.from_pylist(records, schema=schema("fields"))
    return packets.load_fields([batch], {})


def release_fields(version, *records):
    batch = pa.RecordBatch.from_pylist(records, schema=schema("fields"))
    return packets.load_fields([batch], {}, build="++Ares-Core+release-" + version)


class GroupEvidence(unittest.TestCase):
    def test_array_restart_moves_children_to_the_second_call(self):
        data = fields([rpc("List[0].Count", 4), rpc("List", bits=(b"\1", 8)),
                       rpc("List[0].Count", 7), rpc("List", bits=(b"\2", 8))])
        _, groups, _ = packets.group_rows(data)
        self.assertEqual([groups.rows_of(i) for i in range(len(groups))], [[0, 1], [2, 3]])

    def test_bare_call_parameters_are_keyed_by_declaration(self):
        data = fields([rpc("A", 1), rpc("A", 2, crc=300), rpc("B", 3)])
        _, groups, _ = packets.group_rows(data)
        self.assertEqual(len(groups), 1)
        _, groups, _ = packets.group_rows(data, {("Notify.B", 202)})
        self.assertEqual(len(groups), 2)
        self.assertEqual(groups.rows_of(0), [0, 1])

    def test_ordinary_and_structured_call_losses_agree(self):
        plain = [rpc("Maybe"), rpc("A", 0), rpc("B", False), rpc("A", 2, crc=99),
                 rpc("Raw", bits=(b"\x01", 1))]
        for tail in ([], [rpc("Other", 3, value_bool=True)], [rpc("Nested[0].Item", 2)],
                     [dict(rpc("NoName"), field_name=None)]):
            data = fields(plain + tail)
            indices = list(range(data.n_rows))
            reference, observed = Tally(), Tally()
            self.assertEqual(payloads.rpc_events(data, indices, None, observed),
                             payloads._structured_rpc(data, indices, None, reference))
            self.assertEqual(reference, observed)
            self.assertEqual(observed["empty_rpc_parameters"], 1)
            self.assertEqual(observed["rpc_param_collisions"], 1)

    def test_sliced_dictionary_strings_and_nullable_bit_counts_agree_with_plain_rows(self):
        for nullable in (False, True):
            rows = [dict(rpc("Text", value), bit_count=None if nullable and i % 4 == 0 else i + 1)
                    for i, value in enumerate(("a", "", None, "b", "a") * 25)]
            batch = pa.RecordBatch.from_pylist(rows, schema=schema("fields"))
            index = batch.schema.get_field_index("value_str")
            parts = []
            for begin, length in ((1, 92), (93, 32)):
                piece = batch.slice(begin, length)
                columns = list(piece.columns)
                columns[index] = columns[index].dictionary_encode()
                parts.append(pa.RecordBatch.from_arrays(columns, names=batch.schema.names))
            with self.subTest(nullable=nullable):
                self.assertEqual(packets.load_fields(parts, {}), fields(rows[1:]))

    def test_null_dictionary_word_still_uses_the_raw_blob(self):
        batch = pa.RecordBatch.from_pylist([rpc("Raw", bits=(b"\x01", 1))], schema=schema("fields"))
        text = pa.DictionaryArray.from_arrays(pa.array([0]), pa.array([None], pa.string()))
        column = batch.schema.get_field_index("value_str")
        arrays = list(batch.columns)
        arrays[column] = text
        batch = pa.RecordBatch.from_arrays(arrays, names=batch.schema.names)
        data = packets.load_fields([batch], {})
        self.assertEqual(payloads.rpc_events(data, [0], None, Tally()),
                         (None, "Notify", {"Raw": {"BitCount": 1, "Data": "AQ=="}}))

    def test_projection_priority_and_collisions(self):
        rows = [field("bFlag", 10, 4, 17, value_bool=False), field("Flag", 10, 4, 20),
                field("Slot[2].Thing", 10, 4, True), field("Slot[2].Index", 10, 4, 12),
                field("Range[2]", 10, 4, 42), field("Missed[abc]", 10, 4, 7),
                field("x.y", 10, 4, 3), field("x", 10, 4, "value")]
        tally = Tally()
        result = payloads.property_payload(fields(rows), range(len(rows)), tally, "/Test")
        self.assertEqual(result["Flag"], 20)
        self.assertEqual(result["Slot"], [dict(Index=12, Thing=True)])
        self.assertEqual(result["Range"], [None, None, 42])
        self.assertEqual(result["x"], "value")
        for label in ("multi_typed_rows", "property_key_collisions", "payload_shape_conflicts", "unparsable_path_segments"):
            self.assertEqual(tally[label], 1)

    def test_combat_report_naming(self):
        group = "/Script/ShooterGame.CombatReportComponent"
        name = "Rounds[2].Reports[1].Interaction"
        data = dict(net_field_export_groups=[dict(path=group, fields=[dict(name="DamageRecieved", handle=7)])])
        labels = payloads.declared_names(data)
        identify = payloads.combat_report_leaf_name
        self.assertEqual(identify(group, name, 7, labels), "Rounds[2].Reports[1].DamageReceived")
        self.assertEqual(identify(group, name, 11, labels), "Rounds[2].Reports[1]._h11")
        self.assertEqual(identify(group, name, 11), "Rounds[2].Reports[1].Subject")
        path = "Rounds[2].RegionalDamageInteractions[1].bIsWallPen"
        self.assertEqual(identify(group, path, 72), "Rounds[2].Regions[1].IsWallPen")
        with self.assertRaises(InputError):
            payloads.declared_names(dict(net_field_export_groups=data["net_field_export_groups"] * 2))

    def test_required_blob_beats_projection(self):
        data = fields([field("RoundInfos", 10, 4, 99, bits=(b"\x01", 1)),
                       field("RoundInfos[0].Count", 10, 4, 0), field("Count", 10, 4, 0, bits=(b"\0", 1))])
        self.assertIsNone(data.raw_bits[2])
        result = payloads.property_payload(data, range(3), Tally(), "/Test")
        self.assertEqual(result["RoundInfos"], {"Data": "AQ==", "BitCount": 1, "TypeName": "TArray<FAresPlayerRoundInfo>"})
        with self.assertRaises(InputError):
            payloads.property_payload(fields([field("Bad[4096]", 10, 4, 0)]), [0], Tally(), "/Test")

    def test_v2_keeps_wire_shape_only_for_bound_native_companions(self):
        gun = "/Game/Equippables/Guns/Sidearms/BasePistol/BasePistol.BasePistol_C"
        word = field("A", value=42, group=gun, handle=25, checksum=2532819111, bits=packed("i", 42))
        command = calls()[1]
        rows = [dict(command, value_str="{}"), word, dict(word, group_path="/Test/Breakable"),
                dict(word, compatible_checksum=1), dict(command, group_path="/Other", value_str="other"),
                dict(command, raw_bits=None, value_str="legacy")]
        data = fields(rows)
        self.assertEqual(data.typed, [None, None, 42, 42, "other", "legacy"])
        self.assertEqual(data.raw_bits, [command["raw_bits"], word["raw_bits"], None, None, None, None])
        self.assertEqual(payloads.rpc_events(data, [0], None, Tally()),
                         payloads.rpc_events(fields([command]), [0], None, Tally()))
        self.assertEqual(payloads.property_payload(data, [1], Tally(), gun),
                         {"A": payloads.raw_blob(word["raw_bits"], 32)})

    def test_v2_respects_the_original_overlay_and_receiver(self):
        build = "++Ares-Core+release-13.11"
        state = "/Game/GameModes/Bomb/BombGameState.BombGameState_C"
        player = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
        zoom = field("TransitionState", value=1, group="/Script/ShooterGame.ZoomMultiplierComponent",
                     handle=10, checksum=3908566806, bits=(b"\1", 2))
        store = field("bIsStoreEnabled", value=False, group=state, handle=65, checksum=2088896265, bits=(b"\0", 1))
        stop = field("MulticastStopContinuousEffect.StopEffectType", value=0,
                     group="/Script/ShooterGame.EffectManagerComponent_ClassNetCache",
                     handle=2, checksum=2591136279, bits=(b"\0", 2))
        # Earlier overlays also include B, with several unrelated checksums.
        prior = field("B", value=2, group=player, handle=180, checksum=1496132153, bits=packed("i", 2))
        rows = [zoom, store, stop, prior, dict(zoom, group_path="/Other"), dict(store, handle=64),
                dict(stop, compatible_checksum=1), dict(store, raw_bits=None), dict(zoom, value_bool=True)]
        batch = pa.RecordBatch.from_pylist(rows, schema=schema("fields"))
        result = packets.load_fields([batch], {}, build=build)
        self.assertEqual(result.typed, [None, None, None, 2, 1, False, 0, False, 1])
        self.assertEqual(result.raw_bits, [b"\1", b"\0", b"\0"] + [None] * 6)
        self.assertEqual(list(result.has_bool), [0, 0, 0, 0, 0, 1, 0, 1, 1])
        self.assertEqual(list(result.flat_number), [0, 0, 0, 1, 1, 0, 0, 0, 0])
        self.assertEqual(list(result.multiple), [0] * 8 + [1])
        self.assertEqual(packets.load_fields([batch], {}, build="unknown").typed[:3], [1, False, 0])
        without_checksum = batch.select([name for name in batch.schema.names if name != "compatible_checksum"])
        self.assertEqual(packets.load_fields([without_checksum], {}, build=build).typed[:3], [1, False, 0])

    def test_v2_preserves_newly_measured_properties_only_on_their_declarations(self):
        speed = field("SpeedUnit", value=1, group="/Script/ShooterGame.SplineMovementComponent",
                      handle=6, checksum=1264531017, bits=(b"\1", 2))
        vote = field("CurrentState", value=2, group="/Game/Voting/DrawVote/Vote_Draw_Round1.Vote_Draw_Round1_C",
                     handle=15, checksum=299573704, bits=(b"\2", 3))
        timer = field("DownedTimerState", value=0, group="/Script/ShooterGame.DownedComponent",
                      handle=2, checksum=3603434984, bits=(b"\0", 2))
        state = field("MatchTimeoutState", value=1, group="/Game/GameModes/Bomb/BombGameState.BombGameState_C",
                      handle=73, checksum=1899373293, bits=(b"\1", 3))
        data = release_fields("13.02", speed, vote, timer, state, dict(speed, compatible_checksum=1),
                              dict(vote, group_path="/Other"), dict(timer, raw_bits=None), dict(state, handle=74),
                              dict(speed, value_bool=True))
        self.assertEqual(data.typed, [None] * 4 + [1, 2, 0, 1, 1])
        self.assertEqual(data.raw_bits, [b"\1", b"\2", b"\0", b"\1"] + [None] * 5)
        self.assertEqual(list(data.flat_number), [0] * 4 + [1] * 4 + [0])
        self.assertEqual(release_fields("13.04", state, dict(state, handle=74)).typed, [1, None])
        self.assertEqual(release_fields("13.08", speed, vote, timer, state).typed, [1, 2, 0, 1])
        for invalid in (dict(speed, value_i64=0), dict(speed, bit_count=3), dict(speed, raw_bits=b"\x81"),
                        dict(timer, value_i64=3, raw_bits=b"\3"), dict(state, value_i64=None, value_bool=True)):
            with self.subTest(name=invalid["field_name"]), self.assertRaises(InputError):
                release_fields("13.02", invalid)

    def test_v2_checks_the_early_equipment_slot_and_timer_bits(self):
        group = "/Game/Characters/States/Contexts/EquipRequestTransitionContext.EquipRequestTransitionContext_C"
        slot = field("TargetSlot", group=group, handle=1, checksum=1595458491, value=12, bits=(b"\x0c", 8))
        self.assertEqual(release_fields("11.06", slot, dict(slot, handle=2)).typed, [None, 12])
        self.assertEqual(release_fields("12.00", slot, dict(slot, handle=2)).typed, [12, None])
        rift = "/Game/Characters/Rift/Global/Comp_Rift_X_RiftTracker.Comp_Rift_X_RiftTracker_C_ClassNetCache"
        timer = field("MultiCastStartTimer.NewRefeshTime", group=rift, handle=1, checksum=3019889415,
                      value=53.125, bits=packed("d", 53.125))
        self.assertEqual(release_fields("13.11", timer).raw_bits, [timer["raw_bits"]])
        with self.assertRaises(InputError):
            release_fields("13.11", dict(timer, value_f64=53.126))

    def test_v2_distinguishes_temporary_death_and_downed_regional_damage(self):
        temporary = field("MulticastReceivePlayerTemporaryDeathEvent_Point.RegionalDamage",
                          group="/Game/GameModes/Bomb/BombGameState.BombGameState_C_ClassNetCache",
                          handle=22, checksum=603356211, value=1, bits=(b"\1", 8))
        downed = field("MulticastReceivePlayerDownedEvent_Point.RegionalDamage",
                       group="/Script/ShooterGame.LifeStateEventsComponent_ClassNetCache",
                       handle=21, checksum=603356211, value=1, bits=(b"\1", 8))
        data = release_fields("13.10", temporary, downed)
        self.assertEqual(data.typed, [None, 1])
        self.assertEqual(data.raw_bits, [b"\1", None])
        self.assertEqual(payloads.rpc_events(data, [0], None, Tally())[2]["RegionalDamage"],
                         {"BitCount": 8, "Data": "AQ=="})
        self.assertEqual(payloads.rpc_events(data, [1], None, Tally())[2]["RegionalDamage"], 1)

    def test_v2_checks_handle_only_modifier_companions(self):
        ghost = "/Game/GameModes/Modifiers/GhostInputModifier.GhostInputModifier_C_ClassNetCache"
        change = "/Game/GameModes/Modifiers/CharacterChangeModifier.CharacterChangeModifier_C_ClassNetCache"
        caller = field("ClientNotifyValueChanged._h0", group=ghost, value=4, bits=ref(4))
        flag = field("ClientNotifyValueChanged._h1", group=ghost, value=False, bits=(b"\0", 1))
        table = "/Game/Characters/Test/StringTable_Test.StringTable_Test"
        key = "K" * (67 - len(table))
        bits = Window().put(0, 32).put(11, 8).raw(*label(table)).put(len(key) + 1, 32).raw(key.encode() + b"\0").done()
        tree = dict(flags=0, history=11, kind="string_table", table=dict(name=table, number=0), key=key)
        text = field("ClientNotifyValueChanged._h1", group=change, value=json.dumps(tree), bits=bits)
        rows = [caller, flag, dict(caller, group_path=change), text]
        data = release_fields("13.01", *rows)
        self.assertEqual(data.typed, [None] * 4)
        self.assertEqual(list(data.has_bool), [0] * 4)
        self.assertEqual(data.raw_bits, [row["raw_bits"] for row in rows])
        self.assertEqual(release_fields("13.02", *rows).typed, [4, False, 4, text["value_str"]])
        for bad in (dict(caller, value_i64=6), dict(caller, value_i64=3, raw_bits=ref(3)[0]),
                    dict(flag, value_bool=True), dict(text, value_str=json.dumps(dict(tree, key="other")))):
            with self.subTest(name=bad["field_name"]), self.assertRaises(InputError):
                release_fields("13.01", bad)

    def test_v2_keeps_omitted_and_nested_wire_windows(self):
        armor = "/Game/Gear/HeavyArmorItem.HeavyArmorItem_C_ClassNetCache"
        stats = "/Script/ShooterGame.PlayerMatchStatsComponent"
        command = field("OnArmorBreak", value='{"method":"OnArmorBreak","body":"omitted","arguments":[]}',
                        group=armor, handle=0, bits=(b"\0\0", 9))
        nested = field("KillData[10].AssistingPlayers", value='{"capacity":0,"edits":[]}', group=stats,
                       handle=6, bits=(b"\0\0", 16))
        rows = [command, nested, dict(command, handle=1), dict(nested, field_name="Other[10].AssistingPlayers")]
        batch = pa.RecordBatch.from_pylist(rows, schema=schema("fields"))
        result = packets.load_fields([batch], {}, build="++Ares-Core+release-13.11")
        self.assertEqual(result.typed, [None, None, command["value_str"], nested["value_str"]])
        self.assertEqual(result.raw_bits, [b"\0\0", b"\0\0", None, None])

    def test_effect_duplicates_and_independent_slots(self):
        trial = delta((0, [(7, ref(1)), (8, packed("f", 9)), (7, ref(5))]),
                      (1, [(7, ref(1)), (8, packed("f", 2))]),
                      (2, [(7, ref(1)), (8, packed("f", 3))]))
        tally = Tally()
        values = shots._decode_effect_blob(shots.EffectBlob(*trial), shots._EFFECT_FLOATS, {}, tally)
        self.assertEqual(values, {"1": 3.0})
        self.assertEqual(tally["effect_framing_deviations"], 1)
        self.assertEqual(tally["effect_duplicate_tags"], 1)
        self.assertEqual(tally["effect_half_read_pairs"], 1)

    def test_each_prefix_of_a_complete_vector_is_bounded(self):
        data, n = tags(11, [(4, packed("ddd", 1, 2, 3))])
        for width in range(n):
            tally = Tally()
            slots = shots._decode_effect_elements(data, width, shots._EFFECT_VECTORS, tally)
            self.assertLessEqual(len(slots), 1)
            self.assertEqual(tally["effect_framing_deviations"], 1, width)

    def test_fractional_counts_are_invalid(self):
        floats = shots.EffectBlob(*tags(7, [(1, packed("f", 1.5))]))
        ctx = shots.ShotContext({1: "FiringState.NumProjectiles"})
        with self.assertRaises(InputError):
            shots.build_shot_event(ctx, 0, 0, 0, None, 0, {}, shots.EffectBlobs(floats), Tally())

    def test_cyclic_outer_is_bounded(self):
        chain = {2: 4, 4: 2}
        self.assertIsNone(shots._resolve_equippable(2, chain, {}, {}))
        self.assertEqual(shots._resolve_fire_mode(2, "AltFire", chain, {})[0], "alternate")
        self.assertEqual(shots._resolve_fire_mode(2, None, chain, {})[0], "unknown")
