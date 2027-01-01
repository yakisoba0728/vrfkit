#![forbid(unsafe_code)]

use super::VoiceCosmeticsReport;
use std::fmt::Write;
use vrf_base::json::{Optional as Opt, ascii};

// Field names are literals. Only game asset labels and paths cross the
// string boundary, and both go through the shared JSON escaping routine.
macro_rules! object {
    ($out:ident, $key:ident = $value:expr $(, $k:ident = $v:expr)* $(,)?) => {{
        write!($out, concat!("{{\"", stringify!($key), "\":{}" $(, ",\"", stringify!($k), "\":{}")*, "}}"),
            $value $(, $v)*).unwrap();
    }};
}

fn array<T>(out: &mut String, rows: &[T], write_row: impl Fn(&mut String, &T)) {
    out.push('[');
    for (i, row) in rows.iter().enumerate() {
        if i != 0 {
            out.push(',');
        }
        write_row(out, row);
    }
    out.push(']');
}

impl VoiceCosmeticsReport {
    /// Deterministic ASCII JSON with a final newline. Enum strings use
    /// their Rust variant names. Missing values are null.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{\"counts\":");
        let c = &self.counts;
        object!(
            out,
            voice_lines = c.voice_lines,
            team_voice_lines = c.team_voice_lines,
            notifications = c.notifications,
            killed_enemy = c.killed_enemy,
            death_reactions = c.death_reactions,
            alarms = c.alarms,
            cosmetics = c.cosmetics,
            weapon_skins = c.weapon_skins,
            melee_skins = c.melee_skins,
            finishers = c.finishers,
            finisher_triggers = c.finisher_triggers,
            sprays = c.sprays,
            flex = c.flex,
            emotes = c.emotes,
            buddies = c.buddies,
            other = c.other,
        );
        out.push_str(",\"voice_lines\":");
        array(&mut out, &self.voice_lines, |out, v| {
            object!(
                out,
                round_number = Opt(v.round_number),
                time_ms = v.time_ms,
                packet_id = v.packet_id,
                speaker_actor_guid = v.speaker_actor_guid,
                speaker_player = Opt(v.speaker_player),
                audience = format_args!("\"{:?}\"", v.audience),
                event_guid = v.event_guid,
                vo_label = Opt(v.vo_label.as_deref().map(ascii)),
                wait_on_character = Opt(v.wait_on_character),
                priority = v.priority,
                random_seed = v.random_seed,
                to_self = Opt(v.to_self),
                to_allies = Opt(v.to_allies),
                to_enemies = Opt(v.to_enemies),
                to_specific_allies = Opt(v.to_specific_allies),
                waits_on_announcer = Opt(v.waits_on_announcer),
                queue_timeout = Opt(v.queue_timeout.filter(|x| x.is_finite())),
                must_be_in_range_to_start =
                    Opt(v.must_be_in_range_to_start.filter(|x| x.is_finite())),
                initial_delay = Opt(v.initial_delay.filter(|x| x.is_finite())),
                switch_count = Opt(v.switch_count),
                specific_allies = format_args!("{:?}", v.specific_allies),
            );
        });
        out.push_str(",\"notifications\":");
        array(&mut out, &self.notifications, |out, n| {
            object!(
                out,
                round_number = Opt(n.round_number),
                time_ms = n.time_ms,
                packet_id = n.packet_id,
                actor_guid = n.actor_guid,
                character_guid = n.character_guid,
                player = Opt(n.player),
                kind = format_args!("\"{:?}\"", n.kind),
                killed_character = Opt(n.killed_character),
                multikill_level = Opt(n.multikill_level),
            );
        });
        out.push_str(",\"cosmetics\":");
        array(&mut out, &self.cosmetics, |out, item| {
            object!(
                out,
                round_number = Opt(item.round_number),
                time_ms = item.time_ms,
                packet_id = item.packet_id,
                actor_guid = item.actor_guid,
                category = format_args!("\"{:?}\"", item.category),
                source = format_args!("\"{:?}\"", item.source),
                asset_path = Opt(item.asset_path.as_deref().map(ascii)),
                owner_player = Opt(item.owner_player),
            );
        });
        out.push_str("}\n");
        out
    }
}
