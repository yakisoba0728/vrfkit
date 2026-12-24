"""Extract conservative healing observations from one vrfkit export.

The MulticastNotifyHeal amount and sections come from the section parser
(extract_section_observations.parse_group); this adds the declaration and
heal-name gates, the heal source and recipient corroboration and the summaries."""

from __future__ import annotations
import bisect, collections, json, re
from contextlib import closing
from operator import itemgetter
from pathlib import Path
import pyarrow as pa
import pyarrow.compute as pc

import extract_section_observations as sections
from atomic_io import run_json_cli, sha256_file as sha
from player_identity import load_player_bodies
from wire_bits import InputError, iter_selected, load_net_guids, text_mask
IntegrityError = sections.IntegrityError
SCHEMA_VERSION = 1
ROUTE = "MulticastNotifyHeal"
OUTER_GROUP = sections.OUTER_GROUP
PARAM_GROUP = "/Script/ShooterGame.DamageableComponent:MulticastNotifyHeal"
OUTER = (6, ROUTE, 791426194)
DECL = {
    0: ("HealTaken", 1894010429),
    1: ("LifeChangeBySection", 163390906),
    2: ("ChangedComponent", 432306714),
    3: ("LifeResult", 1180204994),
    4: ("DeltaLife", 3211876783),
    5: ("bAliveAfterChange", 2136162893),
    7: ("EventInstigator", 3087885251),
    8: ("EventInstigatorPawn", 3901949544),
    9: ("HealCauser", 546618027),
}
TOP = {f"{ROUTE}.{n}": (h, c) for h, (n, c) in DECL.items() if h in (0, 1, 7, 8, 9)}
#: The optional top-level references, by their declared handle.
OPTIONAL = {name: handle for name, (handle, _) in TOP.items() if handle >= 7}
RX = re.compile(
    r"^MulticastNotifyHeal\.LifeChangeBySection\[(\d+)\]\.(ChangedComponent|LifeResult|DeltaLife|bAliveAfterChange)$"
)
FIELD_COLS = sections.FIELDS
CHECKPOINT_FIELD_COLS = sections.CP_FIELDS
#: Every status `edge()` can return, so the per-edge tally prints zeros too.
EDGE_STATUSES = ("present", "null", "absent", "duplicate", "invalid")
#: Every status `active_instance()` can return.
LIFECYCLE_STATUSES = (
    "active", "missing_lifecycle_clock", "lifecycle_time_regression",
    "ambiguous_actor_lifecycle", "lifecycle_boundary_same_time",
    "no_prior_actor_open", "actor_reopened_without_unique_active_instance",
    "actor_close_without_open", "actor_close_identity_mismatch", "actor_closed",
)
#: Every final source status: a non-present causer edge, a non-active causer
#: lifecycle, or the reference outcome of an active one.
SOURCE_STATUSES = (
    *EDGE_STATUSES[1:], *LIFECYCLE_STATUSES[1:], "reference_update_same_time",
    "corroborated_static_manifest_character", "conflicting_manifest_characters",
    "no_manifest_character_reference",
)
#: The export files read.
INPUT_NAMES = (
    "manifest.json",
    "fields.parquet",
    "checkpoint_fields.parquet",
    "actors.parquet",
    "net_guids.parquet",
)
SOURCES = [Path(__file__).resolve(), *(Path(__file__).with_name(n) for n in (
    "extract_section_observations.py", "wire_bits.py", "atomic_io.py", "player_identity.py"))]


def iter_selected_fields(path, include_references, columns=FIELD_COLS):
    def mask(batch):
        heal = text_mask(batch, "field_name", lambda names: pc.starts_with(names, ROUTE + "."))
        if not include_references:
            return heal
        refs = pc.and_(
            text_mask(batch, "field_name",
                      lambda names: pc.is_in(names, value_set=pa.array(["Owner", "Instigator"]))),
            pc.is_null(batch.column("object_net_guid")),
        )
        return pc.or_(heal, refs)
    return iter_selected(path, columns, mask, batch_size=16384,
                         probe_columns=None if include_references else ["field_name"])


