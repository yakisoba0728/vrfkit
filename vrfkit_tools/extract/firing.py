"""Firing commands, projectile correspondences, and independent controls."""
from __future__ import annotations

from itertools import groupby
from operator import itemgetter

from ..parquet import Export, combat_stream, damage_calls, firing_context as context, location_effects as location
from ..parquet.firing_geometry import Trajectories
from ..parquet.firing_motion import Motion
from ..parquet.hold_interactions import SPAWN
from ..parquet.input_actions import NAMES as INPUT_NAMES, Inputs
from ..parquet.input_releases import releases
from ..parquet.reader import FieldScan, label_masks, match_labels
from ..parquet.roster import PLAYER_STATE, Roster
from ..wire import OBJECT_COORDINATES, WireError
from ._ledger import Ledger
from ._model import Report

STREAMS = ("history", "commands", "buttons", "damage", "points", "shots")
METRICS = """command_rows damage_rows location_plays location_stops other_plays parsed_commands measured_commands
verified_commands input_calls input_state_errors button_edges body_edges points_with_candidates unique_direct
ambiguous_direct zero_direction saturated_direction unique_intersecting airburst airburst_type_agrees
damage_intersecting plus_2s_candidates plus_2s_matches other_shooter_candidates other_shooter_matches
projectiles linked_projectiles multiple_hits with_damage with_airburst_damage body owner held all_reciprocal
same_tick_state ammo_reported ammo_agrees ammo_omitted_then_zero burst_number burst_agrees movement_brackets
near_previous plus_2s_samples near_plus_2s same_tick_press plus_2s_press previous_press""".split()
ROSTER = (PLAYER_STATE, "PlayerId", SPAWN)
COORDS = (*OBJECT_COORDINATES, "first_row_ordinal", "last_row_ordinal")


def _probe():
    import pyarrow as pa
    import pyarrow.compute as pc

    paths = (location.CNC, damage_calls.CNC, context.MACHINE, context.AMMO)
    groups = label_masks("group_path", *(match_labels("group_path", [p]) for p in paths))
    prefixes = [fn + "." for fn in location.COMMANDS]
    names = match_labels("field_name", (*ROSTER, context.EQUIP, "Owner"), (*prefixes, *combat_stream.DAMAGE_PREFIXES))
    fields = label_masks("field_name", names, match_labels("field_name", [context.STATE]),
                         match_labels("field_name", [context.AMOUNT]))
    command_slots = pa.array([0, 2], type=pa.uint32())
    damage_slots = pa.array(combat_stream.DAMAGE_SLOTS, type=pa.uint32())

    def select(batch):
        command, damage, machine, ammo = groups(batch)
        named, state, amount = fields(batch)
        # Group and handle evidence must survive a conflicting field name.
        both, either = pc.and_kleene, pc.or_kleene
        handles = batch["handle"]
        routed = either(both(command, pc.is_in(handles, value_set=command_slots)),
                        both(damage, pc.is_in(handles, value_set=damage_slots)))
        return either(either(named, routed), either(both(machine, state), both(ammo, amount)))

    return select


def _records(source):
    for i, row in source.fields(mask=_probe()):
        name = row["field_name"] or ""
        fn = name.partition(".")[0]
        if row["group_path"] == location.CNC or fn in location.COMMANDS:
            yield "commands", (i, row)
        elif combat_stream.selected(row, function=fn):
            yield "damage", (i, row)
        elif name not in ROSTER:
            yield "equipment", (i, row)
        elif combat_stream.history(row):
            yield "roster", (i, row)


def _read_command(run, reader, ledger, shots):
    start, first = run[0]
    where = dict(first_row_ordinal=start, last_row_ordinal=run[-1][0], **{k: first[k] for k in OBJECT_COORDINATES})
    counts = ledger.counts
    counts["command_rows"] += len(run)
    try:
        event, layout, actors = reader.inspect(run)
    except WireError as exc:
        status, event, layout, actors = str(exc), None, None, None
    else:
        counts["parsed_commands"] += 1
        counts["measured_commands"] += layout == "measured"
        counts["verified_commands"] += actors == "verified"
        status = "decoded" if actors == "verified" else actors or layout
    result = dict(where, status=status, event=event, profile_status=layout, actor_status=actors)
    ledger.emit("commands", dict(result, windows=combat_stream.windows(run, result)))
    if status == "decoded":
        if event["function"] == location.STOP:
            counts["location_stops"] += 1
        else:
            counts["location_plays"] += 1
            if event["firing"]:
                shots.append(dict(where, **event))
            else:
                counts["other_plays"] += 1


def _inputs(source, roster, ledger, selected):
    def wanted(action):
        # Keep all releases to recognize reset batches. A skipped press still
        # breaks adjacency because the batch requires contiguous field ordinals.
        return action.get("pressed") is False or action["tag"] == 0 and action["code"] in (0, 1)

    reader, buttons = Inputs(source, roster.declared), context.Buttons()
    for call in releases(reader.records(selected, want=wanted), source.build):
        edge = buttons.observe(call, roster)
        if edge:
            ledger.emit("buttons", edge)
            ledger.counts["button_edges"] += edge["status"] == "decoded"
            ledger.counts["body_edges"] += bool(edge.get("body"))
    ledger.counts.update(input_calls=reader.calls, input_state_errors=reader.errors.total())
    ledger.reasons.update({"input_state_" + k: n for k, n in reader.errors.items()})
    return buttons


