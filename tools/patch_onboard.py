#!/usr/bin/env python3
"""Compare two vrfkit exports, manifest snapshots or replays without admitting a build.

A snapshot uses the manifest keys replay_build and net_field_export_groups.
Optional checkpoint_export_groups uses the same shape. Each field can add
field_type. Optional observations are class_paths, enum_codes (checksum and
code), and unparsed (group_path, field_name, handle). Never publish input
strings outside the repository vocabulary. Unknown names use stable tags.
"""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from contextlib import redirect_stderr
from dataclasses import dataclass, field
from functools import cache, lru_cache
import hashlib
from io import StringIO
import json
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile
from typing import NamedTuple

import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

import ability_classes
import armor_wire
import atomic_io
import blind_manager
from check_checksum_types import Resolver
import continuous_effects
import equippable_table
import export_scan as scan
import extract_ground_volumes as ground
import extract_round_participants as participants
import extract_wall_paths as walls
import input_event
import inventory_slots as slots
import match_results
import phase_clocks as phase
import summary_counters
import team_state
import temporary_sections
import temporary_signatures as temporary
from wire_bits import InputError, WireError, array_window

PREFIX = scan.RELEASE_PREFIX
BRANCH = re.compile(re.escape(PREFIX) + r"(china-)?((?:0|[1-9][0-9]{0,2})\.[0-9]{2})")
STREAMS = ("main", "checkpoint")
CRATES = Path(__file__).resolve().parents[1] / "crates"
CNC = "_ClassNetCache"
OWNER = "/Script/ShooterGame.OwnerExclusivePlayerInfo"
MONEY = "/Script/ShooterGame.MoneyManagementComponent"
PURCHASE = "/Script/ShooterGame.PurchasedItemComponent"
MOVE = "ReplaysClientReceiveRemoteCharacterUpdatesSingleArrayNoAutonomous"
MOVE_PARAMS = "/Script/ShooterGame.ReplayPlayerController:" + MOVE
MAPS = {f"/Game/Maps/{name}/{name}" for name in
        "Ascent Bonsai Canyon Duality Foxtrot Infinity Jam Juliett Pitt Plummet Port Rook Triad".split()}
CATALOG = (set(ability_classes.ABILITY_CLASSES) | set(ability_classes.CHARACTER_CLASSES)
           | set(equippable_table.EQUIPPABLE_BY_PATH) | set(equippable_table.ARMOR_BY_PATH)
           | set(team_state.GAME))


def uint(value):
    if not scan.is_u32(value):
        raise ValueError("invalid unsigned integer")
    return value


def word(value):
    if not isinstance(value, str) or not value or re.search(r"[\ud800-\udfff]", value):
        raise ValueError("invalid declaration")
    return value


@cache
def enums():
    """Read the same observed sets as wire::enums, rejecting partial parses."""
    source = (CRATES / "vrfkit/src/wire/enums/signatures.rs").read_text(encoding="utf-8")
    body = source.split("signatures! {", 1)[1].split("}", 1)[0]
    result = {}
    for row in body.strip().splitlines():
        if not row.strip():
            continue
        crc, name, _, _, width, _, codes = row.strip().removeprefix("(").removesuffix("),").split(", ")
        observed = set()
        for part in codes.split(" | "):
            limits = part.split("..=")
            observed.update(range(int(limits[0]), int(limits[-1]) + 1))
        if not observed or int(crc) in result or max(observed) >= 1 << int(width):
            raise ValueError("invalid enum table")
        result[int(crc)] = (name.strip('"'), int(width), observed)
    if not result:
        raise ValueError("empty enum table")
    return result


class Decl(NamedTuple):
    group: str
    name: str
    handle: int
    crc: int
    kind: str = ""


@dataclass
class Sample:
    branch: str
    count: int = 1
    versions: set = field(default_factory=set)
    changelists: set = field(default_factory=set)
    protocols: set = field(default_factory=set)
    groups: set = field(default_factory=set)
    fields: set = field(default_factory=set)
    classes: set = field(default_factory=set)
    maps: set = field(default_factory=set)
    codes: set = field(default_factory=set)
    raw: set = field(default_factory=set)
    missing: set = field(default_factory=set)
    issues: set = field(default_factory=set)
    blinds: set = field(default_factory=set)
    witnesses: set = field(default_factory=set)
    conflicts: set = field(default_factory=set)
    bookmarks: int = 0

    def merge(self, other):
        if self.branch != other.branch:
            raise ValueError("mixed branches")
        self.count += other.count
        self.bookmarks += other.bookmarks
        for key, value in vars(self).items():
            if isinstance(value, set):
                value.update(getattr(other, key))

    def describe(self):
        match = BRANCH.fullmatch(self.branch)
        modes = [label for path, label in zip(team_state.GAME, ("bomb", "swiftplay"))
                 if path in self.classes or any(g in (path, path + CNC) for _, g, _ in self.groups)]
        return dict(branch=self.branch or None, patch=match[2] if match else None,
                    region=("china" if match[1] else "global") if match else "unknown",
                    registered=self.branch in scan.SAMPLED_29, samples=self.count,
                    modes=modes or ["unknown"], engine_versions=sorted(self.versions),
                    changelists=sorted(self.changelists), protocols=sorted(self.protocols),
                    missing=sorted(self.missing), issues=sorted(self.issues), conflicts=sorted(self.conflicts),
                    bookmarks=self.bookmarks, blind_sizes=sorted(self.blinds))


def metadata(doc):
    header = doc.get("header", doc)
    version = header.get("replay_version")
    if isinstance(version, dict):
        branch = version.get("branch")
        if "replay_build" in doc and doc["replay_build"] != branch:
            raise ValueError("conflicting build identifiers")
        change = version.get("changelist")
        version = ".".join(str(uint(version[k])) for k in ("major", "minor", "patch"))
    else:
        branch = header.get("replay_build")
        change = header.get("replay_changelist")
    s = Sample(branch if isinstance(branch, str) and BRANCH.fullmatch(branch) else "")
    if isinstance(version, str) and re.fullmatch(r"[0-9]{1,5}(?:\.[0-9]{1,5}){2}", version):
        s.versions.add(version)
    if change is not None:
        s.changelists.add(uint(change))
    keys = ("network_version" if "header" in doc else "header_network_version",
            "engine_network_protocol_version", "game_network_protocol_version")
    if all(k in header for k in keys):
        s.protocols.add(tuple(uint(header[k]) for k in keys))
    for item in header.get("level_names_and_times", []):
        name = word(item["name"]).split("?", 1)[0]
        if name and name not in MAPS:
            s.maps.add(name)
    return s


