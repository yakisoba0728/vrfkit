//! A sparse reward is evidence of a potential grant. Only an explicit
//! increase of the sixth word is a pulse. No currency type is inferred.
use super::Position;
use crate::{
    FieldRecord, PacketSchema, ReplayRecords,
    gameplay::{
        actors::Actors,
        counters,
        records::parent,
        review::{Context, array},
        summary::rewards::merge,
    },
    groups::OWNER_EXCLUSIVE_PLAYER_INFO as INFO,
    wire::{RewardWrite, TrackedRewards, health},
};
use std::collections::BTreeMap;
use vrf_decode::replicated::tracked_rewards;

const ARRAY: &str = "TrackedRewards";
const MEMBERS: [(&str, u32); 15] = [
    (ARRAY, 976048801),
    ("Rewards", 580216021),
    ("Rewards", 2586379184),
    ("Rewards", 2291969118),
    ("Rewards", 807455547),
    ("Rewards", 2918708098),
    ("Rewards", 357274855),
    ("Rewards", 134101769),
    ("Rewards", 3208797292),
    ("Rewards", 3877719098),
    ("RewardName", 1337472711),
    ("LocalizedRewardName", 483770233),
    ("InstancesOfReward", 2922243316),
    ("RewardGrantStrategy", 3589631714),
    ("Source", 1118571008),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Kill,
    Death,
    Plant,
    Defuse,
    Orb,
}

/// The prior PlayerInfo reference identifies the reporter. Common controller
/// ownership is an independent cross-check which can disappear on disconnect.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Binding {
    pub direct: Option<Position>,
    pub shared_owner_state: Option<u32>,
}

impl Binding {
    #[must_use]
    pub fn player(self) -> Option<u32> {
        let state = self.direct?.source.actor_net_guid;
        self.shared_owner_state
            .is_none_or(|p| p == state)
            .then_some(state)
    }
}

/// The last edit of a different slot containing the same reward data before
/// this parent. The repeat is evidence about array layout, never a deduction
/// from a pulse or proof of a second award.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotWitness {
    pub slot: u8,
    pub position: Position,
    pub first_row: u64,
}

/// A single touched slot after sparse application. A rename starts a new life
/// but an absent field still inherits its prior wire value.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Edit {
    pub position: Position,
    pub binding: Binding,
    pub first_row: u64,
    /// Bits 0-8 select reward words. Bits 9-13 select name, localized text,
    /// instances, grant strategy and source respectively.
    pub presence: u16,
    pub value: RewardWrite,
    pub previous_r5: Option<u32>,
    /// A unique earlier copy displaced in this exact update. Comparison uses
    /// all nine words, the label, instances, strategy and source.
    pub prior_slot: Option<SlotWitness>,
}

impl Edit {
    fn displaced(&self, before: &[usize], after: &Slots, edits: &[Edit]) -> Option<SlotWitness> {
        self.amount()?;
        self.role()?;
        let player = self.binding.player()?;
        let v = &self.value;
        if v.instances.is_none() || v.words.iter().any(Option::is_none) {
            return None;
        }
        let same = |i: &usize| {
            let a = &edits[*i].value;
            a.words == v.words
                && a.name == v.name
                && a.instances == v.instances
                && a.grant_strategy == v.grant_strategy
                && a.source == v.source
        };
        let mut candidates = before.iter().copied().filter(same);
        let old = &edits[candidates.next()?];
        if candidates.next().is_some()
            || after.values().copied().filter(same).count() != 1
            || old.value.index == v.index
            || old.binding.player() != Some(player)
            || old.position.source.actor_net_guid != self.position.source.actor_net_guid
            || old.position.field_row_ordinal >= self.position.field_row_ordinal
            || old.position.source.time_ms > self.position.source.time_ms
            || old.position.source.packet_id > self.position.source.packet_id
        {
            return None;
        }
        Some(SlotWitness {
            slot: old.value.index,
            position: old.position,
            first_row: old.first_row,
        })
    }

    #[must_use]
    pub fn transmitted(&self, word: usize) -> bool {
        word < 9 && (self.presence & (1 << word)) != 0
    }

