"""Vote histories and independent timeout and match-completion witnesses."""
from __future__ import annotations

from collections import defaultdict

from ..wire import WireError, array_window, check_typed_column, empty_payload, is_u32, same_coordinates
from . import team_state
from .property_ids import compatible_enum_checksum
from .export_scan import release_builds
from .inventory_slots import reference, row_reference
from .parameters import CACHE as SUFFIX, scalar, small
from .team_state import ORDER
from .table_delta import check_delta


def _path(relative):
    return "/Game/Voting/" + relative + "." + relative.rsplit("/", 1)[-1] + "_C"


VOTES = {_path("Surrender/SurrenderVote"): ("surrender", None), _path("TimeoutVote"): ("timeout", None),
         **{_path(f"DrawVote/Vote_Draw_Round{n}"): ("draw", n) for n in range(1, 4)}}
OPTIONS = {_path(key): (kind, choice)
           for kind, yes, no in (("surrender", "Surrender/SurrenderYesOption", "Surrender/SurrenderNoOption"),
                                 ("timeout", "TimeoutYesOption", "TimeoutNoOption"),
                                 ("draw", "DrawVote/VoteOption_Draw_DrawMatch", "DrawVote/VoteOption_Draw_ContinueMatch"))
           for key, choice in ((yes, "yes"), (no, "no"))}
GROUPS = VOTES.keys() | OPTIONS.keys()
FIELDS = {
    "CurrentState": (15, compatible_enum_checksum("CurrentState", "EVoteState", 3)),
    "Participants": (16, 274764589), "Requester": (23, 1282042504),
    "VotePeriodSeconds": (14, 2354727697), "Votes": (2, 3299783730), "VotesNeeded": (3, 636732861),
}
CACHE = team_state.GAME[0] + SUFFIX
CALLER, EXPIRY, STATE = "MatchTimeoutCallingPlayer", "MatchTimeoutExpireTimeStamp", "MatchTimeoutState"
ENDING, PAUSED = "MulticastTimeoutEnding", "bIsMatchTimerPaused"
TIMEOUT = {CALLER: (56, 333159265), EXPIRY: (62, 4071635693),
           STATE: (73, compatible_enum_checksum(STATE, "EAresMatchTimeoutState", 3, 4262375574))}
CLOCKS = (*TIMEOUT, ENDING, PAUSED)
TIMEOUT_BUILDS = release_builds("13.02 13.04 13.05")


def _check(decoder, row, slot, checksum, *, call=False):
    expected = row["field_name"], checksum
    if (row["handle"] != slot or row["compatible_checksum"] != (None if call else checksum)
            or decoder.declared.get(row["group_path"], {}).get(slot) != expected):
        raise WireError("vote_declaration")


def _members(decoder, row, vote):
    if decoder.declared[row["group_path"]].get(17) != ("Participants", 498731255):
        raise WireError("vote_participant_declaration")
    delta, extra = array_window(row["raw_bits"], row["bit_count"], {17}, canonical=True)
    size, count = delta.capacity, delta.elements
    if not 1 <= size <= 10 or count != len(delta.leaves):
        raise WireError("vote_participant_shape")
    prior = vote["rosters"][-1]["players"] if vote["rosters"] else []
    if extra and (vote["kind"] != "surrender" or count or size not in (3, 4) or size >= len(prior)):
        raise WireError("vote_participant_trailer")
    players = (prior + [None] * size)[:size]
    for edit in delta.leaves:
        players[edit.index] = reference(edit.payload, edit.width)
    check_delta(row, delta, lambda edit: ("Participants", players[edit.index]), "vote_participant_columns")
    if any(not player or player & 1 for player in players) or len(set(players)) != size:
        raise WireError("vote_participants")
    return players


def _observe(decoder, row, vote, event):
    path, key, obj = row["group_path"], row["field_name"], row["object_net_guid"]
    _check(decoder, row, *FIELDS[key])
    if (path in OPTIONS) != (key in {"Votes", "VotesNeeded"}):
        raise WireError("vote_member")
    if path in OPTIONS:
        kind, side = OPTIONS[path]
        expected = path.rsplit(".", 1)[1].removesuffix("_C"), vote["actor_net_guid"]
        if (kind != vote["kind"] or not is_u32(obj) or not obj or obj & 1
                or obj == vote["actor_net_guid"] or decoder.registry.get(obj) != expected):
            raise WireError("vote_option")
        check_typed_column(row, "value_i64", "vote_tally_columns")
        amount = scalar(row, "i")
        if not 0 <= amount <= 10:
            raise WireError("vote_tally")
        if vote[side] and vote[side][0]["object_net_guid"] != obj:
            raise WireError("vote_option_change")
        vote[side].append(dict(event, field=key, object_net_guid=obj, value=amount))
    elif path != vote["group_path"] or obj is not None:
        raise WireError("vote_actor")
    elif key == "Participants":
        vote["rosters"].append(dict(event, players=_members(decoder, row, vote)))
    elif key == "VotePeriodSeconds":
        check_typed_column(row, "value_f64", "vote_period_columns")
        seconds = scalar(row, "f")
        if seconds <= 0 or vote["kind"] != "timeout":
            raise WireError("vote_period")
        vote["periods"].append(dict(event, seconds=seconds))
    else:
        check_typed_column(row, "value_i64", "vote_columns")
        if key == "Requester":
            person = row_reference(row)
            if person & 1 or person == vote["actor_net_guid"]:
                raise WireError("vote_requester")
            vote["requesters"].append(dict(event, player_state_net_guid=person))
        else:
            code = small(row, 3)
            if not 1 <= code <= 4 or vote["states"] and code <= vote["states"][-1]["code"]:
                raise WireError("vote_state")
            vote["states"].append(dict(event, code=code))


