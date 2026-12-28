"""Measured empty command shapes, invented actors, timelines and references."""
from collections import Counter
import json
import unittest

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase
import extract_recovered_rpcs as app
import rpc_signatures as sig
import state_rpc_signatures as routes
from test_recovered_rpcs import calls, command, current, fixture, read, unresolved
from wire_bits import WireError
from wire_fixtures import field_row, packed

BUILD = sig.PREFIX + "13.05"
SCRIPT = "/Script/ShooterGame."
CNC = "_ClassNetCache"
EQS = SCRIPT + "EQSStateComponent" + CNC
MACHINE = SCRIPT + "EquippableStateMachineComponent"
STATE = {MACHINE: {2: ("CurrentState", 4056670932)}}
LOOKUP = {EQS: {0: ("MulticastFailState", 2032300828), 1: ("MulticastSucceedState", 2088781761)}}
START = "StartTeleportAndCheckDestination_TeleportStart"
EXECUTE = "StartTeleportAndCheckDestination_TeleportExecute"
SHORT = "/Game/Characters/Wraith/S0/Ability_E/Ability_Wraith_E_ShortTeleport.Ability_Wraith_E_ShortTeleport_C"
PINE = "/Game/Characters/Pine/S0/Ability_4/Ability_Pine_4_UsableTP.Ability_Pine_4_UsableTP_C"
PRIMARY = "EquippableStateMachine"
TRIGGER = ("/Game/Characters/Global/Projectiles/Cosmetics/Comp_Projectile_CosmeticPlayEffectUntilTrigger."
           "Comp_Projectile_CosmeticPlayEffectUntilTrigger_C_ClassNetCache")
TRIGGER_FN = "Multicast Event Triggered"


class EmptyBodyTests(unittest.TestCase):
    def test_fail_and_succeed_have_different_width_under_the_same_bound(self):
        for h, bits in ((0, 3), (1, 2)):
            result = read(EXECUTE, command(h, bits), LOOKUP, {EQS: {5}}, build=BUILD)
            self.assertEqual(result["function"], ("MulticastFailState", "MulticastSucceedState")[h])
            self.assertEqual((result["body_bit_offset"], result["body_bit_count"]), (8 + bits, 0))
            for bad in (command(h, 5 - bits), command(h, bits).write(0, 1), command(2, 2)):
                with self.assertRaises(WireError):
                    read(EXECUTE, bad, LOOKUP, build=BUILD)
            with self.assertRaises(WireError):
                read(EXECUTE, command(h, bits), LOOKUP, {EQS: {6}}, build=BUILD)
        for leaf, build in [(START, BUILD), (EXECUTE, sig.PREFIX + "13.01")]:
            with self.assertRaises(WireError):
                read(leaf, command(0, 3), LOOKUP, build=build)

    def test_identical_function_checksum_requires_the_right_group_and_handle(self):
        for leaf, branch, actor, path, h, width in [
            ("Reclaim_WaitForReclaimStartState", "13.05", routes.TURRET,
             SCRIPT + "RespondToEventStateComponent", 0, 1),
            ("Reclaim_ChannelReclaimState", "13.05", routes.TURRET, SCRIPT + "TimedStateComponent", 2, 2),
            ("BendingState", "13.01", routes.MAGE,
             "/Game/Characters/States/ProjectileBending_StateComponent.ProjectileBending_StateComponent_C", 1, 1),
        ]:
            name = "MulticastForceRespondToActorEvent"
            decl = {path + CNC: {h: (name, 1420153908)}}
            result = read(leaf, command(h, width), decl, build=sig.PREFIX + branch)
            self.assertEqual(result["declaration_group"], path + CNC)
            self.assertEqual(result["function"], name)
            self.assertEqual(routes.require_actor(leaf, branch, actor, h).name, name)
            with self.assertRaises(WireError):
                read(leaf, command(h, width), {"Other" + CNC: decl[path + CNC]}, build=sig.PREFIX + branch)

    def test_all_measured_combinations_have_one_layout_and_exact_envelope(self):
        coverage = Counter()
        for leaf, profiles in routes.PROFILES.items():
            for entry in profiles:
                cmd = entry.command
                paths = cmd.path + CNC
                fields = {paths: {cmd.handle: (cmd.name, cmd.checksum)}}
                # Measured widths depend on the handle as well as the slot count.
                width = {(1, 0): 1, (2, 0): 1, (2, 1): 1, (3, 2): 2, (4, 0): 2,
                         (5, 0): 3, (5, 1): 2}[cmd.slots, cmd.handle]
                envelope = command(cmd.handle, width)
                for build in entry.builds:
                    self.assertEqual(routes.require_actor(leaf, build, entry.actor, cmd.handle), cmd)
                    call = read(leaf, envelope, fields, build=sig.PREFIX + build)
                    self.assertEqual((call["function"], call["slots"], call["body_bit_count"]),
                                     (cmd.name, cmd.slots, 0))
                    with self.assertRaises(WireError):
                        routes.require_actor(leaf, build, "Other." + entry.actor.rsplit(".", 1)[-1], cmd.handle)
                    coverage[leaf, build, entry.actor, cmd.handle] += 1
        self.assertEqual((len(routes.PROFILES), len(coverage), set(coverage.values())), (38, 528, {1}))


