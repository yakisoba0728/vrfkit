"""Join gameplay effect contexts to cast locations and tactical map clicks.

Requires a checkpoint export. The output directory must be new and outside
the export. The effects/ report retains the original windows. All links are
main-stream observations. Neither player IDs nor cast credit are assigned.
"""
from __future__ import annotations

from bisect import bisect_left
from collections import Counter, defaultdict
from contextlib import closing

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest, report_tool, write_line, write_streams
from domain_report import artifact_hashes
from effect_casts import CLICK_MS, SPAWN_MS, SMOKES, CastIndex, Timeline, associate
from effect_links import actor_ref, witness
import extract_ability_stats as stats
import extract_gameplay_effects as gas
import extract_map_targeting as maps
from inventory_slots import BUILDS, MULTI, SLOT_FIELDS, InventoryState
from replication_schema import main_declarations
from wire_bits import OTHER_TYPED, PROPERTY_SUFFIX, WireError, iter_selected, text_mask

INPUTS = (*gas.INPUTS, "events.parquet")
PENDING_LIMIT = 64 << 20  # Combined budget for three secondary field selections.
COUNTERS = ("main_updates", "candidate_updates", "contexts", "linked_contexts", "linked_updates",
            "final_candidates", "repeated_positions", "outside_packet_interval", "observed_before",
            "linked_observed_before", "history_candidates", "history_observed_before",
            "history_repeated_positions", "history_only", "final_only",
            "casts", "casts_with_contexts", "map_points", "linked_map_points",
            "linked_contexts_with_map_points", "word_agrees", "word_differs", "order_or_word_unknown",
            "invalid_state_writes", "rejected")
TARGET_SIGNATURE = {18: ("AffectedTargetsArray", 1657992962), 19: ("AffectedPlayer", 1155505403),
                    20: ("Value", 1449763166)}
EARLY_STATISTIC = frozenset(f"++Ares-Core+release-{b}" for b in (
    "11.06", "11.07", "11.08", "11.09", "11.10", "11.11", "12.00", "12.01", "12.02"))
BAD_STATS = ("array windows that did not parse", "EffectLocations windows that did not decode",
             "EffectLocations element rows that disagree with their window", "unrecognised member rows",
             "elements without an identity", "player ids not in the manifest")


def checked_statistics(export, declared, build, *, collect=()):
    if stats.GROUP in declared:
        actual = {h: (PROPERTY_SUFFIX.sub("", name), checksum)
                  for h, (name, checksum) in declared[stats.GROUP].items()}
        partial = stats.CAST_SIGNATURE | stats.EFFECT_SIGNATURE
        if build in EARLY_STATISTIC:
            partial[14] = ("Statistic", 2902927578)
        if actual != partial | TARGET_SIGNATURE and not (
                build == "++Ares-Core+release-13.01" and actual in (stats.CAST_SIGNATURE, partial)):
            raise WireError("cast_declaration")
    result = stats._build(export, collect=collect, observations=True)
    if result["casts"] and stats.GROUP not in declared:
        raise WireError("cast_missing_declaration")
    if any(result["counts"][key] for key in BAD_STATS):
        raise WireError("cast_source_disagreement")
    return result


def context_groups(directory, counts):
    """Group by the exact four references/values, retaining each update.
    Exclude contexts that cannot identify three distinct dynamic actors."""
    groups = {}
    with gas.main_changes(directory) as changes:
        for ordinal, row, item in changes:
            counts["main_updates"] += 1
            context = item["context"]
            refs = tuple(context[k + "_net_guid"] for k in ("source", "causer", "associated"))
            if len(set(refs)) < 3 or not all(v and not v & 1 for v in refs):
                continue
            key = (*refs, context["extra_word"])
            if key not in groups:
                groups[key] = {**context, "updates": [], "cast_index": None}
            groups[key]["updates"].append({
                "physical_row_ordinal": ordinal, "time_ms": row["time_ms"],
                "packet_id": row["packet_id"],
                "target_net_guid": row["actor_net_guid"], "component_net_guid": row["object_net_guid"],
                "replication_id": item["replication_id"], "definition_net_guid": item["definition_net_guid"]})
            counts["candidate_updates"] += 1
    return list(groups.values())


