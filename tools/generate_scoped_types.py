"""Generate exact group/name/checksum field types from reviewed wire evidence.

Each entry is one exact (group, field, checksum) identity and never propagates
to another group or name. Every type name needs an independent decoder in
validate_type_evidence.py. A RepMovement type carries its rotator width or
requires the stationary form with no rotation components. All need a measured
`location_quantization`, since exact consumption cannot catch a wrong level:
join the first update to the actors.parquet spawn, check ambiguous angles
with check_spawn_rotations.py or verify independent world coordinates with
check_paprika_movement.py (docs/DATA.md,
"`ReplicatedMovement.location` is world units, at a per-class level").

`--check` fails when scoped_types.rs or the fixture's own layout
(`dump_evidence`) is stale; without it, both are rewritten.
"""
from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

from atomic_io import atomic_write_text, refuse_input_path, staged_pair, strict_json_loads

ROOT = Path(__file__).resolve().parents[1]
EVIDENCE = ROOT / "tools/fixtures/scoped_type_evidence.json"
OUTPUT = ROOT / "crates/vrf-decode/src/scoped_types.rs"

#: Fixture type name -> (its `FieldType` expression,); LEVEL is the entry's
#: location_quantization.
TYPES = {
    "Byte": ("FieldType::Byte",),
    "Bool": ("FieldType::Bool",),
    "Int32": ("FieldType::Int32",),
    "UInt32": ("FieldType::UInt32",),
    "Float": ("FieldType::Float",),
    "Double": ("FieldType::Double",),
    "VectorDouble": ("FieldType::VectorDouble",),
    "FString": ("FieldType::FString",),
    "FTextTree": ("FieldType::FTextTree",),
    "ObjectNetGuid": ("FieldType::ObjectNetGuid",),
    "EnumRemainingBits": ("FieldType::EnumRemainingBits",),
    "UniqueNetIdRepl": ("FieldType::UniqueNetIdRepl",),
    "RotationShort": ("FieldType::RotationShort",),
    "VectorNetQuantize100": ("FieldType::VectorNetQuantize { scale: 100 }",),
    "RepMovementByte": ("FieldType::RepMovement { rotation: RotatorQuantization::"
                        "ByteComponents, location: VectorQuantization::LEVEL }",),
    "RepMovementShort": ("FieldType::RepMovement { rotation: RotatorQuantization::"
                         "ShortComponents, location: VectorQuantization::LEVEL }",),
    "RepMovementStationary": ("FieldType::StationaryRepMovement { location: VectorQuantization::LEVEL }",),
}
#: Types naming `RotatorQuantization` and `VectorQuantization`; their import is
#: emitted only when used, as an unused `use` fails clippy's `-D warnings`.
NEEDS_ROTATOR_QUANTIZATION = {"RepMovementByte", "RepMovementShort"}
NEEDS_LOCATION_QUANTIZATION = NEEDS_ROTATOR_QUANTIZATION | {"RepMovementStationary"}
LOCATION_LEVELS = {"RoundWholeNumber", "RoundOneDecimal", "RoundTwoDecimals"}


def load(path: Path) -> list[dict]:
    return _entries(strict_json_loads(path.read_text(encoding="utf-8")))


