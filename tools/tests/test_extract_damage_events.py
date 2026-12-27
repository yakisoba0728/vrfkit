"""`extract_damage_events.py`: one row per invocation, the victim from the row's
actor, sentinels as null, and a kill feed that pairs with characterDeath."""
from __future__ import annotations

import json

import pyarrow as pa
import pyarrow.parquet as pq

from support import ExportTestCase, read_parquet, retained_parquet_readers, run_cli, write_rows
from wire_fixtures import field_row
from ability_classes import ABILITY_CLASSES
import extract_damage_events as damage

CLASS_NET_CACHE = "/Script/ShooterGame.DamageableComponent_ClassNetCache"
POINT = "MulticastNotifyDamage_Point"
STATE_GROUP = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
VANDAL = "/Game/Equippables/Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C"
PAWN, WALL, GUN, STATE = 40, 50, 60, 7


def invocation(t, actor, *, killed=False, sentinel=False, character=None):
    """One _Point invocation's parameter rows as (time, actor, name, i64, f64, bool, str)."""
    return [(t, actor, f"{POINT}.{name}", i, f, b, s) for name, i, f, b, s in (
        ("DamageDealt", None, 30.0, None, None), ("bDamageKilledTarget", None, None, killed, None),
        ("DamageOrigin", None, None, None, "(1,2,3)"), ("EquippableUsed", GUN, None, None, None),
        ("LifeChangeEvents[0].DeltaLife", None, -30.0, None, None),
        ("DamagerPlayerState", STATE, None, None, None),
        ("Character", actor if character is None else character, None, None, None),
        ("NetTimestamp", None, -3.4028234663852886e38 if sentinel else 4.5, None, None),
        ("RespawnNumber", -1 if sentinel else 0, None, None, None))]


class DamageFixture(ExportTestCase):
    def write(self, rows, deaths, *, shared_pawn=False):
        """`shared_pawn`: a second PlayerState names the same pawn, a conflict."""
        states = [STATE, STATE + 1] if shared_pawn else [STATE]
        rows = [(0, 1, state, "SpawnedCharacter", PAWN, None, None, None, STATE_GROUP) for state in states] + [
            (t, 9, actor, name, i, f, b, s, CLASS_NET_CACHE)
            for t, actor, name, i, f, b, s in rows]
        names = ("time_ms", "packet_id", "actor_net_guid", "field_name", "value_i64", "value_f64",
                 "value_bool", "value_str", "group_path")
        table = {name: [r[i] for r in rows] for i, name in enumerate(names)}
        table["object_net_guid"] = [None] * len(rows)
        table["channel_index"] = [3] * len(rows)
        pq.write_table(pa.table(table), self.export / "fields.parquet")
        pq.write_table(pa.table({"actor_net_guid": [PAWN, WALL, GUN],
                                 "class_path": ["/Game/Characters/Wushu/Wushu_PC.Wushu_PC_C",
                                                "/Game/X/Wall.Wall_C", VANDAL]}),
                       self.export / "actors.parquet")
        pq.write_table(pa.table({"group": ["characterDeath"] * len(deaths),
                                 "time1": pa.array([d[0] for d in deaths], pa.uint32()),
                                 "word1": pa.array([d[1] for d in deaths], pa.uint32())}),
                       self.export / "events.parquet")
        (self.export / "manifest.json").write_text(json.dumps({"players": [
            {"actor_net_guid": state, "subject": f"subject-{state}", "character_net_guid": PAWN}
            for state in states]}), encoding="utf-8")
        return self.export

    def run_main(self):
        out = self.root / "damage.parquet"
        return *run_cli(damage.main, "--export", self.export, "--out", out)[:2], out


