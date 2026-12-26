"""Extract conservative healing observations from one vrfkit export.

The MulticastNotifyHeal amount and sections come from the section parser
(extract_section_observations.parse_group); this adds the declaration and
heal-name gates, the heal source and recipient corroboration and the summaries."""

from __future__ import annotations
import bisect, collections, json
from contextlib import closing
from operator import itemgetter

import pyarrow as pa
import pyarrow.compute as pc

import extract_section_observations as sections
from atomic_io import load_manifest, run_json_cli, sha256_file as sha
from domain_lifetimes import actor_rows, lifecycle_clocks, replay_openings
from domain_report import TOOLS, source_files
from export_scan import declaration_members, grouped_declarations, is_u32
from player_identity import load_player_bodies
from wire_bits import (InputError, declaration_index, iter_selected, load_net_guids,
                       require_u32_keys, text_mask)
IntegrityError = sections.IntegrityError
SCHEMA_VERSION = 1
_clock = itemgetter("time_ms", "packet_id")
ROUTE = "MulticastNotifyHeal"
OUTER_GROUP = sections.OUTER_GROUP
PARAM_GROUP = "/Script/ShooterGame.DamageableComponent:MulticastNotifyHeal"
OUTER = (6, ROUTE, 791426194)
DECL = {
    **sections.top_parameters(ROUTE),
    **{h: (name, sections.VALUE_CHECKSUMS[ROUTE][h]) for h, name in sections.ROUTES[ROUTE][6].items()},
    7: ("EventInstigator", 3087885251),
    8: ("EventInstigatorPawn", 3901949544),
    9: ("HealCauser", 546618027),
}
TOP = {f"{ROUTE}.{n}": (h, c) for h, (n, c) in DECL.items() if h in (0, 1, 7, 8, 9)}
#: The optional top-level references, by their declared handle.
OPTIONAL = {name: handle for name, (handle, _) in TOP.items() if handle >= 7}
PARENT = ROUTE + ".LifeChangeBySection"
MEMBERS = {DECL[h][0] for h in range(2, 6)}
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
SOURCES = [TOOLS / name for name in source_files(__file__)]


def iter_selected_fields(path, include_references, columns=FIELD_COLS):
    def mask(batch):
        heal = text_mask(batch, "field_name", pc.starts_with, ROUTE + ".")
        if not include_references:
            return heal
        refs = pc.and_(
            text_mask(batch, "field_name",
                      pc.is_in, pa.array(["Owner", "Instigator"])),
            pc.is_null(batch.column("object_net_guid")),
        )
        return pc.or_(heal, refs)
    return iter_selected(path, columns, mask, batch_size=16384, text_columns=("field_name",),
                         probe_columns=None if include_references else ["field_name"])


def typed_ref(r):
    """A typed ObjectNetGuid; an untyped one is a stale export, not corruption."""
    if r["value_i64"] is None:
        raise IntegrityError("untyped reference; re-export with a parser that types it")
    return sections.reference(r)


def declarations(manifest):
    groups = grouped_declarations(manifest)
    if len(groups[OUTER_GROUP]) > 1 or len(groups[PARAM_GROUP]) > 1:
        raise InputError("heal declaration group missing or duplicate")
    fields = groups[OUTER_GROUP][0] if groups[OUTER_GROUP] else []
    outer = list(declaration_members(fields, partial=True))
    matches = [h for h, name, crc in outer if (name, crc) == OUTER[1:]]
    near = [h for h, name, crc in outer if name == OUTER[1] or crc == OUTER[2]]
    if near and (len(near) != 1 or not matches or sum(h == matches[0] for h, _, _ in outer) != 1):
        raise InputError("outer heal declaration differs")
    if not groups[PARAM_GROUP] and not matches and not near:
        return None, None
    if len(groups[OUTER_GROUP]) != 1 or len(groups[PARAM_GROUP]) != 1:
        raise InputError("heal declaration group missing or duplicate")
    if len(matches) != 1:
        raise InputError("outer heal declaration differs")
    outer_handle = matches[0]
    got = declaration_index(declaration_members(groups[PARAM_GROUP][0], partial=True),
                            "duplicate heal parameter declaration", unique={DECL[h] for h, _ in TOP.values()})
    for h, identity in DECL.items():
        if h <= 5 and got.get(h) != identity:
            raise InputError("required heal parameter declarations differ")
        if h >= 7 and h in got and got[h] != identity:
            raise InputError("optional heal parameter declaration differs")
    return got, outer_handle


