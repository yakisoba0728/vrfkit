"""Closed equippable labels. Match class, package or exact default-object spelling."""

from __future__ import annotations

_GUN_PACKAGES = {
    "Classic": "Sidearms/BasePistol/BasePistol",
    "Shorty": "Sidearms/Slim/SawedOffShotgun",
    "Frenzy": "Sidearms/AutoPistol/AutomaticPistol",
    "Ghost": "Sidearms/Luger/LugerPistol",
    "Compact Pistol": "Sidearms/Compact/CompactPistol",
    "Sheriff": "Sidearms/Revolver/RevolverPistol",
    "Stinger": "SubMachineGuns/Vector/Vector",
    "Spectre": "SubMachineGuns/MP5/SubMachineGun_MP5",
    "Bucky": "Shotguns/PumpShotgun/PumpShotgun",
    "Judge": "Shotguns/AutoShotgun/AutomaticShotgun",
    "Bulldog": "Rifles/Burst/AssaultRifle_Burst",
    "Warden": "Rifles/BattleRifle/BattleRifle",
    "Guardian": "SniperRifles/Dmr/DMR",
    "Phantom": "Rifles/Carbine/AssaultRifle_ACR",
    "Vandal": "Rifles/AK/AssaultRifle_AK",
    "Marshal": "SniperRifles/Leversniper/LeverSniperRifle",
    "Operator": "SniperRifles/Boltsniper/BoltSniper",
    "Outlaw": "SniperRifles/Doublesniper/DS_Gun",
    "Ares": "HvyMachineGuns/LMG/LightMachineGun",
    "Odin": "HvyMachineGuns/HMG/HeavyMachineGun",
}
GUNS = (*_GUN_PACKAGES, "Bandit")
ARMOR = {
    "/Game/Gear/PlasmaArmor/PlasmaArmorItem.PlasmaArmorItem_C": "Plasma Armor",
    "/Game/Gear/HeavyArmorItem.HeavyArmorItem_C": "Heavy Armor",
    "/Game/Gear/LightArmorItem.LightArmorItem_C": "Light Armor",
}


def _labels() -> dict[str, str]:
    packages = [("/Game/Equippables/Guns/" + path, label) for label, path in _GUN_PACKAGES.items()]
    packages.extend(
        [
            ("/Game/Equippables/Guns/SniperRifles/DMR/DMR", "Guardian"),
            ("/Game/Characters/_Core/Equippable_Unarmed", "Unarmed"),
            ("/Game/Equippables/Melee/Ability_Melee_Base", "Melee"),
            ("/Game/Equippables/Bomb/BombEquippable", "Spike"),
            ("/Game/Characters/Deadeye/S0/Ability_Q/Gun/Gun_Deadeye_Q_Pistol", "Headhunter"),
            (
                (
                    "/Game/Characters/Deadeye/S0/Ability_X/Gun_Giantslayer/"
                    "Gun_Deadeye_X_Giantslayer_Prototype_FIreRatePrototype"
                ),
                "Tour de Force",
            ),
        ]
    )
    labels = {}
    for package, label in packages:
        name = package.rsplit("/", 1)[1].replace("FIreRate", "FireRate") + "_C"
        for key in (package, package + "." + name, "Default__" + name):
            labels[key] = label
    return labels


EQUIPPABLE_LABELS = _labels()
