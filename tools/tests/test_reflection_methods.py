"""Original call boundaries, slot changes and declaration-driven argument layouts."""
import unittest

import support
import reflection_methods as rpc
from reflection_schema import BUILDS, measured
from replication_schema import Declarations
from test_reflection_arrays import CURRENT, EARLY
from test_reflection_properties import payload
from wire_bits import WireError
from wire_fixtures import BitWriter, array, field_row


def pick(name, body="parameters", build=CURRENT):
    return next(m for layouts in rpc._methods().values() for m in layouts
                if m.name == name and m.body == body and measured(m.coverage, build, False))


def frame(rows, handles):
    w = BitWriter().write(0, 1)
    for row, h in zip(rows, handles, strict=True):
        w.packed(h + 1).packed(row["bit_count"]).raw(row["raw_bits"], row["bit_count"])
    return w.packed(0)


def argument_value(kind):
    if kind == "array":
        return array([])
    if kind in ("i64", "rotation"):
        return (bytes(8), 64) if kind == "i64" else (b"\0", 3)
    return payload("code" + kind[4:] if kind.startswith("enum") else kind)


def fixture(method, build=CURRENT):
    m = method
    declarations = Declarations({m.receiver: {m.handle: (m.name, m.checksum)}}, {m.receiver: m.slots})
    first = field_row(time_ms=1, packet_id=2, channel_index=3, actor_net_guid=4,
                      object_net_guid=6 if m.component else None, handle=m.handle,
                      group_path=m.receiver, field_name=m.name)
    if m.parameters is None:
        if m.body == "zero":
            return declarations, [dict(first, bit_count=0)], BitWriter()
        return declarations, [dict(first, raw_bits=bytes(2), bit_count=9)], BitWriter().write(0, 9)
    group = m.parameters
    declarations.slots[group.path] = group.slots
    declarations.members[group.path] = {}
    handle_only = build == rpc.RELEASE_PREFIX + "13.01" and m.receiver in (rpc._GHOST, rpc._CHANGE)
    if handle_only:
        for path in (rpc._BOOL, rpc._INPUT):
            declarations.members[path] = {0: ("CallingPlayer", 1044773357), 1: ("NewValue", 2686166430)}
            declarations.slots[path] = 3
    source = []
    for h in m.handles:
        (name, crc, kind, _), = [arg for arg in rpc._parameters()[group, h] if measured(arg[3], build, False)]
        declarations.members[group.path][h] = name, crc
        raw, width = argument_value(kind)
        if name == "AttributeName":
            raw, width = b"\x05\0\0\0Test\0", 72
        if name == "AttributeOwner":
            raw, width = b"\x06", 8
        source.append(dict(first, field_name=m.name + "." + name, compatible_checksum=crc,
                           raw_bits=raw, bit_count=width))
        if handle_only:
            if h == 0:
                raw, width = BitWriter().packed(8).to_bytes()
            if name == "SelectedDisplayName":
                raw, width = (BitWriter().write(0, 32).write(11, 8).write(0, 1)
                              .write(6, 32).raw(b"Table\0", 48).write(0, 32)
                              .write(63, 32).raw(b"K" * 62 + b"\0", 504).to_bytes())
            source[-1].update(field_name=f"{m.name}._h{h}", compatible_checksum=None, raw_bits=raw, bit_count=width)
    return declarations, source, frame(source, m.handles)


def read(declarations, source, raw, build=CURRENT):
    registry = {}
    if source and source[0]["group_path"] in (rpc._GHOST, rpc._CHANGE):
        name = "GhostInputModifier" if source[0]["group_path"] == rpc._GHOST else "CharacterChangeModifier"
        registry[6] = name, 4
    return rpc.method_call(build, declarations, source, *raw.to_bytes(), saved=False, registry=registry)


