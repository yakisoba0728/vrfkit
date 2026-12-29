"""Independent, opt-in combat associations for one export.

Use build(directory) to obtain typed records indexed by native death or hit.
No row in this view modifies the strict ledger, counter history or v1 report.
All references and ordinals are local to one main stream. Saved observations
cannot establish a main-stream identity or add a second credit.
"""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from collections import Counter, defaultdict
from dataclasses import dataclass, replace
from pathlib import Path
from typing import NamedTuple

import pyarrow.compute as pc

from ability_lineage import Position
from combat_history import History as ReportHistory
import combat_falls
import combat_stream
from combat_scores import _bomb
import controlled_pawns
from extract_combat import Combat
import extract_kill_ledger as ledger
from effect_links import actor_ref
import life_stream
import tactical_signals as signals
from wire_bits import (FIELDS, PendingTuples, WireError, column_records,
                       group_slots, read_parquet, text_mask)


class PriorDamage(NamedTuple):
    row: int
    dealt: float
    taken: float


@dataclass(frozen=True)
class Assist:
    player: int
    rpc_type: int
    rpc_tag: str | None
    opposed_credit: bool | None
    report_status: str
    report_type: int | None = None
    report_row: int | None = None
    delayed_ms: int | None = None
    delayed_row: int | None = None
    delayed_type: int | None = None
    rpc_tag_index: int | None = None
    instance: int | None = None
    equipment_class: int | None = None
    equipment_path: str | None = None
    equipment_package: str | None = None
    prior_hits: tuple[PriorDamage, ...] = ()

    @property
    def has_positive_damage(self):
        """Both positive amounts on a single earlier victim-life call."""
        return any(h.dealt > 0 and h.taken > 0 for h in self.prior_hits)

    @property
    def consensus_type(self):
        """Only a timely agreement. A later report remains a separate witness."""
        return self.rpc_type if self.report_type == self.rpc_type else None


@dataclass(frozen=True)
class Body:
    pawn: int
    player: int
    state_row: int
    spawn_row: int

    @classmethod
    def read(cls, body):
        if body:
            return cls(body["character_net_guid"], body["player_state_net_guid"],
                       body["player_state_row_ordinal"], body["spawned_row_ordinal"])
        return None


@dataclass(frozen=True)
class Possession:
    opening: int
    state_row: int
    instigator_row: int
    controller: int
    pawn_owner_row: int
    body_owner_row: int
    state_owner_row: int


@dataclass(frozen=True)
class Source:
    pawn: int
    kind: str
    body: Body | None = None
    possession: Possession | None = None

    @property
    def player(self):
        return self.body.player if self.body else None


@dataclass(frozen=True)
class Notification:
    first_row: int
    last_row: int
    time_ms: int
    packet_id: int
    victim_pawn: int
    victim_body: Body | None
    multikill_level: int | None
    source: Source


@dataclass(frozen=True)
class Spotting:
    first_row: int
    last_row: int
    time_ms: int
    packet_id: int
    caller: int
    # None means the optional array was not transmitted.
    sightings: tuple[tuple[int, tuple[float, ...]], ...] | None
    caller_body: Body | None = None
    target_bodies: tuple[Body | None, ...] | None = None
    # Character and position child rows, in transmitted order.
    target_rows: tuple[tuple[int, int], ...] | None = None


@dataclass(frozen=True)
class Interaction:
    parent_row: int
    time_ms: int
    packet_id: int
    reporter: int
    participant: int
    round_number: int
    # Actor, component, round, report, interaction and binding row.
    slot: tuple[int, int, int, int, int, int]
    dealt: dict | None
    received: dict | None
    assist: dict | None
    regions: tuple[dict, ...]


