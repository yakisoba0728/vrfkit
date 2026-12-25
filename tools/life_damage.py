"""Compare direct-body damage calls with earlier temporary-death game-state calls."""
from __future__ import annotations

from collections import defaultdict
from contextlib import closing

import combat_stream as stream
import damage_calls as damage
from extract_section_observations import FIELDS
from resource_respawns import DIRECT
import temporary_signatures as temp_sig
from wire_bits import InputError, PendingTuples, iter_selected, parse_array

TEMP_ROUTES = {temp_sig.POINT: damage.POINT, temp_sig.DIRECT: damage.DIRECT}
SUFFIX = {key for key, _ in damage.TAIL} | {"AssistsList"}
PENDING_LIMIT = 16 << 20


def _checksums(point):
    out = {}
    for item in temp_sig.DAMAGE:
        if item:
            name, base, point_crc = item
            out[name] = point_crc if point else base
    if point:
        out.update(temp_sig.EXTRA)
    return out


CHECKS = {fn: _checksums(fn == temp_sig.POINT) for fn in TEMP_ROUTES}


def _same_life(left, right):
    # Both callers already verified their own exact layout. The two leading
    # player slots in the temporary call shift every child handle by two.
    try:
        n, count, actual = parse_array(*left, canonical=True)
        m, size, expected = parse_array(*right, canonical=True)
    except InputError:
        return False
    return (n == count == m == size and n in (2, 3) and len(expected) == 4*n
            and [(i, h-2, w, raw) for i, h, w, raw in actual] == expected)


def _modern_match(temp, hit, rows):
    fn = temp["function"]
    if TEMP_ROUTES.get(fn) != hit["function"]:
        return False
    params, inner = hit["parameters"], temp["damage"]
    if not inner or set(inner) != params.keys() - SUFFIX:
        return False
    # Select the inner EquippableUsed by checksum. Its name is also used
    # by the optional outer argument.
    windows = {}
    for win in temp["windows"]:
        pre, _, key = win["field_name"].partition(".")
        if pre == fn and key in inner and win["compatible_checksum"] == CHECKS[fn].get(key):
            if key in windows:
                return False
            windows[key] = win
    if windows.keys() != inner.keys():
        return False
    for _, row in rows:
        key = row["field_name"].partition(".")[2]
        if key not in inner:
            continue
        if type(params[key]) is not type(inner[key]) or inner[key] != params[key]:
            return False
        window = windows[key]
        try:
            left = bytes.fromhex(window["raw_bits_hex"]), window["bit_count"]
        except (ValueError, TypeError, KeyError):
            return False
        right = row["raw_bits"], row["bit_count"]
        if key == "LifeChangeEvents":
            if not _same_life(left, right):
                return False
        elif left != right:
            return False
    return True


def _match(temp, hit, rows):
    if (temp["status"] != "decoded" or not temp["dealer"]
            or temp["packet_id"] >= hit["packet_id"]
            or temp["last_row_ordinal"] >= hit["first_row_ordinal"]):
        return None
    target, dealer, values = temp["target"], temp["dealer"], hit["parameters"]
    if (target["character_net_guid"] != hit["actor_net_guid"]
            or target["player_state_net_guid"] != hit["victim"]["player_state_net_guid"]
            or values["EventInstigatorPawn"] != dealer["character_net_guid"]
            or values["DamagerPlayerState"] != dealer["player_state_net_guid"]):
        return None
    if temp["function"] == temp_sig.OLD:
        if hit["function"] == damage.POINT and values["EquippableUsed"] == temp["equippable_net_guid"]:
            return "legacy_partial"
    elif _modern_match(temp, hit, rows):
        return "full"
    return None


def pending_rows():
    return PendingTuples(stream.damage_mask, FIELDS, limit_bytes=PENDING_LIMIT)


def read(export, roster, index, temporary, *, pending=None):
    path = export / "fields.parquet"
    source = (iter_selected(path, FIELDS, stream.damage_mask) if pending is None
              else pending.dict_rows(path))
    with closing(source):
        yield from _records(source, roster, index, temporary)


def _records(source, roster, index, temporary):
    by_time = defaultdict(list)
    for call in sorted(temporary, key=lambda r: r["first_row_ordinal"]):
        by_time[call["time_ms"]].append(call)
    decoder = damage.Decoder(roster.build, roster.declared, roster.registry, roster.actors)
    for rows in damage.grouped(source):
        start, first = rows[0]
        actor = first["actor_net_guid"]
        opening = roster.actors.at(actor, first)
        if not actor or actor & 1 or not opening or opening["class_path"] not in DIRECT:
            continue
        hit = stream.hit(rows, decoder, roster)
        matches = []
        respawn = victim = life = None
        if hit["status"] == "decoded" and (not hit["victim"] or hit["parameters"]["Character"] != actor):
            hit.update(status="life_damage_body", victim=None, parameters=None, life_residual=None)
        if hit["status"] == "decoded":
            respawn = hit["parameters"]["RespawnNumber"]
            victim = hit["parameters"]["VictimRespawnNumber"]
            life = index.compare(actor, start, hit["time_ms"], hit["packet_id"], respawn)
            for temp in by_time.get(hit["time_ms"], ()):
                if kind := _match(temp, hit, rows):
                    matches.append(dict(first_row_ordinal=temp["first_row_ordinal"],
                                        last_row_ordinal=temp["last_row_ordinal"], function=temp["function"],
                                        kind=kind, partial=kind == "legacy_partial"))
        # Every child has a physical ordinal and is covered by the exact
        # parent window. Omit rejected payloads, including arbitrary strings.
        yield dict(hit, respawn_number=respawn, victim_respawn_number=victim, life=life,
                   source_reset_count=life and life["reset_count"], row_ordinals=[i for i, _ in rows],
                   windows=stream.windows(rows, hit) if life else None,
                   temporary_matches=matches, temporary_rows=[r["first_row_ordinal"] for r in matches],
                   temporary_full_rows=[r["first_row_ordinal"] for r in matches if not r["partial"]],
                   temporary_partial_rows=[r["first_row_ordinal"] for r in matches if r["partial"]])
