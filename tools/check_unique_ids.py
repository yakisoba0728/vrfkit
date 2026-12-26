"""Compare PlayerState UniqueId to Subject and the manifest without printing IDs.

Read a vrfkit --checkpoints export. Report counts only, separately for the
main stream and snapshots. Every selected UniqueId contributes one result.
Observers must agree with their own Subject and be absent from the player
list. Observer counts are a subset of the totals.
Use checkpoint_index to distinguish snapshots with repeated checkpoint IDs.
Exit 1 on any rejected row, when no main-stream UniqueId is checked, or when a
listed player has none verified (`unverified_players`, main stream only).
The source retains all raw windows. Keep the export and all decoded IDs private.
"""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from contextlib import closing
import json
from pathlib import Path
import re
import struct
import sys

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest
from player_identity import PLAYER_STATE_GROUPS
from replication_schema import read_declarations
from wire_bits import WireError, iter_selected, text_mask

BUILDS = frozenset(f"++Ares-Core+release-{suffix}" for suffix in (
    "11.06", "11.07", "11.08", "11.09", "11.10", "11.11", "12.00", "12.01",
    "12.02", "12.03", "12.04", "12.05", "12.06", "12.07", "12.08", "12.09",
    "12.10", "12.11", "13.00", "13.01", "13.02", "13.04", "13.05", "13.06",
    "13.08", "13.09", "13.10", "13.11", "china-13.11",
))
FIELDS = {"UniqueId": (20, 1496955607), "Subject": (23, 739601100)}
OBSERVER = "/Game/GameModes/Common/BaseObserverPlayerState.BaseObserverPlayerState_C"
OBSERVER_BUILDS = frozenset({"++Ares-Core+release-13.04"})
GROUPS = (*PLAYER_STATE_GROUPS, OBSERVER)
SHAPE = re.compile(rb"[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}")


def _string(raw, offset):
    if len(raw) < offset + 4:
        raise WireError("short_length")
    size, = struct.unpack_from("<i", raw, offset)
    start = offset + 4
    end = start + size
    if size <= 0 or end > len(raw) or raw[end - 1]:
        raise WireError("bad_string")
    return raw[start:end - 1], end


def decode(raw, bit_count):
    """Return a sensitive account string. Only the observed form is accepted."""
    if not isinstance(raw, bytes) or bit_count != 408 or len(raw) != 51 or raw[0] != 0xf8:
        raise WireError("framing")
    subsystem, offset = _string(raw, 1)
    if subsystem != b"Riot":
        raise WireError("subsystem")
    account, end = _string(raw, offset)
    if end != len(raw) or not SHAPE.fullmatch(account):
        raise WireError("account_shape")
    return account.decode("ascii")


def check_typed(account, value_str):
    """Compare the exact optional projection after checking the UUID alphabet."""
    if value_str is None:
        return
    # A canonical projection is completely determined by the verified
    # wire ID. Comparing the rendering also rejects duplicate JSON keys.
    if type(value_str) is not str or value_str != '{"prefix":248,"type":"Riot","id":"' + account + '"}':
        raise WireError("unique_id_typed")


def decode_checked(raw, bit_count, value_str):
    account = decode(raw, bit_count)
    check_typed(account, value_str)
    return account


def _no_other_typed(row, reason):
    if any(row.get(key) is not None for key in ("value_bool", "value_f64", "value_i64")):
        raise WireError(reason)


def _identity(row, declarations):
    group, name = row["group_path"], row["field_name"]
    handle, checksum = FIELDS[name]
    if (not row["actor_net_guid"] or row["object_net_guid"] is not None
            or row["handle"] != handle or row["compatible_checksum"] != checksum):
        raise WireError("field_identity")
    declared = declarations.get(row.get("checkpoint_index"))
    if declared is None or declared.members.get(group, {}).get(handle) != (name, checksum):
        raise WireError("declaration")


