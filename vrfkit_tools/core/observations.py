"""Bounded observations from native exports. Raw payloads stay in the current batch."""

from __future__ import annotations

import math
import re
import struct
from collections.abc import Iterator, Mapping
from itertools import chain
from pathlib import Path

from . import atomic_io as io
from .builds import CNC, GAME_STATES, SHOOTER
from .catalog import Catalog, Declaration, Route
from .columnar import batch_records, records, table, text_predicate
from .declarations import (
    STREAMS,
    Group,
    checkpoint_groups,
    declaration_pair,
    sequence,
    snapshots,
    uint,
    word,
)
from .economy_projection import companions
from .errors import require
from .json_io import load_manifest
from .privacy import RELEASE_PREFIX, unsigned
from .requirements import Binding, CodeDomain, GroupRule, Schema, receiver

BRANCH = re.compile(re.escape(RELEASE_PREFIX) + r"(china-)?((?:0|[1-9][0-9]{0,2})\.[0-9]{2})")
MOVE = "ReplaysClientReceiveRemoteCharacterUpdatesSingleArrayNoAutonomous"
MOVE_PARAMS = SHOOTER + "ReplayPlayerController:" + MOVE
BLIND = SHOOTER + "BlindManagerComponent"
KNOWN_MAPS = frozenset(
    f"/Game/Maps/{k}/{k}"
    for k in [
        "Ascent",
        "Bonsai",
        "Canyon",
        "Duality",
        "Foxtrot",
        "Infinity",
        "Jam",
        "Juliett",
        "Pitt",
        "Plummet",
        "Port",
        "Rook",
        "Triad",
    ]
)
OBSERVATIONS = ("actors", "checkpoint_actors", "fields", "checkpoint_fields", "events")
_LAYOUTS = {
    MOVE_PARAMS: (6, "movement"),
    BLIND: (15, "ActiveBlinds"),
    "/Game/Gear/BasicArmorAttachedDamageSection.BasicArmorAttachedDamageSection_C" + CNC: (3, "armor_rpc"),
    SHOOTER + "AttachedDamageSectionComponent:MulticastSetNewDamageOwner": (2, "armor_rpc"),
    SHOOTER + "DamageSectionComponent:MulticastNotifySetLife": (3, "armor_rpc"),
    SHOOTER + "AttachedDamageSectionComponent" + CNC: (3, "armor_native"),
}
_NET = (
    "malformed_packets",
    "partial_errors",
    "unfinished_partials",
    "unfinished_partial_bits",
    "bunch_header_failures",
    "content_block_framing_failures",
    "malformed_content_blocks",
    "transform_failures",
    "field_stream_failures",
    "channel_reopens_while_open",
    "actor_opens_missing_spawn",
    "channel_state_limit_failures",
    "partial_resource_limit_failures",
    "failed_reopens_while_open",
    "bunches_on_unopened_channel",
    "unopened_channel_bits",
    "package_map_exports",
    "rep_layout_export_bunches",
)
_SINK = (
    "overlay_decoded_err",
    "struct_blobs_failed",
    "movement_rpc_errors",
    "array_errors",
    "array_truncations",
    "array_unconsumed_root_bits",
    "array_unconsumed_nested_bits",
    "array_implicit_terminations",
    "array_leaf_decode_errors",
    "array_leaf_refusals",
    "truncated_rpcs",
    "cnc_bruteforce_payloads_unwalked",
    "movement_component_errors",
    "movement_skipped_properties",
    "movement_skipped_property_bits",
)
_FIELD_COLUMNS = (
    "group_path",
    "field_name",
    "handle",
    "compatible_checksum",
    "bit_count",
    "raw_bits",
    "value_i64",
    "value_bool",
    "value_str",
    "value_f64",
)


def _quality(doc: dict) -> set[str]:
    issues = set()
    quality = doc.get("quality", {})
    for stream in STREAMS:
        cp = stream == "checkpoint"
        part = (quality.get("checkpoints") or {}) if cp else quality
        declarations = part if cp else doc
        for key in ("dropped_field_exports", "replaced_export_groups", "renamed_field_exports"):
            full_name = "checkpoint_" + key if cp else key
            if uint(declarations.get(full_name, 0)):
                issues.add(f"{stream}_{key}")
        net, sink = part.get("net", {}), part.get("sink", {})
        sink_keys = (*_SINK, "rpc_suffix_bits_dropped") if cp else _SINK
        for section, keys in ((net, _NET), (sink, sink_keys)):
            for key in keys:
                if uint(section.get(key, 0), (1 << 64) - 1):
                    issues.add(f"{stream}_{key}")
        if uint(net.get("rpc_stream_failures", 0), (1 << 64) - 1) != uint(
            net.get("unresolved_rpc_payloads_preserved", 0), (1 << 64) - 1
        ):
            issues.add(stream + "_rpc_preservation_mismatch")
    return issues


