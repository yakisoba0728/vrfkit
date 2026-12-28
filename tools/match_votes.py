"""Corroborate surrender awards, draw thresholds and timed pauses with vote histories."""
from __future__ import annotations

from checksum_model import compatible_enum_checksum
from continuous_values import scalar, small
from export_scan import is_u32
from inventory_slots import reference, row_reference
import team_state
from wire_bits import WireError, array_window, check_typed_column, same_coordinates


def _vote(path):
    return "/Game/Voting/" + path + "." + path.rsplit("/", 1)[-1] + "_C"


VOTES = {_vote("Surrender/SurrenderVote"): ("surrender", None), _vote("TimeoutVote"): ("timeout", None),
         **{_vote(f"DrawVote/Vote_Draw_Round{i}"): ("draw", i) for i in (1, 2, 3)}}
OPTIONS = {
    _vote("Surrender/SurrenderYesOption"): ("surrender", "yes"),
    _vote("Surrender/SurrenderNoOption"): ("surrender", "no"),
    _vote("DrawVote/VoteOption_Draw_DrawMatch"): ("draw", "yes"),
    _vote("DrawVote/VoteOption_Draw_ContinueMatch"): ("draw", "no"),
    _vote("TimeoutYesOption"): ("timeout", "yes"), _vote("TimeoutNoOption"): ("timeout", "no"),
}
GROUPS = (*VOTES, *OPTIONS)
FIELDS = {
    "CurrentState": (15, compatible_enum_checksum("CurrentState", "EVoteState", 3)),
    "Participants": (16, 274764589), "Requester": (23, 1282042504),
    "VotePeriodSeconds": (14, 2354727697), "Votes": (2, 3299783730), "VotesNeeded": (3, 636732861),
}
CACHE = team_state.GAME[0] + "_ClassNetCache"
CALLER, EXPIRY, STATE = "MatchTimeoutCallingPlayer", "MatchTimeoutExpireTimeStamp", "MatchTimeoutState"
ENDING, PAUSED = "MulticastTimeoutEnding", "bIsMatchTimerPaused"
TIMEOUT = {CALLER: (56, 333159265), EXPIRY: (62, 4071635693),
           STATE: (73, compatible_enum_checksum(STATE, "EAresMatchTimeoutState", 3, 4262375574))}
CLOCKS = (*TIMEOUT, ENDING, PAUSED)
TIMEOUT_BUILDS = {team_state.PREFIX + version for version in ("13.02", "13.04", "13.05")}


def _field(reader, row, handle, checksum, *, call=False):
    name = row["field_name"]
    declared = reader.declared.get(row["group_path"], {})
    if (row["handle"] != handle or row["compatible_checksum"] != (None if call else checksum)
            or declared.get(handle) != (name, checksum)):
        raise WireError("vote_declaration")


def _participants(reader, row, previous, kind):
    declared = reader.declared[row["group_path"]]
    if declared.get(17) != ("Participants", 498731255):
        raise WireError("vote_participant_declaration")
    (size, count, leaves), extra = array_window(row["raw_bits"], row["bit_count"], {17}, canonical=True)
    if not 0 < size <= 10 or len(leaves) != count:
        raise WireError("vote_participant_shape")
    if extra and (kind != "surrender" or count or size not in (3, 4) or size >= len(previous)):
        raise WireError("vote_participant_trailer")
    players = previous[:size] + [None] * max(0, size - len(previous))
    for index, _, bits, raw in leaves:
        players[index] = reference(raw, bits)
    if any(not p or p & 1 for p in players) or len(set(players)) != size:
        raise WireError("vote_participants")
    return players


