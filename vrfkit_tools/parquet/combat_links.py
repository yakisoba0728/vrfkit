"""Independent event, report, kill and scoreboard joins for the combat projections."""
from __future__ import annotations

import math
import struct
from collections import Counter, defaultdict
from itertools import chain
from operator import itemgetter
from typing import NamedTuple

from .death_events import LAG

BOMB = "DmgType_ObjectiveBombPlantExplosion"
INVALID_BASE = ("unknown", "decreased")
COUNTERS = (
    "death_eligible", "no_time_candidate", "multiple_time_candidates", "event_reused", "event_unused",
    "unique_event_matches", "instigator_disagrees", "null_instigator", "same_pawn", "instigator_state_disagrees",
    "instigator_state_unknown", "unidentified_reporters", "unidentified_participants", "unknown_counter_bases",
    "decreased_counter_bases",
)


def bomb(registry, guid):
    label, outer = registry.get(guid, (None, None))
    package, parent = registry.get(outer, (None, None))
    return bool(guid & 1 and label == BOMB + "_C" and outer and outer & 1 and parent is None
                and package in ("/Game/" + BOMB, "/Game/GameModes/Bomb/" + BOMB))


def eligible(hit):
    args = hit["parameters"]
    return bool(hit["victim"] and args["bDamageKilledTarget"] and args["DamageType"])


def death_links(hits, events, roster, counts):
    candidates, claims = defaultdict(list), Counter()
    result, pending, people = {}, {}, {}
    for row in events:
        if row["status"] == "decoded":
            candidates[row["word1"]].append(row)
            people[row["event_row_ordinal"]] = row["word0"]
    for hit in hits:
        p = hit["parameters"]
        if not p["bDamageKilledTarget"] and not p.get("AssistsList"):
            continue
        i, pawn, ms = hit["first_row_ordinal"], hit["actor_net_guid"], hit["time_ms"]
        record = result[i] = dict(death_event_status="ineligible", instigator_player_state_net_guid=None,
                                  instigator_state_row_ordinal=None, instigator_state_matches_damager=None,
                                  death_events=[], plus_2s_death_events=[])
        if not eligible(hit):
            continue
        counts["death_eligible"] += 1
        for offset, key in ((0, "death_events"), (2000, "plus_2s_death_events")):
            for row in candidates.get(pawn, ()):
                delay = ms + offset - row["time1"]
                if 0 <= delay <= LAG:
                    record[key].append(dict(event_row_ordinal=row["event_row_ordinal"], lag_ms=delay,
                                            instigator_agrees=p["EventInstigatorPawn"] == row["word0"]))
        matches = record["death_events"]
        claims.update(r["event_row_ordinal"] for r in matches)
        if len(matches) == 1:
            pending[i] = hit
        else:
            record["death_event_status"] = "ambiguous" if matches else "missing"
            counts["multiple_time_candidates" if matches else "no_time_candidate"] += 1
    counts["event_unused"] += len(people.keys() - claims.keys())
    counts["event_reused"] += sum(n > 1 for n in claims.values())
    for i, hit in pending.items():
        record = result[i]
        candidate, = record["death_events"]
        j = candidate["event_row_ordinal"]
        if claims[j] != 1:
            record["death_event_status"] = "shared"
            continue
        ref = people[j]
        state, index = roster.pawn_state(ref, hit) if ref else (None, None)
        same = state == hit["parameters"]["DamagerPlayerState"] if state is not None else None
        record.update(death_event_status="unique", instigator_player_state_net_guid=state,
                      instigator_state_row_ordinal=index, instigator_state_matches_damager=same)
        counts["unique_event_matches"] += 1
        counts["instigator_disagrees"] += not candidate["instigator_agrees"]
        counts["null_instigator"] += not ref
        counts["same_pawn"] += ref == hit["actor_net_guid"]
        counts["instigator_state_disagrees"] += same is False
        counts["instigator_state_unknown"] += same is None
    return result


def _kill(record, hit, assistants):
    m, p = record["members"], hit["parameters"]
    members = m["assisting_players"]
    people = None if members is None else [v["ref"] for v in members]
    index = record["physical_parent_row_ordinal"]
    return dict(parent_row_ordinal=index, element_index=record["element_index"],
                after_call=index > hit["last_row_ordinal"], amount_agrees=m["damage_taken"] == p["DamageTaken"],
                region_agrees=m["damage_region"] == p["RegionalDamage"], assisters=people,
                assister_order_agrees=(people or []) == assistants, assister_members_agree=Counter(people or []) == Counter(assistants))


