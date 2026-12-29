//! Match declarations against the packet's own schema before accepting
//! either the typed scalar or the members of a complete raw array.

mod purchases;
mod rounds;

use std::collections::BTreeMap;

use super::balances::{self, Schedule};
use super::owners::{Side, Updates};
use super::{Coverage, Credit, Error, History, RecordProvenance, RoundStart, Write};
use crate::gameplay::{RosterBuilder, checked_payload, identity::checked_guid, records::parent};
use crate::groups::{BOMB_PLAYER_STATE, OWNER_EXCLUSIVE_PLAYER_INFO as VIEW};
use crate::{FieldRecord, PacketSchema, ReplayEvent, ReplayRecords, ReplaySummary};

const MONEY: &str = "/Script/ShooterGame.MoneyManagementComponent";
const ITEM: &str = "/Script/ShooterGame.PurchasedItemComponent";
const BEFORE: &str = "EndOfRoundBeforeRewardsMoney";

struct Layout {
    branch: String,
    infos: u32,
    grant: u32,
    transaction_source: bool,
}

impl Layout {
    fn new(branch: &str) -> Result<Self, Error> {
        let version = vrf_decode::measured_version(branch).ok_or(Error::Unsupported)?;
        let early = version.starts_with("11.");
        let old = early || matches!(version, "12.00" | "12.01" | "12.02" | "12.03");
        Ok(Self {
            branch: branch.into(),
            infos: if old { 42 } else { 39 },
            grant: if early { 3 } else { 4 },
            transaction_source: !old,
        })
    }

    fn component(&self, name: &str, handle: u32) -> Result<Option<(Credit, u32, u32)>, Error> {
        Ok(Some(match name {
            "Money" => (Credit::Money, 2, 2_437_143_533),
            "StartOfRoundMoney" if self.grant == 4 => (Credit::StartOfRoundMoney, 3, 920_301_311),
            "TotalMoneyGranted" => (Credit::TotalMoneyGranted, self.grant, 3_974_878_511),
            "StartOfRoundMoney" => return Err(Error::Field),
            _ if (2..=self.grant).contains(&handle) => return Err(Error::Field),
            _ => return Ok(None),
        }))
    }
}

fn declaration(
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    handle: u32,
    sig: (&str, u32),
) -> Result<(), Error> {
    let component = matches!(row.group_path.as_ref(), MONEY | ITEM);
    if row.actor_net_guid == 0
        || row.object_net_guid.is_some() != component
        || row
            .object_net_guid
            .is_some_and(|id| id == 0 || id == row.actor_net_guid)
        || row.handle != handle
        || row.field_name.as_deref() != Some(sig.0)
        || row.compatible_checksum != Some(sig.1)
        || schema.field(&row.group_path, handle) != Some(sig)
    {
        return Err(Error::Field);
    }
    Ok(())
}

fn reference(row: &FieldRecord) -> Result<u32, Error> {
    let id = checked_guid(row).map_err(|_| Error::Reference)?;
    if id == row.actor_net_guid || Some(id) == row.object_net_guid {
        return Err(Error::Reference);
    }
    Ok(id)
}

fn actor_reference(row: &FieldRecord) -> Result<u32, Error> {
    let id = reference(row)?;
    if id & 1 != 0 {
        return Err(Error::Reference);
    }
    Ok(id)
}

fn credit(row: &FieldRecord, ordinal: u64, credit: Credit) -> Result<Write, Error> {
    let value = row
        .value_i64()
        .and_then(|v| i32::try_from(v).ok())
        .ok_or(Error::Field)?;
    if row.bit_count != 32 || row.raw_bits.as_deref() != Some(value.to_le_bytes().as_slice()) {
        return Err(Error::Field);
    }
    Ok(Write {
        source: RecordProvenance::of(row),
        field_row_ordinal: ordinal,
        credit,
        value,
        reset: None,
    })
}

#[derive(Default)]
pub(super) struct Source {
    layout: Option<Layout>,
    fields: u64,
    actors: u64,
    events: u64,
    children: u64,
    roster: RosterBuilder,
    shared_roster: bool,
    schedule: Schedule,
    updates: Updates,
    purchases: purchases::Items,
    money: BTreeMap<u32, Vec<Write>>,
    before: BTreeMap<u32, Vec<Write>>,
    coverage: Coverage,
}