class ExtractDamageEventsTests(DamageFixture):
    def test_damage_and_player_body_identity_share_the_primary_scan(self):
        self.assert_shared_bodies(damage.build, self.write(invocation(100, PAWN, killed=True), [(100, PAWN)]))

    def test_bad_roster_is_refused_before_publishing(self):
        self.assert_rejects_bad_roster(damage.main, self.write(invocation(100, WALL), []))

    def test_ambiguous_manifest_is_refused_before_publishing(self):
        path = self.write(invocation(100, WALL), []) / "manifest.json"
        path.write_text('{"players": [], "players": []}', encoding="utf-8")
        code, _, out = self.run_main()
        self.assertEqual(code, 1)
        self.assertFalse(out.exists())

    def test_two_invocations_in_one_bunch_split_on_the_repeated_parameter(self):
        rows, counts, problems = damage.build(self.write(invocation(100, PAWN) + invocation(100, PAWN), []))
        self.assertEqual((len(rows), counts["repeated-parameter splits"], problems), (2, 1, []))

    def test_unknown_functions_and_clock_or_ordinal_gaps_split_invocations(self):
        rows = invocation(100, WALL)
        for gap in ("OtherRPC", "MulticastNotifyDamage_Unknown.Value"):
            fields = rows[:3] + [(100, WALL, gap, None, None, None, None)] + rows[3:]
            result, counts, problems = damage.build(self.write(fields, []))
            self.assertEqual(len(result), 2)
            self.assertFalse(problems)
            self.assertEqual(counts["unrecognised damage function rows"], int(gap != "OtherRPC"))
            self.assertEqual(counts["damage calls without a damager subject"], 1)
        result, counts, _ = damage.build(self.write(rows[:3] + invocation(110, WALL)[3:], []))
        self.assertEqual([r["time_ms"] for r in result], [100, 110])

    def test_the_victim_is_the_rows_actor_and_names_resolve(self):
        rows, _, _ = damage.build(self.write(invocation(100, WALL, character=0), []))
        row = rows[0]
        self.assertEqual((row["victim_actor_net_guid"], row["victim_class_path"], row["victim_subject"]),
                         (WALL, "/Game/X/Wall.Wall_C", None))
        self.assertEqual((row["damager_subject"], row["weapon_name"], row["origin_z"]),
                         (f"subject-{STATE}", "Vandal", 3.0))
        self.assertEqual(damage.build(self.write(invocation(100, PAWN), []))[0][0]["victim_subject"],
                         f"subject-{STATE}")

    def test_sentinels_become_null_and_are_counted(self):
        rows, counts, _ = damage.build(self.write(invocation(100, WALL, sentinel=True), []))
        self.assertEqual((rows[0]["net_timestamp"], rows[0]["respawn_number"]), (None, None))
        self.assertEqual(counts["sentinels nulled"], 2)
        rows, _, _ = damage.build(self.write(invocation(100, WALL), []))
        self.assertEqual((rows[0]["net_timestamp"], rows[0]["respawn_number"]), (4.5, 0))

    def test_the_kill_feed_pairs_body_kills_with_characterdeath(self):
        kills = invocation(108, PAWN, killed=True) + invocation(200, WALL, killed=True)
        rows, counts, problems = damage.build(self.write(kills, [(100, PAWN)]))
        self.assertEqual((counts["kill feed pairs"], problems), (1, []))
        self.assertEqual(self.run_main()[0], 0)
        _, counts, problems = damage.build(self.write(
            invocation(1010, PAWN, killed=True), [(100, PAWN), (1000, PAWN)]))
        self.assertEqual((counts["kill feed pairs"], counts["deaths without a killing blow"]), (1, 1))
        self.assertTrue(problems)
        _, counts, problems = damage.build(self.write(kills, []))
        self.assertEqual(counts["killing blows without a death"], 1)
        self.assertEqual(problems, ["the kill feed does not pair one to one with characterDeath"])
        self.assertEqual(self.run_main()[0], 1)
        _, counts, _ = damage.build(self.write(kills, [(100 - damage.KILL_FEED_SLACK_MS, PAWN)]))
        self.assertEqual(counts["deaths without a killing blow"], 1)
        _, counts, _ = damage.build(self.write(kills, [(118, PAWN)]))  # the death after the blow
        self.assertEqual(counts["killing blows without a death"], 1)

    def test_feed_rejects_mutual_ambiguity_even_when_all_rows_can_be_paired_greedily(self):
        fields = invocation(108, PAWN, killed=True) + invocation(110, PAWN, killed=True)
        for times, ambiguous, shared in (([100, 105], 2, 2), ([100], 0, 1), ([101, 110], 1, 1)):
            with self.subTest(times=times):
                _, counts, problems = damage.build(self.write(fields, [(t, PAWN) for t in times]))
                self.assertEqual(counts["kill feed pairs"], 0)
                self.assertEqual(counts["ambiguous killing blows"], ambiguous)
                self.assertEqual(counts["multiply claimed deaths"], shared)
                self.assertEqual(counts["killing blows without a death"], 2)
                self.assertEqual(counts["deaths without a killing blow"], len(times))
                self.assertTrue(problems)

    def test_feed_uses_the_closed_zero_to_fifty_millisecond_window(self):
        for lag in (-1, 0, 41, 50, 51):
            with self.subTest(lag=lag):
                fields = invocation(100, PAWN, killed=True)
                _, counts, problems = damage.build(self.write(fields, [(100 - lag, PAWN)]))
                self.assertEqual(counts["kill feed pairs"], int(0 <= lag <= 50))
                self.assertEqual(bool(problems), not 0 <= lag <= 50)

    def test_unlabelled_spawned_body_still_pairs_with_its_character_death(self):
        export = self.write(invocation(108, PAWN, killed=True), [(100, PAWN)])
        (export / "manifest.json").write_text('{"players":[]}', encoding="utf-8")
        rows, counts, problems = damage.build(export)
        self.assertIsNone(rows[0]["victim_subject"])
        self.assertEqual((counts["kill feed pairs"], problems), (1, []))
        self.assertEqual(counts["player_identity spawned_character_player_states_not_in_manifest"], 1)
        self.assertEqual(counts["killing blows on a body without a subject"], 1)

    def test_non_body_events_are_counted_outside_the_player_pairing(self):
        export = self.write(invocation(108, WALL, killed=True), [(100, WALL)])
        _, counts, problems = damage.build(export)
        self.assertEqual(problems, [])
        self.assertEqual((counts["characterDeath events"], counts["kill feed pairs"]), (1, 0))
        self.assertEqual(counts["characterDeath events without a player body"], 1)
        self.assertEqual(counts["killing blows without a player body"], 1)

    def test_a_pawn_two_players_claim_is_still_a_body_in_the_kill_feed(self):
        rows, counts, problems = damage.build(
            self.write(invocation(108, PAWN, killed=True), [(100, PAWN)], shared_pawn=True))
        self.assertIsNone(rows[0]["victim_subject"])
        self.assertEqual((counts["kill feed pairs"], problems), (1, []))
        stdout = self.run_main()[1]
        self.assertIn("  player_identity pawns_claimed_by_multiple_player_states: 1", stdout)
        self.assertIn("  player_identity conflicting_subject_pawns: 1", stdout)

    def test_odd_values_are_counted_and_guid_0_is_null(self):
        def patch(rows, values):
            return [(t, a, n, *values.get(n.partition(".")[2], v)) for t, a, n, *v in rows]
        rows = patch(invocation(100, WALL), {"DamageDealt": (None,) * 4, "DamageOrigin": (None,) * 3 + ("bad",),
                                             "EquippableUsed": (GUN + 1,) + (None,) * 3})
        rows += patch(invocation(200, WALL), {"EquippableUsed": (0,) + (None,) * 3,
                                              "DamagerPlayerState": (0,) + (None,) * 3})
        self.write(rows, [])
        pq.write_table(pa.table({"actor_net_guid": [WALL, WALL],
                                 "class_path": ["/Game/X/Wall.Wall_C", "/Game/X/Door.Door_C"]}),
                       self.export / "actors.parquet")
        rows, counts, _ = damage.build(self.export)
        odd = ("untyped parameter rows", "unparsed vectors", "actor GUIDs with two classes",
               "weapon GUIDs without a class")
        self.assertEqual([counts[key] for key in odd], [1, 1, 1, 1])
        self.assertIsNone(rows[0]["victim_class_path"])
        self.assertEqual((rows[1]["weapon_net_guid"], rows[1]["damager_player_state"]), (None, None))

    def test_the_cli_writes_the_table_and_prints_every_count(self):
        self.write(invocation(100, WALL), [])
        code, stdout, out = self.run_main()
        self.assertEqual(code, 0)
        self.assertEqual(read_parquet(out).schema, damage.SCHEMA)
        for key in damage.COUNT_KEYS:
            self.assertIn(f"  {key}: ", stdout)


    def test_a_manifest_player_without_an_actor_guid_does_not_claim_a_null_damager(self):
        rows = [(t, a, n, *((0,) + tuple(v[1:]) if n.endswith(".DamagerPlayerState") else v))
                for t, a, n, *v in invocation(100, WALL)]
        self.write(rows, [])
        manifest = json.loads((self.export / "manifest.json").read_text(encoding="utf-8"))
        manifest["players"].append({"subject": "ghost"})
        (self.export / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
        built, _, _ = damage.build(self.export)
        self.assertIsNone(built[0]["damager_player_state"])
        self.assertIsNone(built[0]["damager_subject"])

    def test_a_death_without_a_time_is_unpaired_and_fails_the_run(self):
        self.write(invocation(108, PAWN, killed=True), [(None, PAWN)])
        rows, counts, problems = damage.build(self.export)
        self.assertEqual(len(rows), 1)
        self.assertEqual((counts["characterDeath events"], counts["kill feed pairs"],
                          counts["killing blows without a death"],
                          counts["deaths without a killing blow"]), (1, 0, 1, 1))
        self.assertTrue(problems)

    def test_invalid_death_keys_cannot_pair_with_a_killing_blow(self):
        self.write(invocation(50, PAWN, killed=True), [])
        for time, victim in ((50, float(PAWN)), (-1, PAWN)):
            with self.subTest(time=time, victim=victim):
                pq.write_table(pa.table({"group": ["characterDeath"], "time1": [time], "word1": [victim]}),
                               self.export / "events.parquet")
                code, stdout, out = self.run_main()
                self.assertEqual((code, stdout), (1, ""))
                self.assertFalse(out.exists())


SALVO = "/Game/Characters/Cashew/S0/Ability_E/Ability_Cashew_E_Airstrike.Ability_Cashew_E_Airstrike_C"
EXPLOSION = ("/Game/Characters/Cashew/S0/Ability_E/GameObject_Cashew_E_Explosion."
             "GameObject_Cashew_E_Explosion_C")
SALVO_GUID, CAUSER, KILLER_PC, DMG_TYPE = 61, 62, 63, 64


def replace_params(rows, **values):
    """`rows` with each named parameter's (i64, f64, bool, str) replaced."""
    return [(t, a, n, *values.get(n.partition(".")[2], v)) for t, a, n, *v in rows]


def extras(t, actor, **values):
    """invocation() plus the newly appended parameters, each overridable."""
    base = {"KillCreditPlayerState": (STATE + 5, None, None, None),
            "DamageType": (DMG_TYPE, None, None, None),
            "bEquippableUsedZoomed": (None, None, True, None),
            "bEquippableUsedInFocusMode": (None, None, False, None),
            "DamageImpactNormal": (None, None, None, "(0.5,-0.25,1)")}
    base.update(values)
    rows = [(t, actor, f"{POINT}.{name}", *v) for name, v in base.items()]
    return invocation(t, actor) + rows


class AppendedColumnsTests(DamageFixture):
    def write_tables(self, rows, *, actors=None, net_guids=None):
        self.write(rows, [])
        classes = {PAWN: "/Game/Characters/Wushu/Wushu_PC.Wushu_PC_C", WALL: "/Game/X/Wall.Wall_C",
                   GUN: VANDAL, SALVO_GUID: SALVO, CAUSER: EXPLOSION,
                   KILLER_PC: "/Game/Characters/Smonk/Smonk_PC.Smonk_PC_C"}
        classes = classes if actors is None else actors
        pq.write_table(pa.table({"actor_net_guid": list(classes), "class_path": list(classes.values())}),
                       self.export / "actors.parquet")
        paths = {DMG_TYPE: "DmgType_Cashew_E_Missile_C"} if net_guids is None else net_guids
        pq.write_table(pa.table({"net_guid": pa.array(list(paths), pa.uint32()),
                                 "path": pa.array(list(paths.values()), pa.string())}),
                       self.export / "net_guids.parquet")
        return self.export

    def only(self, rows, **kwargs):
        built, counts, problems = damage.build(self.write_tables(rows, **kwargs))
        self.assertEqual(problems, [])
        return built[0], counts

    def test_the_already_typed_combat_columns_are_appended(self):
        row, _ = self.only(extras(100, WALL))
        self.assertEqual((row["kill_credit_player_state"], row["damage_type"], row["is_zoomed"],
                          row["is_focus_mode"]), (STATE + 5, DMG_TYPE, True, False))
        self.assertEqual((row["impact_normal_x"], row["impact_normal_y"], row["impact_normal_z"]),
                         (0.5, -0.25, 1.0))
        self.assertEqual(row["damage_type_name"], "DmgType_Cashew_E_Missile_C")
        self.assertEqual(damage.SCHEMA.names[-9:], [
            "kill_credit_player_state", "damage_type", "is_zoomed", "is_focus_mode",
            "impact_normal_x", "impact_normal_y", "impact_normal_z", "damage_type_name",
            "weapon_source"])

    def test_a_null_reference_stays_null_and_an_unnamed_type_is_counted(self):
        rows = replace_params(extras(100, WALL), KillCreditPlayerState=(0, None, None, None))
        row, counts = self.only(rows, net_guids={})
        self.assertEqual((row["kill_credit_player_state"], row["damage_type_name"]), (None, None))
        self.assertEqual(counts["damage types without a name"], 1)
        row, _ = self.only(replace_params(extras(100, WALL), DamageType=(0, None, None, None)))
        self.assertEqual((row["damage_type"], row["damage_type_name"]), (None, None))

    def test_an_ability_weapon_gets_its_name_and_a_gun_keeps_the_equippable_table_name(self):
        rows = replace_params(extras(100, WALL), EquippableUsed=(SALVO_GUID, None, None, None))
        rows += extras(200, WALL)
        built, counts, _ = damage.build(self.write_tables(rows))
        self.assertEqual([(r["weapon_name"], r["weapon_source"]) for r in built],
                         [("Guided Salvo", "equippable"), ("Vandal", "equippable")])
        self.assertEqual(counts["weapon classes without a display name"], 0)

    def test_an_unlisted_ability_weapon_has_a_class_but_no_name_and_is_counted(self):
        unknown = "/Game/Characters/Pine/S0/Ability_E/Ability_Pine_E_RadEater.Ability_Pine_E_RadEater_New_C"
        rows = replace_params(extras(100, WALL), EquippableUsed=(SALVO_GUID, None, None, None))
        row, counts = self.only(rows, actors={WALL: "/Game/X/Wall.Wall_C", SALVO_GUID: unknown})
        self.assertEqual((row["weapon_class_path"], row["weapon_name"]), (unknown, None))
        self.assertEqual(counts["weapon classes without a display name"], 1)

    def test_reference_ability_fills_the_exact_formerly_unnamed_class(self):
        path = "/Game/Characters/Pine/S0/Ability_E/Ability_Pine_E_RadEater.Ability_Pine_E_RadEater_C"
        rows = replace_params(extras(100, WALL), EquippableUsed=(SALVO_GUID, None, None, None))
        row, counts = self.only(rows, actors={WALL: "/Game/X/Wall.Wall_C", SALVO_GUID: path})
        self.assertEqual((row["weapon_class_path"], row["weapon_name"]), (path, "Interceptor"))
        self.assertEqual(counts["weapon classes without a display name"], 0)

    def test_a_guid_the_actor_table_never_opened_resolves_through_net_guids(self):
        rows = replace_params(extras(100, WALL), EquippableUsed=(GUN + 9, None, None, None))
        row, counts = self.only(rows, net_guids={DMG_TYPE: "DmgType_AK_C", GUN + 9: "Default__AssaultRifle_AK_C"},
                                actors={WALL: "/Game/X/Wall.Wall_C"})
        self.assertEqual((row["weapon_name"], row["weapon_source"]), ("Vandal", "net_guid"))
        self.assertEqual((counts["weapon classes from net_guids"], counts["weapon GUIDs without a class"]), (1, 0))
        row, counts = self.only(rows, net_guids={}, actors={WALL: "/Game/X/Wall.Wall_C"})
        self.assertEqual((row["weapon_class_path"], row["weapon_source"]), (None, None))
        self.assertEqual(counts["weapon GUIDs without a class"], 1)

    def test_an_ability_object_causer_stands_in_for_a_missing_equippable(self):
        rows = replace_params(extras(100, WALL), EquippableUsed=(0, None, None, None))
        rows += [(100, WALL, f"{POINT}.DamageCauser", CAUSER, None, None, None)]
        row, counts = self.only(rows)
        self.assertEqual((row["weapon_net_guid"], row["weapon_class_path"], row["weapon_name"],
                          row["weapon_source"]), (None, EXPLOSION, "Guided Salvo", "damage_causer"))
        self.assertEqual(counts["weapon classes from DamageCauser"], 1)

    def test_a_pawn_causer_is_never_a_weapon(self):
        rows = replace_params(extras(100, WALL), EquippableUsed=(0, None, None, None))
        rows += [(100, WALL, f"{POINT}.DamageCauser", KILLER_PC, None, None, None)]
        row, counts = self.only(rows)
        self.assertEqual((row["weapon_class_path"], row["weapon_name"], row["weapon_source"]),
                         (None, None, None))
        self.assertEqual(counts["weapon classes from DamageCauser"], 0)

    def test_ability_names_never_shadow_the_equippable_table(self):
        """to_valplay_bundle prices weapons by equippable_table's name."""
        from equippable_table import EQUIPPABLE_BY_PATH
        self.assertEqual(set(damage.ABILITY_NAMES) & set(EQUIPPABLE_BY_PATH), set())
        self.assertEqual(set(damage.ABILITY_NAMES), ABILITY_CLASSES.keys() - EQUIPPABLE_BY_PATH.keys())

    def test_ability_classes_keep_unusual_spelling_and_package_subdirectories(self):
        self.assertEqual(len(damage.ABILITY_NAMES), 388)
        for path, name in (
            ("/Game/Characters/AggroBot/S0/Ability_4/Ability_Aggrobot_C_ExplodeyPatch."
             "Ability_Aggrobot_C_ExplodeyPatch_C", "Mosh Pit"),
            ("/Game/Characters/Phoenix/S0/Ability_4/Production/Ability_Phoenix_4_Molotov_Production."
             "Ability_Phoenix_4_Molotov_Production_C", "Hot Hands"),
            ("/Game/Characters/Killjoy/S0/Ability_4/GameObject_Killjoy_4_BeeSwarm_Damage."
             "GameObject_Killjoy_4_BeeSwarm_Damage_C", "Nanoswarm"),
            ("/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade."
             "Pawn_Aggrobot_SeekerNade_C", "Wingman"),
        ):
            self.assertEqual(damage.ABILITY_NAMES[path], name)
            self.assertNotIn(path.lower(), damage.ABILITY_NAMES)

    def test_an_untyped_damage_causer_is_counted_not_silently_ignored(self):
        rows = replace_params(extras(100, WALL), EquippableUsed=(0, None, None, None))
        rows += [(100, WALL, f"{POINT}.DamageCauser", None, None, None, None)]
        row, counts = self.only(rows)
        self.assertEqual((row["weapon_class_path"], row["weapon_source"]), (None, None))
        self.assertEqual(counts["untyped parameter rows"], 1)

    def test_a_damage_causer_in_net_guids_resolves_the_ability(self):
        rows = replace_params(extras(100, WALL), EquippableUsed=(0, None, None, None))
        rows += [(100, WALL, f"{POINT}.DamageCauser", CAUSER, None, None, None)]
        row, counts = self.only(
            rows, net_guids={DMG_TYPE: "DmgType_Cashew_E_Missile_C", CAUSER: EXPLOSION},
            actors={WALL: "/Game/X/Wall.Wall_C"})
        self.assertEqual((row["weapon_class_path"], row["weapon_name"], row["weapon_source"]),
                         (EXPLOSION, "Guided Salvo", "damage_causer"))
        self.assertEqual(counts["weapon classes from DamageCauser"], 1)

    def test_non_finite_scalars_become_null_and_are_counted(self):
        rows = replace_params(extras(100, WALL), DamageDealt=(None, float("nan"), None, None))
        row, counts = self.only(rows)
        self.assertIsNone(row["damage_dealt"])
        self.assertEqual(counts["non-finite scalar values"], 1)

    def test_vectors_require_one_pair_of_parentheses_and_three_finite_coordinates(self):
        for text, xyz in (("(nan,1,2)", None), ("1,2,3", None), ("(1,2,3))", None),
                          ("((1,2,3))", None), ("(1,2,3", None),
                          ("(1,2,3)", (1., 2., 3.)), ("(1.5, 2, 3)", (1.5, 2., 3.))):
            with self.subTest(text=text):
                rows = replace_params(extras(100, WALL), DamageOrigin=(None, None, None, text))
                row, counts = self.only(rows)
                self.assertEqual((row["origin_x"], row["origin_y"], row["origin_z"]), xyz or (None,) * 3)
                self.assertEqual(counts["unparsed vectors"], int(xyz is None))
        rows = replace_params(extras(100, WALL), DamageOrigin=(None, None, None, "((1,2,3))"),
                              DamageImpactNormal=(None, None, None, "(1,2,3"))
        row, counts = self.only(rows)
        self.assertEqual((row["origin_x"], row["impact_normal_x"]), (None, None))
        self.assertEqual(counts["unparsed vectors"], 2)

    def test_the_cli_schema_round_trips_the_new_columns(self):
        self.write_tables(extras(100, WALL))
        code, stdout, out = self.run_main()
        self.assertEqual(code, 0)
        self.assertEqual(read_parquet(out).schema, damage.SCHEMA)
        self.assertIn("kill_credit_player_state 1", stdout)
        self.assertIn("  weapon classes from DamageCauser: 0", stdout)


def damage_param(name="DamageDealt", **values):
    return field_row(dict(time_ms=100, packet_id=9, channel_index=3, actor_net_guid=WALL,
                          field_name=f"{POINT}.{name}", group_path=CLASS_NET_CACHE), **values)


class MalformedDamageParameterTests(DamageFixture):
    def setUp(self):
        super().setUp()
        self.write([], [])
        self.fields = self.export / "fields.parquet"

    def assert_refused(self, row, *, dictionary=()):
        write_rows(self.fields, [row], dictionary=dictionary)
        with retained_parquet_readers() as readers:
            self.assert_export_refused(damage.main, self.export, self.root / "damage.parquet")
            self.assertTrue(readers)
            self.assertTrue(all(reader.closed for reader in readers))

    def test_damage_actor_registry_does_not_coerce_guid_or_class(self):
        for actor, path in ((float(WALL), VANDAL), (WALL, b"gun"), (None, VANDAL), (-1, VANDAL)):
            with self.subTest(actor=actor, path=path):
                write_rows(self.export / "actors.parquet", [dict(actor_net_guid=actor, class_path=path)])
                self.assert_refused(damage_param(value_f64=30.0))

    def test_damage_references_and_enums_need_their_exported_ranges(self):
        for name in ("DamageCauser", "DamagerPlayerState", "EquippableUsed", "DamageType",
                     "KillCreditPlayerState", "RegionalDamage"):
            for value in (-1, 256 if name == "RegionalDamage" else 2**32):
                with self.subTest(name=name, value=value):
                    self.assert_refused(damage_param(name, value_i64=value))

    def test_raw_parameter_must_agree_with_any_published_projection(self):
        for name, width, projection in (("DamageDealt", 32, {"value_f64": 12.0}),
                                        ("DamageTaken", 32, {"value_f64": -0.0}),
                                        ("RespawnNumber", 32, {"value_i64": 1}),
                                        ("RegionalDamage", 8, {"value_i64": 3}),
                                        ("DamageCauser", 8, {"value_i64": GUN}),
                                        ("bIsWallPenetration", 1, {"value_bool": True}),
                                        ("DamageImpactNormal", 48, {"value_str": "(1,2,3)"})):
            with self.subTest(name=name):
                self.assert_refused(damage_param(name, bit_count=width, raw_bits=bytes((width + 7) // 8),
                                                 **projection))

    def test_only_parameter_rows_on_the_damageable_route_create_hit_records(self):
        malformed = [damage_param(field_name=POINT), damage_param(field_name=POINT + "."),
                     damage_param(value_f64=30.0, group_path="/Game/Other")]
        write_rows(self.fields, [*malformed, damage_param(value_f64=20.0)])
        rows, counts, _ = damage.build(self.export)
        self.assertEqual([row["damage_dealt"] for row in rows], [20.0])
        self.assertEqual(counts["unrecognised damage function rows"], len(malformed))

    def test_wrong_typed_value_columns_are_refused(self):
        for name, values in (
            ("KillCreditPlayerState", dict(value_i64=63.5)),
            ("DamageType", dict(value_i64=64.5)),
            ("KillCreditPlayerState", dict(value_i64=True)),
            ("DamageDealt", dict(value_f64=True)),
            ("DamageDealt", dict(value_f64=30)),
            ("bDamageKilledTarget", dict(value_bool=1)),
            ("DamagedBone", dict(value_str=5)),
        ):
            with self.subTest(name=name, values=values):
                self.assert_refused(damage_param(name, **values))

    def test_wrong_or_overlapping_typed_values_are_refused(self):
        for name, values in (
            ("DamageDealt", dict(value_i64=30)),
            ("DamageDealt", dict(value_i64=30, value_f64=30.0)),
            ("DamageOrigin", dict(value_i64=5)),
            ("DamageOrigin", dict(value_str=5)),
            ("DamageOrigin", dict(value_f64=1.0, value_str="(1,2,3)")),
            ("DamageCauser", dict(value_f64=1.0)),
            ("DamageCauser", dict(value_i64=61.5)),
            ("DamageCauser", dict(value_i64=CAUSER, value_str="(1,2,3)")),
            ("KillCreditPlayerState", dict(value_bool=True)),
            ("KillCreditPlayerState", dict(value_i64=STATE + 5, value_f64=1.0)),
        ):
            with self.subTest(name=name, values=values):
                self.assert_refused(damage_param(name, **values))

    def test_invalid_clocks_and_ids_on_a_selected_damage_row_are_refused(self):
        for column in ("time_ms", "packet_id", "actor_net_guid", "object_net_guid", "channel_index"):
            for value in (100.5, -1, 2**32, float("inf")):
                with self.subTest(column=column, value=value):
                    self.assert_refused(damage_param(value_f64=30.0, **{column: value}))

    def test_non_string_field_name_is_refused_cleanly(self):
        for dictionary in ((), ("field_name",)):
            with self.subTest(dictionary=dictionary):
                self.assert_refused(damage_param(field_name=5, value_f64=30.0), dictionary=dictionary)

    def test_only_consumed_columns_are_required_in_old_exports(self):
        row = damage_param(value_f64=30.0)
        del row["value_bool"], row["value_str"]
        write_rows(self.fields, [row])
        self.assertEqual(damage.build(self.export)[0][0]["damage_dealt"], 30.0)
        del row["value_f64"]
        write_rows(self.fields, [row])
        with self.assert_parquet_error(KeyError, "value_f64"):
            damage.build(self.export)

    def test_late_invalid_parameter_closes_the_fields_reader(self):
        write_rows(self.fields, [damage_param(value_f64=30.0), damage_param("DamageOrigin", value_i64=3)])
        with self.assert_parquet_error(ValueError, "DamageOrigin"):
            damage.build(self.export)

    def test_duplicate_net_guids_are_refused(self):
        write_rows(self.export / "net_guids.parquet", [
            dict(net_guid=DMG_TYPE, path="DmgType_First_C"),
            dict(net_guid=DMG_TYPE, path="DmgType_Second_C")])
        self.assert_refused(damage_param("DamageType", value_i64=DMG_TYPE))

    def test_missing_optional_net_guids_is_preserved(self):
        write_rows(self.fields, [damage_param(value_f64=30.0),
                                 damage_param("DamageType", value_i64=DMG_TYPE)])
        built, counts, problems = damage.build(self.export)
        self.assertEqual(problems, [])
        self.assertEqual((built[0]["damage_type"], built[0]["damage_type_name"],
                          counts["damage types without a name"]), (DMG_TYPE, None, 1))
        code, _, out = self.run_main()
        self.assertEqual(code, 0)
        self.assertTrue(out.exists())

    def test_ignored_foreign_rows_stay_ignored(self):
        foreign = damage_param(field_name="Other.Function", time_ms=-1, packet_id=-1, actor_net_guid=-1,
                               value_i64=5, value_f64=1.0, value_bool=True, value_str="x")
        write_rows(self.fields, [foreign, damage_param(value_f64=30.0)])
        built, _, problems = damage.build(self.export)
        self.assertEqual((len(built), built[0]["damage_dealt"], problems), (1, 30.0, []))
        code, _, out = self.run_main()
        self.assertEqual(code, 0)
        self.assertTrue(out.exists())

    def test_all_null_untyped_parameters_are_preserved(self):
        write_rows(self.fields, [damage_param(name) for name in
                                 ("DamageDealt", "DamageOrigin", "DamageCauser", "KillCreditPlayerState")])
        built, counts, problems = damage.build(self.export)
        self.assertEqual((counts["untyped parameter rows"], counts["unparsed vectors"], problems),
                         (3, 1, []))
        self.assertEqual((built[0]["damage_dealt"], built[0]["origin_x"],
                          built[0]["kill_credit_player_state"]), (None, None, None))
