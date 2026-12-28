//! Match the full FEffectID and receiver. Command clocks compare to an
//! actual array endpoint and are never used to select among rival IDs.
use super::commands::{Candidates, Collector, Cue, Identity};
use crate::gameplay::{actors::Actors, blinds, counters::Position};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Command {
    pub first: Position,
    pub last_row: u64,
    /// A literal negative stop clock is distinct from an omitted timestamp.
    pub movement_time: Option<f32>,
    /// For blinds only. A stop compares to the separately computed nominal expiry.
    pub difference_ticks: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct BlindLink {
    pub lifetime: usize,
    pub verified_causer: bool,
    pub play: Option<Command>,
    pub stop: Option<Command>,
    /// Sole FinalLocation parameter of the accepted play. This is not a hit position.
    pub final_location: Option<[f64; 3]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Rule {
    config: &'static str,
    effect: &'static str,
    causers: &'static [&'static str],
}

macro_rules! rule {
    ($prefix:literal, $config:literal, $effect:literal, $($class:literal),+) => {
        Rule{
            config:concat!("/Game/Characters/", $prefix, "/BlindConfig_", $config, "_Flash"),
            effect:concat!("/Game/Characters/", $prefix, "/FXC_", $effect),
            causers:&[$(concat!("/Game/Characters/", $prefix, "/", $class, ".", $class, "_C")),+],
        }
    };
}

const RULES: &[Rule] = &[
    rule!(
        "Guide/S0/Ability_E",
        "Guide_E",
        "Guide_E_HawkFlash_Blinded",
        "GameObject_Guide_E_HawkFlash_FlashSource"
    ),
    rule!(
        "Stealth/S0/Ability_4",
        "Stealth_4",
        "Stealth_4_Blinded",
        "Pawn_Stealth_4_Decoy_V2"
    ),
    rule!(
        "Phoenix/S0/Ability_E/Production",
        "Phoenix_E",
        "Phoenix_E_Blinded_Production",
        "Projectile_Phoenix_E_FlareCurve_Synced",
        "Projectile_Phoenix_E_FlareCurve_Synced_Right"
    ),
    rule!(
        "Stealth/S0/Ability_Q",
        "Stealth_Q",
        "Stealth_Q_Blinded",
        "Projectile_Stealth_Q_BounceFlash"
    ),
    rule!(
        "Breach/S0/Ability_Q",
        "Breach_Q",
        "Breach_Q_Blind",
        "Projectile_Breach_Q_ThroughWalls_Flash"
    ),
    rule!(
        "Grenadier/S0/Ability_4",
        "Grenadier",
        "Grenadier_Flash_Blinded",
        "Projectile_C_Grenadier_Flash",
        "Projectile_C_Grenadier_Flash_Underhand"
    ),
    rule!(
        "Paprika/S0/Ability_Q",
        "Paprika_Q",
        "Paprika_Q_Blinded",
        "Projectile_Paprika_Q_RedirectFlash",
        "Projectile_Paprika_Q_RedirectFlash_Underhand"
    ),
    rule!(
        "Nox/S0/Ability_E",
        "Nox",
        "Nox_Flash_Blinded",
        "GameObject_Nox_StealthingTrap_Flash_2"
    ),
];
impl Rule {
    pub fn config(path: &str) -> Option<Self> {
        RULES.iter().copied().find(|r| r.config == path)
    }
    pub fn effect(path: &str) -> Option<Self> {
        RULES.iter().copied().find(|r| r.effect == path)
    }
}

fn tick(t: f32) -> Option<i64> {
    let n = f64::from(t) * 128.;
    (n.fract() == 0. && (0.0..=f64::from(u32::MAX)).contains(&n)).then_some(n as i64)
}

impl Command {
    fn before(&self, at: Position, entry: &blinds::Lifetime) -> bool {
        let p = self.first.source;
        p.time_ms == at.source.time_ms
            && p.packet_id < at.source.packet_id
            && self.last_row < at.field_row_ordinal
            && p.actor_net_guid == entry.first.source.actor_net_guid
            && p.channel_index == entry.first.source.channel_index
    }
}

impl BlindLink {
    fn corroborate(&mut self, c: &Candidates, rule: Rule, e: &blinds::Lifetime) {
        let Some(a) = c.anchor else {
            return;
        };
        let v = e.values;
        let key = Identity {
            id: v.effect_id,
            source: v.source_id,
            local: v.local,
            transient: v.transient,
        };
        if c.plays != 1
            || c.initial != 0
            || c.client != 0
            || a.initial
            || a.key != key
            || a.cue != Cue::Blind(rule)
            || !a.point.before(e.first, e)
        {
            return;
        }
        let Some(start) = tick(v.start_net_movement_time) else {
            return;
        };
        let mut play = a.point;
        if let Some(t) = play.movement_time {
            let Some(n) = tick(t) else {
                return;
            };
            play.difference_ticks = Some(n - start);
        }
        self.play = Some(play);
        self.final_location = a.location;
        let (Some(end), Some(s)) = (e.end, c.commands.first()) else {
            return;
        };
        let mut stop = s.point;
        if c.stops != 1
            || s.code.is_some()
            || s.key != key
            || !stop.before(end, e)
            || stop.first.source.object_net_guid != play.first.source.object_net_guid
            || !e.first.precedes(stop.first)
            || stop.first.source.time_ms <= e.first.source.time_ms
            || stop.first.source.packet_id <= e.first.source.packet_id
        {
            return;
        }
        let Some(t) = stop.movement_time else {
            return;
        };
        if t != -1. {
            let Some(n) = tick(t) else {
                return;
            };
            let duration = (128. * f64::from(v.initial_duration)).ceil();
            if !(0.0..=f64::from(u32::MAX)).contains(&duration) {
                return;
            }
            stop.difference_ticks = Some(n - start - duration as i64);
        }
        self.stop = Some(stop);
    }
}

impl Collector {
    pub fn blind_links(&self, history: &blinds::History, actors: &Actors) -> Vec<BlindLink> {
        let mut uses = BTreeMap::<i64, usize>::new();
        for e in history.lifetimes() {
            *uses.entry(e.values.effect_id).or_default() += 1;
        }
        history
            .lifetimes()
            .iter()
            .enumerate()
            .map(|(lifetime, e)| {
                let mut link = BlindLink {
                    lifetime,
                    verified_causer: false,
                    play: None,
                    stop: None,
                    final_location: None,
                };
                let Some(&Some(rule)) = self.configs.get(&e.values.blind_config_net_guid) else {
                    return link;
                };
                link.verified_causer =
                    actors
                        .get(e.values.causing_actor_net_guid)
                        .is_some_and(|a| {
                            a.active(e.first.source) && rule.causers.contains(&a.class.as_ref())
                        });
                if link.verified_causer && uses.get(&e.values.effect_id) == Some(&1) {
                    if let Some(c) = self.effects.get(&e.values.effect_id) {
                        link.corroborate(c, rule, e);
                    }
                }
                link
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::commands::{Anchor, Stop};
    use super::*;
    use crate::{gameplay::tests::declaration, wire::EffectSource};

    fn position(row: u64, time: u32, packet: u32, obj: u32) -> Position {
        let mut f = declaration(packet, 2, 0);
        f.time_ms = time;
        f.object_net_guid = Some(obj);
        Position::new(&f, row)
    }

    fn samples() -> (blinds::Lifetime, Candidates) {
        let first = position(10, 100, 2, 6);
        let e = blinds::Lifetime {
            values: blinds::Values {
                blind_id: 10,
                source_id: EffectSource::IndexedZero,
                effect_id: 22,
                local: false,
                transient: false,
                initial_duration: 0.5,
                start_net_movement_time: 0.25,
                blind_config_net_guid: 9,
                causing_actor_net_guid: 4,
            },
            causing_class: None,
            first,
            first_index: 0,
            inherited_from: None,
            last: first,
            last_index: 0,
            moves: 0,
            causer_clear: None,
            end: Some(position(30, 600, 4, 6)),
        };
        let key = Identity {
            id: 22,
            source: EffectSource::IndexedZero,
            local: false,
            transient: false,
        };
        let anchor = Anchor {
            point: Command {
                first: position(1, 100, 1, 8),
                last_row: 9,
                movement_time: Some(0.25),
                difference_ticks: None,
            },
            key,
            cue: Cue::Blind(RULES[0]),
            location: Some([1., 2., 3.]),
            initial: false,
            timestamp: None,
            actor_context: None,
            duration: None,
        };
        let stop = Stop {
            point: Command {
                first: position(20, 600, 3, 8),
                last_row: 29,
                movement_time: Some(0.75),
                difference_ticks: None,
            },
            key,
            code: None,
        };
        (
            e,
            Candidates {
                plays: 1,
                stops: 1,
                anchor: Some(anchor),
                commands: vec![stop],
                ..Default::default()
            },
        )
    }
    fn link(e: &blinds::Lifetime, c: &Candidates) -> BlindLink {
        let mut l = BlindLink {
            lifetime: 0,
            verified_causer: true,
            play: None,
            stop: None,
            final_location: None,
        };
        l.corroborate(c, RULES[0], e);
        l
    }

    #[test]
    fn observed_departure_has_independent_play_and_stop_clocks() {
        let (mut e, mut c) = samples();
        let out = link(&e, &c);
        assert_eq!(out.play.unwrap().difference_ticks, Some(0));
        assert_eq!(out.final_location, Some([1., 2., 3.]));
        assert_eq!(out.stop.unwrap().difference_ticks, Some(0));
        c.commands[0].point.movement_time = Some(-1.);
        assert_eq!(link(&e, &c).stop.unwrap().difference_ticks, None);
        c.commands[0].point.movement_time = Some(0.76);
        assert!(link(&e, &c).stop.is_none());
        c.commands[0].point.movement_time = Some(0.75);
        e.end = None;
        assert!(link(&e, &c).stop.is_none());
    }

    #[test]
    fn competing_or_cross_stream_commands_cannot_correlate() {
        for n in 0..8 {
            let (e, mut c) = samples();
            let a = c.anchor.as_mut().unwrap();
            match n {
                0 => c.plays += 1,
                1 => c.initial += 1,
                2 => c.client += 1,
                3 => a.key.transient = true,
                4 => a.point.first.source.packet_id = 2,
                5 => a.point.first.source.channel_index = 12,
                6 => a.point.last_row = 10,
                _ => a.cue = Cue::Stealth,
            }
            let l = link(&e, &c);
            assert!(l.play.is_none() && l.stop.is_none() && l.final_location.is_none());
        }
        for n in 0..6 {
            let (e, mut c) = samples();
            let s = &mut c.commands[0];
            match n {
                0 => c.stops += 1,
                1 => s.code = Some(1),
                2 => s.point.first.source.object_net_guid = Some(12),
                3 => s.key.id += 1,
                4 => s.point.first.source.time_ms += 1,
                _ => s.point.first.source.actor_net_guid = 12,
            }
            let l = link(&e, &c);
            assert!(l.play.is_some() && l.stop.is_none());
        }
    }
}
