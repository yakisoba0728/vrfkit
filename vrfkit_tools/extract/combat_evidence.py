"""Typed, mutually unique claims on body damage and strictly earlier alarm packets."""
from __future__ import annotations

from collections import Counter, defaultdict
from dataclasses import dataclass
from pathlib import Path
from typing import NamedTuple

from ..parquet import Export, combat_links, death_events, life_stream, tactical_signals as signals
from ..parquet.gameplay_effects import effect_changes
from ..parquet.movement_evidence import Position
from ..parquet.possession import Control, Source
from ..parquet.reader import FieldScan
from ..parquet.roster import Body, Roster
from ..wire import WireError
from .combat import Combat


class PriorDamage(NamedTuple):
    row: int
    dealt: float
    taken: float


@dataclass(frozen=True, slots=True)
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
        return any(entry.dealt > 0 and entry.taken > 0 for entry in self.prior_hits)

    @property
    def consensus_type(self):
        return self.rpc_type if self.rpc_type == self.report_type else None


@dataclass(frozen=True, slots=True)
class Spotting:
    first_row: int
    last_row: int
    time_ms: int
    packet_id: int
    caller: int
    sightings: tuple[tuple[int, tuple[float, ...]], ...] | None
    caller_body: Body | None
    target_bodies: tuple[Body | None, ...] | None
    target_rows: tuple[tuple[int, int], ...] | None


@dataclass(frozen=True, slots=True)
class Notification:
    first_row: int
    last_row: int
    time_ms: int
    packet_id: int
    victim_pawn: int
    victim_body: Body | None
    multikill_level: int | None
    source: Source


@dataclass(frozen=True, slots=True)
class Interaction:
    parent_row: int
    time_ms: int
    packet_id: int
    reporter: int
    participant: int
    round_number: int
    slot: tuple[int, ...]
    dealt: dict | None
    received: dict | None
    assist: dict | None
    regions: tuple[dict, ...]


@dataclass(frozen=True, slots=True)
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
    kill_ms: int | None
    fatal_health: bool
    last_hit_row: int
    character_row: int | None
    packet_id: int
    source_proof: Source
    alarm: int | None
    notification: int | None

    @property
    def opposed_credit(self):
        return None if self.side == "unknown" else self.side == "opposed"


@dataclass(frozen=True, slots=True)
class Evidence:
    coverage: str
    deaths: tuple[Fatal, ...]
    sightings: tuple[Spotting, ...]
    counts: dict[str, int]
    interactions: tuple[Interaction, ...]
    notifications: tuple[Notification, ...]
    assist_markers: Markers | None = None

    def assist_evidence(self, death, index):
        if 0 <= death < len(self.deaths) and 0 <= index < len(self.deaths[death].assists):
            return self.deaths[death].assists[index]
        return None

    def confirmed_alarms(self):
        for death in self.deaths:
            if death.alarm is not None:
                yield death, self.sightings[death.alarm]

    def confirmed_notifications(self):
        for death in self.deaths:
            if death.notification is not None:
                yield death, self.notifications[death.notification]

    def for_round(self, number):
        return (d for d in self.deaths if d.round_number == number)

    def for_player(self, state):
        return (d for d in self.deaths if state and (state in (d.dealer, d.victim)
                                                    or any(a.player == state for a in d.assists)))

    def credited_to(self, state):
        return (d for d in self.deaths if state and d.verified_owner == state)

    def interactions_for(self, reporter, participant):
        return (r for r in self.interactions if r.reporter == reporter and r.participant == participant)

    def conflicts(self):
        return (d for d in self.deaths if d.checks or any(a.report_status in ("ambiguous", "conflict") for a in d.assists))