@dataclass(frozen=True)
class Fatal:
    hit_row: int
    time_ms: int
    event_row: int | None
    event_ms: int | None
    round_number: int | None
    victim: int
    pawn: int
    instigator_pawn: int
    instigator_state: int | None
    source: str
    dealer: int
    explicit_credit: int | None
    side: str
    cause: str
    strict: str
    victim_join: str
    kill_parent: int | None
    kill_element: int | None
    owner: int | None
    checks: tuple[str, ...]
    pair_flags: bool
    verified_owner: int | None
    death_credit: bool
    assists: tuple[Assist, ...]
    notification_source: str | None
    dealer_died_earlier: bool | None
    victim_controller: int | None
    dealer_controller: int | None
    kill_ms: int | None = None
    fatal_health: bool = False
    # Inclusive call bounds. The verified Character argument has its own row.
    last_hit_row: int | None = None
    character_row: int | None = None
    packet_id: int | None = None
    source_proof: Source | None = None
    alarm: int | None = None
    notification: int | None = None

    @property
    def opposed_credit(self):
        """Independent team rule. A missing owner stays missing."""
        return None if self.side == "unknown" else self.side == "opposed"


class Associated(NamedTuple):
    actor: int
    opening: int
    path: str

    def agrees(self, source: Assist) -> bool | None:
        """Compare an instance or a static class with its package."""
        if source.instance:
            return self.actor == source.instance
        if source.equipment_class and source.equipment_path and source.equipment_package:
            package, _, name = self.path.rpartition(".")
            if package and name:
                return (package, name) == (source.equipment_package, source.equipment_path)
        return None


class Marker(NamedTuple):
    death: int
    assist: int
    hit_row: int
    lifetime: int
    change: int
    at: Position
    kind: str
    source: Body
    recipient: Body
    associated: Associated | None
    equipment_agrees: bool | None


class Markers(NamedTuple):
    """Independent replicated heal and resurrection evidence, never credit."""
    entries: tuple[Marker, ...]

    def for_assist(self, death: int, assist: int):
        return (m for m in self.entries if (m.death, m.assist) == (death, assist))

    def for_player(self, state: int):
        return (m for m in self.entries if m.source.player == state)


@dataclass(frozen=True)
class Evidence:
    coverage: str
    deaths: tuple[Fatal, ...]
    sightings: tuple[Spotting, ...]
    counts: dict[str, int]
    interactions: tuple[Interaction, ...] = ()
    notifications: tuple[Notification, ...] = ()
    assist_markers: Markers | None = None
    falls: tuple[combat_falls.FallEvidence, ...] = ()

    def fall_evidence(self, death: int) -> combat_falls.FallEvidence | None:
        """Victim self-reports and earlier incoming damage for one lethal index."""
        return next((x for x in self.falls if x.death == death), None)

    def assist_evidence(self, death, index):
        """Original assist at a death and wire-list index with its prior victim-life hits."""
        if 0 <= death < len(self.deaths) and 0 <= index < len(self.deaths[death].assists):
            return self.deaths[death].assists[index]
        return None

    def confirmed_alarms(self):
        """Verified same-victim, same-ms calls in strictly earlier packets."""
        return ((d, self.sightings[d.alarm]) for d in self.deaths if d.alarm is not None)

    def confirmed_notifications(self):
        """Require the same source proof at notification and at damage."""
        return ((d, self.notifications[d.notification]) for d in self.deaths if d.notification is not None)

    def for_player(self, state: int):
        """Return each fatal involving the player once, without requiring a kill."""
        return (x for x in self.deaths if state and (
            state in (x.victim, x.dealer) or any(a.player == state for a in x.assists)))

    def for_round(self, number: int):
        return (x for x in self.deaths if x.round_number == number)

    def credited_to(self, state: int):
        return (x for x in self.deaths if x.verified_owner == state and state)

    def interactions_for(self, reporter: int, participant: int):
        return (x for x in self.interactions if x.reporter == reporter and x.participant == participant)

    def conflicts(self):
        return (x for x in self.deaths if x.checks or any(
            a.report_status in ("conflict", "ambiguous") for a in x.assists))


def _state(row):
    return row and row["player_state_net_guid"]


def _side(link, victim):
    dealer = link["damager_player_state_net_guid"]
    if not dealer:
        return "null"
    opposed = link["damager_opposes_victim"]
    if opposed is None or opposed and dealer == victim:
        return "unknown"
    return "opposed" if opposed else "self" if dealer == victim else "friendly"