def _observe(reader, vote, row, event):
    field, group, obj = row["field_name"], row["group_path"], row["object_net_guid"]
    _field(reader, row, *FIELDS[field])
    option = group in OPTIONS
    if option != (field in ("Votes", "VotesNeeded")):
        raise WireError("vote_member")
    if option:
        kind, side = OPTIONS[group]
        option_class = group.rsplit(".", 1)[1].removesuffix("_C")
        if (kind != vote["kind"] or not is_u32(obj) or not obj or obj & 1 or obj == vote["actor_net_guid"]
                or reader.registry.get(obj) != (option_class, vote["actor_net_guid"])):
            raise WireError("vote_option")
        check_typed_column(row, "value_i64", "vote_tally_columns")
        value = scalar(row, "<i", "value_i64")
        if not 0 <= value <= 10:
            raise WireError("vote_tally")
        writes = vote[side]
        if writes and writes[0]["object_net_guid"] != obj:
            raise WireError("vote_option_change")
        writes.append({**event, "object_net_guid": obj, "field": field, "value": value})
        return
    if group != vote["group_path"] or obj is not None:
        raise WireError("vote_actor")
    if field == "Participants":
        check_typed_column(row, None, "vote_participant_columns")
        previous = vote["rosters"][-1]["players"] if vote["rosters"] else []
        players = _participants(reader, row, previous, vote["kind"])
        vote["rosters"].append({**event, "players": players})
    elif field == "VotePeriodSeconds":
        check_typed_column(row, "value_f64", "vote_period_columns")
        period = scalar(row, "<f", "value_f64")
        if vote["kind"] != "timeout" or period <= 0:
            raise WireError("vote_period")
        vote["periods"].append({**event, "seconds": period})
    else:
        check_typed_column(row, "value_i64", "vote_columns")
        if field == "Requester":
            player = row_reference(row)
            if player & 1 or player == vote["actor_net_guid"]:
                raise WireError("vote_requester")
            vote["requesters"].append({**event, "player_state_net_guid": player})
        else:
            code = small(row, 3, "value_i64")
            if not 1 <= code <= 4 or (vote["states"] and code <= vote["states"][-1]["code"]):
                raise WireError("vote_state")
            vote["states"].append({**event, "code": code})


def _prior(rows, at):
    return next((r for r in reversed(rows) if r["physical_row_ordinal"] < at["physical_row_ordinal"]), None)


def _tallies(vote, at, players):
    # Option writes can follow the state in the same tick. Keep their order explicit.
    def read(side, key):
        return next((r for r in reversed(vote[side]) if r["time_ms"] <= at["time_ms"]
                     and r["field"] == key), None)

    rows = {"affirmative": read("yes", "Votes"), "negative": read("no", "Votes"),
            "votes_needed": read("yes", "VotesNeeded")}
    values = {k: r and r["value"] for k, r in rows.items()}
    yes, no, needed = values["affirmative"], values["negative"], values["votes_needed"]
    total = (yes or 0) + (no or 0)
    within = total <= len(players) if players and (yes is not None or no is not None) else None
    vote.update(values, threshold_met=yes >= needed if needed and yes is not None else None,
                tallies_within_roster=within, tally_rows={
                    k: r and {"physical_row_ordinal": r["physical_row_ordinal"],
                              "after_state": r["physical_row_ordinal"] > at["physical_row_ordinal"]}
                    for k, r in rows.items()})


def _finish(vote, teams):
    last = vote["states"][-1]
    decision = next((r for r in vote["states"] if r["code"] == 3), None)
    at = decision or last
    request = _prior(vote["requesters"], at)
    requester = request and request["player_state_net_guid"]
    roster = _prior(vote["rosters"], at)
    players = roster["players"] if roster else []
    _tallies(vote, at, players)
    assigned = {p: teams[p] for p in players if p in teams and _before(teams[p], at)}
    sides = {write["team"] for write in assigned.values()}
    valid = (requester in players and len(assigned) == len(players)
             and len(sides) == (2 if vote["kind"] == "draw" else 1))
    vote.update(decision=decision, terminal_state=last["code"], requester=requester, valid_roster=valid,
                team=next(iter(sides)) if valid and len(sides) == 1 else None,
                team_rows=[r["physical_row_ordinal"] for r in assigned.values()],
                requester_row_ordinal=request and request["physical_row_ordinal"],
                roster_row_ordinal=roster and roster["physical_row_ordinal"])


