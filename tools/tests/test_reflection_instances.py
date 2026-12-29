"""Synthetic witnesses for every retained call layout, including omission."""
import struct
import unittest

import support
import reflection_instances as inst
from reflection_schema import BUILDS, RELEASE_PREFIX
from replication_schema import Declarations
import rpc_signatures
from wire_bits import WireError
from wire_fixtures import BitWriter, array, field_row


def signature(build, leaf, name, body):
    return next(m for m in inst.instance_methods(build, leaf, saved=False) if m.name == name and m.body == body)


def argument(name, leaf, h, registry):
    if name in ("bNewAlive", "bShouldPlayFXC", "ToSelf", "ToAllies", "ToEnemies", "NewGameplayActive"):
        return BitWriter().write(1, 1)
    if name == "Event":
        registry[129] = "Play_VO_Announcer_Example", 133
        registry[133] = "/Game/Audio/Play_VO_Announcer_Example", None
        return BitWriter().packed(129)
    if name == "ProjectileFired":
        tail = "_BurstFalloff_C" if leaf == "BurstProjectileFireState" else "_C"
        registry[131] = "Projectile_Wushu_X_Dagger2" + tail, 137
        return BitWriter().packed(131)
    if name in ("VictimCharacter", "DamageCauser", "NewDamageOwner"):
        registry[128] = "DamageHandlerComponent", 8
        return BitWriter().packed(128)
    if name in ("NewDuration", "NewNetExpireTime", "NewLife"):
        return BitWriter().raw(struct.pack("<f", 1.25), 32)
    if name in ("NewPhase", "Response"):
        return BitWriter().write(3 if name == "NewPhase" else 0, 8)
    if name in ("NewState", "Priority"):
        return BitWriter().write(2 if name == "NewState" else 3, 3)
    if name in ("RandomSeed", "RandomInt"):
        return BitWriter().write(10, 32)
    if name == "QueueTimeout":
        return BitWriter().raw(struct.pack("<d", 5.), 64)
    if name in ("WorldLocation", "DamageResponseList", "AkSwitchArray"):
        members = {"WorldLocation": [(1, 192, bytes(24))], "DamageResponseList": [(4, 8, b"\0")],
                   "AkSwitchArray": [(h + 1, 32, bytes(4)), (h + 2, 32, bytes(4))]}[name]
        return BitWriter().raw(*array([(0, members)]))
    if name in ("ClickedLocation", "BombLocation", "Scale3D", "Translation", "249", "FiringLocation",
                "FiringDireciton"):
        point = (1., 1., 1.) if name == "Scale3D" else (1., 0., 0.)
        return BitWriter().raw(struct.pack("<ddd", *point), 192)
    raise AssertionError(name)