def _cause(registry, params):
    kind = params["DamageType"]
    if _bomb(registry, kind):
        return "blast"
    cls, outer = registry.get(kind, (None, None))
    if not (kind & 1 and outer and outer & 1 and cls == "DmgType_FallDamage_C"
            and registry.get(outer) == ("/Game/DamageTypesShared/DmgType_FallDamage", None)):
        return "other"
    causer = params["DamageCauser"]
    if causer == 0:
        return "fall_null"
    path, level = registry.get(causer, ("", None))
    name, world = registry.get(level, (None, None))
    world_name, package = registry.get(world, (None, None))
    root_name, outer = registry.get(package, ("", None))
    if (path.startswith("BP_PlayerKillVolume_InfinityFallDamage") and name == "PersistentLevel"
            and world_name and root_name.startswith("/Game/") and outer is None
            and all(g and g & 1 for g in (causer, level, world, package))):
        return "fall_volume"
    return "fall_other"


def _number(starts, ms):
    n = bisect_right(starts, ms, key=lambda x: x[0])
    if not n or starts[n - 1][0] == ms or n > 1 and starts[n - 2][0] == starts[n - 1][0]:
        return None
    return starts[n - 1][1]


def _hits_key(hit, number):
    p = hit["parameters"]
    # Presence is important. Zero is an explicit null on newer layouts.
    actor = p.get("KillCreditPlayerState", p["DamagerPlayerState"])
    return hit["time_ms"], actor, _state(hit["victim"]), number, p["DamageType"]


def _kill_key(row):
    m = row["members"]
    return row["time_ms"], row["actor_net_guid"], m["victim_ref"], m["round_number"], m["damage_type_ref"]


def _physical(row):
    return row["physical_parent_row_ordinal"], row["element_index"]


class _Reports:
    """Keep pair flags, fresh assist tuples and reporter continuity independently."""

    def __init__(self):
        self.flags = defaultdict(list)
        self.tuples = defaultdict(list)
        self.changes = defaultdict(list)
        self.parents = defaultdict(list)
        self.broken = []
        self.regions = 0
        self.interactions = []

    def observe(self, record):
        ordinal = record["parent_row_ordinal"]
        reporter = _state(record["reporter"])
        if not reporter:
            self.broken.append(ordinal)
            return
        time, packet = record["time_ms"], record["packet_id"]
        self.parents[reporter].append(ordinal)
        for view in record["views"]:
            number = view["round_num"]
            if number is None or number != view["round_number"]:
                self.broken.append(ordinal)
                continue
            for interaction in view["interactions"]:
                peer = _state(interaction["participant"])
                if not peer:
                    continue
                key = reporter, peer, number
                slot = (record["actor_net_guid"], record["object_net_guid"], view["round_index"],
                        view["report_index"], interaction["interaction_index"],
                        interaction["participant_row_ordinal"])
                self.changes[key].append((ordinal, slot))
                self.regions += len(interaction["regions"])
                self.interactions.append(Interaction(
                    ordinal, time, packet, reporter, peer, number, slot,
                    interaction["dealt"], interaction["received"], interaction["assist"],
                    tuple(interaction["regions"])))
                for direction in ("dealt", "received"):
                    side = interaction[direction]
                    if side and side["kill_change"]:
                        self.flags[time, *key, direction].append((ordinal, packet, side["basis"]))
                a = interaction["assist"]
                if a and a["type"] and a["killer_player_state_net_guid"] and a["adjacent_writes"]:
                    self.tuples[*key, a["killer_player_state_net_guid"]].append(
                        (ordinal, time, packet, slot, a["type"]))

    def paired(self, hit, dealer, victim, number):
        def flag(a, b, direction):
            rows = self.flags.get((hit["time_ms"], a, b, number, direction), ())
            return (len(rows) == 1 and rows[0][0] > hit["last_row_ordinal"]
                    and rows[0][1] > hit["packet_id"] and rows[0][2] == "flag_only")
        return flag(dealer, victim, "dealt") and flag(victim, dealer, "received")

    def continuous(self, key, hit, later):
        """The next update of this reporter must continue a bound interaction."""
        ordinal, _, _, slot, _ = later
        start = hit["last_row_ordinal"]
        prior = self.changes[key[:3]]
        i = bisect_left(prior, start, key=lambda r: r[0])
        if not i or prior[i - 1][1] != slot:
            return False
        parents = self.parents[key[0]]
        n = bisect_right(parents, start)
        return (n < len(parents) and parents[n] == ordinal
                and not any(prior[i - 1][0] < bad <= ordinal for bad in self.broken))


