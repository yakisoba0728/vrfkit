//! Actor and component checks for an independent stream. Checkpoint
//! populations start with global row offsets and empty identity maps.

use std::collections::BTreeMap;

use super::{
    Close, Coverage, Error, Kind, Layout, RecordProvenance, Registration, Snapshot, source,
};
use crate::{ActorRecord, NetGuidRecord, ReplayRecords};

#[derive(Default)]
pub(super) struct Population {
    pub(super) rows: Vec<Registration>,
    checkpoint: bool,
    field_count: u64,
    actor_count: u64,
    // An unrelated prior actor must not become a fresh registration.
    actors: BTreeMap<u32, Option<usize>>,
}

impl Population {
    pub(super) fn checkpoint(field_count: u64, actor_count: u64) -> Self {
        Self {
            field_count,
            actor_count,
            checkpoint: true,
            ..Self::default()
        }
    }

    pub(super) fn complete(&self, fields: u64, actors: u64, packets: u32) -> bool {
        (self.field_count, self.actor_count) == (fields, actors)
            && self.rows.iter().all(|r| {
                r.source.packet_id < packets && r.close.is_none_or(|c| c.packet_id < packets)
            })
    }

    pub(super) fn observe(
        &mut self,
        layout: Layout,
        packet: ReplayRecords<'_>,
        counts: &mut Coverage,
    ) -> Result<(), Error> {
        let mut openings = None;
        let mut fields = packet.fields;
        while let Some(row) = fields.first() {
            if !source::selected(row) {
                self.field_count += 1;
                fields = &fields[1..];
                continue;
            }
            let head = RecordProvenance::of(row);
            let len = fields
                .iter()
                .take_while(|r| RecordProvenance::of(r) == head && r.group_path == row.group_path)
                .count();
            let (group, rest) = fields.split_at(len);
            let opened = openings.get_or_insert_with(|| {
                packet
                    .actors
                    .iter()
                    .enumerate()
                    .filter(|(_, a)| a.event == "open")
                    .map(|(i, a)| (a.actor_net_guid, (self.actor_count + i as u64, a)))
                    .collect::<BTreeMap<_, _>>()
            });
            let open = opened.get(&head.actor_net_guid).ok_or(Error::Actor)?;
            let registration = layout.decode(
                self.checkpoint,
                packet.schema,
                *open,
                group,
                self.field_count,
            )?;
            if self
                .actors
                .insert(head.actor_net_guid, Some(self.rows.len()))
                .is_some()
            {
                return Err(Error::Actor);
            }
            match registration.kind {
                Kind::Points { .. } => counts.points += 1,
                Kind::Seeker => counts.seeker += 1,
                Kind::Skeletal => counts.skeletal += 1,
            }
            counts.rows += len as u64;
            counts.bits += group
                .iter()
                .filter(|r| r.handle != source::CHILD.0)
                .map(|r| u64::from(r.bit_count))
                .sum::<u64>();
            self.rows.push(registration);
            self.field_count += len as u64;
            fields = rest;
        }
        for actor in packet.actors {
            self.lifecycle(actor, counts)?;
            self.actor_count += 1;
        }
        Ok(())
    }

    fn lifecycle(&mut self, row: &ActorRecord, counts: &mut Coverage) -> Result<(), Error> {
        let Some(index) = *self.actors.entry(row.actor_net_guid).or_default() else {
            return Ok(());
        };
        let entry = &mut self.rows[index];
        if row.event == "open" && self.actor_count == entry.open_ordinal {
            return Ok(());
        }
        if row.event != "close"
            || entry.close.is_some()
            || self.actor_count <= entry.open_ordinal
            || row.channel_index != entry.source.channel_index
            || row.packet_id < entry.source.packet_id
            || row.time_ms < entry.source.time_ms
        {
            return Err(Error::Actor);
        }
        entry.close = Some(Close {
            ordinal: self.actor_count,
            packet_id: row.packet_id,
            time_ms: row.time_ms,
        });
        counts.closes += 1;
        Ok(())
    }

    fn get(&self, actor: u32) -> Option<(usize, &Registration)> {
        let index = (*self.actors.get(&actor)?)?;
        Some((index, &self.rows[index]))
    }

    /// Check the final registry too, including target components with
    /// no candidate fields. Never use it to fill missing packet evidence.
    pub(super) fn registry(&self, entries: &[NetGuidRecord]) -> Result<(), Error> {
        if !crate::gameplay::ordered_registry(entries) {
            return Err(Error::Component);
        }
        let mut registered = 0;
        for entry in entries
            .iter()
            .filter(|e| source::COMPONENTS.contains(&e.path.as_ref()))
        {
            let actor = entry.outer_net_guid.ok_or(Error::Component)?;
            let (_, row) = self.get(actor).ok_or(Error::Component)?;
            if self.actors.contains_key(&entry.net_guid)
                || row.source.object_net_guid != Some(entry.net_guid)
                || row.kind.component_name() != entry.path.as_ref()
            {
                return Err(Error::Component);
            }
            registered += 1;
        }
        if registered != self.rows.len() {
            return Err(Error::Component);
        }
        for row in &self.rows {
            let valid = |guid, name: &str| {
                !self.actors.contains_key(&guid)
                    && entries
                        .binary_search_by_key(&guid, |e| e.net_guid)
                        .is_ok_and(|i| {
                            entries[i].path.as_ref() == name
                                && entries[i].outer_net_guid == Some(row.source.actor_net_guid)
                        })
            };
            if !valid(row.parent_net_guid, row.parent_name) {
                return Err(Error::Component);
            }
            if let Kind::Points { point_net_guid } = row.kind {
                if !valid(point_net_guid, source::POINT) {
                    return Err(Error::Component);
                }
            }
        }
        Ok(())
    }

    pub(super) fn index(&self) -> Result<BTreeMap<u8, Vec<usize>>, Error> {
        let mut ids = BTreeMap::<u8, Vec<usize>>::new();
        for (i, row) in self.rows.iter().enumerate() {
            let prior = ids.entry(row.target_id).or_default();
            if let Some(&last) = prior.last() {
                let close = self.rows[last].close.ok_or(Error::Reuse)?;
                if close.packet_id >= row.source.packet_id || close.time_ms > row.source.time_ms {
                    return Err(Error::Reuse);
                }
            }
            prior.push(i);
        }
        Ok(ids)
    }

    pub(super) fn link(
        &self,
        checkpoint_index: u32,
        registration: Registration,
    ) -> Result<Snapshot, Error> {
        let (main_index, _) = self
            .get(registration.source.actor_net_guid)
            .filter(|(_, main)| main.matches_snapshot(&registration))
            .ok_or(Error::Snapshot)?;
        Ok(Snapshot {
            checkpoint_index,
            registration,
            main_index,
        })
    }
}