def fixture(method, build, corrupt=None):
    m, leaf = method, method.instance.name
    source = method.instance.source
    c = {m.receiver: {m.handle: (m.name, m.checksum)}}
    slots = {m.receiver: m.slots}
    actor, obj, cls = 4, 6, m.instance.context
    registry = {6: (leaf, actor)}
    if source == "actor":
        obj = None
    if source in ("level", "placed"):
        actor, obj, cls = 5, None, None
        if source == "placed":
            leaf += "_UAID_" + "B" * 18 + "_" + "1" * 10
        registry = {5: (leaf, 7), 7: ("PersistentLevel", 9), 9: (m.instance.context, None)}
    if source == "map":
        c[inst.NATIVE] = {}
        slots[inst.NATIVE] = m.slots
        registry[6] = "MapTargetingState", actor
    if leaf in ("Trap Component", "TrapComp"):
        c[rpc_signatures.TRAP] = {2: ("AuthCurrentState", 419838340)}
        slots[rpc_signatures.TRAP] = 4
    if leaf == "BP_Pot_2":
        c[rpc_signatures.POT_CLASS] = {3: ("216", 4109980037), 12: ("215", 1710918439)}
        slots[rpc_signatures.POT_CLASS] = 15
    body = BitWriter()
    if m.body != "zero":
        body.write(0, 1)
        if m.parameters:
            fields = c[m.parameters.path] = {}
            slots[m.parameters.path] = m.parameters.slots
            for (group, h, parent), signatures in inst._parameters().items():
                if group != m.parameters or parent is not None:
                    continue
                if h in m.handles:
                    matches = [item for item in signatures if inst.measured(item[-1], build, False)]
                    if len(matches) != 1:
                        raise AssertionError(m)
                    name, crc, _, _, _ = matches[0]
                    fields[h] = name, crc
                    if name == "NewPhase":
                        for declaration in ("ShooterGameState:MulticastSetPhase", "AresPlayerController:ClientGamePhaseBegin"):
                            c["/Script/ShooterGame." + declaration] = {0: (name, crc)}
                    if name in ("WorldLocation", "DamageResponseList", "AkSwitchArray"):
                        nested = {"WorldLocation": rpc_signatures.POINTS, "DamageResponseList": rpc_signatures.FIRED,
                                  "AkSwitchArray": rpc_signatures.voice(build.removeprefix(RELEASE_PREFIX))}[name]
                        for sub, member, check in nested.nested:
                            fields[sub] = member, check
            for h in m.handles:
                value = argument(fields[h][0], leaf, h, registry)
                body.packed(h + 1).packed(len(value)).extend(value)
        body.packed(0)
    if corrupt is not None:
        corrupt(body)
    if source == "map":
        raw, n = body.to_bytes()
        handle, marker = m.handle, None
        if n == 0:
            raw = None
    else:
        size = max(2, m.slots)
        bits = size.bit_length() - 1
        if (m.handle & ((1 << bits) - 1)) + (1 << bits) < size:
            bits += 1
        raw, n = BitWriter().write(m.handle, bits).packed(len(body)).extend(body).to_bytes()
        handle, marker = 2**32 - 1, inst.UNRESOLVED
    row = field_row(group_path=leaf, actor_net_guid=actor, object_net_guid=obj, channel_index=3, packet_id=2,
                    field_name=marker, handle=handle, raw_bits=raw, bit_count=n)
    opened = dict(event="open", actor_net_guid=actor, channel_index=3, packet_id=1, class_path=cls)
    return row, build, Declarations(c, slots), registry, opened


def read(*args, saved=False):
    return inst.instance_call(*args, saved=saved)