def _opposite(team, other):
    return team["code"] != other["code"] if team and other else None


def _side(fatal, victim, dealer, opposed):
    if not fatal:
        return None
    if not victim:
        return "unconfirmed_body"
    if not dealer:
        return "no_damager"
    return "unknown_team" if opposed is None else "opposed" if opposed else "same_team"


class Links:
    """Order comparisons retain assistant multiplicity and all independent prior-life hits."""
    def __init__(self, roster, complete, support):
        self.roster, self.support = roster, support
        self.kills, self.prior = defaultdict(list), defaultdict(list)
        for row in complete:
            m = row["members"]
            self.kills[row["time_ms"], row["actor_net_guid"], m["victim_ref"], m["damage_type_ref"]].append(row)

    def _scores(self, state, label, time):
        writes = self.roster.counters.get((state, "Aggregate" + label, time), ())
        return [r["physical_row_ordinal"] for r in writes]

    def observe(self, hit):
        params, body, time = hit["parameters"], hit["victim"], hit["time_ms"]
        target = body["player_state_net_guid"] if body else None
        dealer = params["DamagerPlayerState"]
        explicit = "KillCreditPlayerState" in params
        credit = params.get("KillCreditPlayerState", dealer)
        fatal = params["bDamageKilledTarget"]
        signature = (hit["actor_net_guid"], params["VictimRespawnNumber"], target)
        team = self.roster.teams.player_code
        victim_side = team(target, hit) if target and fatal else None
        dealer_side = team(dealer, hit) if dealer and fatal else None
        credit_side = team(credit, hit) if credit and fatal else None
        opposed = _opposite(dealer_side, victim_side)
        assists = []
        for item in params.get("AssistsList", ()):
            who = item["Assister"]
            previous = self.prior.get((*signature, who), ())
            current = self.support.get((time, who, target, credit), [])
            followup = self.support.get((time + 2000, who, target, credit), [])
            side = team(who, hit)
            assists.append(dict(item, prior_damage_row_ordinals=[h[0] for h in previous],
                                prior_damage_dealt=sum(h[1] for h in previous) if previous else None,
                                prior_damage_taken=sum(h[2] for h in previous) if previous else None,
                                aggregate_row_ordinals=self._scores(who, "Assists", time),
                                plus_2s_aggregate_row_ordinals=self._scores(who, "Assists", time + 2000),
                                reports=current, plus_2s_reports=followup, team=side, opposes_victim=_opposite(side, victim_side),
                                report_type_agrees=current[0]["type"] == item["AssistType"] if len(current) == 1 else None))
        if dealer and target:
            self.prior[*signature, dealer].append((hit["first_row_ordinal"], params["DamageDealt"], params["DamageTaken"]))

        def candidates(ms):
            if not (fatal and target and credit):
                return []
            key = ms, credit, target, params["DamageType"]
            return [_kill(record, hit, [a["Assister"] for a in assists]) for record in self.kills.get(key, ())]

        return dict(credit_player_state_net_guid=credit, has_kill_credit_parameter=explicit,
                    damager_player_state_net_guid=dealer, credit_matches_damager=credit == dealer if explicit else None,
                    damager_team=dealer_side, credit_team=credit_side, victim_team=victim_side,
                    damager_opposes_victim=opposed, credit_opposes_victim=_opposite(credit_side, victim_side),
                    opposition_evidence=_side(fatal, target, dealer, opposed), assists=assists,
                    kill_data=candidates(time), plus_2s_kill_data=candidates(time + 2000),
                    aggregate_kill_row_ordinals=self._scores(credit, "Kills", time) if fatal and target else [],
                    aggregate_death_row_ordinals=self._scores(target, "Deaths", time) if fatal and target else [])


class Mark(NamedTuple):
    first: int
    last: int
    time: int
    candidate: bool | None
    side: bool | None


