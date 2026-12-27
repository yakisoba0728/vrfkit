"""Synthetic declaration, actor and identity witnesses for connection arrays."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import connection_scope as scope
from movement_evidence import Actors
from replication_schema import Declarations
from test_connection_windows import ONE, TWO, account, entry, fstring, window
from wire_bits import WireError
from wire_fixtures import field_row, packed

BUILD = "++Ares-Core+release-13.05"
PLAYER = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
OWNER = "/Script/ShooterGame.OwnerExclusivePlayerInfo"
BASE = "/Game/GameModes/Common/BaseReplayPlayerState.BaseReplayPlayerState_C"
JANUS = "/Game/GameModes/Common/BaseJanusPlayerState.BaseJanusPlayerState_C"
OBSERVER = "/Game/GameModes/Common/BaseObserverPlayerState.BaseObserverPlayerState_C"
ARRAY = "AllPlayersObfuscatedPlayerInformation"
MEMBERS = [(ARRAY, 1349268968), ("SubjectUniqueId", 436080552),
           ("bIsAfk", 2128726062), ("ConnectionStatus", 2394924769)]
PERSON = {11: ("Owner", 1022089157), 20: ("UniqueId", 1496955607), 23: ("Subject", 739601100),
          198: ("SpawnedCharacter", 1413303948)}
PLAYERS = [{"actor_net_guid": 8, "subject": ONE}, {"actor_net_guid": 12, "subject": TWO}]


def schema():
    return {PLAYER: PERSON.copy(), OWNER: {11: PERSON[11], **dict(enumerate(MEMBERS, 47))},
            BASE: dict(enumerate(MEMBERS, 29)), JANUS: dict(enumerate(MEMBERS, 26)),
            OBSERVER: {**PERSON, 29: MEMBERS[0], 32: MEMBERS[3]}}


def opened(state, group):
    return dict(actor_net_guid=state, class_path=group, channel_index=state + 2,
                time_ms=10, packet_id=1, event="open")


def actors():
    return [opened(a, g) for a, g in ((8, PLAYER), (12, PLAYER), (16, OWNER),
                                       (20, BASE), (24, JANUS), (30, OBSERVER))]


def row(group, state, h, value, *, timestamp=20):
    name, checksum = schema()[group][h]
    return field_row(actor_net_guid=state, channel_index=state + 2, time_ms=timestamp, packet_id=timestamp,
                     group_path=group, handle=h, field_name=name, compatible_checksum=checksum,
                     bit_count=len(value) * 8, raw_bits=value)


def evidence(state, key, group=PLAYER):
    return [row(group, state, 20, account(key)), dict(row(group, state, 23, fstring(key)), value_str=key)]


def identities():
    return evidence(8, ONE) + evidence(12, TWO)


def parent(group=BASE, actor=20, handle=29, *, changes=None, size=1, time=30):
    changes = changes if changes is not None else [entry(handle, 0, (1, 2, 3), afk=0)]
    raw, n = window(size, changes)
    return dict(row(group, actor, handle, raw, timestamp=time), bit_count=n)


def context(*, build=BUILD, index=None, fields=None, opens=None, players=PLAYERS, declared=None):
    decl = Declarations(members=schema() if declared is None else declared)
    rows = identities() if fields is None else fields
    if index is not None:
        rows = [dict(r, checkpoint_index=index) for r in rows]
    return scope.Scope(build, index, {index: decl}, Actors(actors() if opens is None else opens),
                       scope.roster(players), rows)


class TestScope(unittest.TestCase):
    def test_exact_build_to_handle_and_group(self):
        prefix = "++Ares-Core+release-"
        for suffix, owner, other, handle in (
                ("11.06", 50, JANUS, 26), ("12.03", 50, JANUS, 26),
                ("12.04", 47, JANUS, 26), ("12.05", 47, JANUS, 26),
                ("12.06", 47, JANUS, 29), ("12.07", 47, BASE, 29),
                ("13.11", 47, BASE, 29), ("china-13.11", 47, BASE, 29)):
            self.assertEqual(scope.routes(prefix + suffix), {OWNER: owner, other: handle})
        for suffix in ("12.10", "12.11", "13.00"):
            self.assertEqual(scope.routes(prefix + suffix), {OWNER: 47})
        self.assertEqual(scope.routes(prefix + "13.04"), {OWNER: 47, BASE: 29, OBSERVER: 29})
        for build in ("13.05", BUILD + "0", prefix + "13.03", prefix + "13.07", None):
            with self.assertRaises(WireError):
                context(build=build)

    def test_pairing_and_redacted_numeric_projection(self):
        for state in (context(), context(fields=list(reversed(identities())))):
            self.assertEqual(state.decode(parent()), (1, [{"index": 0, "player": 8, "afk": False, "status": 4}]))
            later = parent(changes=[entry(29, 0, (3,), status=2)])
            self.assertEqual(state.decode(later), (1, [{"index": 0, "player": None, "afk": None, "status": 2}]))
            self.assertNotIn(ONE, repr(state))

    def test_duplicate_missing_inconsistent_and_noncanonical_accounts(self):
        other = ONE.replace("a", "c")
        rows = identities()
        for bad in (rows[:-1], rows[1:], rows[:2], rows + rows[:1], rows + rows[1:2],
                    rows[:2] + evidence(12, ONE), rows[:2] + evidence(12, other),
                    [dict(rows[0], raw_bits=account(other)), *rows[1:]],
                    [dict(rows[0], value_str=ONE), *rows[1:]],
                    [dict(rows[0], value_f64=1.0), *rows[1:]],
                    [dict(rows[0], actor_net_guid=12), *rows[1:]],
                    [dict(rows[0], group_path=OBSERVER), *rows[1:]],
                    [dict(rows[0], checkpoint_index=1), *rows[1:]]):
            with self.assertRaises(WireError) as err:
                context(fields=bad)
            self.assertNotIn(ONE, str(err.exception))
        with self.assertRaisesRegex(WireError, "^connection_duplicate$"):
            context(fields=rows[:2] + evidence(12, ONE))
        twelve = [dict(actor_net_guid=2 * i + 2, subject=char + ONE[1:])
                  for i, char in enumerate("0123456789ab")]
        for actors_ in ([], PLAYERS + PLAYERS[:1], [*PLAYERS, dict(actor_net_guid=18, subject=ONE)],
                        [dict(r, actor_net_guid=8) for r in PLAYERS], twelve):
            with self.assertRaises(WireError):
                scope.roster(actors_)
        for bad in (1, True, 0, -2, 8.0, 1 << 32):
            with self.assertRaises(WireError):
                scope.roster([dict(actor_net_guid=bad, subject=ONE)])
        for key in (None, ONE.upper(), ONE + "a", TWO.encode()):
            with self.assertRaises(WireError):
                scope.roster([dict(actor_net_guid=8, subject=key)])
        with self.assertRaises(WireError):
            context().decode(parent(changes=[entry(29, 0, (1,), subject=other)]))

    def test_open_actor_and_scope_coordinates(self):
        for col, bad in (("actor_net_guid", 8), ("actor_net_guid", 20.0), ("object_net_guid", 0),
                         ("channel_index", 1), ("packet_id", 0), ("time_ms", 0), ("checkpoint_index", 2),
                         ("time_ms", 11.0), ("packet_id", True), ("channel_index", 22.0)):
            with self.assertRaises(WireError, msg=col):
                context().decode(dict(parent(), **{col: bad}))
        for more in ([opened(20, BASE)], [dict(opened(20, BASE), event="close", time_ms=29, packet_id=28)]):
            with self.assertRaises(WireError):
                context(opens=actors() + more).decode(parent())
        with self.assertRaises(WireError):
            context(opens=actors()[1:])
        with self.assertRaises(WireError):
            context(index=2).decode(parent())
        self.assertEqual(context(index=2).decode(dict(parent(), checkpoint_index=2))[0], 1)

    def test_the_index_of_a_saved_identity_or_origin_cannot_be_a_numeric_alias(self):
        for index in (True, 1., -1, 2**32):
            with self.subTest(index=index), self.assertRaises(WireError):
                context(index=index)
        for alias in (True, 1.):
            with self.subTest(alias=alias), self.assertRaises(WireError):
                context(index=1).decode(dict(parent(), checkpoint_index=alias))

    def test_parent_identity_and_every_declaration(self):
        for key, bad in (("handle", 26), ("handle", 29.0), ("group_path", JANUS), ("field_name", "unknown"),
                         ("compatible_checksum", 0), ("value_i64", 0), ("value_bool", False),
                         ("value_str", "test"), ("value_f64", 0.0)):
            with self.assertRaises(WireError, msg=key):
                context().decode(dict(parent(), **{key: bad}))
        for h in range(29, 33):
            for bad in (None, ("unknown", MEMBERS[h - 29][1]), (MEMBERS[h - 29][0], 0)):
                declared = schema()
                declared[BASE][h] = bad
                with self.assertRaises(WireError):
                    context(declared=declared).decode(parent())
        for name in ("12.06", "12.10", "13.00"):
            with self.assertRaises(WireError):
                context(build="++Ares-Core+release-" + name).decode(parent())

    def test_owner_links_and_spawn_clears_are_strict_references(self):
        owned = dict(row(PLAYER, 8, 11, packed(14)), value_i64=14)
        viewer = dict(row(OWNER, 16, 11, packed(14)), value_i64=14)
        clear = dict(row(PLAYER, 12, 198, packed(0)), value_i64=0)
        state = context(fields=identities() + [viewer, clear, owned])
        self.assertEqual(state.controllers, {14: 8})
        self.assertEqual(state.clears, [(20, 12)])
        self.assertEqual(state.reference(viewer), 14)
        self.assertEqual(state.reference(row(OWNER, 16, 11, packed(0))), 0)
        for field in (owned, viewer, clear):
            for key, bad in (("compatible_checksum", 7), ("handle", 19), ("value_i64", 18),
                             ("value_bool", True), ("value_i64", False), ("value_str", "x"),
                             ("value_f64", 14.0), ("raw_bits", packed(1)), ("bit_count", 7)):
                with self.assertRaises(WireError, msg=key):
                    context(fields=identities() + [dict(field, **{key: bad})])
        with self.assertRaises(WireError):
            context(fields=identities() + [owned, row(PLAYER, 12, 11, packed(14))])
        declared = schema()
        del declared[OWNER][11]
        with self.assertRaises(WireError):
            context(fields=identities() + [viewer], declared=declared)
        with self.assertRaises(WireError):
            context().reference(row(OWNER, 16, 11, packed(3)))
        with self.assertRaises(WireError):
            context().reference(row(OWNER, 16, 11, packed(1 << 22)))

    def test_controller_overlap_depends_on_contributing_writes_in_this_population(self):
        owned = row(PLAYER, 8, 11, packed(20))
        for index in (None, 1):
            for writes in ([owned, parent()], [parent(), owned]):
                with self.assertRaisesRegex(WireError, "connection_controller"):
                    context(index=index, fields=identities() + writes)
            state = context(index=index, fields=identities() + [owned])
            self.assertEqual(state.controllers, {20: 8})
            with self.assertRaisesRegex(WireError, "connection_controller"):
                state.decode(dict(parent(), checkpoint_index=index))

    def test_observer_requires_its_own_actor_and_the_same_checkpoint(self):
        branch = "++Ares-Core+release-13.04"
        third = ONE.replace("a", "d")
        witness = identities() + evidence(30, third, OBSERVER)
        observed = dict(parent(OBSERVER, 30, size=11, changes=[entry(29, 5, (3,), status=2)]), checkpoint_index=0)
        state = context(build=branch, fields=witness, index=0)
        self.assertEqual(state.decode(observed), (11, [{"index": 5, "player": None, "afk": None, "status": 2}]))
        extra = parent(size=11, changes=[entry(29, 10, (1, 2, 3), afk=0, subject=third)])
        self.assertEqual(state.decode(dict(extra, checkpoint_index=0))[1][0]["player"], 30)
        for case in (dict(observed, checkpoint_index=1), dict(observed, group_path=BASE),
                     dict(parent(OBSERVER, 30, size=11, changes=[entry(29, 5, (3,), status=4)]), checkpoint_index=0)):
            with self.assertRaises(WireError):
                state.decode(case)
        with self.assertRaises(WireError):
            context(build=branch, index=0).decode(observed)
        with self.assertRaises(WireError):
            context(build=branch, fields=witness).decode(parent(OBSERVER, 30))
        with self.assertRaises(WireError):
            context(fields=witness)
        with self.assertRaises(WireError):
            context(build=branch, fields=identities() + evidence(30, ONE, OBSERVER))
        declared = schema()
        declared[OBSERVER][30] = MEMBERS[1]
        with self.assertRaises(WireError):
            context(build=branch, index=0, fields=witness, declared=declared).decode(observed)

    def test_rare_subject_and_afk_route_restricted_to_observed_population(self):
        change = entry(29, 0, (1, 2))
        self.assertEqual(context().decode(parent(changes=[change]))[1][0]["status"], None)
        for build, index in ((BUILD, 1), ("++Ares-Core+release-13.04", None)):
            update = parent(changes=[change])
            if index is not None:
                update["checkpoint_index"] = index
            with self.assertRaises(WireError):
                context(build=build, index=index).decode(update)
