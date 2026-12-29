//! Independent damage and replicated effect witnesses for an assist.
//! A retained marker has no say in credit or in the transmitted five-bit type.

use super::{Assist, Context, History};
use crate::{
    NetGuidRecord, ReplaySummary,
    gameplay::{RecordProvenance, counters::Position, effects, health::Body, scores::Hit},
    wire::health::{self, Equippable},
};
use std::sync::Arc;

/// Original wire values and the earlier calls by this assister against
/// the same player, actor and victim respawn number.
#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub struct AssistEvidence<'a> {
    pub assist: &'a Assist,
    pub source: &'a health::Assist,
    pub prior_hits: Vec<&'a Hit>,
}

impl AssistEvidence<'_> {
    /// Both amounts must be positive on the same preceding call.
    #[must_use]
    pub fn has_positive_damage(&self) -> bool {
        self.prior_hits
            .iter()
            .any(|h| h.damage.damage_taken > 0. && h.damage.damage_dealt > 0.)
    }
}

impl History {
    /// Look up the damage array entry by death index and zero-based wire
    /// assist index, independently of the replicated report and score.
    #[must_use]
    pub fn assist_evidence(&self, death: usize, index: usize) -> Option<AssistEvidence<'_>> {
        let fatal = self.deaths.get(death)?;
        let assist = fatal.assists.get(index)?;
        let hit = self.scores.hits.get(fatal.hit)?;
        AssistEvidence::from_hits(assist, hit, index, &self.scores.hits[..fatal.hit])
    }
}

impl<'a> AssistEvidence<'a> {
    fn from_hits(
        assist: &'a Assist,
        hit: &'a Hit,
        index: usize,
        earlier: &'a [Hit],
    ) -> Option<Self> {
        let source = hit.damage.assists.as_ref()?.get(index)?;
        if source.values.player_state_net_guid != assist.player_state
            || source.values.assist_type != assist.rpc_type
        {
            return None;
        }
        let prior_hits = earlier
            .iter()
            .filter(|h| {
                h.fields.end <= hit.fields.start
                    && h.position.precedes(hit.position)
                    && h.victim_player_state == hit.victim_player_state
                    && h.position.source.actor_net_guid == hit.position.source.actor_net_guid
                    && h.damage.victim_respawn_number == hit.damage.victim_respawn_number
                    && h.damage.damager_player_state == assist.player_state
            })
            .collect();
        Some(AssistEvidence {
            assist,
            source,
            prior_hits,
        })
    }
}

/// Two exact effect class and package pairs. Both can be present.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MarkerKind {
    Heal,
    Resurrection,
}

impl MarkerKind {
    fn read(registry: &[NetGuidRecord], id: u32, expected: &str) -> Option<Self> {
        fn find(registry: &[NetGuidRecord], id: u32) -> Option<&NetGuidRecord> {
            let index = registry.binary_search_by_key(&id, |g| g.net_guid).ok()?;
            (id & 1 == 1).then(|| &registry[index])
        }
        let leaf = find(registry, id)?;
        let package = find(registry, leaf.outer_net_guid?)?;
        if leaf.path.as_ref() != expected || package.outer_net_guid.is_some() {
            return None;
        }
        match (expected, package.path.as_ref()) {
            ("Default__Buff_Assist_Heal_C", "/Game/Buffs/AssistBuffs/Buff_Assist_Heal") => {
                Some(Self::Heal)
            }
            (
                "Default__Buff_Assist_Resurrection_C",
                "/Game/Buffs/AssistBuffs/Buff_Assist_Resurrection",
            ) => Some(Self::Resurrection),
            _ => None,
        }
    }
}

/// Active actor named in the effect context at the time of the change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Associated {
    pub actor: u32,
    pub opening: u64,
    pub path: Arc<str>,
}

impl Associated {
    fn agrees(&self, source: &health::Assist) -> Option<bool> {
        match source.values.equippable? {
            Equippable::Instance(actor) => (actor != 0).then_some(actor == self.actor),
            Equippable::Class(_) => {
                let (package, name) = self.path.rsplit_once('.')?;
                Some(
                    package == source.equippable_package.as_deref()?
                        && name == source.equippable_class.as_deref()?,
                )
            }
        }
    }
}

