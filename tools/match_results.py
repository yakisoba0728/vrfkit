"""Check result arrays, terminal score awards and the independent match disposition."""
from __future__ import annotations

from bisect import bisect_right
from collections import Counter
from itertools import groupby

import pyarrow.compute as pc

from ability_bindings import Rounds
from atomic_io import is_file, load_manifest
from checksum_model import compatible_enum_checksum
from combat_reports import array_children
from continuous_values import name, small
from export_scan import is_u32, release_builds
from inventory_slots import BUILDS, SHIFTED, reference
import match_votes
from movement_evidence import SNAPSHOT_LABELS, Actors, checkpoint_rows, snapshot_evidence
from replication_schema import main_declarations
from team_history import ROLES
from team_state import Decoder, EARLY, GAME, INLINE, PREFIX, TEAM, TRANSITION
from wire_bits import (WireError, check_typed_column, parse_array,
                       same_coordinates, text_mask, valid_window)

ARRAY = "RoundResults"
TERMINAL = ("WinningTeam", "WinningTeamPoints", "CompletionState")
ROOTS = (*TERMINAL, ARRAY)
RESULTS = {0: "elimination", 1: "defuse", 2: "detonate", 3: "time_expired", 5: "surrendered"}
TEAMS = {"Blue": 1, "Red": 2}
LATE_INLINE = release_builds("12.09 12.10 12.11")
WITHOUT_ELIMINATED = release_builds("12.10 12.11 13.00")
POSITION = ("physical_row_ordinal", "time_ms", "packet_id")
COMPLETION = ("CompletionState", compatible_enum_checksum("CompletionState", "EMatchCompletionState", 4, 1977073318))
MEMBERS = {
    0: (ARRAY, 1690573007), 1: ("WinningTeam", 1483079871), 2: ("WinningTeamRole", 1956960439),
    3: ("RoundResult", 933158172), 4: ("EliminatedTeams", 2026293610), 5: ("EliminatedTeams", 2200299280),
}
EXPANDED = {
    0: MEMBERS[0], 1: ("WinningTeamMode", 3386225255), 2: MEMBERS[1], 3: MEMBERS[2],
    4: ("TeamResults", 2407415955), 5: ("TeamName", 1611505282), 6: ("TeamNumber", 2649477442),
    7: ("TeamRole", 2303278884), 8: ("TeamOutcome", 188413519),
    10: MEMBERS[3], 11: MEMBERS[4], 12: MEMBERS[5],
}


def handle(build):
    if build not in BUILDS:
        raise WireError("result_build")
    if build in EARLY:
        return 88 if build == PREFIX + "11.06" else 89
    if build in INLINE:
        return 95 if build in LATE_INLINE else 92
    return 80 if build == TRANSITION else 81


def _uint(cell, width):
    if not valid_window(cell[1], cell[0], width):
        raise WireError("result_width")
    value = int.from_bytes(cell[1], "little")
    if value >= 1 << width:
        raise WireError("result_padding")
    return value


def _label(cell):
    label = name({"bit_count": cell[0], "raw_bits": cell[1], "value_str": None})
    if label not in TEAMS:
        raise WireError("result_team")
    return label


def _entries(cell, h, declarations, members, *, start=None):
    size, count, leaves = parse_array(cell[1], cell[0], canonical=True)
    entries = {}
    for index, field, width, raw in leaves:
        offset = field - h
        if offset not in members or declarations.get(field) != members[offset]:
            raise WireError("result_declaration")
        entries.setdefault(index, {})[offset] = (width, raw)
    # Nested arrays must be full. A main update may repeat any earlier complete slot.
    first = 0 if start is None else start
    if (count != len(entries) or not count or not first <= size <= 128
            or list(entries) != sorted(entries)
            or [i for i in entries if i >= first] != list(range(first, size))):
        raise WireError("result_indices")
    return entries


