#![forbid(unsafe_code)]

//! A hold is an observed interval on one user component. Do not carry a
//! target across an incomplete edit, a channel change or a skipped change ID.

use super::{Change, Component, Position, UserUpdate};
use vrf_records::FxHashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum End {
    /// The matching reset transmitted a finish code. No success is inferred.
    Reset {
        position: Position,
        finish_type: u8,
    },
    ClockReplaced(Position),
    Interrupted,
    Open,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Hold {
    /// The edit which originally supplied this target.
    pub binding: Position,
    /// The original start or a verified clock rewrite.
    pub start: Position,
    pub target: Component,
    pub end: End,
}

// A close applies to all components of one actor. Avoid scanning all active
// holds for each unrelated actor that leaves the replay.
type UserComponents = FxHashMap<u32, (i32, usize)>;
#[derive(Default)]
pub(super) struct Active(FxHashMap<u32, UserComponents>);

impl Active {
    pub fn observe(
        &mut self,
        holds: &mut Vec<Hold>,
        user: Component,
        position: Position,
        update: Option<&UserUpdate>,
        still_bound: impl FnOnce(Component) -> bool,
    ) {
        let mut next = None;
        let prior = self
            .0
            .get_mut(&user.actor_net_guid)
            .and_then(|components| components.remove(&user.component_net_guid));
        if let Some((id, index)) = prior {
            let prior = &mut holds[index];
            let advance = update.and_then(|u| u.change_id?.checked_sub(id));
            let ordered = prior.start.source.channel_index == position.source.channel_index
                && prior.start.precedes(position);
            prior.end = match (ordered, advance, update.map(|u| u.change)) {
                (true, Some(1), Some(Change::Reset { finish_type })) => End::Reset {
                    position,
                    finish_type,
                },
                (true, Some(2), Some(Change::ClockRewrite)) if still_bound(prior.target) => {
                    next = Some((prior.binding, prior.target));
                    End::ClockReplaced(position)
                }
                _ => End::Interrupted,
            };
        }
        let Some(update) = update else { return };
        if let Change::Start { target } = update.change {
            next = Some((position, target));
        }
        if let (Some(id), Some((binding, target))) = (update.change_id, next) {
            self.0
                .entry(user.actor_net_guid)
                .or_default()
                .insert(user.component_net_guid, (id, holds.len()));
            holds.push(Hold {
                binding,
                start: position,
                target,
                end: End::Open,
            });
        }
    }

    pub fn close(&mut self, holds: &mut [Hold], actor: u32) {
        // A target can close before the user sends the matching reset.
        // Only a user lifecycle boundary terminates this sequence.
        if let Some(components) = self.0.remove(&actor) {
            for (_, index) in components.into_values() {
                holds[index].end = End::Interrupted;
            }
        }
    }
}