def _child(name):
    child = sections.section_child(name or "", PARENT)
    return child is not None and child[1] in MEMBERS


def validate_row_schema(r, outer_handle, declared=None):
    name = r["field_name"]
    if (r["group_path"] != OUTER_GROUP or r["handle"] != outer_handle
            or not sections.valid_coordinates(sections.coordinate_key(r), r["compatible_checksum"])):
        raise InputError("foreign heal row scope")
    if name in OPTIONAL and declared is not None and OPTIONAL[name] not in declared:
        raise InputError("observed optional heal row lacks its declaration")
    if name in TOP:
        if r["compatible_checksum"] != TOP[name][1]:
            raise InputError("heal parameter checksum differs")
    elif not _child(name):
        raise InputError("unknown heal parameter row")
    elif r["compatible_checksum"] is not None:
        raise InputError("flattened child unexpectedly has checksum")


class _Lifecycle(list):
    """One actor's open/close rows, validated and replayed once, not per
    observation. Rows are appended during ingest and read-only afterwards, so
    the length-keyed cache assumes no same-length edits."""

    def __init__(self, *args):
        super().__init__(*args)
        self._built = None

    def _index(self):
        if self._built is None or self._built[0] != len(self):
            error, clocks = lifecycle_clocks(self)
            states, replay_at, reason = replay_openings(self if error is None else ())
            replay_error = {
                "reopen_without_close": "actor_reopened_without_unique_active_instance",
                "close_without_open": "actor_close_without_open",
                "close_identity_mismatch": "actor_close_identity_mismatch",
                "dormant_identity_mismatch": "ambiguous_actor_lifecycle",
            }.get(reason)
            self._built = (len(self), error, clocks, states, replay_at, replay_error)
        return self._built

    def upto(self, event):
        """The rows at or before `event`, in order."""
        if event[0] is None or event[1] is None:
            return []
        _, error, clocks = self._index()[:3]
        if error == "missing_lifecycle_clock":
            return []
        event = tuple(event)
        if error is not None and error != "ambiguous_actor_lifecycle":
            return [x for x in self if (x["time_ms"], x["packet_id"]) <= event]
        # Non-decreasing clocks: the rows at or before an event are a prefix.
        return self[:bisect.bisect_right(clocks, event)]


def active_instance(rows, guid, event):
    if event[0] is None or event[1] is None:
        return None, "missing_lifecycle_clock"
    if not is_u32(guid):
        return None, "ambiguous_actor_lifecycle"
    seq = rows.get(guid)
    if not seq:
        return None, "no_prior_actor_open"
    if not isinstance(seq, _Lifecycle):
        seq = _Lifecycle(seq)
    _, error, clocks, states, replay_at, replay_error = seq._index()
    if error is not None:
        return None, error
    prior = bisect.bisect_left(clocks, tuple(event))
    # A boundary at this millisecond can fall on either side of the packet.
    if ((prior and clocks[prior - 1][0] == event[0])
            or (prior < len(clocks) and clocks[prior][0] == event[0])):
        return None, "lifecycle_boundary_same_time"
    if ((prior and clocks[prior - 1][1] > event[1])
            or (prior < len(clocks) and clocks[prior][1] < event[1])):
        return None, "lifecycle_time_regression"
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


def edge(name, by, errors=()):
    items = by.get(name, ())
    result = dict(status="absent", value=None, source_rows=[ordinal for ordinal, _ in items])
    if len(items) > 1:
        result["status"] = "duplicate"
    elif items and items[0][0] in errors:
        result.update(status="invalid", error=errors[items[0][0]])
    elif items:
        try:
            value = typed_ref(items[0][1])
        except IntegrityError:
            raise
        except InputError as error:
            result.update(status="invalid", error=str(error))
        else:
            result.update(status="null" if value == 0 else "present", value=value)
    return result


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


