#![forbid(unsafe_code)]

use super::{
    Close, Coverage, Error, Kind, Layout, RecordProvenance, Registration, Snapshot, source,
};
use crate::projection;
use std::collections::BTreeMap;
use vrf_engine::ReplayRecords;
use vrf_records::{ActorRecord, FxHashMap, NetGuidRecord};

#[derive(Default)]
pub(super) struct Population {
    pub rows: Vec<Registration>,
    checkpoint: bool,
    fields: u64,
    actor_rows: u64,
    actors: FxHashMap<u32, Option<usize>>,
}
impl Population {
    pub fn checkpoint(fields: u64, actor_rows: u64) -> Self {
        Self {
            fields,
            actor_rows,
            checkpoint: true,
            ..Self::default()
        }
    }
    pub fn complete(&self, fields: u64, actors: u64, packets: u32) -> bool {
        self.fields == fields
            && self.actor_rows == actors
            && self.rows.iter().all(|r| {
                r.source.packet_id < packets && r.close.is_none_or(|end| end.packet_id < packets)
            })
    }
    pub fn observe(
        &mut self,
        layout: Layout,
        rows: ReplayRecords<'_>,
        counts: &mut Coverage,
    ) -> Result<(), Error> {
        let mut opens = None;
        let mut i = 0;
        let start = self.fields;
        self.fields = start
            .checked_add(rows.fields.len() as u64)
            .ok_or(Error::Incomplete)?;
        while let Some(first) = rows.fields.get(i) {
            if !source::selected(first) {
                i += 1;
                continue;
            }
            let source = RecordProvenance::of(first);
            let n = rows.fields[i..]
                .iter()
                .take_while(|r| {
                    r.group_path == first.group_path && RecordProvenance::of(r) == source
                })
                .count();
            let block = &rows.fields[i..i + n];
            let actor = source.actor_net_guid;
            let map = opens.get_or_insert_with(|| {
                rows.actors
                    .iter()
                    .enumerate()
                    .filter(|(_, a)| a.event == "open")
                    .map(|(n, a)| (a.actor_net_guid, (self.actor_rows + n as u64, a)))
                    .collect::<FxHashMap<_, _>>()
            });
            let opening = *map.get(&actor).ok_or(Error::Actor)?;
            let entry = layout.decode(
                self.checkpoint,
                rows.schema,
                opening,
                block,
                start + i as u64,
            )?;
            if self.actors.insert(actor, Some(self.rows.len())).is_some() {
                return Err(Error::Actor);
            }
            match entry.kind {
                Kind::Points { .. } => counts.points += 1,
                Kind::Skeletal => counts.skeletal += 1,
                Kind::Seeker => counts.seeker += 1,
            }
            counts.rows += n as u64;
            counts.bits += block
                .iter()
                .filter(|f| f.handle != source::CHILD)
                .map(|f| u64::from(f.bit_count))
                .sum::<u64>();
            self.rows.push(entry);
            i += n;
        }
        for actor in rows.actors {
            self.lifecycle(actor, counts)?;
            self.actor_rows += 1;
        }
        Ok(())
    }
    fn lifecycle(&mut self, actor: &ActorRecord, counts: &mut Coverage) -> Result<(), Error> {
        let Some(index) = *self.actors.entry(actor.actor_net_guid).or_default() else {
            return Ok(());
        };
        let target = &mut self.rows[index];
        let ordinal = self.actor_rows;
        if actor.event == "open" && target.open_ordinal == ordinal {
            return Ok(());
        }
        let source = target.source;
        if actor.event != "close"
            || target.close.is_some()
            || ordinal <= target.open_ordinal
            || actor.channel_index != source.channel_index
            || actor.time_ms < source.time_ms
            || actor.packet_id < source.packet_id
        {
            return Err(Error::Actor);
        }
        target.close = Some(Close {
            ordinal,
            packet_id: actor.packet_id,
            time_ms: actor.time_ms,
        });
        counts.closes += 1;
        Ok(())
    }

    pub fn registry(&self, entries: &[NetGuidRecord]) -> Result<(), Error> {
        if !projection::ordered_registry(entries) {
            return Err(Error::Component);
        }
        let mut registered = 0;
        for item in entries
            .iter()
            .filter(|g| source::COMPONENTS.contains(&g.path.as_ref()))
        {
            let actor = item.outer_net_guid.ok_or(Error::Component)?;
            let i = self
                .actors
                .get(&actor)
                .copied()
                .flatten()
                .ok_or(Error::Component)?;
            let target = &self.rows[i];
            if self.actors.contains_key(&item.net_guid)
                || target.source.object_net_guid != Some(item.net_guid)
                || target.kind.component_name() != item.path.as_ref()
            {
                return Err(Error::Component);
            }
            registered += 1;
        }
        if registered != self.rows.len() {
            return Err(Error::Component);
        }
        for reg in &self.rows {
            let valid = |guid, name: &str| {
                !self.actors.contains_key(&guid)
                    && entries
                        .binary_search_by_key(&guid, |v| v.net_guid)
                        .is_ok_and(|i| {
                            entries[i].path.as_ref() == name
                                && entries[i].outer_net_guid == Some(reg.source.actor_net_guid)
                        })
            };
            if !valid(reg.parent_net_guid, reg.parent_name)
                || matches!(reg.kind, Kind::Points { point_net_guid } if !valid(point_net_guid, source::POINT))
            {
                return Err(Error::Component);
            }
        }
        Ok(())
    }

    pub fn index(&self) -> Result<BTreeMap<u8, Vec<usize>>, Error> {
        let mut ids = BTreeMap::<u8, Vec<usize>>::new();
        for (i, reg) in self.rows.iter().enumerate() {
            let list = ids.entry(reg.target_id).or_default();
            if let Some(&last) = list.last() {
                let close = self.rows[last].close.ok_or(Error::Reuse)?;
                if close.packet_id >= reg.source.packet_id || close.time_ms > reg.source.time_ms {
                    return Err(Error::Reuse);
                }
            }
            list.push(i);
        }
        Ok(ids)
    }
    pub fn link(
        &self,
        checkpoint_index: u32,
        registration: Registration,
    ) -> Result<Snapshot, Error> {
        let id = registration.source.actor_net_guid;
        let main_index = self
            .actors
            .get(&id)
            .copied()
            .flatten()
            .ok_or(Error::Snapshot)?;
        if !self.rows[main_index].matches_snapshot(&registration) {
            return Err(Error::Snapshot);
        }
        Ok(Snapshot {
            checkpoint_index,
            registration,
            main_index,
        })
    }
}