def _timer(reader, row, event, opened):
    field, group = row["field_name"], row["group_path"]
    if (row["object_net_guid"] is not None or opened != team_state.GAME[0]
            or group != (CACHE if field == ENDING else opened)):
        raise WireError("timeout_actor")
    if field == ENDING:
        _field(reader, row, 8, 943640310, call=True)
        check_typed_column(row, None, "timeout_call_columns")
        if type(row["bit_count"]) is not int or row["bit_count"] or row["raw_bits"] is not None:
            raise WireError("timeout_call")
        value = None
    elif field == PAUSED:
        _field(reader, row, 82 if reader.build in team_state.INLINE else 70, 3295680208)
        check_typed_column(row, "value_bool", "timeout_pause_columns")
        value = bool(small(row, 1, "value_bool"))
    else:
        h, checksum = TIMEOUT[field]
        _field(reader, row, h + (reader.build != team_state.TRANSITION), checksum)
        check_typed_column(row, "value_f64" if field == EXPIRY else "value_i64", "timeout_columns")
        if field == EXPIRY:
            value = scalar(row, "<f", "value_f64")
        elif field == CALLER:
            value = row_reference(row)
            if value & 1 or value == row["actor_net_guid"]:
                raise WireError("timeout_caller")
        else:
            value = small(row, 3, "value_i64")
            if value > 2:
                raise WireError("timeout_state")
    return {**event, "game_state_net_guid": row["actor_net_guid"], "field": field, "value": value}


def _complete(events):
    if [r["field"] for r in events] != [CALLER, EXPIRY, STATE, EXPIRY, STATE, ENDING, CALLER, EXPIRY, STATE]:
        return False
    values, times = ([r[key] for r in events] for key in ("value", "time_ms"))
    return (len({r["game_state_net_guid"] for r in events}) == 1
            and times[0] == times[1] == times[2] < times[3] == times[4] < times[5] < times[6] == times[7] == times[8]
            and values[0] > 0 and 0 < values[1] < values[3] and values[2] == 1 and values[4] == 2
            and values[6:] == [0, -1.0, 0])


def _windows(rows):
    pending = []
    for row in rows:
        if row["field"] == CALLER and row["value"] and pending:
            yield pending
            pending = []
        pending.append(row)
        if row["field"] == STATE and row["value"] == 0:
            yield pending
            pending = []
    if pending:
        yield pending


def _timeout_decisions(votes):
    decisions = {}
    for vote in votes:
        if (vote["kind"] == "timeout" and vote["threshold_met"] and vote["valid_roster"]
                and vote["tallies_within_roster"] and vote["decision"]):
            key = vote["requester"], vote["decision"]["time_ms"]
            decisions[key] = vote["actor_net_guid"] if key not in decisions else None
    return decisions


def _timeouts(rows, votes, build):
    measured = build in TIMEOUT_BUILDS
    decisions = None
    for events in _windows(rows):
        complete = _complete(events)
        match = None
        if complete and measured:
            if decisions is None:
                decisions = _timeout_decisions(votes)
            match = decisions.get((events[0]["value"], events[0]["time_ms"]))
        yield {"events": events, "complete": complete, "measured_build": measured, "vote_actor_net_guid": match}


def _before(a, b):
    return (a["time_ms"] <= b["time_ms"] and a["packet_id"] <= b["packet_id"]
            and a["physical_row_ordinal"] < b["physical_row_ordinal"])


