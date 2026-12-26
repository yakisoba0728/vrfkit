"""Round, owner, slot, death and score evidence for resource writes."""
from __future__ import annotations

import struct
from types import SimpleNamespace
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from ability_bindings import Loadout, Rounds
from combat_actors import Roster
from movement_evidence import Actors
from resource_history import History
from resource_intervals import Amounts
from resource_links import Context
from test_ability_bindings import DECL, event, row as slot, single
from test_ability_resources import BUILD, PATH, REGISTRY, SIGNATURE, opening
from test_combat_actors import ACTORS, REGISTRY as STATS, declarations, row as person
from test_resource_history import sample
from wire_fixtures import packed


def owner(guid=80, **changes):
    row = dict(person(90, "Owner", guid, tm=1100, pk=9), actor_net_guid=20, group_path=PATH, channel_index=4)
    return {**row, **changes}


def death(ms, who=80, victim=36, **changes):
    literal = "EReplayEventGroup::CharacterDeath"
    name = literal.encode()+b"\0"
    clock = struct.pack("<f", ms / 1000)
    data = struct.pack("<IIIi", 8, who, victim, len(name)) + name + clock
    ev = dict(group="characterDeath", time1=ms, payload_tag=8, payload_name=literal, payload_size=len(data),
              word0=who, word1=victim, raw_payload=data, payload_seconds=struct.unpack("<f", clock)[0])
    return {**ev, **changes}


def cast(i, *, actor=80, state=90, t=1500, number=0, index=3):
    return dict(cast_index=i, source_character_net_guid=actor, source_player_state_net_guid=state,
                first_seen_ms=t, values=dict(round=number, slot=index))


def context(*, reciprocal=True, bound=True, assigned=True, cls=PATH):
    actors = Actors([ACTORS[3], ACTORS[4], dict(opening(), class_path=cls)])
    declared = {**declarations(), **DECL, PATH: {11: ("Owner", 1022089157)}}
    registry = {**STATS, **REGISTRY, 14: ("InventoryComponent", 80)}
    roster = Roster(BUILD, declared, registry, actors)
    roster.observe(0, person(80, "PlayerState", 90))
    if reciprocal:
        roster.observe(1, person(90, "SpawnedCharacter", 80))
    stream = SimpleNamespace(roster=roster, slots=Loadout(roster))
    if bound:
        for i, row in enumerate([slot(), single(20)], 2):
            stream.slots.observe(i, dict(row, actor_net_guid=80, channel_index=7, time_ms=1050, packet_id=8))
    x = Context(stream, Rounds([event(), event(4000, 1)]))
    if assigned:
        x.owner(4, owner())
    return x


def compare(ctx, *rows):
    history = History(rows or [sample(9, t=1500)], ctx.stream.roster.actors)
    return list(ctx.compare(history, Amounts(history)))


