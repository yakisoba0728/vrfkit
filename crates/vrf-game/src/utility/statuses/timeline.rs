#![forbid(unsafe_code)]

use super::{StatusCategory, StatusEvent, StatusInterval, StatusPhase, StatusesReport};
use crate::{
    RecordProvenance,
    actors::Actors,
    health::{Evidence, EvidenceKind, Prior},
};
use vrf_records::FxHashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Window {
    Effect(usize),
    TeamReveal(u32, u32, u32),
    // Each attachment has its own timeline even when a shield is later
    // returned to the same pawn.
    Regen(u32, Option<u64>),
    Concuss(u32, u32),
    Overheal(u32, u32),
}

#[derive(Clone)]
pub(super) struct Pending {
    pub row: u64,
    pub at: RecordProvenance,
    pub event: StatusEvent,
    pub window: Option<Window>,
}
impl Pending {
    pub fn new(
        row: u64,
        at: RecordProvenance,
        category: StatusCategory,
        label: &'static str,
    ) -> Self {
        Self {
            row,
            at,
            window: None,
            event: StatusEvent {
                round_number: None,
                time_ms: at.time_ms,
                packet_id: at.packet_id,
                category,
                kind_label: label,
                phase: StatusPhase::Instant,
                target_actor_guid: None,
                target_player: None,
                source_actor_guid: None,
                source_player: None,
                source_class: None,
                magnitude: None,
            },
        }
    }
    pub fn phase(&mut self, window: Window, phase: StatusPhase) {
        self.window = Some(window);
        self.event.phase = phase;
    }
}

fn player(prior: &Prior<'_>, actor: u32, at: RecordProvenance) -> Option<u32> {
    prior.body(actor, at).map(|body| body.player_state_net_guid)
}

pub(super) fn assemble(
    mut rows: Vec<Pending>,
    actors: &Actors,
    mut evidence: Vec<&Evidence>,
    rounds: &[(u32, u32)],
) -> StatusesReport {
    let mut out = StatusesReport::default();
    let mut open = FxHashMap::<Window, usize>::default();
    rows.sort_by_key(|p| p.row);
    evidence.sort_by_key(|e| e.row_ordinal);
    let mut writes = evidence.into_iter().peekable();
    let mut prior = Prior::new(actors);
    for pending in rows {
        let Pending {
            row,
            at,
            mut event,
            window,
        } = pending;
        while let Some(write) = writes.next_if(|e| e.row_ordinal < row) {
            prior.insert(write);
        }
        event.round_number = rounds[..rounds.partition_point(|&(ms, _)| ms <= at.time_ms)]
            .last()
            .map(|r| r.1);
        event.target_player = event
            .target_actor_guid
            .and_then(|id| player(&prior, id, at));
        event.source_player = event.source_actor_guid.and_then(|id| {
            player(&prior, id, at).or_else(|| {
                actors.get(id)?.active(at).then_some(())?;
                let (pawn, _) = prior.reference(id, EvidenceKind::Instigator, at)?;
                player(&prior, pawn, at)
            })
        });
        let index = out.events.len();
        if let Some(key) = window {
            match event.phase {
                StatusPhase::Start => {
                    // The concuss component sends levels throughout a
                    // single effect. Only the first positive level opens it.
                    if matches!(key, Window::Concuss(..))
                        && open
                            .get(&key)
                            .is_some_and(|&i| out.events[i].round_number == event.round_number)
                    {
                        event.phase = StatusPhase::Update;
                    } else {
                        open.insert(key, index);
                    }
                }
                StatusPhase::End => {
                    if let Some(start_event) = open.remove(&key) {
                        let start = &out.events[start_event];
                        if let Some(duration_ms) =
                            at.time_ms.checked_sub(start.time_ms).filter(|_| {
                                start.round_number == event.round_number
                                    && start.target_actor_guid == event.target_actor_guid
                            })
                        {
                            out.intervals.push(StatusInterval {
                                start_ms: start.time_ms,
                                end_ms: at.time_ms,
                                duration_ms,
                                category: start.category,
                                target_player: start.target_player,
                                source_player: start.source_player,
                                start_event,
                                end_event: index,
                            });
                        }
                    }
                }
                _ => {}
            }
        }
        *out.counts.entry(event.category).or_default() += 1;
        out.events.push(event);
    }
    out.intervals.sort_unstable_by_key(|v| v.start_event);
    out
}