def typed_ref(r):
    """A typed ObjectNetGuid; an untyped one is a stale export, not corruption."""
    if r["value_i64"] is None:
        raise IntegrityError("untyped reference; re-export with a parser that types it")
    return sections.reference(r)


def declarations(manifest):
    groups = collections.defaultdict(list)
    for g in manifest.get("net_field_export_groups", []):
        groups[g.get("path")].append(g)
    if len(groups[OUTER_GROUP]) > 1 or len(groups[PARAM_GROUP]) > 1:
        raise InputError("heal declaration group missing or duplicate")
    outer = [
        (x.get("handle"), x.get("name"), x.get("compatible_checksum"))
        for x in (groups[OUTER_GROUP][0].get("fields", []) if groups[OUTER_GROUP] else [])
    ]
    matches = [h for h, name, crc in outer if (name, crc) == OUTER[1:]]
    near = [h for h, name, crc in outer if name == OUTER[1] or crc == OUTER[2]]
    if near and len(matches) != 1:
        raise InputError("outer heal declaration differs")
    if not groups[PARAM_GROUP] and not matches and not near:
        return None, None
    if len(groups[OUTER_GROUP]) != 1 or len(groups[PARAM_GROUP]) != 1:
        raise InputError("heal declaration group missing or duplicate")
    if len(matches) != 1:
        raise InputError("outer heal declaration differs")
    outer_handle = matches[0]
    got = {}
    for x in groups[PARAM_GROUP][0].get("fields", []):
        h = x.get("handle")
        if h in got:
            raise InputError("duplicate heal parameter declaration")
        got[h] = (x.get("name"), x.get("compatible_checksum"))
    for h, identity in DECL.items():
        if h <= 5 and got.get(h) != identity:
            raise InputError("required heal parameter declarations differ")
        if h >= 7 and h in got and got[h] != identity:
            raise InputError("optional heal parameter declaration differs")
    return got, outer_handle


def validate_row_schema(r, outer_handle):
    name = r["field_name"]
    if r["group_path"] != OUTER_GROUP or r["handle"] != outer_handle:
        raise InputError("foreign heal row scope")
    if name in TOP and r["compatible_checksum"] != TOP[name][1]:
        raise InputError("heal parameter checksum differs")
    if RX.match(name or "") and r["compatible_checksum"] is not None:
        raise InputError("flattened child unexpectedly has checksum")
    if name not in TOP and not RX.match(name or ""):
        raise InputError("unknown heal parameter row")


class _Lifecycle(list):
    """One actor's open/close rows, validated and replayed once, not per
    observation. Rows are appended during ingest and read-only afterwards, so
    the length-keyed cache assumes no same-length edits."""

    def __init__(self, *args):
        super().__init__(*args)
        self._built = None

    def _index(self):
        if self._built is None or self._built[0] != len(self):
            clocks = []
            missing = regression = duplicate = False
            previous = None
            for row in self:
                clock = (row["time_ms"], row["packet_id"])
                clocks.append(clock)
                if clock[0] is None or clock[1] is None:
                    missing = True
                elif not missing and previous is not None:
                    # In a monotone sequence, duplicate clocks are adjacent.
                    if clock < previous:
                        regression = True
                    elif clock == previous:
                        duplicate = True
                previous = clock
            if missing:
                error = "missing_lifecycle_clock"
            elif regression:
                error = "lifecycle_time_regression"
            elif duplicate:
                error = "ambiguous_actor_lifecycle"
            else:
                error = None
            states, replay_at, replay_error, active, dormant = [None], None, None, None, False
            if error is None:
                for i, boundary in enumerate(self):
                    if boundary["event"] == "open":
                        if active is not None:
                            if not dormant:
                                replay_at, replay_error = i, "actor_reopened_without_unique_active_instance"
                                break
                            if boundary["channel_index"] != active["channel_index"]:
                                active = boundary
                            dormant = False
                        else:
                            active = boundary
                            dormant = False
                    elif boundary["event"] == "close":
                        if active is None:
                            replay_at, replay_error = i, "actor_close_without_open"
                            break
                        if (boundary["channel_index"] != active["channel_index"]
                                or boundary.get("actor_net_guid") != active.get("actor_net_guid")):
                            replay_at, replay_error = i, "actor_close_identity_mismatch"
                            break
                        active = None
                        dormant = False
                    elif boundary["event"] == "dormant":
                        if active is not None:
                            dormant = True
                    states.append(active)
            self._built = (len(self), error, clocks, states, replay_at, replay_error)
        return self._built

    def upto(self, event):
        """The rows at or before `event`, in order."""
        if event[0] is None or event[1] is None:
            return []
        _, error, clocks = self._index()[:3]
        if error == "missing_lifecycle_clock":
            return []
        if error is not None and error != "ambiguous_actor_lifecycle":
            return [x for x in self if (x["time_ms"], x["packet_id"]) <= event]
        # Non-decreasing clocks: the rows at or before an event are a prefix.
        return self[:bisect.bisect_right(clocks, event)]


