"""Extract continuous effects, initial state and their supporting observations.

Read the main stream once in physical order. Use --with-checkpoints on a
checkpoint export to compare snapshots without using them as main writes.
Unmatched and repeated observations are retained. A rejected window is
preserved with its reason and makes the command exit nonzero.
"""
from __future__ import annotations

import argparse
from collections import Counter
from contextlib import ExitStack
import json
from pathlib import Path
import sys

import pyarrow as pa

from atomic_io import sha256_file as sha, staged_output, strict_json_loads
import charge_fields as charge
import combat_stream
import communication_calls as voice
from communication_links import Signals
import continuous_effects as effects
from effect_charge import Charges
from effect_custody import Custody
from effect_links import witness, write_line
from effect_participants import Participants
from effect_projectiles import Projectiles
from effect_records import Records
import effect_snapshots as snapshots
import effect_stream as stream
from effect_stream import CHECKPOINTS
from effect_timeline import Timeline
import effect_updates as updates
import location_effects as location
import spike_calls as spike
import team_state as team
from wire_bits import WireError

INPUTS = (*combat_stream.INPUTS, "events.parquet")
SOURCES = (*combat_stream.SOURCES, "extract_effect_states.py", "charge_fields.py", "communication_calls.py",
           "communication_links.py", "controlled_pawns.py", "effect_charge.py", "effect_custody.py",
           "effect_participants.py", "effect_projectiles.py", "effect_records.py", "effect_snapshots.py",
           "effect_sources.py", "effect_stream.py", "effect_timeline.py", "effect_updates.py",
           "location_effects.py", "reload_evidence.py", "spike_calls.py", "team_history.py", "team_state.py")
OUTPUTS = ("commands", "snapshots", "communications", "spike", "history", "links", "custody", "unmatched_haloes",
           "releases", "charges", "plants", "attempts", "registrations", "signals", "pings", "unmatched_pulses")
COUNTS = (*OUTPUTS, "rejected", "selected_rows", "command_rows", "snapshot_rows", "communication_rows",
          "spike_rows", "checkpoint_rows", "initial_items", "checkpoint_items", "repeat_stops",
          "transfers", "projectile_links", "release_evidence", "plant_events", "attempt_stops",
          "controlled_pawns", "attributed_pings", "controlled_pings", "preceding_signals", "following_signals")
ROW_COUNTS = {"commands": "command_rows", "communications": "communication_rows",
              "snapshots": "snapshot_rows", "spike": "spike_rows"}


def _windows(rows, status):
    if status != "decoded":
        return [dict(witness(row, i, None), checkpoint_index=row.get("checkpoint_index"),
                     checkpoint_id=row.get("checkpoint_id")) for i, row in rows]
    return [{"physical_row_ordinal": i, "handle": row["handle"], "field_name": row["field_name"],
             "compatible_checksum": row["compatible_checksum"], "bit_count": row["bit_count"],
             "raw_bits_hex": row["raw_bits"].hex() if row["raw_bits"] is not None else None} for i, row in rows]


