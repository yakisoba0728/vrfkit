//! Numeric metric identities. The labels table describes observations, and
//! several labels need evidence from sibling fields or an entire replay.

use super::Catalog;

/// Stable identifiers for explicit analytics writes.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[repr(u8)]
pub enum Metric {
    CompletionState = 1,
    AssistType,
    RequestState,
    PurchasableTransactionSource,
    RewardWord,
    RewardSource,
    RewardGrantStrategy,
    CommActionEnum,
    AbilityTuningType,
    GameRuleBoolValue,
    GameFeatureToggleValue,
    EquipSource,
    ConnectionStatus,
    ReplicatedMovementMode,
    AuthEquipSpeed,
}

impl Metric {
    pub const fn direct(crc: u32) -> Option<Self> {
        Some(match crc {
            1086860633 => Self::CompletionState,
            2305320373 => Self::RequestState,
            2048697847 => Self::PurchasableTransactionSource,
            2753932650 => Self::CommActionEnum,
            107481604 => Self::EquipSource,
            2666583754 => Self::ReplicatedMovementMode,
            3151779304 => Self::AuthEquipSpeed,
            _ => return None,
        })
    }

    /// Called only after verifying both member and parent against the schema.
    pub const fn member(parent: u32, crc: u32) -> Option<Self> {
        Some(match (parent, crc) {
            (1722537436, 1378464178) => Self::AssistType,
            (976048801, 1118571008) => Self::RewardSource,
            (976048801, 3589631714) => Self::RewardGrantStrategy,
            (
                976048801,
                580216021 | 2586379184 | 2291969118 | 807455547 | 2918708098 | 357274855
                | 134101769 | 3208797292 | 3877719098,
            ) => Self::RewardWord,
            (1374206702, 1038463158) => Self::AbilityTuningType,
            (2281685007, 3120757323) => Self::GameRuleBoolValue,
            (1274837508, 3457469092) => Self::GameFeatureToggleValue,
            (1349268968, 2394924769) => Self::ConnectionStatus,
            _ => return None,
        })
    }

    pub const fn array_root(crc: u32) -> bool {
        matches!(
            crc,
            3363157907 | 976048801 | 1374206702 | 2281685007 | 1274837508 | 1349268968
        )
    }

    pub const fn descends(parent: u32, child: u32) -> bool {
        matches!(
            (parent, child),
            (3363157907, 385022507) | (385022507, 1722537436)
        )
    }
}

impl Catalog {
    /// Only these three directly measured codes can use a label in isolation.
    pub fn direct_label(self, crc: u32, raw: u32) -> Option<&'static str> {
        match Metric::direct(crc)? {
            Metric::PurchasableTransactionSource | Metric::CommActionEnum | Metric::EquipSource => {
                self.label(crc, raw)
            }
            _ => None,
        }
    }

    /// Check a complete reward edit. Only the words at static indices
    /// 1, 4 and 5 may be nonzero. Source zero needs no measured label.
    pub fn reward_supported(self, name: &str, source: u32, strategy: u32, words: [u32; 9]) -> bool {
        let [0, credits, 0, 0, extra, points, 0, 0, 0] = words else {
            return false;
        };
        self.reward_shape(name, [source, strategy, credits, extra, points])
            .is_some()
            && self.label(3589631714, strategy).is_some()
            && (source == 0 || self.label(1118571008, source).is_some())
    }
}
