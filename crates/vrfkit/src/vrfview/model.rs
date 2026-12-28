//! Only bundle-local player numbers and allowlisted labels reach these types.

use super::{Counters, count, motion::Track};
use crate::ReplaySummary;
use serde::Serialize;
use std::collections::BTreeMap;

/// Redacted vrfview v1 document. Serialize with serde or [`Self::write_json`].
#[derive(Serialize)]
pub struct Bundle {
    format: &'static str,
    version: u8,
    map: Map,
    players: Vec<Player>,
    rounds: Vec<Round>,
    tracks: Vec<Track>,
    states: Vec<State>,
    events: Vec<Event>,
    provenance: Provenance,
}

#[derive(Serialize)]
struct Map {
    name: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<&'static str>,
}

impl Map {
    fn from_replay(r: &ReplaySummary) -> Self {
        // Never forward arbitrary level names, paths or session URL options.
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
        let url = r
            .metadata
            .header
            .level_names_and_times
            .iter()
            .find_map(|(name, _)| LEVELS.iter().copied().find(|&s| s == name));
        let name = url
            .and_then(|s| s.rsplit('/').next())
            .unwrap_or("Unknown map");
        Self { name, url }
    }
}

#[derive(Serialize)]
pub(super) struct Player {
    pub id: u32,
    pub team: Option<&'static str>,
    pub label: String,
    pub agent: Option<&'static str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Loadout {
    pub p: u32,
    pub primary: Option<&'static str>,
    pub sidearm: Option<&'static str>,
    pub armor_type: Option<&'static str>,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct Round {
    pub number: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_number: Option<u32>,
    #[serde(skip)]
    pub native_start: Option<u32>,
    pub start: u32,
    pub end: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub post: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attack: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub winner: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score_award: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_played_result: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub loadouts: Vec<Loadout>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Change {
    Hp(f64),
    Overheal(f64),
    RegenPool(f64),
    Armor(Option<f64>),
    ArmorType(Option<&'static str>),
    Credits(i32),
    Weapon(Option<&'static str>),
    MagazineAmmo(Option<u32>),
    ReserveAmmo(Option<u32>),
    Reloading(Option<bool>),
    Ult(i32),
    Assists(i32),
    #[serde(untagged)]
    HeldAbility {
        weapon: Option<&'static str>,
        #[serde(rename = "equippedSlot")]
        slot: u8,
    },
}

#[derive(Serialize)]
pub(super) struct State {
    #[serde(skip)]
    pub ordinal: u64,
    pub t: u32,
    pub p: u32,
    #[serde(flatten)]
    pub change: Change,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct Event {
    #[serde(skip)]
    pub ordinal: u64,
    pub t: u32,
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub p: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caster: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effect_agent: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vector: Option<[f64; 3]>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub extra_vectors: Vec<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub projectile_count: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ammo: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub burst: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weapon: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub amount: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub taken: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credit: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hit_region: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zoomed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lethal: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wallbang: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seconds: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section: Option<Option<u8>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Provenance {
    source: &'static str,
    projection: &'static str,
    build: Option<String>,
    vrfkit_version: &'static str,
    redacted: bool,
    sample_hz: u16,
    notes: &'static [&'static str],
    counts: Counters,
    tables: Counters,
    diagnostics: Counters,
    layers: BTreeMap<&'static str, &'static str>,
    manifest: Counters,
}

#[derive(Default)]
pub(super) struct Timeline {
    pub states: Vec<State>,
    pub events: Vec<Event>,
    pub uncertain_lives: Vec<u32>,
    pub rounds: Vec<Round>,
    pub diagnostics: Counters,
}

impl Timeline {
    pub fn state(&mut self, t: u32, ordinal: u64, p: u32, change: Change) {
        self.states.push(State {
            t,
            ordinal,
            p,
            change,
        });
    }

    pub fn finish(
        mut self,
        players: Vec<Player>,
        tracks: Vec<Track>,
        r: &ReplaySummary,
        hz: u16,
    ) -> Bundle {
        self.states.sort_by_key(|s| (s.t, s.ordinal));
        self.events.sort_by_key(|e| (e.t, e.ordinal));
        let mut counts = Counters::from([
            ("players", players.len() as u64),
            ("rounds", self.rounds.len() as u64),
            (
                "teams",
                players.iter().filter(|p| p.team.is_some()).count() as u64,
            ),
            ("movement", tracks.iter().map(Track::len).sum()),
            (
                "respawnPoses",
                tracks.iter().map(Track::respawn_poses).sum(),
            ),
            ("identifiedDeaths", 0),
            (
                "loadouts",
                self.rounds.iter().map(|r| r.loadouts.len() as u64).sum(),
            ),
        ]);
        for e in &self.events {
            count(&mut counts, e.kind, 1);
            if e.kind == "kill" && e.target.is_some() {
                count(&mut counts, "identifiedDeaths", 1);
            }
        }
        for state in &self.states {
            let key = match state.change {
                Change::Hp(_) => "hp",
                Change::Overheal(_) => "overheal",
                Change::RegenPool(_) => "regenPool",
                Change::Armor(Some(_)) => "armor",
                Change::ArmorType(Some(_)) => "armorType",
                Change::Weapon(Some(_)) => "weapon",
                Change::MagazineAmmo(Some(_)) => "magazineAmmo",
                Change::ReserveAmmo(Some(_)) => "reserveAmmo",
                Change::Reloading(Some(_)) => "reloading",
                Change::HeldAbility { weapon, .. } => {
                    if weapon.is_some() {
                        count(&mut counts, "weapon", 1);
                    }
                    "equippedSlot"
                }
                Change::Credits(_) => "credits",
                Change::Ult(_) => "ult",
                Change::Assists(_) => "assists",
                _ => continue,
            };
            count(&mut counts, key, 1);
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
        const UNSUPPORTED: &[&str] = &[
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
        let mut layers = BTreeMap::new();
        let has = |key| self.diagnostics.get(key).is_some_and(|&n| n != 0);
        let reset_loss = has("unknownReset")
            || has("resetWithoutTrack")
            || has("invalidReset")
            || has("resetGaps");
        for key in [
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
        ]
        .into_iter()
        .chain(SNAPSHOTS.iter().copied())
        {
            let n = *counts.entry(key).or_default();
            let status = match key {
                "players" if has("ambiguousPawns") => "partial",
                "blind" if has("missingBlindUpdates") => "unavailable",
                "blind"
                    if has("openBlind") || has("unassignedBlind") || has("unknownBlindClass") =>
                {
                    "partial"
                }
                "shot" if has("missingLocationPlays") => "unavailable",
                "shot"
                    if has("unresolvedShooter")
                        || has("refusedLocationPlay")
                        || has("unmeasuredLocationProfile") =>
                {
                    "partial"
                }
                "teams" | "loadouts" if n == 0 => "unavailable",
                "ability" if has("missingCastClock") => "unavailable",
                "ability" if has("unplacedCast") => "partial",
                "carry" if has("unresolvedCarrier") => "partial",
                "fuse" if has("invalidFuse") => "partial",
                "progress" if has("invalidProgress") || has("invalidDefuseSection") => "partial",
                "kill" if has("unmatchedKillDamage") || counts["identifiedDeaths"] < n => "partial",
                "damage" if has("unresolvedVictim") || has("damageWithoutPlayer") => "partial",
                "revive" if has("unknownRevive") || has("unknownReviver") => "partial",
                "respawnPoses" | "movement" if reset_loss => "partial",
                _ if n == 0 && SNAPSHOTS.contains(&key) => "unavailable",
                _ if n == 0 => "empty",
                "movement" if has("invalidPose") || tracks.len() != players.len() => "partial",
                "teams" if n < players.len() as u64 => "partial",
                "loadouts" if n < players.len() as u64 * self.rounds.len() as u64 => "partial",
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
        for &key in UNSUPPORTED {
            counts.insert(key, 0);
            layers.insert(key, "unavailable");
        }
        let branch = &r.metadata.header.replay_version.branch;
        let mut manifest = Counters::from([
            ("packets", r.packets.into()),
            ("frames", r.frames.into()),
            ("replay_data_chunks", r.replay_data_chunks),
            ("decode_errors", r.decode_error_count),
        ]);
        if let Ok(duration) = u64::try_from(r.metadata.info.length_in_ms) {
            manifest.insert("duration_ms", duration);
        }
        let provenance = Provenance {
            source: "vrfkit",
            projection: "native",
            redacted: true,
            build: vrf_decode::measured_version(branch).map(|_| branch.clone()),
            vrfkit_version: env!("CARGO_PKG_VERSION"),
            sample_hz: hz,
            counts,
            layers,
            manifest,
            diagnostics: self.diagnostics,
            tables: Counters::from([
                ("movement", r.movement_rows),
                ("fields", r.field_rows),
                ("actors", r.actor_rows),
                ("events", r.event_chunks),
            ]),
            notes: &[
                "Main stream only. Player labels and numbers are local to this recording.",
                "States reflect transmitted changes. A missing observation does not imply a zero balance.",
                "Ability times are estimates where the reported phase and buy end share an origin.",
            ],
        };
        Bundle {
            format: "vrfview",
            version: 1,
            map: Map::from_replay(r),
            players,
            rounds: self.rounds,
            tracks,
            states: self.states,
            events: self.events,
            provenance,
        }
    }
}

impl Bundle {
    /// Counts of emitted observations by layer.
    #[must_use]
    pub fn counts(&self) -> &BTreeMap<&'static str, u64> {
        &self.provenance.counts
    }

    /// Per-layer availability as recorded in the bundle's provenance.
    /// A partial layer has observations with missing dimensions or references.
    #[must_use]
    pub fn layers(&self) -> &BTreeMap<&'static str, &'static str> {
        &self.provenance.layers
    }

    /// Quality and omission counters. Absent counters have no observed occurrences.
    #[must_use]
    pub fn diagnostics(&self) -> &BTreeMap<&'static str, u64> {
        &self.provenance.diagnostics
    }

    /// Write one uncompressed UTF-8 JSON document. The caller owns and flushes the writer.
    pub fn write_json(&self, writer: impl std::io::Write) -> serde_json::Result<()> {
        serde_json::to_writer(writer, self)
    }

    #[cfg(feature = "vrfview-gzip")]
    /// Write one newline-terminated JSON document as deterministic gzip.
    /// Check the trailer and flush without embedding a name or timestamp.
    pub fn write_gzip(&self, writer: impl std::io::Write) -> std::io::Result<()> {
        use std::io::{BufWriter, Write};
        let encoder = flate2::GzBuilder::new()
            .mtime(0)
            .operating_system(255)
            .write(writer, flate2::Compression::new(5));
        let mut buffer = BufWriter::with_capacity(64 * 1024, encoder);
        self.write_json(&mut buffer)?;
        writeln!(buffer)?;
        let encoder = buffer.into_inner().map_err(|err| err.into_error())?;
        encoder.finish()?.flush()
    }
}
