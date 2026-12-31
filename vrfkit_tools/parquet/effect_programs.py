"""Resolve trap commands against replicated state, and timers against exact component owners."""
from __future__ import annotations

from collections import defaultdict
from typing import NamedTuple

from ..wire import InputError, WireError
from . import recovered_rpcs as rpc
from .ability_classes import ABILITY_CLASSES
from .combat_abilities import check_command
from .effect_signals import Refusal, before
from .export_scan import release_builds
from .gameplay_effects import TRAP_BUILDS
from .movement_evidence import Lifetime, Position
from .parameters import CACHE, scalar, small

TRAP = rpc.SHOOTER + "TrapComponent"
TIMER = rpc.SHOOTER + "SyncedTimerComponent"
STATE = (2, "AuthCurrentState", 419838340)
TRANSITION = rpc.Function("MulticastTransitionToState", 1108685700, TRAP, ((0, "NewState", 1194457553),))
SLOTS = {TRAP: 4, TRAP + CACHE: 1, TRANSITION.path: 2}
TRAPS = {"TrapComp": TRAP_BUILDS | release_builds("11.11 12.03 china-13.11"), "Trap Component": TRAP_BUILDS}
DEFAULT_CODES = {2, 4, 5, 6}
CODES = {("TrapComp", "GameObject_Nox_WallTrap_C"): {2, 3, 4, 5},
         ("TrapComp", "GameObject_Pine_Q_SeizeTrap_C"): DEFAULT_CODES,
         ("Trap Component", "GameObject_Nox_StealthingTrap_Flash_2_C"): DEFAULT_CODES}
EXPIRE = rpc.Function("MulticastSetNetExpireTime", 3142790753, TIMER, ((0, "NewNetExpireTime", 1476346269),))
DURATION = rpc.Function("MulticastSetTimerDuration", 223095281, TIMER, ((0, "NewDuration", 4069010149),), optional=(0,))
STOP = rpc.Function("MulticastStopTimer", 3257744030)
CAN_SET = {"ActiveTimer", "ContractTimer", "DestroyTimer", "DropGunsTimer", "EndTelegraph",
           "ExpandTimer", "ReactivationTimer"}
