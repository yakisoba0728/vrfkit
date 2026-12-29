"""Audit observed exports or compare independent candidate mode traces.

A successful candidate check prepares evidence for manual review. It cannot
install a build profile, infer a queue or enable any gameplay decoder.
"""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass, field
import json
from pathlib import Path
import re
import sys

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest, strict_json_loads
from continuous_effects import parameters, signature
from continuous_values import small, transform
from domain_lifetimes import LIFETIME_COLUMNS
from export_scan import RELEASE_PREFIX, SAMPLED_29, is_u32, release_builds
from inventory_slots import INVENTORY as INVENTORY_PATH, row_reference
import life_calls
from match_results import COMPLETION
from movement_evidence import Actors
import phase_clocks
from reflection_methods import method_bindings
from reflection_schema import owned, rows as reflection_rows
from replication_schema import (Declarations, main_declarations, population_table, read_declarations,
                                snapshot_index)
from resource_respawns import BodySignals, DIRECT, LIFE
import team_state
from wire_bits import (CP_FIELDS, FIELDS, InputError, WireError, check_typed_column, checkpoint_labels,
                       column_records, column_rows, exact_ref, iter_selected, projected_file,
                       same_coordinates, text_mask)


KNOWN = ("Bomb", "Swiftplay")
CANDIDATES = ("Team Deathmatch", "Deathmatch", "Skirmish", "Escalation", "Custom")
MODE = ("GameModeClass", 3576505449)
STATE = dict(zip(KNOWN, team_state.GAME, strict=True))
PACKAGE = {
    "Bomb": "/Game/GameModes/Bomb/BombGameMode",
    "Swiftplay": "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_GameMode",
}
# Only witnessed build and GameState combinations, including the regional branch.
OBSERVED = {
    "Bomb": SAMPLED_29 - release_builds("13.09"),
    "Swiftplay": release_builds("11.06 13.01 13.02 13.04 13.05 13.09 13.10 13.11 china-13.11"),
}
# Main manifests expose sparse declarations but no group length. The checkpoint
# table exposes both. Never copy a length or a declaration into a different stream.
STATE_SLOTS = {
    build: size
    for size, labels in (
        (156, "11.06"), (158, "11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.03 12.04 12.05"),
        (161, "12.06 12.07 12.08 13.00 13.01"), (164, "12.09 12.10 12.11"),
        (149, "13.02"), (150, "13.04"), (154, "13.05 13.06"), (135, "13.08"),
        (142, "13.09 13.10 13.11 china-13.11"),
    )
    for build in release_builds(labels)
}
SCORE = "/Script/ShooterGame.PlayerScoreComponent"
MANAGER = "/Game/GameModes/Bomb/BombModifierManager.BombModifierManager_C"
MODIFIER_HEADS = {
    "ClientNotifyValueChanged.CallingPlayer": "modifier_change_heads",
    "ClientNotifyValueChanged._h0": "modifier_change_heads",
    "ClientNotifyTriggered.CallingPlayer": "modifier_trigger_heads",
}
MODIFIER_PATHS = frozenset(
    path for name, receiver, _handle, _crc, _slots, _owner, group, *_ in reflection_rows("methods")
    if name + ".CallingPlayer" in MODIFIER_HEADS for path in (receiver, group)
)
PATHS = (*team_state.GAME, team_state.BASE, SCORE, *(s + phase_clocks.CNC for s in team_state.GAME),
         phase_clocks.STATE + "MulticastSetPhase", INVENTORY_PATH, life_calls.ARGS[life_calls.RESET],
         *MODIFIER_PATHS)
TABLES = ("actors", "net_guids", "fields", "export_groups", "export_fields")
INVENTORY = {
    "PlayerArray": "roster_writes", "RespawnNumber": "respawn_writes",
    "Score": "player_score_writes",
}
SELECT = pa.array([*INVENTORY, *MODIFIER_HEADS, "GameModeClass", "TeamComponents", "Wins", "Points",
                   "CompletionState", phase_clocks.PROPERTY, phase_clocks.SET,
                   "ClientResetRound", "bIsMatchTimerPaused"])
CHARACTERS = pa.array(sorted(DIRECT))


class Refusal(ValueError):
    """A fixed diagnostic. Never propagate input strings, paths or object identifiers."""

    def __init__(self, reason, codes=()):
        self.reason = reason
        self.codes = tuple(sorted(set(codes)))
        super().__init__(reason)


def _require(condition, reason):
    if not condition:
        raise Refusal(reason)


def require_profile(mode, build):
    """Return the two expected class paths for an observed positive control only."""
    _require(type(mode) is str and mode in OBSERVED and type(build) is str and build in OBSERVED[mode],
             "unverified_profile")
    return STATE[mode], PACKAGE[mode]


def _target(registry, guid):
    """Resolve the exact class leaf and root package in this one object registry."""
    _require(is_u32(guid) and guid > 1 and guid & 1, "reference")
    name, outer = registry.get(guid, (None, None))
    _require(is_u32(outer) and outer > 1 and outer & 1 and outer != guid, "reference")
    path, parent = registry.get(outer, (None, None))
    _require(type(path) is str and path.startswith("/Game/") and parent is None
             and name == path.rsplit("/", 1)[1] + "_C", "target")
    return path


def _selected(batch):
    # Also select renamed rows and declarations at the observed slot.
    named = text_mask(batch, "field_name", pc.is_in, SELECT)
    crc = pc.equal(batch.column("compatible_checksum"), MODE[1])
    slot = pc.and_kleene(pc.equal(batch.column("handle"), 14),
                         text_mask(batch, "group_path", pc.is_in, pa.array(team_state.GAME)))
    reset = text_mask(batch, "field_name", pc.starts_with, life_calls.RESET)
    return pc.or_kleene(pc.or_kleene(named, reset), pc.or_kleene(crc, slot))


def _registries(export, saved, labels, scopes):
    table = population_table(export, "net_guids", ["net_guid", "path", "outer_net_guid"], saved, labels)
    registries = defaultdict(dict)
    for row in column_rows(table):
        guid, path, outer = row[-3:]
        index = row[0] if saved else None
        _require(index in scopes and guid not in registries[index], "registry")
        registries[index][guid] = path, outer
    _require(registries.keys() == scopes, "registry")
    return registries


