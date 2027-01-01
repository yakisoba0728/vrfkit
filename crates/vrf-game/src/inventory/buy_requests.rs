#![forbid(unsafe_code)]

//! Ordered GunRequestComponent calls and their buy-phase lifetimes.
//!
//! A successful purchase normally clears the component first. [History::events]
//! preserves both calls. [History::requests] counts that sequence as one
//! fulfillment, never as an additional cancellation. A clear alone does
//! not establish who pressed a button. All players are player-state GUIDs
//! local to this stream, and asset GUIDs identify purchaseables, not actors.

use crate::{
    MatchError, RoundPhase,
    counters::player,
    groups, items,
    loot::evidence::{self, Evidence},
    rpc,
};
pub use crate::{items::Position, review::Error};
use std::collections::BTreeMap;
use vrf_decode::wire::{health, reflection::Scope};
use vrf_engine::{ReplayEvent, ReplaySummary};
use vrf_records::{FieldRecord, PacketSchema};

const CACHE: &str = "/Script/ShooterGame.GunRequestComponent_ClassNetCache";
const END: &str = "ClientBuyPhaseEnd";

// Purchaseable packages are distinct from equippable actor classes.
// These exact pairs were checked against PurchasedItemComponent writes
// and the corresponding classes::Asset firearm labels. A cancelled order
// may have no instance of the weapon anywhere in the match.
fn weapon(package: &str) -> Option<&'static str> {
    Some(match package.strip_prefix("/Game/Equippables/Guns/")? {
        "HvyMachineGuns/HMG/HeavyMachineGunPurchase" => "Odin",
        "HvyMachineGuns/LMG/LightMachineGunPurchase" => "Ares",
        "Rifles/AK/AK47WeaponPurchase" => "Vandal",
        "Rifles/BattleRifle/BattleRifle_Purchasable" => "Warden",
        "Rifles/Burst/BurstPurchase" => "Bulldog",
        "Rifles/Carbine/ACRWeaponPurchase" => "Phantom",
        "Shotguns/AutoShotgun/Autoshotgun_Purchase" => "Judge",
        "Shotguns/PumpShotgun/PumpShotgunPurchase" => "Bucky",
        "Sidearms/AutoPistol/AutomaticPistolPurchase" => "Frenzy",
        "Sidearms/BasePistol/BasePistolPurchase" => "Classic",
        "Sidearms/Compact/Compact_Purchasable" => "Compact Pistol",
        "Sidearms/Luger/LugerPistolPurchase" => "Ghost",
        "Sidearms/Revolver/RevolverPistolPurchase" => "Sheriff",
        "Sidearms/Slim/SawedOffShotgunPurchase" => "Shorty",
        "SniperRifles/Boltsniper/BoltSniperRiflePurchase" => "Operator",
        "SniperRifles/DMR/DMRWeaponPurchase" => "Guardian",
        "SniperRifles/Doublesniper/DS_Gun_Purchasable" => "Outlaw",
        "SniperRifles/Leversniper/LeverSniperRiflePurchase" => "Marshal",
        "SubMachineGuns/MP5/MP5WeaponPurchase" => "Spectre",
        "SubMachineGuns/Vector/VectorPurchase" => "Stinger",
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Action {
    Make {
        asset: u32,
        weapon: Option<&'static str>,
    },
    Cancel,
    Fulfill {
        asset: u32,
        weapon: Option<&'static str>,
        payer: u32,
    },
    BuyPhaseEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Event {
    /// The receiver is the requester except for the game-state end marker.
    pub position: Position,
    pub round_number: Option<u32>,
    pub action: Action,
}

impl Event {
    pub fn time_ms(&self) -> u32 {
        self.position.source.time_ms
    }
    pub fn requester(&self) -> Option<u32> {
        (self.action != Action::BuyPhaseEnd).then_some(self.position.source.actor_net_guid)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome {
    /// No decisive observation before the end of coverage.
    Unresolved,
    Superseded(Position),
    Expired(Position),
    Cancelled(Position),
    Fulfilled {
        clear: Position,
        fulfillment: Position,
        payer: u32,
        /// Only present with a unique allied purchase and inventory origin.
        item: Option<items::Generation>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Request {
    pub made: Position,
    pub round_number: Option<u32>,
    pub requester: u32,
    pub asset: u32,
    /// Exact purchaseable package label, when recognized.
    pub weapon: Option<&'static str>,
    pub outcome: Outcome,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub requested: usize,
    pub cancelled: usize,
    pub received: usize,
    pub given: usize,
    pub confirmed_given: usize,
    pub confirmed_received: usize,
    /// Inventory-confirmed transfers between allies during buy time.
    /// Independent of request fulfillment and any inference of intent.
    pub team_drops_given: usize,
    pub team_drops_received: usize,
}

#[derive(Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct History {
    pub events: Vec<Event>,
    pub requests: Vec<Request>,
    /// Indexed by player state. Only matched requests count as gifts.
    pub players: BTreeMap<u32, Stats>,
    pub match_error: Option<MatchError>,
    pub refused: Vec<u64>,
}

#[derive(Default)]
pub struct Builder {
    evidence: Evidence,
    calls: Vec<(Position, Option<Action>)>,
}

history!(evidence::ROUTES);

impl Builder {
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        let base = self.evidence.observe(event)?;
        let (ReplayEvent::Records(rows), Some(base)) = (event, base) else {
            return Ok(());
        };
        let mut fields = rows.fields;
        while let Some((first, rest)) = fields.split_first() {
            let ordinal = base + (rows.fields.len() - fields.len()) as u64;
            if first.group_path.as_ref() == CACHE {
                let len = 1 + rest
                    .iter()
                    .take_while(|f| {
                        rpc::same(first, f)
                            && !f
                                .field_name
                                .as_deref()
                                .is_some_and(|n| n.ends_with(".RequestedGun"))
                    })
                    .count();
                let action = self.request(rows.schema, &fields[..len]);
                self.calls.push((Position::new(first, ordinal), action));
                fields = &fields[len..];
            } else {
                fields = rest;
                if first.field_name.as_deref() == Some(END) {
                    let valid = matches!(
                        first.group_path.as_ref(),
                        groups::STATE_RPC | groups::SWIFT_RPC
                    ) && self.evidence.marker(rows.schema, first, END);
                    self.calls.push((
                        Position::new(first, ordinal),
                        valid.then_some(Action::BuyPhaseEnd),
                    ));
                }
            }
        }
        Ok(())
    }

    fn request(&self, schema: PacketSchema<'_>, fields: &[FieldRecord]) -> Option<Action> {
        let first = fields.first()?;
        let component = first.object_net_guid?;
        let owner = first.actor_net_guid;
        let actors = self.evidence.context.actors();
        if component == 0
            || component == owner
            || component & 1 != 0
            || !player(actors.class_at(first)?)
            || schema.guid(component) != Some(("GunRequestComponent", Some(owner)))
        {
            return None;
        }
        let decoder = self.evidence.decoder()?;
        let method = decoder
            .method_bindings(CACHE, first.handle, Scope::Main)
            .find(|m| {
                schema.field(CACHE, first.handle) == Some((m.name, m.compatible_checksum))
                    && schema.slot_count(CACHE) == Some(m.slots)
            })?;
        let params = method.parameters?;
        if fields.len() != method.transmitted.count_ones() as usize
            || schema.slot_count(params.path) != Some(params.slots)
        {
            return None;
        }
        for (i, field) in fields.iter().enumerate() {
            let param = decoder.parameter_binding(method, i as u32, Scope::Main)?;
            if field.field_name.as_deref()?.split_once('.') != Some((method.name, param.name))
                || !rpc::argument(
                    schema,
                    field,
                    params.path,
                    param.handle,
                    param.name,
                    param.compatible_checksum,
                )
            {
                return None;
            }
        }
        let asset = health::field_guid(first).ok()?;
        let state = rpc::raw_byte(fields.get(1)?, 2)?;
        if method.name == "NetMulticastCancelGunRequest" {
            return (asset == 0 && state == 0).then_some(Action::Cancel);
        }
        let (name, Some(outer)) = schema.guid(asset)? else {
            return None;
        };
        let (package, None) = schema.guid(outer)? else {
            return None;
        };
        let leaf = package.rsplit('/').next()?;
        if state != 1
            || first.bit_count != 16
            || asset & outer & 1 == 0
            || !package.starts_with("/Game/")
            || leaf.is_empty()
            || name.strip_prefix("Default__")?.strip_suffix("_C")? != leaf
        {
            return None;
        }
        match method.name {
            "NetMulticastMakeGunRequest" => Some(Action::Make {
                asset,
                weapon: weapon(package),
            }),
            "NetMulticastFulfillGunRequest" => {
                let payer = health::field_guid(fields.get(2)?).ok()?;
                let actor = actors.get(payer)?;
                (payer != owner
                    && player(&actor.class)
                    && actor.active(crate::RecordProvenance::of(first)))
                .then_some(Action::Fulfill {
                    asset,
                    weapon: weapon(package),
                    payer,
                })
            }
            _ => None,
        }
    }

    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        let (_, game, items) = self.evidence.finish(replay)?;
        let mut history = History::default();
        let mut confirmed = BTreeMap::new();
        for item in &items.items {
            let Some(purchase) = item.purchase else {
                continue;
            };
            if let Some(at) = purchase.fulfillment {
                confirmed.insert(at.field_row_ordinal, (item.generation, item.weapon));
            }
        }
        let mut open = BTreeMap::<_, usize>::new();
        for (position, action) in self.calls {
            let at = position.source;
            let key = (at.actor_net_guid, at.object_net_guid);
            let Some(action) = action else {
                history.refused.push(position.field_row_ordinal);
                // A rejected actor-level call may be a phase boundary.
                // Never match across it, even when round joins failed.
                if at.object_net_guid.is_none() {
                    open.clear();
                } else {
                    open.remove(&key);
                }
                continue;
            };
            let round = game.as_ref().ok().and_then(|g| g.rounds.at(at.time_ms));
            let round_number = round.and_then(|r| r.round_number());
            history.events.push(Event {
                position,
                round_number,
                action,
            });
            if action == Action::BuyPhaseEnd {
                for i in std::mem::take(&mut open).into_values() {
                    let request = &mut history.requests[i];
                    if request.outcome == Outcome::Unresolved
                        && request.made.precedes(position)
                        && request.round_number == round_number
                        && round.is_none_or(|r| request.made.source.time_ms >= r.open_ms)
                    {
                        request.outcome = Outcome::Expired(position);
                    }
                }
                continue;
            }
            let previous = open.remove(&key).filter(|&i| {
                let req = &history.requests[i];
                req.made.precedes(position)
                    && req.round_number == round_number
                    && round.is_none_or(|r| req.made.source.time_ms >= r.open_ms)
            });
            match (action, previous) {
                (Action::Make { asset, weapon }, old) => {
                    if let Some(old) = old {
                        let req = &mut history.requests[old];
                        if req.outcome == Outcome::Unresolved {
                            req.outcome = Outcome::Superseded(position);
                        }
                    }
                    open.insert(key, history.requests.len());
                    history.requests.push(Request {
                        made: position,
                        round_number,
                        requester: at.actor_net_guid,
                        asset,
                        weapon,
                        outcome: Outcome::Unresolved,
                    });
                }
                (Action::Cancel, Some(i)) if history.requests[i].outcome == Outcome::Unresolved => {
                    history.requests[i].outcome = Outcome::Cancelled(position);
                    open.insert(key, i);
                }
                (
                    Action::Fulfill {
                        asset,
                        payer,
                        weapon,
                    },
                    Some(i),
                ) => {
                    let req = &mut history.requests[i];
                    if let Outcome::Cancelled(clear) = req.outcome {
                        if clear.source.time_ms == at.time_ms
                            && clear.precedes(position)
                            && asset == req.asset
                            && weapon == req.weapon
                        {
                            req.outcome = Outcome::Fulfilled {
                                clear,
                                fulfillment: position,
                                payer,
                                item: confirmed
                                    .get(&position.field_row_ordinal)
                                    .filter(|(_, label)| weapon.is_none_or(|name| name == *label))
                                    .map(|(generation, _)| *generation),
                            };
                        }
                    }
                }
                _ => {}
            }
        }
        for req in &history.requests {
            let stats = history.players.entry(req.requester).or_default();
            stats.requested += 1;
            match req.outcome {
                Outcome::Cancelled(_) => stats.cancelled += 1,
                Outcome::Fulfilled { payer, item, .. } => {
                    stats.received += 1;
                    stats.confirmed_received += usize::from(item.is_some());
                    let donor = history.players.entry(payer).or_default();
                    donor.given += 1;
                    donor.confirmed_given += usize::from(item.is_some());
                }
                _ => {}
            }
        }
        for receipt in &items.receipts {
            let release = &items.releases[receipt.release];
            if receipt.relation == Some(items::Relation::Ally)
                && release.phase == Some(RoundPhase::RoundStart)
                && receipt.phase == Some(RoundPhase::RoundStart)
            {
                history
                    .players
                    .entry(release.sender.player)
                    .or_default()
                    .team_drops_given += 1;
                history
                    .players
                    .entry(receipt.holder.player)
                    .or_default()
                    .team_drops_received += 1;
            }
        }
        history.match_error = game.err();
        Ok(history)
    }
}