impl Source {
    pub fn without_roster() -> Self {
        Self {
            shared_roster: true,
            ..Self::default()
        }
    }

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        if let ReplayEvent::Metadata(metadata) = event {
            if self.layout.is_some() {
                return Err(Error::Incomplete);
            }
            self.layout = Some(Layout::new(&metadata.header.replay_version.branch)?);
        } else if self.layout.is_none() {
            return Err(Error::Incomplete);
        }
        if !self.shared_roster {
            self.roster.observe(event)?;
        }
        match event {
            ReplayEvent::ContainerEvent(chunk) => {
                match chunk.group.as_str() {
                    "roundStarted" => self.schedule.starts.push(RoundStart {
                        event_row_ordinal: self.events,
                        time_ms: chunk.time1,
                        round_number: checked_payload(chunk)?.words[0],
                    }),
                    "switchTeams" => {
                        checked_payload(chunk)?;
                        self.schedule.switches.push(chunk.time1);
                    }
                    _ => {}
                }
                self.events += 1;
            }
            ReplayEvent::Records(records) => self.records(*records)?,
            _ => {}
        }
        Ok(())
    }

    fn records(&mut self, records: ReplayRecords<'_>) -> Result<(), Error> {
        let layout = self.layout.as_ref().ok_or(Error::Incomplete)?;
        let schema = records.schema;
        for actor in records.actors {
            self.purchases.actor(actor);
        }
        for (index, row) in records.fields.iter().enumerate() {
            let Some(name) = row.field_name.as_deref() else {
                continue;
            };
            let ordinal = self.fields + index as u64;
            let actor = row.actor_net_guid;
            let group = row.group_path.as_ref();
            match (group, name) {
                (VIEW, "RoundInfos") => {
                    let rows = parent(records.fields, index, name);
                    rounds::read(schema, layout.infos, rows, ordinal, &mut self.updates)?;
                    self.coverage.parents += 1;
                    self.coverage.children += (rows.len() - 1) as u64;
                }
                (VIEW, n) if n.starts_with("RoundInfos[") => self.children += 1,
                (VIEW, BEFORE) => {
                    declaration(schema, row, layout.infos - 5, (BEFORE, 3_193_971_073))?;
                    self.before.entry(actor).or_default().push(credit(
                        row,
                        ordinal,
                        Credit::EndOfRoundBeforeRewardsMoney,
                    )?);
                    self.coverage.before_rewards_writes += 1;
                }
                (MONEY, _) => {
                    let Some((kind, handle, checksum)) = layout.component(name, row.handle)? else {
                        continue;
                    };
                    declaration(schema, row, handle, (name, checksum))?;
                    self.money
                        .entry(actor)
                        .or_default()
                        .push(credit(row, ordinal, kind)?);
                    self.coverage.component_writes += 1;
                }
                (ITEM, _) => {
                    self.purchases
                        .record(schema, row, name, ordinal, layout.transaction_source)?
                }
                (_, "Owner") => {
                    let side = match vrf_decode::canonical_group(group) {
                        VIEW => Side::Info,
                        BOMB_PLAYER_STATE => Side::Player,
                        _ => {
                            self.purchases.owner(schema, row);
                            continue;
                        }
                    };
                    declaration(schema, row, 11, ("Owner", 1_022_089_157))?;
                    let controller = actor_reference(row)?;
                    self.updates
                        .owner((row.time_ms, row.packet_id), side, actor, controller);
                }
                _ => {}
            }
        }
        self.fields += records.fields.len() as u64;
        self.actors += records.actors.len() as u64;
        Ok(())
    }

    pub fn finish(
        mut self,
        replay: &ReplaySummary,
        shared: Option<&super::Roster>,
    ) -> Result<History, Error> {
        if self.layout.ok_or(Error::Incomplete)?.branch
            != replay.metadata.header.replay_version.branch
            || self.shared_roster != shared.is_some()
            || self.events != replay.event_chunks
            || self.actors != replay.actor_rows
            || self.fields != replay.field_rows
        {
            return Err(Error::Incomplete);
        }
        if self.children != self.coverage.children {
            return Err(Error::RoundInfos);
        }
        let roster = match shared {
            Some(roster) => roster.clone(),
            None => self.roster.finish()?,
        };
        self.schedule.prepare();
        for rows in self.before.values_mut() {
            balances::sort(rows);
        }
        for rows in self.money.values_mut() {
            self.schedule.mark_resets(rows, &mut self.coverage);
        }
        let mut snapshots = self.updates.finish(&roster, &mut self.coverage);
        for row in &mut snapshots {
            let money = row.player_state_net_guid.and_then(|id| self.money.get(&id));
            let before = self.before.get(&row.owner_info_net_guid);
            self.schedule.fill(
                row,
                money.map_or(&[], Vec::as_slice),
                before.map_or(&[], Vec::as_slice),
            );
            self.coverage.snapshots_without_player +=
                u64::from(row.player_state_net_guid.is_none());
            self.coverage.snapshots_without_round += u64::from(row.round.is_none());
            self.coverage.nonzero_start_money +=
                u64::from(row.info.start_of_round_money.is_some_and(|n| n != 0));
            self.coverage.nonzero_start_loadout_values += u64::from(
                row.info
                    .start_of_round_loadout_value
                    .is_some_and(|n| n != 0),
            );
        }
        let purchases = self.purchases.finish(
            &self.schedule,
            &roster,
            &replay.net_guids,
            &mut self.coverage,
        )?;
        Ok(History {
            coverage: self.coverage,
            roster,
            snapshots,
            purchases,
            money: self.money,
            before: self.before,
        })
    }
}