def _histories(export, saved, labels, scopes):
    prefix = "checkpoint_" if saved else ""
    columns = [*(["checkpoint_index", "checkpoint_id"] if saved else []), *LIFETIME_COLUMNS]
    with projected_file(export / f"{prefix}actors.parquet", columns, text_columns=("event", "class_path")) as f:
        table = f.read(columns=columns, use_threads=False)
    if saved:
        checkpoint_labels(table, labels)
    # Keep every close, dormant row and reopen for candidate actor numbers,
    # including rows with a null class and reopens under another class.
    state = text_mask(table, "class_path", pc.ends_with, "GameState_C")
    team = text_mask(table, "class_path", pc.is_in, pa.array([team_state.BASE, MANAGER]))
    body = text_mask(table, "class_path", pc.is_in, CHARACTERS)
    relevant = pc.or_kleene(pc.or_kleene(state, team), body)
    guids = pc.unique(table["actor_net_guid"].filter(relevant)).drop_null()
    mask = pc.is_in(table["actor_net_guid"], guids)
    selected = table.filter(mask)
    actors = defaultdict(Actors)
    for i, row in zip(pc.indices_nonzero(mask).to_pylist(), column_records(selected), strict=True):
        index = snapshot_index(row, labels) if saved else None
        _require(index in scopes, "scope")
        actors[index].add(i, row)
    _require(actors.keys() == scopes, "actor")
    return actors


def _state_mode(actors, declarations, build, saved):
    candidates = [(guid, a["class_path"]) for guid, a in actors.opens.items()
                  if (a["class_path"] or "").endswith("GameState_C")]
    _require(len(candidates) == 1, "ambiguous_state")
    guid, path = candidates[0]
    _require(guid not in actors.conflicts and path in team_state.GAME, "state")
    mode = KNOWN[team_state.GAME.index(path)]
    require_profile(mode, build)
    _require(sum(k in declarations.members for k in team_state.GAME) == 1, "declaration")
    members = declarations.members.get(path, {})
    _require(members.get(14) == MODE and
             sum(n == MODE[0] or c == MODE[1] for n, c in members.values()) == 1, "declaration")
    if saved:
        _require(declarations.slots.get(path) == STATE_SLOTS[build], "state_shape")
    return guid, mode