class MethodLayouts(unittest.TestCase):
    def test_notifications_preserve_omissions_and_distinct_equipment_references(self):
        variants = set()
        for choices in rpc._methods().values():
            for m in choices:
                if not m.name.startswith(("MulticastReceivePlayerTemporaryDeathEvent_",
                                          "MulticastReceivePlayerDownedEvent_")):
                    continue
                build = BUILDS[m.coverage.index("M")]
                decl, source, raw = fixture(m, build)
                result = read(decl, source, raw, build)
                notice = result.life_notification()
                self.assertIsNone(result.voice_line())
                variants.add((notice.participants.kind, notice.changes is not None))
                self.assertEqual(notice.point is not None, m.name.endswith("_Point"))
                self.assertEqual(notice.changes, result.array_named("LifeChangeEvents"))
                self.assertEqual(notice.participants.kind == "characters",
                                 result.unique_argument("DownedCharacter") is not None)
                self.assertEqual(notice.equippable, result.scalar(9))
                refs = result.named("EquippableUsed")
                if len(refs) == 2:
                    self.assertIsNone(result.unique_argument("EquippableUsed"))
                    second = refs[1]
                    index = second.row_index
                    source[index] = dict(source[index], raw_bits=b"\x10", bit_count=8)
                    changed = read(decl, source, frame(source, m.handles), build).life_notification()
                    self.assertEqual((changed.equippable, changed.second_equippable), (0, 8))
                    source[index]["compatible_checksum"] = refs[0].checksum
                    with self.assertRaises(WireError):
                        read(decl, source, frame(source, m.handles), build)
                else:
                    self.assertIsNone(notice.second_equippable)
        self.assertEqual(variants, {("players", False), ("players", True), ("characters", True)})

    def test_complete_voice_and_cleanup_requests_preserve_argument_spellings(self):
        variants = set()
        for choices in rpc._methods().values():
            for m in choices:
                if not m.name.startswith("TriggerVOLine"):
                    continue
                build = BUILDS[m.coverage.index("M")]
                call = read(*fixture(m, build), build)
                line = call.voice_line()
                self.assertIsNone(call.life_notification())
                self.assertIsNone(call.force_cleanup())
                team = line.request == "team"
                self.assertEqual(team, m.name.endswith("Team"))
                self.assertEqual(line.to_enemies is None, team)
                self.assertEqual(line.switches, call.array_named("AKSwitchArray" if team else "AkSwitchArray"))
                self.assertEqual(line.must_be_in_range_to_start, call.scalar_named(
                    "MustBeInRangeToStart" if team else "Must Be in Range to Start"))
                variants.add((team, line.switches is not None))
        self.assertEqual(len(variants), 4)
        call = read(*fixture(pick("NetMulticastEnforceEndOfLifeCleanup")))
        self.assertEqual(call.force_cleanup().delta.edits, ())
        self.assertIsNone(call.voice_line())

    def test_effect_pose_identity_and_optional_clock_layouts(self):
        seen = set()
        for m in (m for choices in rpc._methods().values() for m in choices):
            if "ContinuousEffect" not in m.name and "OneShotEffect" not in m.name:
                continue
            for build in (EARLY, CURRENT, BUILDS[m.coverage.index("M")]):
                if not measured(m.coverage, build, False):
                    continue
                result = read(*fixture(m, build), build)
                effect = result.effect()
                if effect is None:
                    continue
                seen.add(m.name)
                self.assertEqual(effect.method, m.name)
                self.assertEqual(effect.manager is not None, m.name.endswith("FromClient"))
                self.assertEqual(effect.timestamp is not None, m.name.startswith("ReplayRecord"))
                self.assertEqual(effect.pose is None, m.name == "MulticastUpdateContinuousEffect")
                self.assertEqual(effect.container is None, effect.pose is None)
                self.assertEqual(isinstance(effect.pose, rpc.EffectTransform), m.name.startswith("MulticastPlay"))
                self.assertEqual(effect.id is not None,
                                 m.name.startswith("Multicast") and "Continuous" in m.name)
                if effect.id:
                    self.assertEqual(effect.id.source_id, rpc.Name(11, None, None))
                    self.assertEqual(effect.id.effect_id, 0)
                    self.assertIs(effect.id.local, False)
                    self.assertIs(effect.id.transient, False)
                    before = result.unique_argument("SourceID").handle < result.unique_argument("EffectID").handle
                    self.assertEqual(before, build < rpc.RELEASE_PREFIX + "12.05")
                for arg, accessor in ((effect.objects, "effect_objects"), (effect.floats, "effect_floats"),
                                      (effect.vectors, "effect_vectors")):
                    if arg is not None:
                        self.assertEqual(getattr(arg, accessor)(), ())
                self.assertIsNone(result.bomb_event())
        self.assertEqual(len(seen), 9)

    def test_bomb_notifications_clicks_and_ambiguous_names(self):
        seen = set()
        for m in (m for choices in rpc._methods().values() for m in choices):
            if not (m.name.startswith("Bomb") and m.name.endswith("RPC")):
                continue
            build = BUILDS[m.coverage.index("M")]
            result = read(*fixture(m, build), build)
            event = result.bomb_event()
            self.assertEqual(event.method, m.name)
            self.assertEqual(event.site is not None, bool(result.named("PlantSite")))
            self.assertEqual(event.location is not None, m.name == "BombPlantedRPC")
            self.assertEqual(event.checkpoint is not None, m.name == "BombDefuseCheckpointReachedRPC")
            self.assertEqual(event.progress is not None, event.checkpoint is not None)
            self.assertEqual(event.role is None, event.participant is None)
            self.assertIsNone(result.effect())
            seen.add(m.name)
        self.assertEqual(len(seen), 13)
        self.assertIsNone(read(*fixture(pick("BombPlantCancelRPC", "omitted"))).bomb_event().site)
        self.assertEqual(read(*fixture(pick("BombPlantCancelRPC"))).bomb_event().site, 1)
        self.assertEqual(read(*fixture(pick("OrbPickedUpRPC"))).orb_pickup(), (0, 0))
        self.assertEqual(read(*fixture(pick("MulticastRespondToValidMapClick"))).map_locations(), ())
        self.assertEqual(read(*fixture(pick("MulticastRespondToValidSingleMapClick"))).map_locations(),
                         ((0.0, 0.0, 0.0),))
        grid = read(*fixture(pick("NetMulticastUpdateNodeGrid")))
        for key in ("X", "Y"):
            self.assertEqual(len(grid.named(key)), 2)
            self.assertIsNone(grid.unique_argument(key))
            self.assertIsNone(grid.scalar_named(key))
            self.assertIsNone(grid.array_named(key))

    def test_every_layout_and_argument_slot_is_unique_in_measured_releases(self):
        signatures = set()
        names = set()
        identities = set()
        count = templates = 0
        for choices in rpc._methods().values():
            for m in choices:
                names.add(m.name)
                identities.add((m.receiver, m.handle, m.name))
                count += 1
                self.assertEqual(tuple(sorted(set(m.handles))), m.handles)
                self.assertEqual(set(m.coverage) - {"-", "M"}, set())
                for i, c in enumerate(m.coverage):
                    if c == "M":
                        key = (i, m.receiver, m.handle, m.body, m.handles)
                        self.assertNotIn(key, signatures)
                        signatures.add(key)
                build = BUILDS[m.coverage.index("M")]
                decl, source, raw = fixture(m, build)
                if any(r["field_name"].endswith("*") for r in source):
                    templates += 1
                    with self.assertRaises(WireError):
                        read(decl, source, raw, build)
                    continue
                call = read(decl, source, raw, build)
                self.assertEqual(call.method, m)
                supplied = any(a.checksum in (1483554659, 3137896242) for a in call.arguments)
                self.assertEqual(call.damage_response(), 0 if supplied else None)
                self.assertEqual(call.payload_bits, len(raw))
                self.assertEqual(tuple(a.handle for a in call.arguments), m.handles)
                self.assertEqual(call.parameter_bits, sum(a.bit_count for a in call.arguments))
                for arg in call.arguments:
                    self.assertEqual(rpc.parameter_binding(build, m, arg.handle, saved=False),
                                     (arg.handle, arg.name, arg.checksum, arg.kind))
                self.assertIsNone(rpc.parameter_binding(build, m, 64, saved=False))
                self.assertIsNone(rpc.parameter_binding(build, m, 0, saved=True))
        self.assertEqual((len(names), len(rpc._methods()), len(identities), count), (291, 966, 1047, 2949))
        self.assertEqual(sum(map(len, rpc._parameters().values())), 764)
        self.assertGreater(templates, 0)

    def test_modifier_handles_preserve_omission_and_require_matching_live_base_groups(self):
        build = rpc.RELEASE_PREFIX + "13.01"
        for receiver in (rpc._GHOST, rpc._CHANGE):
            for m in rpc.method_bindings(build, receiver, 0, saved=False):
                decl, rows, raw = fixture(m, build)
                call = read(decl, rows, raw, build)
                self.assertTrue(call.argument_source.handle_only)
                self.assertEqual(bool(call.argument_source.agreeing), receiver == rpc._GHOST)
                change = call.modifier_change()
                self.assertEqual(change.calling_player, 8)
                if receiver == rpc._GHOST:
                    self.assertIs(change.new_value, False if 1 in m.handles else None)
                else:
                    self.assertEqual(change.selected_display_name["kind"], "string_table")
                    self.assertEqual(call.argument(1).bit_count, 689)
                self.assertTrue(all(row["compatible_checksum"] is None for row in rows))
                with self.assertRaises(WireError):
                    rpc.method_call(build, decl, rows, *raw.to_bytes(), saved=False)
                for first in (dict(rows[0], field_name="ClientNotifyValueChanged._h1"),
                              dict(rows[0], compatible_checksum=1044773357),
                              dict(rows[0], value_i64=8)):
                    with self.assertRaises(WireError):
                        read(decl, [first, *rows[1:]], raw, build)
                decl.members[rpc._BOOL][1] = ("Other", 2686166430)
                with self.assertRaises(WireError):
                    read(decl, rows, raw, build)
                decl.members[rpc._BOOL][1] = ("NewValue", 2686166430)
                decl.members["/Script/Other:ClientNotifyValueChanged"] = {}
                with self.assertRaises(WireError):
                    read(decl, rows, raw, build)

    def test_repeated_names_keep_their_own_handles_and_sparse_omissions(self):
        call = read(*fixture(pick("NetMulticastUpdateNodeGrid")))
        self.assertEqual([a.handle for a in call.named("X")], [0, 2])
        self.assertEqual([a.handle for a in call.named("Y")], [1, 3])
        self.assertEqual(call.argument(0).row_index, 0)
        self.assertIsNone(call.argument(14))
        self.assertIsNone(call.argument(False))
        grid = call.node_grid()
        self.assertEqual(grid.min, (0, 0))
        self.assertEqual(grid.max, (0, 0))
        self.assertEqual(grid.nodes, call.array(7))
        self.assertIsNone(call.scalar(7))

    def test_domain_views_preserve_explicit_zero_and_omitted_values(self):
        def example(name, body="parameters"):
            return read(*fixture(pick(name, body)))

        placement = example("MulticastAddTunnelPoint").placement()
        self.assertEqual(placement.rotation_xyz, (0., 0., 0.))
        self.assertIsNone(placement.projectile)
        reset = "ClientResetRemoteMovementPrediction"
        self.assertIsNone(example(reset, "omitted").prediction_reset().is_possess)
        self.assertIs(example(reset).prediction_reset().is_possess, False)
        self.assertEqual(example("MulticastItemPickedUp").item_pickup().item, 0)
        self.assertEqual(example("MulticastEnterPlayspace").playspace(), (0, 0, False, False))
        self.assertEqual(example("MulticastNotifyKilledEnemy").kill_notice().killed_character, 0)
        self.assertEqual(example("ClientGamePhaseBegin").phase_code(), 1)
        self.assertIsNone(example("NetMulticastMakeGunRequest").gun_request().fulfilling_player)
        self.assertEqual(example("NetMulticastFulfillGunRequest").gun_request().fulfilling_player, 0)
        self.assertIsInstance(example("NetMulticastApplyForceModule").force_module(), rpc.ApplyForce)
        self.assertIsInstance(example("NetMulticastRemoveForceModule").force_module(), rpc.RemoveForce)

    def test_attribute_requires_both_copies_of_name_and_owner(self):
        m = pick("Multicast_OnInPerilAttributeChanged")
        decl, source, raw = fixture(m)
        change = read(decl, source, raw).in_peril()
        self.assertEqual((change.name, change.owner), ("Test", 3))
        self.assertNotEqual(change.old is None, change.new is None)
        source[3]["raw_bits"] = b"\x0a"
        self.assertIsNone(read(decl, source, frame(source, m.handles)).in_peril())

    def test_distinct_marker_layouts_have_no_projected_parameters(self):
        for name, body, bits in [
            ("MulticastOnItemMovedToPersistentData", "zero", 0),
            ("ClientResetRemoteMovementPrediction", "omitted", 9),
        ]:
            decl, src, raw = fixture(pick(name, body))
            call = read(decl, src, raw)
            self.assertEqual(call.method.body, body)
            self.assertEqual((call.payload_bits, call.parameter_bits, call.arguments), (bits, 0, ()))
            for changes in [dict(value_i64=0), dict(bit_count=False), dict(compatible_checksum=0),
                            dict(raw_bits=b""), dict(field_name="Unknown")]:
                with self.assertRaises(WireError):
                    read(decl, [dict(src[0], **changes)], raw)

    def test_parameter_boundaries_are_checked_against_the_original_bits(self):
        m = pick("MulticastAddTunnelPoint")
        decl, src, raw = fixture(m)
        call = read(decl, src, raw)
        self.assertEqual((call.parameter_bits, call.payload_bits), (576, 657))
        self.assertEqual(call.argument(0).value, (0., 0., 0.))
        self.assertEqual(call.argument(0).bit_offset, 25)
        self.assertEqual(call.named("Translation")[0].row_index, 1)
        for rows in (src[1:], src[:-1], src * 2, src[::-1]):
            with self.assertRaises(WireError):
                read(decl, rows, raw)
        for changes in [dict(object_net_guid=6), dict(time_ms=0), dict(packet_id=1),
                        dict(channel_index=0), dict(handle=True), dict(actor_net_guid=0),
                        dict(checkpoint_index=1), dict(value_f64=0.), dict(bit_count=191),
                        dict(compatible_checksum=None), dict(raw_bits=bytes([1]) * 24)]:
            with self.assertRaises(WireError):
                read(decl, [src[0], dict(src[1], **changes), src[2]], raw)
        bad = frame(src, m.handles)
        bad.bits[1:9] = BitWriter().write(3, 8).write(0, 8).bits
        for data in [bad, frame(src, [0, 0, 2]), frame(src, [1, 0, 2]),
                     frame(src, m.handles).write(0, 1), frame(src[:-1], m.handles[:-1])]:
            with self.assertRaises(WireError):
                read(decl, src, data)
        raw.bits[0] = 1
        with self.assertRaises(WireError):
            read(decl, src, raw)

    def test_exact_build_and_both_slot_counts_are_mandatory(self):
        m = pick("MulticastAddTunnelPoint")
        decl, src, raw = fixture(m)
        with self.assertRaises(WireError):
            read(decl, src, raw, EARLY)
        with self.assertRaises(WireError):
            rpc.method_call(CURRENT, decl, src, *raw.to_bytes(), saved=True)
        for path in (m.receiver, m.parameters.path):
            n = decl.slots.pop(path)
            with self.assertRaises(WireError):
                read(decl, src, raw)
            decl.slots[path] = n + 1
            with self.assertRaises(WireError):
                read(decl, src, raw)
            decl.slots[path] = n
        decl.members[m.receiver][m.handle] = m.name, m.checksum ^ 1
        with self.assertRaises(WireError):
            read(decl, src, raw)
        decl.members[m.receiver][m.handle] = m.name, m.checksum
        decl.members[m.parameters.path][1] = "Translation", 1558103965
        with self.assertRaises(WireError):
            read(decl, src, raw)

    def test_map_click_children_repeat_parent_bits_and_do_not_add_arguments(self):
        m = pick("MulticastRespondToValidMapClick")
        decl, src, _ = fixture(m)
        parent = src[0]
        contents, size = array([(0, [(1, 192, bytes(24))])])
        parent.update(raw_bits=contents, bit_count=size)
        decl.members[m.parameters.path][1] = "WorldLocation", 3965480401
        data = frame([parent], [0])
        child = dict(parent, compatible_checksum=None, bit_count=192, raw_bits=bytes(24),
                     field_name=parent["field_name"] + "[0].WorldLocation", value_str="(0,0,0)")
        value = read(decl, [child, parent], data)
        self.assertEqual((len(value.arguments), value.argument(0).row_index, value.parameter_bits), (1, 1, size))
        self.assertEqual(value.array(0).delta.capacity, 1)
        for changes in [dict(field_name=parent["field_name"] + "[1].WorldLocation"),
                        dict(raw_bits=bytes([1]) * 24), dict(value_str="(0,1,0)")]:
            with self.assertRaises(WireError):
                read(decl, [dict(child, **changes), parent], data)