class _RoundHistory(ReportHistory):
    """A reused round or report slot starts a new evidence population."""
    _identity_handles = (3, 5, *ReportHistory._identity_handles)


class _Pass(Combat):
    """Reuse the checked packet decoders. Retain no account strings or raw arrays in results."""

    def __init__(self, roster):
        super().__init__(roster, None)
        self.history = _RoundHistory()
        self.pairs = _Reports()
        self.by_hit = {}
        self.characters = {}
        self.complete = []
        self.failures = Counter()
        self.possession = controlled_pawns.Possession(roster)
        self.notifications = []
        self.alarms = []
        self.calls = defaultdict(list)
        self.callers = defaultdict(list)
        self.transitions = []
        self.state_writes = []
        self.revives = []
        self.owners = defaultdict(list)

    def emit(self, name, row):
        self.counts[name] += 1
        if row.get("status", "decoded") != "decoded":
            self.failures[name] += 1
            if name == "reports":
                self.pairs.broken.append(row["last_row_ordinal"])
        elif name == "damage" and row["parameters"]["bDamageKilledTarget"]:
            fields = [w["physical_row_ordinal"] for w in row["windows"] if w["name"] == "Character"]
            if len(fields) == 1:
                self.characters[row["first_row_ordinal"]] = fields[0]
        elif name == "deaths":
            self.by_hit[row["first_row_ordinal"]] = row
        elif name == "reports":
            self.pairs.observe(row)
        elif name == "kill_updates":
            self.complete.extend(x for x in row["updates"] if x["members_complete"])

    def _signals(self, rows, life):
        for i, row in rows:
            name = row["field_name"] or ""
            if name == "PlayerState" and row["object_net_guid"] is None:
                self.state_writes.append((i, row))
            if name == "Owner" and row["object_net_guid"] is None:
                active = self.roster.actors.on_channel(row)
                try:
                    value = actor_ref(row, self.roster.declared)
                    if (not active or row["group_path"] != active["class_path"]
                            or not value or value & 1 or value == row["actor_net_guid"]):
                        value = None
                except WireError:
                    value = None
                self.owners[row["actor_net_guid"]].append((i, row["time_ms"], row["packet_id"], value))
            if controlled_pawns.relevant(row):
                self.possession.observe(i, row)
            if name.startswith(life_stream.ROUTES) or (row["group_path"] in life_stream.CACHES
                                                        and row["handle"] in life.handles):
                life.rows.append((i, row))
            elif name.partition(".")[0] in (signals.ALARM, signals.KILL):
                yield i, row

    def scan(self, export):
        life = life_stream.Stream(self.roster)
        calls = group_slots(life_stream.CACHES, life.handles)
        pattern = "^(?:" + "|".join((*life_stream.ROUTES, signals.KILL, signals.ALARM,
                                      "PlayerState$", "Owner$", "Instigator$")) + ")"

        def selected(batch):
            named = text_mask(batch, "field_name", pc.match_substring_regex, pattern)
            return pc.or_kleene(named, calls(batch))

        extra = PendingTuples(selected, FIELDS, limit_bytes=16 << 20)
        self.read(export, extra)
        self.ledger()
        for group in signals.calls(self._signals(extra.dict_rows(export / "fields.parquet"), life)):
            try:
                result = signals.decode(self.roster, group)
            except WireError:
                self.failures["signals"] += 1
                continue
            self.signal(result)
        for call in life.calls():
            if call["status"] != "decoded":
                self.transitions.append((call["first_row_ordinal"], None))
            else:
                target = call.get("target") or call.get("downed")
                if target:
                    transition = call["first_row_ordinal"], target.get("player_state_net_guid")
                    self.transitions.append(transition)
                    if call.get("target"):
                        self.revives.append(transition)

    def signal(self, result):
        first, last = result["first_row_ordinal"], result["last_row_ordinal"]
        time, packet = result["time_ms"], result["packet_id"]

        def body(pawn):
            return Body.read(self.roster.body(pawn, result, first))

        if result["name"] == signals.ALARM:
            caller, spots = result["caller_net_guid"], result["sightings"]
            self.callers[time, caller].append(len(self.alarms))
            self.alarms.append(Spotting(
                first, last, time, packet, caller,
                None if spots is None else tuple((s["character_net_guid"], tuple(s["position"]))
                                                 for s in spots), body(caller),
                None if spots is None else tuple(body(s["character_net_guid"]) for s in spots),
                None if spots is None else tuple((s["character_row_ordinal"], s["position_row_ordinal"])
                                                 for s in spots)))
        else:
            pawn = result["killed_net_guid"]
            self.calls[time, pawn].append(len(self.notifications))
            self.notifications.append(Notification(
                first, last, time, packet, pawn, body(pawn), result["multikill_level"],
                self.source(result, result["killer_net_guid"])))

    def source(self, row, pawn):
        if not pawn:
            return Source(0, "null")
        ordinal = row["first_row_ordinal"]
        proof = self.possession.resolve(pawn, row, ordinal)
        if proof:
            return Source(pawn, "controlled", Body.read(proof["source_body"]), Possession(
                proof["pawn_open_ordinal"], proof["pawn_player_state_row_ordinal"],
                proof["instigator_row_ordinal"], proof["shared_owner_net_guid"],
                proof["pawn_owner_row_ordinal"], proof["body_owner_row_ordinal"],
                proof["state_owner_row_ordinal"]))
        body = Body.read(self.roster.body(pawn, row, ordinal))
        return Source(pawn, "body", body) if body else Source(pawn, "unresolved")

    def controller(self, state, hit):
        i = hit["first_row_ordinal"]
        pair = self.roster.current_body(state, hit, i)
        if not pair:
            return None
        pawn = pair["character_net_guid"]
        refs = []
        for actor in (state, pawn):
            seq = self.owners.get(actor, ())
            n = bisect_left(seq, (i,))
            if not n:
                return None
            _, time, packet, owner = seq[n - 1]
            if (time > hit["time_ms"] or packet > hit["packet_id"] or not owner
                    or owner in (pawn, state)):
                return None
            refs.append(owner)
        return refs[0] if refs[0] == refs[1] else None