def _marks(registry, hit, link):
    p, body = hit["parameters"], hit["victim"]
    if not body or not p["bDamageKilledTarget"]:
        return
    who, source = link["credit_player_state_net_guid"], p["DamagerPlayerState"]
    victim, kind = body["player_state_net_guid"], p["DamageType"]
    window = hit["first_row_ordinal"], hit["last_row_ordinal"], hit["time_ms"]
    for state in {who, source} - {0, None}:
        official = who != victim if state == who else None
        opposed = link["damager_opposes_victim"] if state == source and kind else False
        yield (state, "AggregateKills"), Mark(*window, official, opposed)
    blast = bomb(registry, kind)
    yield (victim, "AggregateDeaths"), Mark(*window, not (who == victim and blast), bool(kind) and not blast)
    for assist in link["assists"]:
        yield ((assist["Assister"], "AggregateAssists"),
               Mark(*window, bool(assist["reports"]), assist["opposes_victim"] if kind else False))


def _prefixes(key, writes, marks):
    score, prior, start = None, None, 0
    raw = candidate = confirmed = unknown = 0
    for write in chain(writes, [None]):
        if not write and start == len(marks):
            break
        end = start
        ms, index, value = (itemgetter("time_ms", "physical_row_ordinal", "value")(write)
                            if write else (None, None, None))
        while end < len(marks) and (not write or marks[end].last < index):
            end += 1
        new, start = marks[start:end], end
        accepted = [m for m in new if m.candidate]
        others = [m.first for m in new if m.candidate is False]
        credited = [m for m in new if m.side]
        missing = [m.first for m in new if m.side is None]
        raw += len(accepted) + len(others)
        candidate += len(accepted)
        confirmed += len(credited)
        unknown += len(missing)
        delta = value - score if write and score is not None else None
        expected = len(credited) if delta is not None and not missing else None
        yield dict(player_state_net_guid=key[0], counter=key[1], time_ms=ms, score=value,
                   score_row_ordinal=index, previous_score_row_ordinal=prior, raw_total=raw, candidate_total=candidate,
                   raw_agrees=value == raw if write else None, candidate_agrees=value == candidate if write else None,
                   candidate_row_ordinals=[m.first for m in accepted], other_row_ordinals=others,
                   delay_ms=[ms - m.time for m in accepted] if write else [],
                   side_total=None if unknown else confirmed, side_unknown_total=unknown,
                   side_agrees=value == confirmed if write and not unknown else None, score_delta=delta,
                   side_delta=expected, side_delta_agrees=delta == expected if expected is not None else None,
                   side_row_ordinals=[m.first for m in credited], side_unknown_row_ordinals=missing,
                   side_delay_ms=[ms - m.time for m in credited] if write else [])
        prior, score = index, value


def scores(roster, hits, links):
    writes, contributions = defaultdict(list), defaultdict(list)
    for (actor, field, _), entries in roster.counters.items():
        writes[actor, field].extend(entries)
    for hit in hits:
        link = links.get(hit["first_row_ordinal"])
        if link:
            for key, mark in _marks(roster.registry, hit, link):
                contributions[key].append(mark)
    for key in sorted(writes.keys() | contributions.keys()):
        yield from _prefixes(key, sorted(writes[key], key=itemgetter("physical_row_ordinal")), contributions[key])


def _agrees(changes, calls, field):
    if len(changes) != 1 or changes[0]["basis"] not in ("first", "prior") or not calls:
        return None
    row, = changes
    balance = 0.0 if row["basis"] == "first" else row["previous_damage"]
    for hit in calls:
        try:
            balance, = struct.unpack("<f", struct.pack("<f", balance + hit["parameters"][field]))
        except OverflowError:
            return False
    return math.isfinite(balance) and balance == row["damage"]


def _comparison(now, later, batch, killed, wall):
    data = [row for _, row in now]
    invalid = {kind + "_row_ordinals": [i for i, r in now if r["basis"] == kind] for kind in INVALID_BASE}
    reliable = bool(data and not any(invalid.values()))

    def total(key):
        if reliable and all(v[key] is not None for v in data):
            return sum(v[key] for v in data)
        return None

    hits = total("hit_change")
    kill = any(v["kill_change"] for v in data) if reliable else None
    same_wall = None
    if reliable and batch and wall is not None and len(data) == 1:
        change, = data
        if change.get("wall_after") is not None and (change.get("wall_before") is not None or change["basis"] == "first"):
            same_wall = change["wall_after"] == bool(change.get("wall_before") or wall)
    return dict(report_row_ordinals=[i for i, _ in now], plus_2s_report_row_ordinals=[i for i, _ in later],
                hit_change=hits, damage_change=total("damage_change"), kill_change=kill,
                hit_count_agrees=hits == len(batch) if hits is not None and batch else None,
                kill_agrees=kill == killed if kill is not None and batch else None, wall_agrees=same_wall,
                dealt_agrees=_agrees(data, batch, "DamageDealt"), taken_agrees=_agrees(data, batch, "DamageTaken"),
                **invalid)


