"""Select projected or raw footstep references, then reassemble complete calls."""
from __future__ import annotations

from collections import defaultdict

from ..wire import (WireError, check_typed_column, is_u32, packed_guid, require_u32_keys,
                    same_coordinates, valid_window)
from . import continuous_effects as fx
from .cellular_grid import BUILDS, GRID, PIT, SLOTS, ZERO, opening
from .combat_abilities import check_omission
from .effect_signals import SLOW
from .export_scan import character_asset
from .parameters import CACHE, TAGS, ref, scalar, small, transform
from .reader import group_slots, match_labels, union

PULSE = "CallPlayerMovingInSlowField"
FLAG = "PlayerMovingInSlowField", 2424469202
PLAY = "MulticastPlayOneShotEffect"
HEAD = PLAY + ".EffectContainer"
LABEL = "FXC_Thorne_4_SlowFieldFootsteps_Production_C"
PACKAGE = "/Game/Characters/Thorne/S0/Ability_4/" + LABEL[:-2]
ARGS = {**{i: fx.ARGS[i] for i in (0, 1, 10, 22, 23, 24)}, 27: fx.ARGS[31], 28: fx.ARGS[32]}
REQUIRED = frozenset(k for k, _ in ARGS.values())
PAWNS = frozenset(map(character_asset, (
    "Clay/S0/Ability_E/Pawn_Clay_E_Boomba", "BountyHunter/S0/Ability_4/Pawn_BountyHunter_4_WolfHound",
    "Stealth/S0/Ability_E/Pawn_Stealth_E_TeleporterMoving_FakeTP", "Stealth/S0/Ability_4/Pawn_Stealth_4_Decoy_V2",
    "AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade", "AggroBot/S0/Ability_X/Pawn_Aggrobot_RollyPolly",
    "Hunter/S0/Ability_E/Drone/Pawn_Hunter_E_Drone", "Guide/S0/Ability_Q/Pawn_Guide_Q_PossessableScout",
    "Guide/S0/Ability_X/Pawn_Guide_X_Pack", "Cashew/S0/Ability_4/Pawn_Cashew_4_Spider_LockOn",
)))


def pulse(row, build, declared, actors):
    source = opening(build, row, actors, declared, {SLOW: 0}, (PULSE, 3422081457))
    slots = declared.get(SLOW + ":" + PULSE)
    label = row["field_name"]
    if label == PULSE:
        check_omission(row, PULSE, "cellular_pulse_overlay")
    else:
        check_typed_column(row, "value_bool", "cellular_pulse_overlay", expected=True)
    payload, width = row["raw_bits"], row["bit_count"]
    if not valid_window(payload, width):
        raise WireError("cellular_pulse_body")
    case = (label, row["compatible_checksum"], width, payload)
    if case == (PULSE, None, 9, b"\0\0") and slots in (None, {0: FLAG}):
        flag = None
    elif case == (PULSE + "." + FLAG[0], FLAG[1], 1, b"\1") and slots == {0: FLAG}:
        flag = True
    else:
        raise WireError("cellular_pulse_body")
    return dict(flag=flag, patch_open_ordinal=source["physical_row_ordinal"])


def footstep(run, build, declared, actors, registry):
    if not run or build not in BUILDS[SLOW]:
        raise WireError("cellular_footstep_scope")
    row = run[0][1]
    actor, manager = row["actor_net_guid"], row["object_net_guid"]
    source = actors.at(actor, row) if same_coordinates(row, row) else None
    path = source["class_path"] if source else ""
    character = path.startswith("/Game/Characters/") and path.endswith("_PC_C")
    if (not source or row["group_path"] != fx.CNC or row["handle"] != 1
            or declared.get(fx.CNC, {}).get(1) != (PLAY, 1392462116)
            or source["channel_index"] != row["channel_index"] or not (character or path in PAWNS)
            or not manager or manager & 1 or registry.get(manager) != ("EffectManager", actor)):
        raise WireError("cellular_footstep_actor")
    slots = declared.get(fx.BASE + ":" + PLAY, {})
    fields = fx.command_parameters(run, PLAY, ARGS, slots, REQUIRED, reason="cellular_footstep_overlay")
    asset = fx.container(registry, fields["EffectContainer"])
    if asset["container_path"] != LABEL or asset["container_package"] != PACKAGE:
        raise WireError("cellular_footstep_container")
    if ref(fields["WaitOnReplicationActor"]):
        raise WireError("cellular_footstep_wait")
    (tag, patch), = fx.pairs(fields["ObjectValues"], "ObjectValues", 11, limit=1)
    owner = actors.at(patch, row)
    if not owner or owner["class_path"] != SLOW or declared.get(TAGS, {}).get(tag) != ("FXC.EffectContext", 0):
        raise WireError("cellular_footstep_context")
    pose = {key: transform(fields[key]) for key in fx.VECTOR}
    if pose["249"] != ZERO or pose["Translation"] != ZERO or pose["Scale3D"] != (1., 1., 1.):
        raise WireError("cellular_footstep_transform")
    alliance = small(fields["AllianceFilter"], 3)
    clock = scalar(fields["StartMovementTime"], "f")
    if alliance != 3 or clock < 0 or not (clock * 128).is_integer():
        raise WireError("cellular_footstep_values")
    return dict(asset, context_tag=tag, patch_net_guid=patch, recipient_net_guid=actor, recipient_class=path,
                is_character=character, wait_on_actor_net_guid=0, transform=pose, start_movement_time=clock,
                movement_tick=int(clock * 128), alliance_filter=alliance, patch_open_ordinal=owner["physical_row_ordinal"],
                recipient_open_ordinal=source["physical_row_ordinal"])