class States:
    def __init__(self, roster, plants, files):
        self.roster, self.files = roster, files
        args = roster.build, roster.declared, roster.registry, roster.actors
        self.effects = effects.Decoder(*args)
        self.snapshot = snapshots.Decoder(*args)
        self.location = location.Decoder(*args)
        self.updates = updates.Decoder(*args)
        self.voice = voice.Decoder(*args)
        self.people = Participants(roster, team.Decoder(*args))
        self.timeline = Timeline()
        self.custody = Custody(self.effects)
        self.projectiles = Projectiles(self.custody.gear)
        self.charges = Charges(charge.Decoder(*args), self.custody.gear)
        self.signals = Signals()
        self.records = Records(spike.Decoder(*args), plants)
        self.percentages = {}
        self.counts = Counter(dict.fromkeys(COUNTS, 0))
        self.reasons, self.bases, self.functions = Counter(), Counter(), Counter()

    def emit(self, name, record):
        self.counts[name] += 1
        if record.get("status", "decoded") != "decoded":
            self.counts["rejected"] += 1
            self.reasons[record["status"]] += 1
        write_line(self.files[name], record)

    def _history(self, kind, i, row):
        if kind == "equipment":
            origins = self.projectiles.origins
            reader = origins if origins.relevant(row) else self.custody
        else:
            reader = {"roster": self.roster, "team": self.people.teams, "pawn": self.people.pawns,
                      "charge": self.charges}[kind]
        observation = reader.observe(i, row)
        if observation is not None:
            self.counts["selected_rows"] += 1
            self.emit("history", {**observation, "kind": kind})

    def _command(self, rows):
        i, row = rows[0]
        fn = (row["field_name"] or "").partition(".")[0]
        if fn in location.ROUTES:
            event = self.location.decode(rows)
            self.signals.location(rows, event)
        elif fn in (updates.UPDATE, updates.RECORD):
            event = self.updates.decode(rows)
            if fn == updates.UPDATE:
                self.signals.update(rows, event)
                self.custody.halo(i, row["time_ms"], event)
                if "FXC.Percentage" in event["floats"]:
                    self.percentages[i] = event
            else:
                self.records.effect(rows, event)
        else:
            event = self.effects.decode(rows)
        self.timeline.command(rows, event)
        return event

    def _decode(self, kind, rows, reader):
        if kind == "spike":
            return self.records.observe(rows)
        try:
            if kind == "snapshots":
                if reader is None:
                    raise WireError("effect_checkpoint_declarations")
                event = reader.decode(rows)
                self.timeline.snapshot(rows, event)
                key = "initial_items" if reader.scope is None else "checkpoint_items"
                self.counts[key] += len(event["items"])
            elif kind == "communications":
                event = self.voice.decode(rows)
                self.signals.call(rows, event)
            else:
                event = self._command(rows)
            return event, "decoded"
        except WireError as error:
            return None, str(error)

    def _group(self, kind, rows, reader):
        i, first = rows[0]
        self.counts["selected_rows"] += len(rows)
        self.counts[ROW_COUNTS[kind]] += len(rows)
        if "checkpoint_index" in first:
            self.counts["checkpoint_rows"] += len(rows)
        event, status = self._decode(kind, rows, reader)
        value = {k: first[k] for k in (*combat_stream.COORDS, "group_path")}
        value.update(first_row_ordinal=i, last_row_ordinal=rows[-1][0], checkpoint_index=first.get("checkpoint_index"),
                     checkpoint_id=first.get("checkpoint_id"), event=event, status=status,
                     windows=_windows(rows, status))
        if event and "function" in event:
            self.functions[event["function"]] += 1
            if kind == "communications":
                value["participants"] = self.people.communication(event, first, i)
            elif kind == "spike" and event.get("character_net_guid"):
                value["participant"] = self.people.find(event["character_net_guid"], first, i)
        self.emit(kind, value)

    def read(self, export, with_checkpoints):
        for kind, rows in stream.main(export, self.charges.decoder):
            if kind in ROW_COUNTS:
                self._group(kind, rows, self.snapshot)
            else:
                self._history(kind, *rows[0])
        if with_checkpoints:
            manifest = strict_json_loads((export / "manifest.json").read_bytes())
            for reader, rows in stream.checkpoints(export, manifest):
                self._group("snapshots", rows, reader)

    def _links(self):
        for link in self.timeline.links():
            obs = link["observation"]
            self.bases[link["basis"]] += 1
            self.counts["repeat_stops"] += (link["prior_stop_row_ordinal"] is not None
                                           and obs["function"] in (effects.STOP, location.STOP))
            transfer = self.custody.transfer(link, self.timeline)
            projectile = self.projectiles.match(link, self.timeline)
            self.counts["transfers"] += transfer is not None
            self.counts["projectile_links"] += projectile is not None
            if obs["function"] == updates.UPDATE and obs["first_row_ordinal"] in self.percentages:
                self.charges.update(link, self.percentages[obs["first_row_ordinal"]])
            self.emit("links", dict(link, transfer=transfer, projectile=projectile))

    def compare(self):
        self._links()
        for rec in self.custody.changes():
            self.emit("custody", rec)
        for rec in self.custody.unmatched():
            self.emit("unmatched_haloes", rec)
        for rec in self.charges.releases():
            self.counts["release_evidence"] += rec["evidence"] is not None
            self.emit("releases", rec)
        for rec in self.charges.series():
            self.emit("charges", rec)
        for rec in self.records.plants():
            self.counts["plant_events"] += rec["plant_event_ordinal"] is not None
            self.emit("plants", rec)
        for rec in self.records.attempts():
            self.counts["attempt_stops"] += rec["stop_row_ordinal"] is not None
            self.emit("attempts", rec)
        for rec in self.people.pawns.registrations():
            self.counts["controlled_pawns"] += rec["evidence"] is not None
            self.emit("registrations", rec)
        for rec in self.signals.links():
            self.counts["preceding_signals"] += rec["preceding"] is not None
            self.counts["following_signals"] += rec["following"] is not None
            self.emit("signals", rec)
        for rec in self.signals.pings():
            who = self.people.find(rec["context_net_guid"], rec, rec["first_row_ordinal"])
            self.counts["attributed_pings"] += who is not None
            self.counts["controlled_pings"] += bool(who and who["controlled_pawn"])
            self.emit("pings", dict(rec, participant=who))
        for rec in self.signals.unmatched():
            self.emit("unmatched_pulses", rec)


def write(export, stage, with_checkpoints):
    roster = combat_stream.roster(export)
    with ExitStack() as stack:
        files = {name: stack.enter_context((stage / (name + ".ndjson")).open("w", encoding="utf-8", newline="\n"))
                 for name in OUTPUTS}
        states = States(roster, stream.plants(export), files)
        states.read(export, with_checkpoints)
        states.compare()
    return {"schema_version": 1, "replay_build": roster.build, "with_checkpoints": with_checkpoints,
            "counts": states.counts, "rejection_reasons": states.reasons, "link_bases": states.bases,
            "decoded_functions": states.functions,
            "output_sha256": {path.name: sha(path) for path in stage.glob("*.ndjson")},
            "source_sha256": {name: sha(Path(__file__).with_name(name)) for name in SOURCES}}


def extract(export, out, *, with_checkpoints=False):
    inputs = INPUTS + (CHECKPOINTS if with_checkpoints else ())
    return staged_output(export, out, inputs, lambda stage: write(export, stage, with_checkpoints), prefix=".effects-")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", type=Path, required=True)
    parser.add_argument("--out-dir", type=Path, required=True)
    parser.add_argument("--with-checkpoints", action="store_true", help="also read the checkpoint state tables")
    args = parser.parse_args(argv)
    try:
        doc = extract(args.export_dir, args.out_dir, with_checkpoints=args.with_checkpoints)
    except (OSError, TypeError, KeyError, ValueError, pa.ArrowException) as error:
        print(f"effect state input or output failed ({type(error).__name__})", file=sys.stderr)
        return 1
    for key in ("counts", "rejection_reasons"):
        print(json.dumps(doc[key], sort_keys=True))
    return int(bool(doc["rejection_reasons"]))


if __name__ == "__main__":
    raise SystemExit(main())