def bookmark_ok(row: dict) -> bool:
    group = b"EReplayEventGroup::Bookmark\0"
    data = row["raw_payload"]
    if (
        row["metadata"] != ""
        or row["time1"] != row["time2"]
        or not unsigned(row["time1"])
        or type(data) is not bytes
        or len(data) != 53 + len(group)
        or row["payload_size"] != len(data)
    ):
        return False
    return bool(
        struct.unpack_from("<II", data) == (12, 37)
        and re.fullmatch(rb"[\da-fA-F]{8}(?:-[\da-fA-F]{4}){3}-[\da-fA-F]{12}\0", data[8:45])
        and data[45:-4] == struct.pack("<I", len(group)) + group
        and abs(struct.unpack_from("<f", data, len(data) - 4)[0] * 1000 - row["time1"]) <= 1.001
    )


def _fourth_blind(leaves: list) -> bool:
    """The measured 13.11 append has all nine members and a non-null causer."""
    from ..wire.bits import exact_ref

    if [(i, h) for i, h, *_ in leaves] != [(3, j) for j in range(3, 12)]:
        return False
    values = {h: (width, raw) for _, h, width, raw in leaves}
    if values[3][0] != 32 or values[4][0] != 64 or int.from_bytes(values[4][1], "little", signed=True) <= 0:
        return False
    name = b"DedicatedServerWorldSourceID\0"
    encoded = int.from_bytes(struct.pack("<I", len(name)) + name, "little") << 1
    if (
        values[5] != (297, encoded.to_bytes(38, "little"))
        or values[6] != (1, b"\0")
        or values[7] != (1, b"\0")
    ):
        return False
    if values[8][0] != 32 or values[9][0] != 32 or values[10][0] != 16 or values[11][0] not in (8, 16, 24):
        return False
    duration, start = (struct.unpack("<f", values[h][1])[0] for h in (8, 9))
    config, actor = (exact_ref(values[h][1], values[h][0]) for h in (10, 11))
    return (
        math.isfinite(duration)
        and duration > 0
        and math.isfinite(start)
        and start >= 0
        and (start * 128) % 1 == 0
        and bool(config & 1)
        and actor > 0
        and not actor & 1
    )


def _enum_code(row: dict, catalog: Catalog) -> tuple[int, int] | None:
    crc = row["compatible_checksum"]
    spec = catalog.enums.get(crc)
    if spec is None:
        return None
    alias = {"Role": "215", "RemoteRole": "216", "Team": "241"}.get(spec.property)
    name = (row["field_name"] or "").rsplit(".", 1)[-1]
    if name not in (spec.property, alias) and not (spec.generated and name.startswith(spec.property + "_")):
        return None
    value = row["value_i64"]
    raw = row["raw_bits"]
    if value is None and row["bit_count"] == spec.width and isinstance(raw, bytes) and len(raw) == 1:
        value = raw[0]
    return (crc, value) if unsigned(value, 255) else None


def _distinct(batch) -> Iterator[dict]:
    """Reduce repeated signatures within one batch before crossing into Python."""
    import pyarrow as pa

    if len(batch) < 64:
        yield from batch_records(batch)
        return
    # The complete projected tuple is the key. In particular, two observations
    # of one enum with different widths or payloads must remain distinct.
    table = pa.Table.from_batches([batch])
    unique = table.group_by(batch.schema.names, use_threads=False).aggregate([])
    for part in unique.to_batches():
        yield from batch_records(part)


_Domains = dict[tuple[str, str, int, int], list[tuple[str, CodeDomain]]]


def _domains(catalog: Catalog, branch: str, stream: str) -> _Domains:
    result: _Domains = {}
    for name, route in catalog.profiles(branch, scope=stream, report=True).items():
        if route.enabled:
            for field in (*route.required, *route.watched_fields):
                if field.codes is not None:
                    key = field.group, field.name, field.handle, field.crc
                    result.setdefault(key, []).append((name, field.codes))
    return result