class InstanceCalls(unittest.TestCase):
    def test_lifetime_evidence_ends_at_close_and_packet_order_is_strict(self):
        build = RELEASE_PREFIX + "13.11"
        m = signature(build, "ZoomStateMachine", "ClientResetStateMachine", "zero")
        row, _, decl, reg, actor = fixture(m, build)
        reader = inst.InstanceReader(build, saved=False)
        self.assertFalse(reader.packet([], [actor], decl, reg).calls)
        close = dict(actor, packet_id=2, event="close")
        calls = reader.packet([dict(row, field_name="Other"), row], [close], decl, reg).calls
        self.assertEqual(len(calls), 1)
        self.assertEqual(calls[0].row_index, 1)
        self.assertEqual(calls[0].value.method, m)
        self.assertIsNone(calls[0].error)
        next_row = dict(row, packet_id=3)
        self.assertTrue(reader.packet([next_row], [], decl, reg).calls[0].error)
        with self.assertRaises(WireError):
            reader.packet([next_row], [], decl, reg)

    def test_every_measured_layout_is_reachable(self):
        covered = set()
        names = set()
        for candidates in inst._methods().values():
            for m in candidates:
                build = BUILDS[m.coverage.index("M")]
                with self.subTest(leaf=m.instance.name, name=m.name, version=build, handles=m.handles):
                    row, *other = fixture(m, build)
                    call = read(row, *other)
                    self.assertEqual(call.method, m)
                    supplied = any(a.checksum == 1483554659 for a in call.arguments)
                    self.assertEqual(call.damage_response(), 0 if supplied else None)
                    self.assertEqual(tuple(a.handle for a in call.arguments), m.handles)
                    self.assertEqual(call.body_bit_offset + call.body_bit_count, row["bit_count"])
                    for a in call.arguments:
                        self.assertLessEqual(a.bit_offset + a.bit_count, row["bit_count"])
                    names.add(m.name)
                    covered.add(m.instance.source)
        self.assertEqual(covered, {"level", "placed", "component", "actor", "map"})
        self.assertEqual(len(names), 44)

    def test_wall_plate_distinguishes_three_wire_forms(self):
        first = RELEASE_PREFIX + "11.07"
        last = RELEASE_PREFIX + "13.11"
        for kind in ("zero", "omitted", "parameters"):
            build = first if kind == "zero" else last
            m = signature(build, "RespawningWallPlate2_2", "OnDie", kind)
            row, _, *rest = fixture(m, build)
            call = read(row, build, *rest)
            self.assertEqual(call.scalar(0), 128 if kind == "parameters" else None)
            self.assertEqual(call.body_bit_count, {"zero": 0, "omitted": 9, "parameters": 41}[kind])
            with self.assertRaises(WireError):
                read(row, last if build == first else first, *rest)
            with self.assertRaises(WireError):
                read(row, build, *rest, saved=True)

    def test_owner_class_actor_object_and_raw_body_are_required(self):
        v = RELEASE_PREFIX + "13.11"
        m = signature(v, "DamageSection_Vampire_Q_BloodArmor", "MulticastNotifySetLife", "parameters")
        row, _, decl, reg, actor = fixture(m, v)
        self.assertEqual(read(row, v, decl, reg, actor).life(), (None, True))
        for opened in (None, dict(actor, event="close"), dict(actor, channel_index=9),
                       dict(actor, packet_id=3), dict(actor, class_path="Other")):
            with self.assertRaises(WireError):
                read(row, v, decl, reg, opened)
        for patch in (dict(actor_net_guid=True), dict(object_net_guid=8), dict(value_bool=True),
                      dict(bit_count=row["bit_count"] - 1), dict(handle=0), dict(compatible_checksum=0)):
            with self.assertRaises(WireError):
                read(dict(row, **patch), v, decl, reg, actor)
        for corrupt in (lambda b: b.write(0, 1), lambda b: b.bits.__setitem__(0, 1),
                        lambda b: b.bits.__setitem__(17, 0)):
            with self.assertRaises(WireError):
                read(*fixture(m, v, corrupt))
        decl.members[m.parameters.path][1] = "bNewAlive", 1
        with self.assertRaises(WireError):
            read(row, v, decl, reg, actor)

    def test_map_blueprint_requires_native_hole_and_nested_declaration(self):
        v = RELEASE_PREFIX + "13.11"
        m = signature(v, inst.NATIVE, "MulticastRespondToValidMapClick", "parameters")
        row, _, decl, reg, actor = fixture(m, v)
        call = read(row, v, decl, reg, actor)
        self.assertEqual(call.body_bit_offset, 0)
        self.assertEqual(call.map_locations(), ((0., 0., 0.),))
        decl.members[inst.NATIVE][m.handle] = m.name, m.checksum
        with self.assertRaises(WireError):
            read(row, v, decl, reg, actor)
        decl.members[inst.NATIVE].clear()
        decl.members[m.parameters.path].pop(1)
        with self.assertRaises(WireError):
            read(row, v, decl, reg, actor)

    def test_placed_identity_cannot_fall_back_to_the_leaf(self):
        v = RELEASE_PREFIX + "13.11"
        m = signature(v, "MyButton_C", "StopSequence", "zero")
        row, _, decl, reg, actor = fixture(m, v)
        reg[9] = "Other", None
        with self.assertRaises(WireError):
            read(row, v, decl, reg, actor)
        reg[9] = m.instance.context, None
        for invalid in ("MyButton_C", "MyButton_C_UAID_bad"):
            reg[5] = invalid, 7
            with self.assertRaises(WireError):
                read(dict(row, group_path=invalid), v, decl, reg, actor)


if __name__ == "__main__":
    unittest.main()
