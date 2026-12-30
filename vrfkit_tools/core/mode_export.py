"""Local joins for the measured Bomb and Swiftplay controls."""

from __future__ import annotations

from collections import Counter, defaultdict
from pathlib import Path
from typing import Any

from . import mode_fields as fields
from .builds import CNC, GAME_STATES, INVENTORY, SCORE, TEAM_STATE
from .columnar import records, selected_rows, table, text_predicate, value_rows
from .declarations import (
    Group,
    check_scope,
    checked_index,
    checkpoint_groups,
    checkpoint_index,
    snapshots,
)
from .domain_lifetimes import LIFETIME_COLUMNS, channel_opening
from .json_io import load_manifest
from .mode_evidence import (
    KNOWN,
    MODE,
    PACKAGE,
    STATE_SLOTS,
    Refusal,
    ensure,
    require_profile,
    target,
)
from .privacy import RELEASE_PREFIX, unsigned

TABLES = ("actors", "net_guids", "fields", "export_groups", "export_fields")
_INDEX = ("checkpoint_index", "checkpoint_id")
_EARLY_END = RELEASE_PREFIX + "13.02"


def _select(batch: Any, pa: Any, pc: Any) -> Any:
    def selected(names):
        matches = pc.is_in(names, value_set=pa.array(sorted(fields.SELECT), type=names.type))
        return pc.or_kleene(matches, pc.starts_with(names, fields.RESET))

    def game_state(groups):
        return pc.is_in(groups, value_set=pa.array(GAME_STATES, type=groups.type))

    matches = text_predicate(batch["field_name"], selected)
    checksum = pc.equal(batch["compatible_checksum"], MODE[1])
    slot = pc.and_kleene(pc.equal(batch["handle"], 14), text_predicate(batch["group_path"], game_state))
    return pc.or_kleene(matches, pc.or_kleene(checksum, slot))


def _declare(root: Path, meta: dict, labels: dict, *, enabled: bool, count: int) -> dict:
    issues: set[str] = set()
    visible = [row for row in meta["net_field_export_groups"] if row["path"] in fields.PATHS]
    groups: dict[int | None, dict[str, Group]] = {None: {g.path: g for g in snapshots(visible, issues)}}
    if enabled:
        for name in ("groups", "fields"):
            names = check_scope(root / f"checkpoint_export_{name}.parquet", saved=True)
            ensure("path_name_index" in names, "declaration")
        for group in checkpoint_groups(root, issues, labels=labels, paths=fields.PATHS):
            groups.setdefault(group.snapshot, {})[group.path] = group
    ensure(
        not issues and groups.keys() == {None, *range(count)} and labels.keys() == set(range(count)),
        "declaration",
    )
    return groups


def _registry(path: Path, labels: dict | None, scopes: set) -> dict:
    registries: defaultdict[int | None, dict[int, tuple[str | None, int | None]]] = defaultdict(dict)
    columns = ("net_guid", "path", "outer_net_guid")
    with table(path) as file:
        rows = value_rows(file, (*columns, *_INDEX), optional=_INDEX if labels is None else ())
        for guid, name, parent, index, label in rows:
            scope = checked_index(index, label, labels) if labels is not None else None
            ensure(scope in scopes and unsigned(guid) and guid not in registries[scope], "registry")
            ensure((parent is None or unsigned(parent)) and (name is None or type(name) is str), "registry")
            registries[scope][guid] = (name, parent)
    ensure(registries.keys() == scopes, "registry")
    return registries


def _actors(path: Path, labels: dict | None, scopes: set) -> dict:
    """Select IDs first, retaining null-class boundaries and conflicting reopens."""
    interested = fields.DIRECT | {fields.MANAGER, TEAM_STATE}
    wanted = set()
    for row in records(path, ("actor_net_guid", "class_path")):
        name = row["class_path"] or ""
        ensure(type(name) is str, "actor")
        if name in interested or name.endswith("GameState_C"):
            wanted.add(row["actor_net_guid"])
    histories: defaultdict[int | None, defaultdict[int, list[tuple[int, dict]]]] = defaultdict(
        lambda: defaultdict(list)
    )
    columns = (*_INDEX, *LIFETIME_COLUMNS) if labels is not None else LIFETIME_COLUMNS
    for i, row in enumerate(records(path, columns)):
        scope = checkpoint_index(row, labels) if labels is not None else None
        guid = row["actor_net_guid"]
        if guid not in wanted or guid is None or row["event"] not in ("close", "open", "dormant"):
            continue
        ensure(scope in scopes and unsigned(guid), "scope")
        ensure(all(unsigned(row[k]) for k in ("packet_id", "time_ms", "channel_index")), "actor")
        if guid and not guid & 1:
            histories[scope][guid].append((i, row))
    ensure(histories.keys() == scopes, "actor")
    return histories


