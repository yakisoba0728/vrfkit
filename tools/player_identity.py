"""Player bodies from the whole `SpawnedCharacter` history, not its last value.

Only `SpawnedCharacter` proves a body: `PossessedCharacter`, `Owner`,
`Instigator` and a pawn's own `PlayerState` can name a device (Astra's
`Rift_TargetingForm_PC_C` carries the player's PlayerState).

The manifest's `character_net_guid` is the last non-zero value, so it drops a
pre-reconnect pawn (docs/DATA.md, "Player identity": 1510 -> 0 -> 45530); its
`character_net_guids` lists every pawn, and this history must reproduce it
(`manifest_history_disagreements`). The rule is as static:
a pawn named by exactly one PlayerState is that player's body for the whole
export. Not time-scoped: 347 effect rows on 24 pawns share the naming write's
`time_ms` but precede it by packet id (the spawn tick).
"""

from __future__ import annotations

import bisect
from collections import defaultdict
from dataclasses import dataclass
from operator import itemgetter
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest
from export_scan import is_u32
from wire_bits import FIELDS, VALUE_COLUMNS, PendingTuples, iter_selected, optional_scalar, text_mask

#: The PlayerState classes that replicate `SpawnedCharacter`: Bomb, and the
#: Swiftplay alias `GROUP_ALIASES` in crates/vrf-decode/src/overlay.rs maps to
#: it (test_player_identity.py fails on an alias this tuple lacks).
PLAYER_STATE_GROUPS = (
    "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C",
    "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/"
    "Swiftplay_EoRCredits_PlayerState.Swiftplay_EoRCredits_PlayerState_C",
)

#: Provenance of the manifest's own `character_net_guid`, byte-identical to
#: what records labelled before this module carry.
FINAL_PROVENANCE = "manifest.players.character_net_guid (SpawnedCharacter)"
#: Provenance of a body the manifest dropped: an earlier non-zero value.
EARLIER_PROVENANCE = "fields.SpawnedCharacter history (earlier pawn of a manifest player)"

COUNT_KEYS = (
    "spawned_character_rows", "spawned_character_rows_other_groups",
    "spawned_character_rows_nested", "untyped_spawned_character_rows",
    "player_body_pawns", "non_final_spawned_character_pawns",
    "pawns_claimed_by_multiple_player_states", "conflicting_subject_pawns",
    "spawned_character_player_states_not_in_manifest", "manifest_history_disagreements",
    "manifest_characters_without_history",
)

PENDING_LIMIT = 1 << 20
_COLUMNS = ["time_ms", "packet_id", "actor_net_guid", "object_net_guid",
            "group_path", "field_name", "value_i64"]


@dataclass(frozen=True)
class PlayerBodies:
    """Every pawn a `SpawnedCharacter` proves, joined to one subject.

    `subjects` holds only unambiguous bodies; a pawn claimed by two
    PlayerStates or two subjects is in `conflicts` instead, never guessed.
    """

    subjects: dict
    provenance: dict
    conflicts: frozenset
    history: dict
    counts: dict


def _mask(batch):
    return text_mask(batch, "field_name", pc.equal, "SpawnedCharacter")


def actor_references(export, *extra, channel=False, full=False):
    """Read references in physical order. Full evidence requires the entire wire projection."""
    columns = [*_COLUMNS, "channel_index"] if channel else _COLUMNS
    optional = ("raw_bits", "bit_count", *VALUE_COLUMNS[1:])
    if full:
        columns, optional = FIELDS, ()
    names = pa.array(["SpawnedCharacter", "Owner", "Instigator", *extra])
    # Owner writes are dense. Stream once in half-sized batches to bound the raw windows.
    return iter_selected(export / "fields.parquet", [*columns, *optional],
                         lambda batch: text_mask(batch, "field_name", pc.is_in, names),
                         batch_size=32768, require_columns=columns, fill_missing=optional)


