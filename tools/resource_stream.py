"""Select resource components and support rows in their original populations."""
from __future__ import annotations

from collections import defaultdict
from contextlib import closing

import pyarrow as pa
import pyarrow.compute as pc

from ability_resources import COMPONENTS, Decoder
from combat_actors import COUNTERS, SCORES
from effect_links import REFERENCES
from extract_section_observations import CP_FIELDS, FIELDS
from movement_evidence import checkpoint_registries
from replication_schema import read_declarations
from resource_links import KILLS
from wire_bits import WireError, iter_selected, read_parquet, text_mask

NAMES = {p for paths in COMPONENTS.values() for p in paths}
CHECKPOINTS = ("checkpoint_fields.parquet", "checkpoint_actors.parquet", "checkpoint_net_guids.parquet",
               "checkpoint_export_groups.parquet", "checkpoint_export_fields.parquet")
PROBE = ("group_path", "actor_net_guid", "object_net_guid", "field_name", "handle")


def _components(registry):
    return {obj: actor for obj, (path, actor) in registry.items() if path in NAMES}


def _mask(objects, items=None):
    guids = pa.array(sorted(objects), type=pa.uint32())
    actors = pa.array(sorted(items or ()), type=pa.uint32())
    groups = pa.array(sorted(COMPONENTS))

    def select(batch):
        route = pc.or_kleene(
            text_mask(batch, "group_path", pc.is_in, groups),
            pc.is_in(batch.column("object_net_guid"), guids))
        if items is None:
            return route
        handle = batch.column("handle")
        actor = pc.is_in(batch.column("actor_net_guid"), actors)
        owner = pc.or_kleene(
            text_mask(batch, "field_name", pc.equal, "Owner"),
            pc.equal(handle, REFERENCES["Owner"][0]))
        score = pc.and_kleene(
            text_mask(batch, "group_path", pc.equal, SCORES),
            pc.equal(handle, COUNTERS[KILLS][0]))
        counters = pc.or_kleene(
            text_mask(batch, "field_name", pc.equal, KILLS), score)
        return pc.or_kleene(route, pc.or_kleene(counters, pc.and_kleene(actor, owner)))

    return select


class Resources:
    """The component and item sets used by both selection and decoding."""
    def __init__(self, roster):
        self.roster = roster
        self.objects = _components(roster.registry)
        self.items = {a for a in self.objects.values() if a}
        self.mask = _mask(self.objects, self.items)

    def records(self, rows, context, emit):
        roster = self.roster
        decoder = Decoder(roster.build, roster.declared, roster.registry, roster.actors)
        for i, row in rows:
            a, g = row["actor_net_guid"], row["group_path"]
            if g in COMPONENTS or row["object_net_guid"] in self.objects:
                yield decoder.observe(i, row)
            elif row["field_name"] == KILLS or g == SCORES:
                emit("scores", context.score(i, row))
            elif a in self.items and (row["field_name"] == "Owner"
                                      or g == roster.actors.opens.get(a, {}).get("class_path")):
                emit("owners", context.owner(i, row))


def main(export, roster, context, emit):
    resources = Resources(roster)
    rows = iter_selected(export / "fields.parquet", FIELDS, resources.mask, probe_columns=PROBE)
    with closing(rows):
        yield from resources.records(rows, context, emit)


def _scopes(export):
    # One text ID may occur at two indices. A single index must agree
    # across all five tables, including rows outside the selected subset.
    names = {}
    keys = ["checkpoint_index", "checkpoint_id"]
    for table in CHECKPOINTS:
        source = read_parquet(export / table, columns=keys)
        # Dictionaries differ between row groups, and Arrow refuses to group a
        # chunked dictionary across them; group each chunk on its own values.
        for batch in source.to_batches():
            groups = pa.Table.from_batches([batch]).group_by(keys, use_threads=False)
            for row in groups.aggregate([]).to_pylist():
                i, identity = row["checkpoint_index"], row["checkpoint_id"]
                if i is None or identity is None or names.setdefault(i, identity) != identity:
                    raise WireError("resource_checkpoint_identity")
    return set(names)


def snapshots(export, manifest, history):
    scopes = _scopes(export)
    schema = read_declarations(export, manifest, COMPONENTS)
    registries, actors = checkpoint_registries(export, scopes)
    objects = {i: _components(registries[i]) for i in scopes}
    mask = _mask({k for group in objects.values() for k in group})
    pending = defaultdict(list)
    path = export / "checkpoint_fields.parquet"
    for i, row in iter_selected(path, CP_FIELDS, mask, probe_columns=("group_path", "object_net_guid")):
        k = row["checkpoint_index"]
        if row["group_path"] in COMPONENTS or row["object_net_guid"] in objects[k]:
            pending[k].append((i, row))
    for k in sorted(scopes):
        declared = schema[k].members if k in schema else {}
        decoder = Decoder(manifest["replay_build"], declared, registries[k], actors[k], k)
        yield history.compare(k, actors[k], (decoder.observe(i, row) for i, row in pending[k]))
