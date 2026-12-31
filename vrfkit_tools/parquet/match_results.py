"""Corroborate declared round outcomes against physical projections, scores and votes."""
from __future__ import annotations

from bisect import bisect_right
from collections import Counter
from itertools import groupby
from operator import itemgetter

from ..wire import WireError, check_typed_column, is_u32, parse_array, same_coordinates, valid_window
from . import match_votes
from .property_ids import compatible_enum_checksum
from .combat_reports import projected
from .events import event_rows, round_starts
from .export_scan import RELEASE_PREFIX, release_builds
from .inventory_slots import BUILDS, SHIFTED, reference
from .movement_evidence import Actors, snapshot_evidence
from .parameters import fname, small
from .replication_schema import main_declarations
from .table_delta import check_delta, delta_value
from .team_state import Decoder, EARLY, GAME, INLINE, ROLES, TEAM, TRANSITION

ARRAY = "RoundResults"
TERMINAL = ("WinningTeam", "WinningTeamPoints", "CompletionState")
ROOTS = (*TERMINAL, ARRAY)
POSITION = ("physical_row_ordinal", "time_ms", "packet_id")
CODES = {0: "elimination", 1: "defuse", 2: "detonate", 3: "time_expired", 5: "surrendered"}
TEAMS = {"Blue": 1, "Red": 2}
LATE = release_builds("12.09 12.10 12.11")
OMITTED = release_builds("12.10 12.11 13.00")
COMPLETION = "CompletionState", compatible_enum_checksum("CompletionState", "EMatchCompletionState", 4, 1977073318)
MEMBERS = ((ARRAY, 1690573007), ("WinningTeam", 1483079871), ("WinningTeamRole", 1956960439),
           ("RoundResult", 933158172), ("EliminatedTeams", 2026293610), ("EliminatedTeams", 2200299280))
EXPANDED = (MEMBERS[0], ("WinningTeamMode", 3386225255), *MEMBERS[1:3], ("TeamResults", 2407415955),
            ("TeamName", 1611505282), ("TeamNumber", 2649477442), ("TeamRole", 2303278884),
            ("TeamOutcome", 188413519), None, *MEMBERS[3:])


def handle(build: str) -> int:
    if build not in BUILDS:
        raise WireError("result_build")
    if build in EARLY:
        return 89 - int(build == RELEASE_PREFIX + "11.06")
    if build in INLINE:
        return 95 if build in LATE else 92
    return 80 + int(build != TRANSITION)


def _number(leaf, width):
    if not valid_window(leaf.payload, leaf.width, width):
        raise WireError("result_width")
    n = int.from_bytes(leaf.payload, "little")
    if n.bit_length() > width:
        raise WireError("result_padding")
    return n


def _team(leaf):
    label = fname(dict(bit_count=leaf.width, raw_bits=leaf.payload))
    if label not in TEAMS:
        raise WireError("result_team")
    return label


def _project(children, prefix, **values):
    for name, value in values.items():
        _, child = next(children, (None, None))
        if child is None:
            raise WireError("result_missing_child")
        key = "value_i64" if type(value) is int else "value_str"
        if (child["field_name"] != prefix + name or child["handle"] != 0 or child["compatible_checksum"] is not None
                or type(child["bit_count"]) is not int or child["bit_count"] or child["raw_bits"] is not None
                or child[key] is None):
            raise WireError("result_child")
        check_typed_column(child, key, "result_projection", expected=value)