class _Stream:
    """One main stream or one checkpoint, with no inherited object or score state."""

    def __init__(
        self, build: str, actors: dict, registry: dict, groups: dict[str, Group], *, saved: bool
    ) -> None:
        self.build, self.saved = build, saved
        self.actors, self.registry = actors, registry
        self.declared = {
            name: {f.handle: (f.name, f.crc) for f in group.fields} for name, group in groups.items()
        }
        self.opens = {
            guid: next((r["class_path"] for _, r in rows if r["event"] == "open"), None)
            for guid, rows in actors.items()
        }
        states = [guid for guid, name in self.opens.items() if (name or "").endswith("GameState_C")]
        ensure(len(states) == 1, "ambiguous_state")
        self.guid = states[0]
        state = self.opens[self.guid]
        if not isinstance(state, str) or state not in GAME_STATES:
            raise Refusal("state")
        self.state = state
        self.mode = KNOWN[GAME_STATES.index(self.state)]
        require_profile(self.mode, build)
        members = self.declared.get(self.state, {})
        ensure(
            len(self.declared.keys() & set(GAME_STATES)) == 1
            and members.get(14) == MODE
            and sum(label == MODE[0] or crc == MODE[1] for label, crc in members.values()) == 1,
            "declaration",
        )
        if saved:
            ensure(groups[self.state].size == STATE_SLOTS[build], "state_shape")
        self.counts: Counter[str] = Counter(streams=1, mode_declarations=1)
        self.scores: dict[tuple[int, str], int] = {}
        self.phase: int | None = None
        self.last_phase = (-1, -1)
        self.life: dict[int, tuple] = {}
        self.writes: Counter[tuple] = Counter()
        self.initial: Counter[tuple] = Counter()
        self.increment: Counter[tuple] = Counter()
        self.resets: Counter[tuple] = Counter()
        self.pending: list[tuple[int, dict]] = []

    def _live(self, row: dict, expected: str, *, component: bool = False) -> None:
        fields.coordinates(row)
        guid = row["actor_net_guid"]
        ensure(self.opens.get(guid) == expected and (component or row["object_net_guid"] is None), "actor")
        ensure(
            channel_opening(self.actors.get(guid, ()), row, allow_close=True, allow_open_packet=True), "actor"
        )

    def _game(self, row: dict, *, rpc: bool = False) -> None:
        self._live(row, self.state)
        ensure(
            row["actor_net_guid"] == self.guid and row["group_path"] == self.state + (CNC if rpc else ""),
            "actor",
        )

    def _field(self, row: dict, slot: int, name: str, crc: int, reason: str, *, rpc: bool = False) -> None:
        ensure(
            row["handle"] == slot and self.declared.get(row["group_path"], {}).get(slot) == (name, crc),
            reason,
        )
        if not rpc:
            ensure((row["field_name"], row["compatible_checksum"]) == (name, crc), reason)

    def _scores(self, unit: int, values: dict) -> None:
        observed = values.keys() & {"Wins", "Points"}
        for name in observed:
            old = self.scores.get((unit, name))
            value = values[name]
            self.scores[unit, name] = value
            self.counts[name.lower() + "_writes"] += 1
            self.counts["explicit_zeros"] += int(value == 0)
            if old is not None:
                self.counts["score_decreases"] += int(value < old)
                self.counts["score_changes"] += int(value != old)
        self.counts["single_counter_updates"] += int(len(observed) == 1)

    def _team(self, row: dict) -> None:
        if row["field_name"] == "TeamComponents":
            self._game(row)
            ensure(self.build in fields.INLINE, "team_array")
            slot = 57 if self.build in fields.FIRST_ARRAY else 60
            self._field(row, slot, "TeamComponents", 3860219720, "team_array")
            for unit, values in fields.team_array(row, self.declared[self.state], self.registry):
                self._scores(unit, values)
        else:
            self._live(row, TEAM_STATE)
            ensure(self.build not in fields.INLINE and row["group_path"] == TEAM_STATE, "team")
            slot = 20 if row["field_name"] == "Wins" else 21
            self._field(row, slot, *fields.TEAM[slot], "team")
            self._scores(row["actor_net_guid"], {row["field_name"]: fields.scalar(row, 32)})

    def _phase(self, row: dict) -> None:
        if row["field_name"] == fields.PHASE[0]:
            self._game(row)
            slots = [i for i, (name, _) in self.declared[self.state].items() if name == "Phase"]
            ensure(len(slots) == 1, "phase")
            self._field(row, slots[0], *fields.PHASE, "phase")
        else:
            self._game(row, rpc=True)
            self._field(
                row, 23 if self.build in fields.EARLY else 25, fields.SET_PHASE, 1520891497, "phase", rpc=True
            )
            ensure(
                row["compatible_checksum"] == 3954716686
                and self.declared.get(fields.SET_ARG) == {0: ("NewPhase", 3954716686)},
                "phase",
            )
        code = fields.scalar(row, 8, mandatory=True)
        ensure(code in fields.NEXT, "phase")
        now = row["time_ms"], row["packet_id"]
        ensure(all(a <= b for a, b in zip(self.last_phase, now, strict=True)), "clock")
        if self.phase is None:
            self.counts["phase_initial"] += 1
        elif self.phase == code:
            self.counts["phase_repeats"] += 1
        else:
            ensure(code in fields.NEXT[self.phase], "transition")
            self.counts["phase_changes"] += 1
        self.phase, self.last_phase = code, now

    def _life(self, row: dict) -> None:
        self.counts["respawn_writes"] += 1
        actor, obj = row["actor_net_guid"], row["object_net_guid"]
        body = self.opens.get(actor)
        if row["group_path"] != INVENTORY or body not in fields.DIRECT:
            return
        self._live(row, body, component=True)
        ensure(obj and obj % 2 == 0 and self.registry.get(obj) == ("InventoryComponent", actor), "respawn")
        self._field(row, 25 if self.build in fields.SHIFTED else 24, *fields.LIFE, "respawn")
        value = fields.scalar(row, 32, mandatory=True)
        previous = self.life.get(actor)
        now, packet = row["time_ms"], row["packet_id"]
        ensure(not previous or (previous[0] <= now and previous[1] <= packet), "respawn")
        self.life[actor] = now, packet, obj, value
        self.writes[actor, now] += 1
        self.counts["body_life_writes"] += 1
        if not previous or obj != previous[2]:
            self.initial[actor, now] += 1
            self.counts["body_life_initial"] += 1
        elif value - previous[3] == 1:
            self.increment[actor, now] += 1
            self.counts["body_life_increments"] += 1
        else:
            self.counts["body_life_other_changes"] += int(value != previous[3])

    def _reset(self, ordinal: int, row: dict) -> None:
        self._game(row, rpc=True)
        slot = 31 if self.build in fields.EARLY else 33
        self._field(row, slot, fields.RESET, 3355081948, "reset", rpc=True)
        index = len(self.pending)
        name, crc = fields.RESET_SLOTS[index]
        ensure(
            self.declared.get(fields.RESET_ARG, {}).get(index) == (name, crc)
            and row["compatible_checksum"] == crc
            and row["field_name"] == fields.RESET + "." + name,
            "reset",
        )
        if index:
            start, first = self.pending[0]
            ensure(start + index == ordinal and all(first[k] == row[k] for k in fields.COORDS), "reset")
            fields.transform(row)
        else:
            body = fields.reference(row)
            ensure(row["bit_count"] in (8, 16, 24) and self.opens.get(body) in fields.DIRECT, "reset")
            query = dict(row, actor_net_guid=body)
            ensure(
                channel_opening(
                    self.actors[body], query, allow_close=True, allow_open_packet=True, require_channel=False
                ),
                "reset",
            )
        self.pending.append((ordinal, row))
        if len(self.pending) == len(fields.RESET_SLOTS):
            first = self.pending[0][1]
            self.resets[fields.reference(first), first["time_ms"]] += 1
            self.counts["reset_calls"] += 1
            self.pending.clear()

    def read(self, ordinal: int, row: dict) -> None:
        name, path = row["field_name"] or "", row["group_path"]
        if (
            name == MODE[0]
            or row["compatible_checksum"] == MODE[1]
            or (path in GAME_STATES and row["handle"] == 14)
        ):
            self._game(row)
            self._field(row, 14, *MODE, "identity")
            ensure(target(self.registry, fields.reference(row)) == PACKAGE[self.mode], "mode_mismatch")
            self.counts["mode_writes"] += 1
        elif name == "ClientResetRound":
            self._game(row, rpc=True)
            self._field(row, 13, name, 2051274656, "round_reset", rpc=True)
            fields.projection(row, None)
            ensure(
                row["compatible_checksum"] is None
                and unsigned(row["bit_count"], 0)
                and row["raw_bits"] is None,
                "round_reset",
            )
            self.counts["reset_round_calls"] += 1
        elif name.startswith(fields.RESET):
            self._reset(ordinal, row)
        elif name == fields.LIFE[0]:
            self._life(row)
        elif name in ("TeamComponents", "Wins", "Points"):
            self._team(row)
        elif name in ("Phase", fields.SET_PHASE + ".NewPhase"):
            self._phase(row)
        elif name == "bIsMatchTimerPaused":
            self._game(row)
            self._field(row, 82 if self.build in fields.INLINE else 70, name, 3295680208, "pause")
            self.counts["paused_true"] += fields.scalar(row, 1)
            self.counts["pause_writes"] += 1
        elif name == "CompletionState":
            self._game(row)
            slot = 51 if self.build in fields.INLINE or self.build == _EARLY_END else 52
            self._field(row, slot, name, 1086860633, "completion")
            code = fields.scalar(row, 4)
            self.counts[f"completion_code_{code}"] += 1
        elif name in fields.MODIFIERS:
            ensure(not self.saved, "modifier_head")
            self._live(row, fields.MANAGER, component=True)
            if fields.modifier(row, self.build, self.registry, self.declared):
                self.counts["modifier_handle_only_heads"] += 1
            self.counts[fields.MODIFIERS[name]] += 1
        elif name == "PlayerArray":
            self.counts["roster_writes"] += 1
        elif (
            name == "Score"
            and path == SCORE
            and row["handle"] == 2
            and row["compatible_checksum"] == 2734335126
        ):
            self.counts["player_score_writes"] += 1

    def finish(self) -> Counter[str]:
        ensure(self.counts["mode_writes"] == 1, "mode_writes")
        ensure(not self.pending, "incomplete_reset")
        paired = sum(n == self.increment[key] == 1 for key, n in self.resets.items())
        self.counts.update(
            paired_respawns=paired,
            unpaired_resets=self.resets.total() - paired,
            unpaired_increments=self.increment.total() - paired,
            resets_without_write=sum(n for k, n in self.resets.items() if not self.writes[k]),
            resets_at_initial=sum(
                n == self.writes[k] == self.initial[k] == 1 for k, n in self.resets.items()
            ),
        )
        return self.counts


