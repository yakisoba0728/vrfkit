//! Public equipment names and complete observations at buy end.

use super::{
    Players, count,
    model::{Change, Loadout, Timeline},
};
use crate::{
    ActorRecord, FieldRecord, PacketSchema, gameplay::classes::Agent, groups::ARES_INVENTORY,
    wire::health::field_guid,
};
use std::collections::BTreeMap;

const SLOT: &str = "/Script/ShooterGame.ItemSlot";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Asset {
    Body(Agent),
    Primary(&'static str),
    Sidearm(&'static str),
    Armor(&'static str),
    Other(&'static str),
}

impl Asset {
    #[rustfmt::skip]
    fn identify(path: &str) -> Option<Self> {
        use Asset::*;
        Some(match path {
            "/Game/Characters/_Core/Equippable_Unarmed.Equippable_Unarmed_C" => Other("Unarmed"),
            "/Game/Equippables/Melee/Ability_Melee_Base.Ability_Melee_Base_C" => Other("Melee"),
            "/Game/Equippables/Bomb/BombEquippable.BombEquippable_C" => Other("Spike"),
            "/Game/Equippables/Guns/Sidearms/BasePistol/BasePistol.BasePistol_C" => Sidearm("Classic"),
            "/Game/Equippables/Guns/Sidearms/Slim/SawedOffShotgun.SawedOffShotgun_C" => Sidearm("Shorty"),
            "/Game/Equippables/Guns/Sidearms/AutoPistol/AutomaticPistol.AutomaticPistol_C" => Sidearm("Frenzy"),
            "/Game/Equippables/Guns/Sidearms/Luger/LugerPistol.LugerPistol_C" => Sidearm("Ghost"),
            "/Game/Equippables/Guns/Sidearms/Compact/CompactPistol.CompactPistol_C" => Sidearm("Compact Pistol"),
            "/Game/Equippables/Guns/Sidearms/Revolver/RevolverPistol.RevolverPistol_C" => Sidearm("Sheriff"),
            "/Game/Equippables/Guns/SubMachineGuns/Vector/Vector.Vector_C" => Primary("Stinger"),
            "/Game/Equippables/Guns/SubMachineGuns/MP5/SubMachineGun_MP5.SubMachineGun_MP5_C" => Primary("Spectre"),
            "/Game/Equippables/Guns/Shotguns/PumpShotgun/PumpShotgun.PumpShotgun_C" => Primary("Bucky"),
            "/Game/Equippables/Guns/Shotguns/AutoShotgun/AutomaticShotgun.AutomaticShotgun_C" => Primary("Judge"),
            "/Game/Equippables/Guns/Rifles/Burst/AssaultRifle_Burst.AssaultRifle_Burst_C" => Primary("Bulldog"),
            "/Game/Equippables/Guns/Rifles/BattleRifle/BattleRifle.BattleRifle_C" => Primary("Warden"),
            "/Game/Equippables/Guns/SniperRifles/Dmr/DMR.DMR_C" |
            "/Game/Equippables/Guns/SniperRifles/DMR/DMR.DMR_C" => Primary("Guardian"),
            "/Game/Equippables/Guns/Rifles/Carbine/AssaultRifle_ACR.AssaultRifle_ACR_C" => Primary("Phantom"),
            "/Game/Equippables/Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C" => Primary("Vandal"),
            "/Game/Equippables/Guns/SniperRifles/Leversniper/LeverSniperRifle.LeverSniperRifle_C" => Primary("Marshal"),
            "/Game/Equippables/Guns/SniperRifles/Boltsniper/BoltSniper.BoltSniper_C" => Primary("Operator"),
            "/Game/Equippables/Guns/SniperRifles/Doublesniper/DS_Gun.DS_Gun_C" => Primary("Outlaw"),
            "/Game/Equippables/Guns/HvyMachineGuns/LMG/LightMachineGun.LightMachineGun_C" => Primary("Ares"),
            "/Game/Equippables/Guns/HvyMachineGuns/HMG/HeavyMachineGun.HeavyMachineGun_C" => Primary("Odin"),
            "/Game/Characters/Deadeye/S0/Ability_Q/Gun/Gun_Deadeye_Q_Pistol.Gun_Deadeye_Q_Pistol_C" => Other("Headhunter"),
            "/Game/Characters/Deadeye/S0/Ability_X/Gun_Giantslayer/Gun_Deadeye_X_Giantslayer_Prototype_FIreRatePrototype.Gun_Deadeye_X_Giantslayer_Prototype_FireRatePrototype_C" => Other("Tour de Force"),
            "/Game/Gear/HeavyArmorItem.HeavyArmorItem_C" => Armor("Heavy"),
            "/Game/Gear/LightArmorItem.LightArmorItem_C" => Armor("Light"),
            "/Game/Gear/PlasmaArmor/PlasmaArmorItem.PlasmaArmorItem_C" => Armor("Plasma"),
            _ => Body(Agent::from_character_class(path)?),
        })
    }
}

#[derive(Default)]
pub(super) struct Classes(BTreeMap<u32, Option<Asset>>);

impl Classes {
    pub fn observe(&mut self, actors: &[ActorRecord]) {
        for a in actors
            .iter()
            .filter(|a| a.event == "open" && a.actor_net_guid != 0)
        {
            let value = a.class_path.as_deref().and_then(Asset::identify);
            self.0
                .entry(a.actor_net_guid)
                .and_modify(|prior| {
                    if *prior != value {
                        *prior = None;
                    }
                })
                .or_insert(value);
        }
    }

    fn get(&self, id: u32) -> Option<Asset> {
        self.0.get(&id).copied().flatten()
    }

    pub fn agent(&self, body: u32) -> Option<Agent> {
        if let Some(Asset::Body(agent)) = self.get(body) {
            Some(agent)
        } else {
            None
        }
    }

    pub fn weapon(&self, item: u32) -> Option<&'static str> {
        match self.get(item)? {
            Asset::Primary(n) | Asset::Sidearm(n) | Asset::Other(n) => Some(n),
            _ => None,
        }
    }

    pub fn armor(&self, item: u32) -> Option<&'static str> {
        if let Some(Asset::Armor(label)) = self.get(item) {
            Some(label)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Key {
    Binding(usize),
    Contents(u32),
    Equipped,
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    t: u32,
    ordinal: u64,
    body: u32,
    key: Key,
    value: Option<u32>,
}

#[derive(Default)]
pub(super) struct Gear(Vec<Entry>);

#[derive(Default)]
struct Inventory {
    bindings: [Option<u32>; 3],
    observed_binding: bool,
    contents: BTreeMap<u32, Option<u32>>,
    touched: Option<u32>,
}

impl Inventory {
    fn loadout(&self, p: u32, classes: &Classes) -> Option<Loadout> {
        let [Some(a), Some(b), Some(c)] = self.bindings else {
            return None;
        };
        if a == b || a == c || b == c || [a, b, c].contains(&0) {
            return None;
        }
        let mut loadout = Loadout {
            p,
            primary: None,
            sidearm: None,
            armor_type: None,
        };
        for (slot, id) in [a, b, c].into_iter().enumerate() {
            let item = (*self.contents.get(&id)?)?;
            if item == 0 {
                continue;
            }
            match (slot, classes.get(item)?) {
                (0, Asset::Primary(name)) => loadout.primary = Some(name),
                (1, Asset::Sidearm(name)) => loadout.sidearm = Some(name),
                (2, Asset::Armor(name)) => loadout.armor_type = Some(name),
                _ => return None,
            }
        }
        Some(loadout)
    }
}

impl Gear {
    pub fn observe(&mut self, schema: PacketSchema<'_>, row: &FieldRecord, ordinal: u64) {
        let (key, name, crc) = match (row.group_path.as_ref(), row.handle) {
            (ARES_INVENTORY, 2) => (Key::Binding(0), "ItemSlots", 3_092_365_079),
            (ARES_INVENTORY, 3) => (Key::Binding(1), "ItemSlots", 15_587_442),
            (ARES_INVENTORY, 13) => (Key::Binding(2), "ItemSlots", 1_867_528_214),
            (ARES_INVENTORY, 28..=30) if row.field_name.as_deref() == Some("CurrentEquippable") => {
                (Key::Equipped, "CurrentEquippable", 1_729_235_497)
            }
            (ARES_INVENTORY, 21..=22)
                if row.field_name.as_deref() == Some("NewCurrentEquippable") =>
            {
                (Key::Equipped, "NewCurrentEquippable", 3_387_035_138)
            }
            (SLOT, 0) => (
                Key::Contents(row.object_net_guid.unwrap_or(0)),
                "Contents",
                914_122_246,
            ),
            _ => return,
        };
        let body = row.actor_net_guid;
        let object = row.object_net_guid.unwrap_or(0);
        let valid = body != 0
            && object != 0
            && body != object
            && (body | object) & 1 == 0
            && match key {
                Key::Contents(_) => schema.guid(object).is_none(),
                _ => schema.guid(object) == Some(("InventoryComponent", Some(body))),
            }
            && row.field_name.as_deref() == Some(name)
            && row.compatible_checksum == Some(crc)
            && schema.field(&row.group_path, row.handle) == Some((name, crc));
        let value = field_guid(row).ok().filter(|&id| {
            valid && id & 1 == 0 && id != object && id != body && row.value_i64() == Some(id.into())
        });
        self.0.push(Entry {
            t: row.time_ms,
            ordinal,
            body,
            key,
            value,
        });
    }

    pub fn finish(mut self, players: &Players, classes: &Classes, out: &mut Timeline) {
        self.0.sort_by_key(|w| w.t);
        let mut entries = self.0.into_iter().peekable();
        let mut inventory = BTreeMap::<u32, Inventory>::new();
        for i in 0..out.rounds.len() {
            let Some(live) = out.rounds[i].live else {
                continue;
            };
            while let Some(w) = entries.next_if(|w| w.t <= live) {
                if let Some(p) = players.body(w.body) {
                    inventory
                        .entry(w.body)
                        .or_default()
                        .apply(w, p, classes, out);
                }
            }
            let round = &mut out.rounds[i];
            let mut options = BTreeMap::new();
            for (&body, bag) in &inventory {
                if bag.touched.is_none_or(|t| t < round.start) || !bag.observed_binding {
                    continue;
                }
                if let Some(p) = players.body(body) {
                    options
                        .entry(p)
                        .and_modify(|prior| *prior = None)
                        .or_insert_with(|| bag.loadout(p, classes));
                }
            }
            round.loadouts = options.into_values().flatten().collect();
        }
        for w in entries {
            if let Some(p) = players.body(w.body) {
                inventory
                    .entry(w.body)
                    .or_default()
                    .apply(w, p, classes, out);
            }
        }
    }
}

impl Inventory {
    fn armor(&self) -> Option<u32> {
        *self.contents.get(&self.bindings[2]?)?
    }

    fn apply(&mut self, w: Entry, p: u32, classes: &Classes, out: &mut Timeline) {
        let before = self.armor();
        if w.value.is_none() {
            count(&mut out.diagnostics, "invalidInventory", 1);
        }
        match w.key {
            Key::Equipped => {
                if let Some(id) = w.value {
                    let name = classes.weapon(id);
                    if id != 0 && name.is_none() {
                        count(&mut out.diagnostics, "unlabelledItem", 1);
                    }
                    out.state(w.t, w.ordinal, p, Change::Weapon(name));
                }
                return;
            }
            Key::Binding(i) => {
                self.observed_binding = true;
                self.bindings[i] = w.value.filter(|&v| v != 0);
            }
            Key::Contents(id) => {
                self.touched = Some(w.t);
                self.contents.insert(id, w.value);
            }
        }
        if let Some(item) = self.armor().filter(|&v| Some(v) != before) {
            let label = classes.armor(item);
            if item != 0 && label.is_none() {
                count(&mut out.diagnostics, "unlabelledArmor", 1);
            }
            // Equipping a new item does not establish its remaining life.
            out.state(w.t, w.ordinal, p, Change::ArmorType(label));
            out.state(w.t, w.ordinal, p, Change::Armor(None));
        }
    }
}