class Update:
    """The child column names are derived from the validated raw array in wire order."""

    def __init__(self, decoder, parent):
        self.decoder = decoder
        self.game = parent["actor_net_guid"]
        self.offset = handle(decoder.build)
        self.expanded = decoder.build in SHIFTED
        self.layout = EXPANDED if self.expanded else MEMBERS
        self.declared = decoder.declared.get(parent["group_path"], {})
        opened = decoder.actors.on_channel(parent)
        if (not opened or self.game & 1 or parent["group_path"] not in GAME
                or opened["class_path"] != parent["group_path"] or parent["object_net_guid"] is not None
                or parent["handle"] != self.offset or self.declared.get(self.offset) != self.layout[0]
                or (parent["field_name"], parent["compatible_checksum"]) != self.layout[0]):
            raise WireError("result_parent")

    def _member(self, leaf, nested=False):
        slot = leaf.handle - self.offset
        if not 0 < slot < len(self.layout) or not self.layout[slot]:
            raise WireError("result_declaration")
        name, crc = self.layout[slot]
        if crc in (2407415955, 2026293610):
            if nested:
                raise WireError("result_shape")
            child = parse_array(leaf.payload, leaf.width, canonical=True)
            return name, delta_value(child, lambda cell: self._member(cell, True))
        if name in ("WinningTeam", "TeamName"):
            return name, dict(name=_team(leaf), number=0)
        if name == "EliminatedTeams":
            return name, reference(leaf.payload, leaf.width)
        return name, _number(leaf, {"TeamNumber": 32, "RoundResult": 4}.get(name, 3))

    def entries(self, data, width, start=0, *, parent=None):
        delta = parse_array(data, width, canonical=True)
        size, count, leaves = delta
        entries = {}
        for leaf in leaves:
            member = leaf.handle - self.offset
            if (not 0 <= member < len(self.layout) or not self.layout[member]
                    or self.declared.get(leaf.handle) != self.layout[member]):
                raise WireError("result_declaration")
            entries.setdefault(leaf.index, {})[member] = leaf
        if (not count or count != len(entries) or not start <= size <= 128 or sorted(entries) != list(entries)
                or [i for i in entries if i >= start] != list(range(start, size))):
            raise WireError("result_indices")
        if parent is not None:
            check_delta(parent, delta, self._member, "report_columns")
        return entries.items()

    def teams(self, leaf, winner, role):
        entries = self.entries(leaf.payload, leaf.width)
        if len(entries) != 2:
            raise WireError("result_team_count")
        seen, result = set(), []
        for i, cells in entries:
            if tuple(cells) != (5, 6, 7, 8):
                raise WireError("result_team_shape")
            name = _team(cells[5])
            number, side, status = _number(cells[6], 32), _number(cells[7], 3), _number(cells[8], 3)
            win = name == winner
            if (name in seen or number != TEAMS[name] or side not in ROLES or (side == role) != win
                    or status != (1 if win else 2)):
                raise WireError("result_team_disagreement")
            seen.add(name)
            result.append(dict(index=i, name=name, number=number, role=ROLES[side], outcome=status))
        return result

    def eliminated(self, leaf, slot):
        if self.decoder.build in OMITTED or leaf.width not in (56, 64, 112):
            raise WireError("result_eliminated_layout")
        result, seen = [], set()
        for i, cells in self.entries(leaf.payload, leaf.width):
            if tuple(cells) != (slot,) or cells[slot].width not in (8, 16):
                raise WireError("result_eliminated_shape")
            guid = reference(cells[slot].payload, cells[slot].width)
            name, game = self.decoder.component(guid)
            if game != self.game or name in seen:
                raise WireError("result_eliminated_team")
            seen.add(name)
            result.append(dict(index=i, team=name.removesuffix("Team"), component_net_guid=guid))
        return result

    def record(self, i, cells, children):
        keys = (1, 2, 3, 4, 10) if self.expanded else (1, 2, 3)
        tail = keys[-1] + 1
        if tuple(cells) not in (keys, (*keys, tail)):
            raise WireError("result_shape")
        winner = _team(cells[1 + self.expanded])
        role = _number(cells[2 + self.expanded], 3)
        code = _number(cells[keys[-1]], 4)
        if role not in ROLES or code not in CODES or self.expanded and _number(cells[1], 3) != 1:
            raise WireError("result_code")
        sides = self.teams(cells[4], winner, role) if self.expanded else None
        eliminated = self.eliminated(cells[tail], tail + 1) if tail in cells else None
        path = f"{ARRAY}[{i}]."
        _project(children, path, RoundNumber=i, WinningTeam=winner, WinningTeamRole=ROLES[role], RoundResult=CODES[code])
        if sides:
            _project(children, path, WinningTeamMode=1)
            for record in sides:
                _project(children, path + f"TeamResults[{record['index']}].Team",
                         **{k.title(): v for k, v in record.items() if k != "index"})
        return dict(result_index=i, game_state_net_guid=self.game, winning_team=winner,
                    winning_role=ROLES[role], result=CODES[code], score_award=code == 5,
                    team_results=sides, eliminated_teams=eliminated)


def _position(i, row):
    return dict(physical_row_ordinal=i, time_ms=row["time_ms"], packet_id=row["packet_id"])


def decode(decoder, rows, start=0, *, scope=None):
    children = projected(rows, "result_origin", scope=scope, parent_column="value_str")
    i, parent = rows[-1]
    update = Update(decoder, parent)
    entries = update.entries(parent["raw_bits"], parent["bit_count"], start, parent=parent)
    records = [dict(update.record(index, cells, children), **_position(i, parent)) for index, cells in entries]
    if next(children, None) is not None:
        raise WireError("result_extra_child")
    return records


def _terminal(decoder, i, row):
    opened = decoder.actors.on_channel(row)
    if not opened or opened["class_path"] != row["group_path"]:
        raise WireError("completion_actor")
    field = row["field_name"]
    if field == "CompletionState":
        slot = 51 if decoder.build in INLINE or decoder.build == TRANSITION else 52
        if (row["handle"] != slot or (field, row["compatible_checksum"]) != COMPLETION
                or decoder.declared.get(row["group_path"], {}).get(slot) != COMPLETION):
            raise WireError("completion_declaration")
        check_typed_column(row, "value_i64", "completion_columns")
        value = small(row, 4)
    else:
        value = decoder.decode(row)
    result = dict(_position(i, row), game_state_net_guid=row["actor_net_guid"], value=value)
    if field == "WinningTeam":
        result["team"] = decoder.component(value)[0].removesuffix("Team")
    return result


