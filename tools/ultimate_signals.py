"""Source-specific witnesses for the optional ultimate accounting view."""
from __future__ import annotations

from bisect import bisect_left
from collections import defaultdict
from dataclasses import dataclass
from typing import NamedTuple

import pyarrow as pa
import pyarrow.compute as pc

import ability_stream
from ability_history import History as CastHistory
from ability_updates import Decoder as CastDecoder
import combat_actors
import continuous_values as values
import controlled_pawns
from effect_links import actor_ref
import extract_ultimate_balance as balance
from inventory_slots import BUILDS, INVENTORY, SHIFTED, row_reference
import life_stream
from player_identity import PLAYER_STATE_GROUPS
from resource_respawns import DIRECT
import spike_calls as spike
import ultimate_orbs as orbs
import ultimate_rewards as rewards
from ultimate_rewards import Position
from wire_bits import (FIELDS, PendingTuples, WireError, check_typed_column, empty_payload, group_slots,
                       require_field_clock, same_coordinates, text_mask)

AFK = "/Script/ShooterGame.RoundBasedAFKDetectionComponent"
AFK_PERCENTAGE = ("/Game/GameModes/Components/Comp_AFKDetection_RoundPercentage"
                  ".Comp_AFKDetection_RoundPercentage_C")
PENALTY = "bIsPenalizedForBeingAway"
INFINITE = "bIsInfiniteAbilitiesEnabled"
INFINITE_BUILD = "++Ares-Core+release-13.01"
CLOVE = "/Game/Characters/Smonk/Smonk_PC.Smonk_PC_C"
POST_DEATH = "/Game/Characters/Smonk/Smonk_PostDeath_PC.Smonk_PostDeath_PC_C"
GEKKO = ("/Game/Characters/AggroBot/S0/Ability_X/Ability_Aggrobot_X_RollyExplosion"
         ".Ability_Aggrobot_X_RollyExplosion_C")
COOLDOWN = "/Game/Characters/AggroBot/S0/Ability_X/Comp_Aggrobot_X_Cooldown.Comp_Aggrobot_X_Cooldown_C"
CACHE = COOLDOWN + "_ClassNetCache"
TEMP, START = "HasTempCharge", "MulticastCooldownStart"
STATS = {"AggregateKills": "K", "AggregateDeaths": "D"}
OBJECTIVES = {"spikePlanted": "P", "spikeDefused": "F"}


@dataclass(frozen=True, slots=True)
class Action:
    """Native time and independent replication evidence, on their own clocks."""
    player: int
    role: str
    time_ms: int
    event: int | None
    witness_ms: int
    first_row: int
    last_row: int
    indirect: bool = False
    victim_pawn: int | None = None


class AbilityRule(NamedTuple):
    """A literal game-state flag, independent of any point grant."""
    at: Position
    enabled: bool

    def before(self, step):
        o = step.observation
        return self.at.before(Position(o.first_row, o.time_ms, o.packet_id, o.player))


class Marker(NamedTuple):
    player: int | None
    kind: str
    at: Position
    value: int | bool | None
    previous: int | None = None
    source: int | None = None


class Return(NamedTuple):
    player: int
    form: Position
    body: Position
    controller: int


class Life(NamedTuple):
    player: int
    at: Position
    last_row: int
    body: int
    caster: int | None


class Cast(NamedTuple):
    player: int
    round_number: int
    at: Position


def _value(roster, row, h, crc, name, column):
    if (roster.build not in BUILDS or not same_coordinates(row, row)
            or not row["actor_net_guid"] or row["actor_net_guid"] & 1 or not roster.actors.on_channel(row)
            or row["field_name"] != name or row["handle"] != h
            or row["compatible_checksum"] != (crc if column else None)
            or roster.declared.get(row["group_path"], {}).get(h) != (name, crc)):
        raise WireError("ultimate_signal")
    check_typed_column(row, column, "ultimate_column")


