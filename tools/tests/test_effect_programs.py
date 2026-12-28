"""Exact timer envelopes and numeric trap observations on synthetic components."""
import struct
from types import SimpleNamespace
import unittest

import support  # noqa: F401
from blind_fixtures import actor
import extract_effect_phases as p
from movement_evidence import Actors
import recovered_rpcs
import rpc_signatures as sig
import smoke_fields as smoke
from wire_fixtures import BitWriter, field_row


MAGE = smoke.ZONES[smoke.MAGE]
WUSHU = p.character_asset("Wushu/S0/Ability_4/GameObject_Wushu_4_SmokeZone")
NOX = p.character_asset("Nox/S0/Ability_Q/GameObject_Nox_WallTrap")
BARBED = p.character_asset("Nox/S0/Ability_4/GameObject_Nox_BarbedWire")
FLASH = p.character_asset("Nox/S0/Ability_E/GameObject_Nox_StealthingTrap_Flash_2")
PINE = p.character_asset("Pine/S0/Ability_Q/GameObject_Pine_Q_SeizeTrap")
TIMER = sig.TIMER + sig.CNC
TRAP = sig.TRAP + sig.CNC
COMPONENTS = {6 + 2 * i: name for i, name in enumerate(smoke.SMOKE_TIMERS)}


def query(cls, rows, *, version="13.11", slots=None, names=COMPONENTS, outer=2, change=None):
    declared = {TIMER: {0: ("MulticastSetNetExpireTime", 3142790753),
                        1: ("MulticastSetTimerDuration", 223095281), 2: ("MulticastStopTimer", 3257744030)},
                sig.EXPIRE.path: {0: ("NewNetExpireTime", 1476346269)},
                sig.DURATION.path: {0: ("NewDuration", 4069010149)},
                TRAP: {0: ("MulticastTransitionToState", 1108685700)},
                sig.TRANSITION.path: {0: ("NewState", 1194457553)},
                sig.TRAP: {2: ("AuthCurrentState", 419838340)}}
    if change:
        group, h = change
        name, crc = declared[group][h]
        declared[group][h] = (name, crc ^ 1)
    sizes = {name: {size} for name, size in sig.TRAP_SLOTS.items()} | {TIMER: {3}}
    schema = recovered_rpcs.Schema(sig.PREFIX + version, declared, sizes if slots is None else slots)
    reader = p._Programs(schema)
    roster = SimpleNamespace(registry={key: (label, outer) for key, label in names.items()},
                             actors=Actors([actor(2, cls, 4, 1000, 1)]))
    for i, row in enumerate(rows):
        reader.observe(roster, p.Position.read(i, row), row)
    return reader.finish(roster.actors)


def command(obj, slot, value=None, *, name=None, packet=10, ms=1000, trap=False):
    payload = BitWriter()
    if slot != 2:
        payload.write(0, 1)
        if value is not None:
            payload.packed(1)
            if trap:
                payload.packed(3).write(value, 3)
            else:
                payload.packed(32).raw(struct.pack("<f", value), 32)
        payload.packed(0)
    width = 1 if slot == 1 or trap else 2
    raw, count = BitWriter().write(slot, width).packed(len(payload)).extend(payload).to_bytes()
    return field_row(group_path=name or COMPONENTS[obj], actor_net_guid=2, channel_index=4,
                     time_ms=ms, packet_id=packet, object_net_guid=obj, handle=0xFFFFFFFF,
                     field_name=sig.UNRESOLVED, raw_bits=raw, bit_count=count)


def initial(omit=False):
    rows = []
    for i, obj in enumerate(COMPONENTS):
        rows.extend([command(obj, 1, None if omit and i == 0 else i + 0.5, packet=10 + i * 2),
                     command(obj, 0, 4. + i, packet=11 + i * 2)])
    return rows