CAN_STOP = {"ContractTimer", "EndTelegraph", "Explosion Timer", "InitialFuseTimer", "RestealthTimer"}
SMOKE = ("ExpandTimer", "ActiveTimer", "EndTelegraph", "ContractTimer", "DestroyTimer")
OMISSIBLE = {"GameObject_Wushu_4_SmokeZone_C", "GameObject_Rift_E_SmokeZone_C", "GameObject_Rift_E_SmokeZone_Fake_C"}
# Several projectiles share a component set. Class names are exact Blueprint leaves.
TIMER_COMPONENTS = {
    SMOKE: ("GameObject_Iris_E_Smoke GameObject_Mage_E_WorldSmoke GameObject_Rift_E_SmokeZone "
            "GameObject_Sarge_4_Smoke_ProductionNEW GameObject_Smonk_NewSmoke GameObject_Smonk_NewSmoke_PDS "
            "GameObject_Wushu_4_SmokeZone Zone_Wraith_4_Smoke"),
    SMOKE[:2] + SMOKE[3:]: "GameObject_Rift_E_SmokeZone_Fake",
    ("BlindWindup", "RestealthTimer"): "GameObject_Nox_StealthingTrap_Flash_2",
    ("BounceExplosionTimer", "Explosion Timer", "Telegraph Timer"):
        "Projectile_C_Grenadier_Flash Projectile_C_Grenadier_Flash_Underhand",
    ("Bubble Timer", "Self Destruct Timer"): "Projectile_E_Aggrobot_DiscTurret_PowerWave",
    ("BubbleTimer", "SyncedTimer"): "Patch_Aggrobot_C_ExplodeyPatch",
    ("ChaseSelfDestructTimer", "SeekExplosionWindupTimer", "SeekSelfDestructTimer"): "Pawn_Aggrobot_SeekerNade",
    ("Dagger Explosion Timer",): "Gameobject_Grenadier_E_SuppressionPulse",
    ("DestroyTimer", "Explosion Windup", "SyncedTimer"):
        "Projectile_Cashew_Q_ShellShockGrenade_Bounce Projectile_Cashew_Q_ShellShockGrenade",
    ("DetonationSyncedTimer", "PreExplosionSyncedTimer"):
        "Projectile_Phoenix_E_FlareCurve_Synced Projectile_Phoenix_E_FlareCurve_Synced_Right",
    ("DropGunsTimer",): "GameObject_Paprika_X_LevitateZone",
    ("EndJamTimer", "StartDelay"): "Gameobject_Nox_DisarmPulse",
    ("Explosion Windup Timer",): "Pawn_Stealth_4_Decoy_V2",
    ("ExplosionDelayTimer", "WindupDelayTimer"): "GameObject_Cashew_Q_ShellShockGrenade",
    ("FirstFlashTimer",): "GameObject_Guide_E_HawkFlash_FlashSource",
    ("Flash Duration Increase Timer",): "Projectile_Guide_E_HawkFlash",
    ("FlashWindup", "InitialFuseTimer", "RedirectFuseTimer"):
        "Projectile_Paprika_Q_RedirectFlash Projectile_Paprika_Q_RedirectFlash_Underhand",
    ("FuseTimer",): "Projectile_Smonk_DecayNade",
    ("HatTravelDelay",): "GameObject_Gumshoe_X_InterrogateHat",
    ("InitialFuseTimer", "RedirectFuseTimer"):
        "Projectile_Paprika_E_RedirectPull Projectile_Paprika_E_RedirectPull_Underhand",
    ("PostSeekSelfDestructTimer",): "Pawn_Clay_E_Boomba",
    ("ReactivationTimer",): "GameObject_Mage_X_TidalWave",
    ("SyncedTimer",):
        "GameObject_Sprinter_Q_ElectricSphere Projectile_Breach_Q_ThroughWalls_Flash Projectile_Stealth_Q_BounceFlash",
    ("SyncedTimerInitial",): "GameObject_Paprika_4_PullBlast",
    ("SyncedTimer_ActivateWalls",): "GameObject_CableJamRoot",
    ("SyncedTimer_Contract", "SyncedTimer_Expand"): "Patch_Pandemic_X_Circular",
    ("SyncedTimer_ExpireCanCatch", "SyncedTimer_WaitTimeBeforeCatch"): "Patch_Cable_4_NetToss Patch_NetToss",
    ("SyncedTimer_FullTimerForSpline",): "GameObject_FishingHook_CageSphere",
    ("SyncedTimer_LollipopHookTime", "SyncedTimer_StartHook"): "Actor_FishingHook",
    ("SyncedTimer_WallActivate",): "GameObject_Sprinter_4_Tunnel",
    ("WallSpawnSyncedTimerComp",): "GameObject_Nox_Wall",
    ("WindupTimer",): "GameObject_Smonk_Q_DecayExplosion Pawn_Cashew_4_Spider_LockOn",
}
RECEIVERS = {leaf + "_C": keys for keys, names in TIMER_COMPONENTS.items() for leaf in names.split()}
ALIASES = {name for keys in TIMER_COMPONENTS for name in keys if not name.startswith("SyncedTimer_")
           and name != "SyncedTimer"}
TRAP_GROUPS = TRAPS.keys() | {TRAP, TRAP + CACHE}


class Timer(NamedTuple):
    at: Position
    component: str
    kind: str
    seconds: float | None
    alias: bool


class Trap(NamedTuple):
    at: Position
    component: str
    code: int
    transition: bool
    alias: bool
    counterpart: Position | None = None


class Setting(NamedTuple):
    expiry: Timer
    duration: Timer | None
    next_command: Timer | None


class SmokeProgram(NamedTuple):
    lifetime: Lifetime
    expand: Setting
    active: Setting
    telegraph: Setting | None
    contract: Setting
    destroy: Setting


class Programs(NamedTuple):
    timers: tuple[Timer, ...]
    settings: tuple[Setting, ...]
    smokes: tuple[SmokeProgram, ...]
    traps: tuple[Trap, ...]
    refused: tuple[Refusal, ...]

    def timers_for(self, actor):
        return (t for t in self.timers if t.at.actor == actor)

    def smoke(self, actor):
        return next((s for s in self.smokes if s.lifetime.actor == actor), None)

    def confirmed_traps(self):
        return (r for r in self.traps if r.transition and r.counterpart is not None)