class Alarms:
    def __init__(self, selected, roster):
        self.control = Control(roster)
        self.sightings, self.notifications = [], []
        self.alarms, self.kills = defaultdict(list), defaultdict(list)
        self.invalid = 0
        rows = []
        for i, row in selected:
            if (row["field_name"] or "").partition(".")[0] in (signals.ALARM, signals.KILL):
                rows.append((i, row))
            else:
                self.control.observe(i, row)
        for run in signals.calls(rows):
            try:
                self._read(roster, signals.decode(roster, run))
            except WireError:
                self.invalid += 1

    def _read(self, roster, row):
        first, last, ms, packet = (row[k] for k in ("first_row_ordinal", "last_row_ordinal", "time_ms", "packet_id"))

        def body(pawn):
            return roster.link(pawn, row, first)

        if row["name"] == signals.ALARM:
            caller = row["caller_net_guid"]
            self.alarms[ms, caller].append(len(self.sightings))
            seen = row["sightings"]
            positions = bodies = witnesses = None
            if seen is not None:
                positions = tuple((s["character_net_guid"], tuple(s["position"])) for s in seen)
                bodies = tuple(body(pawn) for pawn, _ in positions)
                witnesses = tuple((s["character_row_ordinal"], s["position_row_ordinal"]) for s in seen)
            self.sightings.append(Spotting(first, last, ms, packet, caller, positions, body(caller), bodies, witnesses))
        else:
            target = row["killed_net_guid"]
            self.kills[ms, target].append(len(self.notifications))
            proof = self.control.source(row["killer_net_guid"], row)
            self.notifications.append(Notification(first, last, ms, packet, target, body(target), row["multikill_level"], proof))

    def match(self, hit, claim_counts):
        key = hit["time_ms"], hit["actor_net_guid"]
        alarm = notification = None
        if claim_counts[key] != 1:
            return alarm, notification
        body = hit["victim"]

        def earlier(signal, caller):
            return (caller and caller.record() == body and signal.last_row < hit["first_row_ordinal"]
                    and signal.packet_id < hit["packet_id"] and signal.time_ms == hit["time_ms"])

        options = self.alarms.get(key, ())
        if len(options) == 1:
            seen = self.sightings[options[0]]
            if earlier(seen, seen.caller_body) and (seen.sightings is None or 1 <= len(seen.sightings) <= 5):
                alarm = options[0]
        options = self.kills.get(key, ())
        if len(options) == 1:
            call = self.notifications[options[0]]
            dealer = hit["parameters"]["DamagerPlayerState"]
            if (dealer and earlier(call, call.victim_body) and call.source.player == dealer
                    and self.control.source(call.source.pawn, hit) == call.source):
                notification = options[0]
        return alarm, notification


class Reports:
    def __init__(self, records):
        self.interactions = []
        self.broken = []
        self.flags, self.assists = defaultdict(list), defaultdict(list)
        self.parents, self.orders = defaultdict(list), defaultdict(list)
        for row in records:
            source = row.get("reporter")
            i = row["last_row_ordinal"]
            if not source:
                self.broken.append(i)
                continue
            who = source["player_state_net_guid"]
            self.parents[who].append(i)
            for view in row["views"]:
                number = view["round_number"]
                if number is None or view["round_num"] != number:
                    self.broken.append(i)
                    continue
                for item in view["interactions"]:
                    if item["participant"]:
                        peer = item["participant"]["player_state_net_guid"]
                        slot = (row["actor_net_guid"], row["object_net_guid"], view["round_index"], view["report_index"],
                                item["interaction_index"], item["participant_row_ordinal"])
                        entry = Interaction(i, row["time_ms"], row["packet_id"], who, peer, number, slot,
                                            item["dealt"], item["received"], item["assist"], tuple(item["regions"]))
                        self._add(entry)

    def _add(self, entry):
        index = entry.reporter, entry.participant, entry.round_number
        self.interactions.append(entry)
        self.orders[index].append(entry)
        for direction in ("dealt", "received"):
            summary = getattr(entry, direction)
            if summary and summary["kill_change"]:
                self.flags[entry.time_ms, *index, direction].append(entry)
        assist = entry.assist
        if assist and assist["adjacent_writes"] and assist["type"] and assist["killer_player_state_net_guid"]:
            self.assists[*index, assist["killer_player_state_net_guid"]].append(entry)

    def paired(self, row, a, b, number):
        for side, first, other in (("dealt", a, b), ("received", b, a)):
            records = self.flags.get((row["time_ms"], first, other, number, side), ())
            if (len(records) != 1 or records[0].parent_row <= row["last_row_ordinal"]
                    or records[0].packet_id <= row["packet_id"] or getattr(records[0], side)["basis"] != "flag_only"):
                return False
        return True


