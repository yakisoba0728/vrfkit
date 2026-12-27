"""Compare each decoded rewards window with the player's end-of-round balance."""
from __future__ import annotations

import json

import pyarrow as pa
import pyarrow.parquet as pq

from support import DEEP_JSON, TempDirTestCase, edit_rows, read_parquet, retained_parquet_readers, run_cli, write_rows
from wire_fixtures import FIELD_SCHEMA, BitWriter, pack_bits
import extract_round_rewards as rr

OEPI, MONEY, STATE = rr.OEPI, rr.MONEY_GROUP, rr.PLAYER_STATE_GROUPS[0]
H = {"Owner": 11, "TrackedRewards": 18, "RewardName": 28, "InstancesOfReward": 30,
     "RewardGrantStrategy": 31, "Source": 32, rr.EORB: 34, rr.PLAYERS: 47,
     "SubjectUniqueId": 48, "bIsAfk": 49, "ConnectionStatus": 50}
REWARDS = list(range(19, 28))
INFO, STATE_GUID, CONTROLLER = 900, 500, 206
SUBJECT = "-".join("a" * width for width in (8, 4, 4, 4, 12))


def fstring(text):
    data = text.encode() + b"\0"
    return BitWriter().write(len(data), 32).raw(data, 8 * len(data))


def leaf(width, value):
    return pack_bits((value, width))


def fname_leaf(name):
    return BitWriter().write(0, 1).extend(fstring(name)).write(0, 32).to_bytes()


def array(length, elements, *, trailer=False):
    """An array window: length, then (index + 1, (handle + 1, width, payload)..., 0)..., 0."""
    w = BitWriter().packed(length)
    for index, leaves in elements:
        w.packed(index + 1)
        for handle, (payload, width) in leaves:
            w.packed(handle + 1).packed(width).raw(payload, width)
        w.packed(0)
    w.packed(0)
    if trailer:
        w.packed(0)
    return w.to_bytes()


def element(name, strategy, credits, *, values=None, instances=1, source=0):
    rewards = values or {1: credits}
    leaves = [(h, leaf(32, rewards.get(i, 0) & 0xFFFFFFFF)) for i, h in enumerate(REWARDS)]
    return leaves + [(H["RewardName"], fname_leaf(name)), (H["InstancesOfReward"], leaf(32, instances)),
                     (H["RewardGrantStrategy"], leaf(2, strategy)), (H["Source"], leaf(3, source))]


def row(t, group, name, *, actor=INFO, handle=0, window=None, i64=None, boolean=None, packet=None):
    raw, bits = window if window else (None, 0)
    return {"time_ms": t, "packet_id": t if packet is None else packet, "actor_net_guid": actor,
            "group_path": group, "field_name": name, "handle": handle, "bit_count": bits,
            "raw_bits": raw, "value_i64": i64, "value_bool": boolean}


def owners():
    return [row(1, OEPI, "Owner", handle=H["Owner"], i64=CONTROLLER),
            row(1, STATE, "Owner", actor=STATE_GUID, i64=CONTROLLER)]


def rewards_window(t, length, elements, **kw):
    return row(t, OEPI, "TrackedRewards", handle=H["TrackedRewards"], window=array(length, elements, **kw))


def money(t, value):
    return row(t, MONEY, "Money", actor=STATE_GUID, i64=value)


def end_of_round(t, value):
    return row(t, OEPI, rr.EORB, handle=H[rr.EORB], i64=value)


def players_window(t, status, afk):
    subject = BitWriter().write(0xF8, 8).extend(fstring("Riot")).extend(fstring(SUBJECT)).to_bytes()
    leaves = [(H["SubjectUniqueId"], subject), (H["bIsAfk"], leaf(1, afk)), (H["ConnectionStatus"], leaf(3, status))]
    return row(t, OEPI, rr.PLAYERS, handle=H[rr.PLAYERS], window=array(1, [(0, leaves)]))


def won_round(t0=1000, *, money_after=3800, before=800, values=None):
    """A round: a WinRound element paid at round end, then E and Money."""
    return [rewards_window(t0, 1, [(0, element("WinRound", 1, 3000, values=values))]),
            end_of_round(t0 + 7000, before), money(t0 + 7000, money_after),
            rewards_window(t0 + 7100, 0, [])]