def _actor(instance):
    return dict(channel_index=instance["channel_index"], class_path=instance["class_path"],
                open_source_row=instance["_ordinal"])


def _latest(scoped, field, evidence):
    selected = [(o, r) for o, r in scoped if r["field_name"] == field]
    if not selected:
        return dict(status="absent", value=None, source_rows=[])
    latest = _clock(selected[-1][1])
    matches = [(o, r) for o, r in selected if _clock(r) == latest]
    values = {typed_ref(row) for _, row in matches}
    value = next(iter(values)) if len(values) == 1 else None
    return dict(status="conflict" if value is None else "null" if value == 0 else "present",
                value=value, source_rows=[evidence(o, row) for o, row in matches])


def _references(source, instance, event, rows, players, evidence):
    """Only the selected actor and channel may corroborate a causer.

    Compare the packet and time independently. A later packet with an
    earlier timestamp cannot corroborate an update between the two.
    """
    previous = opened = _clock(instance)
    scoped = []
    for ordinal, row in rows:
        if row["channel_index"] != instance["channel_index"] or row["group_path"] != instance["class_path"]:
            continue
        stamp = _clock(row)
        if stamp < opened or stamp > event:
            if (stamp < opened and stamp[1] > opened[1]) or (stamp > event and stamp[1] < event[1]):
                raise IntegrityError("reference clock conflicts with lifecycle")
            continue
        if stamp[0] < previous[0] or not previous[1] <= stamp[1] <= event[1]:
            raise IntegrityError("reference clock regression")
        previous = stamp
        if stamp < event:
            scoped.append((ordinal, row))
        if stamp[0] == event[0]:
            source["status"] = "reference_update_same_time"
    source["reference_history"] = [evidence(o, row) for o, row in scoped]
    if source["status"] == "reference_update_same_time":
        return
    for field in ("Owner", "Instigator"):
        source[field.lower()] = _latest(scoped, field, evidence)
    candidates = {edge["value"] for edge in (source["owner"], source["instigator"])
                  if edge["status"] == "present" and edge["value"] in players}
    source["manifest_character_candidates"] = sorted(candidates)
    source["status"] = ("corroborated_static_manifest_character" if len(candidates) == 1 else
                        "conflicting_manifest_characters" if candidates else "no_manifest_character_reference")


def _source(by, actors, event, refs, players, evidence, errors):
    causer = edge(ROUTE + ".HealCauser", by, errors)
    source = {
        "status": causer["status"],
        "causer": causer,
        "event_instigator": edge(ROUTE + ".EventInstigator", by, errors),
        "event_instigator_pawn": edge(ROUTE + ".EventInstigatorPawn", by, errors),
        "actor": None,
        "owner": {"status": "not_evaluated"},
        "instigator": {"status": "not_evaluated"},
        "manifest_character_candidates": [],
    }
    if causer["status"] == "present":
        guid = causer["value"]
        instance, source["status"] = active_instance(actors, guid, event)
        source["lifecycle_evidence"] = [
            dict(physical_row_ordinal=row["_ordinal"], time_ms=row["time_ms"], packet_id=row["packet_id"],
                 channel_index=row["channel_index"], event=row["event"], class_path=row["class_path"])
            for row in _evidence(actors, guid, event)
        ]
        if instance:
            source["actor"] = dict(actor_net_guid=guid, **_actor(instance))
            _references(source, instance, event, refs.get(guid, ()), players, evidence)
    pawn = source["event_instigator_pawn"]
    pawn["static_manifest_character"] = pawn.get("value") in players
    pawn["static_manifest_subject"] = players.get(pawn.get("value"))
    source["event_instigator"]["semantics"] = (
        "PlayerController NetGUID (the pawn's Controller and Owner); does not join "
        "to actors.parquet or net_guids; no heal-credit meaning"
    )
    return source


