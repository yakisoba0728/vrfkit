#![forbid(unsafe_code)]

//! Blind configuration, causing actor and command must all agree. The
//! stop independently corroborates the observed departure of that blind.
use super::commands::{Candidates, Collector, Cue};
use crate::{actors::Actors, blinds, counters::Position};
use std::collections::BTreeMap;
use vrf_decode::continuous_effects::EffectId;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Command {
    pub first: Position,
    pub last_row: u64,
    pub movement_time: Option<f32>,
    pub difference_ticks: Option<i64>,
}
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct BlindLink {
    pub lifetime: usize,
    pub verified_causer: bool,
    pub play: Option<Command>,
    pub stop: Option<Command>,
    pub final_location: Option<[f64; 3]>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Rule {
    config: &'static str,
    effect: &'static str,
    causers: &'static [&'static str],
}
macro_rules! families{
    ($($path:literal,$key:literal,$fx:literal=>[$($class:literal),+];)+)=>{
        const RULES:&[Rule]=&[$(Rule{
            config:concat!("/Game/Characters/",$path,"/BlindConfig_",$key,"_Flash"),
            effect:concat!("/Game/Characters/",$path,"/FXC_",$fx),
            causers:&[$(concat!("/Game/Characters/",$path,"/",$class,".",$class,"_C")),+],
        }),+];
    };
}
families! {
    "Guide/S0/Ability_E","Guide_E","Guide_E_HawkFlash_Blinded"=>["GameObject_Guide_E_HawkFlash_FlashSource"];
    "Stealth/S0/Ability_4","Stealth_4","Stealth_4_Blinded"=>["Pawn_Stealth_4_Decoy_V2"];
    "Phoenix/S0/Ability_E/Production","Phoenix_E","Phoenix_E_Blinded_Production"=>
        ["Projectile_Phoenix_E_FlareCurve_Synced","Projectile_Phoenix_E_FlareCurve_Synced_Right"];
    "Stealth/S0/Ability_Q","Stealth_Q","Stealth_Q_Blinded"=>["Projectile_Stealth_Q_BounceFlash"];
    "Breach/S0/Ability_Q","Breach_Q","Breach_Q_Blind"=>["Projectile_Breach_Q_ThroughWalls_Flash"];
    "Grenadier/S0/Ability_4","Grenadier","Grenadier_Flash_Blinded"=>
        ["Projectile_C_Grenadier_Flash","Projectile_C_Grenadier_Flash_Underhand"];
    "Paprika/S0/Ability_Q","Paprika_Q","Paprika_Q_Blinded"=>
        ["Projectile_Paprika_Q_RedirectFlash","Projectile_Paprika_Q_RedirectFlash_Underhand"];
    "Nox/S0/Ability_E","Nox","Nox_Flash_Blinded"=>["GameObject_Nox_StealthingTrap_Flash_2"];
}
impl Rule {
    pub fn config(path: &str) -> Option<Self> {
        RULES.iter().find(|r| r.config == path).copied()
    }
    pub fn effect(path: &str) -> Option<Self> {
        RULES.iter().find(|r| r.effect == path).copied()
    }
}
fn ticks(t: f32) -> Option<i64> {
    let n = f64::from(t) * 128.;
    (n.fract() == 0. && (0.0..=f64::from(u32::MAX)).contains(&n)).then_some(n as i64)
}
impl Command {
    fn precedes(&self, at: Position, entry: &blinds::Lifetime) -> bool {
        let start = self.first.source;
        self.last_row < at.field_row_ordinal
            && start.packet_id < at.source.packet_id
            && start.time_ms == at.source.time_ms
            && start.actor_net_guid == entry.first.source.actor_net_guid
            && start.channel_index == entry.first.source.channel_index
    }
}
impl Candidates {
    fn stop(
        &self,
        entry: &blinds::Lifetime,
        play: Command,
        key: EffectId,
        origin: i64,
    ) -> Option<Command> {
        let end = entry.end?;
        let command = self.commands.first()?;
        let mut point = command.point;
        let send = point.first.source;
        if self.stops != 1
            || command.code.is_some()
            || command.key != key
            || !point.precedes(end, entry)
            || send.object_net_guid != play.first.source.object_net_guid
            || !entry.first.precedes(point.first)
            || send.time_ms <= entry.first.source.time_ms
            || send.packet_id <= entry.first.source.packet_id
        {
            return None;
        }
        let time = point.movement_time?;
        if time != -1. {
            let duration = (f64::from(entry.values.initial_duration) * 128.).ceil();
            if !(0.0..=f64::from(u32::MAX)).contains(&duration) {
                return None;
            }
            point.difference_ticks = Some(ticks(time)? - origin - duration as i64);
        }
        Some(point)
    }
    fn attach(&self, link: &mut BlindLink, entry: &blinds::Lifetime, rule: Rule) {
        let Some(anchor) = self.anchor else { return };
        let values = entry.values;
        let key = EffectId {
            effect_id: values.effect_id,
            source_id: values.source_id,
            local: values.local,
            transient: values.transient,
        };
        if (self.plays, self.initial, self.client) != (1, 0, 0)
            || anchor.initial
            || anchor.key != key
            || anchor.cue != Cue::Blind(rule)
            || !anchor.point.precedes(entry.first, entry)
        {
            return;
        }
        let Some(start) = ticks(values.start_net_movement_time) else {
            return;
        };
        let mut play = anchor.point;
        if let Some(time) = play.movement_time {
            let Some(t) = ticks(time) else { return };
            play.difference_ticks = Some(t - start);
        }
        link.play = Some(play);
        link.final_location = anchor.location;
        link.stop = self.stop(entry, play, key, start);
    }
}
impl Collector {
    pub fn blind_links(&self, history: &blinds::History, actors: &Actors) -> Vec<BlindLink> {
        let mut counts = BTreeMap::<i64, usize>::new();
        for entry in history.lifetimes() {
            *counts.entry(entry.values.effect_id).or_default() += 1;
        }
        history
            .lifetimes()
            .iter()
            .enumerate()
            .map(|(lifetime, entry)| {
                let mut link = BlindLink {
                    lifetime,
                    verified_causer: false,
                    play: None,
                    stop: None,
                    final_location: None,
                };
                let values = entry.values;
                let Some(&Some(rule)) = self.configs.get(&values.blind_config_net_guid) else {
                    return link;
                };
                link.verified_causer =
                    actors
                        .get(values.causing_actor_net_guid)
                        .is_some_and(|actor| {
                            actor.active(entry.first.source)
                                && rule.causers.contains(&actor.class.as_ref())
                        });
                if link.verified_causer && counts[&values.effect_id] == 1 {
                    if let Some(c) = self.effects.get(&values.effect_id) {
                        c.attach(&mut link, entry, rule);
                    }
                }
                link
            })
            .collect()
    }
}