def inspect_quality(s, doc):
    """Retain only allowlisted failure names. A final cache can hide earlier replacements."""
    quality = doc.get("quality", {})
    for stream in STREAMS:
        cp = stream == "checkpoint"
        scope = (quality.get("checkpoints") or {}) if cp else quality
        source = scope if cp else doc
        for failure in ("dropped_field_exports", "replaced_export_groups", "renamed_field_exports"):
            key = "checkpoint_" + failure if cp else failure
            if key in source and uint(source[key]):
                s.issues.add(stream + "_" + failure)
        net, sink = scope.get("net", {}), scope.get("sink", {})
        for counters, keys in ((net, summary_counters.NET_ZERO), (sink, summary_counters.SINK_ZERO),
                               (sink, summary_counters.CHECKPOINT_SINK_ZERO if cp else ())):
            for key in keys:
                if key not in counters:
                    continue
                if not summary_counters.is_u64_count(counters[key]):
                    raise ValueError("invalid quality count")
                if counters[key]:
                    s.issues.add(stream + "_" + key)
        if net.get("rpc_stream_failures", 0) != net.get("unresolved_rpc_payloads_preserved", 0):
            s.issues.add(stream + "_rpc_preservation_mismatch")


def add_groups(s, stream, groups):
    if groups is None:
        s.missing.add(stream + "_declarations")
        return
    seen_paths = set()
    for raw, (path, fields) in zip(groups, scan.declaration_groups({"net_field_export_groups": groups}), strict=True):
        if path in seen_paths:
            s.issues.add("duplicate_group")
        seen_paths.add(path)
        size = uint(raw["declared_slots"]) if "declared_slots" in raw else None
        s.groups.add((stream, path, size))
        seen = set()
        for f, (h, name, crc) in zip(fields, scan.declaration_members(fields), strict=True):
            if (size is not None and h >= size) or ("slot" in f and uint(f["slot"]) != h):
                s.issues.add("invalid_slot")
            if h in seen:
                s.issues.add("duplicate_handle")
            seen.add(h)
            kind = f.get("field_type")
            s.fields.add((stream, Decl(path, word(name), h, crc, word(kind) if kind is not None else "")))
    witness(s, stream, (f for key, f in s.fields if key == stream))


def witness(s, stream, fields):
    """A route must have a complete declaration witness in one physical scope."""
    present = set()
    for f in fields:
        if f.group == MOVE_PARAMS and f.handle not in (1, 2, 3) and f[:4] != (
                MOVE_PARAMS, "bIsReplayFastForwardImportant", 0, 3506147445):
            s.conflicts.add("movement")
        if f.group == blind_manager.GROUP and f.handle not in blind_manager.MEMBERS:
            s.conflicts.add("ActiveBlinds")
        present.add(f[:4])
        present.add((f.group, f.name, -1, f.crc))
    for name, spec in profiles(s.branch).items():
        if name.startswith("ground_") and not name.endswith("_" + stream):
            continue
        if spec.enabled and spec.required and all(f[:4] in present for f in spec.required):
            s.witnesses.add((stream, name))


def checkpoints(s, directory):
    try:
        pair = scan.checkpoint_pair(directory, ValueError("incomplete checkpoint tables"))
    except ValueError:
        s.issues.add("incomplete_checkpoint_pair")
        s.missing.add("checkpoint_declarations")
        return
    if not pair:
        s.missing.add("checkpoint_declarations")
        return
    with pq.ParquetFile(pair[0]) as source:
        sizes = source.read(columns=["declared_slots"], use_threads=False)
        indexed = "path_name_index" in source.schema_arrow.names
    with pq.ParquetFile(pair[1]) as source:
        if indexed != ("path_name_index" in source.schema_arrow.names):
            s.issues.add("incomplete_path_indices")
        indexed = indexed and "path_name_index" in source.schema_arrow.names
        extras = source.read(columns=["field_type", "slot"], use_threads=False)
    groups, fields = scan.read_checkpoint_declarations(*pair, path_index=indexed)
    if "declared_slots" in sizes.column_names:
        groups = groups.append_column("size", sizes["declared_slots"])
        for path, size in distinct(groups, ["group_path", "size"]):
            s.groups.add(("checkpoint", word(path), uint(size)))
    else:
        s.groups.update(("checkpoint", word(p), None) for p in pc.unique(groups["group_path"]).to_pylist())
    for col in extras.column_names:
        values = extras[col]
        fields = fields.append_column(col, values.cast(pa.string()) if col == "field_type" else values)
    joined, _ = scan.join_checkpoint_declarations(groups, fields)
    if joined["group_path"].null_count or any(t[k].null_count for t in (groups, fields)
                                             for k in scan.CHECKPOINT_KEYS):
        raise ValueError("orphan checkpoint declaration")
    if indexed and (joined["path_name_index"].null_count or joined["group_path_index"].null_count
                    or pc.any(pc.not_equal(joined["path_name_index"], joined["group_path_index"])).as_py()):
        s.issues.add("checkpoint_index_conflict")
    # Native checkpoint decoding rejects a populated slot claiming a different
    # wire handle. Apply the same rule to independently supplied exports.
    if "slot" in joined.column_names:
        slot = joined["slot"]
        if (not pa.types.is_integer(slot.type) or slot.null_count
                or pc.any(pc.not_equal(slot, joined["handle"])).as_py()):
            s.issues.add("invalid_slot")
    if "size" in joined.column_names and pc.any(pc.greater_equal(joined["handle"], joined["size"])).as_py():
        s.issues.add("invalid_slot")
    if len(groups.group_by(["checkpoint_index", "group_path"], use_threads=False).aggregate([])) != len(groups):
        s.issues.add("duplicate_group")
    if len(fields.group_by([*scan.CHECKPOINT_KEYS, "handle"], use_threads=False).aggregate([])) != len(fields):
        s.issues.add("duplicate_handle")
    watch = {f.group for spec in profiles(s.branch).values() for f in spec.required}
    selected = joined.filter(pc.is_in(joined["group_path"], value_set=pa.array(sorted(watch), type=pa.string())))
    keys = ["group_path", "rendered_name", "handle", "compatible_checksum"]
    scopes = defaultdict(list)
    for index, path, name, h, crc in zip(*(selected[k].to_pylist() for k in ["checkpoint_index", *keys])):
        scopes[index].append(Decl(path, name, h, crc))
    for rows in scopes.values():
        witness(s, "checkpoint", rows)
    if "field_type" in joined.column_names:
        keys.append("field_type")
    for path, name, h, crc, *kind in distinct(joined, keys):
        s.fields.add(("checkpoint", Decl(word(path), word(name), uint(h), uint(crc),
                                         word(kind[0]) if kind and kind[0] is not None else "")))


def distinct(table, keys):
    unique = table.group_by(keys, use_threads=False).aggregate([])
    return zip(*(unique[k].to_pylist() for k in keys))


def bookmark_ok(row):
    name = b"EReplayEventGroup::Bookmark\0"
    data = row["raw_payload"]
    return (row["metadata"] == "" and row["time1"] == row["time2"]
            and isinstance(data, bytes) and len(data) == row["payload_size"] == 53 + len(name)
            and data[:8] == struct.pack("<II", 12, 37)
            and re.fullmatch(rb"[\da-fA-F]{8}(?:-[\da-fA-F]{4}){3}-[\da-fA-F]{12}\0", data[8:45])
            and data[45:-4] == struct.pack("<I", len(name)) + name
            and abs(struct.unpack("<f", data[-4:])[0] * 1000 - row["time1"]) <= 1.001)


