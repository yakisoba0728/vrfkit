#![forbid(unsafe_code)]

//! Exact receivers for the field-table projection of four consecutive
//! equipment words. An actor path alone cannot establish a GUID. The live
//! four-slot declaration and the four writes must also match the route.

use crate::{BuildMask, Catalog, Route};

const MELEE: &str = "Melee/Ability_Melee_Base.Ability_Melee_Base_C";

macro_rules! receivers {
    ($($path:literal => $skin:literal, $charm:literal;)+) => {
        fn measured(receiver: &str) -> Option<(BuildMask, BuildMask)> {
            Some(match receiver {
                $($path => const {
                    (BuildMask::parse($skin).unwrap(), BuildMask::parse($charm).unwrap())
                },)+
                _ => return None,
            })
        }
    };
}

// Scope columns follow BUILDS. Skin, skin level and chroma share coverage.
// Charm and charm level form the second set. Dmr and DMR are distinct.
receivers! {
    "Guns/HvyMachineGuns/HMG/HeavyMachineGun.HeavyMachineGun_C" =>
        "BMBBMMBMBBBBMBMB---BBBBBMMBBM", "BMMMMMMMBMBM-M-B---BBBBBM-BBM";
    "Guns/HvyMachineGuns/LMG/LightMachineGun.LightMachineGun_C" =>
        "BMMBMMMBMM-MBBMM---BBBBMB-BBM", "BMMB-M-MMM-MMMM----BBBBMM-BBM";
    "Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C" =>
        "BBBBBBBBBBBBBBBB---BBBBBBBBBB", "BBBBBBBBBBBBBBBB---BBBBBBBBBB";
    "Guns/Rifles/BattleRifle/BattleRifle.BattleRifle_C" =>
        "-----------------------BB-BBB", "------------------------M-BB-";
    "Guns/Rifles/Burst/AssaultRifle_Burst.AssaultRifle_Burst_C" =>
        "BMBBBBBBBBBBBBMB---BBBBB-BBBB", "MMBBBMBBBB-MBMMM---BBBBM-BBBB";
    "Guns/Rifles/Carbine/AssaultRifle_ACR.AssaultRifle_ACR_C" =>
        "BBBBBBBBBBBBBBBB---BBBBBBMBBB", "BBBBBBBBBBBBBBBB---BBBBBBMBBB";
    "Guns/Shotguns/AutoShotgun/AutomaticShotgun.AutomaticShotgun_C" =>
        "MMMMBBBBMMMBMBBM---BBBBBM-BBM", "MMMMMMBBM-MMMBBM---BBBBMM-BBM";
    "Guns/Shotguns/PumpShotgun/PumpShotgun.PumpShotgun_C" =>
        "BMBMMMBBMMMBMBMM---BBBBMB-BBM", "MM-MMMBMMMMMMBMM---BBBBM--BBM";
    "Guns/Sidearms/AutoPistol/AutomaticPistol.AutomaticPistol_C" =>
        "MMMMMBMBMMBM-BMM---BBBBBM-BBM", "MMM-MM---MM---MM---BBBB---MBM";
    "Guns/Sidearms/BasePistol/BasePistol.BasePistol_C" =>
        "BBBBBBBBBBBBBBBBBBBBBBBBBBBBB", "BBBBBBBBBBBBBBBB---BBBBBBBBBB";
    "Guns/Sidearms/Compact/CompactPistol.CompactPistol_C" =>
        "------BBBBBBMBBB---BBBBBBBBBB", "------BMMBBMMM-B---BBBBB-MBBB";
    "Guns/Sidearms/Luger/LugerPistol.LugerPistol_C" =>
        "BBBBBBBBBBBBBBBB---BBBBBBMBBB", "BBBBBBBBBBBBBBBB---BBBBBBMBBB";
    "Guns/Sidearms/Revolver/RevolverPistol.RevolverPistol_C" =>
        "BBBBBBBBBBBBBBBB---BBBBBBBBBB", "BBBBBBBBBBBBBBBB---BBBBBBBBBB";
    "Guns/Sidearms/Slim/SawedOffShotgun.SawedOffShotgun_C" =>
        "BBBBBBMBBBBBBBBB---BBBBBBMBBB", "MMBBBMMMMBMBBBBB---BBBBMBMBBB";
    "Guns/SniperRifles/Boltsniper/BoltSniper.BoltSniper_C" =>
        "BBBBBBBBBBBBBBBB---BBBBBBBBBB", "BMBBB-BMBBBBBMMB---BBBBBBMBBB";
    "Guns/SniperRifles/DMR/DMR.DMR_C" =>
        "BMBBBBMMBBBBBBBB----BBBBBMBBB", "MMMMBBMMBBMBBBBB----BBBMM-BBB";
    "Guns/SniperRifles/Dmr/DMR.DMR_C" =>
        "-------------------B---------", "-------------------B---------";
    "Guns/SniperRifles/Doublesniper/DS_Gun.DS_Gun_C" =>
        "BBBBBBBBBBBBBBBB---BBBBB--BBB", "--BBB-BBMM-BBBMM---BBBB---BBB";
    "Guns/SniperRifles/Leversniper/LeverSniperRifle.LeverSniperRifle_C" =>
        "BBMBBBBBBBBBMBMM---BBBBBBMBBB", "MBMBMMBMBMBMMMMM---BBBBM-MBBM";
    "Guns/SubMachineGuns/MP5/SubMachineGun_MP5.SubMachineGun_MP5_C" =>
        "BBBBBBBBBBBBBBBB---BBBBBBMBBB", "BBBBBBBBBBMBBBBB---BBBBBMMBBB";
    "Guns/SubMachineGuns/Vector/Vector.Vector_C" =>
        "BBBBBBBMBBBBBMMB---BBBBBMMBBB", "BMBMMMMMMBBMBMMB---BBBB--MBBB";
    "Melee/Ability_Melee_Base.Ability_Melee_Base_C" =>
        "BBBBBBBBBBBBBBBBBBBBBBBBBBBBB", "-----------------------------";
}

impl Catalog {
    /// Expected live group width for a measured run, before checking its
    /// declaration, handle offset, receiver and the complete A-D sequence.
    pub fn asset_slots(self, group: &str, route: Route) -> Option<u32> {
        let path = group.strip_prefix("/Game/Equippables/")?;
        let (skin, charm) = measured(path)?;
        let coverage = match route {
            Route::Skin | Route::SkinLevel | Route::Chroma => skin,
            Route::Charm | Route::CharmLevel => charm,
            _ => return None,
        };
        self.admits(coverage).then(|| match self.build.version() {
            "11.09" | "11.10" | "11.11" | "12.08" => 62,
            v if v < "12.09" || (path == MELEE && v >= "13.00") => 61,
            _ => 60,
        })
    }
}
