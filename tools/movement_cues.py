"""Match measured movement cue assets, retaining each call's own clock and manager."""
from __future__ import annotations

import math

import pyarrow as pa
import pyarrow.compute as pc

import continuous_effects as effects
import continuous_values as values
from inventory_slots import BUILDS, reference
from movement_cue_routes import RULES, SHOT, SLIDE
from movement_timeline import CHECKSUM
from wire_bits import WireError, iter_selected, packed_guid, text_mask

COLUMNS = [*effects.COORDINATES, "field_name", "compatible_checksum", "bit_count", "raw_bits",
           "value_bool", "value_i64", "value_f64", "value_str"]
HEADS = (SHOT + ".EffectContainer", effects.PLAY + ".EffectContainer")
SHOT_ARGS = {k: effects.BEFORE[k] for k in (0, 1, 2, 10, 22, 23, 24)}
SHOT_ARGS.update({k - 4: v for k, v in effects.AFTER.items()})
REQUIRED = {"EffectContainer", "WaitOnReplicationActor", "249", "Translation", "Scale3D",
            "StartMovementTime", "AllianceFilter"}


def selected(export, registry):
    """Read independent writes, then all arguments of selected effect calls.

    Match both raw and typed references so a disagreement survives selection.
    A call can cross an Arrow batch or immediately follow another in one packet.
    """
    ids = [a for a, (leaf, _) in registry.items() if leaf in RULES]
    refs = pa.array(ids, pa.int64())
    packed = pa.array([packed_guid(a) for a in ids], pa.binary())
    write_names = pa.array(list(CHECKSUM))
    write_crcs = pa.array(list(CHECKSUM.values()), pa.uint32())
    head_names = pa.array(HEADS)
    slots = pa.array([0, 1])

    def manager(batch):
        return pc.and_(text_mask(batch, "group_path", pc.equal, effects.CNC),
                       pc.is_in(batch.column("handle"), slots))

    def mask(batch):
        crc = batch.column("compatible_checksum")
        writes = pc.or_kleene(text_mask(batch, "field_name", pc.is_in, write_names),
                              pc.is_in(crc, write_crcs))
        if not ids:
            return writes
        slot = pc.and_(manager(batch), pc.equal(crc, effects.BEFORE[0][1]))
        header = pc.or_kleene(text_mask(batch, "field_name", pc.is_in, head_names), slot)
        asset = pc.or_kleene(pc.is_in(batch.column("raw_bits"), packed),
                             pc.is_in(batch.column("value_i64"), refs))
        return pc.or_kleene(writes, pc.and_(header, asset))

    path = export / "fields.parquet"
    heads = {}
    for i, row in iter_selected(path, COLUMNS, mask):
        if row["field_name"] in CHECKSUM or row["compatible_checksum"] in CHECKSUM.values():
            yield "writes", [(i, row)]
        else:
            heads[i] = row["packet_id"]
    if not heads:
        return
    packets = pa.array(sorted(set(heads.values())), pa.uint32())

    def cue_name(names):
        return pc.or_kleene(pc.starts_with(names, SHOT + "."), pc.starts_with(names, effects.PLAY + "."))

    def in_packets(batch):
        fn = text_mask(batch, "field_name", cue_name)
        return pc.and_(pc.is_in(batch.column("packet_id"), packets), pc.or_kleene(fn, manager(batch)))

    current, found = [], set()
    for i, row in iter_selected(path, COLUMNS, in_packets):
        if current and (i in heads or row["field_name"] in HEADS or i != current[-1][0] + 1):
            yield "cues", current
            current = []
        if i in heads:
            found.add(i)
        if current or i in heads:
            current.append((i, row))
    if current:
        yield "cues", current
    if found != heads.keys():
        raise WireError("movement_cue_boundary")


class Decoder:
    def __init__(self, build, declared, registry, actors):
        self.build, self.declared, self.registry, self.actors = build, declared, registry, actors
        self.continuous = effects.Decoder(build, declared, registry, actors)
        self.signature = effects.signature(SHOT, SHOT_ARGS, declared.get(effects.BASE + ":" + SHOT, {}))

    def _shot(self, rows):
        row = rows[0][1]
        if (row["group_path"] != effects.CNC or row["handle"] != 1
                or self.declared.get(effects.CNC, {}).get(1) != (SHOT, 1392462116)):
            raise WireError("movement_shot_route")
        fields = effects.command_parameters(rows, self.signature, REQUIRED)
        for tag in ("249", "Translation", "Scale3D"):
            values.transform(fields[tag])
        for kind in ("ObjectValues", "FloatValues"):
            if kind in fields:
                r = fields[kind]
                values.values(self.declared.get(effects.TAGS, {}), kind, False,
                              r["raw_bits"], r["bit_count"], r["value_str"])
        for arg in ("WaitOnReplicationActor", "ClientControllerThatTriggered"):
            if arg in fields:
                r = fields[arg]
                reference(r["raw_bits"], r["bit_count"], r["value_i64"])
        values.small(fields["AllianceFilter"], 3, "value_i64")
        return values.scalar(fields["StartMovementTime"], "<f", "value_f64")

    def decode(self, rows):
        if not rows or self.build not in BUILDS:
            raise WireError("movement_cue_scope")
        row = rows[0][1]
        asset = effects.container(self.registry, row)
        leaf = asset["container_path"]
        rule = RULES.get(leaf)
        if (not rule or rule.package != asset["container_package"] or self.build not in rule.builds
                or row["field_name"] != rule.function + ".EffectContainer"):
            raise WireError("movement_cue_asset")
        a, manager = row["actor_net_guid"], row["object_net_guid"]
        owner = self.actors.at(a, row)
        if (not owner or a & 1 or owner["channel_index"] != row["channel_index"] or not manager
                or manager == a or manager & 1 or self.registry.get(manager) != ("EffectManager", a)):
            raise WireError("movement_cue_manager")
        if rule.function == SHOT:
            clock = self._shot(rows)
        else:
            clock = self.continuous.decode(rows)["movement_time"]
        if (clock is None or not math.isfinite(clock) or not (clock * 128).is_integer()
                or not 0 < clock * 128 <= 0xFFFFFFFF):
            raise WireError("movement_cue_clock")
        return dict(asset, actor_net_guid=a, actor_class=owner["class_path"],
                    actor_open_ordinal=owner["physical_row_ordinal"], manager_net_guid=manager,
                    function=rule.function, movement_tick=int(clock * 128), offset_ticks=rule.offset,
                    start_movement_time=clock, is_slide=leaf == SLIDE)
