"""Conservative links between life calls, reports, inventory writes and damage windows."""
from __future__ import annotations

import re
from collections import defaultdict

from ..wire import GROUP_COORDINATES, InputError, WireError, is_u32, parse_array, require_u32_keys
from . import combat_reports as reports, combat_stream as combat, damage_calls as damage, temporary_deaths as temp
from .inventory_slots import INVENTORY, LEGACY, SHIFTED
from .life_history import FIRST, LAST, PACKET, ROW, TIME, actor, earlier
from .life_stream import DOWN, RAISE, RESET
from .movement_evidence import snapshot_evidence
from .parameters import witness
from .reader import group_slots, match_labels, union
from .respawns import DIRECT, LIFE, BodySignals
from .roster import Roster

SUFFIX = {name for name, _ in damage._TAIL} | {"AssistsList"}
INNER = {fn: dict(zip(temp.INNER, crcs, strict=True)) for fn, crcs in temp.CRCS.items()}
INNER[temp.POINT].update((name, crc) for (name, _), crc in zip(damage._POINT, temp.POINT_CRC, strict=True))
INITIAL = re.compile(r"Rounds\[[0-9]+\]\.Reports\[0\]\.ResurrectorPlayerState")


def resurrection_probe(roster):
    return union(group_slots([reports.GROUP], [100 if roster.build in reports.LATE else 98]),
                 match_labels("field_name", suffixes=[".ResurrectorPlayerState"]))


def report_probe():
    return union(match_labels("field_name", prefixes=["Rounds"]), match_labels("group_path", [reports.GROUP]))


def resurrections(source, roster, calls, *, candidates=None, blocks=None):
    import pyarrow as pa
    import pyarrow.compute as pc

    stamps = {TIME(call) for call in calls if call["function"] == RAISE}
    if candidates is None:
        candidates = source.fields(mask=resurrection_probe(roster),
                                   columns=("time_ms", "group_path", "handle", "field_name", "value_i64"))
    for _, r in candidates:
        if r["value_i64"] != 0 or not INITIAL.fullmatch(r["field_name"] or ""):
            stamps.add(TIME(r))
    if not stamps:
        return
    if None in stamps:
        raise InputError("missing report time_ms")
    if not all(map(is_u32, stamps)):
        raise InputError("invalid report time_ms")
    times = pa.array(sorted(stamps), type=pa.uint32())
    def at_report_time(batch):
        return pc.is_in(batch["time_ms"], value_set=times)

    # Keep whole candidate blocks, including conflicting labels, at the observed times.
    if blocks is None:
        probe = report_probe()
        selected = source.fields(mask=lambda b: pc.and_kleene(at_report_time(b), probe(b)))
    else:
        selected = blocks.where(at_report_time)
    decoder = reports.Decoder(roster.build, roster.declared, roster.actors, lambda *args: None)
    for rows in reports.grouped(selected):
        for j, r in rows:
            require_u32_keys(j, r, "fields", "time_ms", "packet_id")
        i, parent = rows[-1]
        base = dict(first_row_ordinal=rows[0][0], last_row_ordinal=i, **{k: parent[k] for k in GROUP_COORDINATES})
        try:
            patch = decoder.decode(rows)
        except WireError as error:
            yield dict(base, status=str(error))
            continue
        reporter = roster.reporter(parent["actor_net_guid"], parent, i)
        for outer, top in patch.items.items():
            if 4 in top:
                for inner, cells in top[4].items.items():
                    state, number = cells.get(98), cells.get(5)
                    if state and (inner or state.value):
                        yield dict(base, status="decoded", reporter=reporter, round_index=outer, report_index=inner,
                                   round_number=number and number.value, round_row_ordinal=number and number.ordinal,
                                   resurrector_player_state_net_guid=state.value, resurrector_row_ordinal=state.ordinal)


def _matches(records, call):
    number = call["round_context"]["round"]
    return [r["resurrector_row_ordinal"] for r in records
            if number is not None and r["status"] == "decoded" and TIME(r) == TIME(call) and earlier(call, r)
            and r["reporter"] and r["round_number"] == number
            and r["reporter"]["player_state_net_guid"] == call["target"]["player_state_net_guid"]
            and r["resurrector_player_state_net_guid"] == call["caster"]["player_state_net_guid"]]