def _before(a, b):
    return ORDER(a) < ORDER(b) and a["time_ms"] <= b["time_ms"] and a["packet_id"] <= b["packet_id"]


def _finish(vote, teams):
    terminal = vote["states"][-1]
    decision = next((event for event in vote["states"] if event["code"] == 3), None)
    at = decision or terminal

    def prior(key):
        return next((item for item in reversed(vote[key]) if ORDER(item) < ORDER(at)), None)

    roster, request = prior("rosters"), prior("requesters")
    requester = request and request["player_state_net_guid"]
    players = roster["players"] if roster else []
    assigned = [teams[p] for p in players if p in teams and _before(teams[p], at)]
    sides = {row["team"] for row in assigned}
    valid = (requester in players and len(assigned) == len(players) and len(sides) == (2 if vote["kind"] == "draw" else 1))
    vote.update(terminal_state=terminal["code"], decision=decision, valid_roster=valid, requester=requester,
                requester_row_ordinal=request and ORDER(request), roster_row_ordinal=roster and ORDER(roster),
                team=next(iter(sides)) if valid and len(sides) == 1 else None, team_rows=[ORDER(r) for r in assigned],
                tally_rows={})
    for side, key, output in (("yes", "Votes", "affirmative"), ("no", "Votes", "negative"), ("yes", "VotesNeeded", "votes_needed")):
        write = next((r for r in reversed(vote[side]) if r["field"] == key and r["time_ms"] <= at["time_ms"]), None)
        vote[output] = write and write["value"]
        vote["tally_rows"][output] = write and dict(physical_row_ordinal=ORDER(write), after_state=ORDER(write) > ORDER(at))
    yes, no, minimum = vote["affirmative"], vote["negative"], vote["votes_needed"]
    vote["threshold_met"] = yes >= minimum if minimum and yes is not None else None
    observed = players and (yes is not None or no is not None)
    vote["tallies_within_roster"] = (yes or 0) + (no or 0) <= len(players) if observed else None


def _timer(decoder, row, path, event):
    key = row["field_name"]
    if (row["object_net_guid"] is not None or path != team_state.GAME[0]
            or row["group_path"] != (CACHE if key == ENDING else path)):
        raise WireError("timeout_actor")
    if key == ENDING:
        _check(decoder, row, 8, 943640310, call=True)
        check_typed_column(row, None, "timeout_call_columns")
        if not empty_payload(row):
            raise WireError("timeout_call")
        value = None
    elif key == PAUSED:
        _check(decoder, row, 82 if decoder.build in team_state.INLINE else 70, 3295680208)
        check_typed_column(row, "value_bool", "timeout_pause_columns")
        value = small(row, 1, boolean=True)
    else:
        h, crc = TIMEOUT[key]
        _check(decoder, row, h + int(decoder.build != team_state.TRANSITION), crc)
        check_typed_column(row, "value_f64" if key == EXPIRY else "value_i64", "timeout_columns")
        if key == EXPIRY:
            value = scalar(row, "f")
        elif key == CALLER:
            value = row_reference(row)
            if value & 1 or value == row["actor_net_guid"]:
                raise WireError("timeout_caller")
        else:
            value = small(row, 3)
            if value > 2:
                raise WireError("timeout_state")
    return dict(event, field=key, value=value, game_state_net_guid=row["actor_net_guid"])


def _windows(rows):
    pending = []
    for row in rows:
        if pending and row["field"] == CALLER and row["value"]:
            yield pending
            pending = []
        pending.append(row)
        if row["field"] == STATE and row["value"] == 0:
            yield pending
            pending = []
    if pending:
        yield pending


