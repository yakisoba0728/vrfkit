#![forbid(unsafe_code)]
//! Publish the portable, ordered evidence catalog. No checkout is needed at run time.

use serde::Serialize;
use serde_json::{Value, json};
use std::env;
use std::error::Error;
use std::path::PathBuf;
use vrf_data::routes::{Group, Requirement};
use vrf_data::{BUILDS, BuildId, Catalog, DeclarationKind, FIELD_TYPES, Route, Scope, TABLES};
use vrf_data::{aliases, arrays, client, enums, overlay};
use vrf_records::{CLASS_NET_CACHE_SUFFIX, UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME};

#[derive(Serialize)]
struct Contract {
    schema_version: u32,
    builds: &'static [&'static str],
    tables: Vec<Table>,
    enums: Vec<Enum>,
    field_types: Vec<String>,
    overlay: Overlay,
    routes: Vec<Decision>,
    expansions: Vec<Value>,
    component_aliases: Vec<Value>,
    browser_policy: Value,
    valplay: Value,
}

#[derive(Serialize)]
struct Table {
    path: &'static str,
    sha256: &'static str,
    header: &'static [&'static str],
    rows: Vec<Vec<&'static str>>,
}

#[derive(Serialize)]
struct Enum {
    crc: u32,
    property: &'static str,
    cpp_type: &'static str,
    parent: u32,
    width: u8,
    generated: bool,
    nested: bool,
    codes: &'static [u8],
}

#[derive(Serialize)]
struct Overlay {
    entries: Vec<Value>,
    handles: Vec<Value>,
    scoped: Vec<Value>,
    checksums: Vec<Value>,
    group_aliases: &'static [(&'static str, &'static str)],
    engine_object_refs: &'static [&'static str],
}

#[derive(Serialize)]
struct Decision {
    branch: &'static str,
    scope: &'static str,
    name: &'static str,
    enabled: bool,
    profile: &'static str,
    required: Vec<Declaration>,
    watch: Vec<Declaration>,
    groups: Vec<Value>,
}

#[derive(Serialize)]
struct Declaration {
    group: &'static str,
    name: &'static str,
    handle: u32,
    crc: u32,
    kind: &'static str,
    alternative: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    family: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    spelling: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    codes: Option<Value>,
}

fn kind(k: DeclarationKind) -> &'static str {
    match k {
        DeclarationKind::Property => "property",
        DeclarationKind::Function => "function",
        DeclarationKind::Parameter => "parameter",
        DeclarationKind::Member => "member",
    }
}

fn decision(catalog: Catalog, route: Route) -> Decision {
    let plan = catalog.route(route);
    let declarations = |items: &[Requirement]| {
        items
            .iter()
            .map(|r| {
                let (group, family) = match r.group {
                    Group::Exact(path) => (path, None),
                    Group::Gun => ("@gun", Some("gun")),
                    Group::Voice => ("@voice", Some("voice")),
                    Group::CharacterExceptMage => {
                        ("@character_except_mage", Some("character_except_mage"))
                    }
                };
                let domain = r.key_for(group).and_then(|k| catalog.route_codes(route, k));
                Declaration {
                    group,
                    name: r.name,
                    handle: r.handle,
                    crc: r.crc,
                    kind: kind(r.kind),
                    alternative: r.alternative,
                    family,
                    spelling: r
                        .spelling
                        .map(|(cpp_type, crc)| json!({"cpp_type": cpp_type, "crc": crc})),
                    codes: domain.map(|c| json!({"width": c.width, "values": c.values})),
                }
            })
            .collect()
    };
    Decision {
        branch: catalog.build.branch(),
        scope: match catalog.scope {
            Scope::Main => "main",
            Scope::Checkpoint => "checkpoint",
        },
        name: route.name(),
        enabled: plan.enabled,
        profile: plan.profile,
        required: declarations(plan.required),
        watch: declarations(plan.watch),
        groups: plan
            .groups
            .iter()
            .map(|g| {
                json!({
                    "group": g.path, "slots": g.slots, "holes": g.holes
                })
            })
            .collect(),
    }
}