def associate(calls, inventory, reports, history, events):
    attached, times, temporary = defaultdict(list), defaultdict(list), {}
    groups = defaultdict(int)
    for item in inventory:
        if item["status"] == "decoded":
            attached[item["actor_net_guid"], TIME(item)].append(item)
    for call in calls:
        if call["status"] != "decoded":
            continue
        fn, guid, ms = call["function"], actor(call), TIME(call)
        key = guid, ms
        call["round_context"] = events.at(ms)
        if fn.startswith(DOWN):
            n = call["damage"]["VictimRespawnNumber"] if call["damage"] and call["dealer"] else None
            call.update(life=history.compare(guid, call, n), events=events.temporary(call), damage_rows=[])
            temporary[FIRST(call)] = call
            continue
        call["inventory_rows"] = [ROW(r) for r in attached[key] if ROW(r) > LAST(call) and PACKET(r) > PACKET(call)]
        prefix = history.compare(guid, call, None)
        if fn == RESET:
            count = prefix["reset_count"]
            call.update(new_reset_count=count + 1 if count is not None else None, revive_rows=[])
            groups[ms] += 1
            times[key].append(call)
        else:
            resets = [r for r in times[key] if earlier(r, call)]
            for r in resets:
                r["revive_rows"].append(FIRST(call))
            call.update(life=prefix, reset_rows=list(map(FIRST, resets)), events=events.resurrection(call),
                        report_rows=_matches(reports, call))
    for (_, ms), items in times.items():
        for item in items:
            item["group_size"] = groups[ms]
    return temporary


def episodes(temporary):
    groups = defaultdict(list)
    for i, call in temporary.items():
        stamp = call["events"]["ultimate_time_ms"]
        groups[actor(call), stamp, i if stamp is None else None].append(call)
    for (target, stamp, _), group in groups.items():
        first, last = group[0], group[-1]
        pair = (len(group) == 2 and first["dealer"] and not last["dealer"]
                and earlier(first, last) and TIME(first) <= TIME(last))
        yield dict(character_net_guid=target, target=first["target"], ultimate_time_ms=stamp,
                   ultimate_rows=sorted({i for call in group for i in call["events"]["ultimate_rows"]}),
                   call_rows=list(map(FIRST, group)), dealer_rows=[FIRST(r) for r in group if r["dealer"]],
                   first_time_ms=TIME(first), last_time_ms=TIME(last), follow_up_ms=TIME(last) - TIME(first) if pair else None,
                   elapsed_ms=TIME(first) - stamp if stamp is not None else None)


def _same_window(name, left, right):
    if name != "LifeChangeEvents":
        return left == right
    try:
        a, b = [parse_array(*v, canonical=True) for v in (left, right)]
    except InputError:
        return False
    return (a.capacity == a.elements == b.capacity == b.elements and a.capacity in (2, 3)
            and len(b.leaves) == 4 * b.capacity
            and [leaf._replace(handle=leaf.handle - 2) for leaf in a.leaves] == b.leaves)


def _compare(call, hit, rows):
    fn, values, source = call["function"], hit["parameters"], call["dealer"]
    target = call["target"]
    if (not source or not earlier(call, hit) or actor(call) != hit["actor_net_guid"]
            or target["player_state_net_guid"] != hit["victim"]["player_state_net_guid"]
            or source["character_net_guid"] != values["EventInstigatorPawn"]
            or source["player_state_net_guid"] != values["DamagerPlayerState"]):
        return None
    if fn == DOWN:
        if hit["function"] == damage.POINT and call["equippable_net_guid"] == values["EquippableUsed"]:
            return "legacy_partial"
        return None
    nested = call["damage"]
    if ({temp.POINT: damage.POINT, temp.DIRECT: damage.DIRECT}.get(fn) != hit["function"]
            or not nested or nested.keys() != values.keys() - SUFFIX):
        return None
    checks, windows = INNER[fn], {}
    for win in call["windows"]:
        route, _, name = win["field_name"].partition(".")
        if route == fn and name in nested and win["compatible_checksum"] == checks.get(name):
            if name in windows:
                return None
            windows[name] = bytes.fromhex(win["raw_bits_hex"]), win["bit_count"]
    if nested.keys() != windows.keys():
        return None
    for _, r in rows:
        name = r["field_name"].partition(".")[2]
        if name in nested and (type(values[name]) is not type(nested[name]) or values[name] != nested[name]
                               or not _same_window(name, windows[name], (r["raw_bits"], r["bit_count"]))):
            return None
    return "full"


