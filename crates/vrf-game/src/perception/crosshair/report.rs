#![forbid(unsafe_code)]

//! Only numeric settings, fixed labels and generated share codes are public.
//! There is deliberately no formatter for free text or account subjects.
use super::{
    CrosshairColor, CrosshairHistory, CrosshairSettings, LineCrosshairSectionSettings,
    LineCrosshairSettings, SniperCrosshairSettings,
};
use std::{
    collections::BTreeMap,
    fmt::{self, Display, Write},
};

impl CrosshairHistory {
    /// A deterministic JSON report ending in LF. Each player entry points
    /// into the ordered updates array. Replay-local slots replace account and
    /// actor IDs. User profile names and replay metadata are omitted entirely.
    pub fn to_redacted_json(&self) -> String {
        let mut text = String::from("{\"updates\":[");
        let mut last = BTreeMap::new();
        for (index, update) in self.updates.iter().enumerate() {
            last.insert(update.player_slot, index);
            if index != 0 {
                text.push(',');
            }
            write!(
                text,
                concat!(
                    "{{\"time_ms\":{},\"packet_index\":{},\"player_slot\":{},",
                    "\"unmatched_leaf_count\":{},\"is_partial\":{},\"wire_layout\":\"{}\",",
                    "\"share_code\":\"{}\",\"settings\":{}}}"
                ),
                update.time_ms,
                update.packet_index,
                update.player_slot,
                update.unmatched_leaf_count,
                update.is_partial,
                update.wire_layout.as_str(),
                update.settings.to_share_code(),
                Public(&update.settings),
            )
            .expect("string output");
        }
        text.push_str("],\"players\":[");
        for (i, (slot, index)) in last.into_iter().enumerate() {
            if i != 0 {
                text.push(',');
            }
            write!(
                text,
                "{{\"player_slot\":{slot},\"last_update_index\":{index}}}"
            )
            .expect("string output");
        }
        text.push_str("]}\n");
        text
    }
}

struct Public<'a, T>(&'a T);

impl Display for Public<'_, f32> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_finite() {
            self.0.fmt(f)
        } else {
            f.write_str("null")
        }
    }
}

impl Display for Public<'_, bool> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Display for Public<'_, CrosshairColor> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\"{}\"", self.0.to_rgba_hex())
    }
}

macro_rules! object {
    ($ty:ty, $first:ident $(, $field:ident)* $(,)?) => {
        impl Display for Public<'_, $ty> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("{")?;
                write!(f, concat!("\"", stringify!($first), "\":{}"), Public(&self.0.$first))?;
                $(write!(f, concat!(",\"", stringify!($field), "\":{}"), Public(&self.0.$field))?;)*
                f.write_str("}")
            }
        }
    };
}

object!(
    CrosshairSettings,
    primary,
    ads,
    focus_mode,
    sniper,
    use_primary_crosshair_for_ads,
    use_primary_crosshair_for_focus_mode,
    use_custom_crosshair_on_all_primary,
    use_advanced_options,
    scale_to_resolution
);
object!(
    LineCrosshairSettings,
    color,
    color_custom,
    use_custom_color,
    has_outline,
    outline_thickness,
    outline_color,
    outline_opacity,
    center_dot_size,
    center_dot_opacity,
    display_center_dot,
    fade_crosshair_with_firing_error,
    show_spectated_player_crosshair,
    hide_crosshair,
    touch_crosshair_highlight_enabled,
    touch_crosshair_highlight_color,
    fix_min_error_across_weapons,
    inner_lines,
    outer_lines
);
object!(
    LineCrosshairSectionSettings,
    line_thickness,
    line_length,
    line_length_vertical,
    allow_vert_scaling,
    line_offset,
    show_movement_error,
    show_shooting_error,
    show_min_error,
    opacity,
    show_lines,
    firing_error_scale,
    movement_error_scale
);
object!(
    SniperCrosshairSettings,
    center_dot_color,
    center_dot_color_custom,
    use_custom_center_dot_color,
    center_dot_size,
    center_dot_opacity,
    display_center_dot
);
