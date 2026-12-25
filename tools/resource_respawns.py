"""Independent body life and ultimate markers, including the Smonk smoke limits."""
from __future__ import annotations

from collections import defaultdict
from contextlib import closing, nullcontext

import pyarrow as pa
import pyarrow.compute as pc

from combat_reports import _typed
from continuous_values import scalar
from effect_links import witness
from extract_kill_ledger import MAX_REPLICATION_LAG_MS, validate_event_payload
from extract_section_observations import FIELDS
from inventory_slots import BUILDS, INVENTORY, SHIFTED
from resource_history import ORDER, TIME
from wire_bits import WireError, iter_selected, require_field_clock, text_mask

BODY = "/Game/Characters/Smonk/Smonk_PC.Smonk_PC_C"
FORM = "/Game/Characters/Smonk/Smonk_PostDeath_PC.Smonk_PostDeath_PC_C"
ITEM = ("/Game/Characters/Smonk/S0/Ability_E/MapTargetSmoke/"
        "Ability_Smonk_E_MapTargetSmokeV2.Ability_Smonk_E_MapTargetSmokeV2_C")
LIFE = ("RespawnNumber", 1835148649)
ULTIMATE = "EReplayEventGroup::CharacterUltimateUsed"
OBSERVED = BUILDS - {"++Ares-Core+release-" + version for version in ("12.10", "12.11", "13.00")}
DIRECT = frozenset(f"/Game/Characters/{agent}/{agent}_PC.{agent}_PC_C" for agent in (
    "AggroBot", "BountyHunter", "Breach", "Cable", "Cashew", "Clay", "Deadeye", "Grenadier",
    "Guide", "Gumshoe", "Hunter", "Iris", "Killjoy", "Mage", "Nox", "Pandemic", "Paprika",
    "Phoenix", "Pine", "Rift", "Sarge", "Sequoia", "Smonk", "Sprinter", "Stealth", "Terra",
    "Thorne", "Vampire", "Wraith", "Wushu",
))


class BodySignals:
    """Only direct character classes. Forms and devices also receive initial zeros."""

    paths, builds = DIRECT, BUILDS

    def __init__(self, roster):
        self.roster = roster
        self.bodies = {a for a, r in roster.actors.opens.items() if r["class_path"] in self.paths}
        self.handle = 25 if roster.build in SHIFTED else 24
        self.last = {}
        self.by_time = defaultdict(list)
        self.ults = defaultdict(list)

    def _value(self, row):
        a, obj = row["actor_net_guid"], row["object_net_guid"]
        r = self.roster
        actor = r.actors.at(a, row)
        if (a not in self.bodies or not actor or a & 1 or row["channel_index"] != actor["channel_index"]
                or not obj or obj & 1 or r.registry.get(obj) != ("InventoryComponent", a)):
            raise WireError("resource_life_actor")
        if (r.build not in self.builds or row["group_path"] != INVENTORY or row["handle"] != self.handle
                or (row["field_name"], row["compatible_checksum"]) != LIFE
                or r.declared.get(INVENTORY, {}).get(self.handle) != LIFE):
            raise WireError("resource_life_declaration")
        _typed(row, "value_i64")
        value = scalar(row, "<i", "value_i64")
        if value < 0:
            raise WireError("resource_life_number")
        return value

    def observe(self, i, row):
        require_field_clock(i, row)
        a = row["actor_net_guid"]
        before = self.last.get(a)
        try:
            value = self._value(row)
            if before and (ORDER(before) >= i or TIME(before) > TIME(row) or before["packet_id"] > row["packet_id"]):
                raise WireError("resource_life_order")
            status = "decoded"
        except WireError as exc:
            status, value = str(exc), None
        if value is None or (before and before["object_net_guid"] != row["object_net_guid"]):
            before = None
        result = dict(witness(row, i, value), status=status, previous_row_ordinal=before and ORDER(before),
                      difference=value-before["value"] if before else None)
        if value is None:
            result["raw_bits_hex"] = None
        self.last[a] = result if value is not None else None
        self.by_time[a, TIME(row)].append(result)
        return result

    def event(self, i, row):
        if row["group"] != "characterUltimateUsed" and row["payload_name"] != ULTIMATE:
            return None
        a = row["word0"]
        if a not in self.bodies:
            return None
        issue = validate_event_payload(row, 1, 11, ULTIMATE) if row["group"] == "characterUltimateUsed" else "group"
        result = dict(event_row_ordinal=i, actor_net_guid=a, time_ms=row["time1"], status=issue or "decoded")
        if not issue:
            self.ults[a].append(result)
        return result

    def at(self, actor, t):
        def ult(time):
            return [r["event_row_ordinal"] for r in self.ults.get(actor, ())
                    if 0 <= time-TIME(r) <= MAX_REPLICATION_LAG_MS]

        rows = self.by_time.get((actor, t), ())
        diff = rows[0]["difference"] if len(rows) == 1 else None
        return dict(respawn_rows=list(map(ORDER, rows)), advanced=diff == 1 if diff is not None else None,
                    shifted_respawn_rows=list(map(ORDER, self.by_time.get((actor, t+2000), ()))),
                    ultimate_rows=ult(t), shifted_ultimate_rows=ult(t+2000))

    def life_mask(self):
        if not self.bodies:
            return None
        actors = pa.array(sorted(self.bodies), pa.uint32())

        def select(batch):
            group = text_mask(batch, "group_path", pc.equal, INVENTORY)
            identity = pc.or_kleene(text_mask(batch, "field_name", pc.equal, LIFE[0]),
                                    pc.equal(batch.column("handle"), self.handle))
            checksum = pc.equal(batch.column("compatible_checksum"), LIFE[1])
            return pc.and_kleene(pc.is_in(batch.column("actor_net_guid"), actors),
                                 pc.or_kleene(checksum, pc.and_kleene(group, identity)))

        return select

    def records(self, export, events, *, rows=None):
        if not self.bodies:
            return
        for i, row in enumerate(events):
            if item := self.event(i, row):
                yield "ultimates", item
        if rows is None:
            probe = ["actor_net_guid", "group_path", "field_name", "handle", "compatible_checksum"]
            source = closing(iter_selected(export / "fields.parquet", FIELDS, self.life_mask(),
                                           probe_columns=probe))
        else:
            source = nullcontext(rows)
        with source as selected:
            for i, row in selected:
                yield "respawns", self.observe(i, row)


class Signals(BodySignals):
    """Keep the smoke resource analysis scoped to its original character and builds."""

    paths, builds = {BODY}, OBSERVED