def damage_rows(selected, roster, index, temporary):
    by_ms = defaultdict(list)
    for call in temporary.values():
        by_ms[TIME(call)].append(call)
    decoder = combat.decoder(roster)
    for rows in damage.grouped(selected):
        _, head = rows[0]
        guid = head["actor_net_guid"]
        opening = roster.actors.at(guid, head)
        if not guid or guid & 1 or not opening or opening["class_path"] not in DIRECT:
            continue
        hit = combat.hit(rows, decoder, roster)
        matches, respawn, victim, life = [], None, None, None
        if hit["status"] == "decoded" and (not hit["victim"] or hit["parameters"]["Character"] != guid):
            hit.update(status="life_damage_body", victim=None, parameters=None, life_residual=None)
        if hit["status"] == "decoded":
            respawn, victim = (hit["parameters"][k] for k in ("RespawnNumber", "VictimRespawnNumber"))
            life = index.compare(guid, hit, respawn)
            for call in by_ms[TIME(hit)]:
                if kind := _compare(call, hit, rows):
                    call["damage_rows"].append(FIRST(hit))
                    matches.append(dict(first_row_ordinal=FIRST(call), last_row_ordinal=LAST(call),
                                        function=call["function"], kind=kind, partial=kind != "full"))
        yield dict(hit, respawn_number=respawn, victim_respawn_number=victim, life=life,
                   source_reset_count=life and life["reset_count"], row_ordinals=[i for i, _ in rows],
                   windows=combat.windows(rows, hit) if life else None, temporary_matches=matches,
                   temporary_rows=list(map(FIRST, matches)), temporary_full_rows=[FIRST(r) for r in matches if not r["partial"]],
                   temporary_partial_rows=[FIRST(r) for r in matches if r["partial"]])


def snapshots(source, roster, index):
    import pyarrow.compute as pc

    shifted = source.build in SHIFTED
    slots = 34 if shifted else 32 if source.build in LEGACY else 33
    handle = group_slots([INVENTORY], [25 if shifted else 24])
    group = match_labels("group_path", [INVENTORY])
    label = match_labels("field_name", [LIFE[0]])

    def select(batch):
        return pc.or_kleene(pc.equal(batch["compatible_checksum"], LIFE[1]),
                            pc.or_kleene(handle(batch), pc.and_kleene(group(batch), label(batch))))

    rows = list(source.fields(checkpoint=True, mask=select))
    if not rows:
        return
    schema, registries, actors = snapshot_evidence(source.root, source.info, [INVENTORY], rows)
    decoders = {}
    for i, row in rows:
        scope, guid, ms = row["checkpoint_index"], row["actor_net_guid"], TIME(row)
        try:
            if scope not in decoders:
                decl = schema.get(scope)
                if not decl or decl.slots.get(INVENTORY) != slots:
                    raise WireError("life_snapshot_layout")
                decoders[scope] = BodySignals(Roster(source.build, decl.members, registries[scope], actors[scope]))
            n = decoders[scope]._number(row)
        except WireError as exc:
            yield dict(witness(i, row, None), status=str(exc), raw_bits_hex=None, main=None, checkpoint_index=scope)
            continue
        opening = actors[scope].opens[guid]
        old, close = roster.actors.opens.get(guid), roster.actors.closes.get(guid)
        known = (old and guid not in roster.actors.conflicts and old["class_path"] == opening["class_path"]
                 and old["time_ms"] < ms and (not close or ms < close["time_ms"]))
        yield dict(witness(i, row, n), status="decoded", actor_open_ordinal=opening["physical_row_ordinal"],
                   main=index.snapshot(guid, row["object_net_guid"], ms, n) if known else None, checkpoint_index=scope)