    #[must_use]
    pub fn amount(&self) -> Option<u32> {
        if !self.transmitted(5) {
            return None;
        }
        let current = r5(&self.value)?;
        let previous = if self.first_row == self.position.field_row_ordinal {
            0
        } else {
            self.previous_r5?
        };
        current.checked_sub(previous).filter(|n| *n != 0)
    }

    #[must_use]
    pub fn role(&self) -> Option<Role> {
        if self.value.grant_strategy != Some(0) {
            return None;
        }
        match (self.value.name.as_deref()?, self.value.source?) {
            ("Kill", 1) => Some(Role::Kill),
            ("Death", 2) => Some(Role::Death),
            ("SP1-K3 Inititated", 3) => Some(Role::Plant),
            ("BombDefused", 3) => Some(Role::Defuse),
            _ => None,
        }
    }
}

fn r5(value: &RewardWrite) -> Option<u32> {
    value.words[5].map(u32::from_le_bytes)
}

fn presence(value: &RewardWrite) -> u16 {
    let mut mask = 0;
    for (i, _) in value.word_writes() {
        mask |= 1 << i;
    }
    for (i, present) in [
        value.name.is_some(),
        value.localized_name.is_some(),
        value.instances.is_some(),
        value.grant_strategy.is_some(),
        value.source.is_some(),
    ]
    .into_iter()
    .enumerate()
    {
        if present {
            mask |= 1 << (9 + i);
        }
    }
    mask
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Renamed,
    Truncated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retirement {
    pub at: Position,
    pub slot: u8,
    pub first_row: u64,
    pub reason: Reason,
}

#[derive(Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct History {
    pub edits: Vec<Edit>,
    pub retirements: Vec<Retirement>,
    pub windows: u64,
    pub transmitted_words: u64,
    pub zero_words: u64,
    pub refused: Vec<u64>,
}

impl History {
    pub fn pulses(&self) -> impl Iterator<Item = (&Edit, u32)> {
        self.edits.iter().filter_map(|e| Some((e, e.amount()?)))
    }

    /// Positive writes with a unique equal reward displaced from another slot.
    pub fn slot_repeats(&self) -> impl Iterator<Item = (&Edit, SlotWitness)> {
        self.edits.iter().filter_map(|e| Some((e, e.prior_slot?)))
    }

    pub fn life(&self, info: u32, slot: u8, first_row: u64) -> impl Iterator<Item = &Edit> {
        self.edits.iter().filter(move |e| {
            e.position.source.actor_net_guid == info
                && e.value.index == slot
                && e.first_row == first_row
        })
    }
}

type Slots = BTreeMap<u8, usize>;

