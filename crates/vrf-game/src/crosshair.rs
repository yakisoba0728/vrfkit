#![forbid(unsafe_code)]

//! Opt-in reconstruction of replicated PlayerState crosshairs.
//!
//! The wire order and class defaults follow
//! [ValorantReplayParser](https://github.com/michel-giehl/ValorantReplayParser/tree/df428f6ca4ce050589f77ff0cbb545787440f341/src/Replay.Valorant/Crosshair).
//! Sparse changes are merged in physical order, independently for each player.
//! A missing update leaves the previous snapshot intact. A player who never
//! sends a crosshair has no entry in the history.
//!
//! The returned replay summary, account subjects and user-written profile
//! names are private. Use [CrosshairHistory::to_redacted_json] for sharing.
//!
//! ```
//! #![forbid(unsafe_code)]
//! # let bytes = vrf_testkit::replay_preamble();
//! let history = vrf_game::crosshair::read(&bytes)?.value;
//! for update in &history.updates {
//!     if !update.is_partial && !update.settings.is_unset() {
//!         let code = update.settings.to_share_code();
//!         assert!(code.contains(";P;"));
//!     }
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod observer;
mod report;
mod share;
mod wire;

use crate::Subject;
use std::{collections::BTreeMap, fmt};

pub use observer::{CrosshairObserver, Error};
pub use wire::WireLayout;

/// An Unreal color in logical RGBA order. The wire carries B, G, R, A.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CrosshairColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl CrosshairColor {
    pub const WHITE: Self = Self {
        r: 255,
        g: 255,
        b: 255,
        a: 255,
    };
    pub const BLACK: Self = Self {
        r: 0,
        g: 0,
        b: 0,
        a: 255,
    };

    pub fn to_rgba_hex(self) -> String {
        format!("{:02X}{:02X}{:02X}{:02X}", self.r, self.g, self.b, self.a)
    }

    pub fn to_rgb_hex(self) -> String {
        format!("{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }
}

impl Default for CrosshairColor {
    fn default() -> Self {
        Self::WHITE
    }
}

/// One group of four arms, either inner or outer.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LineCrosshairSectionSettings {
    pub line_thickness: f32,
    pub line_length: f32,
    pub line_length_vertical: f32,
    pub allow_vert_scaling: bool,
    pub line_offset: f32,
    pub show_movement_error: bool,
    pub show_shooting_error: bool,
    pub show_min_error: bool,
    pub opacity: f32,
    pub show_lines: bool,
    pub firing_error_scale: f32,
    pub movement_error_scale: f32,
}

/// A primary, aim-down-sights or focus-mode crosshair.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineCrosshairSettings {
    pub color: CrosshairColor,
    pub color_custom: CrosshairColor,
    pub use_custom_color: bool,
    pub has_outline: bool,
    pub outline_thickness: f32,
    pub outline_color: CrosshairColor,
    pub outline_opacity: f32,
    pub center_dot_size: f32,
    pub center_dot_opacity: f32,
    pub display_center_dot: bool,
    pub fade_crosshair_with_firing_error: bool,
    pub show_spectated_player_crosshair: bool,
    pub hide_crosshair: bool,
    /// Present on the 11.06 through 11.10 wire.
    pub touch_crosshair_highlight_enabled: bool,
    /// Present on the 11.06 through 11.10 wire.
    pub touch_crosshair_highlight_color: CrosshairColor,
    pub fix_min_error_across_weapons: bool,
    pub inner_lines: LineCrosshairSectionSettings,
    pub outer_lines: LineCrosshairSectionSettings,
}

impl Default for LineCrosshairSettings {
    fn default() -> Self {
        Self {
            color: CrosshairColor::WHITE,
            color_custom: CrosshairColor::WHITE,
            use_custom_color: false,
            has_outline: false,
            outline_thickness: 0.0,
            outline_color: CrosshairColor::BLACK,
            outline_opacity: 0.0,
            center_dot_size: 0.0,
            center_dot_opacity: 0.0,
            display_center_dot: false,
            fade_crosshair_with_firing_error: false,
            show_spectated_player_crosshair: false,
            hide_crosshair: false,
            touch_crosshair_highlight_enabled: false,
            touch_crosshair_highlight_color: CrosshairColor::WHITE,
            fix_min_error_across_weapons: false,
            inner_lines: LineCrosshairSectionSettings::default(),
            outer_lines: LineCrosshairSectionSettings::default(),
        }
    }
}

/// The sniper scope has its own center dot.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SniperCrosshairSettings {
    pub center_dot_color: CrosshairColor,
    pub center_dot_color_custom: CrosshairColor,
    pub use_custom_center_dot_color: bool,
    pub center_dot_size: f32,
    pub center_dot_opacity: f32,
    pub display_center_dot: bool,
}

/// A complete snapshot of FCrosshairSettings. The replicated class defaults
/// have zero numbers, false flags, white user colors and black outlines.
/// The game uses separate defaults when importing a share code.
#[derive(Clone, Default, PartialEq)]
pub struct CrosshairSettings {
    pub primary: LineCrosshairSettings,
    pub ads: LineCrosshairSettings,
    pub focus_mode: LineCrosshairSettings,
    pub sniper: SniperCrosshairSettings,
    pub use_primary_crosshair_for_ads: bool,
    pub use_primary_crosshair_for_focus_mode: bool,
    pub use_custom_crosshair_on_all_primary: bool,
    pub use_advanced_options: bool,
    pub scale_to_resolution: bool,
    /// Private, arbitrary player-supplied text.
    pub profile_name: String,
}

impl CrosshairSettings {
    /// True when every member equals its pre-replication default.
    pub fn is_unset(&self) -> bool {
        self == &Self::default()
    }
}

impl fmt::Debug for CrosshairSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CrosshairSettings")
            .field("primary", &self.primary)
            .field("ads", &self.ads)
            .field("focus_mode", &self.focus_mode)
            .field("sniper", &self.sniper)
            .field("profile_name", &"<redacted>")
            .finish_non_exhaustive()
    }
}

/// A merged snapshot at a sparse write. Snapshots own their values.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct CrosshairUpdate {
    pub time_ms: u32,
    /// Zero-based physical packet ID from the main stream.
    pub packet_index: u32,
    pub player_state_net_guid: u32,
    /// Replay-local, zero-based slot in order of first crosshair update.
    pub player_slot: usize,
    /// Private account identity when known at this update.
    pub subject: Option<Subject>,
    pub settings: CrosshairSettings,
    /// Largest number of incompatible declarations in a merged block.
    /// Holes in sparse tables do not count as mismatches.
    pub unmatched_leaf_count: u32,
    /// Stays true after unmatched declarations or rejected payloads.
    pub is_partial: bool,
    pub wire_layout: WireLayout,
}

/// Updates in physical order and the last snapshot for each PlayerState GUID.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct CrosshairHistory {
    pub updates: Vec<CrosshairUpdate>,
    pub final_settings: BTreeMap<u32, CrosshairSettings>,
}

pub use CrosshairHistory as History;
pub use CrosshairObserver as Builder;
history!(vrf_engine::Routes::NONE);