def _entries(document) -> list[dict]:
    if not isinstance(document, dict):
        raise ValueError("expected scoped evidence object")
    if type(document.get("schema_version")) is not int or document["schema_version"] != 1:
        raise ValueError("expected scoped evidence schema_version 1")
    entries = document.get("entries")
    if not isinstance(entries, list) or not entries:
        raise ValueError("expected non-empty entries")
    seen = set()
    for entry in entries:
        if not isinstance(entry, dict):
            raise ValueError("each scoped evidence entry must be an object")
        for key in ("group", "field", "evidence"):
            if not isinstance(entry.get(key), str) or not entry[key].strip():
                raise ValueError(f"missing {key}")
        for key in ("group", "field"):
            if not entry[key].isascii():
                raise ValueError("Rust field identities must be ASCII")
            if not entry[key].isprintable():
                raise ValueError("Rust field identities must not contain control characters")
        checksum = entry.get("checksum")
        if type(checksum) is not int or not 0 < checksum <= 0xFFFFFFFF:
            raise ValueError("checksum must be a nonzero u32")
        if not isinstance(entry.get("type"), str) or entry["type"] not in TYPES:
            raise ValueError(f"unsupported scoped type {entry.get('type')!r}")
        level = entry.get("location_quantization")
        if entry["type"] in NEEDS_LOCATION_QUANTIZATION:
            if not isinstance(level, str) or level not in LOCATION_LEVELS:
                raise ValueError(f"{entry['type']} needs a measured location_quantization, "
                                 f"one of {sorted(LOCATION_LEVELS)}")
        elif level is not None:
            raise ValueError("location_quantization applies only to RepMovement types")
        builds = entry.get("observed_builds")
        if (not isinstance(builds, list) or not builds
                or any(not isinstance(b, str) or not b.strip() for b in builds)
                or len(set(builds)) != len(builds)):
            raise ValueError("observed_builds must list distinct, nonempty build names")
        key = (entry["field"], entry["group"], checksum)
        if key in seen:
            raise ValueError(f"duplicate scoped identity: {key}")
        seen.add(key)
    return sorted(entries, key=lambda e: (e["field"], e["group"], e["checksum"]))


def dump_evidence(document) -> str:
    """The fixture's layout: `json.dumps(indent=2)` with each list of scalars on
    one line. Only a structural newline precedes `]`, so the pattern cannot
    reach into a string or a list holding an object."""
    return re.sub(r"\[\n\s+([^\[\]{}]*?)\n\s+\]",
                  lambda m: "[" + ", ".join(v.strip() for v in m[1].split(",\n")) + "]",
                  json.dumps(document, indent=2)) + "\n"


def render(entries: list[dict]) -> str:
    imports = ["use crate::decode::FieldType;"]
    if any(entry["type"] in NEEDS_ROTATOR_QUANTIZATION for entry in entries):
        imports.append("use crate::types::{RotatorQuantization, VectorQuantization};")
    elif any(entry["type"] in NEEDS_LOCATION_QUANTIZATION for entry in entries):
        imports.append("use crate::types::VectorQuantization;")
    lines = [
        "//! Generated by `tools/generate_scoped_types.py`; do not edit by hand.",
        "//! Exact field identities whose names alone are ambiguous; the evidence is in",
        "//! tools/fixtures/scoped_type_evidence.json.",
        "", *imports, "",
        "/// Sorted by (field name, group path, compatible checksum).",
        "#[rustfmt::skip]",
        f"pub(crate) static SCOPED_TYPES: [(&str, &str, u32, FieldType); {len(entries)}] = [",
    ]
    for entry in entries:
        (expression,) = TYPES[entry["type"]]
        if entry["type"] in NEEDS_LOCATION_QUANTIZATION:
            expression = expression.replace("LEVEL", entry["location_quantization"])
        lines.append(f"    ({json.dumps(entry['field'])}, {json.dumps(entry['group'])}, "
                     f"{entry['checksum']}, {expression}),")
    return "\n".join(lines + ["];", ""])


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--evidence", type=Path, default=EVIDENCE)
    parser.add_argument("--output", type=Path, default=OUTPUT)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args(argv)
    try:
        refuse_input_path(args.output, (args.evidence, Path(__file__)))
        document = strict_json_loads(args.evidence.read_text(encoding="utf-8"))
        entries = _entries(document)
        wanted = {args.output: render(entries), args.evidence: dump_evidence(document)}
        if args.check:
            stale = [path.name for path, text in wanted.items()
                     if not path.is_file() or path.read_text(encoding="utf-8") != text]
            if stale:
                print(f"ERROR: {', '.join(stale)} differ from the reviewed evidence; "
                      f"rerun without --check", file=sys.stderr)
                return 1
        else:
            with staged_pair(args.output, args.evidence, label="generated") as (table, evidence):
                atomic_write_text(table, wanted[args.output])
                atomic_write_text(evidence, wanted[args.evidence])
        print(f"OK: {len(entries)} scoped field types")
        return 0
    except (ValueError, OSError, KeyError, TypeError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