impl History {
    fn apply(&mut self, slots: &mut Slots, at: Position, binding: Binding, delta: TrackedRewards) {
        self.windows += 1;
        let start = self.edits.len();
        let before = if delta
            .writes
            .iter()
            .any(|v| r5(v).is_some_and(|word| word > 0))
        {
            slots.values().copied().collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        for (slot, index) in slots.split_off(&delta.capacity) {
            self.retirements.push(Retirement {
                at,
                slot,
                first_row: self.edits[index].first_row,
                reason: Reason::Truncated,
            });
        }
        for write in delta.writes {
            let slot = write.index;
            let previous = slots.insert(slot, self.edits.len()).map(|i| &self.edits[i]);
            let previous_r5 = previous.and_then(|e| r5(&e.value));
            let mut first_row = at.field_row_ordinal;
            let presence = presence(&write);
            for (_, word) in write.word_writes() {
                self.transmitted_words += 1;
                self.zero_words += u64::from(word == 0);
            }
            let value = if let Some(prior) = previous {
                if write.name.is_some() && write.name != prior.value.name {
                    self.retirements.push(Retirement {
                        at,
                        slot,
                        first_row: prior.first_row,
                        reason: Reason::Renamed,
                    });
                } else {
                    first_row = prior.first_row;
                }
                let mut old = prior.value.clone();
                merge(&mut old, write);
                old
            } else {
                write
            };
            self.edits.push(Edit {
                position: at,
                binding,
                first_row,
                presence,
                value,
                previous_r5,
                prior_slot: None,
            });
        }
        // Compare only complete snapshots, including simultaneous rewrites
        // of later slots. Visit both sides so duplicates cannot masquerade as moves.
        if !before.is_empty() {
            for i in start..self.edits.len() {
                self.edits[i].prior_slot = self.edits[i].displaced(&before, slots, &self.edits);
            }
        }
    }
}

fn child_value(row: &FieldRecord, key: u32, write: &RewardWrite) -> bool {
    if row.value.is_none() {
        return true;
    }
    match key {
        10 => row.value_str() == write.name.as_deref(),
        11 => write
            .localized_name
            .as_ref()
            .is_some_and(|t| row.value_str() == Some(t.to_json().as_str())),
        12 => row.value_i64() == write.instances.map(i64::from),
        13 => row.value_i64() == write.grant_strategy.map(i64::from),
        14 => row.value_i64() == write.source.map(i64::from),
        _ => false,
    }
}

fn decode(
    actors: &Actors,
    schema: PacketSchema<'_>,
    rows: &[FieldRecord],
    ordinal: u64,
    h: u32,
) -> Option<TrackedRewards> {
    let row = rows.last()?;
    if row.object_net_guid.is_some()
        || actors.class_at(row)? != INFO
        || row.group_path.as_ref() != INFO
        || !counters::declared(schema, row, h, ARRAY, MEMBERS[0].1)
        || !row.value.is_none()
    {
        return None;
    }
    let raw = row.raw_bits.as_deref()?;
    let delta = tracked_rewards(raw, row.bit_count, h).ok()?;
    let expanded = if rows.len() == 1 {
        None
    } else {
        Some(array::decode(rows, ordinal, h, false, |_, handle| {
            let key = handle.checked_sub(h)?;
            let member = MEMBERS.get(key as usize)?;
            Some((key, member.0, false))
        })?)
    };
    if expanded
        .as_ref()
        .is_some_and(|t| t.items.len() != delta.writes.len())
    {
        return None;
    }
    for (j, write) in delta.writes.iter().enumerate() {
        let mask = presence(write);
        for key in 1..=14 {
            if mask & (1 << (key - 1)) == 0 {
                continue;
            }
            if schema.field(INFO, h + key) != Some(MEMBERS[key as usize]) {
                return None;
            }
            if let Some(tree) = &expanded {
                let (_, child) = tree.items[j].child(key)?;
                if !child_value(child, key, write) {
                    return None;
                }
            }
        }
    }
    Some(delta)
}

#[derive(Default)]
pub(in crate::gameplay) struct Builder {
    players: BTreeMap<u32, (Position, u32)>,
    windows: Vec<(Position, Option<Position>, Option<TrackedRewards>)>,
}

impl Builder {
    pub fn observe(
        &mut self,
        actors: &Actors,
        batch: ReplayRecords<'_>,
        first: u64,
        version: &str,
    ) {
        let slot = if version <= "12.05" { 26 } else { 29 };
        let array = if version <= "12.03" { 21 } else { 18 };
        for (i, row) in batch.fields.iter().enumerate() {
            let name = row.field_name.as_deref();
            let actor = row.actor_net_guid;
            if (row.handle == slot || name == Some("PlayerInfo"))
                && counters::player(&row.group_path)
            {
                self.players.remove(&actor);
                if row.object_net_guid.is_none()
                    && actors.class_at(row) == Some(row.group_path.as_ref())
                    && counters::declared(batch.schema, row, slot, "PlayerInfo", 2773443645)
                {
                    if let Ok(target) = health::field_guid(row) {
                        if target != 0 && target & 1 == 0 {
                            self.players
                                .insert(actor, (Position::new(row, first + i as u64), target));
                        }
                    }
                }
            } else if row.group_path.as_ref() == INFO
                && (name == Some(ARRAY) || row.handle == array)
            {
                let at = Position::new(row, first + i as u64);
                let mut candidates = self.players.values().filter_map(|&(p, target)| {
                    (target == actor
                        && p.precedes(at)
                        && actors.get(p.source.actor_net_guid)?.active(at.source))
                    .then_some(p)
                });
                let direct = candidates.next().filter(|_| candidates.next().is_none());
                let rows = parent(batch.fields, i, ARRAY);
                self.windows.push((
                    at,
                    direct,
                    decode(actors, batch.schema, rows, at.field_row_ordinal, array),
                ));
            }
        }
    }

