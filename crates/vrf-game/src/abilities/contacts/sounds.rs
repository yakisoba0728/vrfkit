#![forbid(unsafe_code)]

//! Full event package and allowed projectile class pairs. A client
//! package must match completely, including capitalization and folders.
use super::CueRole;

const EVENTS: &str = "/Game/WwiseAudio/Events/SFX/";
pub(super) fn sound(class: &str, package: &str) -> Option<CueRole> {
    use CueRole::*;
    let (_, leaf) = class.rsplit_once('.')?;
    let event = package.strip_prefix(EVENTS)?;
    if event == "NoShip/Test_AudioForDesigners/Play_Silence" {
        return (leaf == "Projectile_E_Aggrobot_DiscTurret_PowerWave_C").then_some(Silence);
    }
    let action = event.strip_prefix("Characters/Events_Char_")?;
    Some(match (leaf, action) {
        (
            "Projectile_Aggrobot_C_ExplodeyPatch_C",
            "Aggrobot_SFX/Aggrobot_C/C/Play_Aggrobot_AbilC_BubbleGrenade_Bounce",
        ) => AudioBounce,
        (
            "Projectile_E_BountyHunter_Divebomb_C",
            "BountyHunter_SFX/E_Haunt/Play_BH_E_Haunt_Projectile_Bounce",
        ) => AudioBounce,
        (
            "Projectile_Q_BountyHunter_TetherGrenade_SphereExpansion_C",
            "BountyHunter_SFX/Q_TetherGrenade/Play_BH_Q_Seize_Projectile_Bounce",
        ) => AudioBounce,
        ("Projectile_CableJam_InAir_C", "Cable_SFX/AbilE/E/Play_Cable_AbilE_Bounce") => AudioBounce,
        (
            "Projectile_Cable_4_NetToss_C" | "Projectile_NetToss_C",
            "Cable_SFX/C/Play_Cable_AbilCC_Bounce",
        ) => AudioBounce,
        (
            "Projectile_Cable_4_NetToss_C"
            | "Projectile_NetToss_C"
            | "Projectile_NetToss_Underhand_C",
            "Cable_SFX/C/Play_Cable_AbilC_Land",
        ) => Land,
        (
            "Projectile_Clay_4_ProjectilePrimary_C" | "Projectile_Clay_4_Projectile_Primary_C",
            "Clay_SFX/Play_Wp_Grenade_Bounce_Cluster_Main",
        ) => AudioBounce,
        (
            "Projectile_Clay_4_ProjectileSecondary_C" | "Projectile_Clay_4_Projectile_Secondary_C",
            "Clay_SFX/Play_Wp_Grenade_Bounce_Cluster_Submunition",
        ) => AudioBounce,
        (
            "Projectile_C_Grenadier_Flash_C" | "Projectile_C_Grenadier_Flash_Underhand_C",
            "Grenadier_SFX/Abilities/C/Old/Play_Grenadier_AbilGrenade_Flash_Bounce",
        ) => AudioBounce,
        (
            "Projectile_Grenadier_Q_SemtexBasic_C",
            "Grenadier_SFX/Abilities/C/Play_Grenadier_AbilC_Bounce",
        ) => AudioBounce,
        (
            "Projectile_Gumshoe_4_CageTrap_C" | "Projectile_Gumshoe_Q_CageTrap_C",
            "Gumshoe_SFX/Abilities/4/Play_gumshoe_abil4_bounce",
        ) => AudioBounce,
        ("Projectile_Thumper_Concuss_C", "Iris_SFX/C/Play_Iris_AbilC_Concuss_Bounce") => {
            AudioBounce
        }
        ("Projectile_Thumper_Concuss_C", "Iris_SFX/C/Play_Iris_AbilC_Concuss_Land") => Land,
        ("Projectile_Thumper_Heal_C", "Iris_SFX/C/Play_Iris_AbilC_Heal_Bounce") => AudioBounce,
        ("Projectile_Thumper_Heal_C", "Iris_SFX/C/Play_Iris_AbilC_Heal_Land") => Land,
        (
            "Projectile_Killjoy_4_RemoteBees_MultiDetonate_C",
            "Killjoy_SFX/Abilities/Swarm/Play_Killjoy_Abil_Nanoswarm_Projectile_Bounce",
        ) => AudioBounce,
        (
            "Projectile_Killjoy_4_RemoteBees_MultiDetonate_C",
            "Killjoy_SFX/Abilities/Swarm/Play_Killjoy_Abil_Nanoswarm_Projectile_Land",
        ) => Land,
        (
            "Projectile_Nox_BarbedWire_C",
            "Nox_SFX/Nox_C_BarbedWire/C_Wire_Trap/Play_Nox_AbilC_Wire_Bounce",
        ) => AudioBounce,
        (
            "Projectile_Pandemic_4_SmokeGrenade_C",
            "Pandemic_SFX/Q/Play_Abil_Pandemic_S0_Teargas_Grenade_Bounce",
        ) => AudioBounce,
        ("Projectile_Pandemic_Q_AcidGrenade_C", "Pandemic_SFX/Q/Play_Pandemic_AbilQ_Bounce") => {
            AudioBounce
        }
        (
            "Projectile_Phoenix_4_Molotov_Production_C",
            "Phoenix_SFX/4/Play_Phoenix_Abil4_Bounce",
        ) => AudioBounce,
        (
            "Projectile_Phoenix_E_FlareCurve_Synced_C"
            | "Projectile_Phoenix_E_FlareCurve_Synced_Right_C",
            "Phoenix_SFX/E/Play_Phoenix_AbilE_FlashBounce",
        ) => AudioBounce,
        (
            "Projectile_Sarge_E_SpeedStim_C",
            "Sarge_SFX/CombatStim/Play_Sarge_StimBeacon_Projectile_Land",
        ) => Land,
        (
            "Projectile_Sarge_Q_Molotov_Production_C",
            "Sarge_SFX/Molotov/Play_Sarge_AbilQ_Projectile_Bounce",
        ) => AudioBounce,
        (
            "Projectile_Sarge_Q_Molotov_Production_C",
            "Sarge_SFX/Molotov/Stop_Sarge_AbilQ_Projectile_Loop",
        ) => LoopStop,
        ("Projectile_Smonk_DecayNade_C", "Smonk_SFX/Q/Play_Smonk_AbilQ_Butterfly_Knife_Bounce") => {
            AudioBounce
        }
        ("Projectile_Smonk_DecayNade_C", "Smonk_SFX/Q/Play_Smonk_AbilQ_Butterfly_Knife_Stick") => {
            Stick
        }
        (
            "Projectile_Sprinter_4_GroundStrike_C",
            "Sprinter_SFX/Abilities/Q/Play_Sprinter_AbilQ_ProjectileBounce",
        ) => AudioBounce,
        ("Projectile_Thorne_4_SlowFIeld_Production_C", "Thorne_SFX/4/Play_Thorne_Abil4_Bounce") => {
            AudioBounce
        }
        (
            "Projectile_Thorne_4_SlowFIeld_Production_C",
            "Thorne_SFX/4/Stop_Thorne_Abil4_Projectile_Loop",
        ) => LoopStop,
        _ => return None,
    })
}
