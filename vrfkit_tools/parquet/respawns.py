"""Independent inventory life counters and observed ultimate event coordinates."""
from __future__ import annotations

from collections import defaultdict

from ..wire import WireError, check_typed_column, require_u32_keys
from .ability_classes import CHARACTER_CLASSES
from .events import event_candidate, event_issue
from .export_scan import RELEASE_PREFIX, SAMPLED_26
from .inventory_slots import BUILDS, INVENTORY, SHIFTED
from .parameters import scalar, witness
from .reader import match_labels

BODY = "/Game/Characters/Smonk/Smonk_PC.Smonk_PC_C"
FORM = "/Game/Characters/Smonk/Smonk_PostDeath_PC.Smonk_PostDeath_PC_C"
ITEM = ("/Game/Characters/Smonk/S0/Ability_E/MapTargetSmoke/"
        "Ability_Smonk_E_MapTargetSmokeV2.Ability_Smonk_E_MapTargetSmokeV2_C")
LIFE = ("RespawnNumber", 1835148649)
DIRECT = frozenset(CHARACTER_CLASSES)


def typed(row, column):
    if column is not None and row.get(column) is None:
        raise WireError("report_columns")
    check_typed_column(row, column, "report_columns")


class BodySignals:
    def __init__(self, roster, *, smoke=False):
        self.roster = roster
        paths = {BODY} if smoke else DIRECT
        self.builds = SAMPLED_26 if smoke else BUILDS
        self.bodies = {a for a, row in roster.actors.opens.items() if row["class_path"] in paths}
        self.handle = 25 if roster.build in SHIFTED else 24
        self.last = {}
        self.by_time, self.ults = defaultdict(list), defaultdict(list)

    def mask(self):
        import pyarrow as pa
        import pyarrow.compute as pc

        bodies = pa.array(sorted(self.bodies), type=pa.uint32())
        groups = match_labels("group_path", [INVENTORY])
        name = match_labels("field_name", [LIFE[0]])

        def select(batch):
            candidate = pc.and_kleene(groups(batch), pc.or_kleene(name(batch), pc.equal(batch["handle"], self.handle)))
            checksum = pc.equal(batch["compatible_checksum"], LIFE[1])
            return pc.and_kleene(pc.is_in(batch["actor_net_guid"], bodies), pc.or_kleene(candidate, checksum))

        return select

    def _number(self, row):
        guid, obj = row["actor_net_guid"], row["object_net_guid"]
        if (guid not in self.bodies or guid & 1 or not obj or obj & 1 or not self.roster.actors.on_channel(row)
                or self.roster.registry.get(obj) != ("InventoryComponent", guid)):
            raise WireError("resource_life_actor")
        if (self.roster.build not in self.builds or row["group_path"] != INVENTORY or row["handle"] != self.handle
                or LIFE != (row["field_name"], row["compatible_checksum"])
                or self.roster.declared.get(INVENTORY, {}).get(self.handle) != LIFE):
            raise WireError("resource_life_declaration")
        typed(row, "value_i64")
        count = scalar(row, "i")
        if count < 0:
            raise WireError("resource_life_number")
        return count

    def observe(self, i, row):
        require_u32_keys(i, row, "fields", "time_ms", "packet_id")
        actor = row["actor_net_guid"]
        prev = self.last.get(actor)
        try:
            n = self._number(row)
            if prev and (i <= prev["physical_row_ordinal"] or prev["time_ms"] > row["time_ms"]
                         or prev["packet_id"] > row["packet_id"]):
                raise WireError("resource_life_order")
            reason = "decoded"
        except WireError as error:
            n, reason, prev = None, str(error), None
        if prev and prev["object_net_guid"] != row["object_net_guid"]:
            prev = None
        record = dict(witness(i, row, n), status=reason, previous_row_ordinal=prev and prev["physical_row_ordinal"],
                      difference=n - prev["value"] if prev else None)
        if n is None:
            record["raw_bits_hex"] = None
        self.by_time[actor, row["time_ms"]].append(record)
        self.last[actor] = record if n is not None else None
        return record

    def select(self, scan):
        return scan.defer(mask=self.mask()) if self.bodies else ()

    def records(self, selected, events):
        if self.bodies:
            for i, event in enumerate(events):
                actor = event["word0"]
                group = event_candidate(event, "characterUltimateUsed")
                if group and actor in self.bodies:
                    error = event_issue(event, group, "group")
                    result = dict(actor_net_guid=actor, event_row_ordinal=i, time_ms=event["time1"],
                                  status=error or "decoded")
                    if not error:
                        self.ults[actor].append(result)
                    yield "ultimates", result
            for i, row in selected:
                yield "respawns", self.observe(i, row)

    def at(self, actor, ms):
        def ultimates(at):
            return [r["event_row_ordinal"] for r in self.ults.get(actor, ()) if 0 <= at - r["time_ms"] <= 50]

        rows = self.by_time.get((actor, ms), ())
        delta = rows[0]["difference"] if len(rows) == 1 else None
        return dict(respawn_rows=[r["physical_row_ordinal"] for r in rows],
                    advanced=delta == 1 if delta is not None else None,
                    shifted_respawn_rows=[r["physical_row_ordinal"] for r in self.by_time.get((actor, ms + 2000), ())],
                    ultimate_rows=ultimates(ms), shifted_ultimate_rows=ultimates(ms + 2000))