class Links(unittest.TestCase):
    def test_resource_owner_rejects_an_equal_floating_point_channel(self):
        ctx = context()
        record = ctx.owner(5, owner(channel_index=4.))
        self.assertEqual(record["status"], "resource_owner")
        self.assertIsNone(compare(ctx)[0]["owner_net_guid"])

    def test_references_must_precede_a_write_in_every_coordinate(self):
        for i, kw in ((9, {}), (10, {}), (8, dict(time_ms=1501)), (8, dict(packet_id=11))):
            ctx = context(assigned=False)
            ctx.owner(i, owner(**kw))
            self.assertIsNone(compare(ctx)[0]["owner_row_ordinal"])
        ctx = context()
        ctx.owner(8, owner(0))
        data, = compare(ctx)
        self.assertEqual(data["owner_row_ordinal"], 8)
        self.assertEqual(data["owner_net_guid"], 0)
        self.assertIsNone(data["body"])
        self.assertIsNone(data["inventory"])

    def test_damaged_or_unrelated_owner_clears_the_prior_binding(self):
        for bad in (dict(handle=10), dict(field_name="Instigator"), dict(compatible_checksum=0),
                    dict(object_net_guid=22), dict(group_path="wrong"), dict(channel_index=7), dict(packet_id=7),
                    dict(value_f64=0.), dict(value_i64=None), dict(value_i64=82), dict(raw_bits=packed(84))):
            ctx = context()
            data = ctx.owner(5, owner(**bad))
            self.assertNotEqual(data["status"], "decoded")
            self.assertIsNone(data["value"])
            self.assertEqual(data["raw_bits_hex"], owner(**bad)["raw_bits"].hex())
            self.assertIsNone(compare(ctx)[0]["owner_net_guid"])
        self.assertIsNone(compare(context(cls="wrong"))[0]["owner_net_guid"])
        ctx = context()
        ctx.stream.roster.declared[PATH][13] = ("Instigator", 220456479)
        self.assertEqual(ctx.owner(5, owner(field_name="Instigator", handle=13,
                                           compatible_checksum=220456479))["status"], "resource_owner")
        self.assertIsNone(compare(ctx)[0]["owner_net_guid"])

    def test_match_requires_earlier_owner_reciprocal_body_inventory_round_and_slot(self):
        x = context()
        for i, kw in enumerate(({}, dict(actor=82), dict(state=92), dict(t=1501), dict(number=1), dict(index=4),
                                dict(t=3500), {}, dict(state=None), dict(actor=None))):
            x.cast(cast(i, **kw))
        row, = compare(x)
        self.assertEqual(row["resource_row_ordinal"], 9)
        self.assertEqual(row["owner_net_guid"], 80)
        self.assertEqual(row["owner_row_ordinal"], 4)
        self.assertEqual(row["body"]["player_state_net_guid"], 90)
        self.assertEqual(row["inventory"]["slot"], 3)
        self.assertEqual(row["inventory"]["contents_row_ordinal"], 3)
        self.assertEqual(row["round"], 0)
        self.assertEqual(row["round_event_row_ordinal"], 0)
        self.assertEqual(row["casts"], [0, 7])
        self.assertEqual(row["shifted_casts"], [6])
        self.assertIsNone(row["signature"])
        for kw in (dict(bound=False), dict(assigned=False), dict(reciprocal=False)):
            ctx = context(**kw)
            ctx.cast(cast(0))
            self.assertEqual(compare(ctx)[0]["casts"], [])
        x.cast(cast(24, t=4000, number=1))
        edge, = compare(x, sample(8, t=4000))
        self.assertIsNone(edge["round"])
        self.assertEqual(edge["casts"], [])

    def test_score_and_death_use_independent_round_scoped_evidence(self):
        ctx = context()
        for i, tm in enumerate((1449, 1450, 1499, 1500, 1501, 3495)):
            self.assertEqual(ctx.death(50+i, death(tm))["status"], "decoded")
        ctx.death(58, death(1492, who=36))
        ctx.death(59, death(1497, who=20))
        invalid = ctx.death(60, death(1498, word1=88))
        self.assertEqual(invalid["status"], "payload_words")
        start = ctx.score(5, person(90, "AggregateKills", 5, tm=1150, pk=10))
        self.assertIsNone(start["difference"])
        step = ctx.score(9, person(90, "AggregateKills", 6, tm=1500, pk=10))
        self.assertEqual((step["previous_row_ordinal"], step["difference"]), (5, 1))
        ctx.score(10, person(90, "AggregateKills", 7, tm=1501, pk=10))
        ctx.score(11, person(90, "AggregateKills", 8, tm=3500, pk=10))
        rows = [sample(12, SIGNATURE, 2, 0, t=1200), sample(13, SIGNATURE, 9, 1, t=1200),
                sample(17, SIGNATURE, 2, 1, t=1500), sample(18, t=1500), sample(19, SIGNATURE, 9, 0, t=1500),
                sample(20, SIGNATURE, 9, 1, t=4500), sample(21, SIGNATURE, 9, 0, t=4501)]
        links = compare(ctx, *rows)
        self.assertEqual(len(links), len(rows))
        self.assertIsNone(links[1]["same_round_as_previous"])
        self.assertTrue(links[4]["same_round_as_previous"])
        self.assertFalse(links[5]["same_round_as_previous"])
        self.assertEqual(links[5]["round"], 1)
        self.assertEqual(links[5]["round_event_row_ordinal"], 1)
        sig = links[4]["signature"]
        self.assertEqual(sig["amounts"], [dict(row_ordinal=17, object_net_guid=24, value=1, difference=1)])
        self.assertEqual(sig["score_rows"], [9])
        self.assertEqual(sig["shifted_score_rows"], [11])
        self.assertEqual([r["event_row_ordinal"] for r in sig["deaths"]], [51, 52, 53, 58, 59])
        self.assertEqual([r["lag_ms"] for r in sig["deaths"]], [50, 1, 0, 8, 3])
        self.assertEqual([r["owner_agrees"] for r in sig["deaths"]], [True, True, True, False, False])
        self.assertEqual(sig["shifted_deaths"], [dict(event_row_ordinal=55, lag_ms=5, owner_agrees=True)])

    def test_bad_score_stops_comparison_and_unresolved_bodies_do_not_acquire_credit(self):
        ctx = context()
        ctx.score(5, person(90, "AggregateKills", 2))
        bad = ctx.score(6, dict(person(90, "AggregateKills", 3), value_i64=4))
        self.assertNotEqual(bad["status"], "decoded")
        self.assertIsNone(ctx.score(7, person(90, "AggregateKills", 4))["difference"])
        bad = ctx.score(8, dict(person(90, "AggregateKills", 5), field_name="AggregateDeaths"))
        self.assertNotEqual(bad["status"], "decoded")
        self.assertIsNone(ctx.score(9, person(90, "AggregateKills", 6))["difference"])
        for ctx in (context(assigned=False), context(reciprocal=False)):
            ctx.death(3, death(1495))
            ctx.score(6, person(90, "AggregateKills", 6, tm=1500, pk=9))
            row, = compare(ctx, sample(10, SIGNATURE, 9, 1, t=1500))
            self.assertEqual(row["signature"]["score_rows"], [])
            self.assertIsNone(row["signature"]["deaths"][0]["owner_agrees"])

    def test_cross_round_death_and_non_counter_rows_cannot_supply_comparisons(self):
        ctx = context()
        ctx.death(50, death(3999))
        ctx.death(51, death(4000))
        ctx.death(52, death(4001))
        rows = [sample(7, h=5, t=1500), sample(8, val=0, value_i64=1, t=1500),
                sample(10, SIGNATURE, 9, 1, t=4002)]
        row, = compare(ctx, *rows)
        self.assertEqual(row["signature"]["deaths"], [dict(event_row_ordinal=52, lag_ms=1, owner_agrees=True)])
