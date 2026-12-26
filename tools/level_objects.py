"""Corroborate break, evacuation door and sound barrier commands."""
from __future__ import annotations

from collections import defaultdict
from contextlib import closing

import pyarrow as pa
import pyarrow.compute as pc

from level_panels import PHASE, STATES
import rpc_signatures as sig
from wire_bits import WireError, iter_selected, text_mask


class ObjectEvidence:
    def __init__(self):
        self.properties = defaultdict(list)
        self.phases = []

    @classmethod
    def read(cls, export, names, columns, *, collect):
        evidence = cls()
        groups = pa.array(sorted(names), pa.string())

        def mask(batch):
            if not names:
                return pa.repeat(False, batch.num_rows)
            selected = text_mask(batch, "group_path", pc.is_in, groups)
            if sig.BARRIER in names:
                return pc.or_kleene(selected, text_mask(batch, "field_name", pc.equal, PHASE))
            return selected

        # A row group without object writes can still contain commands or inputs.
        with closing(iter_selected(export / "fields.parquet", [*columns, "value_i64"], mask, collect=collect)) as rows:
            for i, row in rows:
                if row["field_name"] == PHASE:
                    evidence.phases.append((i, row))
                elif row["field_name"] != sig.UNRESOLVED:
                    evidence.properties[row["actor_net_guid"]].append((i, row))
        return evidence

    @staticmethod
    def _property(row, field, handle, width, values):
        if (field["group_path"] != row["group_path"] or field["channel_index"] != row["channel_index"]
                or field["object_net_guid"] is not None or field["field_name"] is not None
                or field["compatible_checksum"] is not None or field["handle"] != handle
                or field["bit_count"] != width or field["raw_bits"] not in [bytes([v]) for v in values]):
            raise WireError("level_property")

    def _phase(self, row, ordinal, call, schema, actors):
        phases = [(i, r) for i, r in self.phases if i < ordinal]
        if not phases:
            raise WireError("barrier_phase")
        i, phase = phases[-1]
        time = phase["time_ms"]
        delay = row["time_ms"] - time
        # Only the presence of the bit, never a reconstructed false.
        value = 4 if call["parameters"] else 3
        path = actors.get(phase["actor_net_guid"])
        if (path not in STATES or phase["group_path"] != path + sig.CNC or phase["handle"] != 25
                or phase["object_net_guid"] is not None or phase["compatible_checksum"] != sig.PHASE[2]
                or phase["bit_count"] != 8 or phase["raw_bits"] != bytes([value])
                or phase["value_i64"] not in (None, value) or phase["packet_id"] >= row["packet_id"]
                or not 0 < delay <= 500 or sum(r["time_ms"] == time for _, r in self.phases) != 1):
            raise WireError("barrier_phase")
        schema.require(path + sig.CNC, 25, "MulticastSetPhase", 1520891497)
        schema.require(sig.SHOOTER + "ShooterGameState:MulticastSetPhase", *sig.PHASE)
        return {"physical_row_ordinal": i, "time_ms": time, "packet_id": phase["packet_id"],
                "delay_ms": delay, "value": value}

    def check(self, row, ordinal, call, level, schema, registry, actors):
        key = row["group_path"]
        path = level["path"]
        package = registry[level["world_net_guid"]][1]
        expected = f"/Game/Maps/{path.split('_', 1)[0]}/{path}"
        if not package or registry.get(package, (None, None))[0] != expected:
            raise WireError("level_package")
        props = self.properties[row["actor_net_guid"]]
        start = level["open"]
        opening = [(i, r) for i, r in props if r["packet_id"] == start["packet_id"]]
        specs = [(3, 3, (1,)), (12, 3, (3,))]
        if key == sig.DOOR:
            specs.extend(((17, 3, range(4)), (18, 2, (0, 1))))
        if len(opening) != len(specs):
            raise WireError("level_opening")
        for j, ((i, r), spec) in enumerate(zip(opening, specs)):
            if i != opening[0][0] + j or i >= ordinal or r["time_ms"] != start["time_ms"]:
                raise WireError("level_opening")
            self._property(row, r, *spec)
        result = {"opening_rows": [i for i, _ in opening]}
        if key == sig.BARRIER:
            result["phase"] = self._phase(row, ordinal, call, schema, actors)
        elif key != sig.DOOR:
            # A pot on 13.01 opened long before its break. Its two
            # initialization properties still precede the hide write.
            hidden = [(i, r) for i, r in props if r["handle"] == 1]
            delayed = (key == sig.POT and row["time_ms"] > start["time_ms"]
                       and row["packet_id"] > start["packet_id"] + 1
                       and schema.build == sig.PREFIX + "13.01" and len(props) == 3)
            if len(hidden) != 1 or (not delayed and (row["packet_id"] != start["packet_id"] + 1
                                                     or row["time_ms"] != start["time_ms"])):
                raise WireError("break_sequence")
            j, field = hidden[0]
            self._property(row, field, 1, 1, (1,))
            delay = field["time_ms"] - row["time_ms"]
            if j <= ordinal or field["packet_id"] <= row["packet_id"] or not 900 <= delay <= 1100:
                raise WireError("break_sequence")
            result["hidden"] = {"physical_row_ordinal": j, "time_ms": field["time_ms"],
                                "packet_id": field["packet_id"], "delay_ms": delay}
        return result
