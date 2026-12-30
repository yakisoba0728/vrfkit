#![forbid(unsafe_code)]
//! Bind equipment after a zero-ammo write, then transfer and replace it.
//! The currency grant and the held ultimate counter have distinct clocks.
use crate::scene::{MONEY, Scene, body, name, word};
use vrf_testkit::{
    movement::PLAYER_STATE,
    replication::{dense, guid, layout, uint},
};

impl Scene {
    fn slot_schema(&mut self) {
        let inventory = "/Script/ShooterGame.AresInventory";
        let slot = "/Script/ShooterGame.ItemSlot";
        self.path(31, 0, inventory);
        self.path(33, 0, slot);
        self.declare(
            inventory,
            31,
            &[
                (2, "ItemSlots", 3092365079),
                (3, "ItemSlots", 15587442),
                (13, "ItemSlots", 1867528214),
                (22, "NewCurrentEquippable", 3387035138),
            ],
        );
        self.declare(slot, 1, &[(0, "Contents", 914122246)]);
    }

    pub fn select_objective(&mut self, ms: u32, slot: u32, item: u32) {
        self.slot_schema();
        let inventory = 620 + 2 * slot;
        self.path(inventory, body(slot), "InventoryComponent");
        self.component(
            ms,
            body(slot),
            inventory,
            31,
            true,
            layout(&[(22, guid(item))]),
        );
    }

    fn inventory_schema(&mut self) {
        self.slot_schema();
        let rifle = "/Game/Equippables/Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C";
        let pistol = "/Game/Equippables/Guns/Sidearms/BasePistol/BasePistol.BasePistol_C";
        for (class, path) in [(35, rifle), (37, pistol)] {
            self.archetype(class, path);
            self.declare(path, 20, &[(11, "Owner", 1022089157)]);
        }
    }

    /// Register each piece of equipment once. A new round refreshes the
    /// slots on the same inventory without spawning duplicate items.
    fn spawn_items(&mut self, slot: u32, open_ms: u32, owner_ms: u32, count: u32) {
        let owner = body(slot);
        self.path(620 + 2 * slot, owner, "InventoryComponent");
        for index in 0..count {
            let item = 700 + 6 * slot + 2 * index;
            self.open(open_ms, item, 35 + 2 * index);
            self.props(owner_ms, item, vec![(11, guid(owner))]);
        }
    }

    pub fn loadout(&mut self, ms: u32, slot: u32, shield: bool) {
        let owner = body(slot);
        let base = 700 + 6 * slot;
        let mut slots = vec![];
        for (index, handle) in [2, 3, 13].into_iter().enumerate() {
            if handle == 13 && !shield {
                continue;
            }
            let item = base + index as u32 * 2;
            let id = item + 100;
            slots.push((handle, guid(id)));
            self.component(ms, owner, id, 33, true, layout(&[(0, guid(item))]));
        }
        slots.push((22, guid(base)));
        self.component(ms, owner, 620 + 2 * slot, 31, true, layout(&slots));
    }

    pub fn weapons(&mut self, players: u32, shield: bool) {
        self.inventory_schema();
        for p in 0..players {
            self.spawn_items(p, 700, 750, 2);
            self.loadout(1300, p, shield);
        }
    }

    pub fn full_inventories(&mut self, ms: u32, players: u32) {
        let armor = "/Game/Gear/PlasmaArmor/PlasmaArmorItem.PlasmaArmorItem_C";
        self.inventory_schema();
        self.archetype(39, armor);
        self.declare(armor, 20, &[(11, "Owner", 1022089157)]);
        for p in 0..players {
            self.spawn_items(p, ms, ms, 3);
        }
    }

