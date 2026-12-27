"""Compare independently reconstructed cast snapshots with an inclusive main-stream prefix."""
from __future__ import annotations

from bisect import bisect_right
from collections import Counter, defaultdict
from operator import itemgetter

import pyarrow as pa
import pyarrow.compute as pc

from ability_history import History, content
from ability_updates import ARRAY, DECLARED, GROUP, Decoder
from combat_actors import FIELDS, Roster
from combat_reports import grouped
from combat_stream import COORDS
from movement_evidence import snapshot_evidence
from player_identity import PLAYER_STATE_GROUPS
from replication_schema import Declarations
from wire_bits import CP_FIELDS, WireError, iter_selected, text_mask

COUNTS = ("saved_full_layout", "saved_prefix_13_01", "saved_prefix_13_02", "saved_empty_roots",
          "saved_casts", "saved_ranked_casts", "saved_identity_conflict", "saved_round_conflict",
          "saved_exact", "saved_empty_presence", "saved_location_change", "saved_destroyed_change",
          "saved_other_change", "saved_missing_predecessor", "saved_rejected")
IDENTITY = itemgetter(3, 5, 4, 7, 8)
KEY = itemgetter("actor_net_guid", "object_net_guid")
SAVED_KEY = itemgetter("checkpoint_index", "time_ms", "actor_net_guid", "object_net_guid")
ID_HANDLE = FIELDS["UniqueId"][0]


def _mask(batch):
    states = pa.array(sorted(PLAYER_STATE_GROUPS))
    names = text_mask(batch, "field_name", pc.starts_with, ARRAY)
    group = text_mask(batch, "group_path", pc.equal, GROUP)
    identity = pc.or_kleene(text_mask(batch, "field_name", pc.equal, "UniqueId"),
                            pc.equal(batch.column("handle"), ID_HANDLE))
    actor = text_mask(batch, "group_path", pc.is_in, states)
    return pc.or_kleene(pc.or_kleene(names, group), pc.and_kleene(actor, identity))


class _SavedRoster(Roster):
    def resolve(self, subject, row, i):
        """Identity rows may follow the cast in this frame. Require a unique state in both directions."""
        found = None
        for (state, _), history in self.history.items():
            same = [(j, value) for j, t, _, value in history if t == row["time_ms"]]
            if not any(value == subject for _, value in same):
                continue
            if len(same) != 1 or found is not None:
                raise WireError("cast_snapshot_ambiguous_player")
            found = {"player_state_net_guid": state, "identity_row_ordinal": same[0][0]}
        if found is None:
            raise WireError("cast_snapshot_missing_player")
        return found


def _populations(export, manifest):
    rows = list(iter_selected(export / "checkpoint_fields.parquet", CP_FIELDS, _mask,
                              probe_columns=("field_name", "group_path", "handle")))
    declarations, registries, actors = snapshot_evidence(export, manifest, {GROUP, *PLAYER_STATE_GROUPS}, rows)
    rosters, decoders = {}, {}
    for scope, population in actors.items():
        schema = declarations.get(scope, Declarations())
        roster = _SavedRoster(manifest["replay_build"], schema.members, registries[scope], population)
        rosters[scope] = roster
        decoders[scope] = Decoder(roster, checkpoint_index=scope, slots=schema.slots.get(GROUP))
    casts = []
    for i, row in rows:
        if row["group_path"] == GROUP or (row["field_name"] or "").startswith(ARRAY):
            casts.append((i, row))
        else:
            rosters[row["checkpoint_index"]].observe(i, row)
    for window in grouped(casts, ARRAY):
        yield decoders[window[-1][1]["checkpoint_index"]], window