def ledger(decoder, records, *, scope=None):
    previous, actor = None, None
    results, terminal, children = [], {}, []
    for i, row in records:
        field = row["field_name"]
        if field and field.startswith(ARRAY + "["):
            children.append((i, row))
            continue
        game = row["actor_net_guid"]
        if (not same_coordinates(row, row) or row["group_path"] not in GAME or not game or game & 1
                or row["object_net_guid"] is not None or actor not in (None, game)):
            raise WireError("result_game")
        actor = game
        if previous and (i - len(children) <= previous[0] or row["time_ms"] < previous[1]
                         or row["packet_id"] < previous[2]):
            raise WireError("result_order")
        previous = i, row["time_ms"], row["packet_id"]
        if field != ARRAY:
            if children or scope is not None or field not in TERMINAL or field in terminal:
                raise WireError("completion_field")
            terminal[field] = _terminal(decoder, i, row)
            continue
        children.append((i, row))
        for entry in decode(decoder, children, len(results), scope=scope):
            index = entry["result_index"]
            if index == len(results):
                results.append(entry)
            elif any(results[index][k] != v for k, v in entry.items() if k not in POSITION):
                raise WireError("result_conflicting_resend")
            else:
                results[index].setdefault("resends", []).append({key: entry[key] for key in POSITION})
        children.clear()
    if children:
        raise WireError("result_orphan")
    return results, terminal


def completion(results, terminal, start_count):
    played, awarded = (Counter(row["winning_team"] for row in results if row["score_award"] == flag)
                       for flag in (False, True))
    winner, points, state = (terminal.get(key) for key in TERMINAL)
    team, code = winner and winner["team"], state and state["value"]
    expected = played[team] if team else None
    matches = points["value"] == expected if team and points else None
    total = points["value"] == expected + awarded[team] if team and points else None
    count = sum(played.values())
    suffix = None
    if awarded:
        tail = results[count:]
        suffix = (set(awarded) == {team} and all(r["score_award"] for r in tail)
                  and len({r["time_ms"] for r in tail}) == 1)
    basis = None
    if matches is not False and count and is_u32(start_count):
        if code == 5 and suffix and count + 1 == start_count:
            basis = "surrender_awards"
        if not awarded and start_count == count:
            if code == 1 and team and expected * 2 > count and results[-1]["winning_team"] == team:
                basis = "played_leader"
            if code == 6 and played["Blue"] == played["Red"] and not (winner or points):
                basis = "tied_without_winner"
    return dict(state=state, winner=winner, points=points, evidence=basis, starts=start_count,
                played={k: played[k] for k in TEAMS}, awarded={k: awarded[k] for k in TEAMS}, award_suffix=suffix,
                winner_played_points=expected, points_match_played=matches, points_match_including_awards=total)


def _identity(result):
    eliminated = result["eliminated_teams"]
    return (result["result_index"], result["winning_team"], result["winning_role"], result["result"],
            result["team_results"], [r["team"] for r in eliminated] if eliminated is not None else None)


def _snapshots(source, main):
    rows = list(source.fields(prefixes=(ARRAY,), checkpoint=True))
    schemas, names, actors = snapshot_evidence(source.root, source.info, GAME, rows)
    history = list(map(_identity, main))
    seen = set()
    for k, group in groupby(rows, key=lambda pair: pair[1]["checkpoint_index"]):
        if k in seen or k not in schemas:
            raise WireError("result_snapshot_scope")
        seen.add(k)
        decoder = Decoder(source.build, schemas[k].members, names[k], actors[k])
        saved, _ = ledger(decoder, group, scope=k)
        time = saved[-1]["time_ms"]
        through = bisect_right(main, time, key=itemgetter("time_ms"))
        values = list(map(_identity, saved))
        yield dict(checkpoint_index=k, time_ms=time, physical_row_ordinal=saved[-1]["physical_row_ordinal"],
                   entries=len(saved), main_through=through, matches_main_prefix=values == history[:len(saved)],
                   matches_through_frame=values == history[:through])


def report(source, records, registry, actors=None, *, vote_rows=(), with_checkpoints=False):
    unknown = dict(round_results=[], completion=None, voting=None)
    if not (records or with_checkpoints or any(r["group_path"] != TEAM for _, r in vote_rows)):
        return unknown
    if not source.info or not source.has("actors"):
        if with_checkpoints:
            raise WireError("result_snapshot_inputs")
        return unknown
    if source.info.get("replay_build") not in BUILDS or not source.info.get("net_field_export_groups"):
        if with_checkpoints:
            raise WireError("result_snapshot_build")
        return unknown
    paths = (*GAME, TEAM, *match_votes.GROUPS, match_votes.CACHE)
    schema = main_declarations(source.info, paths=paths)
    decoder = Decoder(source.build, schema, registry, actors or Actors.read(source))
    main, terminal = ledger(decoder, records)
    starts = []
    if main or terminal:
        starts = round_starts(event_rows(source))
        if not starts:
            raise WireError("ability_no_round")
    for i, result in enumerate(main):
        result["start"] = starts[i] if i < len(starts) else None
    summary = completion(main, terminal, len(starts))
    data = dict(round_results=main, completion=summary, voting=match_votes.compare(decoder, vote_rows, summary, main))
    if with_checkpoints:
        data["result_snapshots"] = list(_snapshots(source, main))
    return data