@dataclass
class _Stream:
    build: str
    saved: bool
    actors: Actors
    registry: dict
    declarations: Declarations
    counts: Counter = field(default_factory=Counter)
    scores: dict = field(default_factory=dict)
    phase: int | None = None
    last: tuple = (-1, -1)

    def __post_init__(self):
        self.guid, self.mode = _state_mode(self.actors, self.declarations, self.build, self.saved)
        self.declared = self.declarations.members
        self.teams = team_state.Decoder(self.build, self.declared, self.registry, self.actors)
        self.phases = phase_clocks.Decoder(self)
        self.bodies = BodySignals(self)
        self.reset = []
        self.resets = Counter()
        self.increments = Counter()
        self.life_writes = Counter()
        self.initial_lives = Counter()
        self.counts.update(streams=1, mode_declarations=1)

    def _live(self, row):
        actor = self.actors.on_channel(row)
        _require(same_coordinates(row, row) and actor and row["actor_net_guid"] == self.guid
                 and row["object_net_guid"] is None and actor["class_path"] == row["group_path"], "actor")

    def _score(self, unit, values):
        for key in ("Wins", "Points"):
            if key not in values:
                continue
            value = values[key]
            previous = self.scores.get((unit, key))
            self.scores[unit, key] = value
            self.counts[key.lower() + "_writes"] += 1
            self.counts["explicit_zeros"] += value == 0
            if previous is not None:
                self.counts["score_decreases"] += value < previous
                self.counts["score_changes"] += value != previous
        self.counts["single_counter_updates"] += len(values.keys() & {"Wins", "Points"}) == 1

    def _respawn(self, i, row):
        # Restrict the receiver and lifetime before attributing a counter
        # change. Other inventory objects and interaction slots use this name.
        self.counts["respawn_writes"] += 1
        if row["group_path"] != INVENTORY_PATH or row["actor_net_guid"] not in self.bodies.bodies:
            return
        record = self.bodies.observe(i, row)
        _require(record["status"] == "decoded", "respawn")
        self.counts["body_life_writes"] += 1
        key = row["actor_net_guid"], row["time_ms"]
        self.life_writes[key] += 1
        change = record["difference"]
        if change is None:
            self.initial_lives[key] += 1
            self.counts["body_life_initial"] += 1
        elif change == 1:
            self.increments[key] += 1
            self.counts["body_life_increments"] += 1
        else:
            self.counts["body_life_other_changes"] += change != 0

    def _modifier_head(self, row):
        # Flat exports show individual arguments. Never infer a full call,
        # a transmitted new value or the queue from the first argument.
        head, path, handle = row["field_name"], row["group_path"], row["handle"]
        name = head.partition(".")[0]
        choices = {(m.checksum, m.parameters.path)
                   for m in method_bindings(self.build, path, handle, saved=self.saved)
                   if m.name == name and m.component and m.parameters and m.handles[:1] == (0,)}
        _require(len(choices) == 1 and same_coordinates(row, row) and owned(row, True), "modifier_head")
        checksum, group = choices.pop()
        actor, obj = row["actor_net_guid"], row["object_net_guid"]
        manager = self.actors.on_channel(row)
        component = path.rsplit("/", 1)[-1].partition(".")[0]
        _require(manager and manager["class_path"] == MANAGER
                 and self.declared.get(path, {}).get(handle) == (name, checksum)
                 and self.declared.get(group, {}).get(0) == ("CallingPlayer", 1044773357)
                 and self.registry.get(obj) == (component, actor) and not (obj | actor) & 1, "modifier_head")
        placeholder = (self.build == RELEASE_PREFIX + "13.01" and
                       component in ("GhostInputModifier", "CharacterChangeModifier"))
        _require(head.endswith("._h0") == placeholder and
                 row["compatible_checksum"] == (None if placeholder else 1044773357), "modifier_head")
        check_typed_column(row, None if placeholder else "value_i64", "modifier_head")
        caller = row_reference(row)
        _require(caller and not caller & 1 and row["bit_count"] in ((8,) if placeholder else (8, 16)),
                 "modifier_head")
        self.counts[MODIFIER_HEADS[head]] += 1
        if placeholder:
            self.counts["modifier_handle_only_heads"] += 1

    def _reset(self, i, row):
        # Count a complete call once. Never substitute a coincidence in a life
        # counter for a missing character argument or a missing transform.
        fn = life_calls.RESET
        self.reset.append((i, row))
        if len(self.reset) < len(life_calls.SLOTS[fn]):
            return
        first = self.reset[0][1]
        slot = 31 if self.build.removeprefix(RELEASE_PREFIX) in life_calls.EARLY else 33
        life_calls.route(self, first, fn, slot, 3355081948)
        sig = signature(fn, life_calls.SLOTS[fn], self.declared.get(life_calls.ARGS[fn], {}))
        args = parameters(self.reset, sig, life_calls.NEEDED[fn])
        target = args["ShooterCharacter"]
        check_typed_column(target, "value_i64", "reset")
        body = row_reference(target)
        _require(target["bit_count"] in (8, 16, 24) and body in self.bodies.bodies
                 and self.actors.at(body, target), "reset")
        for key in ("249", "Translation", "Scale3D"):
            check_typed_column(args[key], "value_str", "reset")
            transform(args[key])
        self.counts["reset_calls"] += 1
        self.resets[body, target["time_ms"]] += 1
        self.reset.clear()

    def read(self, i, row):
        name, path = row["field_name"], row["group_path"]
        if (name == MODE[0] or row["compatible_checksum"] == MODE[1] or
                path in team_state.GAME and row["handle"] == 14):
            self._live(row)
            _require(row["handle"] == 14 and (name, row["compatible_checksum"]) == MODE, "identity")
            check_typed_column(row, "value_i64", "reference")
            _require(_target(self.registry, row_reference(row)) == PACKAGE[self.mode], "mode_mismatch")
            self.counts["mode_writes"] += 1
            return
        if name == "ClientResetRound":
            life_calls.route(self, row, name, 13, 2051274656)
            check_typed_column(row, None, "round_reset")
            _require(same_coordinates(row, row) and row["compatible_checksum"] is None
                     and type(row["bit_count"]) is int and not row["bit_count"] and row["raw_bits"] is None,
                     "round_reset")
            self.counts["reset_round_calls"] += 1
            return
        if (name or "").startswith(life_calls.RESET):
            self._reset(i, row)
            return
        if name == LIFE[0]:
            self._respawn(i, row)
            return
        if name == "bIsMatchTimerPaused":
            self._live(row)
            slot = 82 if self.build in team_state.INLINE else 70
            _require(row["handle"] == slot and row["compatible_checksum"] == 3295680208
                     and self.declared[path].get(slot) == (name, 3295680208), "pause")
            check_typed_column(row, "value_bool", "pause")
            self.counts["pause_writes"] += 1
            self.counts["paused_true"] += small(row, 1, "value_bool")
            return
        if name in MODIFIER_HEADS:
            self._modifier_head(row)
            return
        if name in INVENTORY:
            # A score component alone cannot establish a team result.
            if name != "Score" or (path == SCORE and row["handle"] == 2
                                   and row["compatible_checksum"] == 2734335126):
                self.counts[INVENTORY[name]] += 1
            return
        if name in ("TeamComponents", "Wins", "Points"):
            decoded = self.teams.decode(row)
            if name == "TeamComponents":
                for item in decoded["items"]:
                    self._score(item["index"], item)
            else:
                self._score(row["actor_net_guid"], {name: decoded})
        elif name == "CompletionState":
            self._live(row)
            handle = 51 if self.build in team_state.INLINE or self.build == team_state.TRANSITION else 52
            _require(row["handle"] == handle and (name, row["compatible_checksum"]) == COMPLETION
                     and self.declared[path].get(handle) == COMPLETION, "completion")
            check_typed_column(row, "value_i64", "completion")
            code = small(row, 4, "value_i64")
            self.counts[f"completion_code_{code}"] += 1
        elif name in (phase_clocks.PROPERTY, phase_clocks.SET):
            sample = self.phases.read(i, row)
            _require(sample["status"] == "decoded", "phase")
            value = row["value_i64"]
            now = row["packet_id"], row["time_ms"]
            _require(all(a <= b for a, b in zip(self.last, now)), "clock")
            if self.phase is None:
                self.counts["phase_initial"] += 1
            elif self.phase == value:
                self.counts["phase_repeats"] += 1
            else:
                _require(value in phase_clocks.NEXT[self.phase], "transition")
                self.counts["phase_changes"] += 1
            self.phase, self.last = value, now

    def finish(self):
        _require(self.counts["mode_writes"] == 1, "mode_writes")
        _require(not self.reset, "incomplete_reset")
        # Each side has an independent packet clock. Only pair one-to-one
        # observations on the same body and millisecond in this one stream.
        pairs = sum(n == 1 and self.increments[key] == 1 for key, n in self.resets.items())
        self.counts.update(paired_respawns=pairs, unpaired_resets=self.resets.total() - pairs,
                           unpaired_increments=self.increments.total() - pairs,
                           resets_without_write=sum(n for key, n in self.resets.items() if not self.life_writes[key]),
                           resets_at_initial=sum(n == self.life_writes[k] == self.initial_lives[k] == 1
                                                 for k, n in self.resets.items()))
        return self.counts