class ExtractRoundRewardsTests(TempDirTestCase):
    COLUMNS = ("time_ms", "packet_id", "actor_net_guid", "group_path", "field_name", "handle",
               "bit_count", "raw_bits", "value_i64", "value_bool")
    SCHEMA = pa.schema([FIELD_SCHEMA.field(name) for name in COLUMNS])

    def setUp(self):
        self.export = self.tmp()

    def write(self, rows, *, rewards=REWARDS, suffix="", players=None, joined=True):
        fields = [{"handle": h, "name": n + suffix, "compatible_checksum": 0} for n, h in H.items()]
        fields += [{"handle": h, "name": "Rewards" + suffix, "compatible_checksum": 0}
                   for h in rewards]
        (self.export / "manifest.json").write_text(json.dumps({
            "players": [{"actor_net_guid": STATE_GUID, "subject": SUBJECT}] if players is None else players,
            "net_field_export_groups": [{"path": OEPI, "fields": fields}]}), encoding="utf-8")
        base = owners() if joined else owners()[:1]
        write_rows(self.export / "fields.parquet", [*base, *rows], self.SCHEMA)
        return self.export

    def build(self, rows, **kw):
        return rr.build(self.write(rows, **kw))

    def with_money_component(self, rows, component):
        path = self.write(rows) / "fields.parquet"
        table = read_parquet(path)
        values = [component if name == MONEY else None for name in table["group_path"].to_pylist()]
        pq.write_table(table.append_column("object_net_guid", pa.array(values, pa.uint32())), path)

    def test_missing_coordinates_agree_with_explicit_nulls_but_reject_invalid_present_values(self):
        expected = self.build(won_round())
        path = self.export / "fields.parquet"
        table = read_parquet(path)
        for key in ("object_net_guid", "channel_index"):
            with self.subTest(key=key):
                pq.write_table(table.append_column(key, pa.nulls(len(table), pa.uint32())), path)
                with retained_parquet_readers() as readers:
                    self.assertEqual(rr.build(self.export), expected)
                    self.assertEqual([r.test_path for r in readers], [str(path)])
                    self.assertTrue(readers[0].closed)
                pq.write_table(table.append_column(key, pa.array([-1] * len(table))), path)
                with self.assertRaisesRegex(ValueError, key):
                    rr.build(self.export)

    def test_money_rows_from_a_reassigned_component_cannot_certify_a_reward(self):
        self.with_money_component([*won_round(), dict(money(1200, 1), actor_net_guid=STATE_GUID + 20)], 78)
        with self.assertRaisesRegex(ValueError, "component"):
            rr.build(self.export)

    def test_a_controller_cannot_be_the_info_actor(self):
        path = self.write(won_round()) / "fields.parquet"
        with edit_rows(path) as rows:
            for row in rows:
                if row["field_name"] == "Owner":
                    row["value_i64"] = INFO
        with self.assertRaisesRegex(ValueError, "Owner"):
            rr.build(self.export)

    def test_a_reward_balance_cannot_come_from_a_self_owned_component(self):
        self.with_money_component(won_round(), STATE_GUID)
        with self.assertRaisesRegex(ValueError, "object_net_guid"):
            rr.build(self.export)

    def test_credits_are_the_little_endian_second_window_and_the_round_end_agrees(self):
        rows, counts, problems = self.build(won_round(values={1: 3000, 4: 2, 5: -1}))
        self.assertEqual(problems, [])
        self.assertEqual([(r["reward_name"], r["credits"], r["grant_strategy"], r["end"], r["subject"])
                          for r in rows], [("WinRound", 3000, 1, "ended by truncation", SUBJECT)])
        self.assertEqual(rows[0]["rewards"], [0, 3000, 0, 0, 2, -1, 0, 0, 0])
        self.assertEqual(counts["round ends: equal"], 1)
        self.assertEqual(counts["child Rewards rows"], 0)
        self.assertEqual(counts["parent leaves without a child row"], 9)

    def test_sparse_growth_and_truncation_do_not_invent_lives_or_zero_credits(self):
        rows, counts, problems = self.build([
            rewards_window(10, 1, []), rewards_window(20, 0, []),
            rewards_window(30, 3, [(1, element("WinRound", 1, 3000))]),
            end_of_round(40, 800), money(40, 3800), rewards_window(50, 0, [])])
        self.assertEqual(problems, [])
        self.assertEqual([(r["slot"], r["end"]) for r in rows], [(1, "ended by truncation")])
        self.assertEqual(counts["unobserved slots truncated"], 3)
        self.assertEqual(counts["lives ended by truncation"], 1)
        self.assertEqual(counts["round ends: unobserved reward slots"], 1)
        self.assertEqual(counts["round ends: equal"], 0)

    def test_round_end_without_a_window_is_counted_separately(self):
        rows, counts, problems = self.build([end_of_round(50, 800), money(50, 800)])
        self.assertEqual((rows, problems), ([], []))
        self.assertEqual(counts["round ends"], 1)
        self.assertEqual(counts["round ends: no TrackedRewards window yet"], 1)
        self.assertEqual(counts["round ends: equal"], 0)

    def test_a_round_end_after_the_last_money_write_is_unchanged_not_missing(self):
        _, counts, problems = self.build([
            rewards_window(10, 1, [(0, element("WinRound", 1, 3000))]),
            money(20, 3800), end_of_round(30, 800)])
        self.assertEqual(problems, [])
        self.assertEqual(counts["round ends: balance already the expected value, no Money row"], 1)
        self.assertEqual(counts["round ends: no Money at or after E"], 0)
        _, counts, problems = self.build([
            rewards_window(10, 1, [(0, element("WinRound", 1, 3000))]),
            money(20, 1000), end_of_round(30, 800)])
        self.assertEqual(problems, [])
        self.assertEqual(counts["round ends: balance already the expected value, no Money row"], 0)
        self.assertEqual(counts["round ends: no Money at or after E"], 1)

    def test_property_guid_suffixed_declarations_and_rows_are_read(self):
        suffix = "_0_" + "B" * 32
        rows = [dict(r, field_name=r["field_name"] + suffix) for r in won_round()]
        rows, counts, problems = self.build(rows, suffix=suffix)
        self.assertEqual(problems, [])
        self.assertEqual([(r["reward_name"], r["credits"]) for r in rows], [("WinRound", 3000)])
        self.assertEqual(counts["round ends: equal"], 1)

    def test_reward_mask_preserves_nulls_and_sliced_local_dictionaries(self):
        suffix = "_1_" + "A1" * 16
        groups = [OEPI, OEPI, STATE, MONEY, MONEY, None, OEPI]
        names = [rr.PLAYERS, rr.ARRAY + suffix, "Owner" + suffix, "Money",
                 "Money" + suffix.lower(), "Owner", None]
        table = pa.table({"group_path": groups, "field_name": names})
        expected = [True, True, True, True, False, None, None]
        self.assertEqual(rr._mask(table).to_pylist(), expected)
        parts = [pa.table([c.dictionary_encode() for c in part.columns], names=table.column_names)
                 for part in (table.slice(0, 2), table.slice(2))]
        self.assertEqual(rr._mask(pa.concat_tables(parts).slice(1)).to_pylist(), expected[1:])

    def test_reward_mask_preserves_null_entries_inside_each_dictionary(self):
        def dictionary(values):
            return pa.DictionaryArray.from_arrays([0, 1, 2], pa.array(values))
        batch = pa.record_batch([dictionary([None, OEPI, MONEY]), dictionary(["Owner", None, "Money"])],
                                names=["group_path", "field_name"])
        self.assertEqual(rr._mask(batch).to_pylist(), [None, None, True])

    def test_same_packet_money_and_truncation_respect_physical_order(self):
        _, counts, problems = self.build([
            rewards_window(10, 1, [(0, element("WinRound", 1, 3000))]),
            money(20, 800), end_of_round(20, 800), money(20, 3800), rewards_window(20, 0, [])])
        self.assertEqual(problems, [])
        self.assertEqual(counts["round ends: equal"], 1)

    def test_split_grants_require_both_observed_balance_steps(self):
        for previous, errors in ((1350, 0), (1300, 1)):
            _, counts, problems = self.build([
                money(5, previous),
                rewards_window(10, 2, [(0, element("LoseSaveRoundAttacker", 0, 1000)),
                                       (1, element("MissingPlayer(s)", 0, 200))]),
                end_of_round(10, 2350), money(10, 2550)])
            self.assertEqual(len(problems), errors)
            self.assertEqual(counts["round ends: unexplained"], errors)
            self.assertEqual(counts["round ends: equal, save grant in E and missing-player grant after E"],
                             1 - errors)

    def test_a_money_balance_off_the_rewards_is_unexplained_and_fails_the_run(self):
        out = self.tmp() / "round_rewards.parquet"
        self.write(won_round(money_after=3801))
        code, stdout, stderr = run_cli(rr.main, "--export", self.export, "--out", out)
        self.assertEqual(code, 1)
        self.assertIn("round ends: unexplained: 1", stdout)
        self.assertIn("1 of 1 checked round ends are unexplained", stderr)
        self.assertFalse(out.exists())

    def test_the_cap_round_start_grants_and_resets_are_their_own_categories(self):
        rounds = [
            *won_round(1000, before=8000, money_after=9000),
            # A round-start grant written with E is paid on top of it.
            # A plant bonus is paid when granted, so E already holds it.
            rewards_window(20000, 2, [(0, element("LoseRound", 1, 1900)),
                                      (1, element("SP1-K3 Inititated", 0, 300, source=3))]),
            rewards_window(27000, 3, [(2, element("RoundNumStart", 0, 2400))]),
            end_of_round(27000, 100), money(27000, 4400), rewards_window(27100, 0, []),
            # A side switch resets the balance to GameStart's credits.
            rewards_window(40000, 1, [(0, element("LoseRound", 1, 1900))]),
            rewards_window(47000, 2, [(1, element("GameStart", 0, 800))]),
            end_of_round(47000, 800), money(47000, 800), rewards_window(47100, 0, []),
        ]
        rows, counts, problems = self.build(rounds)
        self.assertEqual(problems, [])
        self.assertEqual({k: counts[k] for k in rr.ROUND_KEYS if counts[k]}, {
            "round ends": 3, "round ends: equal": 1, "round ends: of the equal, capped at 9000": 1,
            "round ends: equal, a round-start grant added after E": 1,
            "round ends: equal, reset to the GameStart/OvertimeStart credits": 1})
        self.assertEqual(sorted(r["reward_name"] for r in rows),
                         ["GameStart", "LoseRound", "LoseRound", "RoundNumStart", "SP1-K3 Inititated", "WinRound"])

    def test_an_unchanged_balance_and_a_disconnected_player_are_named_not_equal(self):
        rows, counts, problems = self.build([
            money(10, 3800), *won_round(1000, money_after=3500)[:2], rewards_window(8100, 0, []),
            money(9000, 3500),
            players_window(10000, rr.DISCONNECTED, 1), *won_round(20000, money_after=800)])
        self.assertEqual(problems, [])
        self.assertEqual(counts["round ends: balance already the expected value, no Money row"], 1)
        self.assertEqual(counts["round ends: player not connected or AFK"], 1)
        self.assertEqual(counts["round ends: unexplained"], 0)

    def test_a_connected_player_off_the_rewards_stays_unexplained_unless_afk(self):
        for afk, named in ((0, 0), (1, 1)):
            _, counts, _ = self.build([players_window(10, 4, afk), *won_round(money_after=800)])
            self.assertEqual(counts["round ends: player not connected or AFK"], named)
            self.assertEqual(counts["round ends: unexplained"], 1 - named)

    def test_a_child_status_row_without_its_value_is_refused_not_read_as_a_number(self):
        for member, kwargs in (("ConnectionStatus", {"i64": None}), ("bIsAfk", {"boolean": None})):
            child = row(1000, OEPI, f"{rr.PLAYERS}[0].{member}", handle=H[member], **kwargs)
            with self.subTest(member=member), self.assertRaisesRegex(ValueError, f"child {member} row at 1000 ms"):
                self.build([players_window(10, 4, 0), child])

    def test_a_child_status_row_with_a_value_still_compares_to_its_leaf(self):
        child = row(10, OEPI, f"{rr.PLAYERS}[0].ConnectionStatus", handle=H["ConnectionStatus"], i64=4)
        _, counts, problems = self.build([players_window(10, 4, 0), child])
        self.assertEqual(counts["child status rows equal to their leaf"], 1)
        self.assertEqual([p for p in problems if "differs from its parent leaf" in p], [])

    def test_reassigned_or_removed_viewer_slot_expires_only_at_the_change(self):
        for length, delta in ((0, {}), (1, {0: {"SubjectUniqueId": "other"}})):
            history = rr._connection_history([
                ((20, 2, 4), INFO, length, delta),
                ((10, 1, 1), INFO, 1, {0: {"SubjectUniqueId": SUBJECT, "bIsAfk": 1}})])
            self.assertTrue(rr._disconnected_at(history[SUBJECT], (20, 2, 3)))
            self.assertFalse(rr._disconnected_at(history[SUBJECT], (20, 2, 5)))
            self.assertFalse(rr._disconnected_at(history["other"], (20, 2, 5)))

    def test_a_money_row_written_at_the_round_end_is_not_an_unchanged_balance(self):
        _, counts, _ = self.build([money(10, 3800), *won_round(money_after=3500)])
        self.assertEqual(counts["round ends: balance already the expected value, no Money row"], 0)
        self.assertEqual(counts["round ends: unexplained"], 1)

    def test_overtime_start_can_pay_a_separate_missing_player_grant(self):
        start = element("OvertimeStart", 0, 5000)
        missing = element("MissingPlayer(s)", 0, 1200)
        window = rewards_window(20, 2, [(0, start), (1, missing)])
        for early in (True, False):
            writes = [window, end_of_round(20, 5000)]
            writes.insert(0 if early else 2, dict(money(20, 6200), packet_id=10 if early else 30))
            with self.subTest(early=early):
                _, counts, problems = self.build([*writes, money(31, 2500)])
                self.assertEqual(problems, [])
                self.assertEqual(counts["round ends: equal, overtime reset plus missing-player grant"], 1)
                self.assertEqual(counts["Money written earlier at the timestamp of E"], int(early))

    def test_overtime_extension_needs_exact_evidence_from_one_packet(self):
        for name, amount, base, seen, packet in (
                ("MissingPlayer(s)", 1200, 5000, 6201, 20),
                ("MissingPlayer(s)", 1200, 4999, 6200, 20),
                ("MissingPlayer(s)", 1200, 5000, 6200, 19),
                ("MissingPlayer(s)", -200, 5000, 4800, 20),
                ("Other", 1200, 5000, 6200, 20)):
            window = rewards_window(20, 2, [(0, element("OvertimeStart", 0, 5000)),
                                            (1, element(name, 0, amount))])
            with self.subTest(name=name, amount=amount, base=base, seen=seen, packet=packet):
                _, counts, problems = self.build([dict(window, packet_id=packet), end_of_round(20, base),
                                                  money(20, seen)])
                self.assertEqual(counts["round ends: unexplained"], 1)
                self.assertEqual(len(problems), 1)

    def test_earlier_grant_is_not_reported_as_a_write_after_e(self):
        window = rewards_window(20, 2, [(0, element("LoseRound", 1, 1900)),
                                        (1, element("RoundNumStart", 0, 2400))])
        _, counts, problems = self.build([money(20, 4400), window, end_of_round(20, 100)])
        self.assertEqual(problems, [])
        self.assertEqual(counts["round ends: equal, a round-start grant in earlier Money"], 1)
        self.assertEqual(counts["round ends: equal, a round-start grant added after E"], 0)

    def test_overtime_grant_needs_an_observed_same_tick_balance(self):
        window = rewards_window(20, 2, [(0, element("OvertimeStart", 0, 5000)),
                                        (1, element("MissingPlayer(s)", 0, 1200))])
        _, counts, problems = self.build([window, end_of_round(20, 5000), money(21, 6200)])
        self.assertEqual(counts["round ends: unexplained"], 1)
        self.assertEqual(len(problems), 1)

    def test_conflicting_resets_never_pick_the_last_value(self):
        window = rewards_window(20, 2, [(0, element("GameStart", 0, 800)),
                                        (1, element("OvertimeStart", 0, 5000))])
        _, counts, problems = self.build([window, end_of_round(20, 5000), money(20, 5000)])
        self.assertEqual(counts["round ends: unexplained"], 1)
        self.assertEqual(len(problems), 1)

    def test_reset_before_e_is_the_observed_balance_unless_the_packet_writes_again(self):
        reset = rewards_window(20, 1, [(0, element("OvertimeStart", 0, 5000))])
        for later in ([], [money(21, 3300)], [money(20, 3300)]):
            with self.subTest(later=later):
                _, counts, problems = self.build([money(20, 5000), reset, end_of_round(20, 100), *later])
                conflict = bool(later and later[0]["time_ms"] == 20)
                self.assertEqual(len(problems), int(conflict))
                self.assertEqual(counts["round ends: equal, reset to the GameStart/OvertimeStart credits"],
                                 1 - int(conflict))

    def test_prior_balance_cannot_hide_a_conflicting_reset(self):
        reset = rewards_window(20, 1, [(0, element("GameStart", 0, 800))])
        for prior, expected in ((800, 1), (100, 0)):
            _, counts, _ = self.build([money(10, prior), reset, end_of_round(20, 100), money(21, 500)])
            self.assertEqual(counts["round ends: balance already the expected value, no Money row"], expected)
            self.assertEqual(counts["round ends: unexplained"], 1 - expected)

    def test_earlier_same_packet_money_cannot_be_reported_as_absent(self):
        first, end = won_round()[:2]
        for value in (3800, 3801, None):
            with self.subTest(value=value):
                _, counts, _ = self.build([first, money(8000, value), end, money(8100, 3800)])
                self.assertEqual(counts["round ends: equal"], int(value == 3800))
                self.assertEqual(counts["round ends: unexplained"], int(value == 3801))
                self.assertEqual(counts["round ends: earlier Money without a value"], int(value is None))
                self.assertEqual(counts["Money written earlier at the timestamp of E"], 1)

    def test_a_round_end_or_money_without_a_value_is_its_own_category(self):
        window = rewards_window(1000, 1, [(0, element("WinRound", 1, 3000))])
        for label, rows, key in (
                ("E", [window, end_of_round(8000, None), money(8000, 3800)], "E without a value"),
                ("Money", [window, end_of_round(8000, 800), money(8000, None), money(8100, 3800)],
                 "next Money without a value")):
            with self.subTest(label=label):
                _, counts, _ = self.build(rows)
                self.assertEqual({k: counts[k] for k in rr.ROUND_KEYS if counts[k]},
                                 {"round ends": 1, f"round ends: {key}": 1})
                self.assertEqual(counts["Money rows without a value"], label == "Money")

    def test_reconnecting_controllers_need_consistent_links_in_both_directions(self):
        changed = row(300, OEPI, "Owner", handle=H["Owner"], i64=208)
        reconnect = row(350, STATE, "Owner", actor=STATE_GUID, i64=208)
        rows, counts, problems = self.build([changed, reconnect, *won_round()])
        self.assertEqual((problems, counts["round ends: equal"], rows[0]["subject"]), ([], 1, SUBJECT))
        for updates in ([changed], [dict(changed, actor_net_guid=902, value_i64=CONTROLLER)],
                        [dict(changed, actor_net_guid=902), reconnect], [dict(changed, value_i64=None)]):
            with self.subTest(updates=updates):
                rows, counts, problems = self.build([*updates, *won_round()])
                self.assertTrue(problems)
                self.assertEqual(counts["round ends: info not joined to a PlayerState"], 1)
                self.assertIsNone(rows[0]["subject"])
                self.assertIsNone(rows[0]["player_state_net_guid"])

    def test_a_clear_after_the_award_preserves_the_unambiguous_identity(self):
        clears = [dict(r, time_ms=7000, packet_id=7000, value_i64=0) for r in owners()]
        rows, counts, problems = self.build([*won_round(), *clears])
        self.assertEqual((problems, counts["round ends: equal"], rows[0]["subject"]), ([], 1, SUBJECT))

    def test_a_run_whose_round_ends_join_no_player_and_check_nothing_fails(self):
        _, counts, problems = self.build(won_round(), joined=False)
        self.assertEqual(counts["round ends: info not joined to a PlayerState"], 1)
        self.assertEqual(len(problems), 1)
        self.assertIn("none of 1 round ends could be checked", problems[0])

    def test_a_child_row_must_carry_its_parent_leaf(self):
        rounds = won_round()
        for value, problem in ((3000, False), (2999, True)):
            child = row(1000, OEPI, "TrackedRewards[0].Rewards", handle=REWARDS[1], window=leaf(32, value))
            _, counts, problems = self.build([*rounds, child])
            self.assertEqual(bool(problems), problem, problems)
            self.assertEqual(counts["child Rewards rows equal to their leaf"], 0 if problem else 1)
        _, _, problems = self.build([*rounds, row(5, OEPI, "TrackedRewards[0].Rewards", handle=REWARDS[1],
                                                  window=leaf(32, 3000))])
        self.assertIn("1 child Rewards row(s) have no leaf in their parent window", problems)

    def test_a_second_child_cannot_hide_a_conflict_or_reuse_one_parent(self):
        credit = row(1000, OEPI, "TrackedRewards[0].Rewards", handle=REWARDS[1], window=leaf(32, 3000))
        status = row(10, OEPI, f"{rr.PLAYERS}[0].ConnectionStatus", handle=H["ConnectionStatus"], i64=4)
        cases = ([*won_round(), dict(credit, raw_bits=leaf(32, 99)[0]), credit],
                 [*won_round(), credit, credit],
                 [players_window(10, 4, 0), status, status],
                 [players_window(10, 1, 0), players_window(10, 4, 0), status])
        for i, updates in enumerate(cases):
            with self.subTest(i=i):
                self.write(updates)
                self.assert_export_refused(rr.main, self.export, self.tmp() / "out", prior=b"old")

    def test_status_and_rewards_children_require_a_canonical_slot_and_declared_handle(self):
        for name, handle, value in (
                ("TrackedRewards[0].NotRewards", REWARDS[1], {"window": leaf(32, 3000)}),
                ("TrackedRewards[0].Rewards", H["Source"], {"window": leaf(32, 3000)}),
                (f"{rr.PLAYERS}[+0].ConnectionStatus", H["ConnectionStatus"], {"i64": 4}),
                (f"{rr.PLAYERS}[00].ConnectionStatus", H["ConnectionStatus"], {"i64": 4}),
                (f"{rr.PLAYERS}[0].ConnectionStatus", H["bIsAfk"], {"i64": 4}),
                (f"{rr.PLAYERS}[0].ConnectionStatus", H["ConnectionStatus"], {"i64": 4, "boolean": True})):
            child = row(1000, OEPI, name, handle=handle, **value)
            with self.subTest(name=name, handle=handle, value=value):
                self.write([players_window(1000, 4, 0), *won_round(), child])
                self.assert_export_refused(rr.main, self.export, self.tmp() / "out", prior=b"old")

    def test_noncanonical_arrays_and_wrong_member_widths_never_prove_a_grant(self):
        one = won_round()[0]
        for handle, width, value in ((H["RewardGrantStrategy"], 3, 1), (H["RewardGrantStrategy"], 2, 3),
                                     (H["Source"], 2, 0), (H["InstancesOfReward"], 8, 1), (999, 32, 0)):
            with self.subTest(handle=handle, width=width), self.assertRaises(ValueError):
                update = rewards_window(1001, 1, [(0, [(handle, leaf(width, value))])])
                self.build([one, update])
        raw = one["raw_bits"]
        for edits in ({"raw_bits": bytes([raw[0] | 1, 0]) + raw[1:], "bit_count": one["bit_count"] + 8},
                      {"handle": H["Source"]}, {"value_i64": 1}):
            with self.subTest(edits=list(edits)), self.assertRaises(ValueError):
                self.build([dict(one, **edits)])

    def test_disconnection_needs_the_expected_account_frame_and_status_widths(self):
        for prefix, kind in ((1, "Riot"), (0xF8, "Other")):
            subject = BitWriter().write(prefix, 8).extend(fstring(kind)).extend(fstring(SUBJECT)).to_bytes()
            leaves = [(H["SubjectUniqueId"], subject), (H["ConnectionStatus"], leaf(3, 1))]
            window = row(10, OEPI, rr.PLAYERS, handle=H[rr.PLAYERS], window=array(1, [(0, leaves)]))
            with self.subTest(prefix=prefix, kind=kind):
                _, counts, problems = self.build([window, *won_round(money_after=900)])
                self.assertTrue(problems)
                self.assertEqual(counts["SubjectUniqueId leaves not read"], 1)
                self.assertEqual(counts["round ends: player not connected or AFK"], 0)
        for member, bits, value in (("bIsAfk", 2, 2), ("ConnectionStatus", 8, 1),
                                    ("ConnectionStatus", 3, 7), ("ConnectionStatus", 3, 0)):
            window = array(1, [(0, [(H[member], leaf(bits, value))])])
            with self.subTest(member=member, value=value), self.assertRaises(ValueError):
                self.build([row(10, OEPI, rr.PLAYERS, handle=H[rr.PLAYERS], window=window)])

    def test_contradictory_money_and_owners_cannot_certify_an_equal_round_end(self):
        for index, edits in ((0, {"value_bool": False}), (1, {"value_bool": True}),
                             (1, {"raw_bits": leaf(32, 801)[0], "bit_count": 32}),
                             (2, {"raw_bits": leaf(32, 3801)[0], "bit_count": 32}),
                             (2, {"value_i64": 3800 + 2**32})):
            rows = won_round()
            rows[index].update(edits)
            with self.subTest(index=index, fields=list(edits)):
                self.write(rows)
                self.assert_export_refused(rr.main, self.export, self.tmp() / "out", prior=b"old")
        self.write(won_round())
        path = self.export / "fields.parquet"
        table = read_parquet(path)
        for key, kind in (("time_ms", pa.float64()), ("actor_net_guid", pa.float64()),
                          ("handle", pa.float64()), ("packet_id", pa.float64()), ("value_i64", pa.float64())):
            with self.subTest(column=key):
                pq.write_table(table.set_column(table.schema.get_field_index(key), key, table[key].cast(kind)), path)
                self.assert_export_refused(rr.main, self.export, self.tmp() / "out", prior=b"old")
        for key, val in (("object_net_guid", 12), ("value_f64", 0.), ("value_str", "")):
            with self.subTest(column=key):
                pq.write_table(table.append_column(key, [pa.array([val] + [None] * (len(table) - 1))]), path)
                self.assert_export_refused(rr.main, self.export, self.tmp() / "out", prior=b"old")

    def test_a_missing_strategy_cannot_prove_an_immediate_grant(self):
        window = rewards_window(1000, 1, [(0, [(REWARDS[1], leaf(32, 800))])])
        _, counts, problems = self.build([window, end_of_round(1000, 800), money(1000, 1600)])
        self.assertEqual(problems, [])
        self.assertEqual(counts["round ends: unobserved reward slots"], 1)
        self.assertEqual(sum(counts[k] for k in rr.ROUND_KEYS if k.startswith("round ends: equal")), 0)

    def test_children_must_belong_to_the_same_actor_channel_as_the_window(self):
        child = row(1000, OEPI, "TrackedRewards[0].Rewards", handle=REWARDS[1], window=leaf(32, 3000))
        self.write([*won_round(), child])
        path = self.export / "fields.parquet"
        table = read_parquet(path)
        pq.write_table(table.append_column("channel_index", [pa.array([7] * (len(table) - 1) + [8])]), path)
        out = self.tmp() / "out"
        out.write_bytes(b"old")
        code, stdout, err = run_cli(rr.main, "--export", self.export, "--out", out)
        self.assertEqual((code, out.read_bytes()), (1, b"old"))
        self.assertIn("child Rewards rows equal to their leaf: 0", stdout)
        self.assertIn("1 child Rewards row(s) have no leaf", err)

    def test_conflicting_children_for_a_strategy_or_source_do_not_pass_unchecked(self):
        for member, width, val in (("InstancesOfReward", 32, 3), ("Source", 3, 5), ("RewardGrantStrategy", 2, 0)):
            child = row(1000, OEPI, f"TrackedRewards[0].{member}", handle=H[member],
                        window=leaf(width, val), i64=val)
            with self.subTest(member=member):
                self.write([*won_round(), child])
                self.assert_export_refused(rr.main, self.export, self.tmp() / "out", prior=b"old")

    def test_a_rename_ends_a_life_and_keeps_the_leaves_it_did_not_resend(self):
        rows, counts, _ = self.build([
            rewards_window(1000, 1, [(0, element("Kill", 1, 200))]),
            rewards_window(2000, 1, [(0, [(H["RewardName"], fname_leaf("Death"))])]),
            rewards_window(3000, 1, [], trailer=True)])
        self.assertEqual([(r["reward_name"], r["credits"], r["first_ms"], r["end"]) for r in rows],
                         [("Kill", 200, 1000, "ended by rename"), ("Death", 200, 2000, "open")])
        self.assertEqual((counts["windows with a zero trailer"], counts["lives ended by rename"],
                          counts["lives open at the end"]), (1, 1, 1))

    def test_zero_width_is_not_a_signed_reward_counter(self):
        with self.assertRaises(rr.InputError):
            rr.leaf_int(b"", 0, signed=True)
        self.assertEqual(rr.leaf_int(b"", 0, signed=False), 0)

    def test_a_trailer_that_is_not_zero_is_refused(self):
        raw, bits = array(0, [])
        self.assertEqual(rr.array_window(raw, bits), ((0, 0, []), False))
        bad = BitWriter().packed(0).packed(0).packed(1).to_bytes()
        with self.assertRaises(rr.InputError):
            rr.array_window(*bad)

    def test_rewards_must_be_nine_consecutive_declarations(self):
        rows, _, problems = self.build(won_round(), rewards=[19, 20, 21, 22, 23, 24, 25, 26, 28])
        self.assertEqual(rows, [])
        self.assertIn("not 9 consecutive", problems[0])

    def test_a_non_empty_window_without_declared_rewards_handles_is_a_problem(self):
        only_rewards = rewards_window(10, 1, [(0, [
            (h, leaf(32, 3000 if i == rr.CREDITS_INDEX else 0))
            for i, h in enumerate(REWARDS)])])
        for label, rows in (("round", won_round()), ("rewards leaves", [only_rewards]),
                            ("unobserved slot", [rewards_window(10, 1, [])])):
            with self.subTest(label=label):
                got, counts, problems = self.build(rows, rewards=[])
                self.assertEqual(got, [])
                self.assertEqual(problems, ["TrackedRewards window observed without declared Rewards handles"])
                self.assertGreater(counts["TrackedRewards windows"], 0)

    def test_a_window_without_any_oepi_declarations_is_not_trusted_empty(self):
        export = self.write(won_round(), rewards=[])
        manifest = json.loads((export / "manifest.json").read_text(encoding="utf-8"))
        manifest["net_field_export_groups"] = []
        (export / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8", newline="\n")
        rows, counts, problems = rr.build(export)
        self.assertEqual(rows, [])
        self.assertIn("TrackedRewards window observed without declared Rewards handles", problems)

    def test_missing_rewards_declarations_fail_the_cli_without_writing(self):
        out = self.tmp() / "round_rewards.parquet"
        self.write(won_round(), rewards=[])
        code, stdout, stderr = run_cli(rr.main, "--export", self.export, "--out", out)
        self.assertEqual(code, 1)
        self.assertIn("TrackedRewards window observed without declared Rewards handles", stderr)
        self.assertFalse(out.exists())

    def test_legitimate_empty_exports_without_rewards_declarations_stay_valid(self):
        for label, rows in (
                ("no rows", []),
                ("round end without a window", [end_of_round(50, 800), money(50, 800)]),
                ("empty window", [rewards_window(10, 0, [])])):
            with self.subTest(label=label):
                got, _, problems = self.build(rows, rewards=[])
                self.assertEqual((got, problems), ([], []))

    def test_ambiguous_reward_declarations_are_refused(self):
        rows, _, problems = self.build(won_round(), rewards=[*REWARDS, REWARDS[0]])
        self.assertEqual(rows, [])
        self.assertEqual(problems, [f"repeated OwnerExclusivePlayerInfo handle {REWARDS[0]}"])

    def test_bad_roster_is_refused_before_publishing(self):
        self.assert_rejects_bad_roster(rr.main, self.write(won_round()))

    def test_missing_or_null_actor_is_unjoined_not_attributed(self):
        for player in ({"subject": "ghost"}, {"actor_net_guid": None, "subject": "ghost"}):
            with self.subTest(player=player):
                rows, counts, problems = rr.build(
                    self.write(won_round(), players=[player], joined=False))
                self.assertEqual(([r["subject"] for r in rows], counts["info actors joined to a PlayerState"],
                                  problems),
                                 ([None], 0, ["none of 1 round ends could be checked: 1 join no PlayerState"]))

    def test_malformed_manifests_are_refused_without_touching_the_output(self):
        self.write(won_round())
        manifest = self.export / "manifest.json"
        valid = manifest.read_text(encoding="utf-8")
        document = json.loads(valid)
        group, = document["net_field_export_groups"]
        repeated = json.dumps(dict(document, net_field_export_groups=[group, group]))
        group["fields"][0]["handle"] = True
        cases = (
            ("deep", '{"x": ' + DEEP_JSON + "}"),
            ("non-object", "[]"),
            ("non-dict player", '{"players": [1]}'),
            ("non-dict group", '{"net_field_export_groups": [1]}'),
            ("repeated group", repeated),
            ("missing fields", json.dumps({"net_field_export_groups": [{"path": OEPI}]})),
            ("bool handle", json.dumps(document)),
            ("duplicate keys", '{"players": [], ' + valid.lstrip()[1:]),
        )
        out = self.tmp() / "round_rewards.parquet"
        for label, text in cases:
            with self.subTest(label=label):
                manifest.write_text(text, encoding="utf-8", newline="\n")
                self.assert_export_refused(rr.main, self.export, out, prior=b"old")

    def test_the_cli_prints_every_count_and_writes_the_view(self):
        out = self.tmp() / "round_rewards.parquet"
        self.write(won_round())
        code, stdout, _ = run_cli(rr.main, "--export", self.export, "--out", out)
        self.assertEqual(code, 0)
        for key in rr.COUNT_KEYS:
            self.assertIn(f"  {key}: ", stdout)
        self.assertIn("round ends: unexplained: 0", stdout)
        table = read_parquet(out)
        self.assertEqual(table.schema, rr.SCHEMA)
        self.assertEqual(table.column("credits").to_pylist(), [3000])


if __name__ == "__main__":
    import unittest
    unittest.main()