def parse_observation(key, items, guid_paths, actors, refs, players, segments, declared,
                      *, evidence=_reference_row):
    group = sections.parse_group(ROUTE, key, items, guid_paths, segments, declared)
    # The section parser keeps a declared extra parameter raw; here it is a changed schema.
    reported = {e["source_row"]: e["error"] for e in group["schema_errors"]}
    by = collections.defaultdict(list)
    for ordinal, r in items:
        by[r["field_name"]].append((ordinal, r))
        if ordinal not in reported:
            try:
                validate_row_schema(r, key[-1], declared[ROUTE]["_fields"])
            except InputError as error:
                reported[ordinal] = str(error)
                group["schema_errors"].append({"source_row": ordinal, "error": str(error)})
    amount = amount_of(group)
    reasons = set(group["ambiguity_reasons"]) - {"array_validation_failed",
                                                 "scalar_delta_relation_mismatch"}
    if amount["status"] != "validated":
        reasons.add("amount_invalid")
    if group["schema_errors"]:
        reasons.add("foreign_or_invalid_schema")
    event = key[:2] if is_u32(key[0]) and is_u32(key[1]) else (None, None)
    source = _source(by, actors, event, refs, players, evidence, reported)
    instance, status = active_instance(actors, key[3], event)
    known = is_u32(key[3]) and key[3] in players
    recipient = dict(actor_net_guid=key[3], lifecycle_status=status,
                     static_manifest_character=known, subject=players[key[3]] if known else None)
    if instance:
        recipient.update(_actor(instance))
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
    before = sections.input_hashes(export, INPUT_NAMES, sha)
    manifest = load_manifest(export)
    declared, outer_handle = declarations(manifest)
    bodies = load_player_bodies(export, manifest)
    players = bodies.subjects
    paths = load_net_guids(export, "path")
    actors = collections.defaultdict(_Lifecycle)
    with closing(actor_rows(export / "actors.parquet", batch_size=16384)) as lifecycle_rows:
        for _, r in lifecycle_rows:
            actors[r["actor_net_guid"]].append(r)
    refs = collections.defaultdict(list)
    groups = collections.defaultdict(list)
    selected = 0
    segments = collections.Counter()
    for o, r in iter_selected_fields(export / "fields.parquet", True):
        n = r["field_name"] or ""
        if n in ("Owner", "Instigator"):
            require_u32_keys(o, r, "fields", "actor_net_guid", "channel_index", "time_ms", "packet_id")
            refs[r["actor_net_guid"]].append((o, r))
        if n.startswith("MulticastNotifyHeal."):
            if outer_handle is None:
                raise IntegrityError("observed heal row lacks its declaration")
            if (n in OPTIONAL and r["group_path"] == OUTER_GROUP and r["handle"] == outer_handle
                    and OPTIONAL[n] not in declared):
                raise IntegrityError("observed optional heal row lacks its declaration")
            selected += 1
            k = sections.coordinate_key(r)
            group = groups[k]
            if not group or o != group[-1][0] + 1:
                segments[k] += 1
            group.append((o, r))
    cp = array()
    with sections.checkpoint_rows(export, manifest, iter_selected_fields, False, CHECKPOINT_FIELD_COLS) as rows:
        for o, r in rows:
            if outer_handle is None:
                raise IntegrityError("observed heal row lacks its declaration")
            record = sections.raw(r, o, "checkpoint")
            try:
                validate_row_schema(r, outer_handle, declared)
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
    after = sections.input_hashes(export, INPUT_NAMES, sha)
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
            "serialized_heal_amount_sum_by_recipient_actor_net_guid": dict(by_recipient),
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
    for key, value in d["counts"].items():
        yield f"  {key}: {json.dumps(value, sort_keys=True)}"


def main(argv=None):
    return run_json_cli(__doc__, extract, summary, argv, sources=SOURCES, spool_arrays=True,
                        indent=2, sort_keys=True, allow_nan=False)


if __name__ == "__main__":
    raise SystemExit(main())