class Programs(unittest.TestCase):
    def test_five_settings_revealed_separately_from_stops_and_replacements(self):
        rows = initial() + [command(12, 2, packet=22, ms=3000), command(12, 1, 1.5, packet=23, ms=3000),
                            command(12, 0, 6.5, packet=24, ms=3000)]
        h = query(MAGE, rows)
        self.assertFalse(h.refused)
        self.assertEqual(len(h.settings), 6)
        self.assertEqual(len(list(h.timers_for(2))), 13)
        smoke_program = h.smoke(2)
        self.assertEqual(smoke_program.active.duration.seconds, 1.5)
        self.assertEqual(smoke_program.contract.expiry.seconds, 7.)
        self.assertEqual(smoke_program.contract.next_command.kind, "stop")
        self.assertEqual(h.settings[-1].duration.seconds, 1.5)
        self.assertIsNone(h.settings[-1].next_command)

    def test_omitted_expand_duration_is_a_command_with_no_value(self):
        rows = initial(omit=True)
        self.assertEqual([v["bit_count"] for v in rows[:3]], [18, 67, 66])
        h = query(WUSHU, rows)
        expand = h.smoke(2).expand
        self.assertIsNone(expand.duration.seconds)
        self.assertEqual(expand.duration.kind, "omitted_duration")
        self.assertEqual(expand.expiry.seconds, 4.)
        self.assertIsNone(query(MAGE, rows).smoke(2))
        self.assertIsNone(query(WUSHU, rows[1:]).smoke(2))

    def test_unverified_identity_width_slots_and_projection_never_become_durations(self):
        row = command(6, 1, 0.25)
        for failure in (dict(row, bit_count=65), dict(row, field_name=None),
                        dict(row, actor_net_guid=3), dict(row, value_f64=0.25), dict(row, channel_index=3),
                        dict(row, raw_bits=row["raw_bits"][:-1] + b"\x80"), command(6, 1, 0.),
                        command(6, 1, float("inf")), command(6, 1, -1.)):
            self.assertFalse(query(MAGE, [failure]).timers)
        for options in (dict(change=(TIMER, 1)), dict(change=(sig.DURATION.path, 0)),
                        dict(outer=4), dict(slots={TIMER: {2, 3}})):
            self.assertFalse(query(MAGE, [row], **options).timers)
        self.assertFalse(query(NOX, [row]).timers)

    def test_missing_repeated_and_disputed_openings_have_no_complete_schedule(self):
        rows = initial()
        for variants in (rows[:-1], rows + rows[-1:], rows[:1] + [dict(rows[0], value_i64=1)] + rows[1:],
                         rows[:-1] + [dict(rows[-1], time_ms=1001)]):
            h = query(MAGE, variants)
            self.assertIsNone(h.smoke(2))
            self.assertGreater(len(h.timers), 8)
        self.assertIsNone(query(MAGE, [rows[0], dict(rows[0], value_i64=1), rows[1]]).settings[0].duration)

    def test_missing_telegraph_only_valid_on_rift_decoy(self):
        real = p.character_asset("Rift/S0/Ability_E/GameObject_Rift_E_SmokeZone")
        decoy = p.character_asset("Rift/S0/Ability_E/GameObject_Rift_E_SmokeZone_Fake")
        complete = initial(True)
        four = complete[:4] + complete[6:]
        self.assertIsNotNone(query(real, complete).smoke(2).telegraph)
        self.assertIsNone(query(decoy, four).smoke(2).telegraph)
        self.assertIsNone(query(real, four).smoke(2))
        self.assertIsNone(query(decoy, complete).smoke(2))

    def test_mixed_component_property_does_not_cancel_a_timer(self):
        rows = initial()
        prop = dict(rows[0], field_name=None, handle=3, raw_bits=b"\x01", bit_count=1)
        h = query(MAGE, [rows[0], prop, *rows[1:]])
        self.assertFalse(h.refused)
        self.assertEqual(len(h.timers), 10)
        self.assertEqual(h.smoke(2).expand.duration.seconds, 0.5)

    def test_named_arguments_are_not_envelopes(self):
        cls = p.character_asset("Sprinter/S0/Ability_4/GameObject_Sprinter_4_Tunnel")
        names = {6: "SyncedTimer_WallActivate"}
        row = field_row(group_path=TIMER, actor_net_guid=2, channel_index=4, time_ms=1000, packet_id=10,
                        object_net_guid=6, handle=0, field_name="MulticastSetNetExpireTime.NewNetExpireTime",
                        compatible_checksum=1476346269, raw_bits=struct.pack("<f", 3.5), bit_count=32, value_f64=3.5)
        shell = p.character_asset("Cashew/S0/Ability_Q/Projectile_Cashew_Q_ShellShockGrenade")
        self.assertFalse(query(shell, [row], names=names).timers)
        self.assertEqual(query(shell, [row], names={6: "SyncedTimer"}).timers[0].seconds, 3.5)
        t, = query(cls, [row], names=names).timers
        self.assertFalse(t.alias)
        self.assertEqual((t.kind, t.seconds), ("expiry", 3.5))
        for failure in (dict(row, value_f64=3.75), dict(row, compatible_checksum=None),
                        dict(row, handle=1), command(6, 0, 3.5, name=names[6])):
            self.assertFalse(query(cls, [failure], names=names).timers)


