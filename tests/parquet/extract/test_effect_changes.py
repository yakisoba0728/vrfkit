"""Optional FastArray and timer evidence kept separate from active-state intervals."""
import tempfile
import unittest
from pathlib import Path

from tests.support.effects import gas_export, gas_row, programs_export, trap_rows
from vrfkit_tools.extract.effect_phases import build, effect_changes


class ChangesTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name) / "source"

    def test_explicit_end_and_repeated_changes(self):
        source = gas_export(self.root, [gas_row(1), gas_row(2, start=4), gas_row(3, deletion=True)])
        effects = effect_changes(source)
        life, = effects.lifetimes
        self.assertEqual((life.end_reason, life.start_time_changes, life.observations), ("deleted", 1, 2))
        self.assertEqual(list(effects.deletions()), [(0, life.deletion)])
        self.assertFalse(effects.refused)
        i, hit = next(effects.latest_before(2, 2))
        self.assertEqual((i, hit.source, hit.causer, hit.extra_word, hit.associated), (1, 4, 8, 9, 10))
        self.assertFalse(list(effects.latest_before(2, 3)))

    def test_interruption_never_becomes_a_deletion(self):
        rows = [gas_row(1), gas_row(3), gas_row(4, definition=11), gas_row(5, value_f64=0.0), gas_row(6, deletion=True)]
        result = effect_changes(gas_export(self.root, rows))
        self.assertEqual([v.end_reason for _, v in result.for_recipient(2)],
                         ["key_gap", "definition_conflict", "rejected_window"])
        self.assertFalse(list(result.deletions()))
        self.assertEqual(result.refused, ((3, "effect_projection"),))
        self.assertEqual([v.interruption.row for v in result.lifetimes], [1, 2, 3])
        self.assertFalse(list(result.latest_before(2, 4)))
        self.assertEqual(effect_changes(gas_export(self.root, rows[:1], slots=36)).refused, ((0, "cnc_slots"),))

    def programs(self, **kwargs):
        return build(programs_export(self.root, **kwargs), with_blinds=False).programs

    def test_opening_and_confirmation(self):
        records = self.programs()
        self.assertFalse(records.refused)
        self.assertEqual(len(tuple(records.timers_for(2))), 11)
        smoke = records.smoke(2)
        self.assertEqual(smoke.expand.duration.kind, "omitted_duration")
        self.assertEqual(smoke.contract.next_command.kind, "stop")
        self.assertEqual(smoke.destroy.expiry.seconds, 5)
        action, = records.confirmed_traps()
        self.assertEqual(action.counterpart, records.traps[1].at)
        self.assertEqual(records.traps[1].counterpart, action.at)

    def test_competing_writes_and_corrupt_duration(self):
        calls = trap_rows()
        records = self.programs(corrupt=4, traps=calls + calls[-1:])
        self.assertIsNone(records.smoke(2))
        self.assertEqual(records.refused[0].reason, "phase_alias_projection")
        self.assertFalse(tuple(records.confirmed_traps()))
        self.assertFalse(tuple(self.programs(traps=calls[::-1]).confirmed_traps()))