class Evidence:
    """Mutable accumulator with no path, identity, raw window or row values in its repr."""

    versions: set[str]
    protocols: set[tuple[int, ...]]
    changelists: set[int]
    groups: set[tuple[str, str, int | None]]
    fields: set[tuple[str, Declaration]]
    classes: set[str]
    maps: set[str]
    codes: set[tuple[int, int]]
    invalid_codes: set[str]
    raw: set[tuple[str, str, str, int, int]]
    missing: set[str]
    issues: set[str]
    blinds: set[int]
    witnesses: set[tuple[str, str]]
    bindings: set[tuple[str, str, Binding]]
    conflicts: set[str]

    _sets = (
        "versions",
        "protocols",
        "changelists",
        "groups",
        "fields",
        "classes",
        "maps",
        "codes",
        "invalid_codes",
        "raw",
        "missing",
        "issues",
        "blinds",
        "witnesses",
        "bindings",
        "conflicts",
    )
    __slots__ = ("branch", "count", "bookmarks", *_sets)

    def __init__(self, doc: dict) -> None:
        self.count, self.bookmarks = 1, 0
        for key in self._sets:
            setattr(self, key, set())
        header = doc.get("header", doc)
        engine = header.get("replay_version")
        if isinstance(engine, dict):
            branch = engine.get("branch")
            require(doc.get("replay_build", branch) == branch, "conflicting build identifiers")
            change = engine.get("changelist")
            engine = ".".join(str(uint(engine[k])) for k in ("major", "minor", "patch"))
        else:
            branch = header.get("replay_build")
            change = header.get("replay_changelist")
        self.branch = branch if isinstance(branch, str) and BRANCH.fullmatch(branch) else ""
        if type(engine) is str and re.fullmatch(r"[0-9]{1,5}(?:\.[0-9]{1,5}){2}", engine):
            self.versions.add(engine)
        if change is not None:
            self.changelists.add(uint(change))
        protocols = (
            "network_version" if "header" in doc else "header_network_version",
            "engine_network_protocol_version",
            "game_network_protocol_version",
        )
        if all(key in header for key in protocols):
            self.protocols.add(tuple(uint(header[key]) for key in protocols))
        for level in sequence(header.get("level_names_and_times", [])):
            path = word(level["name"]).split("?", 1)[0]
            if path and path not in KNOWN_MAPS:
                self.maps.add(path)
        self.issues.update(_quality(doc))

    def merge(self, other: Evidence) -> None:
        require(self.branch == other.branch, "mixed branches")
        self.count += other.count
        self.bookmarks += other.bookmarks
        for key in self._sets:
            getattr(self, key).update(getattr(other, key))

    def describe(self, catalog: Catalog) -> dict:
        release = BRANCH.fullmatch(self.branch)
        observed = self.classes.union(g for _, g, _ in self.groups)
        modes = [
            label
            for name, label in zip(GAME_STATES, ("bomb", "swiftplay"), strict=True)
            if {name, name + CNC} & observed
        ]
        return {
            "branch": self.branch or None,
            "patch": release[2] if release else None,
            "region": ("china" if release[1] else "global") if release else "unknown",
            "registered": self.branch in catalog.builds,
            "samples": self.count,
            "modes": modes or ["unknown"],
            "engine_versions": sorted(self.versions),
            "changelists": sorted(self.changelists),
            "protocols": sorted(self.protocols),
            "missing": sorted(self.missing),
            "issues": sorted(self.issues),
            "conflicts": sorted(self.conflicts),
            "bookmarks": self.bookmarks,
            "blind_sizes": sorted(self.blinds),
        }

    def declarations(self, stream: str, groups: Iterator[Group], routes: Mapping[str, Route]) -> None:
        scopes: dict[int | None, dict[str, Group]] = {}
        watched = {f.group for r in routes.values() for f in r.required if not f.family}
        families = {f.family for r in routes.values() for f in r.required if f.family}
        layout: dict[str, list[tuple[str, GroupRule]]] = {}
        for name, route in routes.items():
            for rule in route.groups:
                layout.setdefault(rule.path, []).append((name, rule))
        watched.update(layout)
        for group in groups:
            path, size = group.path, group.size
            self.groups.add((stream, path, size))
            if path in _LAYOUTS and size is not None and _LAYOUTS[path][0] != size:
                self.conflicts.add(_LAYOUTS[path][1])
            for f in group.fields:
                self.fields.add((stream, f))
                if (
                    path == MOVE_PARAMS
                    and f.handle not in (1, 2, 3)
                    and (f.name, f.handle, f.crc) != ("bIsReplayFastForwardImportant", 0, 3506147445)
                ):
                    self.conflicts.add("movement")
                if path == BLIND and f.handle not in (*range(2, 12), 13):
                    self.conflicts.add("ActiveBlinds")
            for key, rule in layout.get(path, ()):
                if size is not None and not rule.matches(group):
                    self.conflicts.add(key)
            if path in watched or any(receiver(family, path) for family in families):
                scopes.setdefault(group.snapshot, {})[path] = group
        if "armor_rpc" in self.conflicts:
            self.conflicts.add("armor_native")
        for rows in scopes.values():
            schema = Schema(rows)
            for name, route in routes.items():
                for match in route.bindings(schema):
                    self.witnesses.add((stream, name))
                    self.bindings.add((stream, name, match))

    def _match_code(
        self, domains: _Domains, key: tuple[str, str, int, int], width: int, value: int | None
    ) -> bool:
        matches = domains.get(key, ())
        for route, domain in matches:
            if value is None or not domain.accepts(value, bit_count=width):
                self.invalid_codes.add(route)
        return bool(matches)

    def snapshot(self, doc: dict, *, catalog: Catalog | None = None) -> None:
        self.classes.update(word(name) for name in sequence(doc.get("class_paths", [])))
        rules = {}
        for item in sequence(doc.get("enum_codes", [])):
            crc, code = uint(item["checksum"]), uint(item["code"], 255)
            match = False
            if catalog is not None and "group_path" in item:
                scope = item["stream"]
                require(scope in STREAMS)
                if scope not in rules:
                    rules[scope] = _domains(catalog, self.branch, scope)
                key = word(item["group_path"]), word(item["field_name"]), uint(item["handle"]), crc
                match = self._match_code(rules[scope], key, uint(item["bit_count"]), code)
            if not match or catalog is None or crc in catalog.enums:
                self.codes.add((crc, code))
        for item in sequence(doc.get("unparsed", [])):
            stream, crc = item.get("stream", "main"), item.get("compatible_checksum")
            require(stream in STREAMS, "invalid observation stream")
            self.raw.add(
                (
                    stream,
                    word(item["group_path"]),
                    word(item["field_name"]),
                    uint(item["handle"]),
                    -1 if crc is None else uint(crc),
                )
            )
        self.missing.update(OBSERVATIONS)

    def blind_shape(self, data: bytes, width: int) -> None:
        try:
            from ..wire.bits import array_window

            (size, changed, leaves), trailer = array_window(data, width, range(3, 12), canonical=True)
            self.blinds.add(size)
            require(
                size <= 3
                or size == 4
                and self.branch == RELEASE_PREFIX + "13.11"
                and changed == 1
                and _fourth_blind(leaves)
            )
            require((size > 0 and not changed) == trailer)
        except (ValueError, TypeError, OverflowError, struct.error):
            self.issues.add("blind_shape")
        except ImportError:
            self.missing.add("blind_decoder")
            self.issues.add("blind_shape")

    def observe(self, root: Path, catalog: Catalog) -> None:
        for key in OBSERVATIONS:
            path = root / (key + ".parquet")
            if not io.is_file(path):
                self.missing.add(key)
            elif key.endswith("actors"):
                for row in records(path, ["class_path"], optional=("event", "actor_net_guid")):
                    guid = row.get("actor_net_guid", 2)
                    if (
                        unsigned(guid)
                        and guid
                        and not guid & 1
                        and row.get("event", "open") == "open"
                        and row["class_path"]
                    ):
                        self.classes.add(word(row["class_path"]))
            elif key == "events":
                columns = ("group", "metadata", "time1", "time2", "payload_size", "raw_payload")
                for event in records(path, columns):
                    if event["group"] == "bookmark":
                        self.bookmarks += 1
                        if not bookmark_ok(event):
                            self.issues.add("bookmark_layout")
            else:
                self._fields(path, "checkpoint" if key.startswith("checkpoint_") else "main", catalog)

    def _fields(self, path: Path, stream: str, catalog: Catalog) -> None:
        with table(path) as source:
            if not set(_FIELD_COLUMNS) <= set(source.schema_arrow.names):
                self.missing.add(stream + "_observations")
                return
            import pyarrow as pa
            import pyarrow.compute as pc

            # Most of a replay consists of already-decoded properties. Only
            # materialize the columns used by each independent observation.
            domains = _domains(catalog, self.branch, stream)
            restricted = {key[3] for key in domains}
            known = pa.array(sorted(catalog.enums.keys() | restricted), type=pa.int64())
            for batch in source.iter_batches(
                columns=list(_FIELD_COLUMNS), batch_size=65536, use_threads=False
            ):
                labels = batch["field_name"]
                if len(known):
                    mask = pc.is_in(batch["compatible_checksum"].cast(pa.int64()), value_set=known)
                    candidates = batch.select(list(_FIELD_COLUMNS[:7])).filter(mask)
                    for row in _distinct(candidates):
                        crc = row["compatible_checksum"]
                        if crc in restricted and row["field_name"]:
                            identity = (
                                row["group_path"],
                                row["field_name"].rsplit(".", 1)[-1],
                                row["handle"],
                                crc,
                            )
                            value, raw_value = row["value_i64"], row["raw_bits"]
                            if value is None and isinstance(raw_value, bytes) and len(raw_value) == 1:
                                value = raw_value[0]
                            self._match_code(domains, identity, row["bit_count"], value)
                        code = _enum_code(row, catalog)
                        if code is not None:
                            self.codes.add(code)
                blinds = batch.select(["group_path", "raw_bits", "bit_count"]).filter(
                    text_predicate(labels, pc.equal, "ActiveBlinds")
                )
                for row in blinds.to_pylist():
                    if row["group_path"] == BLIND:
                        self.blind_shape(row["raw_bits"], row["bit_count"])

                empty = pc.is_null(batch["value_i64"])
                for key in _FIELD_COLUMNS[7:]:
                    empty = pc.and_kleene(empty, pc.is_null(batch[key]))
                untyped = pc.and_kleene(empty, pc.greater(batch["bit_count"].cast(pa.int64()), 0))
                preserved = text_predicate(labels, pc.starts_with, "__vrfkit_")
                raw = batch.select(list(_FIELD_COLUMNS[:4])).filter(pc.or_kleene(untyped, preserved))
                # Patch signatures describe the underlying decoder. Optional
                # table companions leave its declaration coverage unchanged.
                verified = companions(batch, pc.invert(empty), checkpoint=stream == "checkpoint")
                for row in chain(_distinct(raw), (entry for _, entry in verified)):
                    crc = row["compatible_checksum"]
                    group = word(row["group_path"])
                    label = row["field_name"] or ""
                    require(type(label) is str)
                    self.raw.add(
                        (stream, group, label, uint(row["handle"]), -1 if crc is None else uint(crc))
                    )


