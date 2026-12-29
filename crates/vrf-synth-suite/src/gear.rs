//! Explicit owner, slot, item, resource and attached-section observations.
use crate::{core::*, wire::*};
use vrf_testkit::BitWrite;

const MONEY: &str = "/Script/ShooterGame.MoneyManagementComponent";
const INVENTORY: &str = "/Script/ShooterGame.AresInventory";
const SLOT: &str = "/Script/ShooterGame.ItemSlot";
const RIFLE: &str = "/Game/Equippables/Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C";
const PISTOL: &str = "/Game/Equippables/Guns/Sidearms/BasePistol/BasePistol.BasePistol_C";
const PLASMA: &str = "/Game/Gear/PlasmaArmor/PlasmaArmorItem.PlasmaArmorItem_C";
const ATTACHED: &str =
    "/Game/Gear/BasicArmorAttachedDamageSection.BasicArmorAttachedDamageSection_C";
const AMMO: &str = "/Script/ShooterGame.AmmoComponent";
const MACHINE: &str = "/Script/ShooterGame.EquippableStateMachineComponent";
const INFO: &str = "/Script/ShooterGame.OwnerExclusivePlayerInfo";

pub fn money(s: &mut Stream, t: u32, p: u32, value: u32) {
    s.schema.group(
        MONEY,
        5,
        &[
            (2, "Money", 2437143533),
            (3, "StartOfRoundMoney", 920301311),
            (4, "TotalMoneyGranted", 3974878511),
        ],
    );
    s.schema
        .path(600 + p * 2, state(p), "MoneyManagementComponent");
    s.component(
        t,
        state(p),
        (600 + p * 2, MONEY),
        vec![(2, uint(value, 32))],
    );
}
fn inventory(s: &mut Stream, p: u32) -> (u32, &'static str) {
    s.schema.group(
        INVENTORY,
        31,
        &[
            (2, "ItemSlots", 3092365079),
            (3, "ItemSlots", 15587442),
            (13, "ItemSlots", 1867528214),
            (22, "NewCurrentEquippable", 3387035138),
        ],
    );
    s.schema.group(SLOT, 1, &[(0, "Contents", 914122246)]);
    let id = 620 + p * 2;
    s.schema.path(id, body(p), "InventoryComponent");
    (id, INVENTORY)
}
pub fn equip(s: &mut Stream, t: u32, p: u32, item: u32) {
    let inv = inventory(s, p);
    s.component(t, body(p), inv, vec![(22, guid(item))]);
}
pub fn items(s: &mut Stream, p: u32) {
    for (offset, class) in [(0, RIFLE), (2, PISTOL), (4, PLASMA)] {
        s.schema.group(class, 20, &[(11, "Owner", 1022089157)]);
        let item = 700 + p * 6 + offset;
        s.open(700, item, class);
        s.props(750, item, vec![(11, guid(body(p)))]);
    }
}
pub fn slots(s: &mut Stream, t: u32, p: u32) {
    let inv = inventory(s, p);
    let base = 800 + p * 6;
    s.component(
        t,
        body(p),
        inv,
        vec![(2, guid(base)), (3, guid(base + 2)), (13, guid(base + 4))],
    );
    for i in [0, 2, 4] {
        s.component(
            t,
            body(p),
            (base + i, SLOT),
            vec![(0, guid(700 + p * 6 + i))],
        );
    }
    equip(s, t, p, 700 + p * 6);
}
fn armor(s: &mut Stream) {
    s.schema
        .group(PLASMA, 20, &[(15, "CurrentRegenPool", 2095197785)]);
    s.schema.cache(
        ATTACHED,
        3,
        &[
            (0, "MulticastClearDamageOwner", 3028079814),
            (1, "MulticastSetNewDamageOwner", 3554924304),
            (2, "MulticastNotifySetLife", 34054743),
        ],
    );
    s.schema.group(
        "/Script/ShooterGame.AttachedDamageSectionComponent:MulticastSetNewDamageOwner",
        1,
        &[(0, "NewDamageOwner", 860202361)],
    );
    s.schema.group(
        "/Script/ShooterGame.DamageSectionComponent:MulticastNotifySetLife",
        2,
        &[(0, "NewLife", 483411744), (1, "bNewAlive", 3653658445)],
    );
    s.schema.path(900, 704, "AttachedDamageSection");
    s.schema.path(400, 40, "DamageHandlerComponent");
    let update = |s: &mut Stream, t, h, data| {
        s.calls(t, 704, Some((900, ATTACHED)), 3, vec![(h, data)], false)
    };
    let life = |n: f32| layout(vec![(0, uint(n.to_bits(), 32)), (1, vec![true])]);
    let set = || layout(vec![(0, guid(400))]);
    update(s, 1400, 1, set());
    update(s, 1400, 2, life(25.));
    s.props(
        1400,
        704,
        vec![(15, Bits::new().bits(50f64.to_bits(), 64).clone())],
    );
    update(s, 3500, 2, life(17.));
    update(s, 3600, 0, vec![]);
    update(s, 3650, 2, life(9.));
    update(s, 3700, 1, set());
    update(s, 3750, 2, life(12.));
    s.props(
        3750,
        704,
        vec![(15, Bits::new().bits(47f64.to_bits(), 64).clone())],
    );
}
fn rewards(s: &mut Stream) {
    s.schema.group(
        INFO,
        60,
        &[
            (11, "Owner", 1022089157),
            (18, "TrackedRewards", 976048801),
            (19, "Rewards", 580216021),
            (20, "Rewards", 2586379184),
            (21, "Rewards", 2291969118),
            (22, "Rewards", 807455547),
            (23, "Rewards", 2918708098),
            (24, "Rewards", 357274855),
            (25, "Rewards", 134101769),
            (26, "Rewards", 3208797292),
            (27, "Rewards", 3877719098),
            (28, "RewardName", 1337472711),
            (29, "LocalizedRewardName", 483770233),
            (30, "InstancesOfReward", 2922243316),
            (31, "RewardGrantStrategy", 3589631714),
            (32, "Source", 1118571008),
            (34, "EndOfRoundBeforeRewardsMoney", 3193971073),
        ],
    );
    s.schema.group(
        STATE,
        210,
        &[
            (11, "Owner", 1022089157),
            (200, "bUltimateActive", 451234599),
            (201, "NumUltimatePoints", 3828482062),
            (202, "TotalAcquiredUltimatePoints", 256783480),
        ],
    );
    s.props(800, 8, vec![(11, guid(4))]);
    s.props(800, 20, vec![(11, guid(4))]);
    let mut cells: Cells = (19..=27)
        .map(|h| (h, uint(if h == 20 { 3000 } else { 0 }, 32)))
        .collect();
    cells.extend([
        (28, name("WinRound")),
        (30, uint(1, 32)),
        (31, uint(1, 2)),
        (32, uint(0, 3)),
    ]);
    s.props(4800, 8, vec![(18, array(1, vec![(0, cells)]))]);
    s.props(5000, 8, vec![(34, uint(800, 32))]);
    money(s, 5000, 0, 3800);
    s.props(5100, 8, vec![(18, array(0, vec![]))]);
    for (t, held, total) in [(1200, 2, 2), (4000, 3, 3), (6000, 0, 3), (8000, 1, 4)] {
        s.props(t, 20, vec![(201, uint(held, 32)), (202, uint(total, 32))]);
    }
}
pub fn scenario(s: &mut Stream) {
    for p in 0..2 {
        items(s, p);
        slots(s, 1300, p);
        money(s, 1150, p, 800 + 100 * p);
        money(s, 6000, p, 800);
    }
    s.schema
        .group(AMMO, 3, &[(2, "AuthResourceAmount", 4065072363)]);
    s.schema
        .group(MACHINE, 3, &[(2, "CurrentState", 4056670932)]);
    for (id, label) in [
        (920, "MagazineAmmo"),
        (922, "ReserveAmmo"),
        (924, "EquippableStateMachine"),
        (926, "ReloadStateEmpty"),
        (928, "IdleState"),
    ] {
        s.schema.path(id, 700, label);
    }
    let ammo = |s: &mut Stream, t, id, n| s.component(t, 700, (id, AMMO), vec![(2, uint(n, 32))]);
    ammo(s, 1000, 920, 0);
    ammo(s, 1500, 922, 50);
    s.component(2100, 700, (924, MACHINE), vec![(2, guid(926))]);
    ammo(s, 2200, 920, 25);
    ammo(s, 2200, 922, 25);
    s.component(2250, 700, (924, MACHINE), vec![(2, guid(928))]);
    s.props(2500, 700, vec![(11, guid(0))]);
    equip(s, 2600, 1, 700);
    s.props(2700, 700, vec![(11, guid(42))]);
    ammo(s, 2800, 920, 24);
    equip(s, 3000, 1, 708);
    s.close(3100, 700);
    armor(s);
    rewards(s);
    s.component(
        10500,
        20,
        (600, MONEY),
        vec![(3, uint(0, 32)), (4, uint(5000, 32))],
    );
    s.component(11150, 20, (600, MONEY), vec![(3, uint(5000, 32))]);
    money(s, 11150, 0, 5000);
}
/// Two attached components with the same name and outer are distinct
/// identities. No life or regeneration value is safe to place on this item.
pub fn rival(s: &mut Stream) {
    items(s, 0);
    slots(s, 1300, 0);
    armor(s);
    s.schema.path(902, 704, "AttachedDamageSection");
    s.calls(
        3800,
        704,
        Some((902, ATTACHED)),
        3,
        vec![(2, layout(vec![(0, float(8.)), (1, vec![true])]))],
        false,
    );
}
