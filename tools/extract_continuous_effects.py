"""Reconstruct effect commands, same-manager stop links and firearm reload evidence.

Includes component plays, plays from the equippable and component stops.
Repeated stops, unmatched observations and rejected raw windows stay visible.
Checkpoint snapshots do not contribute to these main-stream lifetimes.
"""
from __future__ import annotations

import argparse
from collections import Counter
from contextlib import closing
import json
from pathlib import Path
import sys

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import sha256_file as sha, staged_output, write_line
import continuous_effects as wire
from continuous_tracks import Commands
from reload_evidence import AMMO, AMOUNT, CURRENT, EQUIP, MACHINE, Equipment
from replication_schema import main_declarations
from wire_bits import WireError, iter_selected, load_net_guids, read_parquet, text

INPUTS = ("manifest.json", "fields.parquet", "actors.parquet", "net_guids.parquet", "events.parquet")
COLUMNS = [*wire.COORDINATES, "field_name", "compatible_checksum", "bit_count", "raw_bits",
           "value_i64", "value_f64", "value_bool", "value_str"]
OUTPUTS = ("commands.ndjson", "links.ndjson", "writes.ndjson", "reloads.ndjson", "beam.ndjson")
COUNTS = ("parameter_rows", "calls", "decoded", "rejected", "plays", "client_plays", "stops", "explicit_stop_type",
          "single_stop", "unmatched_play", "ambiguous_plays", "repeated_stops", "matched_stops", "matched_explicit_type",
          "unmatched_stops", "writes", "rejected_writes", "state_matches", "reported_ammo", "prior_ammo_matches",
          "reload_states", "reload_with_play",
          "reload_with_stop", "reload_transfers", "beam_writes", "beam_increases_over_one", "beam_increases_with_kill")


def _fields(export, evidence, output, counts, reasons):
    def mask(batch):
        names, group = text(batch, "field_name"), text(batch, "group_path")
        slot = batch.column("handle")
        routed = pc.and_(pc.equal(group, wire.CNC), pc.or_(pc.equal(slot, 0), pc.equal(slot, 2)))
        valid = pc.or_kleene(routed, pc.starts_with(names, wire.PLAY))
        valid = pc.or_kleene(valid, pc.starts_with(names, wire.STOP))
        valid = pc.or_kleene(valid, pc.is_in(names, pa.array([EQUIP, "Owner"])))
        for g, n in ((MACHINE, CURRENT), (AMMO, AMOUNT)):
            valid = pc.or_kleene(valid, pc.and_(pc.equal(group, g), pc.equal(names, n)))
        return valid

    for i, row in iter_selected(export / "fields.parquet", COLUMNS, mask):
        if row["field_name"] in (EQUIP, CURRENT, AMOUNT, "Owner") and row["group_path"] != wire.CNC:
            entry = evidence.observe(i, row)
            if entry:
                counts["writes"] += 1
                if entry["status"] != "decoded":
                    counts["rejected_writes"] += 1
                    reasons[entry["status"]] += 1
                write_line(output, entry)
        else:
            yield i, row


def _window(first, ordinal, row):
    raw = row["raw_bits"]
    return {"physical_row_ordinal": ordinal, "field_name": row["field_name"], "bit_count": row["bit_count"],
            "compatible_checksum": row["compatible_checksum"], "raw_bits_hex": raw.hex() if raw is not None else None,
            **{k: row[k] for k in wire.COORDINATES if row[k] != first[k]}}


def _commands(source, decoder, commands, counts, reasons):
    for rows in wire.grouped(source, decoder.build):
        first = rows[0][1]
        counts["parameter_rows"] += len(rows)
        counts["calls"] += 1
        try:
            event, status = decoder.decode(rows), "decoded"
        except WireError as error:
            event, status = None, str(error)
            counts["rejected"] += 1
            reasons[status] += 1
        else:
            counts["decoded"] += 1
            counts["stops" if event["function"] == wire.STOP else "plays"] += 1
            counts["client_plays"] += event["function"] == wire.CLIENT
            counts["explicit_stop_type"] += event["stop_effect_type"] is not None
            commands.add(event, rows)
        yield {"identity": {k: first[k] for k in wire.COORDINATES}, "status": status, "event": event,
               "parameters": [_window(first, ordinal, row) for ordinal, row in rows]}


def write(export, stage):
    manifest = json.loads((export / "manifest.json").read_text(encoding="utf-8"))
    decoder = wire.Decoder(manifest["replay_build"], main_declarations(manifest),
                           load_net_guids(export, "path", "outer_net_guid"),
                           wire.Actors.read(export, include_static=True))
    counts, reasons = Counter(dict.fromkeys(COUNTS, 0)), Counter()
    evidence, commands = Equipment(decoder), Commands()
    with ((stage / "commands.ndjson").open("w", encoding="utf-8", newline="\n") as calls,
          (stage / "writes.ndjson").open("w", encoding="utf-8", newline="\n") as writes,
          closing(_fields(export, evidence, writes, counts, reasons)) as source):
        for record in _commands(source, decoder, commands, counts, reasons):
            write_line(calls, record)
    with (stage / "links.ndjson").open("w", encoding="utf-8", newline="\n") as links:
        for link in commands.links(evidence, counts):
            write_line(links, link)
    with (stage / "reloads.ndjson").open("w", encoding="utf-8", newline="\n") as reloads:
        for reload in evidence.reloads(counts):
            write_line(reloads, reload)
    events = read_parquet(export / "events.parquet", columns=["group", "time1", "word0", "word1"])
    with (stage / "beam.ndjson").open("w", encoding="utf-8", newline="\n") as beam:
        for update in evidence.beam(events.to_pylist(), counts):
            write_line(beam, update)
    return {"schema_version": 1, "replay_build": decoder.build, "counts": counts, "rejection_reasons": reasons,
            "output_sha256": {name: sha(stage / name) for name in OUTPUTS},
            "source_sha256": {name: sha(Path(__file__).with_name(name)) for name in (
                "extract_continuous_effects.py", "continuous_tracks.py", "continuous_effects.py", "continuous_values.py",
                "reload_evidence.py", "effect_links.py", "inventory_slots.py", "movement_evidence.py",
                "wire_bits.py", "replication_schema.py", "atomic_io.py")}}


def extract(export, out):
    return staged_output(export, out, INPUTS, lambda stage: write(export, stage), prefix=".continuous-")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", required=True, type=Path)
    parser.add_argument("--out-dir", required=True, type=Path)
    args = parser.parse_args(argv)
    try:
        result = extract(args.export_dir, args.out_dir)
    except (OSError, KeyError, ValueError, TypeError, pa.ArrowException) as error:
        print(f"continuous effects: {error}", file=sys.stderr)
        return 1
    for key in ("counts", "rejection_reasons"):
        print(json.dumps(result[key], sort_keys=True))
    return int(bool(result["rejection_reasons"]))


if __name__ == "__main__":
    raise SystemExit(main())