def _cause(registry, data):
    guid = data["DamageType"]
    if combat_links.bomb(registry, guid):
        return "blast"
    label, group = registry.get(guid, (None, None))
    if not (guid & 1 and group and group & 1 and label == "DmgType_FallDamage_C"
            and registry.get(group) == ("/Game/DamageTypesShared/DmgType_FallDamage", None)):
        return "other"
    causer = data["DamageCauser"]
    if not causer:
        return "fall_null"
    path, level = registry.get(causer, ("", None))
    place, world = registry.get(level, (None, None))
    name, package = registry.get(world, (None, None))
    root, outer = registry.get(package, ("", None))
    if ((path or "").startswith("BP_PlayerKillVolume_InfinityFallDamage") and place == "PersistentLevel"
            and name and (root or "").startswith("/Game/") and outer is None
            and all(x and x & 1 for x in (causer, level, world, package))):
        return "fall_volume"
    return "fall_other"


def _side(link, target):
    who, opposed = link["damager_player_state_net_guid"], link["damager_opposes_victim"]
    if not who:
        return "null"
    if opposed is None or opposed and who == target:
        return "unknown"
    return "opposed" if opposed else "self" if who == target else "friendly"


def _members(hit, link, kill, reverse, number):
    if kill is None:
        return ["missing_element"] if link["kill_data"] or link["damager_opposes_victim"] else []
    key = kill["physical_parent_row_ordinal"], kill["element_index"]
    issues = []
    if len(link["kill_data"]) != 1 or reverse[key] != 1:
        issues.append("ambiguous_claim")
    else:
        one, = link["kill_data"]
        if key != (one["parent_row_ordinal"], one["element_index"]):
            issues.append("different_element")
    if not kill["actor_net_guid"] or kill["actor_net_guid"] != link["damager_player_state_net_guid"]:
        issues.append("owner")
    m, p = kill["members"], hit["parameters"]
    if (hit["time_ms"] != kill["time_ms"] or link["credit_player_state_net_guid"] != kill["actor_net_guid"]
            or hit["victim"]["player_state_net_guid"] != m["victim_ref"] or m["round_number"] != number
            or p["DamageType"] != m["damage_type_ref"] or kill["packet_id"] <= hit["packet_id"]
            or key[0] <= hit["last_row_ordinal"]):
        issues.append("coordinates")
    if m["damage_taken"] != p["DamageTaken"] or m["damage_region"] != p["RegionalDamage"]:
        issues.append("damage")
    listed = [item["ref"] for item in m["assisting_players"] or ()]
    reported = [entry["Assister"] for entry in link["assists"]]
    if listed != reported:
        issues.append("assister_order" if Counter(listed) == Counter(reported) else "assister_membership")
    return issues


