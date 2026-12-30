#![forbid(unsafe_code)]

//! Validate field declarations and typed values against the original bytes.
use super::{Builder, Credit, Error, RecordProvenance, Write, owners::Side};
use crate::{
    counters::declared,
    groups::{INFO, PLAYER},
    identity::checked_guid,
    records::parent,
};
use vrf_engine::ReplayRecords;
use vrf_records::{FieldRecord, PacketSchema};
const MONEY: &str = "/Script/ShooterGame.MoneyManagementComponent";
const ITEM: &str = "/Script/ShooterGame.PurchasedItemComponent";
const BEFORE: &str = "EndOfRoundBeforeRewardsMoney";

#[derive(Clone, Copy)]
pub(super) struct Layout {
    infos: u32,
    grant: u32,
    transactions: bool,
}
impl Layout {
    pub fn new(branch: &str) -> Result<Self, Error> {
        let version = vrf_decode::measured_version(branch).ok_or(Error::Unsupported)?;
        let first = version.starts_with("11.");
        let old = first || matches!(version, "12.00" | "12.01" | "12.02" | "12.03");
        Ok(Self {
            infos: if old { 42 } else { 39 },
            grant: if first { 3 } else { 4 },
            transactions: !old,
        })
    }

    fn component(self, name: &str, handle: u32) -> Result<Option<(Credit, u32, u32)>, Error> {
        match name {
            "Money" => Ok(Some((Credit::Money, 2, 2_437_143_533))),
            "TotalMoneyGranted" => Ok(Some((Credit::TotalMoneyGranted, self.grant, 3_974_878_511))),
            "StartOfRoundMoney" if self.grant == 4 => {
                Ok(Some((Credit::StartOfRoundMoney, 3, 920_301_311)))
            }
            "StartOfRoundMoney" => Err(Error::Field),
            _ if (2..=self.grant).contains(&handle) => Err(Error::Field),
            _ => Ok(None),
        }
    }
}

pub(super) fn check(
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    handle: u32,
    name: &str,
    crc: u32,
) -> Result<(), Error> {
    let component = matches!(row.group_path.as_ref(), MONEY | ITEM);
    if row.actor_net_guid == 0
        || row.object_net_guid.is_some() != component
        || row
            .object_net_guid
            .is_some_and(|id| id == 0 || id == row.actor_net_guid)
        || !declared(schema, row, handle, name, crc)
    {
        return Err(Error::Field);
    }
    Ok(())
}

pub(super) fn reference(row: &FieldRecord, dynamic: bool) -> Result<u32, Error> {
    let id = checked_guid(row).map_err(|_| Error::Reference)?;
    if id == row.actor_net_guid || Some(id) == row.object_net_guid || dynamic && id & 1 != 0 {
        return Err(Error::Reference);
    }
    Ok(id)
}

fn credit(row: &FieldRecord, field_row_ordinal: u64, credit: Credit) -> Result<Write, Error> {
    let value = row
        .value_i64()
        .and_then(|n| i32::try_from(n).ok())
        .ok_or(Error::Field)?;
    if row.bit_count != 32 || row.raw_bits.as_deref() != Some(&value.to_le_bytes()) {
        return Err(Error::Field);
    }
    Ok(Write {
        source: RecordProvenance::of(row),
        field_row_ordinal,
        credit,
        value,
        reset: None,
    })
}

impl Builder {
    pub(super) fn packet(&mut self, rows: ReplayRecords<'_>) -> Result<(), Error> {
        let layout = self.layout.ok_or(Error::Incomplete)?;
        let schema = rows.schema;
        for actor in rows.actors {
            self.purchases.actor(actor);
        }
        for (i, row) in rows.fields.iter().enumerate() {
            let Some(name) = row.field_name.as_deref() else {
                continue;
            };
            let ordinal = self.fields + i as u64;
            let actor = row.actor_net_guid;
            let path = row.group_path.as_ref();
            match (path, name) {
                (INFO, "RoundInfos") => {
                    let all = parent(rows.fields, i, name);
                    self.updates.decode(schema, layout.infos, all, ordinal)?;
                    self.coverage.parents += 1;
                    self.coverage.children += (all.len() - 1) as u64;
                }
                (INFO, BEFORE) => {
                    check(schema, row, layout.infos - 5, BEFORE, 3_193_971_073)?;
                    self.before.entry(actor).or_default().push(credit(
                        row,
                        ordinal,
                        Credit::EndOfRoundBeforeRewardsMoney,
                    )?);
                    self.coverage.before_rewards_writes += 1;
                }
                (INFO, child) if child.starts_with("RoundInfos[") => self.children += 1,
                (MONEY, _) => {
                    let Some((kind, handle, crc)) = layout.component(name, row.handle)? else {
                        continue;
                    };
                    check(schema, row, handle, name, crc)?;
                    self.money
                        .entry(actor)
                        .or_default()
                        .push(credit(row, ordinal, kind)?);
                    self.coverage.component_writes += 1;
                }
                (ITEM, _) => {
                    self.purchases
                        .record(schema, row, name, ordinal, layout.transactions)?
                }
                (_, "Owner") => {
                    let side = match vrf_decode::canonical_group(path) {
                        INFO => Side::Info,
                        PLAYER => Side::Player,
                        _ => {
                            self.purchases.owner(schema, row);
                            continue;
                        }
                    };
                    check(schema, row, 11, "Owner", 1_022_089_157)?;
                    self.updates.owner(
                        (row.time_ms, row.packet_id),
                        side,
                        actor,
                        reference(row, true)?,
                    );
                }
                _ => {}
            }
        }
        self.fields += rows.fields.len() as u64;
        self.actors += rows.actors.len() as u64;
        Ok(())
    }
}