def state_rows(export, groups, clicks):
    items = {r["associated_net_guid"] for r in groups}
    items.update(r["actor_net_guid"] for r in clicks if r["ability"] in SMOKES)
    owners = pa.array(sorted(items), type=pa.uint32())
    sources = pa.array(sorted({r["source_net_guid"] for r in groups}), type=pa.uint32())
    names = pa.array(sorted(name for _, name in SLOT_FIELDS))

    def mask(batch):
        actor = batch.column("actor_net_guid")
        owner = pc.and_(text_mask(batch, "field_name", pc.equal, "Owner"), pc.is_in(actor, owners))
        inventory = pc.and_(text_mask(batch, "field_name", pc.is_in, names), pc.is_in(actor, sources))
        return pc.or_(owner, inventory)

    columns = [*gas.COLUMNS, "value_i64"]
    for i, row in iter_selected(export / "fields.parquet", columns, mask, presence=OTHER_TYPED):
        if row["field_name"] == "Owner" or (row["group_path"], row["field_name"]) in SLOT_FIELDS:
            yield i, row


class Evidence:
    """Owners are queried at the first click row and first effect update.
    Inventory state advances only to the current group's first update."""

    def __init__(self, rows, declared, build, timeline, out):
        self.declared, self.build, self.timeline = declared, build, timeline
        self.inventory = InventoryState()
        self.owners = defaultdict(list)
        self.slots = []
        self.invalid = Counter()
        for i, row in rows:
            if row["field_name"] != "Owner":
                self.slots.append((i, row))
                continue
            try:
                actor = timeline.on_channel(row)
                if not actor or actor["class_path"] != row["group_path"]:
                    raise WireError("item_owner_class")
                write = witness(row, i, actor_ref(row, declared))
            except WireError as error:
                write = self.reject(row, i, error)
            self.owners[row["actor_net_guid"]].append((i, write))
            write_line(out, write)
        self.cursor = 0
        self.out = out

    def reject(self, row, i, error):
        self.invalid[str(error)] += 1
        return {**witness(row, i, None), "reason": str(error)}

    def owner(self, item, ordinal):
        writes = self.owners[item]
        i = bisect_left(writes, (ordinal,))
        if i and "reason" not in writes[i - 1][1]:
            return writes[i - 1][1]
        return None

    def advance(self, until):
        while self.cursor < len(self.slots) and self.slots[self.cursor][0] < until:
            i, row = self.slots[self.cursor]
            self.cursor += 1
            path, h = row["group_path"], row["handle"]
            declaration = self.declared.get(path, {})
            try:
                if not self.timeline.on_channel(row):
                    raise WireError("inventory_actor")
                if (declaration.get(h) != (row["field_name"], row["compatible_checksum"])
                        or (path == MULTI and declaration.get(2) != ("MultiContents", 31807053))):
                    raise WireError("inventory_declaration")
                self.inventory.observe(i, row, self.build)
                write = witness(row, i, row["value_i64"])
            except WireError as error:
                self.inventory.discard(row)
                write = self.reject(row, i, error)
            write_line(self.out, write)


def resolve(groups, index, timeline, evidence, counts):
    matched = set()
    for record in groups:
        ordinal = record["updates"][0]["physical_row_ordinal"]
        evidence.advance(ordinal)
        owner = evidence.owner(record["associated_net_guid"], ordinal)
        status = associate(index, timeline, evidence.inventory, owner, record)
        record["status"] = status
        # The existing public context format stores ordinals and times only.
        for update in record["updates"]:
            del update["packet_id"]
        candidate = record["final_candidate"]
        history = record["history_candidate"]
        if history:
            counts["history_candidates"] += 1
            counts["history_observed_before"] += history["observed_before"]
            counts["history_repeated_positions"] += len(history["location_history_indices"]) > 1
            counts["history_only"] += candidate is None
        if candidate:
            counts["final_candidates"] += 1
            counts["final_only"] += history is None
            counts["repeated_positions"] += len(candidate["effect_location_indices"]) > 1
            counts["outside_packet_interval"] += not candidate["active_by_packet"]
            counts["observed_before"] += candidate["observed_before"]
        if status != "linked":
            continue
        matched.add(record["cast_index"])
        counts["linked_observed_before"] += candidate["observed_before"]
        counts["linked_contexts"] += 1
        counts["linked_updates"] += len(record["updates"])
        counts["linked_contexts_with_map_points"] += bool(record["map_point_indices"])
        key = {True: "word_agrees", False: "word_differs", None: "order_or_word_unknown"}
        counts[key[record["word_matches_order"]]] += 1
    counts["casts_with_contexts"] = len(matched)