class Claims:
    def __init__(self, source, combat, alarms, mappings, life):
        self.combat, self.roster = combat, combat.roster
        self.alarms = Alarms(alarms, self.roster)
        self.reports = Reports(combat.streams["reports"])
        identity = death_events.ActorIdentityIndex.read(source, mappings=mappings)
        self.rounds, events, _ = death_events.death_events(source, identity)
        self.events = {event["event_row_ordinal"]: event for event in events}
        self.strict, self.victim = self._matches(events, True), self._matches(events, False)
        self.hit_by_row = {hit["first_row_ordinal"]: hit for hit in combat.hits}
        self.fatal = [h for h in combat.hits if combat_links.eligible(h)]
        self.lethals = Counter((h["time_ms"], h["actor_net_guid"]) for h in self.fatal)
        self.assists, self.reverse = Counter(), Counter()
        self.by_round, self.victims = Counter(), Counter()
        self.prior = {}
        self.transitions = []
        for call in life:
            player = (call.get("target") or {}).get("player_state_net_guid")
            # Every transition limits delayed evidence. Only a verified return clears a prior death.
            revived = (player is not None and call["status"] == "decoded"
                       and call["function"] in (life_stream.RESET, life_stream.RAISE))
            self.transitions.append((call["first_row_ordinal"], player, revived))
        for hit in self.fatal:
            row = combat.by_hit[hit["first_row_ordinal"]]
            number = self.number(hit["time_ms"])
            self.victims[row["victim"]["player_state_net_guid"], number] += 1
            self.reverse.update((k["parent_row_ordinal"], k["element_index"]) for k in row["kill_data"])
            for item in row["assists"]:
                key = self._assist_key(item, row, number)
                self.assists[hit["time_ms"], key] += 1
                self.by_round[key] += 1

    def _matches(self, events, strict):
        pairs, _, reverse = death_events.match_deaths(events, self.combat.complete, require_instigator=strict)
        mapping = {j: i for i, j in pairs}
        name = "strict" if strict else "victim"
        for j, event in enumerate(events):
            event[name] = "matched" if j in mapping else "ambiguous" if j in reverse else "no_candidate"
            if not strict and j in mapping:
                event["kill"] = self.combat.complete[mapping[j]]
        return len(mapping)

    def number(self, ms):
        return death_events.resolve_round([r for r in self.rounds if type(r["time1"]) is int], ms)["round_number"]

    @staticmethod
    def _assist_key(item, link, number):
        return (item["Assister"], link["victim"]["player_state_net_guid"], number, link["credit_player_state_net_guid"])

    def _delayed(self, hit, key, options):
        if not key[3] or len(options) != 1 or self.by_round[key] != 1 or self.victims[key[1:3]] != 1:
            return {}
        later, = options
        start, end = hit["last_row_ordinal"], later.parent_row
        history = self.reports.orders[key[:3]]
        previous = next((r for r in reversed(history) if r.parent_row < start), None)
        following = next((n for n in self.reports.parents[key[0]] if n > start), None)
        if (not previous or previous.slot != later.slot or following != end
                or any(previous.parent_row < n <= end for n in self.reports.broken)
                or later.time_ms <= hit["time_ms"] or later.packet_id <= hit["packet_id"]
                or self.number(later.time_ms) != key[2]):
            return {}
        players = {key[0], key[1], key[3]}
        for i, other in self.hit_by_row.items():
            if start < i < end and other["victim"] and (other["victim"]["player_state_net_guid"] in players
                                                       or other["parameters"]["DamagerPlayerState"] in players):
                return {}
        if any(start < i < end and (who is None or who in players) for i, who, _ in self.transitions):
            return {}
        return dict(delayed_ms=later.time_ms - hit["time_ms"], delayed_row=end, delayed_type=later.assist["type"])

    def assistant(self, hit, link, member, number, verified):
        key = self._assist_key(member, link, number)
        options = self.reports.assists.get(key, ())
        now = [r for r in options if r.time_ms == hit["time_ms"]]
        fields, status = {}, "missing"
        if now:
            if (len(now) == 1 and self.assists[hit["time_ms"], key] == 1
                    and now[0].parent_row > hit["last_row_ordinal"] and now[0].packet_id > hit["packet_id"]):
                code = now[0].assist["type"]
                fields.update(report_type=code, report_row=now[0].parent_row)
                status = "agrees" if code == member["AssistType"] else "conflict"
            else:
                status = "ambiguous"
        elif verified and member["opposes_victim"]:
            fields = self._delayed(hit, key, options)
        prior = []
        for i in member["prior_damage_row_ordinals"]:
            before = self.hit_by_row.get(i)
            if (before and before["last_row_ordinal"] < hit["first_row_ordinal"]
                    and before["time_ms"] <= hit["time_ms"] and before["packet_id"] <= hit["packet_id"]):
                params = before["parameters"]
                prior.append(PriorDamage(i, params["DamageDealt"], params["DamageTaken"]))
        return Assist(key[0], member["AssistType"], member.get("tag_name"), member["opposes_victim"], status,
                      rpc_tag_index=member.get("AssistTag"), instance=member.get("AssistingEquippable"),
                      equipment_class=member.get("AssistingEquippableClass"), equipment_path=member.get("equippable_path"),
                      equipment_package=member.get("equippable_package"), prior_hits=tuple(prior), **fields)

    def record(self, hit):
        i, ms, pawn = hit["first_row_ordinal"], hit["time_ms"], hit["actor_net_guid"]
        link, params = self.combat.by_hit[i], hit["parameters"]
        number, victim = self.number(ms), hit["victim"]["player_state_net_guid"]
        dealer, origin = params["DamagerPlayerState"], params["EventInstigatorPawn"]
        event = None
        if link["death_event_status"] == "unique":
            event = self.events.get(link["death_events"][0]["event_row_ordinal"])
        kill = event and event.get("kill")
        issues = _members(hit, link, kill, self.reverse, number)
        if (not event or event["payload_issue"] or event["victim_identity"]["player_state_ref"] != victim
                or event["round_identity"]["round_number"] != number or number is None
                or event["word1"] != pawn or event["word0"] != origin):
            issues.append("native")
        if link["credit_matches_damager"] is False:
            issues.append("credit")
        side = _side(link, victim)
        if side == "unknown" or kill and side != "opposed":
            issues.append("opposition")
        control = self.alarms.control
        proof = control.source(origin, hit)
        receiver = control.controller(victim, hit)
        owner = control.controller(dealer, hit) if dealer else None
        paired = self.reports.paired(hit, dealer, victim, number)
        cause = _cause(self.roster.registry, params)
        if proof.kind == "unresolved" or not origin and dealer:
            issues.append("source")
        elif origin and proof.player != dealer:
            fall = (cause in ("fall_volume", "fall_null") and "DamagedComponent" not in params
                    and proof.kind == "body" and origin == pawn == params["Character"] and proof.player == victim
                    and event and event["killer_identity"]["player_state_ref"] == victim
                    and owner and owner != receiver and receiver == params["EventInstigator"]
                    and (side == "friendly" or side == "opposed" and paired))
            if not fall:
                issues.append("fall")
        verified = kill["actor_net_guid"] if kill and not (set(issues) - {"assister_order"}) else None
        alarm, note = self.alarms.match(hit, self.lethals)
        previous = self.prior.get((dealer, number))
        dead = None
        if dealer and number is not None:
            dead = previous is not None and not any(previous < n < i and who == dealer and revive
                                                    for n, who, revive in self.transitions)
        self.prior[victim, number] = i
        health = [r for r in params.get("LifeChangeEvents", ()) if
                  self.roster.registry.get(r["ChangedComponent"]) == ("HealthDamageSection", pawn)]
        fatal = len(health) == 1 and health[0]["LifeResult"] == 0 and health[0]["bAliveAfterChange"] is False
        characters = [r["physical_row_ordinal"] for r in hit["windows"] if r["name"] == "Character"]
        return Fatal(
            hit_row=i, time_ms=ms, event_row=event and event["event_row_ordinal"], event_ms=event and event["time1"],
            round_number=number, victim=victim, pawn=pawn, instigator_pawn=origin, instigator_state=proof.player,
            source=proof.kind, dealer=dealer, explicit_credit=params.get("KillCreditPlayerState"), side=side, cause=cause,
            strict=event["strict"] if event else "ineligible", victim_join=event["victim"] if event else "ineligible",
            kill_parent=kill and kill["physical_parent_row_ordinal"], kill_element=kill and kill["element_index"],
            owner=kill and kill["actor_net_guid"], checks=tuple(issues), pair_flags=paired, verified_owner=verified,
            death_credit=cause != "blast", assists=tuple(self.assistant(hit, link, a, number, verified) for a in link["assists"]),
            notification_source=self.alarms.notifications[note].source.kind if note is not None else None,
            dealer_died_earlier=dead, victim_controller=receiver, dealer_controller=owner, kill_ms=kill and kill["time_ms"],
            fatal_health=fatal, last_hit_row=hit["last_row_ordinal"], character_row=characters[0] if len(characters) == 1 else None,
            packet_id=hit["packet_id"], source_proof=proof, alarm=alarm, notification=note)


