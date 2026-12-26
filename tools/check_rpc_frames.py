"""Audit recovered calls against main-stream field export chronology.

Supply the numeric TSV from the field_exports example and a --checkpoints
export of the SAME replay. Counts, IDs and checksums are consistency tests,
not a source identity. Never mix files. Only the measured stable groups
and single declaration per field are accepted. A co-occurring command
alone does not establish an alias or a causal link.
Exit 1 on any failure, 2 when the export holds no recovered call to check.
"""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from contextlib import closing
from dataclasses import dataclass, field
import json
from pathlib import Path
import sys

import pyarrow as pa

import extract_recovered_rpcs as rpc
from atomic_io import console, load_manifest
from export_scan import is_u32
from replication_schema import main_declarations, registries
import rpc_signatures as sig
from summary_counters import is_u64_count
from wire_bits import ExactBits, WireError


def number(value, width=32):
    if (not value.isascii() or not value.isdecimal() or len(value) > 20
            or (len(value) > 1 and value.startswith("0")) or int(value) >= 1 << width):
        raise ValueError("invalid trace integer")
    return int(value)


@dataclass(frozen=True)
class Declaration:
    frame: int
    time_ms: int
    first: int
    end: int
    ordinal: int
    slots: int
    handle: int
    name: str
    checksum: int

    def coincides(self, identity):
        packet = identity["packet_id"]
        if packet < self.first or identity["time_ms"] < self.time_ms:
            raise ValueError("call precedes declaration")
        if packet < self.end:
            if identity["time_ms"] != self.time_ms:
                raise ValueError("inconsistent frame timestamp")
            return True
        return False

    def accepts(self, raw, width):
        """Check just the handle and envelope length as an ambiguity control."""
        bits = ExactBits(raw, width)
        try:
            return (bits.serialize_int(max(self.slots, 2)) == self.handle
                    and bits.packed() == bits.remaining())
        except WireError:
            return False


@dataclass
class Trace:
    build: str
    frames: int = 0
    packets: int = 0
    commands: int = 0
    fields: dict = field(default_factory=dict)
    by_frame: dict = field(default_factory=lambda: defaultdict(list))

    @classmethod
    def read(cls, stream, manifest):
        quality = manifest["quality"]
        errors = ("unknown_chunks", "replay_data_trailing_bytes", "frame_non_finite_times")
        if (any(not is_u64_count(quality[k]) or quality[k] for k in errors)
                or not is_u64_count(quality["export_groups"])
                or not is_u64_count(quality["net"]["packets"])):
            raise ValueError("incomplete main stream or invalid quality counters")
        members = main_declarations(manifest)
        paths = {g["path_name_index"]: g["path"] for g in manifest["net_field_export_groups"]}
        if not all(map(is_u32, paths)) or len(paths) != len(members) or len(paths) != quality["export_groups"]:
            raise ValueError("ambiguous group index or inconsistent group count")
        if stream.readline().rstrip("\r\n") != "vrfkit-field-exports\t1":
            raise ValueError("expected field_exports version 1")
        trace = cls(manifest["replay_build"])
        sizes = {}
        last, last_time, last_first, last_end, ordinal = -1, 0, 0, 0, 0
        for line in stream:
            tag, *parts = line.rstrip("\r\n").split("\t")
            if tag == "S":
                if len(parts) != 10 or stream.read(1):
                    raise ValueError("malformed or non-final summary")
                trace.frames, trace.packets, commands, fields, groups, *errors = (
                    number(x, 64) for x in parts)
                if (any(errors) or trace.frames <= last or trace.packets != quality["net"]["packets"]
                        or trace.packets < last_end or (trace.frames == last + 1 and trace.packets != last_end)
                        or commands != trace.commands or fields != len(trace.fields)
                        or groups != len(paths) or groups != len(sizes)
                        or fields != sum(map(len, members.values()))):
                    raise ValueError("trace summary or manifest mismatch")
                return trace
            if tag != "D" or len(parts) != 10:
                raise ValueError("expected a complete export command")
            frame = number(parts[0], 64)
            time_ms = number(parts[1])
            first, end = (number(v, 64) for v in parts[2:4])
            i, index, slots = map(number, (parts[4], parts[5], parts[7]))
            if frame == last:
                if (time_ms, first, end) != (last_time, last_first, last_end):
                    raise ValueError("inconsistent command frame")
            else:
                if (frame < last or time_ms < last_time or first < last_end or end < first
                        or (frame == last + 1 and first != last_end)):
                    raise ValueError("invalid frame order or packet interval")
                last, last_time, last_first, last_end, ordinal = frame, time_ms, first, end, 0
            if i != ordinal:
                raise ValueError("nonconsecutive command ordinal")
            ordinal += 1
            trace.commands += 1
            if parts[6]:
                declared = number(parts[6])
                if sizes.setdefault(index, declared) != declared:
                    raise ValueError("changing group size")
            if index not in paths or sizes.get(index) != slots:
                raise ValueError("unknown group or inconsistent slots")
            if not parts[8] and not parts[9]:
                continue
            h, checksum = map(number, parts[8:10])
            path = paths[index]
            entry = members[path].get(h)
            if (h >= slots or entry is None or entry[1] != checksum or (path, h) in trace.fields):
                raise ValueError("unmatched or repeated field")
            cmd = Declaration(frame, time_ms, first, end, i, slots, h, entry[0], checksum)
            trace.fields[path, h] = cmd
            if path.endswith(sig.CNC):
                trace.by_frame[frame].append(cmd)
        raise ValueError("missing trace summary")

    def require(self, path, handle, name, checksum):
        cmd = self.fields.get((path, handle))
        if (not is_u32(handle) or not is_u32(checksum) or cmd is None
                or (cmd.name, cmd.checksum) != (name, checksum)):
            raise ValueError("missing or inconsistent declaration")
        return cmd