def actor(class_path, guid=22, channel=26, **kwargs):
    return {**dict(actor_net_guid=guid, class_path=class_path, event="open",
                   time_ms=600, packet_id=101, channel_index=channel), **kwargs}


def state(ref, *, machine=48, time=920, packet=221, **kw):
    data = packed(ref)
    return current(object_net_guid=machine, time_ms=time, packet_id=packet,
                   raw_bits=data, bit_count=len(data) * 8, value_i64=ref, **kw)


def no_payload(group, name, h, obj=None, packet=231):
    return field_row(group_path=group, field_name=name, handle=h, actor_net_guid=22,
                     object_net_guid=obj, channel_index=26, time_ms=940, packet_id=packet, bit_count=0)


def run(root, rows, actors, registry, declarations, slots, build=BUILD):
    src = fixture(root, rows, declarations=declarations)
    manifest = src / "manifest.json"
    value = json.loads(manifest.read_text(encoding="utf-8"))
    value["replay_build"] = build
    manifest.write_text(json.dumps(value), encoding="utf-8")
    for name, items in [
        ("actors", actors),
        ("net_guids", [dict(net_guid=i, path=p, outer_net_guid=owner)
                       for i, (p, owner) in registry.items()]),
        ("checkpoint_export_groups", [dict(group_path=path, declared_slots=n) for path, n in slots.items()]),
    ]:
        pq.write_table(pa.Table.from_pylist(items), src / f"{name}.parquet")
    dest = root / "events"
    receipt = app.extract(src, dest)
    result = calls(dest)
    assert receipt["counts"]["windows"] == len(result)
    assert receipt["counts"]["rejected"] == sum(x["call"] is None for x in result)
    return result