def _checkpoint_count(root: Path, quality: dict) -> int:
    enabled, stats = quality["checkpoints_enabled"], quality.get("checkpoints")
    ensure(type(enabled) is bool, "scope")
    if not enabled:
        ensure(stats is None or type(stats) is dict and all(unsigned(n, 0) for n in stats.values()), "scope")
        ensure(not any(root.glob("checkpoint_*.parquet")), "scope")
        return 0
    if not isinstance(stats, dict):
        raise Refusal("scope")
    n = stats["checkpoint_chunks"]
    ensure(unsigned(n, 65_536), "scope")
    if not n:
        for path in root.glob("checkpoint_*.parquet"):
            with table(path) as source:
                ensure(source.metadata.num_rows == 0, "scope")
    return n


def inspect(root: Path, *, expected: str | None, require_checkpoints: bool) -> dict:
    meta = load_manifest(root)
    build = meta["replay_build"]
    ensure(type(build) is str and build in STATE_SLOTS, "build")
    if expected is not None:
        require_profile(expected, build)
    count = _checkpoint_count(root, meta["quality"])
    enabled = meta["quality"]["checkpoints_enabled"]
    labels: dict[int, str] = {}
    declarations = _declare(root, meta, labels, enabled=enabled, count=count)
    ensure(count or not require_checkpoints, "checkpoints_required")
    result = {
        "status": "observed",
        "build": build,
        "checkpoints_enabled": enabled,
        "profile_enabled": False,
        "main": Counter(),
        "checkpoints": Counter(),
    }
    for saved in (False, True):
        if saved and not count:
            continue
        scopes = set(range(count)) if saved else {None}
        scope_labels = labels if saved else None
        prefix = "checkpoint_" if saved else ""
        paths = {key: root / f"{prefix}{key}.parquet" for key in TABLES[:3]}
        for path in paths.values():
            check_scope(path, saved=saved)
        registry = _registry(paths["net_guids"], scope_labels, scopes)
        actors = _actors(paths["actors"], scope_labels, scopes)
        streams = {i: _Stream(build, actors[i], registry[i], declarations[i], saved=saved) for i in scopes}
        columns = (*_INDEX, *fields.COLUMNS) if saved else fields.COLUMNS
        for ordinal, row in selected_rows(
            paths["fields"], columns, choose=_select, text=("group_path", "field_name")
        ):
            scope = checkpoint_index(row, labels) if saved else None
            ensure(scope in scopes, "scope")
            streams[scope].read(ordinal, row)
        for stream in streams.values():
            ensure(
                stream.mode == result.setdefault("mode", stream.mode) and expected in (None, stream.mode),
                "mode_mismatch",
            )
            result["checkpoints" if saved else "main"].update(stream.finish())
        ensure(labels.keys() == set(range(count)), "scope")
    return result