def _native(reader, directory):
    actors = list(column_records(read_parquet(directory / "actors.parquet", use_threads=False)))
    identities = ledger.ActorIdentityIndex(actors, reader.state_writes)
    # Both candidate readers retain original event ordinals, including rows
    # whose group, payload name and tag disagree.
    starts, deaths = ledger._read_events(directory, identities, Counter())
    indices = {(x["object_net_guid"], x["element_index"]): i for i, x in enumerate(reader.complete)}
    for strict in (True, False):
        ledger._joins(deaths, reader.complete, range(len(reader.complete)), indices, require_instigator=strict)
    return (sorted((x["time1"], x["word0"] if x["payload_issue"] is None else None)
                   for x in starts if type(x["time1"]) is int),
            {x["event_row_ordinal"]: x for x in deaths})


def _member_checks(hit, kill, link, number, reverse):
    if kill is None:
        return ["missing_element"] if link["kill_data"] or link["damager_opposes_victim"] else []
    checks = []
    if len(link["kill_data"]) != 1 or reverse[_physical(kill)] != 1:
        checks.append("ambiguous_claim")
    elif _physical(kill) != (link["kill_data"][0]["parent_row_ordinal"], link["kill_data"][0]["element_index"]):
        checks.append("different_element")
    if not kill["actor_net_guid"] or kill["actor_net_guid"] != link["damager_player_state_net_guid"]:
        checks.append("owner")
    if (_hits_key(hit, number) != _kill_key(kill) or kill["packet_id"] <= hit["packet_id"]
            or kill["physical_parent_row_ordinal"] <= hit["last_row_ordinal"]):
        checks.append("coordinates")
    m, p = kill["members"], hit["parameters"]
    if m["damage_taken"] != p["DamageTaken"] or m["damage_region"] != p["RegionalDamage"]:
        checks.append("damage")
    ordered = [x["ref"] for x in m["assisting_players"] or ()]
    received = [a["Assister"] for a in link["assists"]]
    if ordered != received:
        checks.append("assister_order" if Counter(ordered) == Counter(received) else "assister_membership")
    return checks