def _teams(entries, winner, role):
    if len(entries) != 2:
        raise WireError("result_team_count")
    seen, rows = set(), []
    for index, cells in entries.items():
        if tuple(cells) != (5, 6, 7, 8):
            raise WireError("result_team_shape")
        label, number = _label(cells[5]), _uint(cells[6], 32)
        side, status = _uint(cells[7], 3), _uint(cells[8], 3)
        if (label in seen or number != TEAMS[label] or side not in ROLES
                or (side == role) != (label == winner) or status != (1 if label == winner else 2)):
            raise WireError("result_team_disagreement")
        seen.add(label)
        rows.append({"index": index, "name": label, "number": number, "role": ROLES[side], "outcome": status})
    return rows


def _eliminated(entries, decoder, game, offset):
    # A detonation can eliminate the winner. A simultaneous wipe can list both teams.
    seen, rows = set(), []
    for index, cells in entries.items():
        if tuple(cells) != (offset,) or cells[offset][0] not in (8, 16):
            raise WireError("result_eliminated_shape")
        width, raw = cells[offset]
        target = reference(raw, width)
        label, outer = decoder.component(target)
        if outer != game or label in seen:
            raise WireError("result_eliminated_team")
        seen.add(label)
        rows.append({"index": index, "team": label.removesuffix("Team"), "component_net_guid": target})
    return rows


def _child(rows, field, value):
    pair = next(rows, None)
    if pair is None:
        raise WireError("result_missing_child")
    _, row = pair
    column = "value_i64" if type(value) is int else "value_str"
    if (row["field_name"] != field or row["handle"] != 0 or row["compatible_checksum"] is not None
            or type(row["bit_count"]) is not int or row["bit_count"] != 0 or row["raw_bits"] is not None
            or row[column] is None):
        raise WireError("result_child")
    check_typed_column(row, column, "result_projection", expected=value)


def _projection(rows, index, winner, role, outcome, teams):
    prefix = f"{ARRAY}[{index}]."
    for key, value in (("RoundNumber", index), ("WinningTeam", winner), ("WinningTeamRole", role),
                       ("RoundResult", outcome)):
        _child(rows, prefix + key, value)
    if teams:
        _child(rows, prefix + "WinningTeamMode", 1)
        for team in teams:
            base = prefix + f"TeamResults[{team['index']}].Team"
            for key in ("name", "number", "role", "outcome"):
                _child(rows, base + key.title(), team[key])


def decode(decoder, rows, start=0, *, scope=None):
    """Validate a complete update and its physical child rows. The ledger compares resends."""
    i, parent = rows[-1]
    projected = array_children(rows, "result_origin", scope=scope)
    h = handle(decoder.build)
    expanded = decoder.build in SHIFTED
    members = EXPANDED if expanded else MEMBERS
    group, game = parent["group_path"], parent["actor_net_guid"]
    declarations = decoder.declared.get(group, {})
    opened = decoder.actors.on_channel(parent)
    if (not opened or game & 1 or group not in GAME or group != opened["class_path"]
            or parent["object_net_guid"] is not None or parent["handle"] != h
            or (parent["field_name"], parent["compatible_checksum"]) != members[0]
            or declarations.get(h) != members[0]):
        raise WireError("result_parent")
    entries = _entries((parent["bit_count"], parent["raw_bits"]), h, declarations, members, start=start)
    required = (1, 2, 3, 4, 10) if expanded else (1, 2, 3)
    tail = required[-1] + 1
    result = []
    for index, cells in entries.items():
        if tuple(cells) not in (required, (*required, tail)):
            raise WireError("result_shape")
        winner = _label(cells[2 if expanded else 1])
        role, outcome = _uint(cells[3 if expanded else 2], 3), _uint(cells[tail - 1], 4)
        if role not in ROLES or outcome not in RESULTS or (expanded and _uint(cells[1], 3) != 1):
            raise WireError("result_code")
        teams, eliminated = None, None
        if expanded:
            teams = _teams(_entries(cells[4], h, declarations, members), winner, role)
        if tail in cells:
            if decoder.build in WITHOUT_ELIMINATED or cells[tail][0] not in (56, 64, 112):
                raise WireError("result_eliminated_layout")
            eliminated = _eliminated(_entries(cells[tail], h, declarations, members), decoder, game, tail + 1)
        _projection(projected, index, winner, ROLES[role], RESULTS[outcome], teams)
        result.append({"result_index": index, "physical_row_ordinal": i, "time_ms": parent["time_ms"],
                       "packet_id": parent["packet_id"], "game_state_net_guid": game, "winning_team": winner,
                       "winning_role": ROLES[role], "result": RESULTS[outcome], "score_award": outcome == 5,
                       "team_results": teams, "eliminated_teams": eliminated})
    if next(projected, None) is not None:
        raise WireError("result_extra_child")
    return result


