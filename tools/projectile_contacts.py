"""Reported projectile evidence from a main-stream vrfkit export.

build(export) retains wire-order commands, counter edits and replicated
movement. A sound request has its own location. Counter increments carry no
position. Forecasts, trail samples, indicators and quantized asset openings
stay on independent records. No geometric contact or audibility is inferred.
"""
from __future__ import annotations

from collections import defaultdict
from contextlib import closing
from dataclasses import dataclass
import math
from pathlib import Path
import re
import struct
from typing import NamedTuple

import pyarrow as pa
import pyarrow.compute as pc

from ability_classes import ABILITY_CLASSES
from ability_lineage import Lifetime, Position
import blind_cues
from check_checksum_types import compatible_checksum
import combat_damage
import combat_stream
import continuous_effects as fx
import continuous_values as values
from effect_casts import spawn_axis
from effect_links import actor_ref
from export_scan import character_asset
from inventory_slots import BUILDS, row_reference
from location_effects import rotation
from movement_effects import JANUS
import phase_clocks
from reload_evidence import MACHINE
import validate_ability_array_evidence as predictions
from validate_type_evidence import decode_exact, exported_value, rep_movement_location_scale
from wire_bits import (FIELDS, InputError, WireError, array_window, check_typed_column, exact_ref,
                       field_scope, iter_selected, read_parquet, require_field_keys, same_coordinates,
                       text_mask, valid_window)


def damage(directory: Path | str) -> combat_damage.History:
    """Read explicit damage causers independently of flight, stops and cues."""
    return combat_damage.build(directory)


PROJECTILES = frozenset(p for p, v in ABILITY_CLASSES.items() if v.actor_category == "projectile")
RECON = character_asset("Hunter/S0/Ability_Q/Projectile_Hunter_Q_RevealBolt")
SHOCK = character_asset("Hunter/S0/Ability_4/Projectile_Hunter_4_ExplosiveBolt")
PROTOTYPE = character_asset("Hunter/S0/Ability_4/AnimationUpdatePrototype/Projectile_Hunter_4_ExplosiveBolt_PrototypeBalance")
REVEAL = character_asset("Hunter/S0/Ability_Q/Ability_Hunter_Q_RevealBolt_Signature")
EXPLOSIVE = character_asset("Hunter/S0/Ability_4/Ability_Hunter_4_BoltExplosive")
BOLTS = {RECON: REVEAL, SHOCK: EXPLOSIVE, PROTOTYPE: EXPLOSIVE}
CURVES = frozenset(character_asset("Phoenix/S0/Ability_E/Production/Projectile_Phoenix_E_FlareCurve_Synced" + v)
                   for v in ("", "_Right"))
HOOK = character_asset("Cable/S0/Ability_X/Actor_FishingHook")
WARNING = character_asset("Cable/S0/Ability_X/GameObject_FishingHook_BouncingTrajectoryWarning")
MISSILE = character_asset("Cashew/S0/Ability_E/AIPawn_Cashew_E_SeekingTargetMissile")
SPRINTER = character_asset("Sprinter/S0/Ability_Q/Projectile_Sprinter_4_GroundStrike")
SPEED = "/Script/ShooterGame.FiniteSpeedMovementComponent"
PRECALC = "/Script/ShooterGame.PrecalculatedProjectileMovementComponent"
INDICATOR = "/Game/Abilities/GrenadeExplodeIndicator.GrenadeExplodeIndicator_C"
INDICATORS = {"GrenadeExplodeIndicator": "generic", "GrenadeExplodeIndicator_Bounce": "bounce",
              "GrenadeExplodeIndicator_Destroy": "destroy"}
TRIGGER = "MulticastTriggerExplodeIndicator"
EXPLODE = TRIGGER + ".IndicatorLocation"
MAXIMUM = "MulticastOnMaximumRangeReached"
STOP = "MulticastStopProjectile"
PATH = predictions.PATH[1]
WARNINGS = "Trajectory Warning Segments"
FORECAST = "Multicast Update Segment Data"
SEGMENTS = FORECAST + ".Trajectory Segment Data"
INITIALIZE = "Multicast Initialize Segment"
SELECT = "SelectBounceStateMachine"
SELECTIONS = {f"SelectBounce_{s}" for s in ("0", "1", "2", "0_Return", "Idle", "ClearSelection")}
ONE_SHOT = blind_cues.AT
HEAD = ONE_SHOT + ".EffectContainer"
REPLAY = blind_cues.REPLAY
ARGS = blind_cues.ARGS | {2: fx.BEFORE[2]}
AUDIO = "/Game/Abilities/FXC_GrenadeAudioComponent_Location"
FX = {
    "/Game/Characters/Hunter/S0/Ability_Q/FXC_Hunter_Q_SonarBoltRicochet": ("ricochet", (RECON,)),
    "/Game/Characters/Hunter/S0/Ability_Q/FXC_Hunter_Q_SonarBoltHit": ("hit", (RECON,)),
    "/Game/Characters/Hunter/S0/Ability_4/FXC_Hunter_4_MolotovBolt_Ricochet": ("ricochet", (SHOCK, PROTOTYPE)),
    "/Game/Characters/Hunter/S0/Ability_4/FXC_Hunter_4_MolotovBolt_Hit": ("hit", (SHOCK, PROTOTYPE)),
    "/Game/Characters/Sprinter/S0/Ability_Q/FXC_Sprinter_4_ProjectileBounce": ("bounce", (SPRINTER,)),
    "/Game/Characters/Sprinter/S0/Ability_Q/FXC_Sprinter_4_ProjectileLastBounce": ("last_bounce", (SPRINTER,)),
    "/Game/Characters/Cable/S0/Ability_X/FXC_FishingHook_Bounce": ("bounce", (HOOK,)),
}
BOUNCE = frozenset(("audio_bounce", "ricochet", "bounce", "last_bounce"))
AUDIO_BASE = "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_"

