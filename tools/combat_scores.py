"""Compare fatal player-body calls with event payloads and scoreboard prefixes.

Keep raw, candidate and team-based counts for each write and any later marks.
"""
from __future__ import annotations

from collections import Counter, defaultdict
from operator import attrgetter, itemgetter
from typing import NamedTuple

from extract_kill_ledger import MAX_REPLICATION_LAG_MS, event_issue
from wire_bits import raw_hex

BOMB = "DmgType_ObjectiveBombPlantExplosion"
PACKAGES = {"/Game/" + BOMB, "/Game/GameModes/Bomb/" + BOMB}
EVENT_COUNTS = ("death_eligible", "no_time_candidate", "multiple_time_candidates", "event_reused",
                "event_unused", "unique_event_matches", "instigator_disagrees", "null_instigator",
                "same_pawn", "instigator_state_disagrees", "instigator_state_unknown")


class Deaths:
    def __init__(self):
        self.events = defaultdict(list)
        self.instigators = {}

    def add(self, i, row):
        issue = event_issue(row, "characterDeath", "group")
        if issue is None:
            self.events[row["word1"]].append((i, row["time1"], row["word0"]))
            self.instigators[i] = row["word0"]
        return {"event_row_ordinal": i, "status": issue or "decoded",
                "raw_payload_hex": raw_hex(row["raw_payload"]),
                **{key: row[key] for key in ("time1", "word0", "word1")}}

    def for_hit(self, hit):
        data = hit["parameters"]

        def candidates(time):
            if not hit["victim"] or not data["bDamageKilledTarget"] or not data["DamageType"]:
                return []
            # Match the victim only. The instigator is independent evidence.
            return [{"event_row_ordinal": i, "lag_ms": time - t, "instigator_agrees": data["EventInstigatorPawn"] == a}
                    for i, t, a in self.events.get(hit["actor_net_guid"], ())
                    if 0 <= time - t <= MAX_REPLICATION_LAG_MS]

        return {"death_events": candidates(hit["time_ms"]), "plus_2s_death_events": candidates(hit["time_ms"] + 2000)}

    def match(self, hits, roster, counts):
        """Check all claims before comparing the two independent instigator references."""
        rows, claims, singles = {}, Counter(), []
        for hit in hits:
            data = hit["parameters"]
            if not data["bDamageKilledTarget"] and not data.get("AssistsList"):
                continue
            row = self.for_hit(hit)
            rows[hit["first_row_ordinal"]] = row
            row.update(death_event_status="ineligible", instigator_player_state_net_guid=None,
                       instigator_state_row_ordinal=None, instigator_state_matches_damager=None)
            if hit["victim"] and data["bDamageKilledTarget"] and data["DamageType"]:
                counts["death_eligible"] += 1
                claims.update(e["event_row_ordinal"] for e in row["death_events"])
                n = len(row["death_events"])
                if n == 1:
                    singles.append((row, hit))
                else:
                    row["death_event_status"] = "ambiguous" if n else "missing"
                    counts["multiple_time_candidates" if n else "no_time_candidate"] += 1
        counts["event_reused"] += sum(n > 1 for n in claims.values())
        counts["event_unused"] += len(self.instigators.keys() - claims.keys())
        for row, hit in singles:
            event, = row["death_events"]
            i = event["event_row_ordinal"]
            if claims[i] != 1:
                row["death_event_status"] = "shared"
                continue
            pawn = self.instigators[i]
            state, ordinal = roster.pawn_state(pawn, hit) if pawn else (None, None)
            agrees = state == hit["parameters"]["DamagerPlayerState"] if state is not None else None
            row.update(death_event_status="unique", instigator_player_state_net_guid=state,
                       instigator_state_row_ordinal=ordinal, instigator_state_matches_damager=agrees)
            counts["unique_event_matches"] += 1
            counts["instigator_disagrees"] += not event["instigator_agrees"]
            counts["null_instigator"] += not pawn
            counts["same_pawn"] += pawn == hit["actor_net_guid"]
            counts["instigator_state_disagrees"] += agrees is False
            counts["instigator_state_unknown"] += agrees is None
        return rows


def _bomb(registry, guid):
    path, outer = registry.get(guid, (None, None))
    package, root = registry.get(outer, (None, None))
    return bool(guid & 1 and path == BOMB + "_C" and outer and outer & 1 and package in PACKAGES and root is None)