def pending_bodies(limit_bytes=None):
    """The standalone SpawnedCharacter selection, for a wider shared scan."""
    limit = PENDING_LIMIT if limit_bytes is None else limit_bytes
    return PendingTuples(_mask, _COLUMNS, limit_bytes=limit)


def spawned_character_rows(fields_path: Path) -> list[dict]:
    """Every `SpawnedCharacter` row of a main `fields.parquet`, any group."""
    # Streamed in batches: a filtered table read decodes whole row groups of
    # every column (146 MB for the 10 rows a 61 MB replay has).
    return [row for _, row in iter_selected(
        fields_path, _COLUMNS, _mask, probe_columns=["field_name"])]


def manifest_players(manifest: dict) -> list[dict]:
    """Older exports can omit the roster. A present roster must be a list of objects."""
    if not isinstance(manifest, dict):
        raise ValueError("manifest.json must contain a JSON object")
    players = manifest.get("players", [])
    if not isinstance(players, list) or any(not isinstance(p, dict) for p in players):
        raise ValueError("manifest players must be a list of objects")
    return players


def _state_subject(player):
    state = player.get("actor_net_guid")
    if state is not None and not is_u32(state):
        raise ValueError("manifest player actor_net_guid must be a u32")
    subject = player.get("subject")
    if subject is not None and not isinstance(subject, str):
        raise ValueError("manifest player subject must be a string or null")
    return state, subject


def manifest_subjects(manifest: dict) -> dict[int, str | None]:
    """Index direct PlayerState joins. A null NetGUID cannot identify a player."""
    subjects = {}
    for player in manifest_players(manifest):
        state, subject = _state_subject(player)
        if not state:
            continue
        if state in subjects and subjects[state] != subject:
            raise ValueError("conflicting manifest subjects for one PlayerState")
        subjects[state] = subject
    return subjects


def _player_identity(player):
    """Allow absent legacy identifiers, but never coerce them into another player's keys."""
    state, subject = _state_subject(player)
    character = player.get("character_net_guid")
    if character is not None and not is_u32(character):
        raise ValueError("manifest player character_net_guid must be a u32")
    bodies = player.get("character_net_guids")
    if "character_net_guids" in player and (not isinstance(bodies, list) or not all(map(is_u32, bodies))):
        raise ValueError("manifest player character_net_guids must be a list of u32 values")
    return state or None, character or None, subject, bodies


def _spawn_history(rows, counts):
    """Each PlayerState's `(time_ms, packet_id, pawn)` writes."""
    history = defaultdict(list)
    for ordinal, row in enumerate(rows):
        counts["spawned_character_rows"] += 1
        if row["group_path"] not in PLAYER_STATE_GROUPS:
            counts["spawned_character_rows_other_groups"] += 1
            continue
        if row["object_net_guid"] is not None:
            counts["spawned_character_rows_nested"] += 1
            continue
        value = row["value_i64"]
        if value is not None and not is_u32(value):
            raise ValueError(f"SpawnedCharacter is not a u32 NetGUID: {value!r}")
        if "raw_bits" in row:  # actor_references carries a full projection
            optional_scalar(row, "ref")
        if value is None:
            counts["untyped_spawned_character_rows"] += 1
            continue
        for key in ("actor_net_guid", "packet_id", "time_ms"):
            if not is_u32(row[key]):
                raise ValueError(f"SpawnedCharacter {key} must be a u32")
        history[row["actor_net_guid"]].append((row["packet_id"], ordinal, row["time_ms"], value))
    # Packet order, not time: a non-finite frame exports time_ms 0.
    return {state: tuple((t, p, v) for p, _, t, v in sorted(writes))
            for state, writes in history.items()}


def _roster(manifest):
    """The manifest's own claims: `{state: (subject, pawn, pawn list)}`, the
    final pawns, and the states and subjects that name each of them."""
    entries, finals = {}, set()
    states, subjects = defaultdict(set), defaultdict(set)
    for player in manifest_players(manifest):
        state, character, subject, listed = _player_identity(player)
        if state is not None:
            entries[state] = (subject, character, listed)
        if character:
            finals.add(character)
            if subject is not None:
                subjects[character].add(subject)
            if state is not None:
                states[character].add(state)
    return entries, finals, states, subjects