# This exact package and source-class pair fixes the role. A controller
# request is never a claim that audio played on a particular client.
AUDIO_EVENTS = {
    AUDIO_BASE + "Aggrobot_SFX/Aggrobot_C/C/Play_Aggrobot_AbilC_BubbleGrenade_Bounce":
        ("audio_bounce", (
            "Projectile_Aggrobot_C_ExplodeyPatch_C",
        )),
    AUDIO_BASE + "BountyHunter_SFX/E_Haunt/Play_BH_E_Haunt_Projectile_Bounce":
        ("audio_bounce", (
            "Projectile_E_BountyHunter_Divebomb_C",
        )),
    AUDIO_BASE + "BountyHunter_SFX/Q_TetherGrenade/Play_BH_Q_Seize_Projectile_Bounce":
        ("audio_bounce", (
            "Projectile_Q_BountyHunter_TetherGrenade_SphereExpansion_C",
        )),
    AUDIO_BASE + "Cable_SFX/AbilE/E/Play_Cable_AbilE_Bounce":
        ("audio_bounce", (
            "Projectile_CableJam_InAir_C",
        )),
    AUDIO_BASE + "Cable_SFX/C/Play_Cable_AbilCC_Bounce":
        ("audio_bounce", (
            "Projectile_Cable_4_NetToss_C",
            "Projectile_NetToss_C",
        )),
    AUDIO_BASE + "Cable_SFX/C/Play_Cable_AbilC_Land":
        ("land", (
            "Projectile_Cable_4_NetToss_C",
            "Projectile_NetToss_C",
            "Projectile_NetToss_Underhand_C",
        )),
    AUDIO_BASE + "Clay_SFX/Play_Wp_Grenade_Bounce_Cluster_Main":
        ("audio_bounce", (
            "Projectile_Clay_4_ProjectilePrimary_C",
            "Projectile_Clay_4_Projectile_Primary_C",
        )),
    AUDIO_BASE + "Clay_SFX/Play_Wp_Grenade_Bounce_Cluster_Submunition":
        ("audio_bounce", (
            "Projectile_Clay_4_ProjectileSecondary_C",
            "Projectile_Clay_4_Projectile_Secondary_C",
        )),
    AUDIO_BASE + "Grenadier_SFX/Abilities/C/Old/Play_Grenadier_AbilGrenade_Flash_Bounce":
        ("audio_bounce", (
            "Projectile_C_Grenadier_Flash_C",
            "Projectile_C_Grenadier_Flash_Underhand_C",
        )),
    AUDIO_BASE + "Grenadier_SFX/Abilities/C/Play_Grenadier_AbilC_Bounce":
        ("audio_bounce", (
            "Projectile_Grenadier_Q_SemtexBasic_C",
        )),
    AUDIO_BASE + "Gumshoe_SFX/Abilities/4/Play_gumshoe_abil4_bounce":
        ("audio_bounce", (
            "Projectile_Gumshoe_4_CageTrap_C",
            "Projectile_Gumshoe_Q_CageTrap_C",
        )),
    AUDIO_BASE + "Iris_SFX/C/Play_Iris_AbilC_Concuss_Bounce":
        ("audio_bounce", (
            "Projectile_Thumper_Concuss_C",
        )),
    AUDIO_BASE + "Iris_SFX/C/Play_Iris_AbilC_Concuss_Land":
        ("land", (
            "Projectile_Thumper_Concuss_C",
        )),
    AUDIO_BASE + "Iris_SFX/C/Play_Iris_AbilC_Heal_Bounce":
        ("audio_bounce", (
            "Projectile_Thumper_Heal_C",
        )),
    AUDIO_BASE + "Iris_SFX/C/Play_Iris_AbilC_Heal_Land":
        ("land", (
            "Projectile_Thumper_Heal_C",
        )),
    AUDIO_BASE + "Killjoy_SFX/Abilities/Swarm/Play_Killjoy_Abil_Nanoswarm_Projectile_Bounce":
        ("audio_bounce", (
            "Projectile_Killjoy_4_RemoteBees_MultiDetonate_C",
        )),
    AUDIO_BASE + "Killjoy_SFX/Abilities/Swarm/Play_Killjoy_Abil_Nanoswarm_Projectile_Land":
        ("land", (
            "Projectile_Killjoy_4_RemoteBees_MultiDetonate_C",
        )),
    AUDIO_BASE + "Nox_SFX/Nox_C_BarbedWire/C_Wire_Trap/Play_Nox_AbilC_Wire_Bounce":
        ("audio_bounce", (
            "Projectile_Nox_BarbedWire_C",
        )),
    AUDIO_BASE + "Pandemic_SFX/Q/Play_Abil_Pandemic_S0_Teargas_Grenade_Bounce":
        ("audio_bounce", (
            "Projectile_Pandemic_4_SmokeGrenade_C",
        )),
    AUDIO_BASE + "Pandemic_SFX/Q/Play_Pandemic_AbilQ_Bounce":
        ("audio_bounce", (
            "Projectile_Pandemic_Q_AcidGrenade_C",
        )),
    AUDIO_BASE + "Phoenix_SFX/4/Play_Phoenix_Abil4_Bounce":
        ("audio_bounce", (
            "Projectile_Phoenix_4_Molotov_Production_C",
        )),
    AUDIO_BASE + "Phoenix_SFX/E/Play_Phoenix_AbilE_FlashBounce":
        ("audio_bounce", (
            "Projectile_Phoenix_E_FlareCurve_Synced_C",
            "Projectile_Phoenix_E_FlareCurve_Synced_Right_C",
        )),
    AUDIO_BASE + "Sarge_SFX/CombatStim/Play_Sarge_StimBeacon_Projectile_Land":
        ("land", (
            "Projectile_Sarge_E_SpeedStim_C",
        )),
    AUDIO_BASE + "Sarge_SFX/Molotov/Play_Sarge_AbilQ_Projectile_Bounce":
        ("audio_bounce", (
            "Projectile_Sarge_Q_Molotov_Production_C",
        )),
    AUDIO_BASE + "Sarge_SFX/Molotov/Stop_Sarge_AbilQ_Projectile_Loop":
        ("loop_stop", (
            "Projectile_Sarge_Q_Molotov_Production_C",
        )),
    AUDIO_BASE + "Smonk_SFX/Q/Play_Smonk_AbilQ_Butterfly_Knife_Bounce":
        ("audio_bounce", (
            "Projectile_Smonk_DecayNade_C",
        )),
    AUDIO_BASE + "Smonk_SFX/Q/Play_Smonk_AbilQ_Butterfly_Knife_Stick":
        ("stick", (
            "Projectile_Smonk_DecayNade_C",
        )),
    AUDIO_BASE + "Sprinter_SFX/Abilities/Q/Play_Sprinter_AbilQ_ProjectileBounce":
        ("audio_bounce", (
            "Projectile_Sprinter_4_GroundStrike_C",
        )),
    AUDIO_BASE + "Thorne_SFX/4/Play_Thorne_Abil4_Bounce":
        ("audio_bounce", (
            "Projectile_Thorne_4_SlowFIeld_Production_C",
        )),
    AUDIO_BASE + "Thorne_SFX/4/Stop_Thorne_Abil4_Projectile_Loop":
        ("loop_stop", (
            "Projectile_Thorne_4_SlowFIeld_Production_C",
        )),
    "/Game/WwiseAudio/Events/SFX/NoShip/Test_AudioForDesigners/Play_Silence":
        ("silence", (
            "Projectile_E_Aggrobot_DiscTurret_PowerWave_C",
        )),
}