def _completion_state(decoder, row):
    h = 51 if decoder.build in INLINE or decoder.build == TRANSITION else 52
    if (row["handle"] != h or (row["field_name"], row["compatible_checksum"]) != COMPLETION
            or decoder.declared.get(row["group_path"], {}).get(h) != COMPLETION):
        raise WireError("completion_declaration")
    check_typed_column(row, "value_i64", "completion_columns")
    return small(row, 4, "value_i64")


def ledger(decoder, records, *, scope=None):
    """Read one population in field order. The final score can precede or follow its result."""
    results, terminal, children = [], {}, []
    game, previous = None, None
    for i, row in records:
        field = row["field_name"]
        if field and field.startswith(ARRAY + "["):
            children.append((i, row))
            continue
        actor, group = row["actor_net_guid"], row["group_path"]
        if (not same_coordinates(row, row) or group not in GAME or not actor or actor & 1
                or row["object_net_guid"] is not None or (game is not None and game != actor)):
            raise WireError("result_game")
        game = actor
        if previous is not None and (i - len(children) <= previous[0] or row["time_ms"] < previous[1]
                                     or row["packet_id"] < previous[2]):
            raise WireError("result_order")
        previous = i, row["time_ms"], row["packet_id"]
        if field == ARRAY:
            children.append((i, row))
            for update in decode(decoder, children, len(results), scope=scope):
                index = update["result_index"]
                if index == len(results):
                    results.append(update)
                    continue
                prior = results[index]
                if any(prior[k] != v for k, v in update.items() if k not in POSITION):
                    raise WireError("result_conflicting_resend")
                prior.setdefault("resends", []).append({k: update[k] for k in POSITION})
            children.clear()
            continue
        if children or scope is not None or field not in TERMINAL or field in terminal:
            raise WireError("completion_field")
        opened = decoder.actors.on_channel(row)
        if not opened or opened["class_path"] != group:
            raise WireError("completion_actor")
        value = _completion_state(decoder, row) if field == "CompletionState" else decoder.decode(row)
        witness = {"physical_row_ordinal": i, "time_ms": row["time_ms"], "packet_id": row["packet_id"],
                   "game_state_net_guid": actor, "value": value}
        if field == "WinningTeam":
            witness["team"] = decoder.component(value)[0].removesuffix("Team")
        terminal[field] = witness
    if children:
        raise WireError("result_orphan")
    return results, terminal