def _argument(name, bits):
    if name == "NewState":
        code = bits.read(3)
        if not 2 <= code <= 6:
            raise WireError("trap_state")
        return code
    seconds = rpc.number(bits)
    if seconds <= 0:
        raise WireError("number_range")
    return seconds


def envelope(row, component, schema):
    if (row["group_path"], row["field_name"], row["handle"], row["compatible_checksum"]) != (
            component, rpc.UNRESOLVED, 0xffffffff, None):
        raise WireError("phase_envelope")
    rpc.check_field(row, "value_str", "phase_alias_projection")
    if component in TRAPS:
        schema.check_slots(SLOTS, required=True)
        data = rpc.call(row, schema, TRAP, 1, {0: TRANSITION}, _argument)
    else:
        options = {0: EXPIRE}
        if component in CAN_SET:
            options[1] = DURATION
        if component in CAN_STOP:
            options[2] = STOP
        data = rpc.call(row, schema, TIMER, 3, options, _argument)
    check_command(row, data, "phase_alias_projection")
    slot = data["function_handle"]
    args = data["parameters"]
    if slot == 1 and not args and component != "ExpandTimer":
        raise WireError("missing_duration")
    return slot, args[0]["value"] if args else None


def _timer(row, at, path, component, schema):
    cls = path.rpartition(".")[-1]
    if path not in ABILITY_CLASSES or component not in RECEIVERS.get(cls, ()):
        raise WireError("timer_receiver")
    alias = row["group_path"] != TIMER + CACHE
    if alias:
        if component not in ALIASES:
            raise WireError("timer_alias")
        slot, seconds = envelope(row, component, schema)
        if row["bit_count"] != (67, 18 if seconds is None else 66, 10)[slot]:
            raise WireError("timer_width")
        if slot == 1 and seconds is None and cls not in OMISSIBLE:
            raise WireError("missing_duration")
    else:
        if component in ALIASES:
            raise WireError("named_timer")
        schema.check_slots({TIMER + CACHE: 3}, reason="timer_slots")
        slot = row["handle"]
        if slot != 0 and (slot != 1 or component not in {"SyncedTimer_Expand", "SyncedTimer_Contract"}):
            raise WireError("timer_receiver")
        fn = (EXPIRE, DURATION)[slot]
        schema.require(TIMER + CACHE, slot, fn.name, fn.checksum)
        schema.require(fn.path, *fn.fields[0])
        _, parameter, crc = fn.fields[0]
        if row["field_name"] != fn.name + "." + parameter or row["compatible_checksum"] != crc:
            raise WireError("timer_parameter")
        rpc.check_field(row, "value_f64", "timer_projection")
        seconds = scalar(row, "f")
        if seconds <= 0:
            raise WireError("timer_seconds")
    return Timer(at, component, ("expiry", "duration" if seconds is not None else "omitted_duration", "stop")[slot],
                 seconds, alias)


def _trap(row, at, path, component, schema):
    cls = path.rpartition(".")[-1]
    group = row["group_path"]
    alias = group in TRAPS
    if path not in ABILITY_CLASSES:
        raise WireError("trap_class")
    if alias:
        codes = CODES.get((component, cls))
        if component != group or not codes or schema.build not in TRAPS[group]:
            raise WireError("trap_class")
    else:
        if (component, cls) != ("Trap", "GameObject_Nox_BarbedWire_C"):
            raise WireError("trap_class")
        codes = DEFAULT_CODES
    schema.check_slots(SLOTS, reason="trap_slots")
    schema.require(TRAP, *STATE)
    command = group == TRAP + CACHE or alias and row["field_name"] == rpc.UNRESOLVED
    if alias and command:
        _, code = envelope(row, component, schema)
        if row["bit_count"] != 37:
            raise WireError("trap_width")
    else:
        expected = (2, None, None) if alias else STATE
        if command:
            schema.require(group, 0, TRANSITION.name, TRANSITION.checksum)
            schema.require(TRANSITION.path, *TRANSITION.fields[0])
            expected = (0, TRANSITION.name + ".NewState", 1194457553)
        if (row["handle"], row["field_name"], row["compatible_checksum"]) != expected:
            raise WireError("trap_field")
        rpc.check_field(row, "value_i64", "trap_projection")
        code = small(row, 3)
    if code not in (codes if command else range(1, 6)):
        raise WireError("trap_code")
    return Trap(at, component, code, command, alias)


