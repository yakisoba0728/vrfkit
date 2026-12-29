"""Minimal generated-schema data independent of the package's installed catalog."""
from __future__ import annotations

import hashlib
import json
import struct
from zlib import crc32

from .match import EVENTS, observed

LABELS = [*(f"11.{i:02}" for i in range(6, 12)), *(f"12.{i:02}" for i in range(12)),
          *(f"13.{i:02}" for i in range(12) if i not in {3, 7}), "china-13.11"]
CLASS = "/Sample/Fixture.Actor"
FN = CLASS + "_ClassNetCache"
INHERITED = "/Sample/Base.Actor:Notify"
GENERATED = "Flags_1_" + "".join(format(n, "02x") for n in range(16))
HEADER = ("checksum name kind receiver owner handle slots function_crc argument_group argument_handle "
          "argument_slots coverage").split()
MOVING = "M" + "C" + "B" * 27


def signature(name, cpp, *, parent=0, index=0, width=None):
    raw = (name + cpp).lower().encode("utf-32-le") + struct.pack("<I", index)
    if width is not None:
        raw += struct.pack("<Q", width)
    return crc32(raw, parent)


def _table(name, header, *rows):
    items = [list(map(str, row)) for row in rows]
    return dict(path="data/reflection/" + name + ".tsv", sha256=hashlib.sha256(json.dumps(items).encode()).hexdigest(),
                header=header, rows=items)


def _vectors():
    counts = {"roundStarted": 1, "switchTeams": 1, "characterDeath": 2, "characterUltimateUsed": 1}
    vectors = []
    for group in EVENTS:
        size = counts.get(group, 0)
        row = observed(group, 1250, *range(size))
        vectors.append(dict(group=group, time_ms=1250, word_count=size, payload_tag=row["payload_tag"],
                            payload_name=row["payload_name"], payload=list(row["raw_payload"])))
    return dict(schema_version=2, class_net_cache_suffix="_ClassNetCache", event_payload_time_tolerance_ms=1.001,
                unresolved_class_net_cache_payload_field_name="__vrfkit_unresolved_class_net_cache_payload__",
                events=vectors)


def contract():
    tables = [_table("properties", HEADER,
                     (100, "Count", "i32", CLASS, "actor", 2, 4, "-", "-", "-", "-", MOVING),
                     (200, "Notify.Value", "flag", FN, "component", 0, 2, 300, INHERITED, 1, 3, MOVING),
                     (201, "Notify.Flags_1_*", "flag", FN, "component", 0, 2, 300, INHERITED, 2, 3, MOVING)),
              _table("spellings", ["checksum", "spelling_crc"], (201, signature(GENERATED, "TArray")))]
    enum = dict(crc=signature("State", "EState", width=3), property="State", cpp_type="EState", parent=0,
                width=3, generated=False, nested=False, codes=[0, 2])
    overlay = dict(entries=[dict(field_type="Bool", group=CLASS, name="bReady"),
                            dict(field_type="Int32", group=CLASS, name="Count")],
                   handles=[dict(group=CLASS, handle=3, name="bReady")],
                   scoped=[dict(group=CLASS, name="Alt", crc=555, field_type="Int32")],
                   checksums=[dict(crc=555, field_type="Bool")], group_aliases=[["Alias", CLASS]],
                   engine_object_refs=["Owner"])
    builds = ["++Ares-Core+release-" + label for label in LABELS]
    return dict(schema_version=1, field_types=["Raw", "Skip", "Int32", "Bool", "ObjectNetGuid"],
                tables=tables, builds=builds, enums=[enum], overlay=overlay, valplay=_vectors(),
                browser_policy={"revision": 1}, routes=[dict(scope="main", name="Fixture", branch=builds[0],
                                                             enabled=False, required=[], watch=[])],
                expansions=[], component_aliases=[])