def _inspect(export, expected, require_checkpoints):
    manifest = load_manifest(export)
    build = manifest["replay_build"]
    _require(type(build) is str and build in STATE_SLOTS, "build")
    if expected is not None:
        require_profile(expected, build)
    quality = manifest["quality"]
    enabled = quality["checkpoints_enabled"]
    _require(type(enabled) is bool, "scope")
    labels = {}
    if enabled:
        n = quality["checkpoints"]["checkpoint_chunks"]
        _require(is_u32(n) and n <= 65_536, "scope")
        if not n:
            for path in export.glob("checkpoint_*.parquet"):
                with projected_file(path, ()) as source:
                    _require(source.metadata.num_rows == 0, "scope")
        declarations = read_declarations(export, manifest, PATHS, labels=labels)
        _require(declarations.keys() == {None, *range(n)} and labels.keys() == set(range(n)), "declaration")
    else:
        saved = quality.get("checkpoints")
        _require(saved is None or type(saved) is dict and
                 all(is_u32(value) and not value for value in saved.values()), "scope")
        _require(not any(export.glob("checkpoint_*.parquet")), "scope")
        n = 0
        declarations = {None: Declarations(main_declarations(manifest, paths=PATHS))}
    _require(not require_checkpoints or n > 0, "checkpoints_required")
    report = {"status": "observed", "checkpoints_enabled": enabled, "build": build,
              "main": Counter(), "checkpoints": Counter()}
    for saved in (False, True):
        if saved and not n:
            continue
        scopes = set(range(n)) if saved else {None}
        prefix = "checkpoint_" if saved else ""
        keys = {"checkpoint_index", "checkpoint_id"}
        for name in TABLES if saved else ("actors", "net_guids", "fields"):
            with projected_file(export / f"{prefix}{name}.parquet", ()) as source:
                _require(keys.intersection(source.schema_arrow.names) == (keys if saved else set()), "scope")
        registries = _registries(export, saved, labels, scopes)
        actors = _histories(export, saved, labels, scopes)
        streams = {k: _Stream(build, saved, actors[k], registries[k], declarations[k]) for k in scopes}
        table = export / f"{prefix}fields.parquet"
        for i, row in iter_selected(table, CP_FIELDS if saved else FIELDS, _selected, require_columns=True,
                                    text_columns=("group_path", "field_name")):
            index = snapshot_index(row, labels) if saved else None
            _require(index in scopes, "scope")
            streams[index].read(i, row)
        for stream in streams.values():
            _require(report.setdefault("mode", stream.mode) == stream.mode and
                     (expected is None or stream.mode == expected), "mode_mismatch")
            report["checkpoints" if saved else "main"].update(stream.finish())
        _require(labels.keys() == set(range(n)), "scope")
    return report


def inspect_export(export, *, expected=None, require_checkpoints=False):
    """Inspect one trusted Parquet export without identifying the recording."""
    try:
        return _inspect(Path(export), expected, require_checkpoints)
    except Refusal:
        raise
    except (OSError, ValueError, TypeError, KeyError, AttributeError, IndexError, OverflowError,
            InputError, WireError, pa.ArrowException):
        raise Refusal("export") from None


# Candidate traces are a comparison format. Widths, layouts and enum values
# come from the two readers and the discovery capture, never from a Bomb table.
NEGATIVES = ("wrong_build", "neighbor_handle", "changed_crc", "wrong_receiver",
             "stale_actor", "array_shape", "omitted_value", "truncated_body")
OPS = frozenset("warmup live clock reset score join spawn death disconnect stage equip credit orb "
                "modifiers pause finish".split())
FINISH = ("score", "time", "elimination", "stage", "draw")
MAX_TRACE_BYTES = 64 << 20
MAX_WINDOWS = 65_536
MAX_PLAYERS = 256
_PATH = re.compile(r"/Game/(?:[a-zA-Z0-9_]+/)*[a-zA-Z0-9_]+")
_BUILD = re.compile(r"(china-)?(?:0|[1-9][0-9]*)\.[0-9]{2}")


def _keys(obj, required, reason="shape"):
    _require(type(obj) is dict and obj.keys() == set(required.split()), reason)


def _list(value, size=None, *, limit=MAX_WINDOWS):
    _require(type(value) is list and len(value) <= limit and (size is None or len(value) == size), "shape")
    return value


def _uint(value, *, positive=False, limit=0xFFFFFFFF):
    _require(is_u32(value) and int(positive) <= value <= limit, "number")
    return value


def _same(a, b):
    # Python compares True == 1 == 1.0. They are different trace evidence.
    def canonical(x):
        return json.dumps(x, sort_keys=True, allow_nan=False, separators=(",", ":"))
    return canonical(a) == canonical(b)


