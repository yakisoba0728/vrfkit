//! Exact named sound declarations. Only measured actor classes enter this table.
use super::CueRole;

pub(super) fn sound(class: &str, package: &str) -> Option<CueRole> {
    let name = class.rsplit_once('.')?.1;
    let (role, sources): (CueRole, &[&str]) = match package {
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Aggrobot_SFX/Aggrobot_C/C/Play_Aggrobot_AbilC_BubbleGrenade_Bounce" => {
            (
                CueRole::AudioBounce,
                &["Projectile_Aggrobot_C_ExplodeyPatch_C"],
            )
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_BountyHunter_SFX/E_Haunt/Play_BH_E_Haunt_Projectile_Bounce" => {
            (
                CueRole::AudioBounce,
                &["Projectile_E_BountyHunter_Divebomb_C"],
            )
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_BountyHunter_SFX/Q_TetherGrenade/Play_BH_Q_Seize_Projectile_Bounce" => {
            (
                CueRole::AudioBounce,
                &["Projectile_Q_BountyHunter_TetherGrenade_SphereExpansion_C"],
            )
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Cable_SFX/AbilE/E/Play_Cable_AbilE_Bounce" => {
            (CueRole::AudioBounce, &["Projectile_CableJam_InAir_C"])
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Cable_SFX/C/Play_Cable_AbilCC_Bounce" => {
            (
                CueRole::AudioBounce,
                &["Projectile_Cable_4_NetToss_C", "Projectile_NetToss_C"],
            )
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Cable_SFX/C/Play_Cable_AbilC_Land" => (
            CueRole::Land,
            &[
                "Projectile_Cable_4_NetToss_C",
                "Projectile_NetToss_C",
                "Projectile_NetToss_Underhand_C",
            ],
        ),
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Clay_SFX/Play_Wp_Grenade_Bounce_Cluster_Main" => {
            (
                CueRole::AudioBounce,
                &[
                    "Projectile_Clay_4_ProjectilePrimary_C",
                    "Projectile_Clay_4_Projectile_Primary_C",
                ],
            )
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Clay_SFX/Play_Wp_Grenade_Bounce_Cluster_Submunition" => {
            (
                CueRole::AudioBounce,
                &[
                    "Projectile_Clay_4_ProjectileSecondary_C",
                    "Projectile_Clay_4_Projectile_Secondary_C",
                ],
            )
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Grenadier_SFX/Abilities/C/Old/Play_Grenadier_AbilGrenade_Flash_Bounce" => {
            (
                CueRole::AudioBounce,
                &[
                    "Projectile_C_Grenadier_Flash_C",
                    "Projectile_C_Grenadier_Flash_Underhand_C",
                ],
            )
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Grenadier_SFX/Abilities/C/Play_Grenadier_AbilC_Bounce" => {
            (
                CueRole::AudioBounce,
                &["Projectile_Grenadier_Q_SemtexBasic_C"],
            )
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Gumshoe_SFX/Abilities/4/Play_gumshoe_abil4_bounce" => {
            (
                CueRole::AudioBounce,
                &[
                    "Projectile_Gumshoe_4_CageTrap_C",
                    "Projectile_Gumshoe_Q_CageTrap_C",
                ],
            )
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Iris_SFX/C/Play_Iris_AbilC_Concuss_Bounce" => {
            (CueRole::AudioBounce, &["Projectile_Thumper_Concuss_C"])
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Iris_SFX/C/Play_Iris_AbilC_Concuss_Land" => {
            (CueRole::Land, &["Projectile_Thumper_Concuss_C"])
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Iris_SFX/C/Play_Iris_AbilC_Heal_Bounce" => {
            (CueRole::AudioBounce, &["Projectile_Thumper_Heal_C"])
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Iris_SFX/C/Play_Iris_AbilC_Heal_Land" => {
            (CueRole::Land, &["Projectile_Thumper_Heal_C"])
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Killjoy_SFX/Abilities/Swarm/Play_Killjoy_Abil_Nanoswarm_Projectile_Bounce" => {
            (
                CueRole::AudioBounce,
                &["Projectile_Killjoy_4_RemoteBees_MultiDetonate_C"],
            )
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Killjoy_SFX/Abilities/Swarm/Play_Killjoy_Abil_Nanoswarm_Projectile_Land" => {
            (
                CueRole::Land,
                &["Projectile_Killjoy_4_RemoteBees_MultiDetonate_C"],
            )
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Nox_SFX/Nox_C_BarbedWire/C_Wire_Trap/Play_Nox_AbilC_Wire_Bounce" => {
            (CueRole::AudioBounce, &["Projectile_Nox_BarbedWire_C"])
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Pandemic_SFX/Q/Play_Abil_Pandemic_S0_Teargas_Grenade_Bounce" => {
            (
                CueRole::AudioBounce,
                &["Projectile_Pandemic_4_SmokeGrenade_C"],
            )
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Pandemic_SFX/Q/Play_Pandemic_AbilQ_Bounce" => {
            (
                CueRole::AudioBounce,
                &["Projectile_Pandemic_Q_AcidGrenade_C"],
            )
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Phoenix_SFX/4/Play_Phoenix_Abil4_Bounce" => {
            (
                CueRole::AudioBounce,
                &["Projectile_Phoenix_4_Molotov_Production_C"],
            )
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Phoenix_SFX/E/Play_Phoenix_AbilE_FlashBounce" => {
            (
                CueRole::AudioBounce,
                &[
                    "Projectile_Phoenix_E_FlareCurve_Synced_C",
                    "Projectile_Phoenix_E_FlareCurve_Synced_Right_C",
                ],
            )
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Sarge_SFX/CombatStim/Play_Sarge_StimBeacon_Projectile_Land" => {
            (CueRole::Land, &["Projectile_Sarge_E_SpeedStim_C"])
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Sarge_SFX/Molotov/Play_Sarge_AbilQ_Projectile_Bounce" => {
            (
                CueRole::AudioBounce,
                &["Projectile_Sarge_Q_Molotov_Production_C"],
            )
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Sarge_SFX/Molotov/Stop_Sarge_AbilQ_Projectile_Loop" => {
            (
                CueRole::LoopStop,
                &["Projectile_Sarge_Q_Molotov_Production_C"],
            )
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Smonk_SFX/Q/Play_Smonk_AbilQ_Butterfly_Knife_Bounce" => {
            (CueRole::AudioBounce, &["Projectile_Smonk_DecayNade_C"])
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Smonk_SFX/Q/Play_Smonk_AbilQ_Butterfly_Knife_Stick" => {
            (CueRole::Stick, &["Projectile_Smonk_DecayNade_C"])
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Sprinter_SFX/Abilities/Q/Play_Sprinter_AbilQ_ProjectileBounce" => {
            (
                CueRole::AudioBounce,
                &["Projectile_Sprinter_4_GroundStrike_C"],
            )
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Thorne_SFX/4/Play_Thorne_Abil4_Bounce" => {
            (
                CueRole::AudioBounce,
                &["Projectile_Thorne_4_SlowFIeld_Production_C"],
            )
        }
        "/Game/WwiseAudio/Events/SFX/Characters/Events_Char_Thorne_SFX/4/Stop_Thorne_Abil4_Projectile_Loop" => {
            (
                CueRole::LoopStop,
                &["Projectile_Thorne_4_SlowFIeld_Production_C"],
            )
        }
        "/Game/WwiseAudio/Events/SFX/NoShip/Test_AudioForDesigners/Play_Silence" => (
            CueRole::Silence,
            &["Projectile_E_Aggrobot_DiscTurret_PowerWave_C"],
        ),
        _ => return None,
    };
    sources.contains(&name).then_some(role)
}