# Exact actor class pairs checked after mutual uniqueness at the quantized point.
PLACEMENT_CLASSES = {
    "Projectile_Aggrobot_C_ExplodeyPatch_C": "Patch_Aggrobot_C_ExplodeyPatch_C",
    "Projectile_Breach_4_FusionBlast_C": "GameObject_Breach_4_FusionBlast_C",
    "Projectile_Cashew_Q_ShellShockGrenade_Bounce_C": "GameObject_Cashew_Q_ShellShockGrenade_C",
    "Projectile_Cashew_Q_ShellShockGrenade_C": "GameObject_Cashew_Q_ShellShockGrenade_C",
    "Projectile_Clay_Q_Satchel_Arming_C": "GameObject_Clay_Q_Explosion_C",
    "Projectile_Gumshoe_4_CageTrap_C": "Zone_Gumshoe_4_Cage_C",
    "Projectile_Gumshoe_Q_CageTrap_C": "GameObject_Gumshoe_Q_CageTrap_C",
    "Projectile_Hunter_4_ExplosiveBolt_C": "GameObject_Hunter_4_ExplosiveBolt_Explosion_C",
    "Projectile_Hunter_4_ExplosiveBolt_PrototypeBalance_C": "GameObject_Hunter_4_ExplosiveBolt_Explosion_PrototypeBalance_C",
    "Projectile_Hunter_Q_RevealBolt_C": "GameObject_Hunter_Q_SonarBolt_C",
    "Projectile_Mage_4_SplashGrenade_C": "GameObject_Mage_4_SplashGrenade_C",
    "Projectile_NetToss_C": "Patch_NetToss_C",
    "Projectile_Nox_BarbedWire_C": "GameObject_Nox_BarbedWire_C",
    "Projectile_Pandemic_Q_AcidGrenade_C": "Patch_Pandemic_AcidMolotov_NewMolotov_C",
    "Projectile_Paprika_E_RedirectPull_C": "GameObject_Paprika_E_RedirectPullArea_C",
    "Projectile_Paprika_X_FullBendPop_C": "GameObject_Paprika_X_LevitateZone_C",
    "Projectile_Phoenix_4_Molotov_Production_C": "Patch_Phoenix_MolotovFire_C",
    "Projectile_Pine_Q_TrapGrenadeUnderhand_C": "GameObject_Pine_Q_SeizeTrap_C",
    "Projectile_Pine_Q_TrapGrenade_C": "GameObject_Pine_Q_SeizeTrap_C",
    "Projectile_Q_BountyHunter_TetherGrenade_SphereExpansion_C": "GameObject_Q_BountyHunter_Tether_SphereExpansion_C",
    "Projectile_Sarge_E_SpeedStim_C": "GameObject_Sarge_E_SpeedStim_C",
    "Projectile_Sarge_Q_Molotov_Production_C": "Patch_Sarge_Q_Molotov_Production_C",
    "Projectile_Terra_C_TimeSlowGrenade_C": "GameObject_Terra_C_TimeSlowGrenade_Explosion_C",
    "Projectile_Thorne_4_SlowFIeld_Production_C": "Patch_Thorne_4_SlowField_Production_C",
    "Projectile_Thumper_Concuss_C": "GameObject_Thumper_Concuss_C",
    "Projectile_Thumper_Heal_C": "GameObject_Thumper_Heal_C",
    "Projectile_Wushu_4_Smoke_C": "GameObject_Wushu_4_SmokeZone_C",
}


Vector = tuple[float, float, float]


class Refusal(NamedTuple):
    at: Position
    role: str
    reason: str
    projectile: int | None = None


class Collision(NamedTuple):
    at: Position
    count: int
    previous: int | None
    # Only a first write can have a candidate zero baseline for diagnostics.
    initial: bool

    @property
    def delta(self):
        return None if self.previous is None or self.count < self.previous else self.count - self.previous


class Motion(NamedTuple):
    at: Position
    location: Vector
    velocity: Vector

    @property
    def moving(self):
        return any(self.velocity)


class Trail(NamedTuple):
    at: Position
    location: Vector


class Indicator(NamedTuple):
    at: Position
    role: str
    location: Vector


class Stop(NamedTuple):
    at: Position
    handle: int


class Prediction(NamedTuple):
    """NetworkedProjectilePath predicts a flight, even if a trajectory turns."""
    at: Position
    points: tuple[predictions.PathPoint, ...]
    # An older export can carry the parent alone. Malformed children do
    # not invalidate a separately verified raw prediction.
    children: str


class Segment(NamedTuple):
    location: Vector
    end: Vector
    forward: Vector
    start_distance: float
    end_distance: float
    last: bool
    bounce: bool
    teleport: bool


class Forecast(NamedTuple):
    at: Position
    segments: tuple[Segment, ...]
    references: Position | None
    # A corroborating warning must be the specific referenced actor.
    warnings: tuple[Position | None, ...]


class Cue(NamedTuple):
    first: Position
    last: Position
    projectile: Lifetime
    status: str
    role: str
    package: str
    sound: str | None
    intensity: float | None
    location: Vector
    rotation: Vector
    start_movement_time: float

    @property
    def live(self):
        return self.status == "live"

    @property
    def bounce(self):
        return self.role in BOUNCE


@dataclass(frozen=True, slots=True)
class CounterGroup:
    """One projectile and replay millisecond. No per-cue time interpolation."""
    actor: int
    time_ms: int
    counters: tuple[Collision, ...]
    cues: tuple[Cue, ...]
    movement: tuple[Motion, ...]
    stops: tuple[Stop, ...]
    later_moving: Motion | None
    contested: bool

    @property
    def unit(self):
        """One direct cue with a directly measured unit step in a later packet."""
        return self._unique() and self.counters[0].delta == 1

    @property
    def unit_from_zero(self):
        """Panel diagnostic accepting a first observed one on a clean lifetime."""
        return self._unique() and (self.counters[0].delta == 1 or
                                   self.counters[0].initial and self.counters[0].count == 1)

    def _unique(self):
        return (not self.contested and len(self.cues) == len(self.counters) == 1
                and _before_packet(self.cues[0].last, self.counters[0].at))


class Selection(NamedTuple):
    at: Position
    state: str | None

    @property
    def selected(self):
        return {"SelectBounce_0": 0, "SelectBounce_0_Return": 0,
                "SelectBounce_1": 1, "SelectBounce_2": 2}.get(self.state)


class Ricochet(NamedTuple):
    cue: Cue
    indicator: Indicator
    trail: Trail
    counter: Collision
    movement: Motion


class Terminal(NamedTuple):
    hit: Cue
    indicator: Indicator
    destroy: Indicator


@dataclass(frozen=True, slots=True)
class Bolt:
    """One checked owner and stop. The launch choice is independent evidence."""
    projectile: Lifetime
    owner: Lifetime
    owner_write: Position
    selection: Selection | None
    launch: Trail
    ricochets: tuple[Ricochet, ...]
    stop: Stop
    destroy: Indicator
    terminal: Terminal | None
    maximum_range: Position | None

    @property
    def selected_matches(self):
        n = self.selection and self.selection.selected
        return None if n is None else n == len(self.ricochets)


class PartialBolt(NamedTuple):
    """Independently checked subsequences. No complete bounce count is implied."""
    projectile: Lifetime
    reason: str
    stop: Stop | None
    ricochets: tuple[Ricochet, ...]
    terminal: Terminal | None


class Placement(NamedTuple):
    """A mutually unique quantized point comparison, independent of Owner."""
    projectile: Lifetime
    reported: Cue | Indicator
    stop: Stop
    destination: Lifetime
    spawn: Vector
    instigator: int
    source_write: Position
    destination_write: Position
    direct_owner: bool
    shared_owner: bool


