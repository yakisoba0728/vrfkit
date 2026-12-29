"""Build a data-only policy from producer constants and audited v1 field names."""

import re
from pathlib import Path

CRATES = Path(__file__).resolve().parents[1]
SRC = CRATES / "vrfkit/src"


def between(text, start, end):
    """Fail the build if a pinned source declaration has moved."""
    return text.split(start, 1)[1].split(end, 1)[0]


def literals(text):
    return re.findall(r'"([^"\n]+)"', text)


def browser_policy(version):
    model = (SRC / "vrfview/model.rs").read_text()
    wire = (CRATES / "vrf-decode/src/wire.rs").read_text()
    agents = (SRC / "gameplay/classes.rs").read_text()
    assets = (SRC / "gameplay/classes/assets.rs").read_text().split("#[cfg(test)]")[0]
    identity = (SRC / "gameplay/summary/ledger/identity.rs").read_text()
    levels = literals(between(model, "const LEVELS:", "];"))
    maps = [{"name": s.rsplit("/", 1)[1], "url": s} for s in levels]
    maps.append({"name": "Unknown map"})
    builds = literals(between(wire, "pub fn measured_version", "=> Some(v)"))
    prefix, *builds = builds
    agent_names = re.findall(r"\b[A-Z]\w*", between(agents, "\nagents!(", ");"))
    weapons = re.findall(r'=> (?:Other|Sidearm|Primary)\("([^"]+)"\)', assets)
    weapons += re.findall(r'=> "([^"]+)"', assets)
    armor = re.findall(r'=> Armor\("([^"]+)"\)', assets)
    if (len(levels), len(builds), len(agent_names), len(weapons), len(armor)) != (13, 29, 30, 38, 3):
        raise ValueError("Review changed catalog sizes before extending the browser policy")

    kinds = (
        "ability blind carry damage defuse defusing drop explode fuse kill plant planting "
        "progress revive shot switch ultimate"
    ).split()
    layers = sorted(
        kinds + "players teams movement respawnPoses rounds identifiedDeaths loadouts".split()
        + literals(between(model, "const SNAPSHOTS:", "];"))
        + literals(between(model, "const UNSUPPORTED:", "];"))
    )
    # Diagnostics with no occurrences may be absent. Player identification
    # failures have separate stable names shared with the death ledger.
    diagnostics = (
        "ambiguousPawns conflictingTeam missingCastClock unknownAgent "
        "duplicateTimes invalidPose invalidReset parked parkedReset previousLifeSamples "
        "resetCorrections resetGaps resetWithoutTrack unknownPawn unknownReset unorderedResetSamples "
        "invalidInventory unlabelledItem invalidShield unlabelledArmor unplacedArmorLife "
        "ambiguousCastClock estimatedCastTime invalidAction invalidCastOffset invalidDefuseSection "
        "invalidFuse invalidPhaseOrder invalidProgress invalidTimer missingBlindUpdates "
        "missingCastTransition missingLocationPlays missingRoundPhases openBlind projectiles "
        "refusedLocationPlay ultimateMarkers unassignedBlind unknownBlindClass unknownRevive "
        "unknownReviver unmeasuredLocationProfile unplacedCast unplayedAwards unresolvedCarrier "
        "unresolvedShooter unsegmented ambiguousKillDamage damageWithoutPlayer unmatchedKillDamage "
        "unresolvedDeathKiller unresolvedDeathRoster unresolvedDeathVictim unresolvedVictim"
    ).split()
    diagnostics += [
        name for name in literals(between(identity, "impl IdentityStatus {", "\n}"))
        if name != "resolved"
    ]
    return {
        "schema": 1,
        "abi": 1,
        "bundleVersion": 1,
        "vrfkitVersion": version,
        "sampleHz": 12,
        "redacted": True,
        "source": "vrfkit",
        "projection": "native",
        "limits": {
            "inputBytes": 64 * 1024 * 1024, "confirmBytes": 48 * 1024 * 1024,
            "windowBytes": 256 * 1024, "outputBytes": 32 * 1024 * 1024,
            "memoryMaxPages": 4096, "memorySoftPages": 3840,
            "players": 64, "rounds": 256, "pendingMoves": 8192,
            "samples": 384_000, "gaps": 4096, "states": 128_000,
            "events": 65_536, "loadouts": 16_384,
        },
        "keys": {
            "bundle": "format version map players rounds tracks states events provenance".split(),
            "map": ["name", "url"],
            "player": "id team label agent".split(),
            "round": (
                "number sourceNumber start end live post attack winner result scoreAward "
                "hasPlayedResult loadouts"
            ).split(),
            "loadout": "p primary sidearm armorType".split(),
            "track": "p samples cuts gaps".split(),
            "state": (
                "t p hp overheal regenPool armor armorType credits weapon magazineAmmo "
                "reserveAmmo reloading ult assists equippedSlot"
            ).split(),
            "event": (
                "t kind p target caster effectAgent end at vector extraVectors projectileCount "
                "ammo burst weapon amount taken credit hitRegion zoomed lethal head wallbang "
                "slot site seconds section active"
            ).split(),
            "provenance": (
                "source projection build vrfkitVersion redacted sampleHz notes counts tables "
                "diagnostics layers manifest"
            ).split(),
            "tables": "movement fields actors events".split(),
            "manifest": "packets frames replay_data_chunks decode_errors duration_ms".split(),
            "layers": layers, "counts": layers, "diagnostics": sorted(diagnostics),
        },
        "notes": literals(between(model, "notes: &[", "],\n        };")),
        "maps": maps,
        "builds": [prefix + v for v in builds],
        "agents": agent_names,
        "weapons": sorted(set(weapons)),
        "armor": sorted(armor),
        "teams": ["Blue", "Red"],
        "sites": ["A", "B", "C"],
        "hitRegions": ["normal", "head", "legs"],
        "results": (
            "elimination defuse detonation time_expired cheat surrendered round_outcome_count invalid"
        ).split(),
        "eventKinds": kinds,
        "layerStatuses": ["present", "partial", "empty", "unavailable"],
    }