def completion(results, terminal, start_count):
    """Keep the observed code and report only independently corroborated associations."""
    played = Counter(r["winning_team"] for r in results if not r["score_award"])
    awards = [r for r in results if r["score_award"]]
    awarded = Counter(r["winning_team"] for r in awards)
    state, winner, points = (terminal.get(k) for k in ("CompletionState", "WinningTeam", "WinningTeamPoints"))
    code, team = state and state["value"], winner and winner["team"]
    computed = played[team] if team else None
    points_match = points["value"] == computed if points and team else None
    all_match = points["value"] == computed + awarded[team] if points and team else None
    games = sum(played.values())
    suffix = (results[games:] == awards and len({r["time_ms"] for r in awards}) == 1
              and set(awarded) == {team}) if awards else None
    tied = played["Blue"] == played["Red"]
    evidence = None
    if points_match is not False and games and is_u32(start_count):
        if (code == 1 and team and not awards and start_count == games and computed * 2 > games
                and results[-1]["winning_team"] == team):
            evidence = "played_leader"
        elif code == 5 and team and suffix and start_count == games + 1:
            evidence = "surrender_awards"
        elif code == 6 and tied and not awards and not winner and not points and start_count == games:
            evidence = "tied_without_winner"
    return {"state": state, "winner": winner, "points": points, "evidence": evidence,
            "starts": start_count, "played": {t: played[t] for t in TEAMS},
            "awarded": {t: awarded[t] for t in TEAMS}, "award_suffix": suffix,
            "winner_played_points": computed, "points_match_played": points_match,
            "points_match_including_awards": all_match}


def _value(result):
    eliminated = result["eliminated_teams"]
    return (result["result_index"], result["winning_team"], result["winning_role"], result["result"],
            result["team_results"], None if eliminated is None else [item["team"] for item in eliminated])


def _snapshots(export, manifest, main):
    def mask(batch):
        return text_mask(batch, "field_name", pc.starts_with, ARRAY)

    with checkpoint_rows(export, mask, ["field_name"], required=True) as read:
        evidence = snapshot_evidence(export, manifest, GAME, read(SNAPSHOT_LABELS))
        return _compare_snapshots(manifest["replay_build"], main, read(), *evidence)


def _compare_snapshots(build, main, records, declared, registries, actors):
    wanted = [_value(r) for r in main]
    seen, comparisons = set(), []
    for k, group in groupby(records, key=lambda p: p[1]["checkpoint_index"]):
        if k in seen or k not in declared:
            raise WireError("result_snapshot_scope")
        seen.add(k)
        decoder = Decoder(build, declared[k].members, registries[k], actors[k])
        saved, _ = ledger(decoder, group, scope=k)
        time = saved[-1]["time_ms"]
        through = bisect_right(main, time, key=lambda r: r["time_ms"])
        current = [_value(r) for r in saved]
        comparisons.append({"checkpoint_index": k, "time_ms": time, "physical_row_ordinal": saved[-1]["physical_row_ordinal"],
                            "entries": len(saved), "main_through": through,
                            "matches_main_prefix": current == wanted[:len(saved)],
                            "matches_through_frame": current == wanted[:through]})
    return comparisons


def report(export, records, registry, actors=None, *, vote_rows=(), with_checkpoints=False):
    """Reduced projections without a game-state witness leave the disposition unknown."""
    result = {"round_results": [], "completion": None, "voting": None}
    if not records and not with_checkpoints and not any(r["group_path"] != TEAM for _, r in vote_rows):
        return result
    if not is_file(export / "manifest.json") or not is_file(export / "actors.parquet"):
        if with_checkpoints:
            raise WireError("result_snapshot_inputs")
        return result
    manifest = load_manifest(export)
    build = manifest.get("replay_build")
    if build not in BUILDS or not manifest.get("net_field_export_groups"):
        if with_checkpoints:
            raise WireError("result_snapshot_build")
        return result
    paths = (*GAME, TEAM, *match_votes.GROUPS, match_votes.CACHE)
    decoder = Decoder(build, main_declarations(manifest, paths=paths), registry, actors or Actors.read(export))
    main, terminal = ledger(decoder, records)
    starts = Rounds.read(export).starts if main or terminal else []
    for row in main:
        index = row["result_index"]
        row["start"] = starts[index] if index < len(starts) else None
    result["round_results"] = main
    result["completion"] = completion(main, terminal, len(starts))
    result["voting"] = match_votes.compare(decoder, vote_rows, result["completion"], main)
    if with_checkpoints:
        result["result_snapshots"] = _snapshots(export, manifest, main)
    return result