fn contract() -> Contract {
    // An overlay row references a concrete descriptor, including quantization.
    let field_types: Vec<_> = FIELD_TYPES.iter().map(|t| format!("{t:?}")).collect();
    let descriptor = |t| {
        &field_types[FIELD_TYPES
            .iter()
            .position(|v| *v == t)
            .expect("every overlay type belongs to FIELD_TYPES")]
    };
    let overlay = Overlay {
        entries: overlay::ENTRIES.iter().map(|e| json!({
            "group": e.group_path, "name": e.field_name, "field_type": descriptor(e.field_type)
        })).collect(),
        handles: overlay::HANDLES.iter().map(|e| json!({
            "group": e.group_path, "handle": e.handle, "name": e.field_name
        })).collect(),
        scoped: overlay::SCOPED.iter().map(|e| json!({
            "group": e.group_path, "name": e.field_name,
            "crc": e.compatible_checksum, "field_type": descriptor(e.field_type)
        })).collect(),
        checksums: overlay::CHECKSUMS.iter().map(|&(crc, t)| json!({
            "crc": crc, "field_type": descriptor(t)
        })).collect(),
        group_aliases: overlay::GROUP_ALIASES,
        engine_object_refs: overlay::ENGINE_OBJECT_REFS,
    };
    let mut routes = Vec::new();
    for build in BuildId::ALL {
        for scope in Scope::ALL {
            let catalog = Catalog::new(build, scope);
            routes.extend(Route::all().map(|r| decision(catalog, r)));
        }
    }
    Contract {
        schema_version: 1,
        builds: &BUILDS,
        tables: TABLES
            .iter()
            .map(|table| Table {
                path: table.path,
                sha256: table.sha256,
                header: table.header,
                rows: table.rows().map(Iterator::collect).collect(),
            })
            .collect(),
        enums: enums::SIGNATURES
            .iter()
            .map(|s| Enum {
                crc: s.compatible_checksum,
                property: s.property,
                cpp_type: s.cpp_type,
                parent: s.parent,
                width: s.width,
                generated: s.generated,
                nested: s.nested,
                codes: s.codes,
            })
            .collect(),
        field_types,
        overlay,
        routes,
        expansions: arrays::EXPANSIONS
            .iter()
            .map(|e| {
                json!({
                    "label": e.label, "kind": kind(e.kind), "group": e.group, "name": e.name,
                    "crc": e.crc, "coverage": BuildId::ALL.map(|b| e.coverage.streams(b)),
                    "exact_members": e.exact_members
                })
            })
            .collect(),
        component_aliases: aliases::ALIASES
            .iter()
            .map(|a| {
                let d = a.declaration;
                json!({
                    "instance": a.instance, "component": a.component, "group": d.group(),
                    "name": d.name(), "handle": d.handle(), "crc": d.crc(), "kind": kind(d.kind()),
                    "coverage": BuildId::ALL.map(|b| a.coverage.streams(b)),
                    "declared": a.declared(), "placed": a.placed()
                })
            })
            .collect(),
        browser_policy: browser_policy(),
        valplay: valplay(),
    }
}

fn valplay() -> Value {
    // These examples exercise the independent testkit encoder including the
    // distinction between a label, its group, and its binary discriminant.
    use vrf_testkit::event::EventKind::*;
    let events = [
        (
            CharacterDeath {
                instigator: 2,
                victim: 4,
            },
            2,
            8,
            "CharacterDeath",
        ),
        (CharacterUltimateUsed(6), 1, 11, "CharacterUltimateUsed"),
        (RoundStarted(3), 1, 2, "RoundStart"),
        (SwitchTeams(4), 1, 3, "SwitchTeams"),
        (SpikePlanted, 0, 4, "SpikePlanted"),
        (SpikeDefused, 0, 5, "SpikeDefused"),
        (SpikeExploded, 0, 6, "SpikeExploded"),
    ]
    .map(|(event, words, tag, label)| {
        let event = event.at(1250);
        json!({
            "group": event.group, "word_count": words, "payload_tag": tag,
            "payload_name": format!("EReplayEventGroup::{label}"),
            "time_ms": event.time1, "payload": event.payload,
        })
    });
    json!({
        "schema_version": 2, "class_net_cache_suffix": CLASS_NET_CACHE_SUFFIX,
        "unresolved_class_net_cache_payload_field_name": UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME,
        "event_payload_time_tolerance_ms": 1.001, "events": events
    })
}