def _final_draw(votes, results, state):
    """The deciding vote must follow the last tied result and precede completion."""
    if not state or not results or results[-1]["score_award"]:
        return []
    draws = []
    for vote in votes:
        if vote["kind"] != "draw":
            continue
        at = vote["decision"] or vote["states"][-1]
        if _before(results[-1], at) and _before(at, state):
            draws.append((at, vote))
    hits = [v for _, v in draws if v["terminal_state"] == 3 and v["threshold_met"] and v["valid_roster"]]
    if len(hits) != 1 or any(v is not hits[0] and not _before(at, hits[0]["decision"]) for at, v in draws):
        return []
    return hits


def _corroboration(votes, summary, results):
    if not summary:
        return None
    evidence = summary["evidence"]
    if evidence == "surrender_awards":
        first = next(r for r in results if r["score_award"])
        hits = [v for v in votes if v["kind"] == "surrender" and v["terminal_state"] == 3 and v["valid_roster"]
                and v["team"] != first["winning_team"] and v["affirmative"] and v["threshold_met"] is not False
                and v["decision"]["time_ms"] == first["time_ms"]]
    elif evidence == "tied_without_winner":
        hits = _final_draw(votes, results, summary.get("state"))
    else:
        return None
    if len(hits) != 1:
        return None
    vote, = hits
    state = summary.get("state")
    if (not vote["tallies_within_roster"]
            or (state and vote["decision"]["time_ms"] > state["time_ms"])):
        return None
    position = vote["decision"]["physical_row_ordinal"]
    answer = {"kind": vote["kind"], "actor_net_guid": vote["actor_net_guid"], "decision_row_ordinal": position,
              "threshold_met": vote["threshold_met"]}
    if vote["kind"] == "surrender":
        answer["decision_before_awards"] = position < first["physical_row_ordinal"]
    return answer


def compare(decoder, rows, summary, results):
    """Fold each vote independently, preserving omitted tallies and threshold zero."""
    histories, previous, teams = {}, {}, {}
    timers, pauses = [], []
    for i, row in rows:
        group, field = row["group_path"], row["field_name"]
        actor = row["actor_net_guid"]
        event = {"physical_row_ordinal": i, "time_ms": row["time_ms"], "packet_id": row["packet_id"]}
        if group == team_state.TEAM:
            code = decoder.decode(row)
            side = team_state.NAMES[code].removesuffix("Team")
            if teams.setdefault(actor, {**event, "team": side})["team"] != side:
                raise WireError("vote_team_change")
            continue
        if field not in CLOCKS and (group not in GROUPS or field not in FIELDS):
            continue
        if not same_coordinates(row, row) or not actor or actor & 1:
            raise WireError("vote_origin")
        opening = decoder.actors.on_channel(row)
        if not opening:
            raise WireError("vote_origin")
        prior = previous.get(actor)
        if prior and (i <= prior["physical_row_ordinal"] or event["time_ms"] < prior["time_ms"]
                      or event["packet_id"] < prior["packet_id"]):
            raise WireError("vote_order")
        previous[actor] = event
        opened = opening["class_path"]
        if field in CLOCKS:
            data = _timer(decoder, row, event, opened)
            (pauses if field == PAUSED else timers).append(data)
            continue
        if opened not in VOTES:
            raise WireError("vote_origin")
        if actor not in histories:
            kind, number = VOTES[opened]
            histories[actor] = {"kind": kind, "stage": number, "actor_net_guid": actor, "group_path": opened,
                                "states": [], "requesters": [], "rosters": [], "periods": [], "yes": [], "no": []}
        _observe(decoder, histories[actor], row, event)
    active = [v for v in histories.values() if v["states"]]
    active.sort(key=lambda v: v["states"][0]["physical_row_ordinal"])
    for vote in active:
        _finish(vote, teams)
    match = _corroboration(active, summary, results)
    return {"histories": active, "without_state": len(histories) - len(active),
            "surrender_award_vote": match if match and match["kind"] == "surrender" else None,
            "completion_vote": match if match and match["threshold_met"] is True else None,
            "timeouts": list(_timeouts(timers, active, decoder.build)), "timer_pauses": pauses}