def _point(item, counts):
    n = item["direct_count"]
    counts.update(points_with_candidates=bool(item["candidates"]), unique_direct=n == 1, ambiguous_direct=n > 1,
                  zero_direction=item["zero_direction"], saturated_direction=item["saturated_direction"],
                  damage_intersecting=item["damage_distance_cm"] is not None, airburst=bool(item["airburst_count"]))
    for candidate in item["candidates"]:
        if n == 1 and candidate["origin_agrees"] and candidate["direction_indices"]:
            counts["unique_intersecting"] += any(part["index"] in candidate["direction_indices"]
                                                 for part in candidate["impact_intersections"])
        if candidate["airburst"] and candidate["airburst"]["origin_agrees"]:
            counts["airburst_type_agrees"] += candidate["airburst"]["damage_type_agrees"]
    for key in ("plus_2s", "other_shooter"):
        counts[key + "_candidates"] += bool(item[key]["count"])
        counts[key + "_matches"] += bool(item[key]["direct_matches"])


def _near(point):
    return bool(point and point["horizontal_cm"] <= 10 and 35 <= point["height_cm"] <= 90)


def _shot(item, counts):
    kit, motion, firing = item["equipment"], item["motion"], item["firing"]
    body = bool(kit["body_agrees"])
    held, owner = (bool(kit[k] and kit[k]["agrees"]) for k in ("held", "owner"))
    counts.update(body=body, held=held, owner=owner, all_reciprocal=held and owner and body,
                  same_tick_state=bool(kit["state_row_ordinals"]), ammo_reported=firing["ammo_remaining"] is not None,
                  ammo_agrees=bool(kit["magazine"]["reported_agrees"]), ammo_omitted_then_zero=kit["magazine"]["omitted_then_zero"],
                  burst_number=firing["burst_shot_number"] is not None, burst_agrees=bool(item["burst"]["number_agrees"]))
    linked = False
    for projectile in item["projectiles"]:
        linked |= bool(projectile["direct"])
        counts.update(projectiles=1, linked_projectiles=bool(projectile["direct"]), multiple_hits=len(projectile["direct"]) > 1)
    counts.update(with_damage=linked or bool(item["airburst"]), with_airburst_damage=bool(item["airburst"]),
                  movement_brackets=bool(motion["previous"]), near_previous=_near(motion["previous"]),
                  plus_2s_samples=bool(motion["plus_2s"]), near_plus_2s=_near(motion["plus_2s"]))
    if item["buttons"]:
        states = item["buttons"].values()
        counts.update(previous_press=any(s["previous"] and s["previous"]["pressed"] for s in states),
                      same_tick_press=any(edge["pressed"] for s in states for edge in s["same_tick"]),
                      plus_2s_press=any(s["plus_2s_press_row_ordinals"] for s in states))


def build(source: Export, *, _sinks=None) -> Report:
    roster, ledger = Roster.read(source), Ledger(STREAMS, METRICS, sinks=_sinks)
    commands, damage = location.Decoder(roster), combat_stream.decoder(roster)
    kit, shots, points = context.Equipment(roster), [], []
    scan = FieldScan(source)
    controls = scan.defer(INPUT_NAMES)
    for kind, records in groupby(_records(scan), key=itemgetter(0)):
        fields = map(itemgetter(1), records)
        if kind == "commands":
            for run in location.grouped(fields, source.build):
                _read_command(run, commands, ledger, shots)
        elif kind == "damage":
            for run in damage_calls.grouped(fields):
                ledger.counts["damage_rows"] += len(run)
                hit = combat_stream.hit(run, damage, roster)
                ledger.emit("damage", dict(hit, windows=combat_stream.windows(run, hit)))
                if hit["function"] == damage_calls.POINT:
                    points.append(hit)
        else:
            history = roster if kind == "roster" else kit
            for i, row in fields:
                if item := history.observe(i, row):
                    ledger.emit("history", item)
    buttons = _inputs(source, roster, ledger, controls)
    motion, rays = Motion.for_events(source, shots, points), Trajectories(shots, roster.registry)
    for hit in points:
        record = dict(rays.point(hit), motion=motion.point(hit))
        _point(record, ledger.counts)
        ledger.emit("points", record)
    bursts = context.Bursts()
    for shot in shots:
        posture, equipment = motion.shot(shot), kit.at(shot)
        record = {k: shot[k] for k in (*COORDS, "position", "rotation", "movement_time", "firing")}
        record.update(motion=posture, equipment=equipment, buttons=buttons.at(shot, posture["previous"], equipment["body"]),
                      burst=bursts.observe(shot), **rays.shot(shot))
        _shot(record, ledger.counts)
        ledger.emit("shots", record)
    return ledger.report(rejection_counts=("rejected", "input_state_errors"))