fn words(list: &'static str) -> Vec<&'static str> {
    list.split_ascii_whitespace().collect()
}

fn browser_policy() -> Value {
    let branches: Vec<_> = BUILDS.into_iter().chain(BuildId::SHARED_BRANCHES).collect();
    let mut agents: Vec<_> = client::BODIES.iter().map(|b| b.codename).collect();
    agents.sort_unstable();
    let mut maps: Vec<_> = words(
        "Ascent Bonsai Canyon Duality Foxtrot Infinity Jam Juliett Pitt Plummet Port Rook Triad",
    )
    .into_iter()
    .map(|name| json!({"name": name, "url": format!("/Game/Maps/{name}/{name}")}))
    .collect();
    maps.push(json!({"name":"Unknown map"}));
    let mut weapons = [
        "Unarmed",
        "Melee",
        "Spike",
        "Defuser",
        "Classic",
        "Shorty",
        "Frenzy",
        "Ghost",
        "Compact Pistol",
        "Sheriff",
        "Stinger",
        "Spectre",
        "Bucky",
        "Judge",
        "Bulldog",
        "Warden",
        "Guardian",
        "Phantom",
        "Vandal",
        "Marshal",
        "Operator",
        "Outlaw",
        "Ares",
        "Odin",
        "Headhunter",
        "Tour de Force",
        "Overdrive",
        "Guided Salvo",
        "Special Delivery",
        "Armageddon",
        "FRAG/ment",
        "Blade Storm",
        "Paint Shells",
        "Showstopper",
        "Hunter's Fury",
        "Shock Bolt",
        "Hot Hands",
        "Mosh Pit",
    ];
    weapons.sort_unstable();
    let kinds = words(
        "ability blind carry damage defuse defusing drop explode fuse kill plant planting progress revive shot switch ultimate",
    );
    let mut layers = words("players teams movement respawnPoses rounds identifiedDeaths loadouts
        hp temporary overheal armor armorType regenPool credits weapon equippedSlot magazineAmmo
        reserveAmmo reloading ult assists summon mapCursor mapClicks actorMotion smoke ground wall trap patch cells");
    layers.extend_from_slice(&kinds);
    layers.sort_unstable();
    let mut diagnostics = words("ambiguousPawns conflictingTeam missingCastClock unknownAgent
        duplicateTimes invalidPose invalidReset parked parkedReset previousLifeSamples resetCorrections
        resetGaps resetWithoutTrack unknownPawn unknownReset unorderedResetSamples invalidInventory
        unlabelledItem invalidShield unlabelledArmor unplacedArmorLife ambiguousCastClock estimatedCastTime
        invalidAction invalidCastOffset invalidDefuseSection invalidFuse invalidPhaseOrder invalidProgress
        invalidTimer missingBlindUpdates missingCastTransition missingLocationPlays missingRoundPhases
        openBlind projectiles refusedLocationPlay ultimateMarkers unassignedBlind unknownBlindClass
        unknownRevive unknownReviver unmeasuredLocationProfile unplacedCast unplayedAwards unresolvedCarrier
        unresolvedShooter unsegmented ambiguousKillDamage damageWithoutPlayer unmatchedKillDamage
        unresolvedDeathKiller unresolvedDeathRoster unresolvedDeathVictim unresolvedVictim null_reference
        lifecycle_time_regression event_time_lifecycle_boundary no_prior_actor_open ambiguous_actor_lifecycle
        actor_closed non_character_actor event_time_mapping_boundary no_prior_player_state ambiguous_player_state
        untyped_player_state null_player_state");
    diagnostics.sort_unstable();
    let keys = json!({
        "bundle": words("format version map players rounds tracks states events provenance"),
        "map": ["name", "url"], "player": words("id team label agent"),
        "round": words("number sourceNumber start end live post attack winner result scoreAward hasPlayedResult loadouts"),
        "loadout": words("p primary sidearm armorType"), "track": words("p samples cuts gaps"),
        "state": words("t p hp overheal regenPool armor armorType credits weapon magazineAmmo reserveAmmo reloading ult assists equippedSlot"),
        "event": words("t kind p target caster effectAgent end at vector extraVectors projectileCount ammo burst weapon amount taken credit hitRegion zoomed lethal head wallbang slot site seconds section active"),
        "provenance": words("source projection build vrfkitVersion redacted sampleHz notes counts tables diagnostics layers manifest"),
        "tables": words("movement fields actors events"),
        "manifest": words("packets frames replay_data_chunks decode_errors duration_ms"),
        "layers": layers, "counts": layers, "diagnostics": diagnostics,
    });
    json!({
        "schema": 1, "abi": 1, "bundleVersion": 1, "vrfkitVersion": env!("CARGO_PKG_VERSION"),
        "sampleHz": 12, "redacted": true, "source": "vrfkit", "projection": "native",
        "limits": {
            "inputBytes": 268435456, "confirmBytes": 50331648, "windowBytes": 262144,
            "outputBytes": 50331648, "memoryMaxPages": 4096, "memorySoftPages": 3840,
            "players": 64, "rounds": 256, "pendingMoves": 8192, "samples": 384000,
            "gaps": 4096, "states": 128000, "events": 131072, "loadouts": 16384
        },
        "keys": keys, "notes": [
            "Main stream only. Player labels and numbers are local to this recording.",
            "States reflect transmitted changes. A missing observation does not imply a zero balance.",
            "Ability times are estimates where the reported phase and buy end share an origin."
        ],
        "maps": maps, "builds": branches, "agents": agents, "weapons": &weapons[..],
        "armor": ["Heavy", "Light", "Plasma"], "teams": ["Blue", "Red"], "sites": ["A","B","C"],
        "hitRegions": ["normal", "head", "legs"],
        "results": words("elimination defuse detonation time_expired cheat surrendered round_outcome_count invalid"),
        "eventKinds": kinds, "layerStatuses": ["present", "partial", "empty", "unavailable"],
    })
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let usage = "usage: export_contract --out PATH";
    if args.next().as_deref() != Some("--out".as_ref()) {
        return Err(usage.into());
    }
    let path = PathBuf::from(args.next().ok_or(usage)?);
    if args.next().is_some() || path.as_os_str().is_empty() {
        return Err(usage.into());
    }
    let mut bytes = serde_json::to_vec(&contract())?;
    bytes.push(b'\n');
    std::fs::write(path, bytes)?;
    Ok(())
}