def from_document(doc: dict, directory: Path | None, catalog: Catalog) -> Evidence:
    value = Evidence(doc)
    if not catalog.builds:
        value.missing.add("route_catalog")
    for stream, key in zip(STREAMS, ("net_field_export_groups", "checkpoint_export_groups"), strict=True):
        if stream == "checkpoint" and directory is not None:
            groups = (
                checkpoint_groups(directory, value.issues)
                if declaration_pair(directory, value.issues)
                else None
            )
        elif doc.get(key) is not None:
            groups = snapshots(doc[key], value.issues)
        else:
            groups = None
        if groups is None:
            value.missing.add(stream + "_declarations")
        else:
            value.declarations(stream, groups, catalog.profiles(value.branch, scope=stream, report=True))
    if directory is None:
        value.snapshot(doc, catalog=catalog)
    else:
        value.observe(directory, catalog)
    return value


def from_export(directory: Path, catalog: Catalog) -> Evidence:
    def stamps():
        return {p: io.file_stamp(p) for p in io.export_inputs(directory) if io.is_file(p)}

    require(io.is_file(directory / "manifest.json") and not io.is_link(directory / "manifest.json"))
    before = stamps()
    result = from_document(load_manifest(directory), directory, catalog)
    require(stamps() == before, "changed export")
    return result