def _window(raw, width):
    _uint(width, positive=True, limit=65536)
    _require(type(raw) is str and len(raw) == 2 * ((width + 7) // 8)
             and re.fullmatch("[0-9a-f]+", raw), "body")
    data = bytes.fromhex(raw)
    _require(width % 8 == 0 or data[-1] >> (width % 8) == 0, "padding")
    return data


def _lives(rows):
    # Local actor and receiver IDs are intentionally reusable across scopes.
    lives = {}
    channels = defaultdict(list)
    for item in _list(rows):
        actor, receiver, channel, opened, closed = _list(item, 5)
        _uint(actor, positive=True)
        _uint(channel)
        _uint(opened)
        _require(type(receiver) is str and receiver.isascii() and 0 < len(receiver) <= 512, "receiver")
        _require(actor not in lives and (closed is None or _uint(closed) > opened), "lifetime")
        lives[actor] = receiver, channel, opened, closed
        channels[channel].append((opened, closed))
    for intervals in channels.values():
        prior = 0
        for opened, closed in sorted(intervals, key=lambda interval: interval[0]):
            _require(prior is not None and prior <= opened, "lifetime")
            prior = closed
    return lives


def _active(lives, receiver, actor, channel, packet):
    life = lives.get(_uint(actor, positive=True))
    _uint(channel)
    _uint(packet)
    _require(life and life[0] == receiver and life[1] == channel, "receiver")
    _require(life[2] <= packet and (life[3] is None or packet < life[3]), "lifetime")


def _mode_link(stream, lives, provenance):
    link = stream["identity"]
    _keys(link, "state actor channel packet name slots handle crc width raw objects", "identity")
    state, package, declaration = _list(provenance["identity"], 3)
    _require(type(package) is str and _PATH.fullmatch(package) and type(state) is str, "identity")
    base = state.partition(".")[0]
    _require(_PATH.fullmatch(base) and state == base + "." + base.rsplit("/", 1)[1] + "_C", "identity")
    _require(link["state"] == state and link["name"] == "GameModeClass", "identity")
    _active(lives, state, link["actor"], link["channel"], link["packet"])
    _require(sum(life[0] == state for life in lives.values()) == 1, "ambiguous_state")
    _require(_uint(link["handle"]) < _uint(link["slots"], positive=True)
             and _uint(link["crc"], positive=True)
             and _same(declaration, [link[k] for k in ("slots", "handle", "crc")]), "declaration")
    registry = {}
    for item in _list(link["objects"]):
        guid, name, parent = _list(item, 3)
        _require(_uint(guid, positive=True) not in registry and type(name) is str, "registry")
        registry[guid] = name, parent
    raw = _window(link["raw"], link["width"])
    _require(_target(registry, exact_ref(raw, link["width"])) == package, "mode_mismatch")
    mode, build = provenance["ruleset"], provenance["build"]
    if mode in KNOWN:
        _require(require_profile(mode, build) == (state, package)
                 and declaration == [STATE_SLOTS[build], 14, MODE[1]], "unverified_profile")
    else:
        _require(state not in STATE.values() and package not in PACKAGE.values(), "mode_mismatch")


def _declarations(items):
    _require(type(items) is dict and items and items.keys() <= OPS, "declaration")
    lengths, checksums = {}, {}
    for row in items.values():
        _keys(row, "receiver slots handle crc width shape codes", "declaration")
        _require(type(row["receiver"]) is str and row["receiver"].isascii()
                 and 0 < len(row["receiver"]) <= 512, "receiver")
        _require(_uint(row["handle"]) < _uint(row["slots"], positive=True), "declaration")
        _uint(row["crc"], positive=True)
        target = row["receiver"], row["handle"]
        _require(lengths.setdefault(row["receiver"], row["slots"]) == row["slots"]
                 and checksums.setdefault(target, row["crc"]) == row["crc"], "declaration")
        _uint(row["width"], positive=True, limit=65536)
        _uint(row["shape"], positive=True)
        codes = [_uint(code) for code in _list(row["codes"], limit=256)]
        _require(codes and len(set(codes)) == len(codes), "code")
    return items


def _raw(row, declarations, actors):
    _keys(row, "op t packet actor channel handle crc width shape raw used code args delta", "window")
    op = row["op"]
    _require(type(op) is str and op in declarations, "declaration")
    d = declarations[op]
    _active(actors, d["receiver"], row["actor"], row["channel"], row["packet"])
    _uint(row["t"])
    _require(all(_uint(row[k]) == d[k] for k in ("handle", "crc", "width", "shape")), "window")
    _window(row["raw"], row["width"])
    _require(_uint(row["used"]) == row["width"], "unexplained_bits")
    if _uint(row["code"]) not in d["codes"]:
        raise Refusal("unknown_code", (row["code"],))
    _list(row["args"], limit=MAX_PLAYERS + 1)
    if op == "score":
        _list(row["args"], 2)
    _require(row["delta"] is None or is_u32(row["delta"]), "delta")


def _authority(provenance, mode, role):
    _keys(provenance, "source capture ruleset queue variant settings region map build unit units rules identity",
          "provenance")
    for k in ("capture", "variant", "settings", "map"):
        _uint(provenance[k], positive=True)
    _require(provenance["source"] in ("observer", "official"), "provenance")
    build = provenance["build"]
    _require(type(build) is str and build.startswith(RELEASE_PREFIX)
             and _BUILD.fullmatch(build.removeprefix(RELEASE_PREFIX)), "build")
    region = "china" if build.startswith(RELEASE_PREFIX + "china-") else "global"
    _require(region == provenance["region"], "region")
    custom = mode == "Custom" and role != "control"
    _require(provenance["queue"] == ("custom" if custom else "standard"), "queue")
    if role == "control" or custom:
        require_profile(provenance["ruleset"], build)
    else:
        _require(provenance["ruleset"] == mode, "ruleset")
    units = [_uint(u, limit=MAX_PLAYERS - 1) for u in _list(provenance["units"], limit=MAX_PLAYERS)]
    unit = provenance["unit"]
    _require(unit in ("team", "player") and len(set(units)) >= 2
             and set(units) == set(range(max(units) + 1)), "roster")
    if unit == "player":
        _require(units == list(range(len(units))), "roster")
    ruleset, rules = provenance["ruleset"], provenance["rules"]
    if ruleset != "Skirmish":
        _require(unit == ("player" if ruleset == "Deathmatch" else "team"), "scoring_unit")
    if ruleset == "Skirmish":
        _keys(rules, "sizes spawn loadout victory", "variant")
        _require(_same(rules["sizes"], [units.count(i) for i in range(max(units) + 1)])
                 and rules["spawn"] in ("round", "respawn") and rules["victory"] in FINISH, "variant")
        _uint(rules["loadout"], positive=True)
    elif ruleset == "Escalation":
        _keys(rules, "last_stage threshold", "variant")
        _uint(rules["last_stage"], positive=True)
        _uint(rules["threshold"], positive=True)
    elif ruleset in ("Team Deathmatch", "Deathmatch"):
        _keys(rules, "limit", "variant")
        _uint(rules["limit"], positive=True)
    else:
        _keys(rules, "", "variant")


class _Timeline:
    """Replay the normalized deltas with no state inherited from another stream."""

    def __init__(self, provenance, saved):
        self.mode, self.rules = provenance["ruleset"], provenance["rules"]
        self.custom, self.saved = provenance["queue"] == "custom", saved
        self.units = provenance["units"]
        self.scores = [None] * (max(self.units) + 1)
        self.phase, self.remaining, self.finish = None, None, None
        self.paused, self.modifiers = False, None
        self.controllers, self.alive, self.dead, self.bodies = {}, {}, {}, set()
        self.spawned = set()
        self.stages, self.equipped, self.credit, self.advanced = {}, {}, {}, {}
        self.epoch, self.last_death = 0, None
        self.counts = Counter()
        self.winners = []

    def _player(self, player):
        _require(_uint(player) in self.controllers, "roster")
        return player

    def _join(self, args):
        player, unit, controller = _list(args, 3)
        _require(_uint(player) < len(self.units) and self.units[player] == self._unit(unit), "roster")
        _require(player not in self.controllers and _uint(controller, positive=True)
                 not in self.controllers.values(), "controller")
        self.controllers[player] = controller

    def _unit(self, unit):
        _require(_uint(unit) < len(self.scores), "scoring_unit")
        return unit

    def _score(self, args):
        unit, value = _list(args, 2)
        previous = self.scores[self._unit(unit)]
        _uint(value)
        _require(previous is None or value >= previous, "implicit_reset")
        self.scores[unit] = value
        self.counts["explicit_zero"] += value == 0
        self.counts["live_change"] += self.phase == "live" and previous is not None and value > previous
        return None if previous is None else value - previous

    def _spawn(self, args):
        player, body = _list(args, 2)
        self._player(player)
        _require(player not in self.alive and _uint(body, positive=True) not in self.bodies, "spawn")
        if player in self.dead:
            if self.rules.get("spawn") == "round":
                _require(self.epoch > self.dead[player], "spawn_restriction")
            self.counts["respawn"] += 1
            if self.modifiers == [0, 0, 1]:
                self.counts["modified_respawn"] += 1
            self.dead.pop(player)
        self.bodies.add(body)
        self.alive[player] = body
        self.spawned.add(player)
        self.equipped.pop(player, None)

    def _death(self, args, t):
        player, body, killer, assistant = _list(args, 4)
        self._player(player)
        _require(self.alive.pop(player, None) == _uint(body, positive=True), "death")
        self.dead[player] = self.epoch
        if killer is not None:
            self._player(killer)
        if killer is None or killer == player:
            _require(assistant is None, "assist")
            self.counts["self_or_environment"] += 1
        elif self.units[killer] == self.units[player]:
            self.counts["same_unit_death"] += 1
            _require(assistant is None, "assist")
        else:
            self.counts["kills"] += 1
            if assistant is not None:
                _require(self._player(assistant) not in (killer, player)
                         and self.units[assistant] == self.units[killer], "assist")
                self.counts["assists"] += 1
        self.counts["simultaneous"] += self.last_death == t
        self.last_death = t

    def _progress(self, op, args, t):
        key, value = _list(args, 2)
        _uint(value)
        if op == "stage":
            previous = self.stages.get(self._unit(key))
            _require(previous is None or previous <= value, "stage")
            if "last_stage" in self.rules:
                _require(value <= self.rules["last_stage"], "stage")
            if previous is not None and value > previous:
                self.counts["advance"] += 1
                self.advanced[key] = t
                if "threshold" in self.rules:
                    _require(any(self.units[p] == key and n >= self.rules["threshold"]
                                 for p, n in self.credit.items()), "threshold")
            self.stages[key] = value
        elif op == "credit":
            _require(value >= self.credit.get(self._player(key), 0), "credit")
            self.credit[key] = value
        else:
            unit = self.units[self._player(key)]
            if self.mode == "Skirmish":
                _require(key in self.alive and value == self.rules["loadout"], "loadout")
            if key in self.equipped and self.equipped[key] != value and unit in self.advanced:
                self.counts["weapon_change"] += 1
                self.counts["delayed_equip"] += self.advanced[unit] < t
            self.equipped[key] = value

    def _modifiers(self, args):
        _require(self.custom and all(_uint(x, limit=1) in (0, 1) for x in _list(args, 3)), "modifier")
        if self.modifiers is None:
            _require(self.saved or args == [0, 0, 0], "modifier_baseline")
        else:
            _require(sum(a != b for a, b in zip(args, self.modifiers)) == 1, "modifier_change")
        _require(sum(args) <= 1 and not self.paused, "modifier_change")
        self.modifiers = args

    def _complete(self, args):
        _require(not self.saved and self.phase == "live" and args and args[0] in FINISH, "completion")
        reason, winners = args[0], [self._unit(i) for i in args[1:]]
        _require(len(set(winners)) == len(winners) and (reason == "draw") == (not winners)
                 and None not in self.scores, "winner")
        if reason == "time":
            _require(self.remaining == 0, "clock")
            if "limit" in self.rules:
                _require(max(self.scores) < self.rules["limit"], "limit")
        if reason == "score" and "limit" in self.rules:
            _require(all(self.scores[i] >= self.rules["limit"] for i in winners), "limit")
        if reason == "stage":
            _require("last_stage" in self.rules and
                     all(self.stages.get(i) == self.rules["last_stage"] for i in winners), "stage")
        if self.mode == "Skirmish":
            _require(reason in (self.rules["victory"], "draw"), "variant")
            _require(self.equipped.keys() == self.spawned, "loadout")
            if reason == "elimination":
                survivors = {self.units[player] for player in self.alive}
                _require(len(winners) == 1 and set(winners) == survivors, "elimination")
        if self.mode in ("Deathmatch", "Team Deathmatch"):
            _require(reason in ("time", "score", "draw"), "completion")
            leaders = [i for i, n in enumerate(self.scores) if n == max(self.scores)]
            _require((reason == "draw" and len(leaders) > 1) or winners == leaders, "winner")
            self.counts["tied"] += len(set(self.scores)) < len(self.scores)
        self.finish, self.winners = reason, winners
        self.counts["finish_" + reason] += 1

    def apply(self, row):
        op, args, t = row["op"], row["args"], row["t"]
        if self.custom and not self.saved and self.modifiers is None:
            _require(op == "modifiers", "modifier_baseline")
        _require(self.finish is None and (not self.paused or op in ("pause", "clock")), "clock")
        delta = None
        if op in ("warmup", "live", "clock", "reset"):
            remaining = _uint(_list(args, 1)[0])
            if op == "clock":
                _require(self.remaining is not None and remaining <= self.remaining, "clock")
                _require(not self.paused or remaining == self.remaining, "paused_clock")
                self.counts["clock_change"] += remaining < self.remaining and self.phase == "live"
            elif op == "reset":
                _require(self.phase is not None, "reset")
                self.counts["warmup_reset"] += self.phase == "warmup" and any(self.scores)
                self.counts["modified_restore"] += self.modifiers == [0, 1, 0]
                # A reset invalidates the previous observations. A following
                # sparse update cannot restore an omitted value from that epoch.
                self.epoch += 1
                self.scores[:] = [None] * len(self.scores)
                self.stages.clear()
                self.advanced.clear()
                self.credit.clear()
            else:
                _require(self.phase is None and (self.saved or op == "warmup")
                         or self.phase == "warmup" and op == "live", "transition")
                self.phase = op
            self.remaining = remaining
        elif op == "modifiers":
            self._modifiers(args)
        elif op == "join":
            self._join(args)
        elif op == "pause":
            paused = bool(_uint(_list(args, 1)[0], limit=1))
            _require(self.phase is not None and paused != self.paused, "pause")
            if self.custom:
                _require(self.modifiers == [1, 0, 0], "modifier")
                self.counts["modified_pause"] += not paused
            self.paused = paused
        else:
            _require(self.phase is not None, "transition")
            if op == "score":
                delta = self._score(args)
            elif op == "spawn":
                self._spawn(args)
            elif op == "death":
                self._death(args, t)
            elif op == "disconnect":
                player = self._player(_list(args, 1)[0])
                self.alive.pop(player, None)
                del self.controllers[player]
            elif op in ("stage", "equip", "credit"):
                self._progress(op, args, t)
            elif op == "orb":
                _require(self._player(_list(args, 1)[0]) in self.alive, "orb")
            else:
                _require(op == "finish", "window")
                self._complete(args)
        _require(row["delta"] == delta, "delta")
        self.counts[op] += 1

    def reconcile(self, outcome, truth):
        _keys(outcome, "scores winners ranking finish", "outcome")
        _keys(truth, "source scores winners ranking finish", "truth")
        _require(truth["source"] in ("scoreboard", "recorded_events"), "truth")
        if not self.saved:
            _require(all(self.counts[k] for k in ("warmup", "live", "live_change", "clock_change",
                                                  "join", "spawn", "finish")),
                     "incomplete")
            _require(len(self.spawned) == len(self.units), "roster")
        else:
            _require(self.phase is not None and self.counts["score"] > 0, "incomplete_snapshot")
        # Competition rank keeps tied places and skips the corresponding positions.
        ranking = []
        if self.mode == "Deathmatch" and not self.saved:
            ranking = [1 + sum(other > score for other in self.scores) for score in self.scores]
        measured = dict(scores=self.scores, winners=self.winners, ranking=ranking, finish=self.finish)
        _require(_same(measured, outcome), "outcome")
        _require(_same(measured, {k: truth[k] for k in measured}), "holdout")
        return self.counts


def _inventory(inventory):
    _keys(inventory, "header_strings chunks chunk_bytes event_groups event_bytes duration_ms checkpoints",
          "inventory")
    for k in ("header_strings", "chunks", "chunk_bytes", "duration_ms"):
        _uint(inventory[k], positive=True)
    groups = _uint(inventory["event_groups"])
    _require((groups == 0) == (_uint(inventory["event_bytes"]) == 0), "inventory")
    starts = [_uint(t, limit=inventory["duration_ms"]) for t in _list(inventory["checkpoints"])]
    _require(starts == sorted(starts) and len(starts) < inventory["chunks"], "checkpoint_order")
    return starts


def _negative_controls(trace):
    # The reports are from each reader under test. An admission run must
    # independently exercise each mutation, including on the holdout.
    refusals = trace["refusals"]
    _require(type(refusals) is dict and refusals.keys() == set(NEGATIVES), "negative_controls")
    for count in refusals.values():
        _uint(count, positive=True)


def _scope(trace, build, index):
    _require(trace["build"] == build and _same(trace["index"], index), "scope")


def _challenge(trace, build, index, declarations, actors):
    """Exercise this verifier too, independently of the reported reader refusals."""
    row = next(r for r in trace["windows"] if r["op"] == "score")
    actor = row["actor"]
    receiver, channel, opened, closed = actors[actor]
    stale = dict(actors)
    stale[actor] = (receiver, channel, opened, row["packet"])
    wrong = dict(actors)
    wrong[actor] = (receiver + "_other", channel, opened, closed)
    mutations = (
        lambda: _scope(trace, build + "-other", index),
        lambda: _raw(dict(row, handle=row["handle"] ^ 1), declarations, actors),
        lambda: _raw(dict(row, crc=row["crc"] ^ 1), declarations, actors),
        lambda: _raw(row, declarations, wrong),
        lambda: _raw(row, declarations, stale),
        lambda: _raw(dict(row, shape=row["shape"] ^ 1), declarations, actors),
        lambda: _raw(dict(row, args=row["args"][:-1]), declarations, actors),
        lambda: _raw(dict(row, raw=row["raw"][:-2]), declarations, actors),
    )
    for check in mutations:
        try:
            check()
        except Refusal:
            continue
        raise Refusal("negative_controls")
    return len(mutations)


def _trace(stream, provenance, index, start, duration, known, observed):
    _keys(stream, "index start identity actors declarations rust python truth", "scope")
    _require(_same(index, stream["index"]) and _uint(stream["start"]) == start, "scope")
    lives = _lives(stream["actors"])
    _mode_link(stream, lives, provenance)
    declarations = _declarations(stream["declarations"])
    if known is not None:
        _require(all(k in known and _same(v, known[k]) for k, v in declarations.items()), "unwitnessed_layout")
    a, b = stream["rust"], stream["python"]
    for trace in (a, b):
        _keys(trace, "build index windows outcome refusals", "trace")
        _scope(trace, provenance["build"], index)
        _negative_controls(trace)
    _require(_same(a, b), "parity")
    timeline = _Timeline(provenance, index is not None)
    last_t, last_packet = start, 0
    for row in _list(a["windows"]):
        _raw(row, declarations, lives)
        if observed is not None and (row["op"], row["code"]) not in observed:
            raise Refusal("unwitnessed_code", (row["code"],))
        t, packet = row["t"], row["packet"]
        _require(last_t <= t <= duration and last_packet <= packet, "clock")
        timeline.apply(row)
        last_t, last_packet = t, packet
    counts = timeline.reconcile(a["outcome"], stream["truth"])
    counts.update(streams=1, declarations=len(declarations), windows=len(a["windows"]),
                  negative_refusals=sum(a["refusals"].values()),
                  verifier_refusals=_challenge(a, provenance["build"], index, declarations, lives))
    return counts


def _requirements(mode, counts):
    needs = {
        "Team Deathmatch": ("kills", "assists", "simultaneous", "respawn", "advance"),
        "Deathmatch": ("warmup_reset", "explicit_zero", "kills", "self_or_environment", "respawn"),
        "Skirmish": ("death",),
        "Escalation": ("kills", "credit", "advance", "weapon_change", "delayed_equip"),
        "Custom": ("modifiers",),
    }
    _require(all(counts[k] for k in needs[mode]), "mode_evidence")
    if mode == "Skirmish":
        _require(counts["reset"] or counts["respawn"], "mode_evidence")
    if mode == "Custom":
        _require(any(counts["modified_" + k] for k in ("pause", "restore", "respawn")), "modifier_effect")


def _verify(dossier):
    _keys(dossier, "schema candidate captures")
    _require(type(dossier["schema"]) is int and dossier["schema"] == 1, "schema")
    mode = dossier["candidate"]
    _require(mode in CANDIDATES, "unverified_profile")
    captures = {}
    for capture in _list(dossier["captures"], 3):
        _keys(capture, "role provenance inventory streams", "capture")
        role = capture["role"]
        _require(role in ("discovery", "holdout", "control") and role not in captures, "role")
        captures[role] = capture
        _authority(capture["provenance"], mode, role)
    discovery = captures["discovery"]
    origin = discovery["provenance"]
    ids = {c["provenance"]["capture"] for c in captures.values()}
    _require(len(ids) == 3, "duplicate_capture")
    report = {"status": "ready_for_review", "candidate": mode, "profile_enabled": False,
              "main": Counter(), "checkpoints": Counter(),
              "control": {"main": Counter(), "checkpoints": Counter()}}
    scope_layouts = {}
    transmitted = defaultdict(set)
    signatures = []
    for role in ("discovery", "holdout", "control"):
        capture = captures[role]
        p, inventory = capture["provenance"], capture["inventory"]
        if role != "control" or mode == "Custom":
            for key in ("build", "region", "ruleset", "variant", "settings", "unit", "rules", "identity"):
                _require(_same(p[key], origin[key]), "cohort")
            if mode == "Custom":
                _require(p["map"] == origin["map"] and p["units"] == origin["units"], "custom_pair")
        starts = _inventory(inventory)
        streams = _list(capture["streams"], len(starts) + 1)
        if role == "holdout":
            _require(bool(starts) == bool(scope_layouts.get("saved")), "checkpoint_coverage")
        for i, stream in enumerate(streams):
            key = "saved" if i else "main"
            layout = scope_layouts.get(key) if role == "holdout" else None
            observed = transmitted[key] if role == "holdout" else None
            counts = _trace(stream, p, i - 1 if i else None, starts[i - 1] if i else 0,
                            inventory["duration_ms"], layout, observed)
            if role == "discovery":
                transmitted[key].update((r["op"], r["code"]) for r in stream["rust"]["windows"])
                known = scope_layouts.setdefault(key, {})
                for name, spec in stream["declarations"].items():
                    _require(_same(known.setdefault(name, spec), spec), "unwitnessed_layout")
            if not i:
                windows = stream["rust"]["windows"]
                _require(all(not _same(previous, windows) for previous in signatures), "duplicate_capture")
                signatures.append(windows)
                if role != "control":
                    _requirements(mode, counts)
            group = report["control"] if role == "control" else report
            group["checkpoints" if i else "main"].update(counts)
    main = report["main"]
    if mode in ("Team Deathmatch", "Escalation"):
        alternative = "finish_stage" if mode == "Escalation" else "finish_score"
        _require(main["finish_time"] and main[alternative], "finish_coverage")
    return report


def verify_intake(dossier):
    """Check distinct discovery, holdout and control traces. Never admit a profile."""
    try:
        return _verify(dossier)
    except Refusal:
        raise
    except (TypeError, ValueError, KeyError, AttributeError, IndexError, OverflowError, RecursionError,
            InputError, WireError):
        raise Refusal("shape") from None


class _Parser(argparse.ArgumentParser):
    def error(self, message):
        self.exit(2, "Invalid arguments. Use --help for usage.\n")


def main(argv=None):
    cli = _Parser(prog="mode_intake.py", description=__doc__, allow_abbrev=False)
    commands = cli.add_subparsers(dest="action", required=True)
    inspect = commands.add_parser("inspect", help="check a vrfkit export", allow_abbrev=False)
    inspect.add_argument("export", type=Path)
    inspect.add_argument("--expect", choices=KNOWN)
    inspect.add_argument("--require-checkpoints", action="store_true")
    verify = commands.add_parser("verify", help="compare private discovery, holdout and control traces",
                                 allow_abbrev=False)
    verify.add_argument("dossier", type=Path)
    args = cli.parse_args(argv)
    try:
        if args.action == "inspect":
            result = inspect_export(args.export, expected=args.expect, require_checkpoints=args.require_checkpoints)
        else:
            with args.dossier.open("rb") as stream:
                data = stream.read(MAX_TRACE_BYTES + 1)
            _require(len(data) <= MAX_TRACE_BYTES, "limit")
            result = verify_intake(strict_json_loads(data.decode("utf-8"), preserve_negative_zero=True))
    except Refusal as error:
        print(json.dumps({"status": "refused", "reason": error.reason, "unknown_codes": error.codes,
                          "profile_enabled": False}), file=sys.stderr)
        return 1
    except (OSError, ValueError, RecursionError):
        print('{"status":"refused","reason":"input","profile_enabled":false}', file=sys.stderr)
        return 1
    print(json.dumps(result, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
