"""Use the same main stream for all views, including the six review histories."""
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

import pyarrow.parquet as pq

from tests.support.evidence import actor, export, field, ref, write
from tests.support.isolated import receipt
from tests.support.match import CONTROL, GAME, IDENTITY, PAWN, PHASES, STATE, declarations, observed, pair, phase_cycle
from tests.support.tactics import PARTICIPANTS, participant, phase
from vrfkit_tools.cli.bridge import SHIMS, build_typed
from vrfkit_tools.extract import write_view
from vrfkit_tools.parquet.equippable_table import BOMB
from vrfkit_tools.wire import WireError

TABLES = ("rounds", "spike_carrier", "damage_events", "active_effects")
JSON = ("spike_interactions", "map_targeting", "wall_paths", "match_observations")
DIRECTORIES = ("blinds", "engagements", "lives", "firing", "ability_resources", "armor", "ground_volumes",
               "patch_geometry", "cellular_patches", "ultimate_balance")
TYPED = {
    "extract_item_custody": dict(with_inputs=False, with_combat=False),
    "ultimate_evidence": dict(with_combat=False),
    "ability_lineage": {},
    "extract_effect_phases": dict(with_blinds=False, with_effects=False, with_programs=False),
    "combat_evidence": dict(with_effects=False),
    "projectile_contacts": dict(with_placements=False),
}


def one_round(root):
    records = phase_cycle()
    for code, time in ((2, 60), (3, 100), (4, 160)):
        records.append(dict(phase(code, time)[1], packet_id=time + 2))
    records.extend([dict(participant(100), packet_id=103), *pair(),
                    field("Owner", 220, 12, 8, bits=ref(8), group=BOMB)])
    actors = [actor(2, GAME), actor(4, CONTROL), actor(6, STATE), actor(8, PAWN), actor(12, BOMB)]
    info = declarations({**PHASES, **IDENTITY, GAME: {**PHASES[GAME], **PARTICIPANTS}})
    info["players"] = [dict(actor_net_guid=6, character_net_guid=8, subject="slot-1")]
    return export(root, manifest=info, actors=actors, fields=sorted(records, key=lambda r: r["packet_id"]),
                  events=[observed("roundStarted", 100, 0)])


class SharedExport(unittest.TestCase):
    def setUp(self):
        self.base = Path(self.enterContext(TemporaryDirectory()))
        self.root = one_round(self.base / "export")

    def test_all_consumers_use_one_consistent_round(self):
        names = {f"extract_{view}.py" for view in (*TABLES, *JSON, *DIRECTORIES)}
        self.assertEqual(set(SHIMS), names | {stem + ".py" for stem in TYPED})
        for view in (*TABLES, *JSON, *DIRECTORIES):
            output = self.base / view
            with self.subTest(view=view):
                result = write_view(self.root, view=view, out=output, recover_unresolved=view == "map_targeting",
                                    tracks=self.base / "tracks.parquet" if view == "active_effects" else None)
                self.assertFalse(result.problems)
                if view in DIRECTORIES:
                    record = receipt(output)
                    self.assertTrue(record["output_sha256"])
                    if view in ("ability_resources", "blinds", "lives", "ultimate_balance"):
                        self.assertIs(record["with_checkpoints"], False)
                    else:
                        self.assertNotIn("with_checkpoints", record)
                elif view in JSON:
                    self.assertIsInstance(json.loads(output.read_bytes()), dict)
                else:
                    table = pq.read_table(output)
                    if view in ("rounds", "spike_carrier"):
                        self.assertEqual(table.column("round_number").to_pylist(), [0])
        for stem, options in TYPED.items():
            with self.subTest(stem=stem):
                self.assertIsNotNone(build_typed(stem.removeprefix("extract_"), self.root, **options))

    def test_visible_round_number_needs_its_own_event_bytes(self):
        write(self.root, "events", [observed("roundStarted", 100, 0, raw_payload=b"")])
        for name in ("engagements", "ultimate_balance", "lives"):
            output = self.base / name
            with self.subTest(view=name), self.assertRaisesRegex(WireError, "ability_round"):
                write_view(self.root, view=name, out=output)
            self.assertFalse(output.exists())
