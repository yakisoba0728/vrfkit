#![forbid(unsafe_code)]

//! Equippables retain their first class and first owner even when a
//! purchase property is replicated much later. The buyer is independent.
use super::{
    Coverage, Error, Purchase, RecordProvenance, Roster, Schedule,
    source::{check, reference},
};
use crate::{BodyClaim, projection};
use std::sync::Arc;
use vrf_records::{ActorRecord, FieldRecord, FxHashMap, NetGuidRecord, PacketSchema};

#[derive(Default)]
pub(super) struct Purchases {
    classes: FxHashMap<u32, Option<Arc<str>>>,
    owners: FxHashMap<u32, Result<u32, Error>>,
    items: FxHashMap<u32, Purchase>,
}
impl Purchases {
    pub fn actor(&mut self, row: &ActorRecord) {
        self.classes
            .entry(row.actor_net_guid)
            .or_insert_with(|| row.class_path.clone());
    }

    pub fn owner(&mut self, schema: PacketSchema<'_>, row: &FieldRecord) {
        self.owners.entry(row.actor_net_guid).or_insert_with(|| {
            check(schema, row, 11, "Owner", 1_022_089_157)?;
            reference(row, true)
        });
    }

    pub fn record(
        &mut self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        name: &str,
        ordinal: u64,
        transactions: bool,
    ) -> Result<(), Error> {
        let (handle, crc) = match name {
            "Purchaseable" => (2, 1_335_589_074),
            "bIsCurrentSessionPurchase" => (3, 813_917_227),
            "PurchasingPlayerState" => (4, 1_171_100_612),
            "PurchasableTransactionSource" if transactions => (5, 2_048_697_847),
            "PurchasableTransactionSource" => return Err(Error::Field),
            _ if (2..=4).contains(&row.handle) || transactions && row.handle == 5 => {
                return Err(Error::Field);
            }
            _ => return Ok(()),
        };
        check(schema, row, handle, name, crc)?;
        let item = self
            .items
            .entry(row.actor_net_guid)
            .or_insert_with(|| Purchase {
                source: RecordProvenance::of(row),
                first_field_row_ordinal: ordinal,
                ..Purchase::default()
            });
        if item.source.object_net_guid != row.object_net_guid {
            return Err(Error::Reference);
        }
        match handle {
            2 => item.purchaseable_net_guid = Some(reference(row, false)?),
            3 => {
                let flag = row.value_bool().ok_or(Error::Field)?;
                if row.bit_count != 1 || row.raw_bits.as_deref() != Some(&[u8::from(flag)]) {
                    return Err(Error::Field);
                }
                item.is_current_session_purchase = Some(flag);
            }
            4 => item.buyer_player_state_net_guid = Some(reference(row, true)?),
            _ => {
                let code = row
                    .value_i64()
                    .filter(|n| (0..32).contains(n))
                    .ok_or(Error::Field)? as u8;
                if row.bit_count != 5 || row.raw_bits.as_deref() != Some(&[code]) {
                    return Err(Error::Field);
                }
                item.transaction_source = Some(code);
            }
        }
        Ok(())
    }

    pub fn finish(
        self,
        schedule: &Schedule,
        roster: &Roster,
        registry: &[NetGuidRecord],
        counts: &mut Coverage,
    ) -> Result<Vec<Purchase>, Error> {
        if !self.items.is_empty() && !projection::ordered_registry(registry) {
            return Err(Error::Reference);
        }
        let mut purchases = Vec::with_capacity(self.items.len());
        for (id, mut item) in self.items {
            item.round = schedule.at(item.source.time_ms);
            item.equippable_class_path = self.classes.get(&id).cloned().flatten();
            item.purchaseable = item
                .purchaseable_net_guid
                .filter(|&n| n != 0)
                .and_then(|n| registry.binary_search_by_key(&n, |g| g.net_guid).ok())
                .map(|i| registry[i].path.clone());
            item.owner_net_guid = self.owners.get(&id).copied().transpose()?;
            if item.owner_net_guid.is_some() && item.owner_net_guid == item.source.object_net_guid {
                return Err(Error::Reference);
            }
            let buyer = item
                .buyer_player_state_net_guid
                .filter(|&n| n != 0)
                .and_then(|n| roster.state(n)?.subject.as_ref());
            if let BodyClaim::Earlier(owner) | BodyClaim::LastNonzero(owner) =
                roster.body(item.owner_net_guid.unwrap_or_default())
            {
                item.owner_player_state_net_guid = Some(owner.player_state_net_guid);
                item.purchased_for_other = buyer.zip(owner.subject.as_ref()).map(|(a, b)| a != b);
            }
            counts.purchases_without_buyer += u64::from(buyer.is_none());
            counts.purchases_without_item += u64::from(item.purchaseable.is_none());
            counts.purchases_for_others += u64::from(item.purchased_for_other == Some(true));
            purchases.push(item);
        }
        purchases.sort_unstable_by_key(|item| (item.source.time_ms, item.source.actor_net_guid));
        Ok(purchases)
    }
}
