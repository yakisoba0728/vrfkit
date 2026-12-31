"""Synthetic exports and isolated invocations shared by the pinned consumer tests."""

import os
import subprocess
import sys
from pathlib import Path

import pyarrow as pa
import pyarrow.parquet as pq

from tests.support import blinds, combat, effects, match, projectiles, tactics
from tests.support.evidence import actor, export, field, ref

ROOT = Path(__file__).resolve().parents[2]
TOOLS = ROOT / "tools"
BOMB = "/Game/Equippables/Bomb/BombEquippable.BombEquippable_C"


def bridge_env():
    env = dict(os.environ, OPENBLAS_NUM_THREADS="1", OMP_NUM_THREADS="1", ARROW_NUM_THREADS="1")
    env.pop("VRFKIT_TOOLS", None)
    env.pop("PYTHONPATH", None)
    return env


def isolated(cwd, *args, expected=0, python=sys.executable):
    proc = subprocess.run(
        [python, "-I", "-B", "-W", "error", *args],
        cwd=cwd, env=bridge_env(), capture_output=True, timeout=90,
    )
    if proc.returncode != expected:
        raise AssertionError(f"{args[0]} exited {proc.returncode}: {proc.stderr.decode(errors='replace')}")
    return proc


def carrier_export(root):
    return export(
        root,
        manifest={"players": [dict(actor_net_guid=6, character_net_guid=8, subject="slot-1")]},
        actors=[actor(12, BOMB)],
        fields=[field("Owner", 220, 12, 8, bits=ref(8), group=BOMB)],
        events=[match.observed("roundStarted", 100, 0)],
    )


def smoke_export(root):
    smoke = effects.asset("Wushu/S0/Ability_4/GameObject_Wushu_4_SmokeZone")
    return export(
        root,
        actors=[actor(10, smoke, spawn_x=1, spawn_y=2, spawn_z=3), actor(10, None, 6, "close")],
        fields=[field("ReplicatedMovement", 5, 10, '{"location":{"x":4,"y":5,"z":6}}', group=smoke)],
    )


def paired_exports(base):
    """Export one round twice. A checkpoint adds a motion sample at 460 ms."""
    projectile = projectiles.PROJECTILE
    body = effects.asset("Phoenix/Phoenix_PC")
    item = effects.asset("Phoenix/S0/Ability_E/Production/Ability_Phoenix_E_FlareCurve_Production")
    groups = {
        **tactics.INDEX, **projectiles.DECL,
        match.GAME: {**match.PHASES[match.GAME], **tactics.INDEX[match.GAME]},
        projectile: {**projectiles.DECL[projectile], **blinds.POINTERS},
        BOMB: blinds.POINTERS,
    }
    actors = [
        actor(2, match.GAME), actor(4, match.CONTROL), actor(6, match.STATE), actor(8, match.PAWN),
        actor(12, match.STATE), actor(14, match.PAWN), actor(40, tactics.BASE), actor(42, tactics.BASE),
        actor(50, BOMB), actor(202, body), actor(204, item), actor(200, projectile, 170),
    ]
    registry = [
        *combat.REGISTRY, tactics.net(44, "RedTeam", 2), tactics.net(46, "BlueTeam", 2),
        tactics.net(210, "PrecalculatedProjectileMovement", 200),
    ]
    rows = [
        *match.phase_cycle(), *match.pair(stamp=11), *match.pair(12, 14, 18), *tactics.teams(),
        dict(tactics.participant(100), packet_id=103),
        field("Owner", 120, 50, 8, bits=ref(8), group=BOMB, handle=11, checksum=1022089157),
        projectiles.motion(180), *projectiles.path(200), projectiles.motion(240), projectiles.motion(390),
        match.points(200, False, 200), match.points(200, True, 420),
        *tactics.notify(), *combat.alarm(), *combat.damage(), *tactics.outcome(time=600),
    ]
    for code, time in ((2, 60), (3, 100), (4, 160)):
        rows.append(dict(tactics.phase(code, time)[1], packet_id=time + 2))
    for handle, target in ((11, 204), (13, 202)):
        name, crc = blinds.POINTERS[handle]
        rows.append(field(name, 170, 200, target, group=projectile, handle=handle, checksum=crc, bits=ref(target)))
    events = [
        match.observed("roundStarted", 100, 0), match.observed("characterUltimateUsed", 430, 8),
        match.observed("spikePlanted", 480), match.observed("characterDeath", 495, 8, 14),
    ]
    movement = [
        dict(time_ms=t, packet_id=t, timestamp=t, character_net_guid=pawn, pos_x=10 + t, pos_y=pawn,
             pos_z=1, yaw=0, pitch=0, vel_x=0, vel_y=0, vel_z=0)
        for t in (50, 200, 420, 630) for pawn in (8, 14)
    ]
    players = [dict(actor_net_guid=s, character_net_guid=s + 2, subject=f"slot-{s}") for s in (6, 12)]
    main, saved = base / "main", base / "saved"
    snapshot = match.snapshot(projectiles.DECL, [projectiles.motion(460)], [actor(200, projectile)])
    for root, extra in ((main, {}), (saved, snapshot)):
        quality = {"checkpoints_enabled": root == saved}
        if root == saved:
            quality["checkpoints"] = {"checkpoint_field_rows": 1}
        manifest = dict(match.declarations(groups), players=players, quality=quality, vrfkit_version="0.9.0")
        export(root, manifest=manifest, checkpoints=root == saved, actors=actors, events=events,
               fields=sorted(rows, key=lambda row: row["packet_id"]), movement=movement,
               net_guids=registry, **extra)
        # The control requires these empty files but never reads beyond their identity columns.
        pq.write_table(pa.schema([("source", pa.string())]).empty_table(), root / "partials.parquet")
    identity = pa.schema([("checkpoint_index", pa.uint32()), ("checkpoint_id", pa.string())])
    for name in ("checkpoint_blocks", "checkpoint_guid_entries"):
        pq.write_table(identity.empty_table(), saved / (name + ".parquet"))
    return main, saved