class _Mark(NamedTuple):
    first: int
    last: int
    time: int
    candidate: bool | None  # None when only the independent damager names this owner.
    side: bool | None       # None when the required evidence is missing.


class Totals:
    """Compare legacy credit/report rules and an independent team-based rule.

    A team kill credits neither teammate. Assists depend on the victim's team
    even when there is no credited killer. The bomb can kill an unbound target
    or have no damager, so its registered damage class controls the exclusion.
    """

    def __init__(self, registry):
        self.registry = registry
        self.marks = defaultdict(list)

    def mark(self, hit, links):
        data = hit["parameters"]
        if not hit["victim"] or not data["bDamageKilledTarget"]:
            return
        victim = hit["victim"]["player_state_net_guid"]
        credit = links["credit_player_state_net_guid"]
        source = data["DamagerPlayerState"]
        kind = data["DamageType"]
        key = hit["first_row_ordinal"], hit["last_row_ordinal"], hit["time_ms"]
        for player in {credit, source} - {None, 0}:
            candidate = credit != victim if player == credit else None
            side = links.get("damager_opposes_victim") if kind and player == source else False
            self.marks[player, "AggregateKills"].append(_Mark(*key, candidate, side))

        explosion = _bomb(self.registry, kind)
        candidate = not (credit == victim and explosion)
        death = bool(kind) and not explosion
        self.marks[victim, "AggregateDeaths"].append(_Mark(*key, candidate, death))
        for assistant in links["assists"]:
            side = assistant.get("opposes_victim") if kind else False
            self.marks[assistant["Assister"], "AggregateAssists"].append(
                _Mark(*key, bool(assistant["reports"]), side))

    def compare(self, counters):
        by_state = defaultdict(list)
        for (actor, name, _), rows in counters.items():
            by_state[actor, name].extend(rows)
        for key in sorted(by_state.keys() | self.marks.keys()):
            writes = sorted(by_state[key], key=itemgetter("physical_row_ordinal"))
            marks = sorted(self.marks.get(key, ()), key=attrgetter("last"))
            yield from self._prefixes(key, writes, marks)

    @staticmethod
    def _prefixes(key, writes, marks):
        head = raw = candidate = side = unknown = 0
        prior = previous = None
        for record in [*writes, None]:
            if record is None and head == len(marks):
                break
            time, ordinal, value = ((record["time_ms"], record["physical_row_ordinal"], record["value"])
                                    if record else (None, None, None))
            included, other, delays, credited, unresolved, side_delays = [], [], [], [], [], []
            # Only a complete call strictly before this write can contribute.
            while head < len(marks) and (record is None or marks[head].last < ordinal):
                mark = marks[head]
                head += 1
                if mark.candidate is not None:
                    raw += 1
                    if mark.candidate:
                        included.append(mark.first)
                        candidate += 1
                        if record:
                            delays.append(time - mark.time)
                    else:
                        other.append(mark.first)
                if mark.side:
                    credited.append(mark.first)
                    side += 1
                    if record:
                        side_delays.append(time - mark.time)
                elif mark.side is None:
                    unresolved.append(mark.first)
                    unknown += 1
            # A partial recording has no proven zero origin. Compare adjacent writes independently.
            delta = value - previous if record and previous is not None else None
            expected = len(credited) if delta is not None and not unresolved else None
            yield {"player_state_net_guid": key[0], "counter": key[1],
                   "score_row_ordinal": ordinal, "previous_score_row_ordinal": prior,
                   "time_ms": time, "score": value, "raw_total": raw, "candidate_total": candidate,
                   "raw_agrees": value == raw if record else None,
                   "candidate_agrees": value == candidate if record else None,
                   "candidate_row_ordinals": included, "other_row_ordinals": other, "delay_ms": delays,
                   "side_total": None if unknown else side, "side_unknown_total": unknown,
                   "side_agrees": value == side if record and not unknown else None,
                   "score_delta": delta, "side_delta": expected,
                   "side_delta_agrees": delta == expected if expected is not None else None,
                   "side_row_ordinals": credited, "side_unknown_row_ordinals": unresolved,
                   "side_delay_ms": side_delays}
            prior, previous = ordinal, value