    pub fn transfer(&mut self) {
        let ammo = "/Script/ShooterGame.AmmoComponent";
        let machine = "/Script/ShooterGame.EquippableStateMachineComponent";
        self.path(39, 0, ammo);
        self.path(41, 0, machine);
        self.declare(ammo, 3, &[(2, "AuthResourceAmount", 4065072363)]);
        self.declare(machine, 3, &[(2, "CurrentState", 4056670932)]);
        for (id, label) in [
            (920, "MagazineAmmo"),
            (922, "ReserveAmmo"),
            (924, "EquippableStateMachine"),
            (926, "ReloadStateEmpty"),
            (928, "IdleState"),
        ] {
            self.path(id, 700, label);
        }
        for (ms, component, amount) in [
            (1000, 920, 0),
            (1500, 922, 50),
            (2200, 920, 25),
            (2200, 922, 25),
            (2800, 920, 24),
        ] {
            self.component(ms, 700, component, 39, true, layout(&[(2, word(amount))]));
        }
        for (ms, next) in [(2100, 926), (2250, 928)] {
            self.component(ms, 700, 924, 41, true, layout(&[(2, guid(next))]));
        }
        for (ms, owner) in [(2500, 0), (2700, 42)] {
            self.props(ms, 700, vec![(11, guid(owner))]);
        }
        for (ms, next) in [(2600, 700), (3000, 708)] {
            self.component(ms, 42, 622, 31, true, layout(&[(22, guid(next))]));
        }
        self.close(3100, 700);
    }

    pub fn round_balances(&mut self) {
        self.declare_money_totals();
        for (time, slot, balance) in [
            (1150, 0, 800),
            (1150, 1, 900),
            (5000, 0, 3800),
            (6000, 0, 800),
            (6000, 1, 800),
        ] {
            self.money(time, slot, balance);
        }
        // A grant and the next buy's starting balance arrive separately.
        self.component(
            10500,
            20,
            600,
            11,
            true,
            layout(&[(3, word(0)), (4, word(5000))]),
        );
        self.component(11150, 20, 600, 11, true, layout(&[(3, word(5000))]));
        self.money(11150, 0, 5000);
    }

    pub fn declare_money_totals(&mut self) {
        self.extend_group(
            MONEY,
            &[
                (3, "StartOfRoundMoney", 920301311),
                (4, "TotalMoneyGranted", 3974878511),
            ],
        );
    }
    pub fn rewards(&mut self) {
        let info = crate::scene::OWNER;
        self.declare(
            info,
            60,
            &[
                (11, "Owner", 1022089157),
                (18, "TrackedRewards", 976048801),
                (28, "RewardName", 1337472711),
                (29, "LocalizedRewardName", 483770233),
                (30, "InstancesOfReward", 2922243316),
                (31, "RewardGrantStrategy", 3589631714),
                (32, "Source", 1118571008),
                (34, "EndOfRoundBeforeRewardsMoney", 3193971073),
            ],
        );
        let words = [
            580216021, 2586379184, 2291969118, 807455547, 2918708098, 357274855, 134101769,
            3208797292, 3877719098,
        ];
        let fields: Vec<_> = (19..)
            .zip(words)
            .map(|(h, crc)| (h, "Rewards", crc))
            .collect();
        self.extend_group(info, &fields);
        self.extend_group(
            PLAYER_STATE,
            &[
                (11, "Owner", 1022089157),
                (200, "bUltimateActive", 451234599),
                (201, "NumUltimatePoints", 3828482062),
                (202, "TotalAcquiredUltimatePoints", 256783480),
            ],
        );
        for actor in [8, 20] {
            self.props(800, actor, vec![(11, guid(4))]);
        }
        let mut grant: Vec<_> = (19..=27)
            .map(|slot| (slot, word(if slot == 20 { 3000 } else { 0 })))
            .collect();
        grant.extend([
            (28, name("WinRound")),
            (30, word(1)),
            (31, uint(1, 2)),
            (32, uint(0, 3)),
        ]);
        self.props(4800, 8, vec![(18, dense(&[grant]))]);
        self.props(5000, 8, vec![(34, word(800))]);
        self.props(5100, 8, vec![(18, dense(&[]))]);
        for (ms, held, acquired) in [(1200, 2, 2), (4000, 3, 3), (6000, 0, 3), (8000, 1, 4)] {
            self.props(ms, 20, vec![(201, word(held)), (202, word(acquired))]);
        }
    }
}