class _Claims:
    def __init__(self, reader, starts):
        self.reader, self.starts = reader, starts
        self.fatals = []
        self.reverse, self.marks, self.by_round = Counter(), Counter(), Counter()
        self.victims, self.harm = Counter(), defaultdict(list)
        self.lethals = Counter()
        self.hits = {h["first_row_ordinal"]: h for h in reader.hits}
        for hit in reader.hits:
            ref, p = _state(hit["victim"]), hit["parameters"]
            if ref:
                for state in {ref, p["DamagerPlayerState"]}:
                    self.harm[state].append(hit["first_row_ordinal"])
            if not (ref and p["bDamageKilledTarget"] and p["DamageType"]):
                continue
            number = _number(starts, hit["time_ms"])
            link = reader.by_hit[hit["first_row_ordinal"]]
            self.fatals.append((hit, number, link))
            self.lethals[hit["time_ms"], hit["actor_net_guid"]] += 1
            self.victims[ref, number] += 1
            self.reverse.update((k["parent_row_ordinal"], k["element_index"]) for k in link["kill_data"])
            for a in link["assists"]:
                key = a["Assister"], ref, number, link["credit_player_state_net_guid"]
                self.by_round[key] += 1
                self.marks[hit["time_ms"], key] += 1

    def signals(self, hit, dealer):
        """Require unique calls in both directions before considering corroboration."""
        key = hit["time_ms"], hit["actor_net_guid"]
        if self.lethals[key] != 1:
            return None, None
        victim = Body.read(hit["victim"])

        def precedes(call, body):
            return (body and body == victim and call.time_ms == key[0]
                    and call.packet_id < hit["packet_id"] and call.last_row < hit["first_row_ordinal"])

        alarm = notification = None
        callers = self.reader.callers.get(key, ())
        if len(callers) == 1:
            row = self.reader.alarms[callers[0]]
            if (precedes(row, row.caller_body)
                    and (row.sightings is None or 1 <= len(row.sightings) <= 5)):
                alarm = callers[0]
        calls = self.reader.calls.get(key, ())
        if len(calls) == 1:
            call = self.reader.notifications[calls[0]]
            if (precedes(call, call.victim_body) and dealer and call.source.player == dealer
                    and call.source == self.reader.source(hit, call.source.pawn)):
                notification = calls[0]
        return alarm, notification

    def delayed(self, key, hit, rows):
        # Uniqueness comes before comparing codes. No fixed deadline and no
        # selection by amount, ability, code, or next score.
        if (not key[3] or len(rows) != 1 or self.by_round[key] != 1
                or self.victims[key[1:3]] != 1 or not self.reader.pairs.continuous(key, hit, rows[0])):
            return None
        ordinal, time, packet, _, code = rows[0]
        start = hit["last_row_ordinal"]
        if (time <= hit["time_ms"] or packet <= hit["packet_id"] or ordinal <= start
                or _number(self.starts, time) != key[2]):
            return None
        for state in (key[0], key[1], key[3]):
            damage = self.harm[state]
            if bisect_left(damage, ordinal) != bisect_right(damage, start):
                return None
        if any(start < i < ordinal and state in (None, key[0], key[1], key[3])
               for i, state in self.reader.transitions):
            return None
        return time - hit["time_ms"], ordinal, code

    def assistant(self, hit, link, number, a, verified):
        # The existing combat ledger groups by receiver, victim respawn,
        # victim player and dealer. Retain each checked call separately.
        prior = tuple(PriorDamage(i, h["parameters"]["DamageDealt"], h["parameters"]["DamageTaken"])
                      for i in a.get("prior_damage_row_ordinals", ())
                      if (h := self.hits.get(i)) and h["last_row_ordinal"] < hit["first_row_ordinal"]
                      and h["time_ms"] <= hit["time_ms"] and h["packet_id"] <= hit["packet_id"])
        return replace(self._report(hit, link, number, a, verified), rpc_tag_index=a.get("AssistTag"),
                       instance=a.get("AssistingEquippable"), equipment_class=a.get("AssistingEquippableClass"),
                       equipment_path=a.get("equippable_path"), equipment_package=a.get("equippable_package"),
                       prior_hits=prior)

    def _report(self, hit, link, number, a, verified):
        key = a["Assister"], _state(hit["victim"]), number, link["credit_player_state_net_guid"]
        rows = self.reader.pairs.tuples.get(key, ())
        current = [r for r in rows if r[1] == hit["time_ms"]]
        args = a["Assister"], a["AssistType"], a.get("tag_name"), a["opposes_victim"]
        if current:
            if (len(current) != 1 or self.marks[hit["time_ms"], key] != 1
                    or current[0][0] <= hit["last_row_ordinal"] or current[0][2] <= hit["packet_id"]):
                return Assist(*args, "ambiguous")
            code = current[0][4]
            return Assist(*args, "agrees" if code == args[1] else "conflict", code, current[0][0])
        later = self.delayed(key, hit, rows) if verified and a["opposes_victim"] else None
        return Assist(*args, "missing", None, None, *(later or (None, None, None)))

    def records(self, native):
        prior = {}
        reader = self.reader
        for hit, number, link in self.fatals:
            p, victim = hit["parameters"], _state(hit["victim"])
            i, pawn = hit["first_row_ordinal"], hit["actor_net_guid"]
            dealer, origin = p["DamagerPlayerState"], p["EventInstigatorPawn"]
            side, cause = _side(link, victim), _cause(reader.roster.registry, p)
            proof = reader.source(hit, origin)
            source, state = proof.kind, proof.player
            alarm, notification = self.signals(hit, dealer)
            event = kill = strict = by_victim = None
            if link["death_event_status"] == "unique":
                event = native.get(link["death_events"][0]["event_row_ordinal"])
            if event:
                strict, by_victim = event["killdata_join"], event["victim_time_join"]
                if by_victim["status"] == "matched":
                    kill = reader.complete[by_victim["observation_source_index"]]
            checks = _member_checks(hit, kill, link, number, self.reverse)
            if (not event or event["payload_issue"] is not None
                    or event["victim_identity"]["player_state_ref"] != victim
                    or number is None or event["round_identity"]["round_number"] != number
                    or event["word1"] != pawn or event["word0"] != origin):
                checks.append("native")
            if link["credit_matches_damager"] is False:
                checks.append("credit")
            if side == "unknown" or kill and side != "opposed":
                checks.append("opposition")
            paired = reader.pairs.paired(hit, dealer, victim, number)
            victim_owner = reader.controller(victim, hit)
            dealer_owner = reader.controller(dealer, hit) if dealer else None
            if source == "unresolved" or not origin and dealer:
                checks.append("source")
            elif origin and state != dealer:
                if not (cause in ("fall_volume", "fall_null") and "DamagedComponent" not in p
                        and source == "body" and origin == pawn == p["Character"]
                        and state == victim and event and event["killer_identity"]["player_state_ref"] == victim
                        and dealer_owner and victim_owner == p["EventInstigator"]
                        and dealer_owner != victim_owner and side in ("opposed", "friendly")
                        and (side == "friendly" or paired)):
                    checks.append("fall")
            # Preserve an order-only disagreement between identical multisets.
            # It never creates a second assist or alters the confirmed owner.
            verified = (kill["actor_net_guid"] if kill and
                        all(issue == "assister_order" for issue in checks) else None)
            earlier = prior.get((dealer, number))
            dead = None
            if dealer and number is not None:
                dead = bool(earlier is not None and not any(
                    earlier < j < i and who == dealer for j, who in reader.revives))
            prior[victim, number] = i
            health = [s for s in p.get("LifeChangeEvents", ()) if
                      reader.roster.registry.get(s["ChangedComponent"]) == ("HealthDamageSection", pawn)]
            fatal_health = (len(health) == 1 and health[0]["LifeResult"] == 0
                            and health[0]["bAliveAfterChange"] is False)
            yield Fatal(
                i, hit["time_ms"], event and event["event_row_ordinal"], event and event["time1"],
                number, victim, pawn, origin, state, source, dealer, p.get("KillCreditPlayerState"),
                side, cause, strict["status"] if strict else "ineligible",
                by_victim["status"] if by_victim else "ineligible",
                kill and kill["physical_parent_row_ordinal"], kill and kill["element_index"],
                kill and kill["actor_net_guid"], tuple(checks), paired, verified, cause != "blast",
                tuple(self.assistant(hit, link, number, a, verified) for a in link["assists"]),
                reader.notifications[notification].source.kind if notification is not None else None,
                dead, victim_owner, dealer_owner, kill and kill["time_ms"], fatal_health,
                hit["last_row_ordinal"], reader.characters.get(i), hit["packet_id"], proof, alarm, notification)


