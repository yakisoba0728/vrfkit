#![forbid(unsafe_code)]

//! Version-zero profile codes use the importer's defaults. The keys and
//! bounds follow the public [crosshair code table](https://livecounts.nl/valorant-crosshair-generator/).
use super::{
    CrosshairColor, CrosshairSettings, LineCrosshairSectionSettings, LineCrosshairSettings,
    SniperCrosshairSettings,
};
use std::fmt::{Display, Write};

impl CrosshairSettings {
    /// Encode the active crosshair as a VALORANT version-zero profile code.
    /// General overrides precede P. Advanced profiles can also include distinct
    /// ADS (A) and sniper (S) settings. Numbers are bounded to the import
    /// controls and decimal sliders are rounded to three places.
    ///
    /// Profile names, focus mode, touch highlighting, outline color, minimum
    /// error display and resolution scaling have no standard share-code key.
    /// A hidden crosshair is represented by disabling its dot and both lines.
    pub fn to_share_code(&self) -> String {
        let mut code = Code(String::from("0"));
        let separate_ads = self.use_advanced_options && !self.use_primary_crosshair_for_ads;
        if separate_ads {
            code.0.push_str(";p;0");
        }
        if self.use_custom_crosshair_on_all_primary {
            code.0.push_str(";c;1");
        }
        if self.use_advanced_options {
            code.0.push_str(";s;1");
        }
        code.0.push_str(";P");
        code.profile(&self.primary, true);
        if separate_ads {
            code.0.push_str(";A");
            code.profile(&self.ads, false);
        }
        if self.use_advanced_options {
            code.0.push_str(";S");
            code.sniper(&self.sniper);
        }
        code.0
    }
}

struct Code(String);

impl Code {
    fn pair(&mut self, key: &str, value: impl Display) {
        write!(self.0, ";{key};{value}").expect("string output");
    }

    fn flag(&mut self, key: &str, value: bool, default: bool) {
        if value != default {
            self.pair(key, u8::from(value));
        }
    }

    fn pixels(&mut self, key: &str, value: f32, default: u8, min: u8, max: u8) {
        let value = (value.round() as u8).clamp(min, max);
        if value != default {
            self.pair(key, value);
        }
    }

    fn slider(&mut self, key: &str, value: f32, default: f32, max: f32) {
        let value = (value.max(0.0).min(max) * 1000.0).round() / 1000.0;
        if value != default {
            self.pair(key, if value == 0.0 { 0.0 } else { value });
        }
    }

    fn color(
        &mut self,
        preset: CrosshairColor,
        custom: CrosshairColor,
        use_custom: bool,
        key: &str,
    ) {
        let index = match [preset.r, preset.g, preset.b] {
            [255, 255, 255] => 0,
            [0, 255, 0] => 1,
            [127, 255, 0] => 2,
            [223, 255, 0] => 3,
            [255, 255, 0] => 4,
            [0, 255, 255] => 5,
            [255, 0, 255] => 6,
            [255, 0, 0] => 7,
            _ => 8,
        };
        // Preserve a non-palette color as a custom one. The sniper scope
        // uses t for its RGBA value, while P and A use u.
        if use_custom || index == 8 || preset.a != 255 {
            self.pair("c", 8);
            self.pair(key, if use_custom { custom } else { preset }.to_rgba_hex());
            self.pair("b", 1);
        } else {
            self.pair("c", index);
            if custom != CrosshairColor::WHITE {
                self.pair(key, custom.to_rgba_hex());
            }
        }
    }

    fn profile(&mut self, profile: &LineCrosshairSettings, primary: bool) {
        self.color(
            profile.color,
            profile.color_custom,
            profile.use_custom_color,
            "u",
        );
        self.flag("h", profile.has_outline, true);
        if profile.has_outline {
            self.pixels("t", profile.outline_thickness, 1, 1, 6);
            self.slider("o", profile.outline_opacity, 0.5, 1.0);
        }
        if profile.display_center_dot && !profile.hide_crosshair {
            self.pair("d", 1);
            self.pixels("z", profile.center_dot_size, 2, 1, 6);
            self.slider("a", profile.center_dot_opacity, 1.0, 1.0);
        }
        if primary {
            self.flag("f", profile.fade_crosshair_with_firing_error, true);
            self.flag("s", profile.show_spectated_player_crosshair, true);
        }
        self.flag("m", profile.fix_min_error_across_weapons, false);
        self.lines(&profile.inner_lines, false, profile.hide_crosshair);
        self.lines(&profile.outer_lines, true, profile.hide_crosshair);
    }

    fn lines(&mut self, lines: &LineCrosshairSectionSettings, outer: bool, hidden: bool) {
        let key = |inner, outer_key| if outer { outer_key } else { inner };
        if !lines.show_lines || hidden {
            self.pair(key("0b", "1b"), 0);
            return;
        }
        let (length, limit, offset, max_offset, opacity) = if outer {
            (2, 10, 10, 40, 0.35)
        } else {
            (6, 20, 3, 20, 0.8)
        };
        self.pixels(key("0t", "1t"), lines.line_thickness, 2, 0, 10);
        self.pixels(key("0l", "1l"), lines.line_length, length, 0, limit);
        if lines.allow_vert_scaling {
            self.pixels(
                key("0v", "1v"),
                lines.line_length_vertical,
                length,
                0,
                limit,
            );
            self.pair(key("0g", "1g"), 1);
        }
        self.pixels(key("0o", "1o"), lines.line_offset, offset, 0, max_offset);
        self.slider(key("0a", "1a"), lines.opacity, opacity, 1.0);
        self.flag(key("0m", "1m"), lines.show_movement_error, outer);
        self.flag(key("0f", "1f"), lines.show_shooting_error, true);
        if lines.show_movement_error {
            self.slider(key("0s", "1s"), lines.movement_error_scale, 1.0, 3.0);
        }
        if lines.show_shooting_error {
            self.slider(key("0e", "1e"), lines.firing_error_scale, 1.0, 3.0);
        }
    }

    fn sniper(&mut self, sniper: &SniperCrosshairSettings) {
        if !sniper.display_center_dot {
            self.pair("d", 0);
            return;
        }
        self.color(
            sniper.center_dot_color,
            sniper.center_dot_color_custom,
            sniper.use_custom_center_dot_color,
            "t",
        );
        self.slider("s", sniper.center_dot_size, 1.0, 4.0);
        self.slider("o", sniper.center_dot_opacity, 0.75, 1.0);
    }
}