def blind_shape(s, data, width):
    try:
        (size, changed, leaves), extra = array_window(data, width, set(range(3, 12)), canonical=True)
        s.blinds.add(size)
        if blind_manager.shape_issue(size, changed, extra, build=s.branch, leaves=leaves):
            s.issues.add("blind_shape")
    except (InputError, WireError):
        s.issues.add("blind_shape")


def observations(s, stream, source):
    """Bound memory by batch. Retain signatures only, never parameter values."""
    columns = ["group_path", "field_name", "handle", "compatible_checksum", "bit_count",
               "raw_bits", "value_i64", "value_bool", "value_str", "value_f64"]
    known = pa.array(list(enums()), type=pa.uint32())
    if not set(columns) <= set(source.schema_arrow.names):
        s.missing.add(stream + "_observations")
        return
    for batch in source.iter_batches(columns=columns, use_threads=False):
        crc, names = batch["compatible_checksum"], batch["field_name"]
        enum_mask = pc.is_in(crc, value_set=known)
        for row in batch.select(columns[1:7]).filter(enum_mask).to_pylist():
            key = row["compatible_checksum"]
            name, width, _ = enums()[key]
            actual = (row["field_name"] or "").split(".")[-1]
            if actual not in (name, {"Role": "215", "RemoteRole": "216", "Team": "241"}.get(name)) and not (
                    key in (4228208913, 2267879547) and actual.startswith(name + "_")):
                continue
            value = row["value_i64"]
            if value is None and row["bit_count"] == width and len(row["raw_bits"] or b"") == 1:
                value = row["raw_bits"][0]
            if type(value) is int and 0 <= value <= 255:
                s.codes.add((key, value))
        blind = pc.equal(names, "ActiveBlinds")
        for row in batch.select(["group_path", "raw_bits", "bit_count"]).filter(blind).to_pylist():
            if row["group_path"] == blind_manager.GROUP:
                blind_shape(s, row["raw_bits"], row["bit_count"])
        # Raw-only parents include intentionally retained windows. They are
        # candidates for review, not necessarily a failed decode.
        raw = pc.greater(batch["bit_count"], 0)
        for key in columns[6:]:
            raw = pc.and_(raw, pc.is_null(batch[key]))
        raw = pc.or_(raw, pc.fill_null(pc.starts_with(names.cast(pa.string()), "__vrfkit_"), False))
        table = pa.Table.from_batches([batch.select(columns[:4]).filter(raw)])
        for group, name, handle, checksum in distinct(table, columns[:4]):
            s.raw.add((stream, word(group), name or "", uint(handle), uint(checksum) if checksum is not None else -1))


def from_export(directory, doc):
    s = metadata(doc)
    inspect_quality(s, doc)
    add_groups(s, "main", doc.get("net_field_export_groups"))
    if directory:
        checkpoints(s, directory)
    else:
        add_groups(s, "checkpoint", doc.get("checkpoint_export_groups"))
        names = doc.get("class_paths", [])
        if not isinstance(names, list):
            raise ValueError("invalid class list")
        s.classes.update(word(p) for p in names)
        for item in doc.get("enum_codes", []):
            if uint(item["code"]) > 255:
                raise ValueError("invalid enum code")
            s.codes.add((uint(item["checksum"]), item["code"]))
        for item in doc.get("unparsed", []):
            stream = item.get("stream", "main")
            if stream not in STREAMS:
                raise ValueError("invalid raw stream")
            checksum = item.get("compatible_checksum")
            s.raw.add((stream, word(item["group_path"]), word(item["field_name"]), uint(item["handle"]),
                       uint(checksum) if checksum is not None else -1))
    for key in ("actors", "checkpoint_actors", "fields", "checkpoint_fields", "events"):
        if not directory or not (directory / (key + ".parquet")).is_file():
            s.missing.add(key)
            continue
        with pq.ParquetFile(directory / (key + ".parquet")) as source:
            if key.endswith("actors"):
                actors = source.read(columns=["class_path", "actor_net_guid", "event"], use_threads=False)
                if "actor_net_guid" in actors.column_names:
                    ids = actors["actor_net_guid"]
                    actors = actors.filter(pc.and_(pc.greater(ids, 0), pc.equal(pc.bit_wise_and(ids, 1), 0)))
                if "event" in actors.column_names:
                    actors = actors.filter(pc.equal(actors["event"], "open"))
                paths = actors["class_path"]
                s.classes.update(word(p) for p in pc.unique(paths).to_pylist() if p)
            elif key.endswith("fields"):
                observations(s, "checkpoint" if key.startswith("checkpoint") else "main", source)
            else:
                table = source.read(columns=["group", "metadata", "time1", "time2", "payload_size", "raw_payload"],
                                    use_threads=False)
                for row in table.filter(pc.equal(table["group"], "bookmark")).to_pylist():
                    s.bookmarks += 1
                    if not bookmark_ok(row):
                        s.issues.add("bookmark_layout")
    expected_sizes = {
        MOVE_PARAMS: (6, "movement"), blind_manager.GROUP: (15, "ActiveBlinds"),
        armor_wire.BASIC + CNC: (3, "armor_rpc"), armor_wire.sig.DAMAGE[1].path: (2, "armor_rpc"),
        armor_wire.sig.LIFE.path: (3, "armor_rpc"), armor_wire.NATIVE + CNC: (3, "armor_native"),
    }
    for _, group, size in s.groups:
        if size is not None and group in expected_sizes and size != expected_sizes[group][0]:
            s.conflicts.add(expected_sizes[group][1])
    if "armor_rpc" in s.conflicts:
        s.conflicts.add("armor_native")
    return s