def _complete(events):
    if [r["field"] for r in events] != [CALLER, EXPIRY, STATE, EXPIRY, STATE, ENDING, CALLER, EXPIRY, STATE]:
        return False
    a, b, c, d, e, f, g, h, i = (r["time_ms"] for r in events)
    values = [r["value"] for r in events]
    return (a == b == c < d == e < f < g == h == i and len({r["game_state_net_guid"] for r in events}) == 1
            and values[0] > 0 and 0 < values[1] < values[3] and values[2] == 1 and values[4] == 2
            and values[6:] == [0, -1., 0])


def _timeouts(rows, votes, build):
    measured = build in TIMEOUT_BUILDS
    decisions = defaultdict(list)
    for vote in votes:
        if (vote["kind"] == "timeout" and vote["valid_roster"] and vote["decision"]
                and vote["threshold_met"] and vote["tallies_within_roster"]):
            decisions[vote["requester"], vote["decision"]["time_ms"]].append(vote["actor_net_guid"])
    for events in _windows(rows):
        complete = _complete(events)
        candidates = decisions[events[0]["value"], events[0]["time_ms"]] if measured and complete else ()
        yield dict(events=events, measured_build=measured, complete=complete,
                   vote_actor_net_guid=candidates[0] if len(candidates) == 1 else None)

def _draws(votes, results, state):
    if not state or not results or results[-1]["score_award"]:
        return []
    final = []
    for vote in votes:
        if vote["kind"] == "draw":
            at = vote["decision"] or vote["states"][-1]
            if _before(results[-1], at) and _before(at, state):
                final.append((at, vote))
    decisive = [v for _, v in final if v["terminal_state"] == 3 and v["threshold_met"] and v["valid_roster"]]
    if len(decisive) == 1 and all(v is decisive[0] or _before(at, decisive[0]["decision"]) for at, v in final):
        return decisive
    return []


def _match(votes, summary, results):
    if not summary:
        return None
    state = summary.get("state")
    if summary["evidence"] == "surrender_awards":
        first = next(row for row in results if row["score_award"])
        candidates = [v for v in votes if v["kind"] == "surrender" and v["terminal_state"] == 3 and v["valid_roster"]
                      and v["team"] != first["winning_team"] and v["affirmative"] and v["threshold_met"] is not False
                      and v["decision"]["time_ms"] == first["time_ms"]]
    elif summary["evidence"] == "tied_without_winner":
        candidates = _draws(votes, results, state)
    else:
        return None
    if len(candidates) != 1:
        return None
    vote, = candidates
    if not vote["tallies_within_roster"] or state and vote["decision"]["time_ms"] > state["time_ms"]:
        return None
    result = dict(kind=vote["kind"], actor_net_guid=vote["actor_net_guid"], decision_row_ordinal=ORDER(vote["decision"]),
                  threshold_met=vote["threshold_met"])
    if vote["kind"] == "surrender":
        result["decision_before_awards"] = ORDER(vote["decision"]) < ORDER(first)
    return result


def compare(decoder, rows, summary, results):
    votes, previous, teams, timers, pauses = {}, {}, {}, [], []
    for i, row in rows:
        group, key, actor = row["group_path"], row["field_name"], row["actor_net_guid"]
        event = dict(physical_row_ordinal=i, time_ms=row["time_ms"], packet_id=row["packet_id"])
        if group == team_state.TEAM:
            side = team_state.NAMES[decoder.decode(row)].removesuffix("Team")
            if teams.setdefault(actor, dict(event, team=side))["team"] != side:
                raise WireError("vote_team_change")
            continue
        if key not in CLOCKS and (group not in GROUPS or key not in FIELDS):
            continue
        if not same_coordinates(row, row) or not actor or actor & 1:
            raise WireError("vote_origin")
        opened = decoder.actors.on_channel(row)
        if not opened:
            raise WireError("vote_origin")
        if actor in previous and not _before(previous[actor], event):
            raise WireError("vote_order")
        previous[actor] = event
        path = opened["class_path"]
        if key in CLOCKS:
            (pauses if key == PAUSED else timers).append(_timer(decoder, row, path, event))
            continue
        if path not in VOTES:
            raise WireError("vote_origin")
        if actor not in votes:
            kind, stage = VOTES[path]
            votes[actor] = dict(kind=kind, stage=stage, group_path=path, actor_net_guid=actor, states=[], rosters=[],
                                requesters=[], yes=[], no=[], periods=[])
        _observe(decoder, row, votes[actor], event)
    active = sorted((v for v in votes.values() if v["states"]), key=lambda v: ORDER(v["states"][0]))
    for vote in active:
        _finish(vote, teams)
    proof = _match(active, summary, results)
    return dict(histories=active, without_state=len(votes) - len(active), timeouts=list(_timeouts(timers, active, decoder.build)),
                timer_pauses=pauses, surrender_award_vote=proof if proof and proof["kind"] == "surrender" else None,
                completion_vote=proof if proof and proof["threshold_met"] is True else None)
