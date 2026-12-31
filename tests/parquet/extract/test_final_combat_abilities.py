"""A table companion must agree with the complete underlying wire evidence."""
from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

import pyarrow as pa

from tests.support import armor, cellular, effects, targeting
from tests.support.combat import combat_export, damage
from tests.support.evidence import BUILD, delta, field, packed, ref, schema
from vrfkit_tools.extract import map_targeting
from vrfkit_tools.parquet import (Export, armor_wire, bundle_packets, cellular_stream, combat_abilities,
                                  combat_stream, effect_programs, recovered_rpcs)
from vrfkit_tools.parquet.roster import Roster
from vrfkit_tools.wire import WireError


def load(*rows):
    batch = pa.RecordBatch.from_pylist(rows, schema=schema("fields"))
    return bundle_packets.load_fields([batch], {})


def edit(capacity, index, *members):
    return json.dumps(dict(capacity=capacity, edits=[dict(index=index, members=[
        dict(handle=h, name=key, value=value) for h, key, value in members
    ])]))


def command(method, omitted=False, **arguments):
    value = dict(method=method, arguments=arguments)
    if omitted:
        value["omitted"] = True
    return json.dumps(value)


class CombatAbilityCompanions(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def test_damage_parent_cross_checks_order_types_and_raw_signed_zero(self):
        reader = combat_stream.decoder(Roster.read(Export.open(combat_export(self.root / "source"))))
        rows = list(enumerate(damage()))
        original = reader.decode(rows)
        parent = rows[14][1]
        text = edit(1, 0, (11, "ChangedComponent", 20), (12, "LifeResult", 0.0),
                    (13, "DeltaLife", -55.0), (14, "bAliveAfterChange", False))
        wire = load(parent)
        parent["value_str"] = text
        self.assertEqual(original, reader.decode(rows))
        self.assertEqual(wire, load(parent))
        for bad in (text.replace("0.0", "-0.0"), text.replace("false", "0"), text.replace("55.0", "56.0"),
                    text.replace('"index": 0', '"index": 1'), text.replace('"capacity": 1', '"capacity": 2'),
                    text.replace('"handle": 11', '"handle": 12'), text.replace("ChangedComponent", "LifeResult"),
                    text.replace('"capacity": 1', '"capacity": 0, "capacity": 1'), text[:-1]):
            parent["value_str"] = bad
            with self.subTest(text=bad), self.assertRaisesRegex(WireError, "damage_typed_column"):
                reader.decode(rows)
            with self.assertRaises(WireError):
                load(parent)

    def test_hidden_checkpoint_life_requires_the_exact_float(self):
        tables = recovered_rpcs.Schema(BUILD, armor.SLOTS, {group: {n} for group, n in armor.WIDTHS.items()})
        reader = armor_wire.Decoder(tables, {}, None, checkpoint=True)
        row = field(None, group=armor.NATIVE, handle=3, bits=packed("f", 23.125))
        self.assertEqual(reader._section_property(row), reader._section_property(dict(row, value_f64=23.125)))
        for value in (dict(value_i64=23), dict(value_f64=23.126), dict(value_bool=True)):
            with self.assertRaises(WireError):
                reader._section_property(dict(row, **value))

    def test_map_click_cursor_and_nested_window_preserve_recovery_and_counter_source(self):
        point = (-16_777_217.125, -0.0, 0.5)
        cursor = targeting.target(None, 300, point, group=targeting.MAP)
        window = targeting.target(targeting.MULTI + ".WorldLocation", 350, None, bits=targeting.points(point))
        multi = targeting.recovered(3, targeting.points(point))
        single = targeting.recovered(4, packed("ddd", *point), teleport=True)

        def view(key, rows):
            root = targeting.targeting_export(self.root / key, rows=rows)
            return map_targeting.build(Export.open(root), recover_unresolved=True, include_ordinals=True)

        baseline = view("old", [cursor, window, multi, single])
        companions = [
            dict(cursor, value_str="(-16777217.125,-0,0.5)"),
            dict(window, value_str=edit(1, 0, (1, "WorldLocation", point))),
            dict(multi, value_str=command(targeting.MULTI, WorldLocation=[point])),
            dict(single, value_str=command(targeting.SINGLE, ClickedLocation=point)),
        ]
        self.assertEqual(baseline, view("new", companions))
        wrong = dict(companions[-1], value_str=command(targeting.SINGLE, ClickedLocation=(point[0], 0., 0.5)))
        refused = view("mismatch", [wrong])
        self.assertEqual(refused["recovery"]["rejected"], 1)
        self.assertEqual(refused["clicks"], [])
        with self.assertRaises(WireError):
            combat_abilities.check_cursor(dict(cursor, value_str="(-16777217.125,0,0.5)"))

    def test_timer_signal_omission_and_explicit_parameter_are_not_interchangeable(self):
        tables = recovered_rpcs.Schema(BUILD, effects.PROGRAMS, {})
        duration = "MulticastSetTimerDuration"
        for component, slot, number, text in (
            ("ContractTimer", 2, None, command("MulticastStopTimer")),
            ("ExpandTimer", 1, None, command(duration, omitted=True)),
            ("ExpandTimer", 1, 1.25, command(duration, NewDuration=1.25)),
            ("ActiveTimer", 0, 10., command("MulticastSetNetExpireTime", NewNetExpireTime=10.)),
        ):
            raw = effects.timer(component, 10, slot, number)
            expected = effect_programs.envelope(raw, component, tables)
            self.assertEqual(expected, effect_programs.envelope(dict(raw, value_str=text), component, tables))
            for wrong in (command(duration), command(duration, NewDuration=0.), command("MulticastStopTimer", True)):
                with self.subTest(text=text), self.assertRaisesRegex(WireError, "phase_alias_projection"):
                    effect_programs.envelope(dict(raw, value_str=wrong), component, tables)

    def test_nine_zero_bits_are_omitted_not_an_explicit_default(self):
        actors = SimpleNamespace(on_channel=lambda _: dict(class_path=cellular.SLOW, physical_row_ordinal=0))
        raw = cellular.pulse(True, object_net_guid=None)
        good = dict(raw, value_str=command(cellular.PULSE, omitted=True))
        args = BUILD, cellular.GROUPS, actors
        self.assertEqual(cellular_stream.pulse(raw, *args), cellular_stream.pulse(good, *args))
        self.assertEqual(load(raw), load(good))
        for wrong in [dict(good, raw_bits=b"\0\2"), dict(good, bit_count=8),
                      dict(good, value_str=command(cellular.PULSE, PlayerMovingInSlowField=False)),
                      dict(good, value_str=command(cellular.PULSE)), dict(good, value_bool=False)]:
            with self.assertRaises(WireError):
                cellular_stream.pulse(wrong, *args)
            with self.assertRaises(WireError):
                load(wrong)

    def test_valplay_keeps_sparse_references_clears_and_codes_as_wire_blobs(self):
        path = "/Script/ShooterGame.ActorListTransitionContext"
        sparse = field("Actors", group=path, handle=1, bits=delta((2, [(2, ref(0))])))
        clear = field("Actors", group=path, handle=1, bits=delta())
        zoom = field("CooldownOption", group="/Script/ShooterGame.AnimatedZoomComponent", handle=9, bits=(b"\1", 2))
        typed = [dict(sparse, value_str=edit(3, 2, (2, "Actors", 0))),
                 dict(clear, value_str='{"capacity":0,"edits":[]}'), dict(zoom, value_i64=1)]
        self.assertEqual(load(sparse, clear, zoom), load(*typed))
        self.assertEqual(load(dict(typed[0], group_path="/Unrelated")).typed, [typed[0]["value_str"]])
        for bad in (dict(typed[0], value_str=edit(3, 1, (2, "Actors", 0))), dict(typed[2], value_i64=2),
                    dict(typed[2], raw_bits=b"\x81"), dict(typed[1], value_f64=0.)):
            with self.assertRaises(WireError):
                load(bad)
