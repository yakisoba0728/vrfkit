"""`extract_spike_interactions.py`: plant and defuse attempts with outcome and duration."""
from __future__ import annotations

import json
import struct
from collections import Counter

import pyarrow as pa
import pyarrow.parquet as pq

from support import ExportTestCase, read_parquet, replace_column_value
from wire_fixtures import FIELD_SCHEMA, field_row, packed
import extract_spike_interactions as spike
import extract_rounds

PS = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
EVENTS = "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C_ClassNetCache"
DEST = "/Game/GameModes/Bomb/BombDestination.BombDestination_C_ClassNetCache"
BOMB_GROUP = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C"
TIMED_CLASS = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C"
A = {"ps": 10, "pawn": 100, "subject": "subject-a"}
B = {"ps": 20, "pawn": 200, "subject": "subject-b"}
CONTROLLER, COMPONENT = 46, 3074
SITE_A, SITE_B = 500, 501
BOMB_1, BOMB_2 = 600, 602
LOCATION = (1273.5, 4114.25, 98.125)
NAMES = {SITE_A: "BombDestination_A3", SITE_B: "BombDestination_B3"}
ROUNDS = [(1000, 0), (50000, 1)]


def row(t, packet, actor, group, name, **kw):
    return field_row(time_ms=t, packet_id=packet, actor_net_guid=actor, group_path=group,
                     field_name=name, **kw)


def rpc(t, packet, name, **kw):
    return row(t, packet, CONTROLLER, EVENTS, name, object_net_guid=COMPONENT, **kw)


def ref(t, packet, name, guid):
    """An object reference the exporter leaves untyped: the packed bits only."""
    bits = packed(guid)
    return rpc(t, packet, name, bit_count=8 * len(bits), raw_bits=bits)


def vector(location):
    return {"bit_count": 192, "raw_bits": struct.pack("<3d", *location),
            "value_str": "(" + ",".join(repr(v) for v in location) + ")"}


def start(t, packet, planter, **kw):
    return ref(t, packet, "BombPlantStartRPC.Planter", planter) if not kw else \
        [ref(t, packet, "BombPlantStartRPC.Planter", planter),
         rpc(t, packet, "BombPlantStartRPC.PlantSite", bit_count=2, raw_bits=bytes([kw["site"]]))]


def cancel(t, packet):
    return rpc(t, packet, "BombPlantCancelRPC", bit_count=9, raw_bits=b"\x00\x00")


def planted(t, packet, planter, location=LOCATION, site=None):
    rows = [rpc(t, packet, "BombPlantedRPC.PlantLocation", **vector(location)),
            rpc(t, packet, "BombPlantedRPC.BombPlanter", value_i64=planter, bit_count=16)]
    if site is not None:
        rows.append(rpc(t, packet, "BombPlantedRPC.PlantSite", value_i64=site, bit_count=2))
    return rows


def effect(t, packet, destination=SITE_A, location=LOCATION):
    return row(t, packet, destination, DEST, spike.SITE_EFFECT, **vector(location))


def bomb(t, packet, actor, name, **kw):
    return row(t, packet, actor, BOMB_GROUP, name, **kw)


def defuse_state(t, packet, state, actor=BOMB_1, defuser=None):
    rows = [bomb(t, packet, actor, "BombDefuseState", value_i64=state, bit_count=2)]
    if defuser is not None:
        rows.append(bomb(t, packet, actor, "CurrentDefuser", value_i64=defuser, bit_count=16))
    return rows


def flat(*parts):
    out = []
    for part in parts:
        out.extend(flat(*part) if isinstance(part, list) else [part])
    return out


