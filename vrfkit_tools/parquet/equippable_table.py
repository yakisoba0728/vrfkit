"""Public display labels indexed by exact class, package and archetype."""
from types import MappingProxyType

PLASMA_ARMOR = "/Game/Gear/PlasmaArmor/PlasmaArmorItem.PlasmaArmorItem_C"
HEAVY_ARMOR = "/Game/Gear/HeavyArmorItem.HeavyArmorItem_C"
LIGHT_ARMOR = "/Game/Gear/LightArmorItem.LightArmorItem_C"
ARMOR_BY_PATH = MappingProxyType({HEAVY_ARMOR: "Heavy Armor", LIGHT_ARMOR: "Light Armor",
                                PLASMA_ARMOR: "Plasma Armor"})
GUNS = "/Game/Equippables/Guns/"
BOMB = "/Game/Equippables/Bomb/BombEquippable.BombEquippable_C"
MELEE = "/Game/Equippables/Melee/Ability_Melee_Base.Ability_Melee_Base_C"
_GROUPS = {
    "sidearm": {"Classic": "Sidearms/BasePistol/BasePistol", "Shorty": "Sidearms/Slim/SawedOffShotgun",
                "Ghost": "Sidearms/Luger/LugerPistol", "Sheriff": "Sidearms/Revolver/RevolverPistol",
                "Compact Pistol": "Sidearms/Compact/CompactPistol", "Frenzy": "Sidearms/AutoPistol/AutomaticPistol"},
    "smg": {"Spectre": "SubMachineGuns/MP5/SubMachineGun_MP5", "Stinger": "SubMachineGuns/Vector/Vector"},
    "shotgun": {"Judge": "Shotguns/AutoShotgun/AutomaticShotgun", "Bucky": "Shotguns/PumpShotgun/PumpShotgun"},
    "rifle": {"Vandal": "Rifles/AK/AssaultRifle_AK", "Guardian": "SniperRifles/Dmr/DMR",
              "Bulldog": "Rifles/Burst/AssaultRifle_Burst", "Warden": "Rifles/BattleRifle/BattleRifle",
              "Phantom": "Rifles/Carbine/AssaultRifle_ACR"},
    "sniper_rifle": {"Marshal": "SniperRifles/Leversniper/LeverSniperRifle",
                     "Operator": "SniperRifles/Boltsniper/BoltSniper", "Outlaw": "SniperRifles/Doublesniper/DS_Gun"},
    "machine_gun": {"Odin": "HvyMachineGuns/HMG/HeavyMachineGun", "Ares": "HvyMachineGuns/LMG/LightMachineGun"},
}


def _weapons():
    yield BOMB, "Spike", "bomb"
    yield MELEE, "Melee", "melee"
    yield "/Game/Characters/_Core/Equippable_Unarmed.Equippable_Unarmed_C", "Unarmed", "unarmed"
    deadeye = "/Game/Characters/Deadeye/S0/Ability_"
    yield deadeye + "Q/Gun/Gun_Deadeye_Q_Pistol.Gun_Deadeye_Q_Pistol_C", "Headhunter", "ability"
    yield (deadeye + "X/Gun_Giantslayer/Gun_Deadeye_X_Giantslayer_Prototype_FIreRatePrototype."
           "Gun_Deadeye_X_Giantslayer_Prototype_FireRatePrototype_C", "Tour de Force", "ability")
    for category, guns in _GROUPS.items():
        for name, key in guns.items():
            yield f"{GUNS}{key}.{key.split('/')[-1]}_C", name, category


EQUIPPABLE_DEFINITIONS = tuple(_weapons())
EQUIPPABLE_PATH_ALIASES = {path: (path.replace("/Dmr/", "/DMR/"),)
                           for path, name, _ in EQUIPPABLE_DEFINITIONS if name == "Guardian"}


def _index():
    output = {}
    for canonical, name, group in EQUIPPABLE_DEFINITIONS:
        for path in (canonical, *EQUIPPABLE_PATH_ALIASES.get(canonical, ())):
            package, object_name = path.rsplit(".", 1)
            for key in (package, path, "Default__" + object_name):
                output[key] = name, group, canonical
    return MappingProxyType(output)


EQUIPPABLE_BY_PATH = _index()
FIREARM_CLASSES = frozenset(key for key in EQUIPPABLE_BY_PATH if key.startswith(GUNS) and key.endswith("_C"))