def active_instance(rows, guid, event):
    if event[0] is None or event[1] is None:
        return None, "missing_lifecycle_clock"
    seq = rows.get(guid)
    if not seq:
        return None, "no_prior_actor_open"
    if not isinstance(seq, _Lifecycle):
        seq = _Lifecycle(seq)
    _, error, clocks, states, replay_at, replay_error = seq._index()
    if error is not None:
        return None, error
    prior = bisect.bisect_left(clocks, event)
    # A boundary at this millisecond can fall on either side of the packet.
    if ((prior and clocks[prior - 1][0] == event[0])
            or (prior < len(clocks) and clocks[prior][0] == event[0])):
        return None, "lifecycle_boundary_same_time"
    if not prior:
        return None, "no_prior_actor_open"
    if replay_at is not None and replay_at < prior:
        return None, replay_error
    active = states[prior]
    return (active, "active") if active is not None else (None, "actor_closed")


def _evidence(rows, guid, event):
    seq = rows.get(guid)
    if not seq:
        return []
    if not isinstance(seq, _Lifecycle):
        seq = _Lifecycle(seq)
    return seq.upto(event)


def edge(name, by):
    q = by.get(name, [])
    if not q:
        return {"status": "absent", "value": None, "source_rows": []}
    if len(q) != 1:
        return {"status": "duplicate", "value": None, "source_rows": [x[0] for x in q]}
    try:
        v = typed_ref(q[0][1])
    except IntegrityError:
        raise
    except InputError as e:
        return {
            "status": "invalid",
            "value": None,
            "source_rows": [q[0][0]],
            "error": str(e),
        }
    return {
        "status": "null" if v == 0 else "present",
        "value": v,
        "source_rows": [q[0][0]],
    }


def amount_of(group):
    """The section parser's result as a heal amount: validated only for an
    exact array whose HealTaken equals its delta sum, with no schema error."""
    state = group["section_state"]
    if group["schema_errors"]:
        error = "foreign or invalid schema"
    elif state["status"] == "parentless_rpc":
        error = "missing or duplicate amount parent"
    elif state["status"] != "validated_array":
        error = state["error"]
    elif not state["relation"]["matches"]:
        error = "HealTaken does not equal section delta sum"
    else:
        return {"status": "validated", "heal_taken": state["scalar"],
                "sections": state["sections"], "array_capacity": state["array_capacity"]}
    return {"status": "invalid", "error": error, "heal_taken": None, "sections": []}


def _coordinate_sort_key(key):
    return tuple((value is None, value) for value in key)


def _reference_row(ordinal, row):
    return sections.raw(row, ordinal, "main_reference_evidence")