@dataclass(frozen=True, slots=True)
class History:
    projectiles: tuple[Lifetime, ...]
    collisions: tuple[Collision, ...]
    movement: tuple[Motion, ...]
    stops: tuple[Stop, ...]
    maximum_range: tuple[Position, ...]
    indicators: tuple[Indicator, ...]
    trails: tuple[Trail, ...]
    paths: tuple[Prediction, ...]
    forecasts: tuple[Forecast, ...]
    cues: tuple[Cue, ...]
    groups: tuple[CounterGroup, ...]
    selections: tuple[Selection, ...]
    bolts: tuple[Bolt, ...]
    partial_bolts: tuple[PartialBolt, ...]
    placements: tuple[Placement, ...]
    refused: tuple[Refusal, ...]

    def for_projectile(self, actor: int):
        return (g for g in self.groups if g.actor == actor)

    def cues_for(self, actor: int, *, live_only=False):
        return (c for c in self.cues if c.projectile.actor == actor and (not live_only or c.live))

    def live_bounces(self):
        return (c for c in self.cues if c.live and c.bounce)

    def continued(self, *, assume_initial_zero=False):
        return (g for g in self.groups if g.later_moving and
                (g.unit_from_zero if assume_initial_zero else g.unit))

    def bolt(self, actor: int):
        return next((v for v in self.bolts if v.projectile.actor == actor), None)

    def ricochets(self):
        return (r for b in self.bolts for r in b.ricochets)


def _before(a, b):
    return a.row < b.row and a.time_ms <= b.time_ms and a.packet_id <= b.packet_id


def _before_packet(a, b):
    return _before(a, b) and a.packet_id < b.packet_id


def _same(a, b):
    return struct.pack("<ddd", *a) == struct.pack("<ddd", *b)


def _owner(r, row, label=None):
    actor, obj = row["actor_net_guid"], row["object_net_guid"]
    if not actor or actor & 1 or not r.actors.on_channel(row):
        raise WireError("actor")
    if label is None:
        if obj is not None:
            raise WireError("actor_receiver")
    elif (not obj or obj & 1 or obj == actor or r.registry.get(obj) != (label, actor)):
        raise WireError("component")


def _source(row):
    if not field_scope(row, None) or not same_coordinates(row, row):
        raise WireError("scope")


def _field(r, row, group, h, name, crc, column):
    _source(row)
    if ((row["group_path"], row["handle"], row["field_name"], row["compatible_checksum"]) != (group, h, name, crc)
            or r.declared.get(group, {}).get(h) != (name, crc)):
        raise WireError("property")
    check_typed_column(row, column, "projection")


def _function(r, row, base, h, name, crc):
    _source(row)
    g = base + fx.SUFFIX
    if (row["group_path"] != g or row["handle"] != h or r.declared.get(g, {}).get(h) != (name, crc)):
        raise WireError("function")


def _empty(row):
    if (row["raw_bits"] not in (None, b"") or row["bit_count"] != 0 or row["compatible_checksum"] is not None):
        raise WireError("command_bits")
    check_typed_column(row, None, "projection")


def _package(registry, ref, *, asset):
    name, parent = registry.get(ref, (None, None))
    package, outer = registry.get(parent, (None, None))
    if (not ref & 1 or not parent or not parent & 1 or outer is not None or not package
            or not package.startswith("/Game/") or package.rsplit("/", 1)[1] + ("_C" if asset else "") != name):
        raise WireError("package")
    return package


def _tagged(r, row, kind, keys):
    pairs = values.pairs(kind, row["raw_bits"], row["bit_count"], row["value_str"],
                         head=values.PAIR[kind], limit=len(keys))
    tags = r.declared.get(fx.TAGS, {})
    if tuple(tags.get(index) for index, _ in pairs) != tuple((s, 0) for s in keys):
        raise WireError("tag_order")
    return tuple(value for _, value in pairs)


def _context(row):
    # A malformed competing command can still identify the same projectile.
    try:
        pairs = values.pairs("ObjectValues", row["raw_bits"], row["bit_count"], None, head=11, limit=2)
    except InputError:
        return None
    return pairs[-1][1]


def _cue(r, rows, package):
    i, first = rows[0]
    _function(r, first, REPLAY, 1, ONE_SHOT, 4190414042)
    _owner(r, first, "ReplayEffect")
    controller = phase_clocks.JANUS if r.build in JANUS else phase_clocks.REPLAY
    if r.actors.on_channel(first)["class_path"] != controller:
        raise WireError("controller")
    sig = fx.signature(ONE_SHOT, ARGS, r.declared.get(REPLAY + ":" + ONE_SHOT, {}))
    m = fx.command_parameters(rows, sig, {k for k, _ in blind_cues.ARGS.values()})
    for _, row in rows:
        if row["group_path"] != first["group_path"] or not field_scope(row, None):
            raise WireError("cue_scope")
    if fx.container(r.registry, m["EffectContainer"])["container_package"] != package:
        raise WireError("asset")
    start = values.scalar(m["StartMovementTime"], "<f", "value_f64")
    if (row_reference(m["WaitOnReplicationActor"]) != 0 or start <= 0
            or values.small(m["AllianceFilter"], 3, "value_i64") != 3):
        raise WireError("cue_argument")
    intensity = sound = None
    if package == AUDIO:
        event, ref = _tagged(r, m["ObjectValues"], "ObjectValues", ("FXC.StartEvent", "FXC.EffectContext"))
        sound = _package(r.registry, event, asset=False)
        if sound not in AUDIO_EVENTS:
            raise WireError("event")
        role, sources = AUDIO_EVENTS[sound]
        if "FloatValues" in m:
            intensity, = _tagged(r, m["FloatValues"], "FloatValues", ("FXC.Intensity",))
        if role == "audio_bounce" and intensity is None:
            raise WireError("missing_intensity")
    else:
        if "FloatValues" in m or package not in FX:
            raise WireError("cue_shape")
        ref, = _tagged(r, m["ObjectValues"], "ObjectValues", ("FXC.EffectContext",))
        role, sources = FX[package]
    op = r.actors.opens.get(ref)
    if not op or ref in r.actors.conflicts or not ref or ref & 1 or op["class_path"] not in PROJECTILES:
        raise WireError("projectile")
    projectile = Lifetime.read(r.actors, ref)
    if (projectile.path.rsplit(".", 1)[1] if sound else projectile.path) not in sources:
        raise WireError("cue_pair")
    if r.actors.at(ref, first):
        status = "live"
    elif projectile.start_ms == first["time_ms"] and projectile.packet_id > first["packet_id"]:
        status = "later"
    else:
        raise WireError("cue_lifetime")
    return Cue(Position.read(i, first), Position.read(*rows[-1]), projectile, status, role, package, sound,
               intensity, values.transform(m["248"]), rotation(m["249"]), start)


def _counter(r, row, path):
    group = PRECALC if path in CURVES else SPEED
    _owner(r, row, group.rsplit(".", 1)[1].removesuffix("Component"))
    _field(r, row, group, 7, "NumCollisions", 4158096383, "value_i64")
    return values.scalar(row, "<I", "value_i64")


