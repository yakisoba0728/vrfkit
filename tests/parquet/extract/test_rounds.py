from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from tests.support.evidence import actor, event, export, field, ref
from vrfkit_tools.extract import active_effects, rounds, spike_carrier
from vrfkit_tools.parquet import Export
from vrfkit_tools.parquet.equippable_table import BOMB
from vrfkit_tools.parquet.player_identity import PLAYER_STATE_GROUPS, player_bodies
from vrfkit_tools.parquet.spike_calls import BOMB as TIMER, BOT, CACHE
from vrfkit_tools.wire import InputError


def phases(t=10):
    records = []
    for code, label in enumerate(("ClientResetRound", "ClientRoundStart", "ClientBuyPhaseEnd", None), 2):
        records.append(field("MulticastSetPhase.NewPhase", t, value=code))
        if label:
            records.append(field(label, t))
        t += 10
    return records


def results(index=0, value="defuse"):
    data = {"RoundNumber": index, "WinningTeam": "Blue", "WinningTeamRole": "defender", "RoundResult": value}
    return [field(f"RoundResults[{index}].{k}", 45, value=v) for k, v in data.items()]


class RoundTests(unittest.TestCase):
    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.fields = phases() + results()
        self.events = [event("roundStarted", 19, 0), event("spikePlanted", 32), event("spikeDefused", 39)]

    def source(self, extra=()):
        return Export.open(export(self.root, fields=self.fields + list(extra), events=self.events))

    def test_only_result_writes_need_call_coordinates_in_a_round_without_plants(self):
        self.events = self.events[:1]
        source = self.source()
        with patch.object(rounds.bomb, "call_key", wraps=rounds.bomb.call_key) as key:
            result = rounds.build(source)
            self.assertEqual(result.records[0]["result"], "defuse")
            self.assertEqual([call.args[0]["field_name"] for call in key.call_args_list],
                             [row["field_name"] for row in results()])

    def test_result_resend_and_unplayed_award(self):
        result = rounds.build(self.source([*results(), *results(1, "surrendered")]))
        self.assertEqual(len(result.records), 1)
        self.assertEqual(result.records[0]["attacker_team"], "Red")
        self.assertEqual(result.records[0]["buy_end_ms"], 30)
        self.assertEqual(result.counts["RoundResults identical projected resends"], 1)
        self.assertEqual(result.counts["RoundResults awarded, not played"], 1)
        with self.assertRaises(InputError):
            rounds.build(self.source(results(value="elimination")))

    def test_default_site_requires_adjacent_receiver_witness(self):
        data = [field("BombPlantedRPC.PlantLocation", 32, value="(1,2,3)", object_net_guid=100, group=CACHE),
                field("BombPlantedRPC.BombPlanter", 32, value=20, object_net_guid=100, group=CACHE)]
        first = rounds.build(self.source(data)).records[0]
        self.assertEqual((first["plant_site"], first["site_source"], first["plant_y"]), (0, "omitted", 2))
        interrupted = rounds.build(self.source([data[0], field("Gap"), data[1]])).records[0]
        self.assertIsNone(interrupted["plant_site"])
        with self.assertRaises(InputError):
            rounds.build(self.source([*data, field("PlantedAtSite", 32, value=2, group=TIMER),
                                      field("BombPlantedRPC.PlantSite", 32, value=1, group=CACHE)]))

    def test_phase_disagreement_and_unordered_starts(self):
        self.fields.pop(1)
        with self.assertRaises(InputError):
            rounds.build(self.source())
        self.fields = phases() + phases()
        with self.assertRaises(InputError):
            rounds.build(self.source())

    def test_unverified_body_change_never_assigns_identity(self):
        info = {"players": [dict(actor_net_guid=2, character_net_guid=20, subject="slot-0")]}
        spawn = field("SpawnedCharacter", 2, 4, 20, object_net_guid=None, group=PLAYER_STATE_GROUPS[0])
        evidence = player_bodies(info, [spawn])
        self.assertIn(20, evidence.conflicts)
        self.assertNotIn(20, evidence.subjects)

    def test_carrier_change_tie_and_close(self):
        info = {"players": [dict(actor_net_guid=2, character_net_guid=20, subject="slot-0")]}
        fields = [field("Owner", 21, 100, 20, group=BOMB, bits=ref(20)),
                  field("Owner", 35, 100, 12, group=BOMB, bits=ref(12))]
        actors = [actor(100, BOMB), actor(100, None, 42, "close")]
        source = Export.open(export(self.root, fields=fields, events=self.events, actors=actors, manifest=info))
        result = spike_carrier.build(source)
        self.assertFalse(result.problems)
        self.assertEqual(spike_carrier.carrier_at(result.records, 32)["carrier_pawn_guid"], 20)
        self.assertIsNone(spike_carrier.carrier_at(result.records, 35))
        self.assertEqual(result.records[1]["to_ms"], 42)

    def test_proxy_history_stops_at_next_owner_and_at_close(self):
        info = {"players": [dict(actor_net_guid=2, character_net_guid=20, subject="slot-0")]}
        fields = [field("Owner", 21, 100, 24, group=BOMB, bits=ref(24)),
                  field("Owner", 35, 100, 20, group=BOMB, bits=ref(20)),
                  field("Owner", 38, 100, 24, group=BOMB, bits=ref(24))]
        fields.extend(field("Instigator", t, 24, value, group=BOT, bits=ref(value))
                      for t, value in ((18, 20), (25, 0), (30, 20), (36, 0), (40, 20), (45, 0)))
        actors = [actor(100, BOMB), actor(24, BOT), actor(100, None, 42, "close")]
        source = Export.open(export(self.root, fields=fields, actors=actors, manifest=info))
        rows = spike_carrier.build(source).records
        self.assertEqual([(r["from_ms"], r["to_ms"], r["holder_kind"]) for r in rows],
                         [(21, 25, "proxy"), (25, 30, "unknown"), (30, 35, "proxy"),
                          (35, 38, "player"), (38, 40, "unknown"), (40, 42, "proxy")])

    def test_wake_keeps_first_transform_and_nulls_invalid_motion(self):
        path = "/Game/Characters/Wushu/S0/Ability_4/GameObject_Wushu_4_SmokeZone.GameObject_Wushu_4_SmokeZone_C"
        actors = [actor(10, path, spawn_x=1, spawn_y=2, spawn_z=3), actor(10, path, 2, "dormant"),
                  actor(10, path, 4, channel_index=7), actor(10, None, 6, "close", channel_index=7)]
        fields = [field("ReplicatedMovement", 5, 10, '{"location":{"x":4,"y":5,"z":6}}'),
                  field("ReplicatedMovement", 6, 10, '{"location":{"x":4,"y":5,"z":false}}')]
        source = Export.open(export(self.root, fields=fields, actors=actors))
        effect, = active_effects.build(source).records
        self.assertEqual((effect["effect_type"], effect["duration_ms"], effect["spawn_z"]), ("smoke", 5, 3))
        good, bad = active_effects.tracks(source).records
        self.assertEqual(good["x"], 4)
        self.assertIsNone(bad.get("x"))
