#![forbid(unsafe_code)]

//! Sparse RoundInfos arrays and the unique controller matching each owner
//! info actor to its player state at a (time, packet) boundary.
use super::{Coverage, Error, PlayerRoundInfo, Roster, Snapshot, source::check};
use crate::{groups::INFO, records::split_index};
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use vrf_base::Cursor;
use vrf_decode::structs::decode_round_infos;
use vrf_records::{FieldRecord, PacketSchema};

type Point = (u32, u32);
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Side {
    Info,
    Player,
}

const MEMBERS: [(&str, u32); 5] = [
    ("RoundNumber", 3_206_196_468),
    ("StartOfRoundMoney", 2_663_644_575),
    ("StartOfRoundLoadoutValue", 645_144_304),
    ("EndOfRoundMoney", 37_311_277),
    ("EndOfRoundLoadoutValue", 1_601_533_977),
];

struct Edit {
    point: Point,
    actor: u32,
    ordinal: u64,
    values: PlayerRoundInfo,
}

#[derive(Default)]
pub(super) struct Updates {
    controllers: BTreeMap<(Point, Side, u32), Option<u32>>,
    edits: Vec<Edit>,
}

impl Updates {
    pub fn owner(&mut self, point: Point, side: Side, actor: u32, target: u32) {
        let current = self
            .controllers
            .entry((point, side, actor))
            .or_insert(Some(target));
        if *current != Some(target) {
            *current = None;
        }
    }

    pub fn decode(
        &mut self,
        schema: PacketSchema<'_>,
        handle: u32,
        rows: &[FieldRecord],
        ordinal: u64,
    ) -> Result<(), Error> {
        let (parent, children) = rows.split_last().ok_or(Error::RoundInfos)?;
        check(schema, parent, handle, "RoundInfos", 2_783_881_932)?;
        let mut labels = [None; 48];
        for (index, sig) in MEMBERS.into_iter().enumerate() {
            let slot = handle as usize + 1 + index;
            if schema.field(INFO, slot as u32) != Some(sig) {
                return Err(Error::Field);
            }
            labels[slot] = Some(sig.0);
        }
        let raw = parent.raw_bits.as_deref().ok_or(Error::RoundInfos)?;
        if !parent.value.is_none() || !vrf_decode::is_zero_padded(raw, parent.bit_count) {
            return Err(Error::RoundInfos);
        }
        let mut input =
            Cursor::with_bit_len(raw, parent.bit_count.into()).map_err(|_| Error::RoundInfos)?;
        let infos = decode_round_infos(&mut input, &labels).map_err(|_| Error::RoundInfos)?;
        let mut children = children.iter();
        for info in infos {
            let values = [
                info.round_number,
                info.start_of_round_money,
                info.start_of_round_loadout_value,
                info.end_of_round_money,
                info.end_of_round_loadout_value,
            ];
            if values.iter().all(Option::is_none) {
                continue;
            }
            for ((name, _), value) in MEMBERS.into_iter().zip(values) {
                let Some(n) = value else { continue };
                let child = children.next().ok_or(Error::RoundInfos)?;
                let key = child
                    .field_name
                    .as_deref()
                    .and_then(|s| s.strip_prefix("RoundInfos"))
                    .and_then(split_index);
                if key != Some((info.index as usize, name))
                    || child.value_i64() != Some(n.into())
                    || child.handle != 0
                    || child.bit_count != 0
                    || child.compatible_checksum.is_some()
                    || child.raw_bits.is_some()
                {
                    return Err(Error::RoundInfos);
                }
            }
            self.edits.push(Edit {
                point: (parent.time_ms, parent.packet_id),
                actor: parent.actor_net_guid,
                ordinal,
                values: info,
            });
        }
        if children.next().is_some() {
            return Err(Error::RoundInfos);
        }
        Ok(())
    }

    pub fn join(mut self, roster: &Roster, stats: &mut Coverage) -> Vec<Snapshot> {
        stats.ambiguous_owner_updates =
            self.controllers.values().filter(|x| x.is_none()).count() as u64;
        let mut edges = self.controllers.into_iter().peekable();
        let (mut info, mut states) = (Owners::default(), Owners::default());
        let mut snapshots = BTreeMap::new();
        self.edits.sort_unstable_by_key(|e| (e.point, e.ordinal));
        for edit in self.edits {
            while let Some(((_, side, id), controller)) =
                edges.next_if(|((point, _, _), _)| *point <= edit.point)
            {
                let links = match side {
                    Side::Info => &mut info,
                    Side::Player => &mut states,
                };
                links.replace(id, controller);
            }
            let actor = edit.actor;
            let state = info
                .controllers
                .get(&actor)
                .copied()
                .filter(|&c| info.unique(c) == Some(actor))
                .and_then(|c| states.unique(c))
                .filter(|&id| id != actor && roster.state(id).is_some_and(|p| p.subject.is_some()));
            match snapshots.entry((actor, edit.values.index)) {
                Entry::Vacant(v) => {
                    v.insert(Snapshot::initial(edit, state));
                }
                Entry::Occupied(mut v) => v.get_mut().merge(edit, state),
            }
        }
        snapshots.into_values().collect()
    }
}

#[derive(Default)]
struct Owners {
    controllers: BTreeMap<u32, u32>,
    actors: BTreeMap<u32, BTreeSet<u32>>,
}
impl Owners {
    fn replace(&mut self, id: u32, controller: Option<u32>) {
        if let Some(old) = self.controllers.remove(&id) {
            if let Some(set) = self.actors.get_mut(&old) {
                set.remove(&id);
            }
        }
        if let Some(next) = controller.filter(|&v| v != 0) {
            self.controllers.insert(id, next);
            self.actors.entry(next).or_default().insert(id);
        }
    }
    fn unique(&self, id: u32) -> Option<u32> {
        let actors = self.actors.get(&id)?;
        actors.first().copied().filter(|_| actors.len() == 1)
    }
}

impl Snapshot {
    fn initial(edit: Edit, state: Option<u32>) -> Self {
        Self {
            owner_info_net_guid: edit.actor,
            first_parent_row_ordinal: edit.ordinal,
            last_parent_row_ordinal: edit.ordinal,
            player_state_net_guid: state,
            info: edit.values,
            round: None,
            start_money: None,
            total_money_granted: None,
            end_money_before_rewards: None,
            money_low: None,
            last_money: None,
        }
    }
    fn merge(&mut self, edit: Edit, state: Option<u32>) {
        self.last_parent_row_ordinal = edit.ordinal;
        if self.player_state_net_guid != state {
            self.player_state_net_guid = None;
        }
        let next = edit.values;
        let old = &mut self.info;
        old.round_number = next.round_number.or(old.round_number);
        old.start_of_round_money = next.start_of_round_money.or(old.start_of_round_money);
        old.start_of_round_loadout_value = next
            .start_of_round_loadout_value
            .or(old.start_of_round_loadout_value);
        old.end_of_round_money = next.end_of_round_money.or(old.end_of_round_money);
        old.end_of_round_loadout_value = next
            .end_of_round_loadout_value
            .or(old.end_of_round_loadout_value);
    }
}
