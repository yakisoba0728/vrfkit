//! Equippable ownership and purchase components have separate lifetimes.
//! Keep the first Owner (even a clear) and the last transmitted properties.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::{
    Coverage, Error, FieldRecord, PacketSchema, RecordProvenance, Schedule, actor_reference,
    declaration, reference,
};
use crate::gameplay::{BodyClaim, Roster, economy::Purchase};
use crate::{ActorRecord, NetGuidRecord};

#[derive(Default)]
pub(super) struct Items {
    classes: BTreeMap<u32, Option<Arc<str>>>,
    owners: BTreeMap<u32, Result<u32, Error>>,
    actors: BTreeMap<u32, Purchase>,
}

impl Items {
    pub fn actor(&mut self, row: &ActorRecord) {
        self.classes
            .entry(row.actor_net_guid)
            .or_insert_with(|| row.class_path.clone());
    }

    pub fn owner(&mut self, schema: PacketSchema<'_>, row: &FieldRecord) {
        // Only require a valid first Owner for actual purchase actors.
        self.owners.entry(row.actor_net_guid).or_insert_with(|| {
            declaration(schema, row, 11, ("Owner", 1_022_089_157))?;
            actor_reference(row)
        });
    }

    pub fn record(
        &mut self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        name: &str,
        ordinal: u64,
        has_source: bool,
    ) -> Result<(), Error> {
        let (handle, checksum) = match name {
            "Purchaseable" => (2, 1_335_589_074),
            "bIsCurrentSessionPurchase" => (3, 813_917_227),
            "PurchasingPlayerState" => (4, 1_171_100_612),
            "PurchasableTransactionSource" if has_source => (5, 2_048_697_847),
            "PurchasableTransactionSource" => return Err(Error::Field),
            _ if (2..=4).contains(&row.handle) || has_source && row.handle == 5 => {
                return Err(Error::Field);
            }
            _ => return Ok(()),
        };
        declaration(schema, row, handle, (name, checksum))?;
        let item = self
            .actors
            .entry(row.actor_net_guid)
            .or_insert_with(|| Purchase {
                source: RecordProvenance::of(row),
                first_field_row_ordinal: ordinal,
                round: None,
                equippable_class_path: None,
                purchaseable_net_guid: None,
                purchaseable: None,
                buyer_player_state_net_guid: None,
                owner_net_guid: None,
                owner_player_state_net_guid: None,
                purchased_for_other: None,
                transaction_source: None,
                is_current_session_purchase: None,
            });
        if item.source.object_net_guid != row.object_net_guid {
            return Err(Error::Reference);
        }
        match handle {
            2 => item.purchaseable_net_guid = Some(reference(row)?),
            3 => {
                let value = row.value_bool().ok_or(Error::Field)?;
                if row.bit_count != 1 || row.raw_bits.as_deref() != Some(&[u8::from(value)]) {
                    return Err(Error::Field);
                }
                item.is_current_session_purchase = Some(value);
            }
            4 => item.buyer_player_state_net_guid = Some(actor_reference(row)?),
            _ => {
                let code = row
                    .value_i64()
                    .filter(|&v| (0..32).contains(&v))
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
        guids: &[NetGuidRecord],
        counts: &mut Coverage,
    ) -> Result<Vec<Purchase>, Error> {
        if !self.actors.is_empty() && !crate::gameplay::ordered_registry(guids) {
            return Err(Error::Reference);
        }
        let mut items = Vec::with_capacity(self.actors.len());
        for (actor, mut item) in self.actors {
            item.round = schedule.at(item.source.time_ms);
            item.equippable_class_path = self.classes.get(&actor).cloned().flatten();
            item.purchaseable = item
                .purchaseable_net_guid
                .filter(|&id| id != 0)
                .and_then(|id| guids.binary_search_by_key(&id, |row| row.net_guid).ok())
                .map(|index| Arc::clone(&guids[index].path));
            item.owner_net_guid = self.owners.get(&actor).copied().transpose()?;
            if item.owner_net_guid.is_some() && item.owner_net_guid == item.source.object_net_guid {
                return Err(Error::Reference);
            }
            let buyer = item
                .buyer_player_state_net_guid
                .filter(|&id| id != 0)
                .and_then(|id| roster.state(id))
                .and_then(|p| p.subject.as_ref());
            if let BodyClaim::Earlier(p) | BodyClaim::LastNonzero(p) =
                roster.body(item.owner_net_guid.unwrap_or(0))
            {
                item.owner_player_state_net_guid = Some(p.player_state_net_guid);
                item.purchased_for_other = buyer.zip(p.subject.as_ref()).map(|(a, b)| a != b);
            }
            counts.purchases_without_buyer += u64::from(buyer.is_none());
            counts.purchases_without_item += u64::from(item.purchaseable.is_none());
            counts.purchases_for_others += u64::from(item.purchased_for_other == Some(true));
            items.push(item);
        }
        items.sort_unstable_by_key(|item| (item.source.time_ms, item.source.actor_net_guid));
        Ok(items)
    }
}
