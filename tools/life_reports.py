"""Validate complete report arrays around a resurrection or a later report."""
from __future__ import annotations

from contextlib import closing

import pyarrow as pa
import pyarrow.compute as pc

import combat_reports as reports
from extract_section_observations import FIELDS
from force_damage import LATE
from wire_bits import InputError, WireError, iter_selected, require_field_clock, text_mask

KEY = "ResurrectorPlayerState"


def time_mask(build):
    # Find additional reports independently of the game-state calls. Keep
    # the observed explicit zero at index one. A report index on its own
    # cannot establish that a revival took place.
    slot = 100 if build.removeprefix("++Ares-Core+release-") in LATE else 98

    def mask(batch):
        route = pc.and_(text_mask(batch, "group_path", pc.equal, reports.GROUP),
                        pc.equal(batch.column("handle"), slot))
        candidate = pc.or_kleene(route, text_mask(batch, "field_name", pc.ends_with, "." + KEY))
        initial = text_mask(batch, "field_name", pc.match_substring_regex,
                            r"^Rounds\[[0-9]+\]\.Reports\[0\]\.ResurrectorPlayerState$")
        zero = pc.and_kleene(initial, pc.equal(batch.column("value_i64"), 0))
        return pc.and_kleene(candidate, pc.invert(pc.fill_null(zero, False)))

    return mask


def _times(export, build):
    columns = ["time_ms", "group_path", "handle", "field_name", "value_i64"]
    return {r["time_ms"] for _, r in iter_selected(export / "fields.parquet", columns, time_mask(build))}


def read(export, roster, times, *, discovered=None):
    if discovered is None:
        discovered = _times(export, roster.build)
    wanted = set(times) | discovered
    if not wanted:
        return
    if None in wanted:
        raise InputError("missing report time_ms")
    stamps = pa.array(sorted(wanted), pa.uint32())

    def mask(batch):
        named = text_mask(batch, "field_name", pc.starts_with, "Rounds")
        report = pc.or_kleene(named, text_mask(batch, "group_path", pc.equal, reports.GROUP))
        return pc.and_(pc.is_in(batch.column("time_ms"), stamps), report)

    # The decoder verifies any participant subjects against their wire
    # strings. This comparison needs no participant account or raw parent.
    decoder = reports.Decoder(roster.build, roster.declared, roster.actors, lambda *args: None)
    probe = ["time_ms", "group_path", "field_name"]
    with closing(iter_selected(export / "fields.parquet", FIELDS, mask, probe_columns=probe)) as source:
        for rows in reports.grouped(source):
            for ordinal, row in rows:
                require_field_clock(ordinal, row)
            i, parent = rows[-1]
            record = dict(first_row_ordinal=rows[0][0], last_row_ordinal=i,
                          **{key: parent[key] for key in reports.COORDS})
            try:
                tree = decoder.decode(rows)
            except WireError as exc:
                yield dict(record, status=str(exc))
                continue
            owner = roster.reporter(parent["actor_net_guid"], parent, i)
            for index, outer in tree.items.items():
                if 4 not in outer:
                    continue
                for j, entry in outer[4].items.items():
                    who, number = entry.get(98), entry.get(5)
                    if who and (j or who.value):
                        yield dict(record, status="decoded", reporter=owner, round_index=index, report_index=j,
                                   round_number=number and number.value, round_row_ordinal=number and number.ordinal,
                                   resurrector_player_state_net_guid=who.value, resurrector_row_ordinal=who.ordinal)


def matches(records, call, round_number):
    return [r["resurrector_row_ordinal"] for r in records
            if r["status"] == "decoded" and r["reporter"] and r["round_number"] is not None
            and r["round_number"] == round_number and r["time_ms"] == call["time_ms"]
            and r["packet_id"] > call["packet_id"] and r["first_row_ordinal"] > call["last_row_ordinal"]
            and r["reporter"]["player_state_net_guid"] == call["target"]["player_state_net_guid"]
            and r["resurrector_player_state_net_guid"] == call["caster"]["player_state_net_guid"]]
