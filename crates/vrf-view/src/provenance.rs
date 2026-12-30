#![forbid(unsafe_code)]

//! Construct coverage from the final, visible rows. Missing data and
//! unresolved evidence have different meanings even at a count of zero.

use crate::{
    Bundle, Counters, add,
    model::{Activity, Change, Map, Player, Timeline},
    motion::Track,
};
use serde::Serialize;
use std::collections::BTreeMap;
use vrf_data::BuildId;
use vrf_engine::ReplaySummary;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Provenance {
    source: &'static str,
    projection: &'static str,
    build: Option<&'static str>,
    vrfkit_version: &'static str,
    redacted: bool,
    sample_hz: u16,
    notes: [&'static str; 3],
    pub counts: Counters,
    tables: Counters,
    pub diagnostics: Counters,
    pub layers: BTreeMap<&'static str, &'static str>,
    manifest: Counters,
}

fn level(replay: &ReplaySummary) -> Map {
    // Use only exact public level packages. A query string may contain
    // session parameters, so taking a leaf or stripping a suffix is unsafe.
    const LEVELS: &[&str] = &[
        "/Game/Maps/Ascent/Ascent",
        "/Game/Maps/Bonsai/Bonsai",
        "/Game/Maps/Canyon/Canyon",
        "/Game/Maps/Duality/Duality",
        "/Game/Maps/Foxtrot/Foxtrot",
        "/Game/Maps/Infinity/Infinity",
        "/Game/Maps/Jam/Jam",
        "/Game/Maps/Juliett/Juliett",
        "/Game/Maps/Pitt/Pitt",
        "/Game/Maps/Plummet/Plummet",
        "/Game/Maps/Port/Port",
        "/Game/Maps/Rook/Rook",
        "/Game/Maps/Triad/Triad",
    ];
    for (name, _) in &replay.metadata.header.level_names_and_times {
        if let Some(&url) = LEVELS.iter().find(|&&known| known == name) {
            return Map {
                name: url.rsplit('/').next().unwrap_or("Unknown map"),
                url: Some(url),
            };
        }
    }
    Map {
        name: "Unknown map",
        url: None,
    }
}

const SNAPSHOTS: &[&str] = &[
    "hp",
    "temporary",
    "overheal",
    "armor",
    "armorType",
    "regenPool",
    "credits",
    "weapon",
    "equippedSlot",
    "magazineAmmo",
    "reserveAmmo",
    "reloading",
    "ult",
    "assists",
];
const EVENTS: &[&str] = &[
    "players",
    "rounds",
    "teams",
    "movement",
    "respawnPoses",
    "loadouts",
    "kill",
    "damage",
    "revive",
    "shot",
    "plant",
    "planting",
    "defuse",
    "defusing",
    "explode",
    "carry",
    "drop",
    "switch",
    "progress",
    "fuse",
    "ability",
    "ultimate",
    "blind",
];
const ABSENT: &[&str] = &[
    "summon",
    "mapCursor",
    "mapClicks",
    "actorMotion",
    "smoke",
    "ground",
    "wall",
    "trap",
    "patch",
    "cells",
];

impl Change {
    fn count(self, totals: &mut Counters) {
        let key = match self {
            Self::Equipped { weapon, .. } => {
                if weapon.is_some() {
                    add(totals, "weapon", 1);
                }
                "equippedSlot"
            }
            Self::Hp(_) => "hp",
            Self::Overheal(_) => "overheal",
            Self::Armor(Some(_)) => "armor",
            Self::ArmorType(Some(_)) => "armorType",
            Self::RegenPool(_) => "regenPool",
            Self::Weapon(Some(_)) => "weapon",
            Self::MagazineAmmo(Some(_)) => "magazineAmmo",
            Self::ReserveAmmo(Some(_)) => "reserveAmmo",
            Self::Reloading(Some(_)) => "reloading",
            Self::Credits(_) => "credits",
            Self::Ult(_) => "ult",
            Self::Assists(_) => "assists",
            _ => return,
        };
        add(totals, key, 1);
    }
}

impl Timeline {
    fn totals(&self, players: &[Player], tracks: &[Track]) -> Counters {
        let mut totals = Counters::from([
            ("players", players.len() as u64),
            ("rounds", self.rounds.len() as u64),
            (
                "teams",
                players.iter().filter(|p| p.team.is_some()).count() as u64,
            ),
            ("movement", tracks.iter().map(Track::len).sum()),
            ("respawnPoses", tracks.iter().map(Track::respawns).sum()),
            (
                "loadouts",
                self.rounds.iter().map(|r| r.loadouts.len() as u64).sum(),
            ),
            ("identifiedDeaths", 0),
        ]);
        for event in &self.events {
            add(&mut totals, event.action.kind(), 1);
            if matches!(
                event.action,
                Activity::Kill {
                    target: Some(_),
                    ..
                }
            ) {
                add(&mut totals, "identifiedDeaths", 1);
            }
        }
        for state in &self.states {
            state.change.count(&mut totals);
        }
        for &name in EVENTS.iter().chain(SNAPSHOTS).chain(ABSENT) {
            totals.entry(name).or_default();
        }
        totals
    }

    fn coverage(&self, counts: &Counters, tracks: usize) -> BTreeMap<&'static str, &'static str> {
        let flagged = |keys: &[&str]| {
            keys.iter()
                .any(|key| self.diagnostics.get(key).is_some_and(|&v| v > 0))
        };
        let mut layers = BTreeMap::new();
        for (&key, &count) in counts {
            let status = match key {
                "identifiedDeaths" => continue,
                "players" if flagged(&["ambiguousPawns"]) => "partial",
                "blind" if flagged(&["missingBlindUpdates"]) => "unavailable",
                "blind" if flagged(&["openBlind", "unassignedBlind", "unknownBlindClass"]) => {
                    "partial"
                }
                "shot" if flagged(&["missingLocationPlays"]) => "unavailable",
                "shot"
                    if flagged(&[
                        "unresolvedShooter",
                        "refusedLocationPlay",
                        "unmeasuredLocationProfile",
                    ]) =>
                {
                    "partial"
                }
                "teams" | "loadouts" if count == 0 => "unavailable",
                "ability" if flagged(&["missingCastClock"]) => "unavailable",
                "ability" if flagged(&["unplacedCast"]) => "partial",
                "carry" if flagged(&["unresolvedCarrier"]) => "partial",
                "fuse" if flagged(&["invalidFuse"]) => "partial",
                "progress" if flagged(&["invalidProgress", "invalidDefuseSection"]) => "partial",
                "kill"
                    if flagged(&["unmatchedKillDamage"]) || counts["identifiedDeaths"] < count =>
                {
                    "partial"
                }
                "damage" if flagged(&["unresolvedVictim", "damageWithoutPlayer"]) => "partial",
                "revive" if flagged(&["unknownRevive", "unknownReviver"]) => "partial",
                "respawnPoses" | "movement"
                    if flagged(&[
                        "unknownReset",
                        "resetWithoutTrack",
                        "invalidReset",
                        "resetGaps",
                    ]) =>
                {
                    "partial"
                }
                _ if count == 0 && (SNAPSHOTS.contains(&key) || ABSENT.contains(&key)) => {
                    "unavailable"
                }
                _ if count == 0 => "empty",
                "movement" if flagged(&["invalidPose"]) || tracks as u64 != counts["players"] => {
                    "partial"
                }
                "teams" if count < counts["players"] => "partial",
                "loadouts" if count < counts["players"] * counts["rounds"] => "partial",
                "rounds" if self.rounds.iter().any(|r| r.live.is_none()) => "partial",
                "planting" | "defusing" | "drop" | "armor" | "armorType" | "weapon"
                | "regenPool" | "equippedSlot" | "magazineAmmo" | "reserveAmmo" | "reloading" => {
                    "partial"
                }
                _ => "present",
            };
            layers.insert(key, status);
        }
        layers.insert("identifiedDeaths", layers["kill"]);
        layers
    }

    pub fn bundle(
        mut self,
        players: Vec<Player>,
        tracks: Vec<Track>,
        replay: &ReplaySummary,
        hz: u16,
    ) -> Bundle {
        // Independent builders can emit several writes on one source row.
        // Stable sorting also preserves their insertion order within a tie.
        self.states.sort_by_key(|row| (row.t, row.order));
        self.events.sort_by_key(|row| (row.t, row.order));
        let counts = self.totals(&players, &tracks);
        let layers = self.coverage(&counts, tracks.len());
        let mut manifest = Counters::from([
            ("packets", replay.packets.into()),
            ("frames", replay.frames.into()),
            ("replay_data_chunks", replay.replay_data_chunks),
            ("decode_errors", replay.decode_error_count),
        ]);
        if let Ok(ms) = u64::try_from(replay.metadata.info.length_in_ms) {
            manifest.insert("duration_ms", ms);
        }
        let build = BuildId::for_branch(&replay.metadata.header.replay_version.branch);
        Bundle {
            format: "vrfview",
            version: 1,
            map: level(replay),
            players,
            rounds: self.rounds,
            tracks,
            states: self.states,
            events: self.events,
            provenance: Provenance {
                source: "vrfkit",
                projection: "native",
                build: build.map(BuildId::branch),
                vrfkit_version: env!("CARGO_PKG_VERSION"),
                redacted: true,
                sample_hz: hz,
                notes: [
                    "Main stream only. Player labels and numbers are local to this recording.",
                    "States reflect transmitted changes. A missing observation does not imply a zero balance.",
                    "Ability times are estimates where the reported phase and buy end share an origin.",
                ],
                counts,
                tables: Counters::from([
                    ("fields", replay.field_rows),
                    ("actors", replay.actor_rows),
                    ("movement", replay.movement_rows),
                    ("events", replay.event_chunks),
                ]),
                diagnostics: self.diagnostics,
                layers,
                manifest,
            },
        }
    }
}