def parse_observation(key, items, guid_paths, actors, refs, players, segments, declared,
                      *, evidence=_reference_row):
    group = sections.parse_group(ROUTE, key, items, guid_paths, segments, declared)
    # The section parser keeps a declared extra parameter raw; here it is a changed schema.
    reported = {e["source_row"] for e in group["schema_errors"]}
    group["schema_errors"] += [{"source_row": o, "error": "unknown heal parameter row"} for o, r in items
                               if o not in reported and r["field_name"] not in TOP and not RX.match(r["field_name"] or "")]
    by = collections.defaultdict(list)
    for ordinal, r in items:
        by[r["field_name"]].append((ordinal, r))
    top = {n: edge(n, by) for n in (
        "MulticastNotifyHeal.EventInstigator",
        "MulticastNotifyHeal.EventInstigatorPawn",
        "MulticastNotifyHeal.HealCauser",
    )}
    amount = amount_of(group)
    reasons = set(group["ambiguity_reasons"]) - {"array_validation_failed",
                                                 "scalar_delta_relation_mismatch"}
    if amount["status"] != "validated":
        reasons.add("amount_invalid")
    if group["schema_errors"]:
        reasons.add("foreign_or_invalid_schema")
    event = key[:2]
    causer = top["MulticastNotifyHeal.HealCauser"]
    source = {
        "status": causer["status"],
        "causer": causer,
        "event_instigator": top["MulticastNotifyHeal.EventInstigator"],
        "event_instigator_pawn": top["MulticastNotifyHeal.EventInstigatorPawn"],
        "actor": None,
        "owner": {"status": "not_evaluated"},
        "instigator": {"status": "not_evaluated"},
        "manifest_character_candidates": [],
    }
    if causer["status"] == "present":
        inst, st = active_instance(actors, causer["value"], event)
        source["status"] = st
        source["lifecycle_evidence"] = [
            {
                "physical_row_ordinal": x["_ordinal"],
                "time_ms": x["time_ms"],
                "packet_id": x["packet_id"],
                "channel_index": x["channel_index"],
                "event": x["event"],
                "class_path": x["class_path"],
            }
            for x in _evidence(actors, causer["value"], event)
        ]
        if inst:
            source["actor"] = {
                "actor_net_guid": causer["value"],
                "channel_index": inst["channel_index"],
                "class_path": inst["class_path"],
                "open_source_row": inst["_ordinal"],
            }
            scoped = [
                x
                for x in refs.get(causer["value"], [])
                if x[1]["channel_index"] == inst["channel_index"]
                and x[1]["group_path"] == inst["class_path"]
                and (inst["time_ms"], inst["packet_id"])
                <= (x[1]["time_ms"], x[1]["packet_id"])
                < event
            ]
            source["reference_history"] = [evidence(o, row) for o, row in scoped]
            relevant_refs = [
                x for x in refs.get(causer["value"], [])
                if x[1]["channel_index"] == inst["channel_index"]
                and x[1]["group_path"] == inst["class_path"]
                and (x[1]["time_ms"], x[1]["packet_id"]) <= event
            ]
            if any(x[1]["time_ms"] == event[0] for x in relevant_refs):
                source["status"] = "reference_update_same_time"
            else:
                for field in ("Owner", "Instigator"):
                    q = [x for x in scoped if x[1]["field_name"] == field]
                    if not q:
                        source[field.lower()] = {
                            "status": "absent",
                            "value": None,
                            "source_rows": [],
                        }
                        continue
                    p = max((x[1]["time_ms"], x[1]["packet_id"]) for x in q)
                    q = [x for x in q if (x[1]["time_ms"], x[1]["packet_id"]) == p]
                    vals = {typed_ref(row) for _, row in q}
                    value = next(iter(vals)) if len(vals) == 1 else None
                    source[field.lower()] = {
                        "status": ("conflict" if len(vals) != 1 else
                                   "null" if value == 0 else "present"),
                        "value": value,
                        "source_rows": [evidence(o, row) for o, row in q],
                    }
                candidates = {
                    e["value"]
                    for e in (source["owner"], source["instigator"])
                    if e["status"] == "present" and e["value"] in players
                }
                source["manifest_character_candidates"] = sorted(candidates)
                source["status"] = (
                    "corroborated_static_manifest_character"
                    if len(candidates) == 1
                    else (
                        "conflicting_manifest_characters"
                        if len(candidates) > 1
                        else "no_manifest_character_reference"
                    )
                )
    pawn = source["event_instigator_pawn"]
    pawn["static_manifest_character"] = pawn.get("value") in players
    pawn["static_manifest_subject"] = players.get(pawn.get("value"))
    source["event_instigator"]["semantics"] = (
        "PlayerController NetGUID (the pawn's Controller and Owner); does not join "
        "to actors.parquet or net_guids; no heal-credit meaning"
    )
    recipient_instance, recipient_status = active_instance(actors, key[3], event)
    recipient = {
        "actor_net_guid": key[3],
        "lifecycle_status": recipient_status,
        "static_manifest_character": key[3] in players,
        "subject": players.get(key[3]),
    }
    if recipient_instance:
        recipient.update(
            channel_index=recipient_instance["channel_index"],
            class_path=recipient_instance["class_path"],
            open_source_row=recipient_instance["_ordinal"],
        )
    return {
        "population": "main",
        "identity": group["identity"],
        "identity_semantics": "coordinate-grouped observation; not a proven gameplay call",
        "source_rows": group["source_rows"],
        "schema_errors": group["schema_errors"],
        "ambiguity_reasons": sorted(reasons),
        "amount": amount,
        "source_corroboration": source,
        "recipient_corroboration": recipient,
    }


