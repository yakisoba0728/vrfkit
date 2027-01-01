#![forbid(unsafe_code)]

//! Independent evidence behind an assist. An effect marker is usable
//! only while the same recipient body still owns the active lifetime.
use super::{Assist, Context, History};
use crate::{
    RecordProvenance,
    context::Cursor,
    effects,
    health::Body,
    scores::{Hit, Position},
};
use std::{collections::BTreeMap, sync::Arc};
use vrf_decode::wire::health::{self, Equippable};
use vrf_engine::ReplaySummary;
use vrf_records::NetGuidRecord;

#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub struct AssistEvidence<'a> {
    pub assist: &'a Assist,
    pub source: &'a health::Assist,
    pub prior_hits: Vec<&'a Hit>,
}
impl AssistEvidence<'_> {
    pub fn has_positive_damage(&self) -> bool {
        self.prior_hits
            .iter()
            .any(|h| h.damage.damage_dealt > 0. && h.damage.damage_taken > 0.)
    }
}
impl History {
    pub fn assist_evidence(&self, death: usize, index: usize) -> Option<AssistEvidence<'_>> {
        let fatal = self.deaths.get(death)?;
        let hit = self.scores.hits.get(fatal.hit)?;
        let assist = fatal.assists.get(index)?;
        let source = hit.damage.assists.as_ref()?.get(index)?;
        if (
            source.values.player_state_net_guid,
            source.values.assist_type,
        ) != (assist.player_state, assist.rpc_type)
        {
            return None;
        }
        let prior_hits = self.scores.hits[..fatal.hit]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MarkerKind {
    Heal,
    Resurrection,
}
impl MarkerKind {
    fn read(guids: &[NetGuidRecord], life: &effects::Lifetime) -> Option<Self> {
        let (kind, package) = match life.definition_path.as_ref() {
            "Default__Buff_Assist_Heal_C" => {
                (Self::Heal, "/Game/Buffs/AssistBuffs/Buff_Assist_Heal")
            }
            "Default__Buff_Assist_Resurrection_C" => (
                Self::Resurrection,
                "/Game/Buffs/AssistBuffs/Buff_Assist_Resurrection",
            ),
            _ => return None,
        };
        let find = |id: u32| {
            let i = guids.binary_search_by_key(&id, |v| v.net_guid).ok()?;
            (id & 1 != 0).then(|| &guids[i])
        };
        let leaf = find(life.definition_net_guid)?;
        let outer = find(leaf.outer_net_guid?)?;
        (leaf.path == life.definition_path
            && outer.outer_net_guid.is_none()
            && outer.path.as_ref() == package)
            .then_some(kind)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Associated {
    pub actor: u32,
    pub opening: u64,
    pub path: Arc<str>,
}
impl Associated {
    fn agrees(&self, info: &health::Assist) -> Option<bool> {
        match info.values.equippable? {
            Equippable::Instance(id) => (id != 0).then_some(id == self.actor),
            Equippable::Class(_) => {
                let (package, class) = self.path.rsplit_once('.')?;
                Some(
                    package == info.equippable_package.as_deref()?
                        && class == info.equippable_class.as_deref()?,
                )
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Marker {
    pub death: usize,
    pub assist: usize,
    pub hit_row: u64,
    pub lifetime: usize,
    pub change: usize,
    pub at: Position,
    pub kind: MarkerKind,
    pub source: Body,
    pub recipient: Body,
    pub associated: Option<Associated>,
    pub equipment_agrees: Option<bool>,
}
#[derive(Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Markers {
    pub entries: Vec<Marker>,
}

struct Witness {
    at: Position,
    kind: MarkerKind,
    source: Body,
    recipient: Body,
    associated: Option<Associated>,
}

impl Witness {
    fn read(
        ctx: &Context,
        cursor: &mut Cursor<'_>,
        guids: &[NetGuidRecord],
        life: &effects::Lifetime,
        edit: &effects::Change,
    ) -> Option<Self> {
        let kind = MarkerKind::read(guids, life)?;
        let point = edit.at;
        let at = Position {
            field_row_ordinal: point.row_ordinal,
            source: RecordProvenance {
                time_ms: point.time_ms,
                packet_id: point.packet_id,
                channel_index: point.channel_index,
                actor_net_guid: life.actor_net_guid,
                object_net_guid: Some(life.object_net_guid),
            },
        };
        cursor.before(point.row_ordinal);
        let source = cursor
            .prior
            .body(edit.context.source_net_guid?, at.source)?;
        let recipient = cursor.prior.body(life.actor_net_guid, at.source)?;
        let associated = edit.context.associated_net_guid.and_then(|actor| {
            let open = ctx.actors().get(actor)?;
            (actor != 0 && actor & 1 == 0 && open.active(at.source)).then(|| Associated {
                actor,
                opening: open.opened.ordinal,
                path: open.class.clone(),
            })
        });
        Some(Self {
            kind,
            at,
            source,
            recipient,
            associated,
        })
    }
}

impl Markers {
    pub fn for_assist(&self, death: usize, assist: usize) -> impl Iterator<Item = &Marker> {
        self.entries
            .iter()
            .filter(move |v| (v.death, v.assist) == (death, assist))
    }
    pub fn for_player(&self, state: u32) -> impl Iterator<Item = &Marker> {
        self.entries
            .iter()
            .filter(move |v| v.source.player_state_net_guid == state)
    }
    pub(crate) fn read(
        combat: &History,
        effects: &effects::History,
        ctx: &Context,
        replay: &ReplaySummary,
    ) -> Option<Self> {
        let mut prior = ctx.cursor();
        let mut evidence = BTreeMap::new();
        for (i, edit) in effects.changes()?.iter().enumerate() {
            let life = effects.lifetimes().get(edit.lifetime)?;
            if let Some(proof) = Witness::read(ctx, &mut prior, &replay.net_guids, life, edit) {
                evidence.insert(i, proof);
            }
        }
        let mut prior = ctx.cursor();
        let mut entries = Vec::new();
        for (death, fatal) in combat.deaths.iter().enumerate() {
            if fatal.dealer == 0 || fatal.assists.is_empty() {
                continue;
            }
            let hit = combat.scores.hits.get(fatal.hit)?;
            let hit_row = hit.fields.start;
            prior.before(hit_row);
            let Some(body) = prior.body(fatal.dealer, hit.position.source) else {
                continue;
            };
            for (change, edit) in effects.latest_before(body.character_net_guid, hit_row)? {
                let Some(w) = evidence
                    .get(&change)
                    .filter(|w| w.recipient == body && w.at.precedes(hit.position))
                else {
                    continue;
                };
                for (assist, _) in fatal
                    .assists
                    .iter()
                    .enumerate()
                    .filter(|(_, a)| a.player_state == w.source.player_state_net_guid)
                {
                    let raw = hit.damage.assists.as_ref()?.get(assist)?;
                    let equipment_agrees = w.associated.as_ref().and_then(|p| p.agrees(raw));
                    entries.push(Marker {
                        death,
                        assist,
                        hit_row,
                        lifetime: edit.lifetime,
                        change,
                        at: w.at,
                        kind: w.kind,
                        source: w.source,
                        recipient: w.recipient,
                        associated: w.associated.clone(),
                        equipment_agrees,
                    });
                }
            }
        }
        Some(Self { entries })
    }
}
