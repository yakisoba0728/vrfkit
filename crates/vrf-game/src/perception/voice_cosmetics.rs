#![forbid(unsafe_code)]

//! Opt-in main-stream voice requests, notifications and cosmetic observations.
//!
//! Each player is a replay-local PlayerState NetGUID. Unresolved ownership and
//! times outside declared round windows stay absent. A request does not prove
//! playback, and a loadout write does not establish weapon use. No audio,
//! account identifiers, switch strings or free-form player text are exported.
//!
//! ```
//! #![forbid(unsafe_code)]
//! use vrf_game::voice_cosmetics::read_voice_cosmetics;
//! # let bytes = vrf_testkit::Replay::new(vrf_testkit::Build::V1311).finish();
//! let report = read_voice_cosmetics(&bytes)?;
//! assert_eq!(report.counts.voice_lines, report.voice_lines.len());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
mod assets;
mod capture;
mod json;
mod voice;

pub(crate) use capture::Builder;

use crate::MatchError;
use std::io::{Read, Seek};
use vrf_decode::{Route, Routes};
use vrf_engine::{ReadError, ReplayReader};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Audience {
    Team,
    All,
    AttackerAnnouncer,
    DefenderAnnouncer,
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct VoiceLineEvent {
    pub round_number: Option<u32>,
    pub time_ms: u32,
    pub packet_id: u32,
    /// The owning actor (game state for announcer components).
    pub speaker_actor_guid: u32,
    pub speaker_player: Option<u32>,
    pub audience: Audience,
    pub event_guid: u32,
    /// Wwise event name if the static asset and its package agree.
    pub vo_label: Option<String>,
    /// A character to wait for, independent of the speaker.
    pub wait_on_character: Option<u32>,
    pub priority: u8,
    pub random_seed: i32,
    pub to_self: Option<bool>,
    pub to_allies: Option<bool>,
    pub to_enemies: Option<bool>,
    pub to_specific_allies: Option<bool>,
    pub waits_on_announcer: Option<bool>,
    pub queue_timeout: Option<f64>,
    pub must_be_in_range_to_start: Option<f64>,
    pub initial_delay: Option<f64>,
    pub switch_count: Option<u32>,
    pub specific_allies: Vec<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum KillNotifyKind {
    NotifyKilledEnemy,
    DeathReaction,
    SoundTheAlarm,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct KillNotifyEvent {
    pub round_number: Option<u32>,
    pub time_ms: u32,
    pub packet_id: u32,
    /// RPC receiver. For alarms the receiver is the game state.
    pub actor_guid: u32,
    /// Killer, reacting character or alarm caller, respectively.
    pub character_guid: u32,
    pub player: Option<u32>,
    pub kind: KillNotifyKind,
    pub killed_character: Option<u32>,
    pub multikill_level: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CosmeticCategory {
    WeaponSkin,
    MeleeSkin,
    Finisher,
    Spray,
    Flex,
    Emote,
    Buddy,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CosmeticSource {
    /// One skin or non-null buddy per slot in each SelectedV2 snapshot.
    Selection,
    /// First open of a cosmetic actor, excluding dormancy wakes.
    Spawn,
    /// First true KillData flag for a kill. No asset is implied.
    KillTrigger,
    InspectCancelled,
    SkinUpdate,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct CosmeticEvent {
    pub round_number: Option<u32>,
    pub time_ms: u32,
    pub packet_id: u32,
    pub actor_guid: u32,
    pub category: CosmeticCategory,
    pub source: CosmeticSource,
    pub asset_path: Option<String>,
    /// Loadout snapshots can precede the player state open. Their ownership
    /// uses unique whole-replay PlayerInfo and verified controller links.
    pub owner_player: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct VoiceCosmeticsCounts {
    pub voice_lines: usize,
    pub team_voice_lines: usize,
    pub notifications: usize,
    pub killed_enemy: usize,
    pub death_reactions: usize,
    pub alarms: usize,
    pub cosmetics: usize,
    pub weapon_skins: usize,
    pub melee_skins: usize,
    /// Includes both kill flags and independent finisher actor spawns.
    pub finishers: usize,
    pub finisher_triggers: usize,
    pub sprays: usize,
    pub flex: usize,
    pub emotes: usize,
    pub buddies: usize,
    pub other: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct VoiceCosmeticsReport {
    pub voice_lines: Vec<VoiceLineEvent>,
    pub notifications: Vec<KillNotifyEvent>,
    pub cosmetics: Vec<CosmeticEvent>,
    pub counts: VoiceCosmeticsCounts,
}

impl VoiceCosmeticsReport {
    fn count(&mut self) {
        let c = &mut self.counts;
        c.voice_lines = self.voice_lines.len();
        c.team_voice_lines = self
            .voice_lines
            .iter()
            .filter(|v| v.audience == Audience::Team)
            .count();
        c.notifications = self.notifications.len();
        for n in &self.notifications {
            match n.kind {
                KillNotifyKind::NotifyKilledEnemy => c.killed_enemy += 1,
                KillNotifyKind::DeathReaction => c.death_reactions += 1,
                KillNotifyKind::SoundTheAlarm => c.alarms += 1,
            }
        }
        c.cosmetics = self.cosmetics.len();
        for item in &self.cosmetics {
            use CosmeticCategory::*;
            match item.category {
                WeaponSkin => c.weapon_skins += 1,
                MeleeSkin => c.melee_skins += 1,
                Finisher => c.finishers += 1,
                Spray => c.sprays += 1,
                Flex => c.flex += 1,
                Emote => c.emotes += 1,
                Buddy => c.buddies += 1,
                Other => c.other += 1,
            }
            c.finisher_triggers += usize::from(item.source == CosmeticSource::KillTrigger);
        }
    }
}

pub(crate) fn reader() -> ReplayReader {
    let routes = Routes::grouped_rpcs()
        .union(Routes::GAMEPLAY)
        .union(Routes::only(&[Route::SelectedV2]));
    ReplayReader::new(crate::counts_only().with_routes(routes))
}

pub fn read_voice_cosmetics(bytes: &[u8]) -> Result<VoiceCosmeticsReport, ReadError<MatchError>> {
    Ok(reader().project(bytes, capture::Builder::default())?.value)
}

pub fn read_voice_cosmetics_reader(
    input: impl Read + Seek,
) -> Result<VoiceCosmeticsReport, ReadError<MatchError>> {
    Ok(reader()
        .project_seek(input, capture::Builder::default())?
        .value)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn read_voice_cosmetics_path(
    path: impl AsRef<std::path::Path>,
) -> Result<VoiceCosmeticsReport, ReadError<MatchError>> {
    Ok(crate::paths::project(reader(), path, capture::Builder::default())?.value)
}