def extract(export, *, array=list):
    inputs = [export / n for n in INPUT_NAMES]
    before = {p.name: sha(p) for p in inputs}
    manifest = json.loads((export / "manifest.json").read_text(encoding="utf-8"))
    declared, outer_handle = declarations(manifest)
    bodies = load_player_bodies(export, manifest)
    players = bodies.subjects
    paths = load_net_guids(export, "path")
    actors = collections.defaultdict(_Lifecycle)
    events = pa.array(["open", "close", "dormant"])
    with closing(iter_selected(
        export / "actors.parquet",
        ["time_ms", "packet_id", "channel_index", "actor_net_guid", "event", "class_path"],
        lambda b: text_mask(b, "event", lambda e: pc.is_in(e, value_set=events)),
        batch_size=16384,
    )) as lifecycle_rows:
        for o, r in lifecycle_rows:
            r["_ordinal"] = o
            actors[r["actor_net_guid"]].append(r)
    refs = collections.defaultdict(list)
    groups = collections.defaultdict(list)
    selected = 0
    segments = collections.Counter()
    last_key = None
    last_selected_ordinal = None
    coordinate = itemgetter(*sections.COORDINATE_COLUMNS)
    for o, r in iter_selected_fields(export / "fields.parquet", True):
        n = r["field_name"] or ""
        if n in ("Owner", "Instigator"):
            refs[r["actor_net_guid"]].append((o, r))
        if n.startswith("MulticastNotifyHeal."):
            if outer_handle is None:
                raise IntegrityError("observed heal row lacks its declaration")
            if (
                n in OPTIONAL
                and r["group_path"] == OUTER_GROUP
                and r["handle"] == outer_handle
                and OPTIONAL[n] not in declared
            ):
                raise IntegrityError("observed optional heal row lacks its declaration")
            selected += 1
            k = coordinate(r)
            groups[k].append((o, r))
            if (
                k != last_key
                or last_selected_ordinal is None
                or o != last_selected_ordinal + 1
            ):
                segments[k] += 1
            last_key = k
            last_selected_ordinal = o
        else:
            last_key = None
            last_selected_ordinal = o
    cp = array()
    for o, r in iter_selected_fields(
        export / "checkpoint_fields.parquet", False, CHECKPOINT_FIELD_COLS
    ):
        if outer_handle is None:
            raise IntegrityError("observed heal row lacks its declaration")
        record = sections.raw(r, o, "checkpoint")
        try:
            validate_row_schema(r, outer_handle)
            record["schema_status"] = "matches_main_route"
        except InputError as e:
            record["schema_status"] = "foreign_or_invalid"
            record["schema_error"] = str(e)
        cp.append(record)
    section_declarations = sections.declarations(manifest, (ROUTE,)) if groups else None
    # Each ordinal identifies one main-stream row. Many heals repeat
    # the same evidence in their histories and current reference edges.
    reference_cache = {}

    def evidence(ordinal, row):
        if ordinal not in reference_cache:
            reference_cache[ordinal] = _reference_row(ordinal, row)
        return reference_cache[ordinal]

    observations = array()
    valid_count = amount_validated = ambiguous_groups = 0
    # Zeros included: an "invalid" edge leaves the amount validated, so only
    # this tally brings it to the summary.
    edge_status = {
        k: dict.fromkeys(EDGE_STATUSES, 0)
        for k in ("causer", "event_instigator", "event_instigator_pawn")
    }
    source_status = dict.fromkeys(SOURCE_STATUSES, 0)
    recipient_status = dict.fromkeys(LIFECYCLE_STATUSES, 0)
    by_section = collections.Counter()
    by_recipient = collections.Counter()
    for key in sorted(groups, key=_coordinate_sort_key):
        x = parse_observation(key, groups.pop(key), paths, actors, refs, players, segments[key],
                              section_declarations, evidence=evidence)
        observations.append(x)
        for k, tally in edge_status.items():
            tally[x["source_corroboration"][k]["status"]] += 1
        source_status[x["source_corroboration"]["status"]] += 1
        recipient_status[x["recipient_corroboration"]["lifecycle_status"]] += 1
        validated = x["amount"]["status"] == "validated"
        amount_validated += validated
        ambiguous_groups += bool(x["ambiguity_reasons"])
        if not validated or x["ambiguity_reasons"]:
            continue
        valid_count += 1
        for s in x["amount"]["sections"]:
            by_section[s["changed_component_path"] or "<unresolved>"] += s["delta_life"]
            by_recipient[str(x["identity"]["actor_net_guid"])] += s["delta_life"]
    after = {p.name: sha(p) for p in inputs}
    if before != after:
        raise IntegrityError("input changed during extraction")
    return {
        "schema_version": SCHEMA_VERSION,
        "kind": "vrfkit_healing_observations",
        "export_id": export.name,
        "source": str(export.resolve()),
        "source_hashes": before,
        "player_identity": bodies.counts,
        "provenance": {
            "replay_build": manifest.get("replay_build"),
            "input_sha256_before": before,
            "input_sha256_after": after,
            "implementation_sha256": {p.name: sha(p) for p in SOURCES},
        },
        "observations": observations,
        "checkpoint_observations": cp,
        "summaries": {
            "population": "main validated unambiguous serialized HealTaken/DeltaLife observations; no effective-HP or player-credit semantics",
            "validated_observations": valid_count,
            "serialized_heal_amount_sum_by_recipient_actor_net_guid": dict(
                by_recipient
            ),
            "serialized_heal_amount_sum_by_section_path": dict(by_section),
        },
        "counts": {
            "main_coordinate_groups": len(observations),
            "main_selected_rows": selected,
            "checkpoint_selected_rows": len(cp),
            "amount_validated": amount_validated,
            "amount_invalid": len(observations) - amount_validated,
            "ambiguous_groups": ambiguous_groups,
            "source_edge_status": edge_status,
            "source_status": source_status,
            "recipient_lifecycle_status": recipient_status,
        },
    }


def summary(d, out):
    yield f"wrote {out} ({d['counts']['main_coordinate_groups']} observations)"
    for key in ("source_status", "recipient_lifecycle_status", "source_edge_status"):
        yield f"  {key}: {json.dumps(d['counts'][key], sort_keys=True)}"


def main(argv=None):
    return run_json_cli(__doc__, extract, summary, argv, sources=SOURCES, spool_arrays=True,
                        indent=2, sort_keys=True, allow_nan=False)


if __name__ == "__main__":
    raise SystemExit(main())
