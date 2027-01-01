#![forbid(unsafe_code)]

//! A paired collection requires an uninterrupted hold with reciprocal
//! target evidence, positive progress, two adjacent calls and an orb close.
mod source;
mod target;
use super::Position;
use crate::{RecordProvenance, actors::Actors, context::Context, groups::STATE, records::parent};
use source::Change;
use std::collections::BTreeMap;
use target::Target;
use vrf_engine::ReplayRecords;
use vrf_records::CLASS_NET_CACHE_SUFFIX;

const ORB: &str = "/Game/GameObjects/CollectibleOrbs/UltPointOrb.UltPointOrb_C";
const RECLAIM: &str = "/Game/Characters/AggroBot/S0/ReclaimOrbs/GameObject_Aggrobot_X_Reclaim_Orb.GameObject_Aggrobot_X_Reclaim_Orb_C";
const USER: &str = "/Script/ShooterGame.InteractableUserComponent";
const USABLE: &str = "/Script/ShooterGame.UsableComponent";
const AUTH: &str = "AuthUsingCharacters";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Orb {
    pub net_guid: u32,
    pub opening: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Call {
    pub first: Position,
    pub body: u32,
    pub player: u32,
    pub orb: Orb,
}
impl Call {
    pub fn last_row(self) -> u64 {
        self.first.field_row_ordinal + 1
    }
    pub fn twin(self, other: Self) -> bool {
        let a = self.first.source;
        let b = other.first.source;
        self.first.field_row_ordinal.checked_add(2) == Some(other.first.field_row_ordinal)
            && a.packet_id.checked_add(1) == Some(b.packet_id)
            && RecordProvenance {
                packet_id: b.packet_id,
                ..a
            } == b
            && (self.body, self.player, self.orb) == (other.body, other.player, other.orb)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Closed { finish: u8 },
    ClockReplaced,
    Interrupted,
    Open,
}
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Hold {
    pub orb: Orb,
    pub start: Position,
    pub target: Position,
    pub component: u32,
    pub player: Option<u32>,
    pub last: Option<Position>,
    pub end: End,
    pub reciprocal: Option<Position>,
    pub positive_samples: usize,
    pub peak: Option<f32>,
}
impl Hold {
    pub fn completed(&self) -> bool {
        self.end == End::Closed { finish: 1 }
            && self.player.is_some()
            && self.positive_samples > 0
            && self.reciprocal.is_some()
    }
    pub fn interrupted(&self) -> bool {
        self.end == End::Closed { finish: 2 }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Collection {
    pub first: usize,
    pub second: usize,
    pub hold: usize,
    pub close_row: u64,
}
#[derive(Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub calls: Vec<Call>,
    pub holds: Vec<Hold>,
    pub reclaims: Vec<Hold>,
    pub receipts: Vec<Collection>,
    pub unmatched: Vec<usize>,
    pub refused: Vec<u64>,
    pub opened: u64,
    pub progress_samples: u64,
}
impl History {
    pub fn for_player(&self, player: u32) -> impl Iterator<Item = &Collection> {
        self.receipts
            .iter()
            .filter(move |c| self.calls[c.first].player == player)
    }
    pub fn interrupted(&self) -> impl Iterator<Item = &Hold> {
        self.holds.iter().filter(|h| h.interrupted())
    }
    fn match_calls(&mut self, actors: &Actors) {
        let mut holds = BTreeMap::new();
        for (i, h) in self.holds.iter().enumerate().filter(|(_, h)| h.completed()) {
            holds
                .entry(h.orb)
                .and_modify(|v| *v = None)
                .or_insert(Some(i));
        }
        let mut groups = BTreeMap::<Orb, Vec<usize>>::new();
        for (i, c) in self.calls.iter().enumerate() {
            groups.entry(c.orb).or_default().push(i);
        }
        let mut seen = vec![false; self.calls.len()];
        for (orb, calls) in groups {
            let [first, second] = *calls.as_slice() else {
                continue;
            };
            let Some(&Some(hold)) = holds.get(&orb) else {
                continue;
            };
            let Some(close) = actors.get(orb.net_guid).and_then(|v| v.closed) else {
                continue;
            };
            let h = &self.holds[hold];
            let a = self.calls[first];
            let b = self.calls[second];
            if a.twin(b)
                && a.first.source.time_ms == close.time
                && close.packet >= b.first.source.packet_id
                && h.last.is_some_and(|v| v.source.time_ms == close.time)
                && h.start.source.actor_net_guid == a.body
                && h.player == Some(a.player)
            {
                self.receipts.push(Collection {
                    first,
                    second,
                    hold,
                    close_row: close.ordinal,
                });
                seen[first] = true;
                seen[second] = true;
            }
        }
        self.receipts.sort_unstable_by_key(|v| v.first);
        self.unmatched = seen
            .into_iter()
            .enumerate()
            .filter_map(|(i, used)| (!used).then_some(i))
            .collect();
    }
}

#[derive(Default)]
pub(crate) struct Builder {
    history: History,
    targets: BTreeMap<(u32, u32), Target>,
    attempts: Vec<Hold>,
    active: BTreeMap<(u32, u32), (i32, usize)>,
}

impl Builder {
    pub fn observe(&mut self, actors: &Actors, rows: ReplayRecords<'_>, base: u64, version: &str) {
        self.history.opened += rows
            .actors
            .iter()
            .filter(|v| v.event == "open" && v.class_path.as_deref() == Some(ORB))
            .count() as u64;
        let mut i = 0;
        while let Some(row) = rows.fields.get(i) {
            let at = Position::new(row, base + i as u64);
            let group = row.group_path.as_ref();
            let call = row
                .field_name
                .as_deref()
                .is_some_and(|v| v.starts_with("OrbPickedUpRPC"))
                || row.handle == 9
                    && group
                        .strip_suffix(CLASS_NET_CACHE_SUFFIX)
                        .is_some_and(|c| vrf_decode::canonical_group(c) == STATE);
            if group == USER || call {
                let tail = &rows.fields[i..];
                let n = tail
                    .iter()
                    .take_while(|v| {
                        v.group_path == row.group_path
                            && RecordProvenance::of(v) == at.source
                            && (!call || v.handle == row.handle)
                    })
                    .count();
                let fields = &tail[..n];
                if group == USER {
                    let last = Position::new(&fields[n - 1], at.field_row_ordinal + n as u64 - 1);
                    self.attempt(
                        actors,
                        at,
                        last,
                        source::user(actors, rows.schema, fields, version),
                    );
                } else if let Some(delivery) = source::delivery(actors, rows.schema, fields, at) {
                    self.history.calls.push(delivery);
                } else {
                    self.history.refused.push(at.field_row_ordinal);
                }
                i += n;
                continue;
            }
            if group == USABLE
                && matches!(row.handle, 4 | 5)
                && matches!(actors.class_at(row), Some(ORB | RECLAIM))
            {
                let key = (row.actor_net_guid, row.object_net_guid.unwrap_or_default());
                let target = self.targets.entry(key).or_default();
                let ok = if row.handle == 4 {
                    let sample = source::progress(actors, rows.schema, row);
                    target.progress.push((at, sample));
                    self.history.progress_samples += u64::from(actors.class_at(row) == Some(ORB));
                    sample.is_some()
                } else {
                    let user = source::user_id(
                        actors,
                        rows.schema,
                        parent(rows.fields, i, AUTH),
                        at.field_row_ordinal,
                    );
                    target.users.push((at, user));
                    user.is_some()
                };
                if !ok {
                    self.history.refused.push(at.field_row_ordinal);
                }
            }
            i += 1;
        }
    }

    fn attempt(
        &mut self,
        actors: &Actors,
        at: Position,
        last: Position,
        change: Option<(i32, Change)>,
    ) {
        let key = (
            at.source.actor_net_guid,
            at.source.object_net_guid.unwrap_or_default(),
        );
        let old = self.active.remove(&key);
        let mut replaced = None;
        if let Some((previous, i)) = old {
            let prior = &mut self.attempts[i];
            let ordered = prior.start.source.channel_index == at.source.channel_index
                && prior.start.precedes(at);
            let delta = change
                .filter(|_| ordered)
                .and_then(|(id, event)| Some((id.checked_sub(previous)?, event)));
            prior.end = match delta {
                Some((1, Change::Stop(finish))) => {
                    prior.last = Some(last);
                    End::Closed { finish }
                }
                Some((2, Change::Replace)) => {
                    prior.last = Some(last);
                    replaced = Some((prior.target, prior.orb, prior.component));
                    End::ClockReplaced
                }
                _ => End::Interrupted,
            };
        }
        let Some((id, change)) = change else {
            self.history.refused.push(at.field_row_ordinal);
            return;
        };
        let (target, orb, component) = match change {
            Change::Start { owner, component } => {
                let Some(actor) = actors
                    .get(owner)
                    .filter(|a| a.active(at.source) && matches!(a.class.as_ref(), ORB | RECLAIM))
                else {
                    return;
                };
                (
                    at,
                    Orb {
                        net_guid: owner,
                        opening: actor.opened.ordinal,
                    },
                    component,
                )
            }
            Change::Replace => {
                let Some(old) = replaced else { return };
                old
            }
            _ => return,
        };
        self.active.insert(key, (id, self.attempts.len()));
        self.attempts.push(Hold {
            orb,
            start: at,
            target,
            component,
            player: None,
            last: None,
            end: End::Open,
            reciprocal: None,
            positive_samples: 0,
            peak: None,
        });
    }

    pub fn finish(mut self, ctx: &Context) -> History {
        let mut cursor = ctx.cursor();
        for mut hold in self.attempts {
            cursor.before(hold.start.field_row_ordinal);
            let at = hold.start.source;
            hold.player = cursor
                .prior
                .body(at.actor_net_guid, at)
                .map(|b| b.player_state_net_guid);
            let id = hold.orb.net_guid;
            if let Some(target) = self.targets.get(&(id, hold.component)) {
                target.confirm(&mut hold);
            }
            match ctx.actors().get(id).map(|v| v.class.as_ref()) {
                Some(ORB) => self.history.holds.push(hold),
                Some(RECLAIM) => self.history.reclaims.push(hold),
                _ => self.history.refused.push(hold.start.field_row_ordinal),
            }
        }
        let mut cursor = ctx.cursor();
        self.history.calls.retain_mut(|call| {
            cursor.before(call.first.field_row_ordinal);
            match cursor.prior.body(call.body, call.first.source) {
                Some(body) => {
                    call.player = body.player_state_net_guid;
                    true
                }
                None => {
                    self.history.refused.push(call.first.field_row_ordinal);
                    false
                }
            }
        });
        self.history.match_calls(ctx.actors());
        self.history
    }
}
