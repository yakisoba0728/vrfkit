"""Compare independently reconstructed cast snapshots with an inclusive main-stream prefix."""
from __future__ import annotations

from bisect import bisect_right
from collections import Counter, defaultdict
from functools import partial
from itertools import zip_longest
from operator import itemgetter

import pyarrow as pa
import pyarrow.compute as pc

from ability_history import History, content
from ability_updates import ARRAY, DECLARED, GROUP, Decoder
from combat_actors import FIELDS, Roster
from combat_reports import grouped
from combat_stream import COORDS
from movement_evidence import SNAPSHOT_LABELS, checkpoint_rows, snapshot_evidence
from player_identity import PLAYER_STATE_GROUPS
from replication_schema import Declarations
from wire_bits import WireError, text_mask

COUNTS = ("saved_full_layout", "saved_prefix_13_01", "saved_prefix_13_02", "saved_empty_roots",
          "saved_casts", "saved_ranked_casts", "saved_identity_conflict", "saved_round_conflict",
          "saved_rank_conflict", "saved_capacity_conflict", "saved_ordinal_round_differs", "saved_round_unconfirmed",
          "positions_missing_main", "positions_missing_saved",
          "saved_exact", "saved_empty_presence", "saved_location_change", "saved_destroyed_change",
          "saved_other_change", "saved_missing_predecessor", "saved_rejected")
IDENTITY = itemgetter(3, 5, 4, 7, 8)
KEY = itemgetter("actor_net_guid", "object_net_guid")
SAVED_KEY = itemgetter("checkpoint_index", "time_ms", "actor_net_guid", "object_net_guid")
ID_HANDLE = FIELDS["UniqueId"][0]


def _casts(batch):
    names = text_mask(batch, "field_name", pc.starts_with, ARRAY)
    group = text_mask(batch, "group_path", pc.equal, GROUP)
    return pc.fill_null(pc.or_kleene(names, group), False)


def _mask(states, batch):
    casts = _casts(batch)
    identity = pc.or_kleene(text_mask(batch, "field_name", pc.equal, "UniqueId"),
                            pc.equal(batch.column("handle"), ID_HANDLE))
    actor = text_mask(batch, "group_path", pc.is_in, states)
    return pc.or_kleene(casts, pc.and_kleene(actor, identity))


class _SavedRoster(Roster):
    def index_identities(self):
        """Require one write at that time per state and one state per subject."""
        self.identities = {}
        for (state, _), history in self.history.items():
            # Invalidations count too. Cast clocks have already passed the u32 check.
            counts = Counter(t for _, t, _, _ in history if type(t) is int)
            for j, t, _, value in history:
                if value is not None:
                    key = t, value
                    unique = counts[t] == 1 and key not in self.identities
                    self.identities[key] = (state, j) if unique else None
        self.history.clear()

    def resolve(self, subject, row, i):
        key = row["time_ms"], subject
        if key not in self.identities:
            raise WireError("cast_snapshot_missing_player")
        match = self.identities[key]
        if match is None:
            raise WireError("cast_snapshot_ambiguous_player")
        return {"player_state_net_guid": match[0], "identity_row_ordinal": match[1]}


def _populations(export, manifest, read):
    paths = {GROUP, *PLAYER_STATE_GROUPS}
    declarations, registries, actors = snapshot_evidence(export, manifest, paths, read(SNAPSHOT_LABELS))
    decoders = {}
    for scope, population in actors.items():
        schema = declarations.get(scope, Declarations())
        roster = _SavedRoster(manifest["replay_build"], schema.members, registries[scope], population)
        decoders[scope] = Decoder(roster, checkpoint_index=scope, slots=schema.slots.get(GROUP))

    # Even the last identity in a snapshot can resolve its first cast.
    for i, row in read(select=lambda batch: pc.invert(_casts(batch))):
        decoders[row["checkpoint_index"]].roster.observe(i, row)
    for decoder in decoders.values():
        decoder.roster.index_identities()

    def windows(columns=None):
        return grouped(read(columns, select=_casts), ARRAY)

    # Count whole windows, including malformed ones, before decoding any.
    keys = ("field_name", "checkpoint_index", "time_ms", "actor_net_guid", "object_net_guid")
    multiplicity = Counter(SAVED_KEY(rows[-1][1]) for rows in windows(keys))
    return multiplicity, ((decoders[rows[-1][1]["checkpoint_index"]], rows) for rows in windows())