def _targets(source):
    found = defaultdict(set)
    table = "checkpoint_net_guids"
    for i, row in source.records(table, ("checkpoint_index", "net_guid", "path"), select=match_labels("path", (LABEL,))):
        require_u32_keys(i, row, table, "checkpoint_index", "net_guid")
        found[row["checkpoint_index"]].add(row["net_guid"])
    return found


def _heads(ids):
    import pyarrow as pa
    import pyarrow.compute as pc

    labels = match_labels("field_name", [HEAD])
    cache = group_slots([fx.CNC], [1])
    typed = pa.array(sorted(ids), type=pa.int64())
    data = pa.array([packed_guid(guid) for guid in ids], type=pa.binary())

    def choose(batch):
        inferred = pc.and_kleene(cache(batch), pc.equal(batch["compatible_checksum"], ARGS[0][1]))
        possible = pc.or_kleene(labels(batch), inferred)
        # Raw values include unrelated variable-length payloads. Probe those
        # bytes only on possible heads, still accepting either kind of witness.
        indices = pc.indices_nonzero(possible)
        projected = pc.is_in(batch["value_i64"].take(indices), value_set=typed)
        raw = pc.is_in(batch["raw_bits"].take(indices), value_set=data)
        return pc.replace_with_mask(possible, possible, pc.or_kleene(projected, raw))

    return choose


def _shots(source, heads, checkpoint, candidates):
    import pyarrow as pa
    import pyarrow.compute as pc

    if not all(map(is_u32, heads.values())):
        raise WireError("cellular_footstep_boundary")
    packets = pa.array(sorted(set(heads.values())), pa.uint32())
    def in_packet(batch):
        return pc.is_in(batch["packet_id"], value_set=packets)

    if candidates is not None:
        rows = candidates.where(in_packet)
    else:
        called = _shot_mask()
        rows = source.fields(checkpoint=checkpoint, mask=lambda b: pc.and_kleene(in_packet(b), called(b)))
    seen = set()
    current = []
    for i, row in rows:
        if checkpoint:
            require_u32_keys(i, row, "checkpoint_fields", "checkpoint_index")
        if current and (i in heads or row["field_name"] == HEAD or current[-1][0] + 1 != i
                        or row.get("checkpoint_index") != current[0][1].get("checkpoint_index")):
            yield "footsteps", current
            current = []
        if i in heads:
            seen.add(i)
        if i in heads or current:
            current.append((i, row))
    if current:
        yield "footsteps", current
    if seen != heads.keys():
        raise WireError("cellular_footstep_boundary")


def _kind(row):
    name = row["field_name"] or ""
    if name.startswith(PULSE):
        return "pulses"
    if name.startswith(GRID):
        return "grids"
    if row["group_path"] == SLOW + CACHE and row["handle"] == 0:
        return "pulses"
    for path, slot in SLOTS.items():
        if row["group_path"] == path + CACHE and row["handle"] == slot:
            return "grids"
    return None


def _shot_mask():
    return union(match_labels("field_name", prefixes=[PLAY + "."]), group_slots([fx.CNC], [1]))


def groups(source, registry, checkpoint, *, scan=None):
    ids = _targets(source) if checkpoint else {None: {k for k, (label, _) in registry.items() if label == LABEL}}
    targets = set().union(*ids.values())
    encoded = {scope: {packed_guid(g) for g in guids} for scope, guids in ids.items()}
    probes = [group_slots([SLOW + CACHE], [0, SLOTS[SLOW]]), group_slots([PIT + CACHE], [SLOTS[PIT]])]
    candidates = None
    if targets:
        probes.append(_heads(targets))
        if scan is not None and not checkpoint:
            candidates = scan.defer(mask=_shot_mask())
    mask = union(*probes)
    if scan is None or checkpoint:
        rows = source.fields(prefixes=(PULSE, GRID), checkpoint=checkpoint, mask=mask)
    else:
        rows = scan.fields(prefixes=(PULSE, GRID), mask=mask)
    pending, heads = [], {}
    for i, row in rows:
        if checkpoint:
            require_u32_keys(i, row, "checkpoint_fields", "checkpoint_index")
        kind, scope = _kind(row), row.get("checkpoint_index")
        if pending:
            last, prior = pending[-1]
            if (kind != "grids" or i != last + 1 or prior.get("checkpoint_index") != scope
                    or prior["group_path"] != row["group_path"]
                    or prior["field_name"] == GRID + ".LineSize" and row["field_name"] == GRID + ".X"):
                yield "grids", pending
                pending = []
        if kind == "grids":
            pending.append((i, row))
        elif kind == "pulses":
            yield kind, [(i, row)]
        elif row["value_i64"] in ids.get(scope, ()) or row["raw_bits"] in encoded.get(scope, ()):
            heads[i] = row["packet_id"]
    if pending:
        yield "grids", pending
    if heads:
        yield from _shots(source, heads, checkpoint, candidates)