class Changes:
    def __init__(self, counts):
        self.counts = counts
        self.groups, self.support = defaultdict(list), defaultdict(list)

    def add(self, report):
        reporter = report["reporter"]
        self.counts["unidentified_reporters"] += not reporter
        i, ms = report["parent_row_ordinal"], report["time_ms"]
        for view in report["views"]:
            for entry in view["interactions"]:
                self.counts["unidentified_participants"] += not entry["participant"]
                fields = [("dealt", entry["dealt"]), ("received", entry["received"])]
                fields.extend((r["side"], r) for r in entry["regions"])
                for _, data in fields:
                    if data and data["basis"] in INVALID_BASE:
                        self.counts[data["basis"] + "_counter_bases"] += 1
                if not reporter or not entry["participant"]:
                    continue
                owner = reporter["player_state_net_guid"]
                peer = entry["participant"]["player_state_net_guid"]
                support = entry["assist"]
                if support and support["adjacent_writes"] and support["type"] and support["killer_player_state_net_guid"]:
                    key = ms, owner, peer, support["killer_player_state_net_guid"]
                    self.support[key].append(dict(support, parent_row_ordinal=i))
                for side, data in fields:
                    if (not data or not (data["basis"] in INVALID_BASE or data["hit_change"]
                                         or data["damage_change"] or data["kill_change"])):
                        continue
                    key = (ms, owner, peer) if side == "dealt" else (ms, peer, owner)
                    if "region" in data:
                        key += (data["damage_type_net_guid"], data["region"])
                        if None in key:
                            continue
                    self.groups[key, side].append((i, data))

    def comparisons(self, hits):
        batches = defaultdict(list)
        for hit in hits:
            p, body = hit["parameters"], hit["victim"]
            if body and p["DamagerPlayerState"]:
                signature = hit["time_ms"], p["DamagerPlayerState"], body["player_state_net_guid"]
                batches[signature].append(hit)
                batches[*signature, p["DamageType"], p["RegionalDamage"]].append(hit)
        calls, reports = Counter(), Counter()
        for key in sorted(batches.keys() | {k for k, _ in self.groups}):
            batch = batches.get(key, ())
            data = [hit["parameters"] for hit in batch]
            death = any(p["bDamageKilledTarget"] for p in data)
            wall_flags = {p.get("bIsWallPenetration") for p in data}
            wall = True if True in wall_flags else None if None in wall_flags else False
            later = (key[0] + 2000, *key[1:])
            dealt, received = (_comparison(self.groups.get((key, side), ()), self.groups.get((later, side), ()),
                                           batch, death, wall) for side in ("dealt", "received"))
            mirrored = None
            if all(side[k] is not None for k in ("hit_change", "damage_change") for side in (dealt, received)):
                mirrored = all(dealt[k] == received[k] for k in ("damage_change", "hit_change", "kill_change"))
            ms, a, b, *region = key
            kind, zone = region or (None, None)
            total = sum(p["DamageDealt"] for p in data) if batch else None
            taken = sum(p["DamageTaken"] for p in data) if batch else None
            present = [bool(side["report_row_ordinals"]) for side in (dealt, received)]
            if batch and a != b and not any(present):
                calls[ms, b, kind, zone, len(batch), total, taken] += 1
            if not batch and a == b and dealt["hit_change"] == received["hit_change"]:
                reports[ms, b, kind, zone, dealt["hit_change"], dealt["damage_change"], received["damage_change"]] += 1
            self.counts["regional"] += zone is not None
            self.counts["both_sides"] += all(present)
            self.counts["mirrored"] += bool(mirrored)
            self.counts["damage_only"] += not any(present)
            self.counts["report_only"] += not batch
            yield dict(time_ms=ms, source_player_state_net_guid=a, target_player_state_net_guid=b,
                       damage_type_net_guid=kind, region=zone, damage_row_ordinals=[hit["first_row_ordinal"] for hit in batch],
                       damage_dealt=total, damage_taken=taken, killed=death if batch else None,
                       any_wall_penetration=wall if batch else None, mirrored=mirrored, dealt=dealt, received=received)
        self.counts["self_booked_pairs"] = (calls & reports).total()
