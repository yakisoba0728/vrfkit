//! Admit only direct PlayerState counters and current pawn links.

use super::{Balance, Builder, Error, Flag, Link, Player, Position, Step, Use, Write};
use crate::gameplay::{
    GameplayKind,
    actors::Actors,
    counters::{declared, player},
    health::{Evidence, EvidenceKind, EvidenceValue},
    native_event_with_activity,
};
use crate::wire::health::{field_bool, field_int};
use crate::{EventChunk, ReplayRecords};

const COLUMNS: [(&str, u32); 3] = [
    ("bUltimateActive", 451_234_599),
    ("NumUltimatePoints", 3_828_482_062),
    ("TotalAcquiredUltimatePoints", 256_783_480),
];

impl Builder {
    pub(super) fn event(&mut self, chunk: &EventChunk<'_>) -> Result<(), Error> {
        let ordinal = self.events;
        self.events += 1;
        if chunk.group == "characterUltimateUsed" {
            let event = native_event_with_activity(chunk)
                .map_err(|source| Error::Event { ordinal, source })?;
            let Some(GameplayKind::CharacterUltimateUsed { character }) = event.map(|e| e.kind)
            else {
                return Err(Error::Incomplete);
            };
            self.history.uses.push(Use {
                event_row_ordinal: ordinal,
                time_ms: chunk.time1,
                character,
                link: None,
            });
        }
        Ok(())
    }

    pub(super) fn records(&mut self, batch: ReplayRecords<'_>) -> Result<(), Error> {
        let start = self.stream.record(batch).ok_or(Error::Incomplete)?;
        let first = self.spawn + 2;
        for (i, f) in batch.fields.iter().enumerate() {
            let row = start + i as u64;
            if let Some(link) = Evidence::capture(
                &self.stream.actors,
                self.spawn,
                f,
                batch.schema,
                row,
                |k, class| k == EvidenceKind::PlayerState && k.relevant(class),
            ) {
                let Some(EvidenceValue::Reference(state)) = link.value else {
                    return Err(Error::Field { row });
                };
                if state & 1 != 0 {
                    return Err(Error::Field { row });
                }
                let links = self.links.entry(f.actor_net_guid).or_default();
                if links
                    .last()
                    .is_some_and(|l| l.position.source.time_ms > f.time_ms)
                {
                    return Err(Error::Order { row });
                }
                links.push(Link {
                    position: Position::new(f, row),
                    player_state_net_guid: state,
                });
                continue;
            }
            if !player(&f.group_path) {
                continue;
            }
            let index = f.handle.wrapping_sub(first) as usize;
            let Some(&(name, crc)) = COLUMNS.get(index) else {
                if COLUMNS
                    .iter()
                    .any(|&(n, _)| f.field_name.as_deref() == Some(n))
                {
                    return Err(Error::Field { row });
                }
                continue;
            };
            let invalid = Error::Field { row };
            if f.object_net_guid.is_some()
                || self.stream.actors.class_at(f) != Some(&*f.group_path)
                || !declared(batch.schema, f, f.handle, name, crc)
            {
                return Err(invalid);
            }
            let player = self.history.players.entry(f.actor_net_guid).or_default();
            let position = Position::new(f, row);
            if index == 0 {
                if player
                    .flags
                    .last()
                    .is_some_and(|flag| flag.position.source.time_ms >= f.time_ms)
                {
                    return Err(Error::Order { row });
                }
                player.flags.push(Flag {
                    position,
                    active: field_bool(f).map_err(|_| invalid)?,
                });
            } else {
                let value = field_int(f).map_err(|_| invalid)?;
                player.record(Write { position, value }, index == 1)?;
            }
        }
        Ok(())
    }
}

impl Player {
    pub(super) fn record(&mut self, write: Write, held: bool) -> Result<(), Error> {
        let row = write.position.field_row_ordinal;
        let time_ms = write.position.source.time_ms;
        if let Some(last) = self.steps.last_mut() {
            if last.time_ms > time_ms {
                return Err(Error::Order { row });
            }
            if last.time_ms == time_ms {
                if held
                    || last.acquired.is_some()
                    || !last.held.is_some_and(|w| {
                        w.position.field_row_ordinal.checked_add(1) == Some(row)
                            && w.position.source == write.position.source
                    })
                {
                    return Err(Error::Order { row });
                }
                last.acquired = Some(write);
                return Ok(());
            }
        }
        self.steps.push(Step {
            time_ms,
            held: held.then_some(write),
            acquired: (!held).then_some(write),
            balance: Balance::default(),
            change: None,
        });
        Ok(())
    }
}

pub(super) fn resolve(actors: &Actors, links: &[Link], time_ms: u32) -> Option<Link> {
    let end = links.partition_point(|l| l.position.source.time_ms <= time_ms);
    let link = *links[..end].last()?;
    let active = |id| {
        actors
            .get(id)
            .filter(|a| a.opened.time <= time_ms && a.closed.is_none_or(|c| time_ms < c.time))
    };
    active(link.position.source.actor_net_guid)?;
    let state = active(link.player_state_net_guid)?;
    if !player(&state.class) || !actors.consistent(link.position.source) {
        return None;
    }
    // No cross-stream order is known within the same millisecond.
    if link.position.source.time_ms == time_ms
        && links[..end - 1].last().is_none_or(|before| {
            before.position.source.time_ms == time_ms
                || before.player_state_net_guid != link.player_state_net_guid
        })
    {
        return None;
    }
    Some(link)
}