class SpikeFixture(ExportTestCase):
    def base_rows(self):
        return [row(1, 1, p["ps"], PS, "SpawnedCharacter", value_i64=p["pawn"], bit_count=16)
                for p in (A, B)]

    def write(self, rows, *, net_guids=None, spawns=None, rounds=ROUNDS):
        pq.write_table(pa.Table.from_pylist(sorted(rows, key=lambda r: (r["time_ms"], r["packet_id"])),
                                            schema=FIELD_SCHEMA), self.export / "fields.parquet")
        names = NAMES if net_guids is None else net_guids
        pq.write_table(pa.table({"net_guid": pa.array(list(names), pa.uint32()),
                                 "path": list(names.values())}), self.export / "net_guids.parquet")
        spawns = {BOMB_1: 6000, BOMB_2: 56000} if spawns is None else spawns
        pq.write_table(pa.table({
            "actor_net_guid": pa.array(list(spawns), pa.uint32()), "event": ["open"] * len(spawns),
            "time_ms": pa.array(list(spawns.values()), pa.uint32()),
            "class_path": [TIMED_CLASS] * len(spawns)}), self.export / "actors.parquet")
        pq.write_table(pa.table({
            "group": ["roundStarted"] * len(rounds), "time1": pa.array([t for t, _ in rounds], pa.uint32()),
            "word0": pa.array([n for _, n in rounds], pa.uint32())}), self.export / "events.parquet")
        manifest = {"replay_build": "++Ares-Core+release-test",
                    "players": [{"actor_net_guid": p["ps"], "subject": p["subject"],
                                 "character_net_guid": p["pawn"], "character_net_guids": [p["pawn"]]}
                                for p in (A, B)]}
        (self.export / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
        return self.export

    def actor_rows(self, *rows, channels=None):
        """Open, dormant and close rows in physical order."""
        columns = list(zip(*rows))
        table = pa.table({
            "actor_net_guid": pa.array(columns[0], pa.uint32()), "event": list(columns[1]),
            "time_ms": pa.array(columns[2], pa.uint32()), "packet_id": pa.array(columns[3], pa.uint32()),
            "class_path": list(columns[4])})
        if channels is not None:
            table = table.append_column("channel_index", pa.array(channels, pa.uint32()))
        pq.write_table(table, self.export / "actors.parquet")

    def build(self, *parts, **kw):
        return spike.build(self.write([*self.base_rows(), *flat(*parts)], **kw))

    def assert_round_starts(self, expected, restarts=0, instant=0):
        counts = Counter()
        fields = extract_rounds._read_fields(self.export, {}, counts)
        self.assertEqual(sorted(fields.taps), expected)
        self.assertEqual(counts["defuse restarts recovered from paired RPCs"], restarts)
        self.assertEqual(counts["same-millisecond defuse taps recovered from paired RPCs"], instant)


class PlantTests(SpikeFixture):
    def test_spike_field_labels_must_be_text_even_for_empty_exports(self):
        for key in ("group_path", "field_name"):
            for rows in ([], [start(2000, 10, A["pawn"])]):
                path = self.write(rows) / "fields.parquet"
                fields = read_parquet(path)
                labels = fields[key].cast(pa.binary())
                pq.write_table(fields.set_column(fields.schema.get_field_index(key), key, labels), path)
                with self.subTest(key=key, size=len(rows)), self.assertRaisesRegex(spike.InputError, key):
                    spike.build(self.export)

    def test_player_history_shares_the_scan_with_a_bounded_fallback(self):
        source = self.write([*self.base_rows(), start(2000, 10, A["pawn"])])
        self.assert_shared_bodies(spike.build, source)

    def test_a_start_closed_by_a_cancel_is_a_cancelled_attempt_with_its_duration(self):
        document = self.build(start(2000, 10, A["pawn"]), cancel(2450, 20))
        plant = document["plant_attempts"][0]
        self.assertEqual((plant["outcome"], plant["duration_ms"], plant["planter_net_guid"]),
                         ("cancelled", 450, A["pawn"]))
        self.assertEqual((plant["subject"], plant["round_number"]), ("subject-a", 0))
        self.assertIsNone(plant["plant_x"])
        self.assertEqual(document["counts"]["bomb RPC object references read from raw bits"], 1)

    def test_a_plant_names_its_site_from_the_replicated_site_and_default_a(self):
        document = self.build(start(2000, 10, A["pawn"]), effect(6000, 30), planted(6000, 31, A["pawn"]))
        plant = document["plant_attempts"][0]
        self.assertEqual((plant["outcome"], plant["duration_ms"]), ("planted", 4000))
        self.assertEqual((plant["site"], plant["site_index"], plant["destination_net_guid"],
                          plant["destination_path"]), ("A", 0, SITE_A, "BombDestination_A3"))
        self.assertEqual((plant["plant_x"], plant["plant_y"], plant["plant_z"]), LOCATION)
        self.assertEqual((plant["bomb_net_guid"], plant["bomb_planter_net_guid"]), (BOMB_1, A["pawn"]))
        self.assertIsNone(plant["plant_site_param"], "an unsent default enum is null, not 0")
        self.assertEqual((plant["observed_site_index"], plant["site_source"], plant["destination_site"]),
                         (None, "omitted", "A"))
        self.assertEqual(document["counts"]["plant sites from default A"], 1)
        self.assertEqual(document["summary"]["plants_by_site"], {"A": 1})

    def test_the_replicated_site_parameter_names_the_site_and_cross_checks_the_destination(self):
        document = self.build(start(2000, 10, A["pawn"]), effect(6000, 30, SITE_B),
                              planted(6000, 31, A["pawn"], site=1))
        plant = document["plant_attempts"][0]
        self.assertEqual((plant["site"], plant["site_index"], plant["plant_site_param"]), ("B", 1, 1))
        self.assertEqual(document["counts"]["plant site sources disagree"], 0)
        self.assertEqual(document["counts"]["BombDestination name disagrees with plant_site"], 0)
        document = self.build(start(2000, 10, A["pawn"]), planted(6000, 31, A["pawn"], site=1))
        self.assertEqual(document["plant_attempts"][0]["site"], "B")
        self.assertEqual(document["counts"]["plants without a site effect"], 1)

    def test_a_destination_name_that_contradicts_the_replicated_site_is_counted_not_used(self):
        document = self.build(start(2000, 10, A["pawn"]), effect(6000, 30, SITE_A),
                              planted(6000, 31, A["pawn"], site=1))
        plant = document["plant_attempts"][0]
        self.assertEqual((plant["site"], plant["site_index"]), ("B", 1))
        self.assertEqual((plant["observed_site_index"], plant["site_source"], plant["destination_site"]),
                         (1, "rpc", "A"))
        self.assertFalse(plant["site_agrees_with_destination"])
        self.assertEqual(document["counts"]["plant site sources disagree"], 0)
        self.assertEqual(document["counts"]["BombDestination name disagrees with plant_site"], 1)

    def test_replicated_site_sources_that_disagree_leave_the_site_null_and_are_counted(self):
        document = self.build(start(2000, 10, A["pawn"]), effect(6000, 30, SITE_A),
                              planted(6000, 31, A["pawn"], site=1),
                              bomb(6000, 32, BOMB_1, "PlantedAtSite", value_i64=0, bit_count=2))
        plant = document["plant_attempts"][0]
        self.assertIsNone(plant["site"])
        self.assertIsNone(plant["site_index"])
        self.assertEqual(document["counts"]["plant site sources disagree"], 1)

    def test_an_empty_destination_registry_cannot_skip_path_type_validation(self):
        pq.write_table(pa.table({"net_guid": pa.array([], pa.uint32()), "path": pa.array([], pa.binary())}),
                       self.export / "net_guids.parquet")
        with self.assertRaisesRegex(ValueError, "string column for path"):
            spike._site_letters(self.export, {})

    def test_ambiguous_destination_paths_cannot_name_an_actor(self):
        self.write([*self.base_rows(), effect(6000, 30), *planted(6000, 31, A["pawn"])])
        pq.write_table(pa.table({"net_guid": [SITE_A] * 3,
                                 "path": ["BombDestination_B", "BombDestination_A", "BombDestination_B"]}),
                       self.export / "net_guids.parquet")
        doc = spike.build(self.export)
        plant, = doc["plant_attempts"]
        self.assertEqual((plant["site"], plant["destination_net_guid"], plant["destination_path"]),
                         ("A", SITE_A, None))
        self.assertEqual(doc["counts"]["BombDestination GUIDs named two paths"], 1)
        self.assertEqual(doc["counts"]["BombDestination name disagrees with plant_site"], 0)

    def test_a_bomb_and_an_effect_cannot_be_claimed_by_two_plants(self):
        doc = self.build(effect(6000, 30), planted(6000, 31, A["pawn"]), planted(6000, 32, B["pawn"]))
        self.assertEqual([(p["bomb_net_guid"], p["destination_net_guid"]) for p in doc["plant_attempts"]],
                         [(None, None)] * 2)
        counts = doc["counts"]
        self.assertEqual((counts["plants without a site effect"], counts["plants without a bomb actor"],
                          counts["site effects not matched to a plant"]), (2, 2, 1))

    def test_a_new_round_never_completes_an_earlier_plant_attempt(self):
        doc = self.build(start(2000, 10, A["pawn"]), planted(56000, 120, B["pawn"]))
        self.assertEqual([(p["round_number"], p["outcome"], p["duration_ms"])
                          for p in doc["plant_attempts"]], [(0, "open_at_end", None), (1, "planted", None)])
        self.assertEqual(doc["counts"]["plants without an open start"], 1)

    def test_an_effect_at_the_same_time_but_another_location_is_not_matched(self):
        document = self.build(start(2000, 10, A["pawn"]),
                              effect(6000, 30, location=(1.0, 2.0, 3.0)), planted(6000, 31, A["pawn"]))
        self.assertEqual(document["plant_attempts"][0]["site"], "A")
        c = document["counts"]
        self.assertEqual((c["plants without a site effect"], c["site effects not matched to a plant"]), (1, 1))

    def test_a_destination_the_net_guids_do_not_name_keeps_a_null_path_and_is_counted(self):
        document = self.build(start(2000, 10, A["pawn"]), effect(6000, 30, 999),
                              planted(6000, 31, A["pawn"]), )
        plant = document["plant_attempts"][0]
        self.assertEqual((plant["site"], plant["destination_net_guid"], plant["destination_path"]),
                         ("A", 999, None))
        self.assertEqual(document["counts"]["destination effects of an actor without a site name"], 1)

    def test_a_path_with_no_letter_is_a_destination_without_a_site_name(self):
        document = self.build(start(2000, 10, A["pawn"]), effect(6000, 30), planted(6000, 31, A["pawn"]),
                              net_guids={SITE_A: "BombDestination_"})
        self.assertEqual(document["plant_attempts"][0]["site"], "A")
        self.assertEqual(document["counts"]["destination effects of an actor without a site name"], 1)

    def test_two_destinations_sharing_a_letter_are_counted_not_merged(self):
        document = self.build(start(2000, 10, A["pawn"]), effect(6000, 30), planted(6000, 31, A["pawn"]),
                              net_guids={SITE_A: "BombDestination_A_0", SITE_B: "BombDestination_A_0"})
        self.assertEqual(document["counts"]["site letters named by more than one destination"], 1)
        self.assertEqual(document["plant_attempts"][0]["destination_net_guid"], SITE_A)

    def test_a_start_followed_by_a_start_supersedes_the_first(self):
        document = self.build(start(2000, 10, A["pawn"]), start(2300, 12, B["pawn"]), cancel(2500, 14))
        first, second = document["plant_attempts"]
        self.assertEqual((first["outcome"], first["duration_ms"]), ("superseded", 300))
        self.assertEqual((second["outcome"], second["subject"]), ("cancelled", "subject-b"))
        self.assertEqual(document["counts"]["plant starts superseded by another start"], 1)

    def test_a_cancel_with_no_open_start_makes_no_attempt_and_is_counted(self):
        document = self.build(cancel(2000, 10))
        self.assertEqual(document["plant_attempts"], [])
        self.assertEqual(document["counts"]["plant cancels without an open start"], 1)

    def test_a_plant_with_no_open_start_keeps_its_own_fields_and_a_null_start(self):
        document = self.build(effect(6000, 30), planted(6000, 31, A["pawn"]))
        plant = document["plant_attempts"][0]
        self.assertEqual((plant["outcome"], plant["start_time_ms"], plant["duration_ms"]),
                         ("planted", None, None))
        self.assertEqual((plant["site"], plant["subject"]), ("A", "subject-a"))
        self.assertEqual(document["counts"]["plants without an open start"], 1)

    def test_a_plant_by_another_player_than_the_open_start_is_counted(self):
        document = self.build(start(2000, 10, A["pawn"]), planted(6000, 31, B["pawn"]))
        plant = document["plant_attempts"][0]
        self.assertEqual((plant["planter_net_guid"], plant["bomb_planter_net_guid"], plant["subject"]),
                         (A["pawn"], B["pawn"], "subject-b"))
        self.assertEqual(document["counts"]["plants by another player than the open start"], 1)

    def test_a_bare_raw_fallback_row_does_not_open_a_second_plant_call(self):
        document = self.build(start(2000, 10, A["pawn"]), effect(6000, 30),
                              planted(6000, 31, A["pawn"]),
                              rpc(6000, 31, "BombPlantedRPC", bit_count=8, raw_bits=b"\x00"))
        self.assertEqual(len(document["plant_attempts"]), 1)
        self.assertEqual(document["plant_attempts"][0]["outcome"], "planted")
        self.assertEqual(document["counts"]["plant RPC calls"], 2)

    def test_a_start_that_is_never_closed_is_open_at_the_end(self):
        document = self.build(start(2000, 10, A["pawn"]))
        plant = document["plant_attempts"][0]
        self.assertEqual((plant["outcome"], plant["end_time_ms"], plant["duration_ms"]),
                         ("open_at_end", None, None))
        self.assertEqual(document["counts"]["plant attempts still open at the end"], 1)

    def test_a_repeated_planter_in_one_packet_is_two_starts_not_an_overwrite(self):
        document = self.build(ref(2000, 10, "BombPlantStartRPC.Planter", A["pawn"]),
                              ref(2000, 10, "BombPlantStartRPC.Planter", B["pawn"]))
        self.assertEqual([p["planter_net_guid"] for p in document["plant_attempts"]],
                         [A["pawn"], B["pawn"]])
        self.assertEqual(document["counts"]["bomb RPC calls sharing a packet"], 1)

    def test_the_site_parameter_of_a_start_and_a_cancel_is_kept_as_sent(self):
        document = self.build(start(2000, 10, A["pawn"], site=1),
                              rpc(2400, 12, "BombPlantCancelRPC.PlantSite", bit_count=2, raw_bits=b"\x01"))
        plant = document["plant_attempts"][0]
        self.assertEqual((plant["start_site_param"], plant["end_site_param"]), (1, 1))

    def test_a_vector_with_no_typed_string_is_read_from_its_bits_and_counted(self):
        raw = rpc(6000, 31, "BombPlantedRPC.PlantLocation", bit_count=192,
                  raw_bits=struct.pack("<3d", *LOCATION))
        document = self.build(start(2000, 10, A["pawn"]), raw,
                              rpc(6000, 31, "BombPlantedRPC.BombPlanter", value_i64=A["pawn"], bit_count=16))
        self.assertEqual(document["plant_attempts"][0]["plant_x"], LOCATION[0])
        self.assertEqual(document["counts"]["vector rows read from raw bits"], 1)

    def test_a_vector_whose_typed_and_raw_values_differ_is_counted(self):
        bad = rpc(6000, 31, "BombPlantedRPC.PlantLocation", bit_count=192,
                  raw_bits=struct.pack("<3d", 9.0, 9.0, 9.0), value_str="(1.0,2.0,3.0)")
        document = self.build(start(2000, 10, A["pawn"]), bad)
        self.assertEqual(document["counts"]["vector rows where typed and raw disagree"], 1)

    def test_disputed_plant_coordinates_are_unusable(self):
        for label, fields in (
            ("one coordinate", dict(vector(LOCATION), value_str="(1273.5,4114.25,98.126)")),
            ("signed zero", dict(vector((0., 0., 0.)), value_str="(-0,0,0)")),
            ("bit count", dict(vector(LOCATION), bit_count=64)),
            ("truncated", dict(vector(LOCATION), raw_bits=struct.pack("<d", LOCATION[0]))),
            ("malformed text", dict(vector(LOCATION), value_str="(1,2)")),
        ):
            with self.subTest(label):
                bad = rpc(6000, 31, "BombPlantedRPC.PlantLocation", **fields)
                document = self.build(start(2000, 10, A["pawn"]), bad)
                plant = document["plant_attempts"][0]
                self.assertEqual(tuple(plant["plant_" + k] for k in "xyz"), (None,) * 3)
                c = document["counts"]
                self.assertEqual((c["vector rows where typed and raw disagree"],
                                  c["vector rows with a non-finite value"],
                                  c["vector rows read from raw bits"]), (1, 0, 0))

    def test_matching_signed_zero_and_short_decimals_keep_their_bits(self):
        raw = struct.pack("<3d", -0., -7836.03076171875, 0.1)
        point = rpc(6000, 31, "BombPlantedRPC.PlantLocation", bit_count=192,
                    raw_bits=raw, value_str="(-0,-7836.03076171875,0.1)")
        document = self.build(start(2000, 10, A["pawn"]), point)
        plant = document["plant_attempts"][0]
        self.assertEqual(struct.pack("<3d", plant["plant_x"], plant["plant_y"], plant["plant_z"]), raw)
        self.assertEqual(document["counts"]["vector rows where typed and raw disagree"], 0)

    def test_a_non_finite_vector_is_counted_and_not_used(self):
        nan = float("nan")
        document = self.build(start(2000, 10, A["pawn"]),
                              planted(6000, 31, A["pawn"], location=(nan, nan, nan)))
        plant = document["plant_attempts"][0]
        self.assertEqual((plant["plant_x"], plant["plant_y"], plant["plant_z"]), (None, None, None))
        c = document["counts"]
        self.assertEqual((c["vector rows with a non-finite value"],
                          c["vector rows where typed and raw disagree"],
                          c["vector rows read from raw bits"]), (1, 0, 0))

    def test_a_non_finite_raw_vector_without_a_typed_value_is_counted(self):
        raw = rpc(6000, 31, "BombPlantedRPC.PlantLocation", bit_count=192,
                  raw_bits=struct.pack("<3d", float("inf"), 0.0, 0.0))
        document = self.build(start(2000, 10, A["pawn"]), raw,
                              rpc(6000, 31, "BombPlantedRPC.BombPlanter", value_i64=A["pawn"], bit_count=16))
        plant = document["plant_attempts"][0]
        self.assertEqual((plant["plant_x"], plant["plant_y"], plant["plant_z"]), (None, None, None))
        c = document["counts"]
        self.assertEqual((c["vector rows with a non-finite value"],
                          c["vector rows read from raw bits"]), (1, 0))

    def test_a_reference_that_is_no_body_has_a_null_subject_and_is_counted(self):
        document = self.build(start(2000, 10, 777), cancel(2450, 20))
        self.assertIsNone(document["plant_attempts"][0]["subject"])
        self.assertEqual(document["counts"]["plant attempts without a player body"], 1)

    def test_an_unknown_bomb_rpc_and_an_unknown_member_are_counted_not_dropped(self):
        document = self.build(rpc(2000, 10, "BombDefuseFutureRPC.ShooterCharacter", bit_count=16),
                              rpc(2000, 11, "BombPlantStartRPC.Mystery", bit_count=8))
        c = document["counts"]
        self.assertEqual((c["bomb RPC unrecognised calls"], c["bomb RPC unrecognised members"]), (1, 1))

    def test_kill_notifications_are_never_plant_or_defuse_outcomes(self):
        doc = self.build(start(1500, 9, A["pawn"]), ref(2000, 10, "BombPlanterKilledRPC.Planter", A["pawn"]),
                         ref(2200, 11, "BombDefuserKilledRPC.ShooterCharacter", B["pawn"]))
        self.assertEqual(doc["plant_attempts"][0]["outcome"], "open_at_end")
        self.assertEqual(doc["defuse_attempts"], [])
        self.assertEqual(doc["counts"]["planter killed notifications"], 1)
        self.assertEqual(doc["counts"]["defuser killed notifications"], 1)
        self.assertEqual(doc["counts"]["bomb RPC unrecognised calls"], 0)

    def test_an_ambiguous_bomb_property_is_not_evidence_for_the_omitted_default(self):
        for param in (None, 2):
            with self.subTest(param=param):
                document = self.build(planted(6000, 31, A["pawn"], site=param),
                                      bomb(6000, 32, BOMB_1, "PlantedAtSite", value_i64=1),
                                      spawns={BOMB_1: 6000, BOMB_2: 6000})
                plant, = document["plant_attempts"]
                self.assertIsNone(plant["bomb_net_guid"])
                self.assertIsNone(plant["planted_at_site_property"])
                self.assertEqual(plant["site_index"], param)
                self.assertEqual(document["counts"]["plant sites from default A"], 0)
                self.assertEqual(document["counts"]["plants without a bomb actor"], 1)

    def test_an_explicit_bomb_site_cannot_turn_into_two_default_sites(self):
        document = self.build(planted(6000, 30, A["pawn"]), planted(6000, 31, B["pawn"]),
                              bomb(6000, 32, BOMB_1, "PlantedAtSite", value_i64=2))
        self.assertEqual([plant["site_index"] for plant in document["plant_attempts"]], [None, None])
        self.assertEqual(document["counts"]["plant sites from default A"], 0)

    def test_a_bomb_actor_is_linked_only_when_exactly_one_spawned_at_the_plant_time(self):
        document = self.build(start(2000, 10, A["pawn"]), effect(6000, 30), planted(6000, 31, A["pawn"]),
                              spawns={BOMB_1: 6000, BOMB_2: 6000})
        self.assertIsNone(document["plant_attempts"][0]["bomb_net_guid"])
        self.assertEqual(document["counts"]["plants without a bomb actor"], 1)

    def test_the_planted_at_site_property_is_kept_and_names_the_site(self):
        document = self.build(start(2000, 10, A["pawn"]), effect(6000, 30), planted(6000, 31, A["pawn"]),
                              bomb(6000, 32, BOMB_1, "PlantedAtSite", value_i64=1, bit_count=2))
        plant = document["plant_attempts"][0]
        self.assertEqual((plant["planted_at_site_property"], plant["site"], plant["site_index"]),
                         (1, "B", 1))
        self.assertEqual(document["counts"]["plant site sources disagree"], 0)
        self.assertEqual(document["counts"]["BombDestination name disagrees with plant_site"], 1)

    def test_an_unusable_planted_at_site_property_does_not_default_to_a(self):
        document = self.build(start(2000, 10, A["pawn"]), planted(6000, 31, A["pawn"]),
                              bomb(6000, 32, BOMB_1, "PlantedAtSite", bit_count=0, raw_bits=b""))
        plant = document["plant_attempts"][0]
        self.assertIsNone(plant["planted_at_site_property"])
        self.assertIsNone(plant["site"])
        self.assertEqual(document["counts"]["plant sites from default A"], 0)
        self.assertEqual(document["counts"]["TimedBomb rows without a usable value"], 1)

    def test_repeated_planted_at_site_values_leave_the_site_null(self):
        document = self.build(start(2000, 10, A["pawn"]), planted(6000, 31, A["pawn"]),
                              bomb(6000, 32, BOMB_1, "PlantedAtSite", value_i64=1, bit_count=2),
                              bomb(6000, 33, BOMB_1, "PlantedAtSite", value_i64=2, bit_count=2))
        plant = document["plant_attempts"][0]
        self.assertIsNone(plant["planted_at_site_property"])
        self.assertIsNone(plant["site"])
        self.assertEqual(document["counts"]["plant site sources disagree"], 1)
        self.assertEqual(document["counts"]["plant sites from default A"], 0)


class DefuseTests(SpikeFixture):
    def test_unreadable_progress_cannot_prove_a_same_frame_restart(self):
        for value in (float("nan"), float("inf"), None):
            with self.subTest(value=value):
                doc = self.build(
                    defuse_state(6000, 50, 1, defuser=A["pawn"]),
                    rpc(6400, 53, "BombDefuseStopRPC", bit_count=0),
                    ref(6400, 54, "BombDefuseStartRPC.Defuser", A["pawn"]),
                    bomb(6400, 55, BOMB_1, "DefuseProgress", value_f64=value),
                    defuse_state(6900, 56, 2))
                self.assertEqual(doc["counts"]["defuse restarts recovered from paired RPCs"], 0)
                self.assertEqual([a["duration_ms"] for a in doc["defuse_attempts"]], [900])
                counter = ("TimedBomb rows without a usable value" if value is None
                           else "TimedBomb rows with a non-finite value")
                self.assertEqual(doc["counts"][counter], 1)

    def test_unreadable_section_and_timer_writes_invalidate_the_earlier_snapshot(self):
        document = self.build(
            bomb(6000, 48, BOMB_1, "CurrentDefuseSection", value_i64=1),
            bomb(6000, 49, BOMB_1, "TimeRemainingToExplode", value_f64=18.0),
            defuse_state(6100, 50, 1, defuser=A["pawn"]),
            bomb(6200, 51, BOMB_1, "CurrentDefuseSection", bit_count=0, raw_bits=b""),
            bomb(6300, 52, BOMB_1, "TimeRemainingToExplode", value_f64=float("nan")),
            defuse_state(6400, 53, 0), defuse_state(6500, 54, 1),
            bomb(6600, 55, BOMB_1, "TimeRemainingToExplode", value_f64=13.0),
            defuse_state(6700, 56, 2))
        first, second = document["defuse_attempts"]
        self.assertEqual([first["section_at_start"], first["time_remaining_at_start"]], [1, 18.0])
        self.assertEqual([first["section_at_end"], first["time_remaining_at_end"]], [None, None])
        self.assertEqual([second["section_at_start"], second["time_remaining_at_start"]], [None, None])
        self.assertEqual(second["time_remaining_at_end"], 13.0)

    def test_an_unreadable_post_completion_section_does_not_preserve_the_half(self):
        doc = self.build(defuse_state(6000, 50, 1),
                         bomb(6500, 51, BOMB_1, "CurrentDefuseSection", value_i64=1),
                         defuse_state(6700, 52, 2),
                         bomb(6700, 52, BOMB_1, "CurrentDefuseSection", bit_count=0, raw_bits=b""))
        attempt, = doc["defuse_attempts"]
        self.assertEqual(attempt["sections_written"], [1])
        self.assertIsNone(attempt["section_at_end"])

    def test_an_attributed_reference_cannot_also_name_the_next_start(self):
        for state in (1, 2):
            with self.subTest(state=state):
                doc = self.build(defuse_state(6000, 50, state, defuser=A["pawn"]), defuse_state(6000, 50, 1))
                self.assertEqual([row["subject"] for row in doc["defuse_attempts"]], ["subject-a", None])

    def test_a_cancelled_attempt_keeps_its_duration_progress_and_time_remaining(self):
        document = self.build(
            bomb(5900, 49, BOMB_1, "TimeRemainingToExplode", value_f64=40.0, bit_count=64),
            defuse_state(6000, 50, 1, defuser=A["pawn"]),
            bomb(6100, 51, BOMB_1, "DefuseProgress", value_f64=0.25, bit_count=64),
            bomb(6200, 52, BOMB_1, "DefuseProgress", value_f64=0.75, bit_count=64),
            bomb(6300, 53, BOMB_1, "TimeRemainingToExplode", value_f64=39.0, bit_count=64),
            defuse_state(6400, 54, 0, defuser=0), spawns={BOMB_1: 5800})
        attempt = document["defuse_attempts"][0]
        self.assertEqual((attempt["outcome"], attempt["duration_ms"], attempt["defuser_net_guid"]),
                         ("cancelled", 400, A["pawn"]))
        self.assertEqual((attempt["progress_first"], attempt["progress_last"], attempt["progress_max"],
                          attempt["progress_writes"]), (0.25, 0.75, 0.75, 2))
        self.assertEqual((attempt["time_remaining_at_start"], attempt["time_remaining_at_end"]),
                         (40.0, 39.0))
        self.assertEqual((attempt["subject"], attempt["round_number"]), ("subject-a", 0))
        self.assertEqual(attempt["sections_written"], [])
        self.assertIsNone(attempt["section_at_start"])

    def test_stop_then_start_with_no_state_change_splits_before_progress(self):
        doc = self.build(
            defuse_state(6000, 50, 1, defuser=A["pawn"]),
            bomb(6100, 51, BOMB_1, "DefuseProgress", value_f64=0.25),
            bomb(6200, 52, BOMB_1, "CurrentDefuseSection", value_i64=1),
            rpc(6400, 53, "BombDefuseStopRPC", bit_count=0),
            ref(6400, 54, "BombDefuseStartRPC.Defuser", A["pawn"]),
            bomb(6400, 55, BOMB_1, "DefuseProgress", value_f64=0.5),
            defuse_state(6900, 56, 2),
            bomb(6900, 56, BOMB_1, "CurrentDefuseSection", value_i64=2))
        first, second = doc["defuse_attempts"]
        self.assertEqual((first["outcome"], first["duration_ms"], first["progress_last"],
                          first["end_packet_id"], first["sections_written"]), ("cancelled", 400, 0.25, 53, [1]))
        self.assertEqual((second["outcome"], second["duration_ms"], second["progress_first"],
                          second["start_packet_id"], second["section_at_start"], second["sections_written"]),
                         ("completed", 500, 0.5, 54, 1, [2]))
        self.assertEqual(doc["counts"]["defuse restarts recovered from paired RPCs"], 1)
        self.assertEqual(doc["counts"]["defuse start RPCs without an attempt"], 0)
        self.assertEqual([first["start_source"], second["start_source"]], ["state", "restart"])
        self.assert_round_starts([6000, 6400], restarts=1)

    def test_stop_start_stop_with_one_reset_reveals_a_second_zero_duration_hold(self):
        first = defuse_state(6000, 50, 1, defuser=A["pawn"])
        stop = rpc(6400, 53, "BombDefuseStopRPC", bit_count=0)
        start = ref(6400, 54, "BombDefuseStartRPC.Defuser", A["pawn"])
        final = dict(stop, packet_id=55)
        clock = bomb(6400, 56, BOMB_1, "TimeRemainingToExplode", value_f64=38.0)
        reset = defuse_state(6400, 56, 0, defuser=0)
        progress = bomb(6400, 56, BOMB_1, "DefuseProgress", value_f64=0.)
        doc = self.build(first, stop, start, final, clock, reset, progress)
        a, b = doc["defuse_attempts"]
        self.assertEqual((a["end_packet_id"], a["duration_ms"], a["outcome"]), (53, 400, "cancelled"))
        self.assertEqual((b["start_packet_id"], b["duration_ms"], b["outcome"]), (54, 0, "cancelled"))
        self.assertEqual((b["start_source"], b["subject"], b["progress_writes"]), ("instant", "subject-a", 0))
        self.assertEqual(doc["counts"]["same-millisecond defuses recovered from paired RPCs"], 1)
        self.assertEqual(doc["counts"]["defuse stop RPCs without an attempt end"], 0)
        for parts in ([dict(final, object_net_guid=12), clock, reset, progress],
                      [dict(final, bit_count=9), clock, reset, progress],
                      [final, clock, reset[:1], progress], [final, reset, progress],
                      [final, clock, reset, dict(progress, value_f64=0.2)],
                      [final, clock, reset, progress, progress], [final, clock, defuse_state(6400, 56, 2), progress]):
            with self.subTest(parts=parts):
                doc = self.build(first, stop, start, parts)
                self.assertEqual(len(doc["defuse_attempts"]), 1)
                self.assertEqual(doc["counts"]["same-millisecond defuses recovered from paired RPCs"], 0)

    def test_a_previous_bomb_pending_actor_close_does_not_obscure_progress_on_the_current_one(self):
        doc = self.build(
            defuse_state(6000, 40, 1, actor=BOMB_2, defuser=B["pawn"]),
            defuse_state(6200, 50, 1, defuser=A["pawn"]),
            rpc(6400, 53, "BombDefuseStopRPC", bit_count=0),
            ref(6400, 54, "BombDefuseStartRPC.Defuser", A["pawn"]),
            bomb(6400, 55, BOMB_1, "DefuseProgress", value_f64=0.5),
            defuse_state(6900, 56, 2), spawns={BOMB_1: 6000, BOMB_2: 5800})
        self.assertEqual([a["bomb_net_guid"] for a in doc["defuse_attempts"]], [BOMB_2, BOMB_1, BOMB_1])

    def test_ambiguous_or_explicit_defuse_boundaries_do_not_create_extra_attempts(self):
        stop = rpc(6400, 53, "BombDefuseStopRPC", bit_count=0)
        start = ref(6400, 54, "BombDefuseStartRPC.Defuser", A["pawn"])
        progress = bomb(6400, 55, BOMB_1, "DefuseProgress", value_f64=0.5)
        for rows in ([start], [stop, dict(start, object_net_guid=987)],
                     [stop, dict(start, packet_id=52)], [stop, start, start],
                     [stop, ref(6400, 54, "BombDefuseStartRPC.Defuser", B["pawn"])],
                     [stop, start, dict(progress, object_net_guid=204)],
                     [stop, start, dict(progress, actor_net_guid=BOMB_2)],
                     [stop, start, *defuse_state(6400, 55, 0)]):
            with self.subTest(rows=rows):
                doc = self.build(defuse_state(6000, 50, 1, defuser=A["pawn"]), rows, progress)
                self.assertEqual(len(doc["defuse_attempts"]), 1)
                self.assertEqual(doc["counts"]["defuse restarts recovered from paired RPCs"], 0)

    def test_a_completion_records_the_sections_and_the_defused_flag(self):
        document = self.build(
            defuse_state(6000, 50, 1, defuser=A["pawn"]),
            bomb(6500, 51, BOMB_1, "CurrentDefuseSection", value_i64=1, bit_count=32),
            bomb(7000, 52, BOMB_1, "BombHasBeenDefused", value_bool=True, bit_count=1),
            defuse_state(7000, 52, 2),
            bomb(7000, 52, BOMB_1, "CurrentDefuseSection", value_i64=2, bit_count=32))
        attempt = document["defuse_attempts"][0]
        self.assertEqual((attempt["outcome"], attempt["duration_ms"]), ("completed", 1000))
        self.assertEqual((attempt["sections_written"], attempt["section_at_end"]), ([1, 2], 2))
        self.assertTrue(attempt["bomb_has_been_defused"])

    def test_a_completion_packets_last_progress_belongs_to_the_attempt(self):
        document = self.build(
            defuse_state(6000, 50, 1, defuser=A["pawn"]),
            bomb(6500, 51, BOMB_1, "DefuseProgress", value_f64=3.0, bit_count=64),
            defuse_state(7000, 52, 2),
            bomb(7000, 52, BOMB_1, "DefuseProgress", value_f64=7.0, bit_count=64),
            bomb(7100, 53, BOMB_1, "DefuseProgress", value_f64=9.0, bit_count=64))
        attempt = document["defuse_attempts"][0]
        self.assertEqual((attempt["progress_last"], attempt["progress_max"], attempt["progress_writes"]),
                         (7.0, 7.0, 2))

    def test_a_cancel_packets_reset_is_not_the_attempts_progress(self):
        document = self.build(
            defuse_state(6000, 50, 1, defuser=A["pawn"]),
            bomb(6500, 51, BOMB_1, "DefuseProgress", value_f64=3.0, bit_count=64),
            defuse_state(6600, 52, 0),
            bomb(6600, 52, BOMB_1, "DefuseProgress", value_f64=0.0, bit_count=64))
        attempt = document["defuse_attempts"][0]
        self.assertEqual((attempt["progress_last"], attempt["progress_writes"]), (3.0, 1))

    def test_a_new_attempt_remembers_the_section_a_cancelled_one_reached(self):
        document = self.build(
            defuse_state(6000, 50, 1, defuser=A["pawn"]),
            bomb(6500, 51, BOMB_1, "CurrentDefuseSection", value_i64=1, bit_count=32),
            defuse_state(6800, 52, 0, defuser=0),
            defuse_state(7000, 54, 1, defuser=A["pawn"]), defuse_state(7500, 56, 2))
        first, second = document["defuse_attempts"]
        self.assertEqual((first["outcome"], first["sections_written"], first["section_at_end"]),
                         ("cancelled", [1], 1))
        self.assertEqual((second["section_at_start"], second["sections_written"]), (1, []))
        player = next(p for p in document["players"] if p["subject"] == "subject-a")
        self.assertEqual((player["defuses_cancelled"], player["cancelled_defuses_with_section_1"],
                          player["cancelled_defuse_durations_ms"], player["defuses_completed"]),
                         (1, 1, [800], 1))

    def test_a_start_while_open_supersedes_the_open_attempt(self):
        document = self.build(defuse_state(6000, 50, 1, defuser=A["pawn"]),
                              defuse_state(6300, 52, 1, defuser=B["pawn"]), defuse_state(6600, 54, 0))
        first, second = document["defuse_attempts"]
        self.assertEqual((first["outcome"], first["duration_ms"]), ("superseded", 300))
        self.assertEqual((second["outcome"], second["subject"]), ("cancelled", "subject-b"))
        self.assertEqual(document["counts"]["defuse starts that superseded an open attempt"], 1)

    def test_a_stop_with_no_open_attempt_is_counted_and_a_completion_with_none_is_kept(self):
        document = self.build(defuse_state(6000, 50, 0), defuse_state(6500, 52, 2, defuser=A["pawn"]))
        c = document["counts"]
        self.assertEqual((c["defuse state 0 without an open attempt"],
                          c["defuse state 2 without an open attempt"]), (1, 1))
        attempt, = document["defuse_attempts"]
        self.assertEqual((attempt["outcome"], attempt["start_time_ms"], attempt["duration_ms"]),
                         ("completed", None, None))

    def test_an_orphan_completion_keeps_the_defuser_written_after_it_in_the_same_packet(self):
        document = self.build(defuse_state(7000, 60, 2, defuser=A["pawn"]))
        attempt, = document["defuse_attempts"]
        self.assertEqual((attempt["defuser_net_guid"], attempt["subject"]),
                         (A["pawn"], "subject-a"))
        c = document["counts"]
        self.assertEqual((c["defuse attempts without a defuser"],
                          c["defuse attempts without a player body"]), (0, 0))

    def test_an_orphan_completion_does_not_inherit_a_defuser_from_an_earlier_packet(self):
        document = self.build(
            bomb(6000, 50, BOMB_1, "CurrentDefuser", value_i64=A["pawn"], bit_count=16),
            bomb(7000, 60, BOMB_1, "BombDefuseState", value_i64=2, bit_count=2))
        attempt, = document["defuse_attempts"]
        self.assertIsNone(attempt["defuser_net_guid"])

    def test_an_untyped_timed_bomb_reference_is_read_from_raw_bits_and_counted(self):
        bits = packed(A["pawn"])
        document = self.build(bomb(6000, 50, BOMB_1, "CurrentDefuser", bit_count=8 * len(bits), raw_bits=bits))
        self.assertEqual(document["counts"]["TimedBomb object references read from raw bits"], 1)

    def test_a_state_of_another_value_is_counted_not_guessed(self):
        document = self.build(defuse_state(6000, 50, 3))
        self.assertEqual(document["defuse_attempts"], [])
        self.assertEqual(document["counts"]["defuse states of another value"], 1)

    def test_an_attempt_still_open_at_the_end_has_no_end(self):
        document = self.build(defuse_state(6000, 50, 1, defuser=A["pawn"]))
        attempt = document["defuse_attempts"][0]
        self.assertEqual((attempt["outcome"], attempt["end_time_ms"], attempt["duration_ms"]),
                         ("open_at_end", None, None))
        self.assertEqual(document["counts"]["defuse attempts still open at the end"], 1)

    def test_same_packet_clears_invalidate_a_pending_defuser(self):
        for state in (1, 2):
            with self.subTest(state=state):
                doc = self.build(bomb(6000, 50, BOMB_1, "CurrentDefuser", value_i64=A["pawn"]),
                                 bomb(6000, 50, BOMB_1, "CurrentDefuser", value_i64=0),
                                 defuse_state(6000, 50, state))
                attempt, = doc["defuse_attempts"]
                self.assertEqual((attempt["defuser_net_guid"], attempt["subject"]), (None, None))
                self.assertEqual(doc["counts"]["defuse attempts without a defuser"], 1)

    def test_one_current_defuser_write_cannot_name_two_attempts_in_a_packet(self):
        for first in (defuse_state(6000, 50, 1, defuser=A["pawn"]),
                      [bomb(6000, 50, BOMB_1, "CurrentDefuser", value_i64=A["pawn"]),
                       defuse_state(6000, 50, 1)]):
            with self.subTest(first=first):
                doc = self.build(first, defuse_state(6000, 50, 0), defuse_state(6000, 50, 1))
                self.assertEqual([a["subject"] for a in doc["defuse_attempts"]], [A["subject"], None])

    def test_a_defuser_written_before_the_state_in_the_same_packet_is_used(self):
        document = self.build(bomb(6000, 50, BOMB_1, "CurrentDefuser", value_i64=A["pawn"], bit_count=16),
                              defuse_state(6000, 50, 1), defuse_state(6500, 52, 0))
        self.assertEqual(document["defuse_attempts"][0]["defuser_net_guid"], A["pawn"])

    def test_a_change_of_defuser_inside_an_attempt_is_counted_and_the_first_kept(self):
        document = self.build(defuse_state(6000, 50, 1, defuser=A["pawn"]),
                              bomb(6200, 51, BOMB_1, "CurrentDefuser", value_i64=B["pawn"], bit_count=16),
                              defuse_state(6500, 52, 0))
        self.assertEqual(document["defuse_attempts"][0]["defuser_net_guid"], A["pawn"])
        self.assertEqual(document["counts"]["defusers that changed within an attempt"], 1)

    def test_an_attempt_with_no_defuser_is_counted_and_has_no_subject(self):
        document = self.build(defuse_state(6000, 50, 1), defuse_state(6500, 52, 0))
        self.assertIsNone(document["defuse_attempts"][0]["subject"])
        c = document["counts"]
        self.assertEqual((c["defuse attempts without a defuser"], c["defuse attempts without a player body"]),
                         (1, 1))

    def test_two_bombs_keep_separate_attempts(self):
        document = self.build(defuse_state(6000, 50, 1, actor=BOMB_1, defuser=A["pawn"]),
                              defuse_state(6100, 51, 1, actor=BOMB_2, defuser=B["pawn"]),
                              defuse_state(6500, 52, 0, actor=BOMB_1), defuse_state(7100, 60, 2, actor=BOMB_2),
                              spawns={BOMB_1: 6000, BOMB_2: 6000})
        self.assertEqual([(a["bomb_net_guid"], a["outcome"]) for a in document["defuse_attempts"]],
                         [(BOMB_1, "cancelled"), (BOMB_2, "completed")])

    def test_a_defused_flag_outside_an_attempt_is_counted(self):
        document = self.build(bomb(6000, 50, BOMB_1, "BombHasBeenDefused", value_bool=True, bit_count=1))
        self.assertEqual(document["counts"]["BombHasBeenDefused outside an attempt"], 1)

    def test_an_untyped_state_is_read_from_its_bits(self):
        document = self.build(bomb(6000, 50, BOMB_1, "BombDefuseState", bit_count=2, raw_bits=b"\x01"),
                              bomb(6500, 52, BOMB_1, "BombDefuseState", bit_count=2, raw_bits=b"\x00"))
        self.assertEqual(document["defuse_attempts"][0]["outcome"], "cancelled")

    def test_a_state_of_the_wrong_width_is_counted_and_opens_nothing(self):
        document = self.build(bomb(6000, 50, BOMB_1, "BombDefuseState", bit_count=16, raw_bits=b"\x01\x00"))
        self.assertEqual(document["defuse_attempts"], [])
        self.assertEqual(document["counts"]["TimedBomb rows without a usable value"], 1)

    def test_non_finite_defuse_progress_and_time_remaining_are_counted_and_ignored(self):
        document = self.build(
            defuse_state(6000, 50, 1, defuser=A["pawn"]),
            bomb(6100, 51, BOMB_1, "DefuseProgress", value_f64=float("nan"), bit_count=64),
            bomb(6200, 52, BOMB_1, "DefuseProgress", bit_count=64,
                 raw_bits=struct.pack("<d", float("inf"))),
            bomb(6300, 53, BOMB_1, "TimeRemainingToExplode", value_f64=float("inf"), bit_count=64),
            defuse_state(6400, 54, 0))
        attempt = document["defuse_attempts"][0]
        self.assertEqual((attempt["progress_writes"], attempt["progress_first"],
                          attempt["progress_last"], attempt["progress_max"]), (0, None, None, None))
        self.assertEqual((attempt["time_remaining_at_start"], attempt["time_remaining_at_end"]),
                         (None, None))
        self.assertEqual(document["counts"]["TimedBomb rows with a non-finite value"], 3)


class BombCloseTests(SpikeFixture):
    @staticmethod
    def reading(time, packet, value):
        return bomb(time, packet, BOMB_1, "TimeRemainingToExplode",
                    raw_bits=struct.pack("<d", value), bit_count=64)

    def timed(self, *rows, site=None):
        self.write([*self.base_rows(), *flat(planted(6000, 39, A["pawn"], site=site), *rows)])
        self.actor_rows((BOMB_1, "open", 6000, 40, TIMED_CLASS), (BOMB_1, "close", 51000, 60, TIMED_CLASS))
        doc = spike.build(self.export)
        return doc["plant_attempts"][0]["clock"], doc["counts"]

    def test_start_stop_between_clock_writes_needs_an_active_bomb_and_character(self):
        init = bomb(6000, 40, BOMB_1, "BombInitializeComplete", raw_bits=bytes([1]), bit_count=1)
        before = self.reading(6010, 41, 44.99)
        start = ref(6020, 42, "BombDefuseStartRPC.Defuser", A["pawn"])
        stop = rpc(6020, 43, "BombDefuseStopRPC", bit_count=0)
        after = self.reading(6020, 44, 44.98)
        bomb_actor = BOMB_1, "open", 6000, 40, TIMED_CLASS
        player = A["pawn"], "open", 5500, 35, "/Game/Characters/Test/Test_PC.Test_PC_C"

        def report(rows, actors=(bomb_actor, player)):
            self.write([*self.base_rows(), *flat(*rows)])
            self.actor_rows(*actors)
            return spike.build(self.export)

        rows = [init, before, start, stop, after]
        result = report(rows)
        attempt, = result["defuse_attempts"]
        self.assertEqual((attempt["duration_ms"], attempt["start_packet_id"], attempt["end_packet_id"]), (0, 42, 43))
        self.assertEqual((attempt["start_source"], attempt["subject"], attempt["outcome"]),
                         ("instant", "subject-a", "cancelled"))
        self.assertEqual((attempt["progress_writes"], attempt["time_remaining_at_end"]), (0, 44.99))
        self.assertEqual(result["counts"]["defuse start RPCs without an attempt"], 0)
        self.assertEqual(result["counts"]["defuse stop RPCs without an attempt end"], 0)
        self.assert_round_starts([6020], instant=1)
        for actors in ((bomb_actor,), (player,), (bomb_actor, player, (A["pawn"], "close", 6015, 41, None)),
                       (bomb_actor, player, (BOMB_1, "close", 6015, 41, None)),
                       (bomb_actor, (*player[:4], "/Game/Objects/Other.Other_C"))):
            with self.subTest(actors=actors):
                self.assertFalse(report(rows, actors)["defuse_attempts"])
        active = [init, before, defuse_state(6015, 41, 1, defuser=B["pawn"]), *rows[2:]]
        for changes in (rows[1:], rows[:1] + rows[2:], rows[:-1], [*rows, after],
                        [*rows[:3], dict(stop, bit_count=9), after],
                        [*rows[:3], dict(stop, packet_id=42), after],
                        [*rows[:3], dict(stop, object_net_guid=999), after],
                        [*rows[:-1], self.reading(6020, 44, 45.)],
                        [*rows[:-1], self.reading(6020, 44, float("nan"))],
                        [*rows[:-1], dict(after, raw_bits=None, value_f64=42.)],
                        [*rows[:-1], dict(after, object_net_guid=88)],
                        active):
            with self.subTest(changes=changes):
                self.assertEqual(report(changes)["counts"]["same-millisecond defuses recovered from paired RPCs"], 0)
                self.assert_round_starts([6015] if changes is active else [])

    def test_countdown_retains_each_anomaly_and_breaks_adjacency_on_a_bad_sample(self):
        clock, counts = self.timed(
            self.reading(6000, 40, 45), self.reading(6050, 41, 44), self.reading(6060, 42, 44),
            self.reading(6090, 43, 44.5), self.reading(6110, 44, float("nan")), self.reading(6180, 45, 45.5),
            self.reading(50970, 59, .03))
        self.assertEqual((clock["samples"], clock["first_s"], clock["minimum_s"], clock["last_s"]),
                         (7, 45, .03, .03))
        self.assertEqual((clock["ties"], clock["increases"], clock["unreadable"]), (1, 1, 1))
        self.assertIsNone(clock["terminal"])
        self.assertEqual(counts["plants with no confirmed terminal call"], 1)
        self.assertEqual(counts["plants without an initialization write"], 1)
        unreadable = bomb(51000, 60, BOMB_1, "TimeRemainingToExplode", raw_bits=b"x", bit_count=8)
        clock, _ = self.timed(self.reading(6000, 40, 45), unreadable)
        self.assertIsNone(clock["last_s"])
        self.assertIsNone(clock["last_ms"])

    def test_explosion_requires_a_matching_call_and_actor_close(self):
        end = rpc(51000, 60, "BombExplodedRPC", raw_bits=bytes(2), bit_count=9)
        init = bomb(6000, 40, BOMB_1, "BombInitializeComplete", raw_bits=bytes([1]), bit_count=1)
        last = self.reading(50970, 59, .028)
        clock, counts = self.timed(init, last, end)
        self.assertEqual((clock["terminal"], clock["initialized"]), ("exploded", True))
        self.assertEqual((clock["terminal_ms"], clock["delay_after_last_sample_ms"]), (51000, 30))
        self.assertAlmostEqual(clock["explosion_clock_error_ms"], 2)
        self.assertEqual(counts["explosion calls without a matching plant"], 0)
        for calls in ([end, end], [dict(end, packet_id=61)], [dict(end, object_net_guid=12)],
                      [dict(end, time_ms=50999)], [dict(end, bit_count=8)], [dict(end, value_i64=0)]):
            with self.subTest(calls=calls):
                clock, counts = self.timed(init, last, calls)
                self.assertIsNone(clock["terminal"])
                self.assertEqual(counts["explosion calls without a matching plant"], len(calls))
        site = rpc(51000, 60, "BombExplodedRPC.PlantSite", raw_bits=bytes([2]), bit_count=2)
        self.assertIsNone(self.timed(last, site, site=1)[0]["terminal"])
        self.assertEqual(self.timed(self.reading(50970, 59, .2), site, site=2)[1]["explosion clock errors above 16 ms"], 1)

    def test_terminal_defuse_needs_the_same_defuser_flag_and_state(self):
        start = defuse_state(7000, 42, 1, defuser=B["pawn"])
        end = defuse_state(14000, 45, 2)
        call = ref(14000, 44, "BombDefusedRPC.DefusingCharacter", B["pawn"])
        flag = bomb(14000, 45, BOMB_1, "BombHasBeenDefused", value_bool=True, bit_count=1)
        clock, _ = self.timed(start, call, self.reading(14000, 45, 37.), end, flag)
        self.assertEqual((clock["terminal"], clock["delay_after_last_sample_ms"]), ("defused", 0))
        for parts in ([start, call, end], [start, end, flag], [start, call, call, end, flag],
                      [start, ref(14000, 44, "BombDefusedRPC.DefusingCharacter", A["pawn"]), end, flag]):
            with self.subTest(parts=parts):
                self.assertIsNone(self.timed(parts)[0]["terminal"])

    def test_each_terminal_write_needs_the_live_bomb_and_its_current_channel(self):
        start = defuse_state(7000, 42, 1, defuser=B["pawn"])
        end = defuse_state(14000, 45, 2)
        call = ref(14000, 44, "BombDefusedRPC.DefusingCharacter", B["pawn"])
        flag = bomb(14000, 45, BOMB_1, "BombHasBeenDefused", value_bool=True, bit_count=1)
        writes = [dict(row, channel_index=7 if i < 2 else 8)
                  for i, row in enumerate([*start, *end, flag])]

        def terminal(rows, wake=43, path=TIMED_CLASS):
            self.write([*self.base_rows(), *planted(6000, 39, A["pawn"]), call, *rows])
            self.actor_rows((BOMB_1, "open", 6000, 40, path), (BOMB_1, "dormant", 7000, 42, path),
                            (BOMB_1, "open", 9000, wake, path), channels=[7, 7, 8])
            doc = spike.build(self.export)
            return doc["plant_attempts"][0]["clock"], doc["counts"]["TimedBomb rows outside the actor scope"]

        clock, rejected = terminal(writes)
        self.assertEqual((clock["terminal"], rejected), ("defused", 0))
        for i, write in enumerate(writes):
            for change in [dict(object_net_guid=0), dict(object_net_guid=400), dict(actor_net_guid=800),
                           dict(group_path="/Other/" + spike.TIMED_BOMB_SUFFIX), dict(channel_index=None),
                           dict(channel_index=8 if i < 2 else 7)]:
                with self.subTest(field=write["field_name"], i=i, change=change):
                    clock, rejected = terminal([*writes[:i], dict(write, **change), *writes[i+1:]])
                    self.assertEqual((clock["terminal"], rejected), (None, 1))
        self.assertEqual(terminal(writes, path="/Other/" + spike.TIMED_BOMB_SUFFIX), (None, 4))
        for time, packet in [(5900, 38), (7500, 42), (8500, 43)]:
            with self.subTest(time=time):
                clock, rejected = terminal([dict(writes[0], time_ms=time, packet_id=packet), *writes[1:]])
                self.assertEqual((clock["terminal"], rejected), (None, 1))
        clock, counts = self.timed(start, end, flag, call)
        self.assertEqual((clock["terminal"], counts["TimedBomb rows without channel evidence"]), ("defused", 4))

    def test_an_initial_open_does_not_inherit_an_earlier_unscoped_write(self):
        doc = self.build(bomb(5900, 49, BOMB_1, "TimeRemainingToExplode", value_f64=40.0),
                         defuse_state(6000, 50, 1, defuser=A["pawn"]))
        self.assertIsNone(doc["defuse_attempts"][0]["time_remaining_at_start"])

    def test_reused_guid_has_independent_spawns_sites_and_attempts(self):
        self.write([*self.base_rows(), *flat(
            planted(5000, 38, A["pawn"]), bomb(5000, 40, BOMB_1, "PlantedAtSite", value_i64=1),
            defuse_state(6000, 50, 1, defuser=A["pawn"]),
            bomb(6100, 56, BOMB_1, "CurrentDefuseSection", value_i64=1),
            bomb(6100, 56, BOMB_1, "TimeRemainingToExplode", value_f64=0.25),
            planted(56000, 68, B["pawn"]), bomb(56000, 70, BOMB_1, "PlantedAtSite", value_i64=2),
            defuse_state(57000, 80, 1, defuser=B["pawn"]), defuse_state(60000, 83, 2))])
        self.actor_rows((BOMB_1, "open", 5000, 40, TIMED_CLASS),
                        (BOMB_1, "close", 6500, 60, TIMED_CLASS),
                        (BOMB_1, "open", 56000, 70, TIMED_CLASS))
        doc = spike.build(self.export)
        self.assertEqual([(p["bomb_net_guid"], p["site"]) for p in doc["plant_attempts"]],
                         [(BOMB_1, "B"), (BOMB_1, "C")])
        old, new = doc["defuse_attempts"]
        self.assertEqual((old["outcome"], old["duration_ms"], old["sections_written"]),
                         ("bomb_closed", 500, [1]))
        self.assertEqual((new["outcome"], new["section_at_start"], new["time_remaining_at_start"]),
                         ("completed", None, None))

    def test_dormancy_is_resolved_in_packet_order_before_joining_a_defuse(self):
        self.write([*self.base_rows(), *flat(
            defuse_state(6000, 50, 1, defuser=A["pawn"]),
            defuse_state(7000, 80, 2))])
        self.actor_rows((BOMB_1, "open", 5000, 40, TIMED_CLASS),
                        (BOMB_1, "open", 6500, 70, TIMED_CLASS),
                        (BOMB_1, "dormant", 6500, 60, TIMED_CLASS))
        attempt, = spike.build(self.export)["defuse_attempts"]
        self.assertEqual((attempt["outcome"], attempt["duration_ms"]), ("completed", 1000))

    def test_invalid_wake_or_incomparable_clocks_do_not_bind_attempts_to_a_bomb(self):
        self.write(self.base_rows())
        for packet, name in ((59, TIMED_CLASS), (60, TIMED_CLASS), (70, "/DifferentClass")):
            with self.subTest(packet=packet, name=name), self.assertRaises(ValueError):
                self.actor_rows((BOMB_1, "open", 5000, 40, TIMED_CLASS),
                                (BOMB_1, "dormant", 6500, 60, TIMED_CLASS),
                                (BOMB_1, "open", 6900, packet, name))
                spike.build(self.export)


    def test_dormancy_preserves_the_open_attempt_and_its_section(self):
        self.write([*self.base_rows(), *flat(
            defuse_state(6000, 50, 1, defuser=A["pawn"]),
            bomb(6100, 56, BOMB_1, "CurrentDefuseSection", value_i64=1),
            defuse_state(7000, 80, 2))])
        self.actor_rows((BOMB_1, "open", 5000, 40, TIMED_CLASS),
                        (BOMB_1, "dormant", 6500, 60, TIMED_CLASS),
                        (BOMB_1, "open", 6900, 70, TIMED_CLASS))
        attempt, = spike.build(self.export)["defuse_attempts"]
        self.assertEqual((attempt["outcome"], attempt["duration_ms"], attempt["section_at_end"]),
                         ("completed", 1000, 1))

    def test_a_close_in_the_same_packet_follows_its_fields(self):
        self.write([*self.base_rows(), *flat(
            defuse_state(6000, 50, 1, defuser=A["pawn"]),
            bomb(6500, 60, BOMB_1, "CurrentDefuseSection", value_i64=1),
            defuse_state(6500, 61, 2))])
        self.actor_rows((BOMB_1, "open", 5000, 40, TIMED_CLASS),
                        (BOMB_1, "close", 6500, 60, TIMED_CLASS))
        doc = spike.build(self.export)
        old, = doc["defuse_attempts"]
        self.assertEqual((old["outcome"], old["duration_ms"], old["section_at_end"]),
                         ("bomb_closed", 500, 1))
        self.assertEqual(doc["counts"]["TimedBomb rows outside the actor scope"], 1)

    def test_bad_typed_overlays_cannot_substitute_for_replication_evidence(self):
        for bad in (bomb(6100, 50, BOMB_1, "BombHasBeenDefused", value_bool=True, bit_count=1,
                         raw_bits=b"\x00"),
                    bomb(6100, 50, BOMB_1, "TimeRemainingToExplode", value_f64=0.5, bit_count=64,
                         raw_bits=bytes(8)),
                    bomb(6100, 50, BOMB_1, "BombDefuseState", value_i64=1, bit_count=2,
                         raw_bits=b"\x02"),
                    dict(ref(1000, 1, "BombPlantStartRPC.Planter", A["pawn"]), value_i64=B["pawn"])):
            with self.subTest(row=bad):
                self.write([bad])
                self.assert_export_refused(spike.main, self.export, self.root / "out", prior=b"saved")

    def test_a_defuse_the_explosion_cut_off_ends_at_the_bomb_actors_close(self):
        self.write([*self.base_rows(), *flat(defuse_state(6000, 50, 1, defuser=A["pawn"]))])
        self.actor_rows((BOMB_1, "open", 5000, 40, TIMED_CLASS), (BOMB_1, "close", 6900, 61, TIMED_CLASS))
        document = spike.build(self.export)
        attempt, = document["defuse_attempts"]
        self.assertEqual((attempt["outcome"], attempt["end_time_ms"], attempt["end_packet_id"],
                          attempt["duration_ms"]), ("bomb_closed", 6900, 61, 900))
        self.assertEqual((document["counts"]["defuse attempts ended by the bomb actor closing"],
                          document["counts"]["defuse attempts still open at the end"]), (1, 0))

    def test_an_attempt_after_close_needs_a_new_open(self):
        self.write([*self.base_rows(), *flat(defuse_state(6000, 50, 1, defuser=A["pawn"]))])
        self.actor_rows((BOMB_1, "open", 1000, 4, TIMED_CLASS), (BOMB_1, "close", 2000, 9, TIMED_CLASS))
        doc = spike.build(self.export)
        self.assertEqual(doc["defuse_attempts"], [])
        self.assertEqual(doc["counts"]["TimedBomb rows outside the actor scope"], 2)


class ProxyPlanterTests(SpikeFixture):
    WINGMAN = 1210
    PAWN_CLASS = "/Game/Characters/Aggrobot/Pawn_Aggrobot_SeekerNade_C"

    def instigator(self, t, packet, body):
        return row(t, packet, self.WINGMAN, self.PAWN_CLASS, "Instigator", value_i64=body, bit_count=16)

    def test_defuse_credit_needs_a_matching_start_and_an_earlier_wingman_instigator(self):
        start_call = ref(7000, 30, "BombDefuseStartRPC.Defuser", self.WINGMAN)
        origin = dict(self.instigator(6500, 25, B["pawn"]), group_path=spike.BOT)
        for label, before, after, active, expected in (
                ("ok", [origin, start_call], [], spike.BOT, "subject-b"),
                ("no start", [origin], [], spike.BOT, None),
                ("ambiguous start", [origin, start_call, start_call], [], spike.BOT, None),
                ("different actor class", [origin, start_call], [], "Other", None),
                ("different group", [dict(origin, group_path="Other"), start_call], [], spike.BOT, None),
                ("different object", [dict(origin, object_net_guid=400), start_call], [], spike.BOT, None),
                ("same-packet future", [start_call], [dict(origin, time_ms=7000, packet_id=30)], spike.BOT, None),
                ("cleared", [origin, dict(origin, value_i64=0), start_call], [], spike.BOT, None),
                ("preceding lifetime", [dict(origin, time_ms=5000), start_call], [], spike.BOT, None)):
            with self.subTest(label=label):
                self.write([*self.base_rows(), *before, *after, *defuse_state(7000, 31, 1, defuser=self.WINGMAN),
                            *defuse_state(7200, 32, 0)])
                self.actor_rows((BOMB_1, "open", 5900, 10, TIMED_CLASS), (self.WINGMAN, "open", 6000, 12, active))
                doc = spike.build(self.export)
                attempt, = doc["defuse_attempts"]
                self.assertEqual((attempt["defuser_net_guid"], attempt["subject"]), (self.WINGMAN, expected))
                self.assertEqual(attempt["credited_body_net_guid"], B["pawn"] if expected else None)
                self.assertEqual(attempt["via_proxy_class"], spike.BOT.rsplit("/", 1)[-1] if expected else None)
                self.assertEqual(doc["counts"]["defuse attempts credited through a proxy Instigator"], int(bool(expected)))

    def test_a_plant_by_a_proxy_is_credited_to_its_instigator(self):
        self.write([*self.base_rows(), *flat(self.instigator(1500, 5, B["pawn"]),
                                             start(2000, 10, self.WINGMAN),
                                             planted(6000, 31, self.WINGMAN))])
        document = spike.build(self.export)
        plant, = document["plant_attempts"]
        self.assertEqual((plant["subject"], plant["planter_net_guid"]), ("subject-b", self.WINGMAN))
        self.assertIsNone(plant["via_proxy_class"])
        counts = document["counts"]
        self.assertEqual((counts["plant attempts credited through a proxy Instigator"],
                          counts["plant attempts without a player body"]), (1, 0))

    def test_a_proxy_is_named_by_its_actor_class(self):
        self.write([*self.base_rows(), *flat(self.instigator(1500, 5, B["pawn"]),
                                             planted(6000, 31, self.WINGMAN))],
                   spawns={self.WINGMAN: 1400})
        replace_column_value(self.export / "actors.parquet", "class_path", self.PAWN_CLASS)
        plant, = spike.build(self.export)["plant_attempts"]
        self.assertEqual(plant["subject"], "subject-b")
        self.assertEqual(plant["via_proxy_class"], "Pawn_Aggrobot_SeekerNade_C")

    def test_the_proxy_class_belongs_to_the_active_open_only(self):
        for opens, expected in (([(6400, "Future")], None),
                                ([(1000, "Old"), (1400, "Active")], "Active")):
            with self.subTest(opens=opens):
                self.write([*self.base_rows(), self.instigator(1500, 5, B["pawn"]),
                            *planted(6000, 31, self.WINGMAN)])
                pq.write_table(pa.table({"actor_net_guid": [self.WINGMAN] * len(opens),
                                         "time_ms": [t for t, _ in opens], "event": ["open"] * len(opens),
                                         "class_path": [name for _, name in opens]}),
                               self.export / "actors.parquet")
                plant, = spike.build(self.export)["plant_attempts"]
                self.assertEqual((plant["subject"], plant["via_proxy_class"]), ("subject-b", expected))

    def test_a_different_proxy_at_completion_uses_its_current_instigator(self):
        doc = self.build(self.instigator(1500, 5, A["pawn"]), start(2000, 10, A["pawn"]),
                         self.instigator(5000, 22, B["pawn"]), planted(6000, 31, self.WINGMAN))
        self.assertEqual(doc["plant_attempts"][0]["subject"], "subject-b")

    def test_no_future_instigator_in_the_plant_packet(self):
        doc = self.build(planted(6000, 31, self.WINGMAN), self.instigator(6000, 31, B["pawn"]))
        self.assertIsNone(doc["plant_attempts"][0]["subject"])

    def test_an_instigator_from_before_the_actor_reopened_credits_nobody(self):
        self.write([*self.base_rows(), *flat(self.instigator(1500, 5, B["pawn"]),
                                             planted(6000, 31, self.WINGMAN))],
                   spawns={self.WINGMAN: 3000})
        document = spike.build(self.export)
        plant, = document["plant_attempts"]
        self.assertEqual((plant["subject"], plant["via_proxy_class"]), (None, None))
        self.assertEqual(document["counts"]["plant attempts without a player body"], 1)


class UnreadPlantSiteTests(SpikeFixture):
    BARE = rpc(6000, 31, "BombPlantedRPC", bit_count=8, raw_bits=b"\x00")

    def site(self, *parts):
        document = self.build(start(2000, 10, A["pawn"]), effect(6000, 30), *parts)
        plant, = document["plant_attempts"]
        return plant["site"], document["counts"]

    def test_a_truncated_plant_call_does_not_default_to_a(self):
        site, counts = self.site(planted(6000, 31, A["pawn"]), self.BARE)
        self.assertIsNone(site)
        self.assertEqual((counts["truncated BombPlantedRPC calls"], counts["plant sites from default A"]),
                         (1, 0))

    def test_a_plant_call_with_no_parameter_read_does_not_default_to_a(self):
        site, counts = self.site(self.BARE)
        self.assertIsNone(site)
        self.assertEqual(counts["truncated BombPlantedRPC calls"], 1)

    def test_a_truncated_call_still_takes_a_replicated_site(self):
        site, _ = self.site(planted(6000, 31, A["pawn"], site=1), self.BARE)
        self.assertEqual(site, "B")

    def test_an_unreadable_plant_site_parameter_is_not_the_omitted_default(self):
        unreadable = rpc(6000, 31, "BombPlantedRPC.PlantSite", bit_count=0, raw_bits=b"")
        site, counts = self.site(planted(6000, 31, A["pawn"]), unreadable)
        self.assertIsNone(site)
        self.assertEqual(counts["plant sites from default A"], 0)

    def test_a_whole_plant_call_without_a_site_is_the_default_a(self):
        site, counts = self.site(planted(6000, 31, A["pawn"]))
        self.assertEqual((site, counts["truncated BombPlantedRPC calls"]), ("A", 0))

    def test_incomplete_plant_calls_never_supply_an_omitted_site(self):
        location, planter = planted(6000, 31, A["pawn"])
        for parts in ([location], [planter], [planter, location], [location, dict(planter, value_i64=0)],
                      [location, dict(planter, channel_index=2)], [location, dict(planter, object_net_guid=400)],
                      [dict(location, object_net_guid=None), dict(planter, object_net_guid=None)],
                      [location, effect(6000, 31), planter], [location, planter, location, planter]):
            with self.subTest(parts=parts):
                doc = self.build(*parts)
                self.assertTrue(doc["plant_attempts"])
                self.assertTrue(all(a["site_index"] is None for a in doc["plant_attempts"]))
                self.assertEqual(doc["counts"]["plant sites from default A"], 0)


class DefuseRpcTests(SpikeFixture):
    def rpcs(self, defuser=A["pawn"], start_t=6000, stop_t=7000, done=True):
        out = [ref(start_t, 49, "BombDefuseStartRPC.Defuser", defuser),
               rpc(stop_t, 53, "BombDefuseStopRPC", bit_count=0)]
        if done:
            out.append(rpc(stop_t, 52, "BombDefusedRPC.DefusingCharacter", value_i64=defuser, bit_count=16))
        return out

    def completed(self):
        return [defuse_state(6000, 50, 1, defuser=A["pawn"]), defuse_state(7000, 54, 2)]

    def test_the_rpcs_that_agree_with_the_property_writes_are_counted_as_agreeing(self):
        document = self.build(self.completed(), self.rpcs())
        c = document["counts"]
        self.assertEqual((c["defuse starts also sent as an RPC"], c["defuse completions also sent as an RPC"],
                          c["defuse attempt ends also sent as a stop RPC"]), (1, 1, 1))
        for key in ("defuse starts without an RPC", "defuse start RPCs without an attempt",
                    "defuse completions without an RPC", "defused RPCs without a completion",
                    "defuse attempt ends without a stop RPC", "defuse stop RPCs without an attempt end"):
            self.assertEqual(c[key], 0, key)

    def test_a_cancel_cannot_consume_a_completion_rpc_at_the_same_time(self):
        document = self.build(defuse_state(6000, 50, 1, defuser=A["pawn"]),
                              defuse_state(7000, 54, 0), self.rpcs())
        self.assertEqual(document["defuse_attempts"][0]["outcome"], "cancelled")
        c = document["counts"]
        self.assertEqual((c["defuse completions also sent as an RPC"],
                          c["defuse completions without an RPC"],
                          c["defused RPCs without a completion"]), (0, 0, 1))

    def test_a_missing_or_extra_rpc_is_counted_on_the_side_that_lacks_it(self):
        document = self.build(self.completed())
        c = document["counts"]
        self.assertEqual((c["defuse starts without an RPC"], c["defuse completions without an RPC"],
                          c["defuse attempt ends without a stop RPC"]), (1, 1, 1))
        document = self.build(self.rpcs(defuser=B["pawn"]))
        c = document["counts"]
        self.assertEqual((c["defuse start RPCs without an attempt"], c["defused RPCs without a completion"],
                          c["defuse stop RPCs without an attempt end"]), (1, 1, 1))

    def test_an_rpc_for_another_defuser_does_not_match(self):
        document = self.build(self.completed(), self.rpcs(defuser=B["pawn"]))
        c = document["counts"]
        self.assertEqual((c["defuse starts also sent as an RPC"], c["defuse starts without an RPC"],
                          c["defuse start RPCs without an attempt"]), (0, 1, 1))

    def test_rpcs_with_no_defuser_do_not_match_an_attempt_with_no_defuser(self):
        for label, rows in (
            ("missing", [rpc(6000, 49, "BombDefuseStartRPC", bit_count=0),
                         rpc(7000, 52, "BombDefusedRPC", bit_count=0)]),
            ("zero", [ref(6000, 49, "BombDefuseStartRPC.Defuser", 0),
                      ref(7000, 52, "BombDefusedRPC.DefusingCharacter", 0)]),
        ):
            with self.subTest(label=label):
                document = self.build(defuse_state(6000, 50, 1), defuse_state(7000, 54, 2), rows)
                c = document["counts"]
                self.assertEqual((c["defuse starts also sent as an RPC"],
                                  c["defuse completions also sent as an RPC"],
                                  c["defuse starts without an RPC"],
                                  c["defuse completions without an RPC"],
                                  c["defuse start RPCs without an attempt"],
                                  c["defused RPCs without a completion"]),
                                 (0, 0, 1, 1, 1, 1))
                self.assertIsNone(document["defuse_attempts"][0]["defuser_net_guid"])

    def test_an_orphan_completion_with_no_defuser_is_kept_and_not_matched_to_an_rpc(self):
        document = self.build(defuse_state(7000, 60, 2),
                              rpc(7000, 52, "BombDefusedRPC", bit_count=0))
        attempt, = document["defuse_attempts"]
        self.assertEqual((attempt["outcome"], attempt["start_time_ms"], attempt["defuser_net_guid"]),
                         ("completed", None, None))
        c = document["counts"]
        self.assertEqual((c["defuse completions also sent as an RPC"],
                          c["defuse completions without an RPC"],
                          c["defused RPCs without a completion"]), (0, 1, 1))

    def checkpoint(self, t, defuser=A["pawn"], number=1):
        return [ref(t, 60, "BombDefuseCheckpointReachedRPC.Defuser", defuser),
                rpc(t, 60, "BombDefuseCheckpointReachedRPC.CheckpointNumber", bit_count=32,
                    raw_bits=struct.pack("<i", number)),
                rpc(t, 60, "BombDefuseCheckpointReachedRPC.Progress", bit_count=64,
                    raw_bits=struct.pack("<d", 3.5))]

    def test_a_checkpoint_is_attached_to_the_one_attempt_whose_span_holds_it(self):
        document = self.build(self.completed(), self.checkpoint(6500))
        self.assertEqual(document["defuse_attempts"][0]["checkpoint_numbers"], [1])
        self.assertEqual(document["counts"]["defuse checkpoint RPCs matched to one attempt"], 1)

    def test_a_checkpoint_requires_a_number_and_confirmed_shared_defuser(self):
        checkpoint = self.checkpoint(6500)
        for attempt, rpc_rows in (
                (self.completed(), checkpoint[1:]),
                (self.completed(), checkpoint[:1]),
                (self.completed(), [dict(checkpoint[0], raw_bits=None), *checkpoint[1:]]),
                (self.completed(), [checkpoint[0], dict(checkpoint[1], raw_bits=None)]),
                (defuse_state(6000, 50, 1), checkpoint)):
            with self.subTest(rpc=rpc_rows):
                doc = self.build(attempt, rpc_rows)
                self.assertEqual(doc["defuse_attempts"][0]["checkpoint_numbers"], [])
                self.assertEqual(doc["counts"]["defuse checkpoint RPCs not matched to one attempt"], 1)
                self.assertEqual(doc["counts"]["defuse checkpoint RPCs matched to one attempt"], 0)

    def test_a_checkpoint_outside_every_attempt_is_counted_not_attached(self):
        document = self.build(self.completed(), self.checkpoint(9000))
        self.assertEqual(document["defuse_attempts"][0]["checkpoint_numbers"], [])
        self.assertEqual(document["counts"]["defuse checkpoint RPCs not matched to one attempt"], 1)

    def test_a_checkpoint_two_attempts_could_own_is_not_attached_to_either(self):
        document = self.build(
            defuse_state(6000, 50, 1, actor=BOMB_1, defuser=A["pawn"]),
            defuse_state(6100, 51, 1, actor=BOMB_2, defuser=A["pawn"]),
            defuse_state(8000, 60, 0, actor=BOMB_1), defuse_state(8000, 61, 0, actor=BOMB_2),
            self.checkpoint(7000), spawns={BOMB_1: 6000, BOMB_2: 6000})
        self.assertEqual([a["checkpoint_numbers"] for a in document["defuse_attempts"]], [[], []])
        self.assertEqual(document["counts"]["defuse checkpoint RPCs not matched to one attempt"], 1)


class SummaryTests(SpikeFixture):
    def test_the_rounds_and_players_summarise_the_attempts(self):
        document = self.build(
            start(2000, 10, A["pawn"]), cancel(2300, 12),
            start(2500, 14, A["pawn"]), effect(6500, 30), planted(6500, 31, A["pawn"]),
            start(52000, 100, B["pawn"]), effect(56000, 120, SITE_B),
            planted(56000, 121, B["pawn"], site=1),
            defuse_state(7000, 40, 1, defuser=B["pawn"]), defuse_state(7200, 42, 0),
            defuse_state(8000, 44, 1, defuser=B["pawn"]), defuse_state(9500, 46, 2))
        self.assertEqual(document["rounds"], [
            {"round_number": 0, "plant_attempts": 2, "plants_planted": 1, "defuse_attempts": 2,
             "defuses_completed": 1},
            {"round_number": 1, "plant_attempts": 1, "plants_planted": 1, "defuse_attempts": 0,
             "defuses_completed": 0}])
        a = next(p for p in document["players"] if p["subject"] == "subject-a")
        self.assertEqual((a["plant_attempts"], a["plants_planted"], a["plants_cancelled"],
                          a["cancelled_plant_durations_ms"]), (2, 1, 1, [300]))
        b = next(p for p in document["players"] if p["subject"] == "subject-b")
        self.assertEqual((b["plant_attempts"], b["defuse_attempts"], b["defuses_completed"],
                          b["cancelled_defuse_durations_ms"]), (1, 2, 1, [200]))
        self.assertEqual(document["summary"]["plants_by_site"], {"A": 1, "B": 1})

    def test_attempts_are_ordered_by_time_and_numbered(self):
        document = self.build(start(9000, 90, B["pawn"]), cancel(9300, 92), start(2000, 10, A["pawn"]),
                              cancel(2300, 12))
        self.assertEqual([(p["plant_index"], p["start_time_ms"]) for p in document["plant_attempts"]],
                         [(0, 2000), (1, 9000)])

    def test_an_attempt_before_the_first_round_has_no_round_number(self):
        document = self.build(start(200, 10, A["pawn"]), cancel(300, 12))
        self.assertIsNone(document["plant_attempts"][0]["round_number"])
        self.assertEqual(document["counts"]["attempts before the first round"], 1)

    def test_a_null_word0_round_boundary_ends_the_previous_round(self):
        self.write([*self.base_rows(), *flat(start(1500, 10, A["pawn"]), start(2500, 11, A["pawn"]),
                                            start(3500, 12, A["pawn"]))], rounds=[(1000, 1), (2000, None), (3000, 2)])
        document = spike.build(self.export)
        self.assertEqual([r["round_number"] for r in document["plant_attempts"]], [1, None, 2])

    def test_an_export_with_no_bomb_rows_reports_zeros_not_an_absence(self):
        document = self.build()
        self.assertEqual((document["plant_attempts"], document["defuse_attempts"]), ([], []))
        self.assertEqual(list(document["counts"]), list(spike.COUNT_KEYS))
        self.assertEqual(set(document["counts"].values()), {0})

    def test_a_packet_that_goes_backwards_is_counted(self):
        self.write(self.base_rows())
        rows = [*self.base_rows(), *flat(start(2000, 20, A["pawn"]), cancel(2300, 12))]
        pq.write_table(pa.Table.from_pylist(rows, schema=FIELD_SCHEMA), self.export / "fields.parquet")
        self.assertEqual(spike.build(self.export)["counts"]["rows out of packet order"], 1)


class CliTests(SpikeFixture):
    def test_the_cli_writes_json_and_prints_every_count_including_zeros(self):
        self.write([*self.base_rows(), *flat(start(2000, 10, A["pawn"]), cancel(2450, 20))])
        out = self.root / "spike_interactions.json"
        self.assert_json_counts(
            spike, out,
            "1 plant attempt(s), 0 defuse attempt(s)")

    def test_the_output_may_not_overwrite_its_inputs_or_its_source(self):
        self.write(self.base_rows())
        self.assert_output_aliases_refused(spike, "fields.parquet", "manifest.json")

    def test_invalid_selected_keys_and_damaged_counts_leave_the_prior_report_intact(self):
        self.write([effect(6000, 30), *planted(6000, 31, A["pawn"])])
        self.assert_rejects_float_keys(spike, *(("fields", k) for k in (
            "time_ms", "packet_id", "actor_net_guid", "object_net_guid", "value_i64")))
        for row in (bomb(7000, 4, BOMB_1, "CurrentDefuser", value_i64=-1),
                    bomb(7000, 4, BOMB_1, "CurrentDefuser", value_i64=2**32),
                    bomb(7000, 4, BOMB_1, "BombDefuseState", value_i64=1, value_bool=True),
                    bomb(7000, 4, BOMB_1, "PlantedAtSite", value_i64=3),
                    rpc(7000, 4, "BombPlantedRPC.PlantSite", value_i64=-1)):
            with self.subTest(name=row["field_name"], value=row["value_i64"]):
                self.write([row])
                self.assert_export_refused(spike.main, self.export, self.root / "out", prior=b"saved")

    def test_regressing_clocks_cannot_publish_negative_durations(self):
        for parts in ((start(2000, 10, A["pawn"]), cancel(1900, 11)),
                      (defuse_state(6900, 50, 1), defuse_state(6500, 52, 2))):
            with self.subTest(parts=parts):
                self.write(self.base_rows())
                pq.write_table(pa.Table.from_pylist(flat(*parts), schema=FIELD_SCHEMA),
                               self.export / "fields.parquet")
                self.assert_export_refused(spike.main, self.export, self.root / "out", prior=b"saved")

    def test_invalid_actor_packet_cannot_end_a_defuse(self):
        self.write([*self.base_rows(), *defuse_state(6000, 50, 1, defuser=A["pawn"])])
        pq.write_table(pa.table({"actor_net_guid": [BOMB_1], "time_ms": [6400], "event": ["close"],
                                 "class_path": [TIMED_CLASS], "packet_id": [51.0]}),
                       self.export / "actors.parquet")
        self.assert_export_refused(spike.main, self.export, self.root / "out", prior=b"saved")

    def test_float_selected_guids_and_spawn_clocks_are_refused(self):
        self.write([*self.base_rows(), *flat(start(2000, 10, A["pawn"]), effect(6000, 30),
                                               planted(6000, 31, A["pawn"]))])
        self.assert_rejects_float_keys(spike, ("actors", "actor_net_guid"), ("actors", "time_ms"),
                                       ("net_guids", "net_guid"))
