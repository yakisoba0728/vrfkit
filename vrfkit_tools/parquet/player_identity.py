"""Join a manifest roster to its actual packet-ordered body history."""
from __future__ import annotations

from bisect import bisect_right
from collections import Counter, defaultdict
from collections.abc import Iterable
from dataclasses import dataclass
from operator import itemgetter
from sys import getsizeof

from ..wire import InputError, is_u32, optional_scalar, require_u32_keys
from .reader import Export, batch_records, match_labels

PLAYER_STATE_GROUPS = (
    "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C",
    "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/"
    "Swiftplay_EoRCredits_PlayerState.Swiftplay_EoRCredits_PlayerState_C",
)
GAME = tuple(path.replace("PlayerState", "GameState") for path in PLAYER_STATE_GROUPS)
FINAL_PROVENANCE = "manifest.players.character_net_guid (SpawnedCharacter)"
EARLIER_PROVENANCE = "fields.SpawnedCharacter history (earlier pawn of a manifest player)"
COLUMNS = ("time_ms", "packet_id", "actor_net_guid", "object_net_guid", "group_path", "field_name", "value_i64")
PENDING_LIMIT = 1 << 20
COUNT_KEYS = (
    "spawned_character_rows", "spawned_character_rows_other_groups", "spawned_character_rows_nested",
    "untyped_spawned_character_rows", "player_body_pawns", "non_final_spawned_character_pawns",
    "pawns_claimed_by_multiple_player_states", "conflicting_subject_pawns",
    "spawned_character_player_states_not_in_manifest", "manifest_history_disagreements",
    "manifest_characters_without_history",
)


@dataclass(frozen=True, slots=True)
class PlayerBodies:
    subjects: dict[int, str]
    provenance: dict[int, str]
    conflicts: frozenset[int]
    history: dict[int, tuple[tuple[int, int, int], ...]]
    counts: dict[str, int]


def manifest_players(info: dict) -> list[dict]:
    records = info.get("players", []) if isinstance(info, dict) else None
    if not isinstance(records, list) or any(not isinstance(r, dict) for r in records):
        raise InputError("manifest players must be a list of objects")
    return records


def manifest_subjects(info: dict) -> dict[int, str | None]:
    result = {}
    for player in manifest_players(info):
        state = player.get("actor_net_guid")
        label = player.get("subject")
        if state is not None and not is_u32(state):
            raise InputError("invalid manifest player state")
        if label is not None and not isinstance(label, str):
            raise InputError("invalid manifest subject")
        if state and result.setdefault(state, label) != label:
            raise InputError("conflicting manifest subjects for one PlayerState")
    return result


