"""Gather reciprocal player writes and whole life calls from main fields."""
from __future__ import annotations

import pyarrow as pa
import pyarrow.compute as pc

import combat_actors
from combat_reports import COORDS, OWNER
from continuous_effects import PREFIX, SUFFIX
from extract_section_observations import FIELDS
from hold_interactions import SPAWN
import life_calls as life
from player_identity import PLAYER_STATE_GROUPS
from resource_respawns import DIRECT
from team_state import GAME
import temporary_deaths as down
from wire_bits import WireError, iter_selected, require_field_clock, text_mask

ROUTES = (life.RESET, life.RAISE, down.OLD)
CACHES = {g + SUFFIX for g in GAME}
LINKS = {SPAWN, "PlayerState", "Owner"}
HEADS = {"ShooterCharacter", "ResurrectorPlayer", "DamagerPlayer"}


def _groups(rows):
    call = []
    previous = last = None
    for i, row in rows:
        fn, _, key = (row["field_name"] or "").partition(".")
        head = key in HEADS or (key == "DownedPlayer" and last != "DamagerPlayer")
        if call and (head or i != call[-1][0] + 1 or fn != previous):
            yield call
            call = []
        call.append((i, row))
        previous, last = fn, key
    if call:
        yield call


def _window(i, row, valid):
    rec = dict(physical_row_ordinal=i, **{k: row[k] for k in ("field_name", "compatible_checksum", "bit_count")})
    if valid:
        rec["raw_bits_hex"] = row["raw_bits"].hex()
    return rec


class Stream:
    def __init__(self, roster):
        self.roster = roster
        early = roster.build.removeprefix(PREFIX) in life.EARLY
        self.reset = 31 if early else 33
        self.handles = (19, 21, 31) if early else (19, 21, 22, 33)
        self.rows = []
        self.invalid_from = None
        self.reference_slots = {}
        for group in (*PLAYER_STATE_GROUPS, OWNER, *DIRECT):
            for h, (key, _) in roster.declared.get(group, {}).items():
                if ((group in PLAYER_STATE_GROUPS and key in (SPAWN, "Owner"))
                        or (group == OWNER and key == "Owner") or (group in DIRECT and key == "PlayerState")):
                    self.reference_slots[group, h] = key

    def references(self, export, *collect):
        cache, slots = pa.array(sorted(CACHES)), pa.array(self.handles)
        refs = pa.array(sorted({g for g, h in self.reference_slots}), pa.string())
        keys = pa.array(sorted({h for g, h in self.reference_slots}), pa.int64())
        names = pa.array(sorted(LINKS))
        pattern = "^(" + "|".join(ROUTES) + ")"

        def by_name(key):
            return pc.or_kleene(pc.match_substring_regex(key, pattern), pc.is_in(key, names))

        def mask(batch):
            h = batch.column("handle")
            call = pc.and_(text_mask(batch, "group_path", pc.is_in, cache), pc.is_in(h, slots))
            known = pc.and_(text_mask(batch, "group_path", pc.is_in, refs), pc.is_in(h, keys))
            return pc.or_kleene(text_mask(batch, "field_name", by_name), pc.or_kleene(call, known))

        for i, row in iter_selected(export / "fields.parquet", FIELDS, mask, collect=collect):
            require_field_clock(i, row)
            name, g, h = row["field_name"] or "", row["group_path"], row["handle"]
            if name.startswith(ROUTES) or (g in CACHES and h in self.handles):
                self.rows.append((i, row))
                continue
            expected = self.reference_slots.get((g, h))
            if expected and name != expected:
                # A bad name at a known slot still invalidates that relation.
                self.roster.history[row["actor_net_guid"], expected].append((i, row["time_ms"], row["packet_id"], None))
                yield dict(physical_row_ordinal=i, status="life_reference_name", expected=expected,
                           **{key: row[key] for key in (*COORDS, "handle", "field_name", "bit_count")})
            elif name in LINKS and combat_actors.relevant(row):
                result = self.roster.observe(i, row)
                if result["status"] != "decoded":
                    result["raw_bits_hex"] = None
                yield result

    def calls(self):
        for rows in _groups(self.rows):
            i, first = rows[0]
            item = dict(first_row_ordinal=i, last_row_ordinal=rows[-1][0], **{k: first[k] for k in (*COORDS, "handle")})
            name = first["field_name"] or ""
            try:
                read = down.decode if name.startswith(down.OLD) else life.decode
                item.update(read(self.roster, rows), status="decoded")
            except WireError as error:
                item.update(status=str(error), function=None)
                if (self.invalid_from is None and any(
                        (row["field_name"] or "").startswith(life.RESET) or row["handle"] == self.reset
                        for _, row in rows)):
                    self.invalid_from = i
            item["windows"] = [_window(j, r, item["status"] == "decoded") for j, r in rows]
            yield item