def _claim_history(history, entries, states, subjects, counts):
    """Add every history pawn to the claims and count where the manifest differs."""
    for state, writes in history.items():
        named = [value for _, _, value in writes if value]
        if not named:
            continue
        subject, final, listed = entries.get(state, (None, None, None))
        if state not in entries:
            # The manifest lists only PlayerStates whose Subject arrived; a
            # pawn of any other has no subject to join, so it stays unlabelled.
            counts["spawned_character_player_states_not_in_manifest"] += 1
        elif final != named[-1] or listed not in (None, list(dict.fromkeys(reversed(named)))[::-1]):
            # The manifest's list is ordered by each pawn's last write.
            counts["manifest_history_disagreements"] += 1
        for pawn in set(named):
            states[pawn].add(state)
            if subject is not None:
                subjects[pawn].add(subject)
    for state, (_, character, _) in entries.items():
        if character and not any(value for _, _, value in history.get(state, ())):
            counts["manifest_characters_without_history"] += 1


def _resolve_claims(states, subjects, counts):
    """`({pawn: its one subject}, pawns claimed twice)`."""
    bodies, conflicts = {}, set()
    for pawn in states.keys() | subjects.keys():
        if len(states[pawn]) > 1:
            counts["pawns_claimed_by_multiple_player_states"] += 1
        if len(subjects[pawn]) > 1:
            counts["conflicting_subject_pawns"] += 1
        if len(states[pawn]) > 1 or len(subjects[pawn]) > 1:
            conflicts.add(pawn)
        elif subjects[pawn]:
            bodies[pawn] = next(iter(subjects[pawn]))
    return bodies, frozenset(conflicts)


def player_bodies(manifest: dict, rows: list[dict]) -> PlayerBodies:
    """Join `SpawnedCharacter` rows and manifest players into bodies.

    A roster giving one PlayerState two subjects is a ValueError, as in
    `manifest_subjects`.
    """
    manifest_subjects(manifest)
    counts = dict.fromkeys(COUNT_KEYS, 0)
    history = _spawn_history(rows, counts)
    entries, finals, states, subjects = _roster(manifest)
    _claim_history(history, entries, states, subjects, counts)
    bodies, conflicts = _resolve_claims(states, subjects, counts)
    provenance = {pawn: FINAL_PROVENANCE if pawn in finals else EARLIER_PROVENANCE
                  for pawn in bodies}
    counts["player_body_pawns"] = len(bodies)
    counts["non_final_spawned_character_pawns"] = sum(
        value == EARLIER_PROVENANCE for value in provenance.values())
    return PlayerBodies(bodies, provenance, conflicts, history, counts)


def load_player_bodies(export_dir: Path, manifest: dict | None = None, *, pending=None) -> PlayerBodies:
    """`player_bodies` for one export directory."""
    if manifest is None:
        manifest = load_manifest(export_dir)
    path = export_dir / "fields.parquet"
    rows = (spawned_character_rows(path) if pending is None else
            [row for _, row in pending.dict_rows(path)])
    return player_bodies(manifest, rows)


def owner_history(writes, bodies):
    """Look up an actor's owner through a packet or a (packet, ordinal) key.

    Equal keys keep file order. A clear or a null supersedes the last owner.
    """
    position_of = itemgetter(0)
    for history in writes.values():
        history.sort(key=position_of)

    def holder(actor, position, counts):
        history = writes.get(actor, ())
        at = bisect.bisect_right(history, position, key=position_of) - 1
        if at < 0:
            counts["records without an owner write"] += 1
            return None, None
        owner = history[at][1]
        if not owner:
            counts["records whose owner is null" if owner is None else "records whose owner is zero"] += 1
            return None, None
        subject = bodies.get(owner)
        counts["records whose owner is not a player body"] += subject is None
        return owner, subject

    return holder