def _motion(r, row, path, at):
    _owner(r, row)
    _field(r, row, path, 10, "ReplicatedMovement", 2749104612, "value_str")
    if path == HOOK:
        raise WireError("unmeasured_movement")
    kind, scale = ("RepMovementShort", 100) if path == MISSILE else ("RepMovementByte", 1)
    try:
        decoded = decode_exact(row["raw_bits"], row["bit_count"], kind)
    except ValueError as exc:
        raise WireError("movement_bits") from exc
    projected = exported_value(row, kind)
    if rep_movement_location_scale(decoded, projected, scales=(scale,)) is None:
        raise WireError("movement_projection")
    return Motion(at, projected["location"], decoded["linear_velocity"])


def _stop_slot(path):
    name = path.rsplit(".", 1)[1]
    if name in ("Projectile_Vampire_4_NearsightAoE_C", "Projectile_Clay_Q_Satchel_Arming_C",
                "Projectile_Wraith_4_Smoke_C", "Projectile_Killjoy_4_RemoteBees_MultiDetonate_C"):
        return 4
    if name == "Projectile_E_BountyHunter_Divebomb_C":
        return 5
    if name in ("Projectile_Paprika_E_RedirectPull_C", "Projectile_Paprika_Q_RedirectFlash_C"):
        return 8
    if name in ("Projectile_Paprika_Q_RedirectFlash_Underhand_C", "Projectile_Paprika_E_RedirectPull_Underhand_C"):
        return 9
    return 3


def _indicator(r, row, at, path):
    _function(r, row, INDICATOR, 0, TRIGGER, 370073493)
    name = r.registry.get(at.component, (None,))[0]
    if name not in INDICATORS or (INDICATORS[name] == "generic") == (path in BOLTS):
        raise WireError("indicator_role")
    _owner(r, row, name)
    param = "IndicatorLocation", 2537364069
    if (r.declared.get(INDICATOR + ":" + TRIGGER, {}).get(0) != param or row["compatible_checksum"] != param[1]):
        raise WireError("indicator_arg")
    check_typed_column(row, "value_str", "projection")
    return Indicator(at, INDICATORS[name], values.transform(row))


def _selection(r, row, at):
    _field(r, row, MACHINE, 2, "CurrentState", 4056670932, "value_i64")
    _owner(r, row, SELECT)
    ref = row_reference(row)
    if not ref:
        return Selection(at, None)
    name, outer = r.registry.get(ref, (None, None))
    if ref & 1 or name not in SELECTIONS or outer != at.actor:
        raise WireError("selector")
    return Selection(at, name)


def _children(row, i, children, points):
    if not children:
        return "absent"
    if len(children) != len(points) * 3:
        return "invalid"
    for j, (ordinal, child) in enumerate(children):
        slot, member = divmod(j, 3)
        key = ("ElapsedSeconds", "Location", "Velocity")[member]
        if (ordinal + len(children) != i + j or child["field_name"] != f"{PATH}[{slot}].{key}"
                or child["group_path"] != row["group_path"] or child["compatible_checksum"] is not None
                or not same_coordinates(child, row) or not field_scope(child, None)):
            return "invalid"
        try:
            check_typed_column(child, "value_str" if member else "value_f64", "projection")
            if member:
                if not _same(values.transform(child), points[slot][member]):
                    return "invalid"
            elif struct.pack("<f", values.scalar(child, "<f", "value_f64")) != struct.pack("<f", points[slot][0]):
                return "invalid"
        except InputError:
            return "invalid"
    return "verified"


def _path(r, row, at, path, children):
    _function(r, row, PRECALC, 0, "MulticastSetPath", 2336552129)
    _owner(r, row, "PrecalculatedProjectileMovement")
    check_typed_column(row, None, "projection")
    _, group, wanted = predictions.DECLARATIONS[PATH]
    labels = r.declared.get(group, {})
    if path not in CURVES or any(labels.get(h) != v for h, v in wanted.items()):
        raise WireError("path_declaration")
    try:
        points = predictions.projectile_path(row)
    except ValueError as exc:
        raise WireError("prediction") from exc
    return Prediction(at, points, _children(row, at.row, children, points))

# The two declarations repeat the same eight values under different
# parents. Require each complete set independently before comparing bits.
_SEGMENT = (
    ("SegmentLocation_5_", 1230477944, 3178899001),
    ("SegmentEndLocation_27_", 1160510622, 2723240189),
    ("SegmentForwardVector_6_", 1081463839, 1546231785),
    ("SegmentStartDistance_9_", 3992055908, 1646263625),
    ("SegmentEndDistance_11_", 651812150, 582867684),
    ("IsLastSegment_20_", 545781236, 3958492006),
    ("IsBounce_22_", 3596329075, 1477280378),
    ("IsTeleport_24_", 658221329, 3025633174),
)


def _segment_name(declared, item, warning):
    prefix, nested, direct = _SEGMENT[item]
    label, crc = declared.get(item if warning else item + 1, (None, None))
    kind = "FVector" if item < 3 else "float" if item < 5 else "bool"
    parent = 443358081 if warning else 1119986117
    if (not label or not re.fullmatch(prefix + r"[A-F0-9]{32}", label)
            or crc != (direct if warning else nested) or compatible_checksum(label, kind, parent=parent) != crc):
        raise WireError("segment_declaration")
    return label, crc


def _segment(parts):
    result = []
    if len(parts) != 8:
        raise WireError("segment_members")
    for i, (width, raw) in enumerate(parts):
        if i < 3:
            result.append(values.vector(raw, width))
        elif i < 5:
            if not valid_window(raw, width, 32):
                raise WireError("segment_float_width")
            value, = struct.unpack("<f", raw)
            if not math.isfinite(value):
                raise WireError("segment_float")
            result.append(value)
        elif not valid_window(raw, width, 1) or raw[0] > 1:
            raise WireError("segment_bit")
        else:
            result.append(bool(raw[0]))
    return Segment(*result)


def _warnings(r, row):
    _owner(r, row)
    _field(r, row, HOOK, 16, WARNINGS, 2680460988, None)
    if r.declared[HOOK].get(17) != (WARNINGS, 726413001):
        raise WireError("warnings_declaration")
    (size, edits, leaves), extra = array_window(row["raw_bits"], row["bit_count"], {17}, canonical=True)
    if extra or not size or len(leaves) != size or edits != size:
        raise WireError("warning_size")
    result = []
    for i, (index, _, width, raw) in enumerate(leaves):
        ref = exact_ref(raw, width)
        if index != i or not ref or ref & 1 or ref in result:
            raise WireError("warning_reference")
        result.append(ref)
    return tuple(result)


def _forecast(r, row):
    _function(r, row, HOOK, 2, FORECAST, 1352128170)
    _owner(r, row)
    check_typed_column(row, None, "projection")
    declared = r.declared.get(HOOK + ":" + FORECAST, {})
    if row["compatible_checksum"] != 2444458738 or declared.get(0) != ("Trajectory Segment Data", 2444458738):
        raise WireError("forecast_declaration")
    for i in range(8):
        _segment_name(declared, i, False)
    (size, edits, leaves), extra = array_window(row["raw_bits"], row["bit_count"], set(range(1, 9)), canonical=True)
    if not size or size != edits or len(leaves) != 8 * size or extra:
        raise WireError("forecast_size")
    parts = [[] for _ in range(size)]
    for i, (index, h, width, raw) in enumerate(leaves):
        if index != i // 8 or h != i % 8 + 1:
            raise WireError("forecast_index")
        parts[index].append((width, raw))
    return tuple((_segment(p), p) for p in parts)


