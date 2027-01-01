#![forbid(unsafe_code)]

//! Additional declarations observed on global 13.11. These readers run
//! last in the table writer and never change the diagnostic catalog.

mod arrays;
mod declared;
mod instances;
mod melee;
mod text;

use crate::wire::{remaining_field_bytes, same_source};
use crate::{BuildId, Catalog, Scope, is_zero_padded};
use vrf_records::{ActorRecord, FieldRecord, FxHashMap, PacketSchema};

const GAME: &str = "/Game/GameModes/Skirmish/SkirmishGameState.SkirmishGameState_C";
const PLAYER: &str = "/Game/GameModes/Skirmish/SkirmishPlayerState.SkirmishPlayerState_C";
const REPORT: &str = "/Script/ShooterGame.CombatReportComponent";
const EFFECTS: &str = "/Script/ShooterGame.EffectManagerComponent";

/// Channel state is local to one main stream or checkpoint.
pub struct Projector {
    catalog: Catalog,
    live: FxHashMap<u32, ActorRecord>,
    previous: Option<u32>,
}

impl Projector {
    #[must_use]
    pub fn new(build: BuildId, scope: Scope) -> Self {
        Self {
            catalog: Catalog::new(build, scope),
            live: FxHashMap::default(),
            previous: None,
        }
    }

    /// Process one complete packet, including actor-only opens and closes.
    pub fn packet(
        &mut self,
        schema: PacketSchema<'_>,
        actors: &[ActorRecord],
        fields: &mut [FieldRecord],
    ) {
        if self.catalog.build.version() != "13.11" {
            return;
        }
        let mut ids = actors
            .iter()
            .map(|a| a.packet_id)
            .chain(fields.iter().map(|r| r.packet_id));
        let Some(id) = ids.next() else { return };
        if self.previous.is_some_and(|last| last >= id) || ids.any(|other| other != id) {
            self.previous = Some(u32::MAX);
            return;
        }
        self.previous = Some(id);
        for open in actors.iter().filter(|a| a.event == "open") {
            if self.live.insert(open.channel_index, open.clone()).is_some() {
                self.previous = Some(u32::MAX);
                return;
            }
        }
        if let Some(first) = fields.iter().position(eligible) {
            let mut free = remaining_field_bytes(fields);
            for i in first..fields.len() {
                let (before, rest) = fields.split_at_mut(i);
                let row = &mut rest[0];
                if !eligible(row) {
                    continue;
                }
                let value = match row.compatible_checksum {
                    Some(_) => declared::read(self.catalog, schema, row, before, &mut free),
                    None if row.field_name.as_deref().is_some_and(|n| n.contains('[')) => continue,
                    None => self
                        .live
                        .get(&row.channel_index)
                        .filter(|a| a.actor_net_guid == row.actor_net_guid)
                        .and_then(|open| instances::read(self.catalog, schema, open, row, free)),
                };
                if let Some(value) = value {
                    let Some(left) = free.checked_sub(value.as_str().map_or(0, str::len)) else {
                        continue;
                    };
                    row.value = value;
                    free = left;
                }
            }
        }
        for end in actors
            .iter()
            .filter(|a| matches!(a.event, "close" | "dormant"))
        {
            if self
                .live
                .get(&end.channel_index)
                .is_some_and(|a| a.actor_net_guid == end.actor_net_guid)
            {
                self.live.remove(&end.channel_index);
            }
        }
    }
}

fn eligible(row: &FieldRecord) -> bool {
    row.value.is_none()
        && row.actor_net_guid != 0
        && row.bit_count > 0
        && row
            .raw_bits
            .as_deref()
            .is_some_and(|raw| is_zero_padded(raw, row.bit_count))
}