def combat_actions(combat):
    for hit in combat.deaths:
        if (hit.event_ms is None or hit.event_row is None or "native" in hit.checks
                or not 0 <= hit.time_ms - hit.event_ms <= 50):
            continue
        # A blast still has a native death marker even when it grants no scoreboard death.
        if (hit.last_hit_row is None or hit.character_row is None
                or not hit.hit_row <= hit.character_row <= hit.last_hit_row):
            continue
        yield Action(hit.victim, "D", hit.event_ms, hit.event_row, hit.time_ms, hit.hit_row, hit.last_hit_row,
                     victim_pawn=hit.pawn)
        if hit.verified_owner is not None and hit.kill_parent is not None and hit.kill_ms is not None:
            yield Action(hit.verified_owner, "K", hit.event_ms, hit.event_row, hit.kill_ms,
                         hit.kill_parent, hit.kill_parent)


def objective_actions(events, calls):
    """Reject collisions on either side before consulting identity."""
    for group, role in OBJECTIVES.items():
        native = [(i, e["time1"]) for i, e in enumerate(events)
                  if balance.event_candidate(e, group) and not balance.event_issue(e, group)]
        candidates = [c for c in calls if c[0] == role]
        for i, ms in native:
            matches = [c for c in candidates if 0 <= c[1].time_ms - ms <= 50]
            if len(matches) != 1:
                continue
            _, at, end, player, bot = matches[0]
            if player and sum(0 <= at.time_ms - t <= 50 for _, t in native) == 1:
                yield Action(player, role, ms, i, at.time_ms, at.row, end, bot)


def _selection(roster, lives):
    groups = pa.array([orbs.wire.USER, COOLDOWN, CACHE, ability_stream.GROUP])
    references = pa.array(sorted({*ability_stream.OWNERS, *ability_stream.FORMS,
                                  rewards.OEPI, GEKKO, spike.BOT}))
    game = group_slots(life_stream.CACHES, (*lives.handles, 9))
    stats = group_slots([combat_actors.SCORES], [2, 3])
    objective = group_slots([spike.CACHE], [2, 10])
    rule = group_slots([orbs.GAME[0]], [77])
    names = "^(?:bIsInfiniteAbilitiesEnabled$|TrackedRewards|PlayerInfo$|CurrentLossStreak$|LossStreakTeam$|RespawnNumber$|"
    names += "bIsPenalizedForBeingAway$|AggregateKills$|AggregateDeaths$|OrbPickedUpRPC|"
    names += "BombPlantedRPC|BombDefusedRPC|" + "|".join(life_stream.ROUTES) + ")"

    def mask(batch):
        keep = text_mask(batch, "group_path", pc.is_in, groups)
        target = pc.and_(text_mask(batch, "group_path", pc.equal, orbs.wire.USABLE),
                         text_mask(batch, "field_name", pc.match_substring_regex,
                                   "^(?:AuthUsingCharacters|HighestProgress$)"))
        links = pc.and_(text_mask(batch, "group_path", pc.is_in, references),
                        text_mask(batch, "field_name", pc.match_substring_regex,
                                  "^(?:Owner|Instigator|PlayerState|Controller|UniqueId)$"))
        if roster.build == INFINITE_BUILD:
            keep = pc.or_kleene(keep, rule(batch))
        for selection in (target, links, game(batch), stats(batch), objective(batch),
                          text_mask(batch, "field_name", pc.match_substring_regex, names)):
            keep = pc.or_kleene(keep, selection)
        return keep
    return mask