def build(root: Path, *, with_effects=False) -> Evidence:
    source = Export.open(root)
    roster = Roster.read(source)
    scan = FieldScan(source)
    alarms = scan.defer(["PlayerState", "Owner", "Instigator"], prefixes=[signals.ALARM, signals.KILL])
    mappings = scan.defer(["PlayerState"], columns=death_events.MAPPING_COLUMNS)
    life = life_stream.observed(source, roster, scan=scan)
    reader = Combat(roster, check_round=True, window_names={"Character"}).read(source, scan=scan)
    claims = Claims(source, reader, alarms, mappings, life)
    deaths = tuple(claims.record(hit) for hit in claims.fatal)
    calls = claims.alarms
    failures = {name: sum(item.get("status", "decoded") != "decoded" for item in rows)
                for name, rows in reader.streams.items()}
    failures["signals"] = calls.invalid
    counts = dict(reader.counts)
    counts.update({"invalid_" + name: count for name, count in failures.items() if count})
    counts.update(alarms=len(calls.sightings), invalid_reports=len(claims.reports.broken),
                  verified=sum(d.verified_owner is not None for d in deaths), strict=claims.strict, victim=claims.victim)
    coverage = ("partial" if any(failures.values()) or claims.reports.broken else
                "observed" if deaths or calls.sightings else "unobserved")
    markers = None
    if with_effects:
        markers = Markers(tuple(_markers(reader.roster, deaths, effect_changes(source, roster=reader.roster))))
    return Evidence(coverage, deaths, tuple(calls.sightings), counts, tuple(claims.reports.interactions),
                    tuple(calls.notifications), markers)


