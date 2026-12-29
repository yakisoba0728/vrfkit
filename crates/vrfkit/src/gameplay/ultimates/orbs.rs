//! Independent collection calls, reciprocal holds, progress and close stamps.
//! An orb collection is established without assuming a point was granted.
use super::Position;
use crate::{
    FieldRecord, PacketSchema, ReplayRecords,
    gameplay::{
        RecordProvenance,
        actors::Actors,
        counters::declared,
        records::parent,
        review::{Context, array, rpc},
    },
    groups::BOMB_GAME_STATE,
    wire::health,
};
use std::collections::{BTreeMap, BTreeSet};

const ORB: &str = "/Game/GameObjects/CollectibleOrbs/UltPointOrb.UltPointOrb_C";
const RECLAIM: &str = "/Game/Characters/AggroBot/S0/ReclaimOrbs/GameObject_Aggrobot_X_Reclaim_Orb.GameObject_Aggrobot_X_Reclaim_Orb_C";
const RPC: &str = "OrbPickedUpRPC";
const PARAMS: &str = "/Game/BaseGameState.BaseGameState_C:OrbPickedUpRPC";
const USER: &str = "/Script/ShooterGame.InteractableUserComponent";
const USABLE: &str = "/Script/ShooterGame.UsableComponent";
const AUTH: &str = "AuthUsingCharacters";
const FIELDS: [(&str, u32); 7] = [
    ("CurrentUsingComponent", 2976205367),
    ("UseFinishType", 985368745),
    ("ChangeId", 3631242266),
    ("CurrentUsingStartTime", 2319860043),
    ("Character", 1771532671),
    ("NetTimestamp", 1526373506),
    ("RespawnNumber", 1804051860),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Orb {
    pub net_guid: u32,
    pub opening: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Call {
    pub first: Position,
    pub body: u32,
    pub player: u32,
    pub orb: Orb,
}

impl Call {
    #[must_use]
    pub fn last_row(self) -> u64 {
        self.first.field_row_ordinal + 1
    }

    /// Both references use canonical encodings, so equality of the decoded
    /// pair here also implies equality of their payloads.
    #[must_use]
    pub fn twin(self, other: Self) -> bool {
        let a = self.first.source;
        let b = other.first.source;
        self.first.field_row_ordinal.checked_add(2) == Some(other.first.field_row_ordinal)
            && a.packet_id.checked_add(1) == Some(b.packet_id)
            && a.time_ms == b.time_ms
            && a.channel_index == b.channel_index
            && a.actor_net_guid == b.actor_net_guid
            && a.object_net_guid == b.object_net_guid
            && self.body == other.body
            && self.player == other.player
            && self.orb == other.orb
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Closed { finish: u8 },
    ClockReplaced,
    Interrupted,
    Open,
}

#[derive(Debug, Clone, PartialEq)]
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
    #[must_use]
    pub fn completed(&self) -> bool {
        matches!(self.end, End::Closed { finish: 1 })
            && self.player.is_some()
            && self.positive_samples > 0
            && self.reciprocal.is_some()
    }
    #[must_use]
    pub fn interrupted(&self) -> bool {
        matches!(self.end, End::Closed { finish: 2 })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Collection {
    /// Indices in History.calls. Neither physical delivery is removed.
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
    /// Gekko ability reclaim holds never enter the collection gate.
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
}

fn component(
    actors: &Actors,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    name: &str,
) -> Option<u32> {
    actors.class_at(row)?;
    let id = row.object_net_guid?;
    (id != 0 && id & 1 == 0 && schema.guid(id) == Some((name, Some(row.actor_net_guid))))
        .then_some(id)
}

fn target(
    actors: &Actors,
    schema: PacketSchema<'_>,
    rows: &[FieldRecord],
    ordinal: u64,
) -> Option<u32> {
    let root = rows.last()?;
    component(actors, schema, root, "Usable")?;
    if !declared(schema, root, 5, AUTH, 2354322982) {
        return None;
    }
    let tree = array::decode(rows, ordinal, 5, false, |_, h| {
        (h == 6).then_some((6, "User", false))
    })?;
    if tree.size == 0 && root.bit_count == 16 {
        return Some(0);
    }
    let [item] = tree.items.as_slice() else {
        return None;
    };
    let (_, child) = item.child(6)?;
    if tree.size != 1
        || root.bit_count != 48 + child.bit_count
        || schema.field(USABLE, 6) != Some(("User", 467255569))
    {
        return None;
    }
    let id = health::field_guid(child).ok()?;
    let ("InteractableUser", Some(owner)) = schema.guid(id)? else {
        return None;
    };
    (owner != 0 && id != 0 && id & 1 == 0).then_some(id)
}

#[derive(Debug, Clone, Copy)]
enum Update {
    Start(u32, u32),
    Clear(u8),
    Rewrite,
    Change,
}

fn user(
    actors: &Actors,
    schema: PacketSchema<'_>,
    rows: &[FieldRecord],
    version: &str,
) -> Option<(i32, Update)> {
    let first = rows.first()?;
    component(actors, schema, first, "InteractableUser")?;
    let mut slots = [None; 7];
    let mut previous = 1;
    for row in rows {
        let h = row.handle;
        let &(name, crc) = FIELDS.get(h.checked_sub(2)? as usize)?;
        if h <= previous || !declared(schema, row, h, name, crc) {
            return None;
        }
        slots[(h - 2) as usize] = Some(row);
        previous = h;
    }
    let [using, finish, change, start, character, clock, respawn] = slots;
    let id = health::field_int(change?).ok()?;
    if id <= 0 {
        return None;
    }
    let code = if let Some(f) = finish {
        Some(rpc::raw_byte(f, 2).filter(|v| *v <= 2)?)
    } else {
        None
    };
    if using.is_none()
        && start.is_none()
        && character.is_none()
        && clock.is_none()
        && respawn.is_none()
    {
        return (version != "12.10" && version != "12.11").then_some((id, Update::Change));
    }
    if matches!(version, "12.10" | "12.11" | "13.00") {
        return None;
    }
    let time = health::field_float(start?).ok()?;
    let stamp = health::field_float(clock?).ok()?;
    if using.is_none() && code.is_none() && character.is_none() && respawn.is_none() {
        return (time >= 0. && stamp >= 0.).then_some((id, Update::Rewrite));
    }
    let body = health::field_guid(character?).ok()?;
    let life = health::field_int(respawn?).ok()?;
    let object = health::field_guid(using?).ok()?;
    if object == 0 {
        let finish = code?;
        (matches!(finish, 1 | 2)
            && body == 0
            && life == -1
            && stamp.to_bits() == f32::MIN.to_bits()
            && time.to_bits() == (-1_f32).to_bits())
        .then_some((id, Update::Clear(finish)))
    } else {
        let ("Usable", Some(owner)) = schema.guid(object)? else {
            return None;
        };
        (owner != 0
            && owner != first.actor_net_guid
            && body == first.actor_net_guid
            && code.unwrap_or(0) == 0
            && life >= 0
            && time >= 0.
            && stamp >= 0.)
            .then_some((id, Update::Start(owner, object)))
    }
}

fn delivery(
    actors: &Actors,
    schema: PacketSchema<'_>,
    rows: &[FieldRecord],
    ordinal: u64,
) -> Option<Call> {
    let [a, b] = rows else {
        return None;
    };
    let class = rpc::route(actors, schema, a, RPC, 1724495172)?;
    if vrf_decode::canonical_group(class) != BOMB_GAME_STATE
        || a.handle != 9
        || !rpc::same(a, b)
        || a.field_name.as_deref() != Some("OrbPickedUpRPC.Orb Gatherer")
        || b.field_name.as_deref() != Some("OrbPickedUpRPC.Collectable Orb")
        || !rpc::argument(schema, a, PARAMS, 0, "Orb Gatherer", 2930585102)
        || !rpc::argument(schema, b, PARAMS, 1, "Collectable Orb", 2066098074)
        || !matches!(a.bit_count, 16 | 24)
        || !matches!(b.bit_count, 16 | 24)
    {
        return None;
    }
    let body = rpc::reference(a)?;
    let id = rpc::reference(b)?;
    let orb = actors.get(id)?;
    if body == 0
        || body & 1 != 0
        || id == 0
        || id & 1 != 0
        || schema.guid(id).is_some()
        || orb.class.as_ref() != ORB
        || !orb.active(RecordProvenance::of(a))
    {
        return None;
    }
    Some(Call {
        first: Position::new(a, ordinal),
        body,
        player: 0,
        orb: Orb {
            net_guid: id,
            opening: orb.opened.ordinal,
        },
    })
}

#[derive(Default)]
struct Target {
    authority: Vec<(Position, Option<u32>)>,
    progress: Vec<(Position, Option<f32>)>,
}

impl Target {
    fn confirm(&self, hold: &mut Hold) {
        let original = hold.target.source.time_ms;
        let start = hold.start.source.time_ms;
        let mut same = self
            .authority
            .iter()
            .filter(|(at, _)| at.source.time_ms == original);
        let candidate = same.next().or_else(|| {
            if start != original {
                return None;
            }
            let (sample, value) = self
                .progress
                .iter()
                .find(|(p, _)| p.source.time_ms >= start)?;
            if start.checked_add(8) != Some(sample.source.time_ms)
                || value.is_none_or(|v| (v * 1000. - 8.).abs() > 0.5)
            {
                return None;
            }
            let mut later = self.authority.iter().filter(|(p, _)| {
                p.source.time_ms > start && p.source.time_ms <= sample.source.time_ms
            });
            let w = later.next()?;
            (later.next().is_none()
                && w.0.source == sample.source
                && sample.field_row_ordinal.checked_add(2) == Some(w.0.field_row_ordinal))
            .then_some(w)
        });
        let Some((proof, user)) = candidate else {
            return;
        };
        if same.next().is_some()
            || user.is_none()
            || *user != hold.start.source.object_net_guid
            || self
                .authority
                .iter()
                .any(|(at, _)| original < at.source.time_ms && at.source.time_ms <= start)
        {
            return;
        }
        hold.reciprocal = Some(*proof);
        let Some(last) = hold.last else {
            return;
        };
        let end = last.source.time_ms;
        if proof.source.time_ms > end
            || self
                .authority
                .iter()
                .any(|(at, _)| at != proof && start < at.source.time_ms && at.source.time_ms < end)
        {
            return;
        }
        let mut count = 0;
        let mut peak = None::<f32>;
        for &(at, value) in &self.progress {
            if at.source.time_ms <= start || at.source.time_ms > end {
                continue;
            }
            let Some(n) = value else {
                return;
            };
            if n > 0. {
                count += 1;
                peak = Some(peak.map_or(n, |p| p.max(n)));
            }
        }
        hold.positive_samples = count;
        hold.peak = peak;
    }
}

#[derive(Default)]
pub(in crate::gameplay) struct Builder {
    history: History,
    targets: BTreeMap<(u32, u32), Target>,
    attempts: Vec<Hold>,
    active: BTreeMap<(u32, u32), (i32, usize)>,
}

impl Builder {
    pub fn observe(
        &mut self,
        actors: &Actors,
        batch: ReplayRecords<'_>,
        first: u64,
        version: &str,
    ) {
        self.history.opened += batch
            .actors
            .iter()
            .filter(|a| a.event == "open" && a.class_path.as_deref() == Some(ORB))
            .count() as u64;
        let mut i = 0;
        while let Some(row) = batch.fields.get(i) {
            let at = Position::new(row, first + i as u64);
            let group = row.group_path.as_ref();
            let name = row.field_name.as_deref().unwrap_or_default();
            let is_call = name.starts_with("OrbPickedUpRPC")
                || (row.handle == 9
                    && group
                        .strip_suffix("_ClassNetCache")
                        .is_some_and(|s| vrf_decode::canonical_group(s) == BOMB_GAME_STATE));
            if group == USER || is_call {
                let len = batch.fields[i..]
                    .iter()
                    .take_while(|r| {
                        r.group_path == row.group_path
                            && RecordProvenance::of(r) == at.source
                            && (!is_call || r.handle == row.handle)
                    })
                    .count();
                let rows = &batch.fields[i..i + len];
                if group == USER {
                    let update = user(actors, batch.schema, rows, version);
                    self.attempt(
                        actors,
                        at,
                        Position::new(&rows[len - 1], at.field_row_ordinal + len as u64 - 1),
                        update,
                    );
                } else if let Some(call) =
                    delivery(actors, batch.schema, rows, at.field_row_ordinal)
                {
                    self.history.calls.push(call);
                } else {
                    self.history.refused.push(at.field_row_ordinal);
                }
                i += len;
                continue;
            }
            if group == USABLE
                && matches!(row.handle, 4 | 5)
                && matches!(actors.class_at(row), Some(ORB | RECLAIM))
            {
                let obj = row.object_net_guid.unwrap_or_default();
                let entry = self.targets.entry((row.actor_net_guid, obj)).or_default();
                let valid = if row.handle == 4 {
                    let v = component(actors, batch.schema, row, "Usable")
                        .filter(|_| declared(batch.schema, row, 4, "HighestProgress", 3565224348))
                        .and_then(|_| health::field_float(row).ok())
                        .filter(|n| *n >= 0.);
                    entry.progress.push((at, v));
                    self.history.progress_samples += u64::from(actors.class_at(row) == Some(ORB));
                    v.is_some()
                } else {
                    let v = target(
                        actors,
                        batch.schema,
                        parent(batch.fields, i, AUTH),
                        at.field_row_ordinal,
                    );
                    entry.authority.push((at, v));
                    v.is_some()
                };
                if !valid {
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
        update: Option<(i32, Update)>,
    ) {
        let key = (
            at.source.actor_net_guid,
            at.source.object_net_guid.unwrap_or_default(),
        );
        let old = self.active.remove(&key);
        if update.is_none() {
            self.history.refused.push(at.field_row_ordinal);
        }
        let mut replaced = None;
        if let Some((id, index)) = old {
            let hold = &mut self.attempts[index];
            let delta = update
                .and_then(|(next, _)| next.checked_sub(id))
                .filter(|_| {
                    at.source.channel_index == hold.start.source.channel_index
                        && hold.start.precedes(at)
                });
            hold.end = match (update, delta) {
                (Some((_, Update::Clear(finish))), Some(1)) => {
                    hold.last = Some(last);
                    End::Closed { finish }
                }
                (Some((_, Update::Rewrite)), Some(2)) => {
                    hold.last = Some(last);
                    replaced = Some((hold.target, hold.orb, hold.component));
                    End::ClockReplaced
                }
                _ => End::Interrupted,
            };
        }
        let Some((id, event)) = update else {
            return;
        };
        let (target, orb, component) = match (event, replaced) {
            (Update::Start(owner, component), _) => {
                let Some(actor) = actors.get(owner) else {
                    return;
                };
                if !actor.active(at.source) || !matches!(actor.class.as_ref(), ORB | RECLAIM) {
                    return;
                }
                (
                    at,
                    Orb {
                        net_guid: owner,
                        opening: actor.opened.ordinal,
                    },
                    component,
                )
            }
            (Update::Rewrite, Some(old)) => old,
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

    pub fn finish(mut self, context: &Context) -> History {
        let mut cursor = context.cursor();
        for mut h in self.attempts {
            cursor.before(h.start.field_row_ordinal);
            h.player = cursor
                .prior
                .body(h.start.source.actor_net_guid, h.start.source)
                .map(|b| b.player_state_net_guid);
            if let Some(e) = self.targets.get(&(h.orb.net_guid, h.component)) {
                e.confirm(&mut h);
            }
            match context
                .actors()
                .get(h.orb.net_guid)
                .map(|a| a.class.as_ref())
            {
                Some(ORB) => self.history.holds.push(h),
                Some(RECLAIM) => self.history.reclaims.push(h),
                _ => self.history.refused.push(h.start.field_row_ordinal),
            }
        }
        let mut cursor = context.cursor();
        self.history.calls.retain_mut(|c| {
            cursor.before(c.first.field_row_ordinal);
            if let Some(body) = cursor.prior.body(c.body, c.first.source) {
                c.player = body.player_state_net_guid;
                true
            } else {
                self.history.refused.push(c.first.field_row_ordinal);
                false
            }
        });
        self.history.collect(context.actors());
        self.history
    }
}

impl History {
    fn collect(&mut self, actors: &Actors) {
        let mut matched = BTreeSet::new();
        let mut groups = BTreeMap::<Orb, Vec<usize>>::new();
        for (i, call) in self.calls.iter().enumerate() {
            groups.entry(call.orb).or_default().push(i);
        }
        for (orb, indices) in groups {
            let [first, second] = indices.as_slice() else {
                continue;
            };
            let a = self.calls[*first];
            let b = self.calls[*second];
            let mut attempts = self
                .holds
                .iter()
                .enumerate()
                .filter(|(_, h)| h.orb == orb && h.completed());
            let (Some((index, h)), None) = (attempts.next(), attempts.next()) else {
                continue;
            };
            let Some(end) = actors.get(orb.net_guid).and_then(|o| o.closed) else {
                continue;
            };
            if a.twin(b)
                && end.time == a.first.source.time_ms
                && end.packet >= b.first.source.packet_id
                && h.last.is_some_and(|p| p.source.time_ms == end.time)
                && h.start.source.actor_net_guid == a.body
                && h.player == Some(a.player)
            {
                self.receipts.push(Collection {
                    first: *first,
                    second: *second,
                    hold: index,
                    close_row: end.ordinal,
                });
                matched.extend([*first, *second]);
            }
        }
        self.receipts.sort_unstable_by_key(|c| c.first);
        self.unmatched = (0..self.calls.len())
            .filter(|i| !matched.contains(i))
            .collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gameplay::tests::{declaration, open};

    fn at(row: u64, ms: u32, packet: u32) -> Position {
        let mut field = declaration(packet, 4, 8);
        field.time_ms = ms;
        field.object_net_guid = Some(12);
        Position::new(&field, row)
    }

    fn actors() -> Actors {
        let mut actors = Actors::default();
        let mut orb = open(10, ORB);
        actors.observe(&orb, |_| true);
        orb.event = "close";
        orb.time_ms = 200;
        orb.packet_id = 50;
        actors.observe(&orb, |_| true);
        actors
    }

    fn sample() -> History {
        let orb = Orb {
            net_guid: 10,
            opening: 0,
        };
        let call = Call {
            first: at(15, 200, 45),
            body: 4,
            player: 6,
            orb,
        };
        let hold = Hold {
            orb,
            start: at(1, 50, 2),
            target: at(1, 50, 2),
            component: 8,
            player: Some(6),
            last: Some(at(20, 200, 49)),
            end: End::Closed { finish: 1 },
            reciprocal: Some(at(2, 50, 3)),
            positive_samples: 3,
            peak: Some(0.9),
        };
        History {
            calls: vec![
                call,
                Call {
                    first: at(17, 200, 46),
                    ..call
                },
            ],
            holds: vec![hold],
            ..Default::default()
        }
    }

    #[test]
    fn preserve_both_deliveries_and_the_close_without_assuming_a_point() {
        let mut h = sample();
        h.collect(&actors());
        assert_eq!(
            h.receipts,
            [Collection {
                first: 0,
                second: 1,
                hold: 0,
                close_row: 1
            }]
        );
        assert_eq!(h.for_player(6).count(), 1);
        assert_eq!(h.calls.len(), 2);
        assert!(h.unmatched.is_empty());
    }

    #[test]
    fn adjacency_clock_actor_and_generation_must_all_agree() {
        let h = sample();
        let [a, b] = [h.calls[0], h.calls[1]];
        for f in [at(18, 200, 46), at(17, 201, 46), at(17, 200, 47)] {
            assert!(!a.twin(Call { first: f, ..b }));
        }
        let mut c = b;
        c.first.source.channel_index += 1;
        assert!(!a.twin(c));
        assert!(!a.twin(Call { player: 8, ..b }));
        assert!(!a.twin(Call {
            orb: Orb {
                opening: 1,
                ..b.orb
            },
            ..b
        }));
        assert!(!a.twin(Call { body: 6, ..b }));
    }

    #[test]
    fn missing_or_extra_delivery_interrupted_hold_and_ambiguous_completion_are_withheld() {
        for kind in 0..7 {
            let mut h = sample();
            match kind {
                0 => {
                    h.calls.pop();
                }
                1 => h.calls.push(h.calls[1]),
                2 => h.holds.push(h.holds[0].clone()),
                3 => h.holds[0].end = End::Closed { finish: 2 },
                4 => h.holds[0].positive_samples = 0,
                5 => h.holds[0].reciprocal = None,
                _ => h.holds[0].player = Some(8),
            }
            h.collect(&actors());
            assert!(h.receipts.is_empty());
            assert_eq!(h.unmatched.len(), h.calls.len());
            assert_eq!(h.interrupted().count(), usize::from(kind == 3));
        }
    }

    #[test]
    fn malformed_sample_or_replaced_authority_blocks_all_progress() {
        let mut hold = sample().holds.remove(0);
        hold.reciprocal = None;
        hold.positive_samples = 0;
        hold.peak = None;
        let mut target = Target {
            authority: vec![(at(2, 50, 3), Some(12))],
            progress: vec![
                (at(3, 50, 4), Some(0.8)),
                (at(4, 100, 5), Some(0.2)),
                (at(5, 200, 6), None),
            ],
        };
        target.confirm(&mut hold);
        assert!(!hold.completed());
        target.progress.pop();
        target.authority.push((at(5, 160, 7), Some(16)));
        target.confirm(&mut hold);
        assert!(!hold.completed());
        target.authority.pop();
        target.confirm(&mut hold);
        assert_eq!(hold.peak, Some(0.2));
        assert!(hold.completed());
    }

    #[test]
    fn one_tick_late_authority_needs_adjacent_progress_and_matching_clock() {
        for i in 0..6 {
            let mut hold = sample().holds.remove(0);
            hold.reciprocal = None;
            hold.positive_samples = 0;
            hold.peak = None;
            let mut t = Target {
                authority: vec![(at(5, 58, 4), Some(12))],
                progress: vec![(at(3, 58, 4), Some(0.007813))],
            };
            match i {
                1 => t.authority[0].0.source.packet_id += 1,
                2 => t.authority[0].1 = Some(14),
                3 => t.progress[0].1 = Some(0.4),
                4 => t.progress[0].0.field_row_ordinal += 1,
                5 => t.authority.push(t.authority[0]),
                _ => {}
            }
            t.confirm(&mut hold);
            assert_eq!(hold.completed(), i == 0);
        }
    }

    #[test]
    fn change_id_rewrite_preserves_target_and_requires_its_own_clear() {
        let mut b = Builder::default();
        let actors = actors();
        let p = at(1, 50, 2);
        b.attempt(&actors, p, p, Some((2, Update::Start(10, 8))));
        let q = at(4, 80, 3);
        b.attempt(&actors, q, q, Some((4, Update::Rewrite)));
        assert_eq!(b.attempts[0].end, End::ClockReplaced);
        assert_eq!(b.attempts[1].target, p);
        assert_eq!(b.attempts[1].end, End::Open);
        let end = at(11, 140, 6);
        b.attempt(&actors, end, end, Some((6, Update::Clear(1))));
        assert_eq!(b.attempts[1].end, End::Interrupted);
    }
}