class TransitionTests(TempDirTestCase):
    def teleport(self, *, source=EXECUTE, cls=SHORT, handle=1, edit=None, events=None,
                 machine=PRIMARY, build=BUILD, outer=22):
        registry = {40: (source, outer), 48: (machine, 22), 56: ("UnequipState", 22), 68: (START, 22)}
        data = [state(40), unresolved(source, command(handle, 2 if handle else 3)),
                state(56, time=948, packet=232)]
        if edit:
            edit(data)
        result, = run(self.tmp(), data, events if events is not None else [actor(cls)], registry,
                      {**STATE, **LOOKUP}, {EQS: 5}, build)
        self.assertEqual(result["raw_bits_hex"], data[1]["raw_bits"].hex())
        return result

    def test_prior_and_later_observations_keep_their_own_coordinates(self):
        z = self.teleport(handle=0)
        self.assertEqual(z["status"], "decoded")
        self.assertEqual(z["call"]["function"], "MulticastFailState")
        self.assertIsNone(z["state_observation"])
        proof = z["evidence"]
        self.assertEqual(proof["open"]["physical_row_ordinal"], 0)
        machine = proof["machine"]
        self.assertEqual(machine["relation"], "prior_target")
        self.assertEqual(machine["path"], PRIMARY)
        self.assertEqual((machine["before"]["physical_row_ordinal"], machine["before"]["state_net_guid"]),
                         (0, 40))
        self.assertEqual((machine["after"]["physical_row_ordinal"], machine["after"]["offset_ms"]), (2, 8))
        self.assertEqual(machine["after"]["state_path"], "UnequipState")

    def test_later_state_is_accepted_only_with_a_matching_target_and_clock(self):
        def edit(rows):
            rows[0] = state(0)
            rows[-1] = state(40, time=948, packet=232)

        z = self.teleport(source=START, edit=edit)
        self.assertEqual(z["evidence"]["machine"]["relation"], "following_target")
        self.assertIsNone(z["evidence"]["machine"]["before"]["state_path"])
        for change in [dict(time_ms=957), dict(packet_id=229), dict(time_ms=939), dict(value_i64=56),
                       dict(raw_bits=packed(56), value_i64=56),
                       dict(channel_index=104), dict(raw_bits=packed(40, 0), bit_count=16),
                       dict(compatible_checksum=None)]:
            def bad(rows):
                edit(rows)
                rows[-1].update(change)

            self.assertIsNone(self.teleport(source=START, edit=bad)["call"])

    def test_actor_lifetime_machine_and_observed_branch_are_mandatory(self):
        self.assertEqual(self.teleport(cls=PINE)["status"], "decoded")
        for opts in (dict(cls=PINE, handle=0), dict(cls="Lookalike.Ability_Wraith_E_ShortTeleport_C"),
                     dict(outer=24), dict(machine="OtherStateMachine"),
                     dict(events=[actor(SHORT, channel=16)]), dict(events=[actor(SHORT, packet_id=231)]),
                     dict(events=[actor(SHORT), actor(SHORT)]),
                     dict(events=[actor(SHORT), actor(SHORT, event="close", time_ms=930, packet_id=227)]),
                     dict(edit=lambda rows: rows.__setitem__(0, state(68))),
                     dict(build=sig.PREFIX + "13.00")):
            z = self.teleport(**opts)
            self.assertIsNone(z["call"])
            self.assertNotEqual(z["status"], "decoded")

    def test_no_target_is_distinct_from_direct_response_and_keeps_both_states(self):
        leaf = "WaitForReactivate"
        component = SCRIPT + "RespondToEventStateComponent" + CNC
        cls = "/Game/Characters/Stealth/S0/Ability_E/Ability_Stealth_E_Teleport.Ability_Stealth_E_Teleport_C"
        reg = {40: (leaf, 22), 48: (PRIMARY, 22), 56: ("UnequipState", 22),
               58: ("InactiveState", 22), 60: ("Other", 22), 62: ("InactiveState", 24)}
        decl = {**STATE, component: {0: ("MulticastForceRespondToActorEvent", 1420153908)}}

        def records(before=56, after=58, delay=0, change=None):
            rows = [state(before), unresolved(leaf, command(0, 1))]
            if after is not None:
                rows.append(state(after, time=940 + delay, packet=232))
            if change:
                change(rows)
            z, = run(self.tmp(), rows, [actor(cls)], reg, decl, {component: 1})
            return z

        for after in (58, 0):
            proof = records(after=after)["evidence"]["machine"]
            self.assertEqual(proof["relation"], "neighboring_states")
            self.assertEqual(proof["before"]["state_path"], "UnequipState")
            self.assertEqual(proof["after"]["state_net_guid"], after)
        self.assertEqual(records(before=40, delay=8)["evidence"]["machine"]["relation"], "prior_target")
        for opts in (dict(before=60), dict(after=60), dict(after=62), dict(after=40), dict(after=None),
                     dict(delay=1), dict(change=lambda r: r[0].update(group_path="Other")),
                     dict(change=lambda r: r[0].update(handle=1)),
                     dict(change=lambda r: r[2].update(object_net_guid=0))):
            self.assertIsNone(records(**opts)["call"], opts)

    def test_machine_state_allows_only_a_single_reference_projection(self):
        for edit in (dict(value_bool=False), dict(value_str=""), dict(value_f64=40.)):
            with self.subTest(edit=edit):
                evidence = self.teleport(edit=lambda rows: rows[0].update(edit))
                self.assertIsNone(evidence["call"])

    def test_a_bad_channel_type_in_an_open_cannot_supply_state_evidence(self):
        result = self.teleport(events=[actor(SHORT, channel=26.)])
        self.assertIsNone(result["call"])

    def test_lifetime_boundaries_apply_to_evidence_as_well_as_the_call(self):
        end = actor(SHORT, event="close", time_ms=954, packet_id=233)
        self.assertIsNotNone(self.teleport(events=[actor(SHORT), end])["call"])
        for events in ([actor(SHORT, time_ms=921)], [actor(SHORT, packet_id=222)],
                       [actor(SHORT), {**end, "packet_id": 231}], [actor(SHORT), {**end, "time_ms": 947}],
                       [actor(SHORT), {**end, "event": "open"}],
                       [actor(SHORT), {**end, "channel_index": 5}], [actor(SHORT), end, end]):
            self.assertIsNone(self.teleport(events=events)["call"], events)

    def test_require_a_known_peer_even_if_chronological_order_looks_correct(self):
        for prior in (state(40, time=941), state(40, packet=231), state(56), state(41), state(66)):
            out = self.teleport(edit=lambda rows: rows.__setitem__(0, prior))
            self.assertIsNone(out["call"])
        self.assertIsNone(self.teleport(edit=lambda rows: rows[-1].update(raw_bits=packed(55)))["call"])

    def test_sibling_reset_keeps_a_distinct_machine(self):
        leaf = "ReclaimStateMachine"
        path = MACHINE + CNC
        decl = {**STATE, path: {0: ("ClientResetStateMachine", 248682106)}}
        reg = {40: (leaf, 22), 48: (PRIMARY, 22), 56: ("InactiveState", 22)}
        for before, after, label in [(0, 56, "sibling_write"), (56, None, "sibling_prior"),
                                     (0, None, None), (56, 0, None)]:
            rows = [state(before), unresolved(leaf, command(0, 1))]
            if after is not None:
                rows.append(state(after, time=940, packet=232))
            result, = run(self.tmp(), rows, [actor(routes.BOT)], reg, decl, {path: 1}, sig.PREFIX + "12.09")
            if label is None:
                self.assertIsNone(result["call"])
            else:
                proof = result["evidence"]["machine"]
                self.assertEqual(proof["relation"], label)
                self.assertEqual(proof["object_net_guid"], 48)
                self.assertIsNone(result["state_observation"])