def _slot(saved, prior, scope, first_rounds):
    if saved is None or prior is None:
        return {"position": (saved or prior).position,
                "comparison": "missing_main" if prior is None else "missing_saved",
                "identity_agrees": None, "rank_agrees": None, "main_cast_index": None}
    after, before = content(saved.current), content(prior.current)
    resolved = bool(after[3] and before[3])
    identity = resolved and IDENTITY(after) == IDENTITY(before)
    rank = saved.rank == prior.rank
    event, phase = first_rounds.get(prior.index, (None, None))
    verified = event is not None and event == phase
    result = {"position": saved.position, "rank_from_end": saved.rank, "main_rank_from_end": prior.rank,
              "identity_row_ordinal": (saved.current[3].value or {}).get("identity_row_ordinal"),
              "comparison": "different_cast" if resolved else "unresolved_player",
              "identity_agrees": identity, "rank_agrees": rank, "ordinal_round_agrees": after[5] == scope - 1,
              "saved_round": after[5], "main_round": before[5], "event_round": event, "phase_round": phase,
              "round_agrees": after[5] == before[5] == event if verified else None,
              "main_cast_index": prior.index if identity and rank else None,
              "changed_handles": None, "empty_presence_only": None}
    if not identity:
        return result
    changed = sorted(h for h in after.keys() | before.keys() if before.get(h) != after.get(h))
    result["changed_handles"] = changed
    result["comparison"] = "changed" if changed else "equal"
    result["empty_presence_only"] = bool(changed) and (
        content(saved.current, omit_empty=True) == content(prior.current, omit_empty=True))
    if 9 in changed:
        result["saved_locations"] = [p[10] for p in after[9]] if 9 in after else None
        result["main_locations"] = [p[10] for p in before[9]] if 9 in before else None
    if 12 in changed:
        result["saved_destroyed"], result["main_destroyed"] = after[12], before[12]
    return result


class Snapshots:
    def __init__(self, rounds=None, timeline=None):
        self.series = defaultdict(list)
        self.regressions = set()
        self.rounds, self.timeline = rounds, timeline
        self.first_rounds = {}

    def observe(self, item, history):
        key = KEY(item)
        series = self.series[key]
        time = item["time_ms"]
        if series and time < series[-1][0]:
            self.regressions.add(key)
        # A rejected update blocks comparison to a stale predecessor.
        frames = history.snapshot(*key) if item["status"] == "decoded" else None
        if frames and self.rounds and self.timeline:
            new = [f.index for f in frames if f.previous is None]
            if new:
                event = self.rounds.at(time)
                start = item.get("first_row_ordinal", item["last_row_ordinal"])
                phase = self.timeline.at(start, time, item["packet_id"])
                self.first_rounds.update(dict.fromkeys(new, (event and event["round"], phase and phase["round"])))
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
        slots = [_slot(a, b, scope, self.first_rounds) for a, b in zip_longest(saved, prior)]
        return {"main_time_ms": time, "main_parent_row_ordinal": ordinal,
                "main_capacity": len(prior), "saved_capacity": len(saved), "capacity_agrees": len(saved) == len(prior),
                "later_main_update": position < len(series), "slots": slots}

    def records(self, export, manifest, counts):
        mask = partial(_mask, pa.array(sorted(PLAYER_STATE_GROUPS)))
        with checkpoint_rows(export, mask, ("field_name", "group_path", "handle")) as read:
            multiplicity, windows = _populations(export, manifest, read)
            yield from self._records(windows, multiplicity, counts)

    def _records(self, windows, multiplicity, counts):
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
                counts["saved_empty_roots"] += not rec["saved_capacity"]
                counts["saved_casts"] += rec["saved_capacity"]
                if not rec["capacity_agrees"]:
                    counts["saved_capacity_conflict"] += 1
                    rec["status"] = "cast_snapshot_capacity"
                for slot in rec["slots"]:
                    if slot["identity_agrees"] is None:
                        counts["positions_" + slot["comparison"]] += 1
                        continue
                    counts["saved_ranked_casts"] += slot["rank_from_end"] > 0
                    counts["saved_rank_conflict"] += slot["identity_agrees"] and not slot["rank_agrees"]
                    counts["saved_ordinal_round_differs"] += not slot["ordinal_round_agrees"]
                    counts["saved_round_unconfirmed"] += slot["round_agrees"] is None
                    counts["saved_round_conflict"] += slot["round_agrees"] is False
                    if not slot["identity_agrees"]:
                        counts["saved_identity_conflict"] += 1
                        if rec["capacity_agrees"]:
                            rec["status"] = "cast_snapshot_identity"
                    elif slot["round_agrees"] is False:
                        if rec["status"] == "decoded":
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