def _subject(row, declarations):
    _identity(row, declarations)
    _no_other_typed(row, "subject_columns")
    raw, value = row["raw_bits"], row["value_str"]
    if not isinstance(raw, bytes) or row["bit_count"] != 328 or len(raw) != 41:
        raise WireError("subject_framing")
    account, end = _string(raw, 0)
    if end != len(raw) or not SHAPE.fullmatch(account) or value != account.decode("ascii"):
        raise WireError("subject_disagreement")
    return value


def _check_stream(path, checkpoint, declarations, players, build):
    columns = ["group_path", "actor_net_guid", "object_net_guid", "field_name", "handle",
               "compatible_checksum", "raw_bits", "bit_count", "value_bool", "value_f64",
               "value_i64", "value_str"]
    if checkpoint:
        columns.append("checkpoint_index")
    groups, names = pa.array(GROUPS), pa.array(list(FIELDS))

    def mask(batch):
        match = text_mask(batch, "group_path", pc.is_in, groups)
        return pc.and_(match, text_mask(batch, "field_name", pc.is_in, names))

    subjects, by_id = defaultdict(list), defaultdict(set)
    ids = []
    selected = iter_selected(path, columns, mask, probe_columns=["group_path", "field_name"])
    with closing(selected):
        for _, row in selected:
            index, actor = row.get("checkpoint_index"), row["actor_net_guid"]
            key = (index, actor, row["group_path"])
            if row["field_name"] == "UniqueId":
                ids.append((key, row))
            else:
                try:
                    value = _subject(row, declarations)
                    by_id[index, value].add(actor)
                except WireError:
                    value = None
                subjects[key].append(value)
    reasons = Counter()
    verified = set()
    decoded = other = observer_checked = observer_verified = 0
    listed = {value for subjects_ in players.values() for value in subjects_}
    for key, row in ids:
        index, actor, group = key
        observer_checked += group == OBSERVER
        try:
            if build not in BUILDS:
                raise WireError("unvalidated_build")
            if group == OBSERVER and build not in OBSERVER_BUILDS:
                raise WireError("unvalidated_observer_build")
            if checkpoint and index is None:
                raise WireError("missing_checkpoint_index")
            _identity(row, declarations)
            _no_other_typed(row, "unique_id_columns")
            account = decode(row["raw_bits"], row["bit_count"])
            decoded += 1
            check_typed(account, row["value_str"])
            other += bool(by_id[index, account] - {actor})
            if len(subjects[key]) != 1:
                raise WireError("missing_or_ambiguous_subject")
            if account != subjects[key][0]:
                raise WireError("subject_mismatch")
            if group == OBSERVER:
                if actor in players or account in listed:
                    raise WireError("observer_in_players")
                observer_verified += 1
            elif players.get(actor) != [account]:
                raise WireError("manifest_mismatch")
            else:
                verified.add((actor, account))
        except WireError as error:
            reasons[str(error)] += 1
    return {"checked": len(ids), "decoded": decoded, "verified": len(ids) - sum(reasons.values()),
            "observer_checked": observer_checked, "observer_verified": observer_verified,
            "other_state_matches": other, "reasons": reasons}, verified


def check(export):
    manifest = load_manifest(export)
    declared = read_declarations(export, manifest, GROUPS)
    players = defaultdict(list)
    for row in manifest["players"]:
        players[row["actor_net_guid"]].append(row["subject"])
    report, verified = {}, {}
    for name in ("fields", "checkpoint_fields"):
        report[name], verified[name] = _check_stream(
            export / f"{name}.parquet", name == "checkpoint_fields", declared, players,
            manifest["replay_build"])
    report["unverified_players"] = sum(
        (row["actor_net_guid"], row["subject"]) not in verified["fields"] for row in manifest["players"])
    return report


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        report = check(args.export_dir)
    except (OSError, ValueError, KeyError, TypeError, pa.ArrowException):
        # Parse errors may quote the invalid bytes or a private filename.
        print("Could not read the export or its PlayerState declarations.", file=sys.stderr)
        return 1
    print(json.dumps(report, sort_keys=True))
    streams = (report["fields"], report["checkpoint_fields"])
    return int(any(stream["reasons"] for stream in streams) or not report["fields"]["checked"]
               or bool(report["unverified_players"]))


if __name__ == "__main__":
    raise SystemExit(main())