    pub fn finish(self, context: &Context) -> History {
        let mut cursor = context.cursor();
        let mut history = History::default();
        let mut slots = BTreeMap::<u32, Slots>::new();
        for (at, direct, delta) in self.windows {
            let actor = at.source.actor_net_guid;
            let Some(delta) = delta else {
                history.refused.push(at.field_row_ordinal);
                slots.remove(&actor);
                continue;
            };
            cursor.before(at.field_row_ordinal);
            let binding = Binding {
                direct,
                shared_owner_state: cursor.reporter(actor, at.source),
            };
            history.apply(slots.entry(actor).or_default(), at, binding, delta);
        }
        history
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gameplay::tests::declaration;

    fn patch(
        i: u64,
        words: Option<u32>,
        name: Option<&str>,
        source: Option<u8>,
    ) -> (Position, TrackedRewards) {
        let mut value = RewardWrite {
            index: 1,
            name: name.map(str::to_owned),
            source,
            ..Default::default()
        };
        if i == 1 {
            value.grant_strategy = Some(0);
            value.instances = Some(0);
        }
        value.words[5] = words.map(u32::to_le_bytes);
        let at = Position::new(&declaration(1, 8, 4), i);
        (
            at,
            TrackedRewards {
                capacity: 2,
                writes: vec![value],
                trailing_zero: false,
            },
        )
    }

    fn payload(index: u8) -> RewardWrite {
        let mut value = RewardWrite {
            index,
            name: Some("Kill".to_owned()),
            source: Some(1),
            grant_strategy: Some(0),
            instances: Some(1),
            words: [Some([0; 4]); 9],
            ..Default::default()
        };
        value.words[5] = Some(1_u32.to_le_bytes());
        value
    }

    fn changed_slots(
        initial: Vec<RewardWrite>,
        current: Vec<RewardWrite>,
        capacity: u8,
        player: u32,
    ) -> History {
        let mut h = History::default();
        let mut slots = Slots::new();
        for (row, p, capacity, writes) in [(1, 6, 3, initial), (2, player, capacity, current)] {
            h.apply(
                &mut slots,
                Position::new(&declaration(1, 8, 4), row),
                Binding {
                    direct: Some(Position::new(&declaration(1, p, 8), 0)),
                    shared_owner_state: Some(p),
                },
                TrackedRewards {
                    capacity,
                    writes,
                    trailing_zero: false,
                },
            );
        }
        h
    }

    #[test]
    fn displaced_slot_retains_both_pulses_and_checks_later_edits() {
        let clear = RewardWrite {
            index: 2,
            name: Some("Death".to_owned()),
            source: Some(2),
            ..Default::default()
        };
        let h = changed_slots(vec![payload(2)], vec![payload(0), clear], 3, 6);
        let (e, prior) = h.slot_repeats().next().unwrap();
        assert_eq!((e.value.index, prior.slot, prior.first_row), (0, 2, 1));
        assert_eq!(prior.position, h.edits[0].position);
        assert_eq!(h.pulses().count(), 2);
        assert_eq!(h.life(8, 2, 1).count(), 1);
        let shortened = changed_slots(vec![payload(2)], vec![payload(1)], 2, 6);
        assert_eq!(shortened.slot_repeats().count(), 1);
    }

    #[test]
    fn repeated_payload_must_be_unique_on_both_sides_and_change_slots() {
        for h in [
            changed_slots(vec![payload(2)], vec![payload(0)], 3, 6),
            changed_slots(vec![payload(1), payload(2)], vec![payload(0)], 1, 6),
            changed_slots(vec![payload(2)], vec![payload(0), payload(1)], 2, 6),
            changed_slots(vec![payload(2)], vec![payload(0)], 1, 10),
        ] {
            assert_eq!(h.slot_repeats().count(), 0);
        }
    }

    #[test]
    fn slot_repeat_requires_all_words_and_metadata() {
        let mut missing = payload(1);
        missing.words[0] = None;
        let mut different = payload(0);
        different.words[8] = Some(4_u32.to_le_bytes());
        let mut count = payload(0);
        count.instances = Some(2);
        let mut strategy = payload(0);
        strategy.grant_strategy = Some(1);
        for delta in [missing, different, count, strategy] {
            let h = changed_slots(vec![payload(2)], vec![delta], 2, 6);
            assert_eq!(h.slot_repeats().count(), 0);
        }
    }

    #[test]
    fn renamed_slot_retains_omissions_but_never_replays_a_pulse() {
        let mut slots = Slots::new();
        let mut h = History::default();
        for (at, delta) in [
            patch(1, Some(3), Some("Kill"), Some(1)),
            patch(2, None, Some("Death"), Some(2)),
            patch(3, Some(5), None, None),
            patch(4, Some(0), None, None),
            patch(5, Some(1), Some("Kill"), Some(1)),
        ] {
            h.apply(&mut slots, at, Binding::default(), delta);
        }
        assert_eq!(h.zero_words, 1);
        assert_eq!(h.transmitted_words, 4);
        assert_eq!(
            h.pulses().map(|(e, n)| (e.role(), n)).collect::<Vec<_>>(),
            [
                (Some(Role::Kill), 3),
                (Some(Role::Death), 2),
                (Some(Role::Kill), 1)
            ]
        );
        let rename = &h.edits[1];
        assert_eq!(r5(&rename.value), Some(3));
        assert_eq!(rename.presence, (1 << 9) | (1 << 13));
        assert!(!rename.transmitted(5));
        assert!(!rename.transmitted(usize::MAX));
        assert_eq!(h.life(8, 1, 2).count(), 3);
        assert_eq!(h.retirements.len(), 2);
    }

    #[test]
    fn a_truncate_discards_the_word_and_its_role_and_an_unknown_prior_stays_unknown() {
        let mut h = History::default();
        let mut slots = Slots::new();
        let (at, delta) = patch(1, None, Some("Kill"), Some(1));
        h.apply(&mut slots, at, Binding::default(), delta);
        let (at, delta) = patch(2, Some(5), None, None);
        h.apply(&mut slots, at, Binding::default(), delta);
        assert_eq!(h.pulses().count(), 0);
        h.apply(
            &mut slots,
            at,
            Binding::default(),
            TrackedRewards {
                capacity: 1,
                writes: vec![],
                trailing_zero: true,
            },
        );
        let (at, delta) = patch(4, Some(1), None, None);
        h.apply(&mut slots, at, Binding::default(), delta);
        assert_eq!(h.edits[2].role(), None);
        assert_eq!(h.edits[2].amount(), Some(1));
        assert_eq!(h.edits[2].previous_r5, None);
        assert_eq!(h.retirements[0].reason, Reason::Truncated);
    }

    #[test]
    fn a_controller_disagreement_withholds_the_link_and_an_absent_owner_does_not_prove_it() {
        let direct = Some(Position::new(&declaration(1, 10, 8), 1));
        assert_eq!(
            Binding {
                direct,
                shared_owner_state: Some(4)
            }
            .player(),
            None
        );
        assert_eq!(
            Binding {
                direct,
                shared_owner_state: None
            }
            .player(),
            Some(10)
        );
        assert_eq!(
            Binding {
                direct: None,
                shared_owner_state: Some(10)
            }
            .player(),
            None
        );
    }

    #[test]
    fn a_first_write_without_a_matching_source_or_strategy_cannot_name_an_action() {
        let (at, mut delta) = patch(1, Some(2), Some("Kill"), Some(2));
        let mut h = History::default();
        let mut slots = Slots::new();
        h.apply(&mut slots, at, Binding::default(), delta.clone());
        delta.writes[0].source = Some(1);
        delta.writes[0].grant_strategy = Some(1);
        h.apply(&mut slots, at, Binding::default(), delta);
        assert!(h.edits.iter().all(|e| e.role().is_none()));
    }
}