def player_bodies(info: dict, rows: Iterable[dict]) -> PlayerBodies:
    mapped = manifest_subjects(info)
    claims: dict[int, set[int]] = defaultdict(set)
    labels: dict[int, set[str]] = defaultdict(set)
    final: set[int] = set()
    entries = {}
    for p in manifest_players(info):
        actor, body, known = p.get("actor_net_guid"), p.get("character_net_guid"), p.get("character_net_guids")
        if body is not None and not is_u32(body):
            raise InputError("invalid manifest character")
        if "character_net_guids" in p and (not isinstance(known, list) or not all(map(is_u32, known))):
            raise InputError("invalid manifest character history")
        if actor:
            entries[actor] = body or None, known
            if body:
                claims[body].add(actor)
        if body:
            final.add(body)
            if p.get("subject") is not None:
                labels[body].add(p["subject"])

    stats = Counter(dict.fromkeys(COUNT_KEYS, 0))
    pending = defaultdict(list)
    for index, row in enumerate(rows):
        stats["spawned_character_rows"] += 1
        if row["group_path"] not in PLAYER_STATE_GROUPS:
            stats["spawned_character_rows_other_groups"] += 1
        elif row["object_net_guid"] is not None:
            stats["spawned_character_rows_nested"] += 1
        else:
            optional_scalar(row, "ref")
            if row["value_i64"] is None:
                stats["untyped_spawned_character_rows"] += 1
            else:
                require_u32_keys(index, row, "SpawnedCharacter", "actor_net_guid", "packet_id", "time_ms")
                pending[row["actor_net_guid"]].append((row["time_ms"], row["packet_id"], row["value_i64"]))
    history = {s: tuple(sorted(writes, key=itemgetter(1))) for s, writes in pending.items()}
    for state in entries.keys() | history.keys():
        last, listed = entries.get(state, (None, None))
        values = [v for _, _, v in history.get(state, ()) if v]
        if not values:
            stats["manifest_characters_without_history"] += int(bool(last))
            continue
        if state not in entries:
            stats["spawned_character_player_states_not_in_manifest"] += 1
        elif last != values[-1] or (listed is not None and listed != list(dict.fromkeys(values[::-1]))[::-1]):
            stats["manifest_history_disagreements"] += 1
        for body in set(values):
            claims[body].add(state)
            if mapped.get(state) is not None:
                labels[body].add(mapped[state])
    conflicts, bodies = set(), {}
    for pawn in labels.keys() | claims.keys():
        multiple, clash = len(claims[pawn]) > 1, len(labels[pawn]) > 1
        stats["pawns_claimed_by_multiple_player_states"] += multiple
        stats["conflicting_subject_pawns"] += clash
        if multiple or clash:
            conflicts.add(pawn)
        elif labels[pawn]:
            bodies[pawn] = next(iter(labels[pawn]))
    stats["player_body_pawns"] = len(bodies)
    stats["non_final_spawned_character_pawns"] = len(bodies.keys() - final)
    provenance = {p: FINAL_PROVENANCE if p in final else EARLIER_PROVENANCE for p in bodies}
    return PlayerBodies(bodies, provenance, frozenset(conflicts), history, dict(stats))


def load_player_bodies(export_dir, manifest=None):
    source = Export.open(export_dir) if manifest is None else Export(export_dir, manifest)
    return player_bodies(source.info, (row for _, row in source.fields(["SpawnedCharacter"], columns=COLUMNS)))


class PendingBodies:
    """Share a wider field scan, with a bounded cache and a streaming fallback."""

    def __init__(self):
        self._remaining = PENDING_LIMIT
        self._rows: list[dict] = []

    def append(self, row: dict) -> None:
        if self._remaining < 0:
            return
        reduced = {key: row[key] for key in COLUMNS}
        self._remaining -= getsizeof(reduced) + sum(map(getsizeof, reduced.values()))
        if self._remaining < 0:
            self._rows.clear()
        else:
            self._rows.append(reduced)

    def observe(self, select):
        """Collect body writes without removing overlapping evidence from a view."""
        import pyarrow.compute as pc

        spawns = match_labels("field_name", ["SpawnedCharacter"])

        def choose(batch):
            if self._remaining >= 0:
                hits = pc.indices_nonzero(spawns(batch))
                if len(hits):
                    for row in batch_records(batch.select(COLUMNS).take(hits)):
                        self.append(row)
                        if self._remaining < 0:
                            break
            return select(batch)

        return choose

    def resolve(self, source: Export) -> PlayerBodies:
        if self._remaining < 0:
            return load_player_bodies(source.root, source.info)
        return player_bodies(source.info, self._rows)


def owner_history(writes, bodies):
    for sequence in writes.values():
        sequence.sort(key=itemgetter(0))

    def at(actor, position, counts):
        entries = writes.get(actor, ())
        end = bisect_right(entries, position, key=itemgetter(0))
        if not end:
            counts["records without an owner write"] += 1
            return None, None
        pawn = entries[end - 1][1]
        if not pawn:
            counts["records whose owner is null" if pawn is None else "records whose owner is zero"] += 1
            return None, None
        subject = bodies.get(pawn)
        counts["records whose owner is not a player body"] += subject is None
        return pawn, subject

    return at
