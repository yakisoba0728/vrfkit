#![forbid(unsafe_code)]

//! Opt-in main-stream loadout, resource and equip writes.
//!
//! Each observation describes the value on one receiver at packet receipt.
//! Starting caches record round-boundary values. Charge counters and equip
//! codes alone establish neither a purchase nor a payment. Missing writes have
//! no default.
//! Ownership and inventory respawn evidence must precede the observed row.
//!
//! Use [read] for a byte slice or [Builder] for a shared traversal. The
//! history retains explicit owner clears and leaves missing links absent.

mod links;
mod source;

pub use crate::counters::Position;
use crate::{
    counters::{Origin, Stream},
    projection,
};
use links::Links;
use vrf_decode::{Routes, reflection::Decoder};
use vrf_engine::{ReplayEvent, ReplayRecords, ReplaySummary};

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("incomplete or unordered loadout stream")]
    Incomplete,
    #[error("non-finite replay frame time")]
    Clock,
    #[error("unmeasured loadout layout")]
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AmmoPool {
    Magazine,
    Reserve,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Receiver {
    OwnerExclusivePlayerInfo,
    /// Only registered MagazineAmmo and ReserveAmmo objects identify a pool.
    AmmoComponent(Option<AmmoPool>),
    GunAmmoResourceComponent,
    EquipmentChargeComponent,
    SignatureAbilityResourceComponent,
    ReadyingStateComponent,
    AutoEquipTransitionContext,
}

/// The two equip fields retain their unsigned codes. Interpreting readying
/// duration or an ownership change requires separate evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Value {
    NumDeathStreak(i32),
    LoadoutFinalized(bool),
    StartOfRoundMoneyCache(i32),
    StartOfRoundLoadoutValueCache(i32),
    EndOfRoundBeforeRewardsMoney(i32),
    CurrentTemporaryCharges(i32),
    ChargesBoughtThisRound(i32),
    MaxCharges(i32),
    TotalChargesAllowedToPurchaseThisRound(i32),
    AuthSignatureChargeAmount(i32),
    AuthResourceAmount(i32),
    AuthEquipSpeed(u8),
    EquipSource(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Owner {
    /// Zero is an explicit clear. An info actor can name a controller here.
    pub net_guid: u32,
    pub field_row_ordinal: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Respawn {
    /// The character and its inventory component are in the source.
    pub position: Position,
    pub number: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Write {
    /// Source actor, receiver object, packet, channel and receipt time.
    pub position: Position,
    pub receiver: Receiver,
    pub value: Value,
    /// Last validated Owner write on the source actor, including clears.
    pub owner: Option<Owner>,
    pub character_net_guid: Option<u32>,
    pub player_state_net_guid: Option<u32>,
    /// Most recent validated inventory RespawnNumber on the linked body.
    pub respawn: Option<Respawn>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct History {
    pub writes: Vec<Write>,
    /// Selected fields with invalid receiver, declaration or payload.
    pub refused: u64,
}

#[derive(Default)]
pub struct Builder {
    stream: Stream,
    decoder: Option<Decoder>,
    links: Links,
    history: History,
    error: Option<Error>,
}

history!(Routes::NONE);

impl Builder {
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            if let Some(branch) =
                projection::enter(&mut self.stream.branch, event, Error::Incomplete)?
            {
                self.decoder = Some(Decoder::for_branch(branch).ok_or(Error::Unsupported)?);
            }
            if let ReplayEvent::Records(rows) = event {
                self.packet(*rows, self.decoder.ok_or(Error::Incomplete)?)?;
            }
            Ok(())
        })
    }

    fn packet(&mut self, rows: ReplayRecords<'_>, decoder: Decoder) -> Result<(), Error> {
        let base = self.stream.record(rows).ok_or(Error::Incomplete)?;
        let actors = &self.stream.actors;
        let version = decoder.build().version();
        for (i, row) in rows.fields.iter().enumerate() {
            let ordinal = base + i as u64;
            self.links
                .capture(actors, version, rows.schema, row, ordinal);
            let Some(receiver) = source::receiver(rows.schema, row) else {
                continue;
            };
            let Some(value) = source::decode(actors, decoder, rows.schema, row, receiver) else {
                self.history.refused += 1;
                continue;
            };
            self.history.writes.push(Write {
                position: Position::new(row, ordinal),
                receiver,
                value,
                owner: None,
                character_net_guid: None,
                player_state_net_guid: None,
                respawn: None,
            });
        }
        Ok(())
    }

    pub fn finish(mut self, replay: &ReplaySummary) -> Result<History, Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        if !self.stream.complete(replay, Origin::FirstWrite) {
            return Err(Error::Incomplete);
        }
        self.links
            .join(&self.stream.actors, &mut self.history.writes);
        Ok(self.history)
    }
}