class Reader:
    """Read all adjuncts as a side selection on the ordinary balance scan."""

    def __init__(self, roster):
        self.roster = roster
        self.rewards = rewards.Reader(roster)
        self.orbs = orbs.Reader(roster)
        self.lives = life_stream.Stream(roster)
        self.skills = ability_stream.Stream(roster)
        self.markers, self.returns, self.refused = [], [], []
        self.ability_rules = []
        self._forms, self._controllers, self._last = {}, {}, {}
        self._links = defaultdict(list)
        self._calls = []
        self._spike = spike.Decoder(roster.build, roster.declared, roster.registry, roster.actors)

    def read(self, directory):
        extra = PendingTuples(_selection(self.roster, self.lives), FIELDS, limit_bytes=64 << 20)
        rows, writes = balance._read(directory, self.roster, collect=(extra,))
        self.orbs.observe(self._observe(extra.dict_rows(directory / "fields.parquet")))
        return rows, writes

    def _observe(self, rows):
        for i, row in rows:
            require_field_clock(i, row)
            group, key, h = row["group_path"], row["field_name"] or "", row["handle"]
            if (group in (orbs.wire.USABLE, orbs.wire.USER) or key.startswith(orbs.RPC)
                    or group in life_stream.CACHES and h == 9):
                yield i, row
            elif key.startswith(life_stream.ROUTES) or group in life_stream.CACHES and h in self.lives.handles:
                self.lives.rows.append((i, row))
            elif group == spike.CACHE or key.startswith((spike.DONE, spike.PLANT)):
                self._calls.append((i, row))
            elif group == ability_stream.GROUP:
                self.skills.casts.append((i, row))
            else:
                self.rewards.observe(i, row)
                if controlled_pawns.relevant(row):
                    self.skills.pawns.observe(i, row)
                try:
                    self._signal(Position.at(i, row), row, group, key)
                except WireError:
                    self.refused.append(i)
                    actor = row["actor_net_guid"]
                    self._last.pop((actor, key), None)
                    self._links[actor, key].append((Position.at(i, row), None))
                    if key == "Controller":
                        self._controllers.pop(actor, None)
                        self._forms.clear()

    def _signal(self, at, row, group, key):
        r, a, obj = self.roster, at.actor, row["object_net_guid"]
        if key == INFINITE or (r.build == INFINITE_BUILD and group == orbs.GAME[0] and row["handle"] == 77):
            _value(r, row, 77, 3590220532, INFINITE, "value_bool")
            if (r.build != INFINITE_BUILD or group != orbs.GAME[0] or obj is not None
                    or r.actors.on_channel(row)["class_path"] != group):
                raise WireError("ability_rule")
            self.ability_rules.append(AbilityRule(at, bool(values.small(row, 1, "value_bool"))))
        elif group == combat_actors.SCORES or key in STATS:
            if key not in STATS or not combat_actors.relevant(row):
                raise WireError("statistic_route")
            n = r._value(row)
            if n < 0:
                raise WireError("negative_statistic")
            self.markers.append(Marker(a, STATS[key], at, n, self._last.get((a, key))))
            self._last[a, key] = n
        elif key == "UniqueId" and group in PLAYER_STATE_GROUPS:
            r.observe(at.row, row)
        elif key in ("Instigator", "Owner") and group in (spike.BOT, GEKKO):
            opened = r.actors.on_channel(row)
            if not opened or opened["class_path"] != group:
                raise WireError("ability_reference")
            self._links[a, key].append((at, actor_ref(row, r.declared)))
        elif key == PENALTY:
            _value(r, row, 2, 3910849007, key, "value_bool")
            if (group not in (AFK, AFK_PERCENTAGE) or a not in r.states or not obj or obj & 1
                    or obj == a or obj in r.registry and r.registry[obj][1] != a):
                raise WireError("penalty_component")
            # A dynamic component can lack a registry entry. Check any declared outer.
            self.markers.append(Marker(a, "penalty", at, bool(values.small(row, 1, "value_bool")), source=obj))
        elif group in (CACHE, COOLDOWN) and (key in (TEMP, START) or
                row["handle"] == (2 if group == COOLDOWN else 0)):
            self._charge(at, row, group, key)
        elif key == "Controller" and group in (CLOVE, POST_DEATH):
            self._controller(at, row, group, obj)
        elif group == INVENTORY and key == "RespawnNumber":
            _value(r, row, 25 if r.build in SHIFTED else 24, 1835148649, key, "value_i64")
            if not obj or obj & 1 or r.registry.get(obj) != ("InventoryComponent", a):
                raise WireError("respawn_component")
            n = values.scalar(row, "<i", "value_i64")
            if n < 0:
                raise WireError("respawn_number")
            old, self._last[a, key] = self._last.get((a, key)), n
            if r.actors.on_channel(row)["class_path"] in DIRECT:
                body = r.body(a, row, at.row)
                if body:
                    self.markers.append(Marker(body["player_state_net_guid"], "respawn", at, n, old))

    def _prior(self, a, key, at, row):
        history = self._links.get((a, key), ())
        n = bisect_left(history, at.row, key=lambda item: item[0].row)
        if n and history[n - 1][0].before(at) and self.roster.actors.at(a, row):
            return history[n - 1][1]
        return None

    def _charge(self, at, row, group, key):
        r, a, obj = self.roster, at.actor, row["object_net_guid"]
        if (not obj or obj & 1 or r.registry.get(obj) != ("Comp_Aggrobot_X_Cooldown", a)
                or (r.actors.on_channel(row) or {}).get("class_path") != GEKKO):
            raise WireError("temporary_component")
        pawn = self._prior(a, "Instigator", at, row)
        body = r.body(pawn, row, at.row) if pawn and self._prior(a, "Owner", at, row) == pawn else None
        # A detached ability can send a real clear after both references
        # become null. Keep the marker while withholding the player link.
        if group == COOLDOWN:
            _value(r, row, 2, 4207021365, TEMP, "value_bool")
            value = bool(values.small(row, 1, "value_bool"))
        else:
            _value(r, row, 0, 1295824238, START, None)
            if not empty_payload(row):
                raise WireError("reclaim_width")
            value = None
        self.markers.append(Marker(body and body["player_state_net_guid"], key, at, value, source=pawn))

    def _controller(self, at, row, group, obj):
        r, a = self.roster, at.actor
        _value(r, row, 15, 1134544246, "Controller", "value_i64")
        controller = row_reference(row)
        if controller & 1 or obj is not None or r.actors.on_channel(row)["class_path"] != group:
            raise WireError("controller")
        prior, self._controllers[a] = self._controllers.get(a), controller
        if not controller:
            return
        if group == POST_DEATH:
            link = self.skills.pawns.resolve(a, row, at.row)
            if link and link["shared_owner_net_guid"] == controller:
                body = link["source_body"]
                self._forms[body["character_net_guid"]] = at, controller, body["player_state_net_guid"]
        else:
            form = self._forms.pop(a, None)
            body = r.body(a, row, at.row)
            if (form and body and prior == 0 and form[0].before(at) and form[1] == controller
                    and body["player_state_net_guid"] == form[2]):
                self.returns.append(Return(form[2], form[0], at, controller))

    def objectives(self, events):
        candidates = []
        for rows in spike.grouped(self._calls):
            i, row = rows[0]
            try:
                call = self._spike.decode(rows)
            except WireError:
                self.refused.append(i)
                continue
            if call.get("function") not in (spike.PLANT, spike.DONE):
                self.refused.append(i)
                continue
            at = Position.at(i, row)
            bot = call["character_class"] == spike.BOT
            pawn = call["character_net_guid"]
            if bot:
                pawn = self._prior(pawn, "Instigator", at, row)
            body = self.roster.body(pawn, row, i) if pawn else None
            candidates.append(("P" if call["function"] == spike.PLANT else "F", at, rows[-1][0],
                               body and body["player_state_net_guid"], bot))
        yield from objective_actions(events, candidates)

    def life(self):
        for call in self.lives.calls():
            if call["status"] != "decoded":
                self.refused.append(call["first_row_ordinal"])
                continue
            if call["function"] not in (life_stream.life.RESET, life_stream.life.RAISE):
                continue
            target, caster = call["target"], call.get("caster")
            at = Position.at(call["first_row_ordinal"], call)
            yield Life(target["player_state_net_guid"], at, call["last_row_ordinal"],
                       target["character_net_guid"], caster and caster["player_state_net_guid"])

    def casts(self):
        decoder, history = CastDecoder(self.roster), CastHistory()
        for rows in self.skills.updates():
            i, parent = rows[-1]
            try:
                frames = history.apply(parent, decoder.decode(rows))
            except WireError:
                self.refused.append(i)
                for _, row in rows:
                    history.reject(row)
                continue
            for frame in frames:
                if frame.previous is not None or frame.current[4].value != 9:
                    continue
                body, _ = self.skills.owner(parent, i)
                player = frame.current[3].value
                if body and player and player["player_state_net_guid"] == body["player_state_net_guid"]:
                    yield Cast(body["player_state_net_guid"], frame.current[5].value, Position.at(i, parent))