_MARKERS = {
    ("Default__Buff_Assist_Heal_C", "/Game/Buffs/AssistBuffs/Buff_Assist_Heal"): "heal",
    ("Default__Buff_Assist_Resurrection_C", "/Game/Buffs/AssistBuffs/Buff_Assist_Resurrection"): "resurrection",
}


def _marker(registry, life):
    name, parent = registry.get(life.definition, (None, None))
    package, outer = registry.get(parent, (None, None))
    if (life.definition & 1 and parent and parent & 1 and outer is None and name == life.definition_path):
        return _MARKERS.get((name, package))
    return None


def _markers(deaths, effects, roster):
    for death, hit in enumerate(deaths):
        if not hit.assists or not hit.dealer:
            continue
        at = dict(time_ms=hit.time_ms, packet_id=hit.packet_id)
        target = Body.read(roster.current_body(hit.dealer, at, hit.hit_row))
        if not target:
            continue
        for index, c in effects.latest_before(target.pawn, hit.hit_row):
            life = effects.lifetimes[c.lifetime]
            kind = _marker(roster.registry, life)
            if not kind or not c.source or c.at.time_ms > hit.time_ms or c.at.packet_id > hit.packet_id:
                continue
            source = Body.read(roster.body(c.source, c.at.clock(), c.at.row))
            recipient = Body.read(roster.body(c.at.actor, c.at.clock(), c.at.row))
            if not source or recipient != target:
                continue
            associated = None
            if c.associated and not c.associated & 1:
                actor = roster.actors.at(c.associated, c.at.clock())
                if actor:
                    associated = Associated(c.associated, actor["physical_row_ordinal"], actor["class_path"])
            for assist, entry in enumerate(hit.assists):
                if source.player == entry.player:
                    yield Marker(death, assist, hit.hit_row, c.lifetime, index, c.at, kind, source, recipient,
                                 associated, associated.agrees(entry) if associated else None)