class Associated(NamedTuple):
    actor: int
    opening: int
    path: str

    def agrees(self, source):
        if source.instance:
            return self.actor == source.instance
        if source.equipment_class and source.equipment_package and source.equipment_path:
            package, _, cls = self.path.rpartition(".")
            if package and cls:
                return (package, cls) == (source.equipment_package, source.equipment_path)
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
    entries: tuple[Marker, ...]

    def for_assist(self, death, assist):
        return (v for v in self.entries if v.death == death and v.assist == assist)

    def for_player(self, state):
        return (v for v in self.entries if v.source.player == state)


def _markers(roster, deaths, effects):
    definitions = {(f"Default__Buff_Assist_{name}_C", f"/Game/Buffs/AssistBuffs/Buff_Assist_{name}"): name.lower()
                   for name in ("Heal", "Resurrection")}
    for number, fatal in enumerate(deaths):
        if not fatal.dealer or not fatal.assists:
            continue
        at = dict(time_ms=fatal.time_ms, packet_id=fatal.packet_id)
        target = roster.current_body(fatal.dealer, at, fatal.hit_row)
        if not target:
            continue
        for index, entry in effects.latest_before(target["character_net_guid"], fatal.hit_row):
            life = effects.lifetimes[entry.lifetime]
            name, parent = roster.registry.get(life.definition, (None, None))
            package, outer = roster.registry.get(parent, (None, None))
            kind = definitions.get((name, package))
            if (kind is None or not (life.definition & 1 and parent and parent & 1) or outer is not None
                    or name != life.definition_path or not entry.source or entry.at.time_ms > fatal.time_ms
                    or entry.at.packet_id > fatal.packet_id):
                continue
            recipient = roster.link(entry.at.actor, entry.at.clock(), entry.at.row)
            source = roster.link(entry.source, entry.at.clock(), entry.at.row)
            if not source or not recipient or recipient.record() != target:
                continue
            associated = None
            if entry.associated and not entry.associated & 1:
                opened = roster.actors.at(entry.associated, entry.at.clock())
                if opened:
                    associated = Associated(entry.associated, opened["physical_row_ordinal"], opened["class_path"])
            for i, assist in enumerate(fatal.assists):
                if assist.player == source.player:
                    yield Marker(number, i, fatal.hit_row, entry.lifetime, index, entry.at, kind,
                                 source, recipient, associated, associated.agrees(assist) if associated else None)