/// Last recorded change in one continuous replicated effect generation.
/// The source body and recipient are checked at that change. The recipient
/// must still be the dealer's same reciprocal body at the fatal call.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Marker {
    pub death: usize,
    pub assist: usize,
    pub hit_row: u64,
    /// Indices in the accompanying phase effect history.
    pub lifetime: usize,
    pub change: usize,
    pub at: Position,
    pub kind: MarkerKind,
    pub source: Body,
    pub recipient: Body,
    pub associated: Option<Associated>,
    /// Instance agreement or exact class and package agreement, if comparable.
    pub equipment_agrees: Option<bool>,
}

#[derive(Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Markers {
    pub entries: Vec<Marker>,
}

impl Markers {
    pub fn for_assist(&self, death: usize, assist: usize) -> impl Iterator<Item = &Marker> {
        self.entries
            .iter()
            .filter(move |m| (m.death, m.assist) == (death, assist))
    }

    pub fn for_player(&self, state: u32) -> impl Iterator<Item = &Marker> {
        self.entries
            .iter()
            .filter(move |m| m.source.player_state_net_guid == state)
    }

    pub(in crate::gameplay) fn read(
        combat: &History,
        effects: &effects::History,
        context: &Context,
        replay: &ReplaySummary,
    ) -> Option<Self> {
        let changes = effects.changes()?;
        let mut cursor = context.cursor();
        let mut proofs = std::collections::BTreeMap::new();
        for (index, change) in changes.iter().enumerate() {
            let life = effects.lifetimes().get(change.lifetime)?;
            if !matches!(
                life.definition_path.as_ref(),
                "Default__Buff_Assist_Heal_C" | "Default__Buff_Assist_Resurrection_C"
            ) {
                continue;
            }
            let Some(kind) = MarkerKind::read(
                &replay.net_guids,
                life.definition_net_guid,
                &life.definition_path,
            ) else {
                continue;
            };
            let at = Position {
                field_row_ordinal: change.at.row_ordinal,
                source: RecordProvenance {
                    time_ms: change.at.time_ms,
                    packet_id: change.at.packet_id,
                    channel_index: change.at.channel_index,
                    actor_net_guid: life.actor_net_guid,
                    object_net_guid: Some(life.object_net_guid),
                },
            };
            cursor.before(at.field_row_ordinal);
            let Some(source) = change
                .context
                .source_net_guid
                .and_then(|p| cursor.prior.body(p, at.source))
            else {
                continue;
            };
            let Some(recipient) = cursor.prior.body(life.actor_net_guid, at.source) else {
                continue;
            };
            let associated = change.context.associated_net_guid.and_then(|actor| {
                let a = context.actors().get(actor)?;
                (a.active(at.source) && actor != 0 && actor & 1 == 0).then(|| Associated {
                    actor,
                    opening: a.opened.ordinal,
                    path: Arc::clone(&a.class),
                })
            });
            proofs.insert(index, (at, kind, source, recipient, associated));
        }
        let mut cursor = context.cursor();
        let mut entries = Vec::new();
        for (death, fatal) in combat.deaths.iter().enumerate() {
            if fatal.assists.is_empty() || fatal.dealer == 0 {
                continue;
            }
            let hit = combat.scores.hits.get(fatal.hit)?;
            let hit_row = hit.fields.start;
            cursor.before(hit_row);
            let Some(target) = cursor.body(fatal.dealer, hit.position.source) else {
                continue;
            };
            for (index, change) in effects.latest_before(target.character_net_guid, hit_row)? {
                let Some((at, kind, source, recipient, associated)) = proofs.get(&index) else {
                    continue;
                };
                if *recipient != target || !at.precedes(hit.position) {
                    continue;
                }
                for (assist, entry) in fatal.assists.iter().enumerate() {
                    if source.player_state_net_guid != entry.player_state {
                        continue;
                    }
                    let raw = hit.damage.assists.as_ref()?.get(assist)?;
                    entries.push(Marker {
                        death,
                        assist,
                        hit_row,
                        lifetime: change.lifetime,
                        change: index,
                        at: *at,
                        kind: *kind,
                        source: *source,
                        recipient: *recipient,
                        associated: associated.clone(),
                        equipment_agrees: associated.as_ref().and_then(|a| a.agrees(raw)),
                    });
                }
            }
        }
        Some(Self { entries })
    }
}

#[cfg(test)]
mod tests;