def check_calls(trace, records):
    """Check decoded observations in order. No second name-based alias selection."""
    counts = Counter(dict.fromkeys(("calls", "parameters", "nested_members", "same_frame", "earlier_frame",
                                    "sole_matching_envelope", "multiple_matching_envelopes"), 0))
    for record in records:
        row, call = record["identity"], record["call"]
        if not call or record["status"] != "decoded":
            raise ValueError("rejected call in recovered RPCs")
        if not is_u32(row["packet_id"]) or not is_u32(row["time_ms"]) or row["packet_id"] >= trace.packets:
            raise ValueError("packet outside main stream")
        cmd = trace.require(call["declaration_group"], call["function_handle"], call["function"],
                            call["function_checksum"])
        if not is_u32(call["slots"]) or cmd.slots != call["slots"]:
            raise ValueError("main-stream slot count mismatch")
        for arg in call["parameters"]:
            param = trace.require(call["parameter_group"], arg["handle"], arg["name"], arg["compatible_checksum"])
            param.coincides(row)
            counts["parameters"] += 1
            if arg["name"] in ("WorldLocation", "DamageResponseList", "AkSwitchArray"):
                _, _, functions = sig.layout(row["group_path"], trace.build)
                for member in functions[cmd.handle].nested:
                    trace.require(call["parameter_group"], *member).coincides(row)
                    counts["nested_members"] += 1
        counts["calls"] += 1
        if cmd.coincides(row):
            raw, width = bytes.fromhex(record["raw_bits_hex"]), row["bit_count"]
            if not cmd.accepts(raw, width):
                raise ValueError("inconsistent call envelope")
            multiple = any(other is not cmd and other.accepts(raw, width)
                           for other in trace.by_frame[cmd.frame])
            counts["multiple_matching_envelopes" if multiple else "sole_matching_envelope"] += 1
            counts["same_frame"] += 1
        else:
            counts["earlier_frame"] += 1
    return counts


def check(export, path):
    manifest = load_manifest(export)
    with path.open(encoding="ascii") as stream:
        trace = Trace.read(stream, manifest)
    schema = rpc.schema_for(export, manifest)
    registry, actors = registries(export, False)
    calls = rpc.observations(export, schema, registry[None], actors[None])
    with closing(calls):
        counts = check_calls(trace, calls)
    return {"frames": trace.frames, "packets": trace.packets, "commands": trace.commands,
            "fields": len(trace.fields), **counts}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", type=Path, required=True)
    parser.add_argument("--trace", type=Path, required=True)
    args = parser.parse_args()
    try:
        report = check(args.export_dir, args.trace)
    except (OSError, ValueError, TypeError, KeyError, pa.ArrowException) as error:
        console(f"check-rpc-frames: {error}", file=sys.stderr)
        return 1
    print(json.dumps(report, sort_keys=True))
    return 0 if report["calls"] else 2


if __name__ == "__main__":
    raise SystemExit(main())