class ActorEvidenceTests(TempDirTestCase):
    def test_three_distinct_cover_actors_send_same_tick_commands(self):
        names = routes.COVERS
        path = ("/Game/Characters/Sequoia/S0/Ability_X/GameObject_Sequoia_X_ArenaCover."
                "GameObject_Sequoia_X_ArenaCover_C_ClassNetCache")
        declarations = {path: {0: ("MulticastBeginIntroSequence", 3070223943)}}
        registry = {12: ("Dummy", 20)}

        def exercise(edit=None):
            rows = []
            actors = []
            for i, name in enumerate(names):
                if i:
                    rows.append(field_row(time_ms=940, group_path="Filler"))
                rows.append(unresolved(name, command(0, 1), None, actor_net_guid=22 + 2 * i,
                                       channel_index=26 + i, packet_id=230 + 2 * i))
                actors.append(actor(name, 22 + 2 * i, 26 + i))
            if edit:
                edit(rows)
            return run(self.tmp(), rows, actors, registry, declarations, {path: 1})

        valid = exercise()
        self.assertEqual([z["evidence"]["cover_rows"] for z in valid], [[0, 2, 4]] * 3)
        self.assertEqual({z["call"]["function"] for z in valid}, {"MulticastBeginIntroSequence"})
        for edit in (lambda r: r.pop(), lambda r: r[2].update(object_net_guid=22),
                     lambda r: r[2].update(raw_bits=bytes([0, 1])), lambda r: r.pop(1),
                     lambda r: r[2].update(actor_net_guid=22), lambda r: r[2].update(packet_id=230),
                     lambda r: r[2].update(time_ms=950), lambda r: r[2].update(channel_index=90)):
            with self.subTest(edit=edit):
                self.assertTrue(all(x["call"] is None for x in exercise(edit)))

    def test_projectile_marker_needs_a_named_sibling_on_the_same_actor(self):
        cls = ("/Game/Characters/Paprika/S0/Ability_X/Projectile_Paprika_X_FullBendPop."
               "Projectile_Paprika_X_FullBendPop_C")
        registry = {40: (routes.MARKER, 22), 42: (routes.COSMETIC, 22)}
        data = [no_payload(TRIGGER, TRIGGER_FN, 0, 42, 229), unresolved(routes.MARKER, command(0, 1))]

        def exercise(sibling, reg=registry):
            result, = run(self.tmp(), [sibling, data[1]], [actor(cls)], reg,
                          {TRIGGER: {0: (TRIGGER_FN, 295469988)}}, {TRIGGER: 1}, sig.PREFIX + "13.11")
            return result

        valid = exercise(data[0])
        self.assertEqual(valid["call"]["function"], TRIGGER_FN)
        self.assertEqual(valid["evidence"]["trigger_row"], 0)
        for change in (dict(time_ms=939), dict(handle=1), dict(bit_count=1), dict(object_net_guid=40),
                       dict(packet_id=231), dict(channel_index=56), dict(group_path="Lookalike" + CNC),
                       dict(actor_net_guid=66), dict(raw_bits=bytes([0]))):
            self.assertIsNone(exercise({**data[0], **change})["call"])
        self.assertIsNone(exercise(data[0], {**registry, 42: (routes.COSMETIC, 24)})["call"])

    def test_sound_loop_has_a_later_trigger_on_a_distinct_component(self):
        cls = ("/Game/Characters/Pine/S0/Ability_Q/Projectile_Pine_Q_TrapGrenade."
               "Projectile_Pine_Q_TrapGrenade_C")
        leaf = "Comp_Projectile_CosmeticPlayEffectUntilTriggerSoundLoop"
        peer = no_payload(TRIGGER, TRIGGER_FN, 0, 42, 232)
        registry = {40: (leaf, 22), 42: (routes.COSMETIC + "1", 22)}

        def exercise(extra=5, change=None, events=None):
            rows = [unresolved(leaf, command(0, 1)), *[field_row() for _ in range(extra)],
                    {**peer, **(change or {})}]
            z, = run(self.tmp(), rows, events or [actor(cls)], registry,
                     {TRIGGER: {0: (TRIGGER_FN, 295469988)}}, {TRIGGER: 1})
            return z

        self.assertEqual(exercise()["evidence"]["trigger_row"], 6)
        self.assertIsNone(exercise(4)["call"])
        self.assertIsNone(exercise(6)["call"])
        for change in (dict(packet_id=231), dict(time_ms=941), dict(compatible_checksum=0),
                       dict(field_name="MulticastStartPostRedirectCosmeticTrail"),
                       dict(object_net_guid=40), dict(actor_net_guid=40), dict(field_name="Other")):
            self.assertIsNone(exercise(change=change)["call"])
        self.assertIsNone(exercise(events=[actor(cls), actor(cls, event="close", packet_id=231,
                                                           time_ms=940)])["call"])

    def test_redirect_has_two_shapes_and_an_adjacent_pair(self):
        cls = ("/Game/Characters/Paprika/S0/Ability_E/Projectile_Paprika_E_RedirectPull."
               "Projectile_Paprika_E_RedirectPull_C")
        registry = {40: (routes.PRE, 22), 42: (routes.POST, 22)}
        name = "MulticastStartPostRedirectCosmeticTrail"
        decl = {TRIGGER: {0: (TRIGGER_FN, 295469988)}, cls + CNC: {2: (name, 31225981)}}

        def exercise(edit=None):
            rows = [unresolved(routes.PRE, command(0, 1)), no_payload(cls + CNC, name, 2),
                    unresolved(routes.POST, command(0, 1), 42, time_ms=962, packet_id=240),
                    unresolved(routes.PRE, command(0, 1), time_ms=962, packet_id=241)]
            if edit:
                edit(rows)
            return run(self.tmp(), rows, [actor(cls)], registry, decl, {TRIGGER: 1, cls + CNC: 9},
                       sig.PREFIX + "13.11")

        z = exercise()
        self.assertEqual([r["evidence"]["redirect_row"] for r in z], [1, 3, 2])
        for change in (dict(handle=3), dict(object_net_guid=40), dict(bit_count=1), dict(time_ms=941)):
            bad, *ok = exercise(lambda x: x[1].update(change))
            self.assertIsNone(bad["call"])
            self.assertEqual(sum(bool(r["call"]) for r in ok), 2)
        for change in (dict(packet_id=242), dict(raw_bits=bytes([1, 0])), dict(object_net_guid=42),
                       dict(group_path=routes.POST)):
            first, *invalid = exercise(lambda x: x[3].update(change))
            self.assertTrue(first["call"])
            self.assertTrue(all(r["call"] is None for r in invalid))

    def test_chunk_initialization_is_separate_from_the_countdown(self):
        cls = routes.WAVE
        path = "/Game/GameModes/HURM/OrbSpawners/CountdownState.CountdownState_C" + CNC
        member = cls + ":MulticastInitialize"
        leaf = "PreSlowIntroState"
        init = field_row(actor_net_guid=22, channel_index=26, packet_id=102, time_ms=600,
                         group_path=cls + CNC, field_name="MulticastInitialize.Num Chunks",
                         handle=0, compatible_checksum=3080839618, bit_count=32, raw_bits=(5).to_bytes(4, "little"),
                         value_i64=5)
        decl = {cls + CNC: {0: ("MulticastInitialize", 3928731764)}, member: {2: ("Num Chunks", 3080839618)},
                path: {0: ("OnPreviewTimeStarted", 386920475)}}

        def exercise(leading):
            result, = run(self.tmp(), [*leading, unresolved(leaf, command(0, 1))], [actor(cls)], {40: (leaf, 22)},
                          decl, {path: 1, cls + CNC: 3, member: 9})
            return result

        z = exercise([init])
        self.assertEqual(z["call"]["function"], "OnPreviewTimeStarted")
        self.assertEqual(z["evidence"]["initialization"]["count"], 5)
        for invalid in ([], [init, init], [{**init, "value_i64": 4}], [{**init, "packet_id": 231}],
                        [{**init, "compatible_checksum": 4}], [{**init, "handle": 1}],
                        [{**init, "object_net_guid": 4}], [{**init, "bit_count": 31}]):
            self.assertIsNone(exercise(invalid)["call"])


if __name__ == "__main__":
    unittest.main()