def _slot(saved, prior, scope):
    after, before = content(saved.current), content(prior.current)
    identity = IDENTITY(after) == IDENTITY(before) and saved.rank == prior.rank
    result = {"position": saved.position, "rank_from_end": saved.rank,
              "identity_row_ordinal": saved.current[3].value["identity_row_ordinal"],
              "identity_agrees": identity, "round_agrees": after[5] == scope - 1,
              "main_cast_index": prior.index if identity else None,
              "changed_handles": None, "empty_presence_only": None}
    if not identity:
        return result
    changed = sorted(h for h in after.keys() | before.keys() if before.get(h) != after.get(h))
    result["changed_handles"] = changed
    result["empty_presence_only"] = bool(changed) and (
        content(saved.current, omit_empty=True) == content(prior.current, omit_empty=True))
    if 9 in changed:
        result["saved_locations"] = [p[10] for p in after[9]] if 9 in after else None
        result["main_locations"] = [p[10] for p in before[9]] if 9 in before else None
    if 12 in changed:
        result["saved_destroyed"], result["main_destroyed"] = after[12], before[12]
    return result


class Snapshots:
    def __init__(self):
        self.series = defaultdict(list)
        self.regressions = set()

    def observe(self, item, history):
        key = KEY(item)
        series = self.series[key]
        time = item["time_ms"]
        if series and time < series[-1][0]:
            self.regressions.add(key)
        # A rejected update blocks comparison to a stale predecessor.
        frames = history.snapshot(*key) if item["status"] == "decoded" else None
        series.append((time, item["last_row_ordinal"], frames))

    def compare(self, parent, tree):
        scope = parent["checkpoint_index"]
        saved = History().apply(parent, tree)
        key = KEY(parent)
        if key in self.regressions:
            raise WireError("cast_snapshot_order")
        series = self.series.get(key, ())
        position = bisect_right(series, parent["time_ms"], key=itemgetter(0))
        if not position:
            raise WireError("cast_snapshot_missing_predecessor")
        time, ordinal, prior = series[position-1]
        if prior is None:
            raise WireError("cast_snapshot_rejected_predecessor")
        if len(saved) != len(prior):
            raise WireError("cast_snapshot_capacity")
        slots = [_slot(a, b, scope) for a, b in zip(saved, prior, strict=True)]
        return {"main_time_ms": time, "main_parent_row_ordinal": ordinal,
                "later_main_update": position < len(series), "slots": slots}

    def records(self, export, manifest, counts):
        windows = list(_populations(export, manifest))
        multiplicity = Counter(SAVED_KEY(rows[-1][1]) for _, rows in windows)
        for decoder, rows in windows:
            j, parent = rows[-1]
            scope = parent["checkpoint_index"]
            rec = {k: parent[k] for k in COORDS}
            rec.update(checkpoint_index=scope, first_row_ordinal=rows[0][0], last_row_ordinal=j,
                       redacted=True, status="decoded", declaration_members=len(decoder.fields))
            try:
                tree = decoder.decode(rows)
                if len(decoder.fields) == len(DECLARED):
                    counts["saved_full_layout"] += 1
                else:
                    counts["saved_prefix_13_02" if decoder.roster.build.endswith("13.02") else "saved_prefix_13_01"] += 1
                if multiplicity[SAVED_KEY(parent)] != 1:
                    raise WireError("cast_snapshot_duplicate")
                rec.update(self.compare(parent, tree))
                counts["saved_empty_roots"] += not rec["slots"]
                for slot in rec["slots"]:
                    counts["saved_casts"] += 1
                    counts["saved_ranked_casts"] += slot["rank_from_end"] > 0
                    counts["saved_round_conflict"] += not slot["round_agrees"]
                    if not slot["identity_agrees"]:
                        counts["saved_identity_conflict"] += 1
                        rec["status"] = "cast_snapshot_identity"
                    elif not slot["round_agrees"]:
                        rec["status"] = "cast_snapshot_round"
                    elif not slot["changed_handles"]:
                        counts["saved_exact"] += 1
                    elif slot["empty_presence_only"]:
                        counts["saved_empty_presence"] += 1
                    else:
                        changed = set(slot["changed_handles"])
                        counts["saved_location_change"] += 9 in changed
                        counts["saved_destroyed_change"] += 12 in changed
                        counts["saved_other_change"] += bool(changed - {9, 12})
            except WireError as error:
                rec["status"] = str(error)
                counts["saved_missing_predecessor"] += str(error) == "cast_snapshot_missing_predecessor"
            counts["saved_rejected"] += rec["status"] != "decoded"
            yield rec