def _warning(r, rows):
    i, first = rows[0]
    if len(rows) != 8:
        raise WireError("warning_size")
    _owner(r, first)
    _function(r, first, WARNING, 0, INITIALIZE, 4102054705)
    declared = r.declared.get(WARNING + ":" + INITIALIZE, {})
    parts = []
    for j, (ordinal, row) in enumerate(rows):
        label, crc = _segment_name(declared, j, True)
        if (ordinal != i + j or not same_coordinates(row, first) or not field_scope(row, None)
                or row["field_name"] != INITIALIZE + "." + label or row["compatible_checksum"] != crc):
            raise WireError("warning_member")
        check_typed_column(row, None, "projection")
        parts.append((row["bit_count"], row["raw_bits"]))
    _segment(parts)
    return parts


def _forecasts(reader):
    for at, parts in reader.forecasts:
        candidates = reader.warning_actors[at.actor, at.time_ms]
        ref = None
        confirmed = [None] * len(parts)
        if len(candidates) == 1:
            start, actors = candidates[0]
            if _before(start, at) and len(actors) == len(parts):
                ref = start
                for index, actor in enumerate(actors):
                    matches = reader.warnings[actor, at.time_ms]
                    live = reader.roster.actors.at(actor, at.clock())
                    if (len(matches) == 1 and live and live["class_path"] == WARNING
                            and matches[0][1] == parts[index][1]):
                        confirmed[index] = matches[0][0]
        yield Forecast(at, tuple(entry for entry, _ in parts), ref, tuple(confirmed))


def _selector(r):
    # Only exact candidate classes need source, state or movement writes.
    active = pa.array([k for k, op in r.actors.opens.items() if op["class_path"] in ABILITY_CLASSES], pa.uint32())
    rows = pa.array(["Instigator", "Owner", "CurrentState", "NumCollisions", "TrailPosition", MAXIMUM,
                     STOP, EXPLODE, FORECAST, SEGMENTS, WARNINGS, "ReplicatedMovement"])
    direct = pa.array([k for k, op in r.actors.opens.items()
                       if op["class_path"] in PROJECTILES or op["class_path"] == WARNING], pa.uint32())
    sources = pa.array(["Instigator", "Owner", "CurrentState"])

    def select(b):
        actor = b["actor_net_guid"]
        matches = pc.and_kleene(pc.is_in(actor, active), text_mask(b, "field_name", pc.is_in, sources))
        own = text_mask(b, "field_name", pc.is_in, rows)
        for prefix in (PATH, INITIALIZE + "."):
            own = pc.or_kleene(own, text_mask(b, "field_name", pc.starts_with, prefix))
        own = pc.and_kleene(own, pc.is_in(actor, direct))
        commands = text_mask(b, "field_name", pc.starts_with, ONE_SHOT + ".")
        return pc.or_kleene(commands, pc.or_kleene(own, matches))
    return select


def _stream(rows):
    # Split on function, physical gaps and repeated heads. A parent follows
    # its expanded leaves. Keep unfiltered ordinals for every comparison.
    batch = []
    name, last = None, None
    for ordinal, row in rows:
        require_field_keys(ordinal, row)
        n = row["field_name"] or ""
        if n.startswith(ONE_SHOT + "."):
            fn, head = ONE_SHOT, n == HEAD
        elif n.startswith(INITIALIZE + "."):
            fn, head = INITIALIZE, n.startswith(INITIALIZE + ".SegmentLocation_")
        elif n.startswith(PATH):
            fn, head = PATH, False
        else:
            fn, head = n, True
        if batch and (ordinal != last + 1 or head or fn != name):
            yield name, batch
            batch = []
        batch.append((ordinal, row))
        name, last = fn, ordinal
        if n == PATH:
            yield name, batch
            batch = []
    if batch:
        yield name, batch


class _Reader:
    def __init__(self, roster):
        self.roster = roster
        self.projectiles = {i: Lifetime.read(roster.actors, i) for i, op in roster.actors.opens.items()
                            if op["class_path"] in PROJECTILES and i not in roster.actors.conflicts and i and not i & 1}
        self.counters, self.movement, self.stops, self.maximum = [], [], [], []
        self.trails, self.indicators, self.paths, self.forecasts = [], [], [], []
        self.cues, self.refused, self.selections = [], [], []
        self.warnings, self.warning_actors = defaultdict(list), defaultdict(list)
        self.owners, self.instigators, self.states = defaultdict(list), defaultdict(list), defaultdict(list)
        self.clock, self.prev = {}, {}

    def observe(self, name, rows):
        r = self.roster
        i, row = rows[-1 if name == PATH else 0]
        at = Position.read(i, row)
        path = r.actors.opens.get(at.actor, {}).get("class_path")
        if name == ONE_SHOT:
            self._call(at, rows)
            return
        if name == "CurrentState" and (path not in BOLTS.values() or
                                       r.registry.get(at.component, (None,))[0] != SELECT):
            return
        try:
            if ((name not in ("Instigator", "Owner", "CurrentState", INITIALIZE)
                 and at.actor not in self.projectiles) or not r.actors.on_channel(row)):
                raise WireError("lifetime")
            if at.actor in self.clock and not _before(self.clock[at.actor], at):
                raise WireError("order")
            self.clock[at.actor] = at
            if name in ("Owner", "Instigator"):
                _source(row)
                if row["group_path"] != path:
                    raise WireError("source_declaration")
                self._sources(name, at, actor_ref(row, r.declared))
            elif name == "CurrentState":
                s = _selection(r, row, at)
                self.selections.append(s)
                self.states[at.actor].append((at, s))
            elif name == "NumCollisions":
                count = _counter(r, row, path)
                previous = self.prev.get(at.actor)
                previous_count = previous.count if previous and previous.at.component == at.component else None
                self.prev[at.actor] = Collision(at, count, previous_count, at.actor not in self.prev)
                self.counters.append(self.prev[at.actor])
            elif name == "ReplicatedMovement":
                self.movement.append(_motion(r, row, path, at))
            elif name == "TrailPosition":
                h = 14 if r.build.startswith(fx.PREFIX + "11.") else 15
                if path not in BOLTS:
                    raise WireError("trail_actor")
                _owner(r, row)
                _field(r, row, path, h, name, 3110715024, "value_str")
                self.trails.append(Trail(at, values.transform(row)))
            elif name == STOP:
                _function(r, row, path, _stop_slot(path), STOP, 3372807587)
                _owner(r, row)
                _empty(row)
                self.stops.append(Stop(at, row["handle"]))
            elif name == EXPLODE:
                self.indicators.append(_indicator(r, row, at, path))
            elif name == MAXIMUM:
                _function(r, row, SPEED, 0, MAXIMUM, 2432062835)
                _owner(r, row, "FiniteSpeedMovement")
                _empty(row)
                self.maximum.append(at)
            elif name == PATH:
                prediction = _path(r, row, at, path, rows[:-1])
                self.paths.append(prediction)
                if prediction.children == "invalid":
                    self.refused.append(Refusal(at, "path_children", "expansion", at.actor))
            elif name == WARNINGS and path == HOOK:
                self.warning_actors[at.actor, at.time_ms].append((at, _warnings(r, row)))
            elif name == SEGMENTS and path == HOOK:
                self.forecasts.append((at, _forecast(r, row)))
            elif name == INITIALIZE and path == WARNING:
                self.warnings[at.actor, at.time_ms].append((at, _warning(r, rows)))
            else:
                raise WireError("route")
        except InputError as e:
            self.refused.append(Refusal(at, name, str(e), at.actor if at.actor in self.projectiles else None))
            if name == "NumCollisions":
                self.prev[at.actor] = None
            elif name in ("Owner", "Instigator"):
                self._sources(name, at, None)
            elif name == "CurrentState":
                self.states[at.actor].append((at, None))

    def _sources(self, name, at, value):
        table = self.owners if name == "Owner" else self.instigators
        table[at.actor].append((at, value))

    def _call(self, at, rows):
        r = self.roster
        first = rows[0][1]
        try:
            if first["field_name"] != HEAD:
                raise WireError("cue_head")
            package = _package(r.registry, row_reference(first), asset=True)
            if package == AUDIO or package in FX:
                self.cues.append(_cue(r, rows, package))
        except InputError as e:
            rivals = {_context(v) for _, v in rows if v["field_name"] == ONE_SHOT + ".ObjectValues"}
            for source in sorted((v for v in rivals if v in self.projectiles)):
                self.refused.append(Refusal(at, ONE_SHOT, str(e), source))
            if not rivals.intersection(self.projectiles):
                self.refused.append(Refusal(at, ONE_SHOT, str(e)))