def read(path, exe=None):
    if path.is_dir():
        return from_export(path, atomic_io.load_manifest(path))
    if path.suffix.lower() != ".vrf":
        doc = atomic_io.strict_json_loads(path.read_text(encoding="utf-8"))
        if not isinstance(doc, dict):
            raise ValueError("invalid snapshot")
        return from_export(None, doc)
    if not exe:
        raise ValueError("replay requires executable")
    if isinstance(exe, Path) and exe.is_file():
        exe = exe.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="patch-") as private:
        out = Path(private) / "export"
        path = path.resolve(strict=True)
        original = atomic_io.file_stamp(path)
        run = subprocess.run([exe, "inspect", path, "--json", "--redact-identifiers"],
                             check=True, capture_output=True)
        header = metadata(atomic_io.strict_json_loads(run.stdout))
        # Never substitute a historical branch or bypass the reader's gate.
        run = subprocess.run([exe, "export", path, "--out", out, "--checkpoints", "--low-resource"],
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        if atomic_io.file_stamp(path) != original:
            raise ValueError("input changed during inspection")
        if run.returncode:
            header.issues.add("export_unavailable")
            header.missing.update(("main_declarations", "checkpoint_declarations", "actors",
                                   "checkpoint_actors", "fields", "checkpoint_fields", "events"))
            return header
        sample = from_export(out, atomic_io.load_manifest(out))
        if (sample.branch, sample.versions, sample.changelists, sample.protocols) != (
                header.branch, header.versions, header.changelists, header.protocols):
            raise ValueError("inconsistent export")
        return sample


@cache
def overlay():
    return Resolver.from_repo()


@cache
def public_words():
    # Only spellings already shipped in this checkout may leave the tool.
    resolver = overlay()
    words = {v for pair in resolver.entries for v in pair}
    words.update(resolver.entries.values())
    words.update(resolver.checksums.values())
    words.update(resolver.scoped.values())
    words.update(name for name, _, _ in enums().values())
    words.update({"Float", "Int32", "Bool", "Raw", "ObjectNetGuid", MOVE, MOVE_PARAMS,
                  "RemoteCharacterUpdates", "ComponentDataStream", "ShooterCharacterNetGuidValue",
                  "bIsReplayFastForwardImportant", "MulticastSetPath", "NetworkedProjectilePath",
                  "MulticastResetForRespawn", "MulticastReceivePlayerResurrectEvent",
                  "ItemSlots", "SlotModifiers", "TrackedRewards", "ActiveBlinds", "RoundInfos",
                  "TeamEconomy", "RoundResults", "LifeChangeEvents", "FragmentInfo",
                  "MulticastNotifySetLife", "MulticastSetNewDamageOwner", "MulticastClearDamageOwner",
                  ground.REP_LAYOUT_TAIL, ground.UNRESOLVED_CNC})
    words.update(temporary.ROUTES)
    words.update(walls.PATHS | walls.ARGUMENTS | walls.HEADS)
    words.update(r.function for r in walls.ROUTES.values())
    for branch in scan.SAMPLED_29:
        for route in profiles(branch).values():
            for f in route.required:
                words.update((f.group, f.name))
    return {w for w in words if not re.search(
        r"(?i)[a-f0-9]{24,}|[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}|[\r\n#]|\.vrf", w)
        and (not w.startswith("/") or w.startswith(("/Game/", "/Script/")))}


def tag(value):
    return "ref-" + hashlib.sha256(value.encode("utf-8")).hexdigest()[:20]


def public(value):
    return value if value in public_words() else tag(value)


def describe_field(f):
    if not f:
        return None
    inferred = overlay().resolve(f.group, f.name, f.handle, f.crc)[0]
    return dict(handle=f.handle, compatible_checksum=f.crc, field_type=public(f.kind) if f.kind else None,
                overlay_type=public(inferred) if inferred else None)


def pair_fields(before, after):
    """Pair repeated names by wire identity first, then by slot, never by iteration order."""
    left, right = sorted(before), sorted(after)
    for key in (lambda f: (f.crc, f.kind), lambda f: f.crc, lambda f: f.handle, lambda f: None):
        remaining = []
        buckets = defaultdict(list)
        for f in reversed(right):
            buckets[key(f)].append(f)
        for old in left:
            choices = buckets[key(old)]
            if choices:
                yield old, choices.pop()
            else:
                remaining.append(old)
        left = remaining
        right = sorted(f for rows in buckets.values() for f in rows)
    for old in left:
        yield old, None
    for new in right:
        yield None, new


def changes(a, b):
    left, right = a.fields, b.fields
    pairs = defaultdict(lambda: ([], []))
    for i, rows in enumerate((left - right, right - left)):
        for stream, f in rows:
            if stream + "_declarations" in a.missing | b.missing:
                continue
            pairs[stream, f.group, f.name][i].append(f)
    for (stream, group, name), (before, after) in sorted(pairs.items()):
        for old, new in pair_fields(before, after):
            if not old:
                status = "NEW_RPC" if group.endswith(CNC) else "NEW_FIELD"
            elif not new:
                status = "REMOVED_RPC" if group.endswith(CNC) else "REMOVED_FIELD"
            elif (old.crc, old.kind) != (new.crc, new.kind):
                status = "CRC_CHANGED"
            else:
                status = "HANDLE_SHIFTED"
            yield stream, group, name, status, old, new


def discovery(a, b):
    known = CATALOG | {g for g, _ in overlay().entries if g.endswith("_C")}
    for path in sorted(b.classes - known):
        if ability_classes.ability_segment(path):
            category = "ability"
        elif path.startswith("/Game/Characters/") and path.endswith("_PC_C"):
            category = "agent"
        elif path.startswith(("/Game/Equippables/", "/Game/Weapons/")):
            category = "weapon"
        else:
            category = "actor"
        yield dict(status="NEW_CLASS", category=category, reference=tag(path), new_to_sample=path not in a.classes)
    for path in sorted(b.maps):
        yield dict(status="NEW_MAP", category="map", reference=tag(path), new_to_sample=path not in a.maps)


class Route(NamedTuple):
    enabled: bool
    profile: str
    required: tuple = ()
    watch: tuple = ()


def members(group, entries, start=0):
    return tuple(Decl(group, n, h, c) for h, (n, c) in enumerate(entries, start))


def controller_routes(build):
    version = build.removeprefix(PREFIX)
    specs = {}
    controller = "BaseJanusController" if build in team_state.EARLY or version == "12.06" else "BaseReplayController"
    cache_path = f"/Game/Characters/_Core/{controller}.{controller}_C" + CNC
    movement_handle = 2 if version in {"11.06", "11.07", "11.08", "11.09", "11.10"} else 3
    specs["movement"] = Route(True, f"{controller}_{movement_handle}", (
        Decl(cache_path, MOVE, movement_handle, 1292596038),
        *members(MOVE_PARAMS, [("RemoteCharacterUpdates", 3517287995),
                               ("ShooterCharacterNetGuidValue", 1346155746),
                               ("ComponentDataStream", 639077222)], 1)), (MOVE_PARAMS,))
    input_rpc = "ClientReplayReceiveInputEventProcessingCapture"
    selection = "zero_only"
    if build in input_event.EARLY_SELECTION:
        selection = "early"
    elif build in input_event.LATE_SELECTION:
        selection = "late_four_in_slot_14" if version == "13.11" else "late"
    elif build in input_event.NO_RELINQUISH:
        selection = "zero_only_no_relinquish"
    specs["input"] = Route(build in input_event.BUILDS, selection, (
        Decl(cache_path, input_rpc, 0, 1158893449),
        *members("/Script/ShooterGame.ReplayPlayerController:" + input_rpc,
                 [("PlayerID", 2396673102), ("InputEventData", 2690731358)])))
    first = 19 if version in {"11.06", "11.07", "11.08", "11.09", "11.10"} else (
        21 if version in {"13.11", "china-13.11"} else 20)
    begin, end = "ClientGamePhaseBegin", "ClientGamePhaseEnded"
    specs["controller_phase"] = Route(True, f"{controller}_{first}", (
        Decl(cache_path, begin, first, 2539044092), Decl(cache_path, end, first + 1, 506138309),
        Decl(phase.CLIENT + begin, "NewPhase", 0, phase.NEW),
        Decl(phase.CLIENT + end, "OldPhase", 0, phase.OLD)), (phase.CLIENT + begin, phase.CLIENT + end))
    return specs


def armor_routes(build):
    version = build.removeprefix(PREFIX)
    specs = {}
    armor = armor_wire.BASIC + CNC
    specs["armor_rpc"] = Route(build in armor_wire.BUILDS, "character", (
        *members(armor, [("MulticastClearDamageOwner", 3028079814),
                         ("MulticastSetNewDamageOwner", 3554924304), ("MulticastNotifySetLife", 34054743)]),
        *members(armor_wire.sig.DAMAGE[1].path, [("NewDamageOwner", 860202361)]),
        *members(armor_wire.sig.LIFE.path, [("NewLife", 483411744), ("bNewAlive", 3653658445)])),
        (armor, armor_wire.sig.DAMAGE[1].path, armor_wire.sig.LIFE.path))
    native = armor_wire.NATIVE + CNC
    specs["armor_native"] = Route(build in armor_wire.BUILDS and version not in {"11.06", "12.06", "12.07"},
                                  "native", (Decl(native, "MulticastNotifySetLife", 2, 34054743),
                                             *specs["armor_rpc"].required), (native, *specs["armor_rpc"].watch))
    shift = int(build not in team_state.EARLY)
    specs["armor_regen"] = Route(build in armor_wire.BUILDS, f"pool_{14 + shift}", (
        Decl(armor_wire.PLASMA, "CurrentRegenPool", 14 + shift, 2095197785),))
    for h, (kind, function, checksum) in enumerate(armor_wire.PLASMA_CALLS, shift):
        enabled = (build in armor_wire.BUILDS and (version != "13.09" or kind == "shield_depleted")
                   and not (kind == "pool_depleted" and version in {"12.04", "12.07", "13.08"}))
        args = (Decl(armor_wire.REGEN, "RegenPool", 0, 3985044800),) if kind == "force_pool" else ()
        specs["armor_" + kind] = Route(enabled, f"slot_{h}", (
            Decl(armor_wire.PLASMA + CNC, function, h, checksum), *args))
    return specs


def inventory_routes(build):
    version = build.removeprefix(PREFIX)
    early = build in slots.LEGACY
    shifted = build in slots.SHIFTED
    specs = {}
    modifiers = ([("SlotModifiers", 92768346)] if early else
                 [("TargetSlot", 117149320), ("AddedCompatibility", 615017706)])
    specs["inventory_slots"] = Route(build in slots.BUILDS and version not in {"12.10", "13.00"},
                                     "shifted" if shifted else "legacy" if early else "inline", (
        *members(slots.INVENTORY, [("ItemSlots", c) for c in slots.SLOT_CHECKSUMS[:17 if shifted else 16]], 2),
        Decl(slots.INVENTORY, "SlotModifiers", 26 if shifted else 25, 94312920),
        *members(slots.INVENTORY, modifiers, 27 if shifted else 26),
        Decl(slots.SINGLE, "Contents", 0, 914122246), Decl(slots.MULTI, "MultiContents", 1, 3216223256),
        Decl(slots.MULTI, "MultiContents", 2, 31807053)),
        (slots.INVENTORY, slots.MODIFIER, slots.MULTI, slots.SINGLE))
    return specs


def temporary_routes(build):
    version = build.removeprefix(PREFIX)
    modern = version in temporary.LATE
    specs = {}
    specs["temporary_legacy"] = Route(version in temporary.LEGACY, "response", (
        Decl(team_state.GAME[0] + CNC, temporary.OLD, *temporary.ROUTES[temporary.OLD]),
        *members(temporary.BASE + temporary.OLD, (*temporary.START, temporary.RESPONSE, *temporary.END))))
    for route, fn in (("temporary_base", temporary.DIRECT), ("temporary_point", temporary.POINT)):
        point = fn == temporary.POINT
        enabled = version in temporary.OBSERVED[fn] and (point or version in temporary_sections.BASE_BUILDS)
        parent = temporary.BASE + fn
        first = 11 + int(modern)
        args = [(n, p if point else b) for n, b, p in temporary.DAMAGE[10:15]]
        profile = ("expanded" if point and modern else "raw") + (
            "_two_or_three" if point and version in temporary_sections.TWO else "_three")
        slot, crc = temporary.ROUTES[fn]
        params = members(parent, args, first)
        specs[route] = Route(enabled, profile, (Decl(team_state.GAME[0] + CNC, fn, slot, crc), *params), (parent,))
        if point:
            swift = version in {"13.01", "13.02", "13.04", "13.05", "13.10", "13.11"}
            specs["swiftplay_temporary_point"] = Route(enabled and swift, profile,
                (Decl(team_state.GAME[1] + CNC, fn, slot, crc), *params), (parent,))
    return specs


def world_routes(build):
    version = build.removeprefix(PREFIX)
    character = build in scan.SAMPLED_26
    modern = version in temporary.LATE
    specs = {}
    for key in ground.ROUTES:
        for stream in STREAMS:
            table = "fields" if stream == "main" else "checkpoint_fields"
            specs["ground_" + key + "_" + stream] = Route(
                build in ground.ACCEPTED_BUILDS[key, table], "fragment_info", (
                    Decl(ground.CNC_GROUP, "FragmentInfo", 0, 2225407835),
                    *(Decl(ground.CLASS_GROUP, n, -1, c) for n, c in sorted(ground.MEMBERS)
                      if n in {"Status", "X", "Y", "Floor", "Ceiling", "ExteriorSegments", "ConvexHullPoints"})),
                (ground.CLASS_GROUP, ground.CNC_GROUP))
    for path, route in walls.ROUTES.items():
        args = path + ":" + route.function
        specs["wall_" + path.split("/")[3].lower()] = Route(build in route.builds, route.function, (
            Decl(path + CNC, route.function, 1, route.checksum),
            *members(args, [(n, c) for n, c, _ in route.members])), (args,))
    projectile = "/Script/ShooterGame.PrecalculatedProjectileMovementComponent"
    specs["projectile"] = Route(character and version not in {"11.06", "12.06", "12.07"},
                                "release1310" if modern else "legacy", (
        Decl(projectile + CNC, "MulticastSetPath", 0, 2336552129),
        Decl(projectile + ":MulticastSetPath", "NetworkedProjectilePath", 0, 2930105559)),
        (projectile + ":MulticastSetPath",))
    return specs


def player_routes(build):
    character = build in scan.SAMPLED_26
    early = build in slots.LEGACY
    specs = {}
    blind = dict(blind_manager.MEMBERS)
    if build in continuous_effects.SOURCE_FIRST:
        blind[4], blind[5] = blind[5], blind[4]
    specs["ActiveBlinds"] = Route(character,
        ("source_first" if build in continuous_effects.SOURCE_FIRST else
         "indexed" if build in continuous_effects.INDEXED_SOURCE else "direct")
        + ("_four" if build == blind_manager.GLOBAL_13_11 else "_three"),
        tuple(Decl(blind_manager.GROUP, n, h, c) for h, (n, c) in blind.items()),
        (blind_manager.GROUP,))
    reward = 21 if early else 18
    specs["TrackedRewards"] = Route(True, "wire_only" if early else "expanded", (
        Decl(OWNER, "TrackedRewards", reward, 976048801),
        *members(OWNER, [("Rewards", c) for c in (580216021, 2586379184, 2291969118, 807455547, 2918708098,
                                                  357274855, 134101769, 3208797292, 3877719098)], reward + 1),
        *members(OWNER, [("RewardName", 1337472711), ("LocalizedRewardName", 483770233),
                         ("InstancesOfReward", 2922243316), ("RewardGrantStrategy", 3589631714),
                         ("Source", 1118571008)], reward + 10)))
    specs["tracked_rewards_children"] = Route(not early, "expanded", specs["TrackedRewards"].required)
    specs["round_economy"] = Route(True, "legacy" if early else "inline",
        members(OWNER, [("RoundInfos", 2783881932), ("RoundNumber", 3206196468),
                        ("StartOfRoundMoney", 2663644575), ("StartOfRoundLoadoutValue", 645144304),
                        ("EndOfRoundMoney", 37311277), ("EndOfRoundLoadoutValue", 1601533977)], 42 if early else 39))
    return specs


def economy_routes(build):
    """Independent grants, purchase and pre-reward layouts from gameplay/economy/source."""
    eleven = build.startswith(PREFIX + "11.")
    early = build in slots.LEGACY
    money = [("Money", 2437143533)]
    if not eleven:
        money.append(("StartOfRoundMoney", 920301311))
    money.append(("TotalMoneyGranted", 3974878511))
    purchases = [("Purchaseable", 1335589074), ("bIsCurrentSessionPurchase", 813917227),
                 ("PurchasingPlayerState", 1171100612)]
    if not early:
        purchases.append(("PurchasableTransactionSource", 2048697847))
    before = 37 if early else 34
    return {
        "money_management": Route(True, "grant_3" if eleven else "grant_4", members(MONEY, money, 2), (MONEY,)),
        "purchases": Route(True, "legacy" if early else "source", members(PURCHASE, purchases, 2), (PURCHASE,)),
        "before_rewards": Route(True, f"slot_{before}", (
            Decl(OWNER, "EndOfRoundBeforeRewardsMoney", before, 3193971073),)),
    }


def game_routes(build):
    version = build.removeprefix(PREFIX)
    character = build in scan.SAMPLED_26
    shifted = build in slots.SHIFTED
    specs = {}
    swift_raise = version in {"13.01", "13.02", "13.04", "13.05", "13.09", "13.10", "13.11"}
    reset = 31 if version in {"11.06", "11.07", "11.08", "11.09"} else 33
    team = 3 if build in team_state.THIRD else 2
    specs["team_code"] = Route(True, f"slot_{team}", (Decl(team_state.TEAM, "241", team, 965928656),))
    pointer = 34 if build in team_state.EARLY else 37
    parent = match_results.handle(build)
    # wire::enums::context::phase_slot has two exceptions to the result-relative layout.
    phase_slot = 115 if version in {"13.05", "13.06"} else 96 if version == "13.08" else (
        103 if shifted else parent + 30)
    phase_call = 23 if version in {"11.06", "11.07", "11.08", "11.09"} else 25
    for mode, path in zip(("bomb", "swiftplay"), team_state.GAME):
        bomb = mode == "bomb"
        supported = version != "13.09" if bomb else swift_raise or version in {"11.06", "china-13.11"}
        # These parents have independent slots even when RoundResults is unchanged.
        participant = participants.HANDLES[build]
        specs[mode + "_participants"] = Route(supported, f"slot_{participant}",
            members(path, participants.MEMBERS, participant))
        state = team_state.PLAYER_STATE_GROUPS[0 if bomb else 1]
        spawn = 210 if version in {"11.06", "11.07", "11.08", "11.09", "11.10"} else (
            195 if build in team_state.EARLY else 198)
        specs[mode + "_spawn"] = Route(supported and character, f"slot_{spawn}", (
            Decl(state, "SpawnedCharacter", spawn, 1413303948),))
        specs[mode + "_score"] = Route(supported, f"pointer_{pointer}", (
            Decl(state, "PlayerScoreComponent", pointer, 2775027286),
            Decl("/Script/ShooterGame.PlayerScoreComponent", "Score", 2, 2734335126)))
        specs[mode + "_phase"] = Route(supported, f"phase_{phase_slot}_call_{phase_call}", (
            Decl(path, "Phase", phase_slot, phase.INITIAL),
            Decl(path + CNC, "MulticastSetPhase", phase_call, 1520891497),
            Decl(phase.STATE + "MulticastSetPhase", "NewPhase", 0, phase.NEW)), (phase.STATE + "MulticastSetPhase",))
        specs[mode + "_reset"] = Route(supported, f"slot_{reset}", (
            Decl(path + CNC, "MulticastResetForRespawn", reset, 3355081948),
            *members("/Script/ShooterGame.AresGameStateBase:MulticastResetForRespawn",
                     [("ShooterCharacter", 3160740819), ("249", 1874998526),
                      ("Translation", 131504838), ("Scale3D", 3357891630)])))
        specs[mode + "_resurrection"] = Route(character and (supported if bomb else swift_raise), "slot_19", (
            Decl(path + CNC, "MulticastReceivePlayerResurrectEvent", 19, 677580070),
            *members(temporary.BASE + "MulticastReceivePlayerResurrectEvent",
                     [("ResurrectorPlayer", 2881757195), ("ResurrectedPlayer", 2839967083),
                      ("KillNumberInRoundForResurrector", 3208007951),
                      ("KillNumberInRoundForResurrected", 2047129552)])))
        specs[mode + "_results"] = Route(supported, f"{parent}_" + ("expanded" if shifted else "legacy"),
            tuple(Decl(path, n, parent + h, c) for h, (n, c) in (
                match_results.EXPANDED if shifted else match_results.MEMBERS).items()
                  if character or n != "EliminatedTeams"))
        if build in team_state.INLINE:
            first = 52 if build in team_state.EARLY else 55
            economy = (Decl(path, "TeamEconomy", first, 338800366),
                       *members(path, [(n, c) for n, c, _ in team_state.ARRAYS["TeamEconomy"]], first + 1))
        else:
            first = 22 if build in team_state.BEFORE_POINTS else 23
            economy = (Decl(path, "TeamStates", 52 if build == team_state.TRANSITION else 53, 929598027),
                       *members(team_state.BASE, team_state.LOADOUT, first))
        specs[mode + "_economy"] = Route(supported, f"team_{first}", economy)
    specs["bookmarks"] = Route(version == "13.11", "fixed_clock")
    return specs


@lru_cache(maxsize=64)
def profiles(build):
    """Explicit gates, independent of the set of builds found in the inputs."""
    # Unknown keys get the same review checklist with no inherited pins.
    if build not in scan.SAMPLED_29:
        return {k: Route(False, "unregistered") for k in profiles(PREFIX + "13.11")}
    return (controller_routes(build) | armor_routes(build) | inventory_routes(build)
            | temporary_routes(build) | world_routes(build) | player_routes(build)
            | economy_routes(build) | game_routes(build))


def verdicts(a, b, delta):
    """READY means unchanged, observed declarations under an existing exact gate only."""
    baseline, target = profiles(a.branch), profiles(b.branch)
    regional = {a.describe()["region"], b.describe()["region"]} == {"global", "china"}
    by_slot, by_name = defaultdict(set), defaultdict(set)
    for stream, f in b.fields:
        by_slot[f.group, f.handle].add(f)
        by_name[f.group, f.name].add(f)
    group_changes = {path for _, path, _ in a.groups ^ b.groups}
    new_raw = b.raw - a.raw
    unseen = {crc for crc, code in b.codes if crc not in enums() or code not in enums()[crc][2]}
    results = {}
    for name, spec in target.items():
        prior = baseline[name]
        changed = spec != prior
        reasons = set()
        if not spec.enabled:
            reasons.add("gate_closed")
        if changed:
            reasons.add("profile_changed")
        if a.branch not in scan.SAMPLED_29:
            reasons.add("unverified_baseline")
        if b.branch not in scan.SAMPLED_29:
            reasons.add("UNKNOWN_FUTURE_BUILD_HOLD" if b.branch else "unknown_branch")
        if regional:
            reasons.add("CHINA_VS_GLOBAL_GATE")
        if (a.issues | b.issues) - {"blind_shape", "bookmark_layout"}:
            reasons.add("observation_issue")
        if name in a.conflicts | b.conflicts:
            reasons.add("layout_conflict")
        if name == "ActiveBlinds" and "blind_shape" in a.issues | b.issues:
            reasons.add("blind_shape")
        if name == "bookmarks" and "bookmark_layout" in a.issues | b.issues:
            reasons.add("bookmark_layout")
        if a.branch == b.branch and a.changelists != b.changelists:
            reasons.add("same_branch_changelist_changed")
        if a.protocols != b.protocols or a.versions != b.versions:
            reasons.add("header_changed")
        required = {(f.group, f.name) for f in spec.required + prior.required}
        watched = set(spec.watch + prior.watch)
        relevant = {d[3] for d in delta if d[1] in watched or (d[1], d[2]) in required}
        owners = watched | {g for g, _ in required}
        if any(g in owners and (n.startswith("__vrfkit_") or not n or (g, n) in required)
               for _, g, n, _, _ in new_raw):
            reasons.add("new_raw_signature")
        if any(f.crc in unseen for f in spec.required):
            reasons.add("unseen_enum_code")
        observed = sorted(stream for stream in STREAMS if (stream, name) in b.witnesses)
        if name == "bookmarks":
            observed = ["events"] if b.bookmarks else []
            # Exported events cannot attest to trailing bytes in the chunk.
            if b.bookmarks:
                reasons.add("verify_container_framing")
        else:
            if any(s + "_declarations" in a.missing | b.missing for s in STREAMS):
                reasons.add("missing_stream")
            for expected in spec.required:
                # A name can be shared by unrelated nested arrays. Check the
                # declared slot first and search other slots only by exact CRC.
                slot = by_slot[expected.group, expected.handle]
                same = by_name[expected.group, expected.name]
                if expected.handle < 0:
                    if same and not any(f.crc == expected.crc for f in same):
                        relevant.add("CRC_CHANGED")
                    continue
                if any(f.name == expected.name and f.crc != expected.crc for f in slot):
                    relevant.add("CRC_CHANGED")
                if any(f.name != expected.name for f in slot):
                    reasons.add("slot_conflict")
                if any(f.crc == expected.crc and f.handle != expected.handle for f in same):
                    relevant.add("HANDLE_SHIFTED")
            if owners & group_changes:
                reasons.add("group_changed")
            if any(((s, name) in b.witnesses) != ((s, name) in a.witnesses) for s in STREAMS):
                reasons.add("witness_coverage_changed")
        if relevant:
            reasons.update(relevant)
        if "UNKNOWN_FUTURE_BUILD_HOLD" in reasons or "unknown_branch" in reasons:
            verdict = "HOLD"
        elif "CRC_CHANGED" in relevant:
            verdict = "CRC_CHANGED"
        elif "HANDLE_SHIFTED" in relevant:
            verdict = "HANDLE_SHIFTED"
        elif not observed and spec.enabled and reasons <= {"missing_stream"}:
            verdict = "UNOBSERVED"
            reasons.add("no_complete_witness")
        elif reasons:
            verdict = "HOLD"
        else:
            verdict = "READY"
        results[name] = dict(verdict=verdict, baseline_profile=prior.profile, target_profile=spec.profile,
                             baseline_enabled=prior.enabled, target_enabled=spec.enabled,
                             profile_changed=changed, witnesses=observed, reasons=sorted(reasons))
    return results


def raw_kind(group, name):
    if name.startswith("__vrfkit_"):
        return "preserved"
    if not name:
        return "unnamed"
    if group.endswith(CNC):
        return "rpc"
    if name in {"ItemSlots", "MultiContents", "SlotModifiers", "TrackedRewards", "ActiveBlinds",
                "NetworkedProjectilePath", "RoundInfos", "TeamEconomy", "RoundResults", "LifeChangeEvents"}:
        return "array_candidate"
    return "raw_candidate"


def scaffold(a, b, routes, delta):
    """Give reviewers reproducible evidence pointers, never a guessed target layout."""
    old = profiles(a.branch)
    plans = {}
    for key, row in sorted(routes.items()):
        if row["verdict"] == "READY":
            continue
        identity = {(f.group, f.name) for f in old[key].required}
        changes_to_review = [i for i, (_, group, name, *_) in enumerate(delta)
                             if (group, name) in identity or group in old[key].watch]
        plans[key] = dict(enabled=False, reviewed_profile=None, baseline_profile=old[key].profile,
                          change_indices=changes_to_review)
    return dict(branch=b.branch or None, admit=False, review_routes=list(plans), proposed_routes=plans,
                checks=["verify_header", "verify_main_and_checkpoint_layouts", "review_catalogs",
                        "verify_payloads", "run_regressions"])


def compare(a, b):
    delta = list(changes(a, b))
    rows = [dict(stream=s, group_path=public(g), field_name=public(n), status=status,
                 before=describe_field(old), after=describe_field(new))
            for s, g, n, status, old, new in delta]
    groups = []
    for status, group_set in (("NEW_GROUP", b.groups - a.groups), ("REMOVED_GROUP", a.groups - b.groups)):
        for stream, group, size in sorted(group_set, key=lambda x: (x[:2], -1 if x[2] is None else x[2])):
            if stream + "_declarations" not in a.missing | b.missing:
                groups.append(dict(status=status, stream=stream, group_path=public(group), declared_slots=size))
    codes = []
    for key, code in sorted(b.codes):
        if (key, code) in a.codes and key in enums() and code in enums()[key][2]:
            continue
        codes.append(dict(checksum=key, code=code, new_to_sample=(key, code) not in a.codes,
                          outside_observed=key not in enums() or code not in enums()[key][2]))
    raw = [dict(stream=s, group_path=public(g), field_name=public(n), handle=h,
                compatible_checksum=crc if crc >= 0 else None,
                kind=raw_kind(g, n))
           for s, g, n, h, crc in sorted(b.raw - a.raw)]
    routes = verdicts(a, b, delta)
    counts = {}
    for stream in STREAMS:
        stats = Counter(r["status"] for r in rows if r["stream"] == stream)
        stats["EXACT"] = sum(s == stream for s, _ in a.fields & b.fields)
        counts[stream] = dict(sorted(stats.items()))
    before, after = a.describe(), b.describe()
    return dict(schema="vrfkit.patch_onboard", version=1, baseline=before, target=after,
                decision="HOLD", routes=routes, schema_counts=counts, changes=rows, groups=groups,
                header_changes=sorted(k for k in ("branch", "changelists", "engine_versions", "protocols", "modes")
                                      if before[k] != after[k]),
                discoveries=list(discovery(a, b)), enum_codes=codes, new_unparsed=raw,
                scaffold=scaffold(a, b, routes, delta))


def markdown(report):
    a, b = report["baseline"], report["target"]
    lines = ["# Patch onboarding", "", f"**HOLD** · {a['branch'] or 'unknown'} → {b['branch'] or 'unknown'}", "",
             "READY covers unchanged declarations under an existing gate. Verify payloads before admission.",
             "", "## Header and coverage", ""]
    for label, item in (("Baseline", a), ("Target", b)):
        lines.extend([f"### {label}", "", f"- Region · {item['region']}",
                      f"- Registered · {item['registered']}", f"- Modes · {', '.join(item['modes'])}",
                      f"- Engine · {', '.join(item['engine_versions']) or 'unknown'}",
                      f"- Changelists · {', '.join(map(str, item['changelists'])) or 'unknown'}",
                      f"- Network protocols · {item['protocols'] or 'unknown'}",
                      f"- Missing · {', '.join(item['missing']) or 'none'}",
                      f"- Issues · {', '.join(item['issues']) or 'none'}",
                      f"- Layout conflicts · {', '.join(item['conflicts']) or 'none'}",
                      f"- Bookmarks · {item['bookmarks']} · Blind sizes · {item['blind_sizes']}", ""])
    lines.extend(["## Route review", "", "| Route | Verdict | Gate | Profile | Witnesses | Reasons |",
                  "|---|---|---|---|---|---|"])
    for key, r in sorted(report["routes"].items()):
        gate = "enabled" if r["target_enabled"] else "closed"
        lines.append(f"| {key} | {r['verdict']} | {gate} | {r['baseline_profile']} → {r['target_profile']} "
                     f"| {', '.join(r['witnesses']) or '—'} | {', '.join(r['reasons']) or 'exact'} |")
    lines.extend(["", "## Declaration changes", ""])
    for stream, counts in report["schema_counts"].items():
        lines.append(f"- {stream} · " + ", ".join(f"{key} {n}" for key, n in counts.items()))
    lines.extend(["", "Unknown names use stable SHA-256 prefixes for private lookup. "
                  "Overlay types are inferred from the current checkout.", ""])
    lines.extend(["## Before admission", "", "- [ ] Verify exact regional header and engine profile.",
                  "- [ ] Review changed declarations and replay each affected route in both streams.",
                  "- [ ] Review unknown classes and maps against the local catalogs.",
                  "- [ ] Check enum codes and retained raw windows against independent fixtures.",
                  "- [ ] Run historical regression and negative controls before changing any gate.", ""])

    def table(key, title, columns, values):
        rows = report[key]
        lines.extend([f"## {title} ({len(rows)})", ""])
        if rows:
            lines.extend(["| " + " | ".join(columns) + " |", "|" + "---|" * len(columns)])
            for row in rows:
                lines.append("| " + " | ".join("—" if v is None else str(v) for v in values(row)) + " |")
            lines.append("")

    def field_cell(item):
        if item:
            kind = item["field_type"] or (f"~{item['overlay_type']}" if item["overlay_type"] else "?")
            return f"{item['handle']} / {item['compatible_checksum']} / {kind}"
        return None

    table("discoveries", "Catalog candidates", ["Category", "Reference", "New to sample"],
          lambda r: (r["category"], r["reference"], r["new_to_sample"]))
    table("enum_codes", "Enum codes", ["Checksum", "Code", "New to sample", "Outside observed set"],
          lambda r: (r["checksum"], r["code"], r["new_to_sample"], r["outside_observed"]))
    lines.extend(["Field columns show handle / checksum / type. A tilde marks an inferred type.", ""])
    table("changes", "Fields", ["Stream", "Change", "Group", "Field", "Before", "After"],
          lambda r: (r["stream"], r["status"], r["group_path"], r["field_name"],
                     field_cell(r["before"]), field_cell(r["after"])))
    table("groups", "Groups", ["Stream", "Change", "Group", "Declared slots"],
          lambda r: (r["stream"], r["status"], r["group_path"], r["declared_slots"]))
    table("new_unparsed", "New raw signatures", ["Stream", "Kind", "Group", "Field", "Handle", "Checksum"],
          lambda r: (r["stream"], r["kind"], r["group_path"], r["field_name"],
                     r["handle"], r["compatible_checksum"]))
    return "\n".join(lines)


class Parser(argparse.ArgumentParser):
    def error(self, message):
        # argparse normally reflects arbitrary user input, including private paths.
        self.exit(2, "Invalid arguments. See --help.\n")


def options(prog, description):
    parser = Parser(prog=prog, description=description, allow_abbrev=False)
    parser.add_argument("--vrfkit", type=Path, help="native executable for replay inputs")
    parser.add_argument("--format", choices=("json", "markdown", "both"), default="json")
    parser.add_argument("--out", type=Path, help="output file, or prefix for both (.json and .md)")
    return parser


def publish(args, report, render, inputs):
    if args.format == "both" and not args.out:
        raise ValueError("paired output requires a prefix")
    data = json.dumps(report, sort_keys=True, allow_nan=False, indent=2) + "\n" if args.format != "markdown" else ""
    md = render(report) if args.format != "json" else ""
    if not args.out:
        sys.stdout.write(atomic_io.display_text(data or md))
        return
    protected = [args.vrfkit] if args.vrfkit else []
    for item in inputs:
        protected.extend(atomic_io.protected_tables(item) if item.is_dir() else [item])
    if args.format == "both":
        first, second = (Path(str(args.out) + ext) for ext in (".json", ".md"))
        for path in (first, second):
            atomic_io.refuse_input_path(path, protected)
        # A failed rollback may include a local backup path in diagnostics.
        with redirect_stderr(StringIO()), atomic_io.staged_pair(first, second) as (left, right):
            left.write_text(data, encoding="utf-8")
            right.write_text(md, encoding="utf-8")
    else:
        atomic_io.refuse_input_path(args.out, protected)
        atomic_io.atomic_write_text(args.out, data or md)


def run(action):
    try:
        action()
    except (ValueError, OSError, KeyError, TypeError, IndexError, OverflowError, AttributeError,
            subprocess.SubprocessError, pa.ArrowException, InputError, WireError):
        print("Patch audit failed. Check input schema, executable and output options.", file=sys.stderr)
        return 2
    return 0


def main(argv=None):
    parser = options("patch_onboard.py", __doc__)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--target", type=Path, required=True)
    args = parser.parse_args(argv)
    if args.format == "both" and not args.out:
        print("Paired output requires --out.", file=sys.stderr)
        return 2

    def audit():
        paths = [args.baseline, args.target]
        report = compare(*(read(path, args.vrfkit) for path in paths))
        publish(args, report, markdown, paths)

    return run(audit)


if __name__ == "__main__":
    raise SystemExit(main())