def build(directory: Path | str, *, with_effects=False) -> Evidence:
    """Project main-stream credit from the same checked inputs as extract_combat.

    Report type, onset lag, source pawn, controller references and sightings
    remain independent. A candidate can be exposed even if its proof failed.
    Select with_effects to corroborate heal and resurrection markers. Their
    lifetime and change indices refer to extract_effect_phases.effect_changes.
    """
    directory = Path(directory)
    reader = _Pass(combat_stream.roster(directory))
    reader.scan(directory)
    starts, native = _native(reader, directory)
    claims = _Claims(reader, starts)
    deaths = tuple(claims.records(native))
    falls = tuple(combat_falls.collect(deaths, claims.hits, reader.pairs.interactions, starts))
    counters = reader.counts.copy()
    counters.update({"invalid_" + name: n for name, n in reader.failures.items()})
    counters.update({"alarms": len(reader.alarms), "invalid_reports": len(reader.pairs.broken),
                     "strict": sum(d["killdata_join"]["status"] == "matched" for d in native.values()),
                     "victim": sum(d["victim_time_join"]["status"] == "matched" for d in native.values()),
                     "verified": sum(d.verified_owner is not None for d in deaths)})
    scope = ("partial" if reader.failures or reader.pairs.broken else
             "observed" if deaths or reader.alarms else "unobserved")
    markers = None
    if with_effects:
        from extract_effect_phases import effect_changes
        effects = effect_changes(directory, roster=reader.roster)
        markers = Markers(tuple(_markers(deaths, effects, reader.roster)))
    return Evidence(scope, deaths, tuple(reader.alarms), dict(counters), tuple(reader.pairs.interactions),
                    tuple(reader.notifications), markers, falls)
