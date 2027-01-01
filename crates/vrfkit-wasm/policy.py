"""Public ABI 1 vocabulary. Extend only after reviewing producer and consumer."""

import json
from pathlib import Path
import re

MIB = 1 << 20
LIMITS = dict(
    inputBytes=256 * MIB, windowBytes=256 << 10, confirmBytes=48 * MIB,
    memorySoftPages=3840, memoryMaxPages=4096, outputBytes=48 * MIB,
    players=64, rounds=256, pendingMoves=8192, samples=384000,
    events=131072, loadouts=16384, states=128000, gaps=4096,
)

# Wire order is part of the policy snapshot, including optional properties.
ROWS = {
    "bundle": "format version map players rounds tracks states events provenance",
    "player": "id team label agent",
    "map": "name url",
    "round": """number sourceNumber start end live post attack winner result scoreAward
                hasPlayedResult loadouts""",
    "track": "p samples cuts gaps",
    "loadout": "p primary sidearm armorType",
    "event": """t kind p target caster effectAgent end at vector extraVectors projectileCount
                ammo burst weapon amount taken credit hitRegion zoomed lethal head wallbang
                slot site seconds section active""",
    "state": """t p hp overheal regenPool armor armorType credits weapon magazineAmmo reserveAmmo
                reloading ult assists equippedSlot""",
    "manifest": "packets frames replay_data_chunks decode_errors duration_ms",
    "tables": "movement fields actors events",
    "provenance": """source projection build vrfkitVersion redacted sampleHz notes counts
                     tables diagnostics layers manifest""",
}

DIAGNOSTICS = """
actor_closed ambiguous_actor_lifecycle ambiguous_player_state event_time_lifecycle_boundary
event_time_mapping_boundary lifecycle_time_regression no_prior_actor_open no_prior_player_state
non_character_actor null_player_state null_reference untyped_player_state
ambiguousCastClock ambiguousKillDamage ambiguousPawns conflictingTeam damageWithoutPlayer
duplicateTimes estimatedCastTime invalidAction invalidCastOffset invalidDefuseSection invalidFuse
invalidInventory invalidPhaseOrder invalidPose invalidProgress invalidReset invalidShield
invalidTimer missingBlindUpdates missingCastClock missingCastTransition missingLocationPlays
missingRoundPhases openBlind parked parkedReset previousLifeSamples projectiles refusedLocationPlay
resetCorrections resetGaps resetWithoutTrack ultimateMarkers unassignedBlind unknownAgent
unknownBlindClass unknownPawn unknownReset unknownRevive unknownReviver unlabelledArmor
unlabelledItem unmatchedKillDamage unmeasuredLocationProfile unorderedResetSamples unplacedArmorLife
unplacedCast unplayedAwards unresolvedCarrier unresolvedDeathKiller unresolvedDeathRoster
unresolvedDeathVictim unresolvedShooter unresolvedVictim unsegmented
"""

EVENTS = """ability blind carry damage defuse defusing drop explode fuse kill plant planting
            progress revive shot switch ultimate"""
LAYERS = """actorMotion armor armorType assists cells credits equippedSlot ground hp identifiedDeaths
            loadouts magazineAmmo mapClicks mapCursor movement overheal patch players regenPool
            reloading reserveAmmo respawnPoses rounds smoke summon teams temporary trap ult wall weapon"""
LEVELS = "Ascent Bonsai Canyon Duality Foxtrot Infinity Jam Juliett Pitt Plummet Port Rook Triad"
AGENTS = """Aggrobot BountyHunter Breach Cable Cashew Clay Deadeye Grenadier Guide Gumshoe Hunter
            Iris Killjoy Mage Nox Pandemic Paprika Phoenix Pine Rift Sarge Sequoia Smonk Sprinter
            Stealth Terra Thorne Vampire Wraith Wushu"""
ITEMS = """Ares|Armageddon|Blade Storm|Bucky|Bulldog|Classic|Compact Pistol|Defuser|FRAG/ment|
Frenzy|Ghost|Guardian|Guided Salvo|Headhunter|Hot Hands|Hunter's Fury|Judge|Marshal|Melee|Mosh Pit|
Odin|Operator|Outlaw|Overdrive|Paint Shells|Phantom|Sheriff|Shock Bolt|Shorty|Showstopper|
Special Delivery|Spectre|Spike|Stinger|Tour de Force|Unarmed|Vandal|Warden"""
NOTES = (
    "Main stream only. Player labels and numbers are local to this recording.",
    "States reflect transmitted changes. A missing observation does not imply a zero balance.",
    "Ability times are estimates where the reported phase and buy end share an origin.",
)


def branches():
    # The generated contract separates the 29 coverage columns from the
    # exact branch names permitted in redacted browser provenance.
    source = Path(__file__).resolve().parents[2] / "vrfkit_tools/contracts/routes.v1.json"
    catalog = json.loads(source.read_bytes())
    names = catalog["browser_policy"]["builds"]
    if (len(names) != 35 or len(set(names)) != 35 or names[:29] != catalog["builds"]
            or not all(re.fullmatch(r"\+\+Ares-Core\+release-(?:china-)?[0-9]{2}\.[0-9]{2}", n)
                       for n in names)):
        raise ValueError("Review changed build support")
    return names


def browser_policy(version):
    keys = {kind: fields.split() for kind, fields in ROWS.items()}
    shared = sorted(EVENTS.split() + LAYERS.split())
    keys.update(counts=shared, layers=shared.copy(), diagnostics=sorted(DIAGNOSTICS.split()))
    maps = [dict(name=name, url=f"/Game/Maps/{name}/{name}") for name in LEVELS.split()]
    maps.append(dict(name="Unknown map"))
    return dict(
        abi=1, schema=1, bundleVersion=1, sampleHz=12, redacted=True,
        source="vrfkit", vrfkitVersion=version, projection="native",
        limits=LIMITS.copy(), keys=keys, builds=branches(), maps=maps,
        notes=list(NOTES), agents=AGENTS.split(), weapons=ITEMS.replace("\n", "").split("|"),
        teams=["Blue", "Red"], sites=list("ABC"), armor=["Heavy", "Light", "Plasma"],
        hitRegions=["normal", "head", "legs"], eventKinds=EVENTS.split(),
        results="elimination defuse detonation time_expired cheat surrendered round_outcome_count invalid".split(),
        layerStatuses=["present", "partial", "empty", "unavailable"],
    )
