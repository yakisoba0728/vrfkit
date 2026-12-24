"""Emit player connection-state changes from a timeline of slot votes."""
from __future__ import annotations

from wire_bits import WireError

ERROR = "connection_changes"
VOTE_KEYS = ("actor_net_guid", "controller_net_guid", "owner_row_ordinal",
             "owner_time_ms", "array_row_ordinal", "array_time_ms", "index",
             "afk", "status")
VOTE_KEY_SET = frozenset(VOTE_KEYS)
MAX_GUID = 1 << 32


def _fail():
    raise WireError(ERROR)


def _int(value, low, high=None):
    if type(value) is not int or value < low or (high is not None and value > high):
        _fail()
    return value


def _guid(value):
    if type(value) is not int or not 0 < value < MAX_GUID or value & 1:
        _fail()
    return value


def _players(players):
    if type(players) is not tuple or not 1 <= len(players) <= 11:
        _fail()
    seen = set()
    for player in players:
        _guid(player)
        if player in seen:
            _fail()
        seen.add(player)
    return seen


def _vote(vote, time_ms, previous_actor):
    if type(vote) is not dict or vote.keys() != VOTE_KEY_SET:
        _fail()
    actor = _guid(vote["actor_net_guid"])
    _guid(vote["controller_net_guid"])
    owner_ordinal = _int(vote["owner_row_ordinal"], 0)
    array_ordinal = _int(vote["array_row_ordinal"], 0)
    if owner_ordinal == array_ordinal:
        _fail()
    _int(vote["owner_time_ms"], 0, time_ms)
    _int(vote["array_time_ms"], 0, time_ms)
    _int(vote["index"], 0, 5)
    if type(vote["afk"]) is not bool:
        _fail()
    _int(vote["status"], 1, 4)
    if previous_actor is not None and actor <= previous_actor:
        _fail()
    return actor


def _snapshot(snapshot, time_ms, wanted):
    if type(snapshot) is not dict:
        _fail()
    result = {}
    for key, votes in snapshot.items():
        _guid(key)
        if type(votes) is not tuple or not votes:
            _fail()
        previous_actor = None
        for vote in votes:
            previous_actor = _vote(vote, time_ms, previous_actor)
        if key in wanted:
            result[key] = votes
    return result


def changes(timeline, players):
    wanted = _players(players)
    if (not callable(getattr(timeline, "times", None))
            or not callable(getattr(timeline, "at", None))):
        _fail()
    try:
        times = timeline.times()
    except Exception as exc:
        raise WireError(ERROR) from exc
    if type(times) is not tuple:
        _fail()
    previous = {player: set() for player in players}
    last_time = None
    for time_ms in times:
        _int(time_ms, 0)
        if last_time is not None and time_ms <= last_time:
            _fail()
        last_time = time_ms
        try:
            snapshot = timeline.at(time_ms)
        except Exception as exc:
            raise WireError(ERROR) from exc
        current_votes = _snapshot(snapshot, time_ms, wanted)
        # Snapshot all changes before the caller can mutate the source again.
        pending = []
        for player in players:
            votes = current_votes.get(player, ())
            pairs = {(vote["afk"], vote["status"]) for vote in votes}
            if pairs == previous[player]:
                continue
            previous[player] = pairs
            if not pairs:
                kind, afk, status = "missing", None, None
            elif len(pairs) == 1:
                kind = "consensus"
                afk, status = next(iter(pairs))
            else:
                kind, afk, status = "conflict", None, None
            pending.append({
                "time_ms": time_ms,
                "player_state_net_guid": player,
                "kind": kind,
                "afk": afk,
                "status": status,
                "votes": [{name: vote[name] for name in VOTE_KEYS} for vote in votes],
            })
        yield from pending