def word_summary(groups):
    result = {at: Counter(dict.fromkeys(("agrees", "disagrees", "no_word", "no_observations",
                                        "agrees_when_order_differs"), 0))
              for at in ("before_open", "through_open", "through_first_update")}
    for row in groups:
        if row["status"] != "linked":
            continue
        for key, counts in result.items():
            check = row["word_checks"][key]
            if row["extra_word"] is None:
                counts["no_word"] += 1
            elif not check["cast_indices"]:
                counts["no_observations"] += 1
            elif check["matches_count_minus_one"]:
                counts["agrees"] += 1
                counts["agrees_when_order_differs"] += row["word_matches_order"] is False
            else:
                counts["disagrees"] += 1
    return result


def write(export, stage):
    manifest = load_manifest(export)
    build = manifest["replay_build"]
    if build not in BUILDS:
        raise WireError("unvalidated_build")
    declared = main_declarations(manifest)
    # Share the stats scan but consume results in the original order, so
    # failures in later reports cannot hide an invalid stats declaration.
    cap = max(1, PENDING_LIMIT // 3)
    targeting = maps._cast_pending(cap)
    effects = gas._pending("fields", cap)
    result = checked_statistics(export, declared, build, collect=(*targeting, effects))
    clicks = maps._build(export, recover_unresolved=True, include_ordinals=True, pending=targeting)
    if clicks["counts"]["vector rows where typed and raw disagree"]:
        raise WireError("map_source_disagreement")
    upstream = gas._extract(export, stage / "effects", {"fields": effects})
    index = CastIndex(result["casts"])
    counts = Counter(dict.fromkeys(COUNTERS, 0))
    groups = context_groups(stage / "effects", counts)
    timeline = Timeline.read(export)
    rows = state_rows(export, groups, clicks["clicks"])
    with closing(rows), (stage / "state.ndjson").open("w", encoding="utf-8", newline="\n") as out:
        evidence = Evidence(rows, declared, build, timeline, out)
        for i, call in enumerate(clicks["clicks"]):
            if call["ability"] not in SMOKES:
                continue
            owner = evidence.owner(call["actor_net_guid"], call["source_row_ordinal"])
            index.click(i, call, owner)
        index.order()
        resolve(groups, index, timeline, evidence, counts)
    counts.update(contexts=len(groups), casts=len(index.casts), map_points=len(index.points),
                  linked_map_points=sum(p["status"] == "linked" for p in index.points),
                  invalid_state_writes=sum(evidence.invalid.values()))
    counts["rejected"] = (upstream["counts"]["rejected"] + clicks["recovery"]["rejected"]
                          + counts["invalid_state_writes"])
    reports = dict(contexts=groups, casts=index.casts, map_points=index.points, map_windows=clicks["recovery"]["windows"])
    write_streams(stage, **reports)
    return {
        "schema_version": 1, "replay_build": build, "counts": dict(counts),
        "word_checks": word_summary(groups),
        "context_statuses": Counter(r["status"] for r in groups),
        "point_statuses": Counter(p["status"] for p in index.points),
        "statistics_counts": result["counts"], "state_rejections": dict(evidence.invalid),
        **artifact_hashes(stage, __file__, ("state", *reports), "effects"),
        "scope": (f"Same source and round, unique quantized effect location within {SPAWN_MS} ms of spawn, "
                  f"preceding item owner and slot. Map points require exact XY and Z + 65 within {CLICK_MS} ms. "
                  "A final candidate can match multiple positions on one cast or fall outside packet order. "
                  "History candidates include replaced positions. "
                  "Observed-before checks use parent writes. Uniqueness uses the complete replay. "
                  "Order counts observed casts only. The context word never selects the match."),
    }


extract, main = report_tool(
    __doc__, "cast-effects", INPUTS, write, prefix=".cast-effects-",
    summaries=("counts", "word_checks", "context_statuses", "point_statuses", "state_rejections"),
    error_detail=True, failure=lambda r: r["counts"]["rejected"])


if __name__ == "__main__":
    raise SystemExit(main())
