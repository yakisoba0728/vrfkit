#![forbid(unsafe_code)]

//! Only complete, monotonically extended declaration groups are admissible.
use super::{Error, Result};
use vrf_data::{BuildId, ModifierLayout};
use vrf_records::PacketSchema;

pub(in crate::utility::abilities) const GROUP: &str =
    "/Game/Characters/_Core/Comp_AbilityStatisticsReplicator.Comp_AbilityStatisticsReplicator_C";
pub(in crate::utility::abilities) const ROOT: &str = "AbilityCastsThisRound";
pub(super) const LOCATIONS: &str = "EffectLocations_43_87E1E5154C2FB9C8A2D7FABF07AB5AF2";
pub(in crate::utility::abilities) const GLOBAL: &str =
    "/Game/Characters/Global/StringTables/Characters_Global_Strings.Characters_Global_Strings";
pub(in crate::utility::abilities) const REPORT: &str =
    "/Game/UI/InGame/CombatReport/AbilityEffects_Strings.AbilityEffects_Strings";
pub(in crate::utility::abilities) const MATCH: &str =
    "/Game/UI/Screens/OutOfGame/MainMenu/MatchDetails/UI_Match_Strings.UI_Match_Strings";

pub(in crate::utility::abilities) fn legacy(branch: &str) -> bool {
    BuildId::for_branch(branch).is_some_and(|b| b.modifiers() == ModifierLayout::Components)
        && !branch.ends_with("-12.03")
}

pub(super) fn signature(handle: u32, old: bool) -> Option<(&'static str, u32)> {
    let field = match handle {
        2 => (ROOT, 576_266_545),
        3 => ("Player_11_0963330440D68BDF1A8E34B035420342", 1_654_862_958),
        4 => ("Slot_12_22D571914FAFD5F0EBD400B7E2F28B36", 4_228_208_913),
        5 => ("Round_22_905E6CC0448D2C6270A94C9690101E49", 2_136_933_654),
        6 => (
            "RoundPhase_25_84478C0047988409FEEC9E95C15DFB02",
            2_267_879_547,
        ),
        7 => ("CastTime_4_5AE288704801A9B74D6D159DFC2BD147", 3_411_988_874),
        8 => (
            "CastLocation_21_61F4B6BC47A10FE8CD34D29141FC9B88",
            2_086_392_256,
        ),
        9 => (LOCATIONS, 4_177_120_669),
        10 => (LOCATIONS, 157_437_919),
        12 => (
            "DestroyedCount_36_5936AB33418F8A2AB3A52DBF4492CF7F",
            3_570_241_064,
        ),
        13 => ("Effects_16_261D1D464B8B155AEE02A58E843AACB8", 4_212_215_710),
        14 => (
            "Statistic_2_0868666A4F6501815AB301BB615B2B5C",
            if old { 2_902_927_578 } else { 1_046_360_960 },
        ),
        15 => (
            "LocalizedStat_14_C3A26F5E46CDAD94571AE6B0EDEA058B",
            1_501_442_154,
        ),
        16 => ("Value_7_E46F38AE4D245059AF7BB09E301C3C65", 1_381_242_086),
        17 => ("Time_8_6CD58DD7441CBD0407DD1F89FDD05167", 3_277_153_980),
        18 => (
            "AffectedTargetsArray_29_CA57B47B4F4CB9D69F7E61865EB48BD4",
            1_657_992_962,
        ),
        19 => (
            "AffectedPlayer_2_BAF988E34EAAE6B7A1D4758455186559",
            1_155_505_403,
        ),
        20 => ("Value_5_203891704B7EF064EDB5528BFECC4807", 1_449_763_166),
        _ => return None,
    };
    Some(field)
}

/// The set of declared member handles at the last array update.
#[derive(Default)]
pub(in crate::utility::abilities) struct Stage(u32);
const BASIC: u32 = 0x11fc;
const VECTORS: u32 = 0x17fc;
const EFFECTS: u32 = 0x3f7fc;
const COMPLETE: u32 = 0x1ff7fc;
impl Stage {
    pub(super) fn advance(&mut self, schema: PacketSchema<'_>, old: bool) -> Result<()> {
        let group = schema
            .group(GROUP)
            .filter(|g| g.len() == 25)
            .ok_or(Error::Declaration)?;
        let mut mask = 0;
        for (i, slot) in group.fields.iter().enumerate() {
            let Some(item) = slot else { continue };
            if item.handle != i as u32
                || signature(i as u32, old) != Some((item.name.as_str(), item.compatible_checksum))
            {
                return Err(Error::Declaration);
            }
            mask |= 1 << i;
        }
        if mask & self.0 != self.0 || !matches!(mask, BASIC | VECTORS | EFFECTS | COMPLETE) {
            return Err(Error::Declaration);
        }
        self.0 = mask;
        Ok(())
    }
    pub(in crate::utility::abilities) fn finish(
        &self,
        branch: &str,
        checkpoint: bool,
    ) -> Result<()> {
        if matches!(self.0, 0 | COMPLETE)
            || (branch.ends_with("-13.01") && matches!(self.0, VECTORS | EFFECTS))
            || (checkpoint && branch.ends_with("-13.02") && self.0 == VECTORS)
        {
            Ok(())
        } else {
            Err(Error::Declaration)
        }
    }
}