def _index(entries):
    data = defaultdict(list)
    for item in entries:
        data[item.at.actor].append(item)
    return data


def _groups(reader):
    table = defaultdict(lambda: ([], [], [], []))
    stops = _index(reader.stops)
    motion = _index(reader.movement)
    for item in reader.counters:
        table[item.at.actor, item.at.time_ms][0].append(item)
    for cue in reader.cues:
        if cue.bounce and cue.live:
            table[cue.projectile.actor, cue.first.time_ms][1].append(cue)
    for slot, entries in ((2, reader.movement), (3, reader.stops)):
        for event in entries:
            key = event.at.actor, event.at.time_ms
            if key in table:
                table[key][slot].append(event)
    disputed = {(r.projectile, r.at.time_ms) for r in reader.refused if r.role in (ONE_SHOT, "NumCollisions")}
    no_motion = {e.projectile for e in reader.refused if e.role in (STOP, "ReplicatedMovement")}
    result = []
    for (actor, t), (counts, cues, moves, ends) in table.items():
        stop = stops[actor][0].at if stops[actor] else None
        after = max([c.at.packet_id for c in counts] + [c.last.packet_id for c in cues])
        later = None
        if actor not in no_motion:
            later = next((m for m in motion[actor] if m.moving and m.at.time_ms > t and m.at.packet_id > after
                          and (not stop or m.at.time_ms < stop.time_ms and _before_packet(m.at, stop))), None)
        entry = CounterGroup(actor, t, tuple(counts), tuple(cues), tuple(moves), tuple(ends),
                             later, (actor, t) in disputed)
        first = min([c.at.row for c in counts] + [c.first.row for c in cues])
        result.append((first, entry))
    return tuple(e for _, e in sorted(result, key=lambda v: v[0]))


def _sole(entries, reason):
    if len(entries) != 1:
        raise WireError(reason)
    return entries[0]


class _Bolts:
    def __init__(self, reader):
        self.reader = reader
        self.partial = []
        self.indicators, self.trails, self.stops = map(_index, (reader.indicators, reader.trails, reader.stops))
        self.counts, self.movement = map(_index, (reader.counters, reader.movement))
        self.cues, self.maximum = defaultdict(list), defaultdict(list)
        for c in reader.cues:
            self.cues[c.projectile.actor].append(c)
        for at in reader.maximum:
            self.maximum[at.actor].append(at)
        self.invalid = {e.projectile for e in reader.refused
                        if e.role in (STOP, EXPLODE, MAXIMUM, "NumCollisions", "TrailPosition", ONE_SHOT)}

    def _ricochet(self, actor, ind):
        t = ind.at.time_ms
        cue = _sole([c for c in self.cues[actor] if c.live and c.role == "ricochet"
                     and t == c.last.time_ms and _before_packet(c.last, ind.at)], "ricochet")
        trail = _sole([v for v in self.trails[actor][1:] if t == v.at.time_ms and _before_packet(ind.at, v.at)
                       and _same(cue.location, v.location)], "trail_match")
        step = _sole([v for v in self.counts[actor] if t == v.at.time_ms and _before_packet(ind.at, v.at)], "counter")
        motion = _sole([m for m in self.movement[actor] if t == m.at.time_ms], "movement")
        return Ricochet(cue, ind, trail, step, motion)

    def _terminal(self, actor, stop, destroy, post):
        hit = _sole([c for c in self.cues[actor] if c.role == "hit"], "hit")
        end = _sole(post, "terminal")
        if (not hit.live or self.maximum[actor] or hit.last.time_ms != stop.at.time_ms
                or not _before_packet(hit.last, stop.at) or not _before_packet(end.at, destroy.at)
                or not _same(end.location, destroy.location)):
            raise WireError("terminal_chain")
        return Terminal(hit, end, destroy)

    def read(self, projectile):
        actor = projectile.actor
        if actor in self.invalid:
            raise WireError("broken_source")
        owner_at, owner = _sole(self.reader.owners[actor], "owner_count")
        registry = self.reader.roster.actors
        sender = owner and registry.at(owner, owner_at.clock())
        if not sender or sender["class_path"] != BOLTS[projectile.path]:
            raise WireError("owner")
        selection = next((s for p, s in reversed(self.reader.states[owner]) if _before(p, owner_at)), None)
        stop = _sole(self.stops[actor], "stop")
        if not _before(owner_at, stop.at):
            raise WireError("stop_order")
        indicators = self.indicators[actor]
        destroy = _sole([v for v in indicators if v.role == "destroy"], "destroy")
        if destroy.at.time_ms != projectile.end_ms or not _before_packet(stop.at, destroy.at):
            raise WireError("destroy_close")
        pre, post = [], []
        for v in indicators:
            if v.role != "bounce":
                continue
            if _before_packet(v.at, stop.at):
                pre.append(v)
            elif _before_packet(stop.at, v.at) and stop.at.time_ms == v.at.time_ms:
                post.append(v)
            else:
                raise WireError("stop_split")
        trails = self.trails[actor]
        if not trails or trails[0].at.time_ms != projectile.start_ms:
            raise WireError("launch")
        if len(trails) != 1 + len(pre):
            raise WireError("trail_count")
        cues = self.cues[actor]
        if any(not c.live or c.role not in ("hit", "ricochet") for c in cues):
            raise WireError("cue_scope")
        counts = self.counts[actor]
        ricochets = []
        for i, ind in enumerate(pre):
            item = self._ricochet(actor, ind)
            if item.trail != trails[i + 1]:
                raise WireError("trail_order")
            ricochets.append(item)
        if sum(c.role == "ricochet" for c in cues) != len(pre):
            raise WireError("ricochet_count")
        terminal = maximum = None
        hits = [c for c in cues if c.role == "hit"]
        if not post and not hits:
            maximum = _sole(self.maximum[actor], "missing_terminal")
            if not _before_packet(stop.at, maximum) or not _before_packet(maximum, destroy.at):
                raise WireError("maximum")
        else:
            terminal = self._terminal(actor, stop, destroy, post)
        expected = len(pre) + int(projectile.path == RECON and bool(terminal))
        if ((counts[-1].count if counts else 0) != expected
                or any(not c.delta for c in counts[1:]) or counts and not counts[0].count):
            raise WireError("counter_total")
        return Bolt(projectile, Lifetime.read(registry, owner), owner_at, selection, trails[0],
                    tuple(ricochets), stop, destroy, terminal, maximum)

    def _partial(self, p, reason):
        a = p.actor
        if reason in ("broken_source", "owner_count", "owner", "stop", "stop_order"):
            return PartialBolt(p, reason, None, (), None)
        stop = self.stops[a][0]
        pre, post = defaultdict(list), []
        for v in self.indicators[a]:
            if v.role == "bounce":
                if _before_packet(v.at, stop.at):
                    pre[v.at.time_ms].append(v)
                elif _before_packet(stop.at, v.at) and v.at.time_ms == stop.at.time_ms:
                    post.append(v)
        confirmed = []
        if self.trails[a] and self.trails[a][0].at.time_ms == p.start_ms:
            for rows in pre.values():
                try:
                    confirmed.append(self._ricochet(a, _sole(rows, "pre")))
                except InputError:
                    continue
        terminal = None
        destroy = [v for v in self.indicators[a] if v.role == "destroy"]
        if len(destroy) == 1 and destroy[0].at.time_ms == p.end_ms:
            try:
                terminal = self._terminal(a, stop, destroy[0], post)
            except InputError:
                pass
        return PartialBolt(p, reason, stop, tuple(confirmed), terminal)

    def collect(self):
        for p in self.reader.projectiles.values():
            if p.path not in BOLTS:
                continue
            try:
                yield self.read(p)
            except InputError as err:
                # Keep every separate observation even if the combined
                # proof is incomplete. A first physical row anchors refusals.
                self.partial.append(self._partial(p, str(err)))
                refs = [at for at, _ in self.reader.owners[p.actor]]
                refs.extend(v.at for entries in (self.trails, self.stops, self.indicators)
                            for v in entries[p.actor])
                if refs:
                    self.reader.refused.append(Refusal(min(refs, key=lambda a: a.row), "bolt", str(err), p.actor))


