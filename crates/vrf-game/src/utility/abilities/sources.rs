#![forbid(unsafe_code)]

//! Resolve the latest identity preceding each cast. Temporary controlled
//! pawns also need an instigator, reciprocal state and a common controller.
use super::{Error, History, Player, Result, Write};
pub(super) use crate::ownership::{additional, alternate};
use crate::{
    RecordProvenance, Subject,
    actors::Actors,
    counters::player,
    health::{Evidence, EvidenceKind, Prior},
    identity::checked_unique,
    ownership::controlled,
};
use std::collections::BTreeMap;
use vrf_records::{FieldRecord, PacketSchema};

#[derive(Default)]
pub(super) struct Accounts(BTreeMap<u32, (RecordProvenance, Write<Subject>)>);
pub(super) enum Account {
    First,
    Replacement,
    Unrelated,
}

impl Accounts {
    pub fn observe(
        &mut self,
        row: &FieldRecord,
        ordinal: u64,
        schema: PacketSchema<'_>,
        actors: &Actors,
    ) -> Result<Account> {
        let name = row.field_name.as_deref();
        if row.handle != 20 && name != Some("UniqueId") || !player(&row.group_path) {
            return Ok(Account::Unrelated);
        }
        if row.object_net_guid.is_some()
            || actors.class_at(row) != Some(&row.group_path)
            || !crate::counters::declared(schema, row, 20, "UniqueId", 1_496_955_607)
        {
            return Err(Error::Actor);
        }
        let value = Subject::from(checked_unique(row).ok_or(Error::Actor)?);
        let previous = self.0.insert(
            row.actor_net_guid,
            (RecordProvenance::of(row), Write { ordinal, value }),
        );
        Ok(if previous.is_some() {
            Account::Replacement
        } else {
            Account::First
        })
    }

    pub fn resolve(
        &self,
        id: &Subject,
        at: RecordProvenance,
        ordinal: u64,
        actors: &Actors,
    ) -> Option<Player> {
        let mut unique = None;
        for (&state, (source, write)) in &self.0 {
            if &write.value == id
                && write.ordinal < ordinal
                && source.packet_id <= at.packet_id
                && source.time_ms <= at.time_ms
                && actors.get(state).is_some_and(|a| a.active(at))
            {
                if unique.is_some() {
                    return None;
                }
                unique = Some(Player {
                    player_state_net_guid: state,
                    identity_row_ordinal: write.ordinal,
                });
            }
        }
        unique
    }
}

impl History {
    pub(super) fn resolve(&mut self, actors: &Actors, extra: &[Evidence]) -> Result<()> {
        let mut prior = Prior::new(actors);
        // Both streams are already in physical order. Merge them as the
        // component cursor advances, ignoring later writes.
        let mut normal = self
            .health
            .evidence()
            .iter()
            .filter(|e| e.kind != EvidenceKind::TransformTime)
            .peekable();
        let mut extra = extra.iter().peekable();
        for update in &mut self.updates {
            let at = update.source;
            let id = at.actor_net_guid;
            let pawn = actors
                .get(id)
                .filter(|a| a.active(at))
                .ok_or(Error::Actor)?;
            loop {
                let end = update.fields.start;
                let a = normal.peek().map_or(end, |e| e.row_ordinal);
                let b = extra.peek().map_or(end, |e| e.row_ordinal);
                if a.min(b) >= end {
                    break;
                }
                let write = if a < b { normal.next() } else { extra.next() };
                prior.insert(write.ok_or(Error::Incomplete)?);
            }
            if let Some(expected) = alternate(&pawn.class) {
                if let Some((body, proof)) = controlled(actors, &prior, id, at, expected) {
                    update.possession = Some(proof);
                    update.body = Some(body);
                    self.coverage.controlled_updates += 1;
                }
            } else {
                update.body = prior.body(id, at);
            }
            for frame in &mut self.frames[update.frames.clone()] {
                let Some(player) = frame.values.player.value else {
                    continue;
                };
                let state = player.player_state_net_guid;
                actors.get(state).ok_or(Error::Actor)?;
                frame.source = update
                    .body
                    .filter(|body| body.player_state_net_guid == state);
                self.coverage.verified_frames += u64::from(frame.source.is_some());
            }
        }
        Ok(())
    }
}