def trap_rows(name="TrapComp", code=3):
    call = command(6, 0, code, name=name, trap=True)
    state = dict(call, handle=2, field_name=None, compatible_checksum=None, packet_id=11,
                 bit_count=3, raw_bits=bytes([code]))
    return call, state


class Traps(unittest.TestCase):
    def test_transition_echo_is_reciprocal_and_unique(self):
        call, state = trap_rows()
        names = {6: "TrapComp"}
        h = query(NOX, [call, state], names=names)
        c, = h.confirmed_traps()
        self.assertEqual(c.counterpart, h.traps[1].at)
        self.assertEqual(h.traps[1].counterpart, c.at)
        self.assertEqual(c.code, 3)
        duplicate = dict(state, packet_id=12)
        for rows in ([call, state, duplicate], [call, call, state], [state, call],
                     [call, dict(state, raw_bits=b"\x04")], [call, dict(state, time_ms=1001)],
                     [call, state, dict(duplicate, value_i64=3)]):
            self.assertFalse(list(query(NOX, rows, names=names).confirmed_traps()))

    def test_wall_code_three_does_not_apply_to_pine_or_spaced_component(self):
        wall, _ = trap_rows()
        self.assertFalse(query(PINE, [wall], names={6: "TrapComp"}).traps)
        name = "Trap Component"
        bad, _ = trap_rows(name)
        call, state = trap_rows(name, 4)
        self.assertFalse(query(FLASH, [bad], names={6: name}, version="12.08").traps)
        h = query(FLASH, [call, state], names={6: name}, version="12.08")
        self.assertEqual(len(list(h.confirmed_traps())), 1)
        self.assertFalse(query(FLASH, [call, state], names={6: name}, version="12.07").traps)

    def test_component_outer_branch_and_declared_slot_conflicts(self):
        call, state = trap_rows()
        for opts in (dict(outer=4), dict(change=(sig.TRAP, 2)), dict(slots={sig.TRAP: {3}})):
            self.assertFalse(query(NOX, [call, state], names={6: "TrapComp"}, **opts).traps)
        self.assertFalse(query(NOX, [dict(call, bit_count=36)], names={6: "TrapComp"}).traps)
        self.assertFalse(query(NOX, [dict(state, compatible_checksum=419838340)], names={6: "TrapComp"}).traps)

    def test_named_command_without_echo_does_not_create_a_state(self):
        call, _ = trap_rows(code=6)
        row = dict(call, group_path=TRAP, handle=0, field_name="MulticastTransitionToState.NewState",
                   compatible_checksum=1194457553, raw_bits=b"\x06", bit_count=3)
        h = query(BARBED, [row], names={6: "Trap"})
        self.assertTrue(h.traps[0].transition)
        self.assertFalse(h.traps[0].alias)
        self.assertIsNone(h.traps[0].counterpart)
        self.assertFalse(query(BARBED, [dict(row, raw_bits=b"\x03")], names={6: "Trap"}).traps)
