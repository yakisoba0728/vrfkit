"""Compare fatal player-body calls with event payloads and scoreboard prefixes.

These are observed relationships to test, never changes to a kill ledger.
Expose both counts for every write and retain marks after a final counter.
"""
from __future__ import annotations

from collections import defaultdict

from extract_kill_ledger import MAX_REPLICATION_LAG_MS, validate_death_payload

BOMB = "DmgType_ObjectiveBombPlantExplosion"
PACKAGES = {"/Game/" + BOMB, "/Game/GameModes/Bomb/" + BOMB}


class Deaths:
    def __init__(self):
        self.events = defaultdict(list)

    def add(self, i, row):
        issue = validate_death_payload(row) if row["group"] == "characterDeath" else "group"
        if issue is None:
            self.events[row["word1"]].append((i, row["time1"], row["word0"]))
        raw = row["raw_payload"]
        return {"event_row_ordinal": i, "status": issue or "decoded",
                "raw_payload_hex": raw.hex() if raw is not None else None,
                **{key: row[key] for key in ("time1", "word0", "word1")}}

    def for_hit(self, hit):
        data = hit["parameters"]

        def candidates(time):
            if not hit["victim"] or not data["bDamageKilledTarget"]:
                return []
            # Match the victim only. The instigator is independent evidence.
            return [{"event_row_ordinal": i, "lag_ms": time - t, "instigator_agrees": data["EventInstigatorPawn"] == a}
                    for i, t, a in self.events.get(hit["actor_net_guid"], ())
                    if 0 <= time - t <= MAX_REPLICATION_LAG_MS]

        return {"death_events": candidates(hit["time_ms"]), "plus_2s_death_events": candidates(hit["time_ms"] + 2000)}


def _bomb(registry, guid):
    path, outer = registry.get(guid, (None, None))
    package, root = registry.get(outer, (None, None))
    return bool(guid & 1 and path == BOMB + "_C" and outer and outer & 1 and package in PACKAGES and root is None)


class Totals:
    """Test three hypotheses independently of the corresponding aggregate.

    Compare kills with distinct credit and victim, deaths excluding self-
    attributed spike explosions, and assists with a corroborating interaction
    on the same tick. Keep even a disagreement in AssistType as a witness.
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
        key = hit["time_ms"], hit["first_row_ordinal"]
        if credit:
            self.marks[credit, "AggregateKills"].append((*key, credit != victim))
        explosion = credit == victim and _bomb(self.registry, data["DamageType"])
        self.marks[victim, "AggregateDeaths"].append((*key, not explosion))
        for assistant in links["assists"]:
            self.marks[assistant["Assister"], "AggregateAssists"].append((*key, bool(assistant["reports"])))

    def compare(self, counters):
        by_state = defaultdict(list)
        for (actor, name, _), rows in counters.items():
            by_state[actor, name].extend(rows)
        for key in sorted(by_state.keys() | self.marks.keys()):
            writes = sorted(by_state[key], key=lambda r: (r["time_ms"], r["physical_row_ordinal"]))
            marks = sorted(self.marks.get(key, ()))
            head = candidate = 0
            prior = None
            for record in [*writes, None]:
                time, ordinal, value = ((record["time_ms"], record["physical_row_ordinal"], record["value"])
                                        if record else (None, None, None))
                if not record and head == len(marks):
                    break
                included, other, delays = [], [], []
                while head < len(marks) and (not record or marks[head][:2] <= (time, ordinal)):
                    t, i, keep = marks[head]
                    head += 1
                    if keep:
                        included.append(i)
                        candidate += 1
                        if record:
                            delays.append(time - t)
                    else:
                        other.append(i)
                yield {"player_state_net_guid": key[0], "counter": key[1],
                       "score_row_ordinal": ordinal, "previous_score_row_ordinal": prior,
                       "time_ms": time, "score": value, "raw_total": head, "candidate_total": candidate,
                       "raw_agrees": value == head if record else None,
                       "candidate_agrees": value == candidate if record else None,
                       "candidate_row_ordinals": included, "other_row_ordinals": other, "delay_ms": delays}
                prior = ordinal