def _pair_traps(entries, rejected):
    def key(p):
        return p.actor, p.component, p.time_ms

    excluded = {key(r.first) for r in rejected if r.role == "trap"}
    pairs = defaultdict(lambda: ([], []))
    for n, event in enumerate(entries):
        if key(event.at) not in excluded:
            pairs[key(event.at), event.code][event.transition].append(n)
    for writes, calls in pairs.values():
        if len(writes) == len(calls) == 1:
            w, c = writes[0], calls[0]
            if before(entries[c].at, entries[w].at):
                entries[c] = entries[c]._replace(counterpart=entries[w].at)
                entries[w] = entries[w]._replace(counterpart=entries[c].at)
    return tuple(entries)


def _settings(commands, invalid):
    scheduled, pending, steps = [], {}, {}
    ordered = [(command.at, command) for command in commands]
    ordered.extend((at, None) for at in invalid)
    for at, command in sorted(ordered, key=lambda entry: entry[0].row):
        key = at.actor, at.component
        if command and command.kind.endswith("duration"):
            pending[key] = command
            continue
        active = steps.pop(key, None)
        duration = pending.pop(key, None)
        if command:
            if active is not None:
                scheduled[active] = scheduled[active]._replace(next_command=command)
            if command.kind == "expiry":
                steps[key] = len(scheduled)
                scheduled.append(Setting(command, duration, None))
    return tuple(scheduled)


def _smoke(actors, settings, invalid):
    by_actor = defaultdict(lambda: defaultdict(list))
    for setting in settings:
        command = setting.expiry
        if command.component in SMOKE and command.at.time_ms == actors.opens[command.at.actor]["time_ms"]:
            by_actor[command.at.actor][command.component].append(setting)
    for at in invalid:
        if at.actor in by_actor and at.time_ms == actors.opens[at.actor]["time_ms"]:
            by_actor.pop(at.actor)
    for guid, roles in by_actor.items():
        life = Lifetime.read(actors, guid)
        expected = RECEIVERS[life.path.rpartition(".")[-1]]
        if any(len(roles[name]) != 1 for name in expected):
            continue
        values = [roles[name][0] for name in expected]
        if (len({v.expiry.at.component for v in values}) != len(values)
                or any(not v.duration or v.duration.at.time_ms != v.expiry.at.time_ms for v in values)):
            continue
        if "EndTelegraph" not in expected:
            values.insert(2, None)
        yield SmokeProgram(life, *values)


def select(scan):
    return scan.defer(groups=ALIASES | TRAP_GROUPS | {TIMER + CACHE})


def read(source, roster, rows) -> Programs:
    schema = rpc.Schema.read(source, roster, SLOTS.keys() | {TIMER + CACHE})
    timers, traps, refused, last = [], [], [], {}
    for i, row in rows:
        group = row["group_path"]
        if row["field_name"] != rpc.UNRESOLVED:
            if group in TRAPS and row["handle"] != 2 or group in ALIASES and row["handle"] != 0xffffffff:
                continue
        if group == TRAP and row["handle"] != 2:
            continue
        at = Position.read(i, row)
        key = at.actor, at.component
        is_trap = group in TRAP_GROUPS
        try:
            actor = roster.actors.on_channel(row)
            component, owner = roster.registry.get(at.component, (None, None))
            if (not actor or not all(key) or at.actor & 1 or at.component & 1
                    or at.actor == at.component or owner != at.actor):
                raise WireError("program_owner")
            if key in last and not before(last[key], at):
                raise WireError("program_order")
            last[key] = at
            decode, output = (_trap, traps) if is_trap else (_timer, timers)
            output.append(decode(row, at, actor["class_path"], component, schema))
        except InputError as exc:
            refused.append(Refusal(at, "trap" if is_trap else "timer", str(exc)))
    invalid = [r.first for r in refused if r.role == "timer"]
    settings = _settings(timers, invalid)
    return Programs(tuple(timers), settings, tuple(_smoke(roster.actors, settings, invalid)),
                    _pair_traps(traps, refused), tuple(refused))