def _placement_sources(reader, bolts):
    for item in reader.indicators:
        if item.role == "generic":
            yield item.at.actor, "indicator", item, item.at
    for b in bolts:
        if b.terminal:
            hit = b.terminal.hit
            yield b.projectile.actor, "hit", hit, hit.first


def _placements(reader, bolts, export):
    actors = reader.roster.actors
    sources, targets = defaultdict(list), defaultdict(list)
    stops = _index(reader.stops)
    invalid = {v.projectile for v in reader.refused if v.role in (STOP, ONE_SHOT, EXPLODE)}
    for actor, kind, signal, at in _placement_sources(reader, bolts):
        writes = reader.instigators[actor]
        if len(writes) != 1:
            continue
        source, instigator = writes[0]
        if (not instigator or instigator & 1 or not _before(source, at) or not actors.at(instigator, source.clock())
                or not actors.at(instigator, at.clock())):
            continue
        try:
            point = tuple(map(spawn_axis, signal.location))
        except InputError:
            continue
        if any(point):
            sources[kind, instigator, at.time_ms, point].append((actor, signal, source))
    if not sources:
        return
    # Actor ordinals are independent of field rows. Check uniqueness against
    # every same-key nonprojectile opening before narrowing by class.
    columns = ["spawn_x", "spawn_y", "spawn_z"]
    locations = read_parquet(export / "actors.parquet", columns=columns)
    for actor, writes in reader.instigators.items():
        op = actors.opens.get(actor)
        if (not op or op["class_path"] in PROJECTILES or op["class_path"] not in ABILITY_CLASSES
                or actor in actors.conflicts):
            continue
        point = tuple(locations[c][op["physical_row_ordinal"]].as_py() for c in columns)
        if not any(point) or any(v is None or not math.isfinite(v) for v in point):
            continue
        for at, instigator in writes:
            if instigator and at.time_ms == op["time_ms"]:
                targets[instigator, at.time_ms, point].append((actor, at, point))
    for (_, instigator, time, point), candidates in sources.items():
        opened = targets[instigator, time, point]
        if len(candidates) != 1 or len(opened) != 1:
            continue
        actor, signal, source = candidates[0]
        # Signed zero can compare equal after quantization. Return the exact
        # destination spawn and leave the original source on the report.
        child, child_write, spawn = opened[0]
        p, dst = reader.projectiles[actor], Lifetime.read(actors, child)
        if (actor in invalid or len(stops[actor]) != 1 or stops[actor][0].at.time_ms != time
                or stops[actor][0].at.packet_id >= dst.packet_id or child_write.packet_id != dst.packet_id
                or not actors.at(instigator, child_write.clock()) or len(reader.instigators[child]) != 1
                or PLACEMENT_CLASSES.get(p.path.rsplit(".", 1)[1]) != dst.path.rsplit(".", 1)[1]):
            continue
        owner = reader.owners[child][0][1] if len(reader.owners[child]) == 1 else None
        shared = bool(owner and len(reader.owners[actor]) == 1 and owner == reader.owners[actor][0][1])
        yield Placement(p, signal, stops[actor][0], dst, spawn, instigator, source, child_write,
                        owner == actor, shared)


def build(export: Path | str, *, with_placements=True) -> History:
    """Collect main-stream evidence. Saved snapshots cannot order a ricochet."""
    export = Path(export)
    r = combat_stream.roster(export)
    if r.build not in BUILDS:
        raise WireError("projectile_build")
    reader = _Reader(r)
    with closing(iter_selected(export / "fields.parquet", FIELDS, _selector(r))) as rows:
        for name, batch in _stream(rows):
            reader.observe(name, batch)
    groups = _groups(reader)
    proof = _Bolts(reader)
    bolts = tuple(proof.collect())
    placements = tuple(sorted(_placements(reader, bolts, export), key=lambda item: (
        item.reported.first if isinstance(item.reported, Cue) else item.reported.at).row)) if with_placements else ()
    refused = tuple(sorted(reader.refused, key=lambda e: e.at.row))
    return History(tuple(reader.projectiles.values()), tuple(reader.counters), tuple(reader.movement),
                   tuple(reader.stops), tuple(reader.maximum), tuple(reader.indicators), tuple(reader.trails),
                   tuple(reader.paths), tuple(_forecasts(reader)), tuple(reader.cues), groups,
                   tuple(reader.selections), bolts, tuple(proof.partial), placements, refused)
