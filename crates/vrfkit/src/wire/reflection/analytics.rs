//! Optional numeric views for the fifteen ranked analytics fields.
//!
//! These are empirical descriptions of measured wire codes. They do not
//! claim native enumerator spellings. A missing label leaves the exact
//! number available. Omitted members produce no sample. Read one stream
//! at a time, including its own declarations, and keep snapshots separate.
//!
//! Compare the final [Metric::CompletionState] with independent round
//! evidence using [CompletionCounts::observe]. For [Metric::RequestState],
//! only [RequestCounts::observe] on an original call can supply a label.
//! [Metric::AssistType] concerns the report interaction only. The separate
//! damage RPC has its own checked tags in [crate::wire::health].
//! [Metric::CommActionEnum] labels describe adjacent ping effects in a
//! measured build. They carry no information about speech.
//! [Decoder::controller_status] needs the independent owner-view join
//! for a single assignment. Status alone cannot establish inactivity.
//! Equip sources describe an item owner write or the previous item's
//! relinquish input. Speed labels compare paired, uninterrupted gun
//! readying intervals in that build. No duration or player intent is inferred.
//! The reward word labels identify components of a measured reward edit.
//! A component can be cumulative. It is never a computed balance delta.

mod joints;
pub use joints::{
    CompletionCounts, CompletionEvidence, CompletionJoint, ControllerEvidence, RequestCounts,
    RequestMethod, RequestState, WinnerWrites,
};

use super::{
    Coverage, Decoder, Delta, Edit, Error, Field, MemberValue, Name, Scope, Value, properties,
    table,
};
use crate::{FieldRecord, PacketSchema};
use smallvec::SmallVec;
use std::sync::LazyLock;
use vrf_decode::replicated::value;
use vrf_schema::FxHashMap;

pub(super) static DIRECT: LazyLock<table::Index> =
    LazyLock::new(|| table::Index::parse(include_str!("analytics.tsv")));

struct Label {
    name: &'static str,
    coverage: Coverage,
}

static LABELS: LazyLock<FxHashMap<(u32, u32), Label>> = LazyLock::new(|| {
    let mut labels = FxHashMap::default();
    for [crc, raw, name, scope] in table::rows(include_str!("labels.tsv")) {
        let key = (table::number(crc), table::number(raw));
        assert!(
            labels
                .insert(
                    key,
                    Label {
                        name,
                        coverage: Coverage::parse(scope)
                    }
                )
                .is_none()
        );
    }
    labels
});

/// Numeric field identity. Discriminants are the Round 9 ranking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
#[repr(u8)]
pub enum Metric {
    CompletionState = 1,
    AssistType = 2,
    RequestState = 3,
    PurchasableTransactionSource = 4,
    RewardWord = 5,
    RewardSource = 6,
    RewardGrantStrategy = 7,
    CommActionEnum = 8,
    AbilityTuningType = 9,
    GameRuleBoolValue = 10,
    GameFeatureToggleValue = 11,
    EquipSource = 12,
    ConnectionStatus = 13,
    ReplicatedMovementMode = 14,
    AuthEquipSpeed = 15,
}

/// An explicit write, in source order. All codes remain unsigned. Reward
/// words retain the little-endian bit pattern without a signedness claim.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Numeric {
    pub metric: Metric,
    pub compatible_checksum: u32,
    pub raw: u32,
    pub label: Option<&'static str>,
    /// Sparse wire indices, outermost first. A reward word adds its own
    /// zero-based static slot after the reward index.
    pub indices: SmallVec<[u32; 3]>,
    /// Relative to the original row, including for nested members.
    pub bit_offset: u32,
    pub bit_count: u32,
    decoder: Decoder,
}

impl Numeric {
    fn measured_label(&self, scope: Scope) -> Option<&'static str> {
        measured(self.decoder, scope, self.compatible_checksum, self.raw)
    }
}

fn measured(decoder: Decoder, scope: Scope, crc: u32, raw: u32) -> Option<&'static str> {
    let label = LABELS.get(&(crc, raw))?;
    label
        .coverage
        .contains(decoder, scope)
        .then_some(label.name)
}

fn scalar(edit: &Edit, crc: u32) -> Option<&Value> {
    edit.members.iter().find_map(|m| match &m.value {
        MemberValue::Scalar(v) if m.field.compatible_checksum == crc => Some(v),
        _ => None,
    })
}

// Key, source, strategy, and words 1, 4, 5. A key can describe several
// grants in one parent window. Match the complete same-edit shape.
type RewardShapes = FxHashMap<&'static str, FxHashMap<[u32; 5], Coverage>>;

static REWARDS: LazyLock<RewardShapes> = LazyLock::new(|| {
    let mut shapes = RewardShapes::default();
    for [name, source, strategy, one, four, five, mask] in
        table::rows(include_str!("reward_shapes.tsv"))
    {
        let key = [source, strategy, one, four, five].map(table::number);
        assert!(
            shapes
                .entry(name)
                .or_default()
                .insert(key, Coverage::parse(mask))
                .is_none()
        );
    }
    shapes
});

fn reward_evidence(edit: &Edit, decoder: Decoder, scope: Scope) -> bool {
    let Some(Value::Name(Name::Inline { text, number: 0 })) = scalar(edit, 1337472711) else {
        return false;
    };
    let (Some(Value::Code(source)), Some(Value::Code(strategy))) =
        (scalar(edit, 1118571008), scalar(edit, 3589631714))
    else {
        return false;
    };
    let Some(shapes) = REWARDS.get(text.as_str()) else {
        return false;
    };
    let mut key = [u32::from(*source), u32::from(*strategy), 0, 0, 0];
    let mut words = 0;
    for m in &edit.members {
        if let MemberValue::Scalar(Value::Word(bytes)) = &m.value {
            words += 1;
            let raw = u32::from_le_bytes(*bytes);
            match m.field.compatible_checksum {
                2586379184 => key[2] = raw,
                2918708098 => key[3] = raw,
                357274855 => key[4] = raw,
                _ if raw != 0 => return false,
                _ => (),
            }
        }
    }
    words == 9
        && shapes
            .get(&key)
            .is_some_and(|mask| mask.contains(decoder, scope))
        && measured(decoder, scope, 3589631714, key[1]).is_some()
        && (key[0] == 0 || measured(decoder, scope, 1118571008, key[0]).is_some())
}

// The label names a populated, declared storage slot. An all-zero tuple
// has no such witness. A class reference may coexist with a true flag.
fn tuning_slot(edit: &Edit, raw: u32) -> Option<&'static str> {
    let (
        Some(Value::Packed(_)),
        Some(Value::Flag(b)),
        Some(Value::I32(i)),
        Some(Value::F32(f)),
        Some(Value::NetGuid(g)),
    ) = (
        scalar(edit, 469025759),
        scalar(edit, 2934329932),
        scalar(edit, 1796445795),
        scalar(edit, 2892091147),
        scalar(edit, 542250176),
    )
    else {
        return None;
    };
    match (raw, *b, *i, f.to_bits(), *g) {
        (0, true, 0, 0, 0) => Some("BoolValue"),
        (1, false, 1.., 0, 0) => Some("IntValue"),
        (2, false, 0, _, 0) if *f > 0.0 => Some("FloatValue"),
        (3, _, 0, 0, 128..=16383) if g & 1 != 0 => Some("ClassValue"),
        _ => None,
    }
}

fn collect(
    decoder: Decoder,
    scope: Scope,
    delta: &Delta,
    owner: Field,
    path: &mut SmallVec<[u32; 3]>,
    out: &mut Vec<Numeric>,
) {
    let parent = owner.compatible_checksum;
    for edit in &delta.edits {
        path.push(edit.index);
        let reward = parent == 976048801 && reward_evidence(edit, decoder, scope);
        for m in &edit.members {
            let crc = m.field.compatible_checksum;
            let (metric, raw) = match (parent, crc, &m.value) {
                (3363157907, 385022507, MemberValue::Array(child))
                | (385022507, 1722537436, MemberValue::Array(child)) => {
                    collect(decoder, scope, child, m.field, path, out);
                    continue;
                }
                (976048801, _, MemberValue::Scalar(Value::Word(bytes))) => {
                    (Metric::RewardWord, u32::from_le_bytes(*bytes))
                }
                (_, _, MemberValue::Scalar(Value::Code(code))) => {
                    let metric = match (parent, crc) {
                        (1722537436, 1378464178) => Metric::AssistType,
                        (976048801, 1118571008) => Metric::RewardSource,
                        (976048801, 3589631714) => Metric::RewardGrantStrategy,
                        (1374206702, 1038463158) => Metric::AbilityTuningType,
                        (2281685007, 3120757323) => Metric::GameRuleBoolValue,
                        (1274837508, 3457469092) => Metric::GameFeatureToggleValue,
                        (1349268968, 2394924769) => Metric::ConnectionStatus,
                        _ => continue,
                    };
                    (metric, u32::from(*code))
                }
                _ => continue,
            };
            let mut sample = Numeric {
                metric,
                compatible_checksum: crc,
                raw,
                label: None,
                indices: path.clone(),
                bit_offset: m.bit_offset,
                bit_count: m.bit_count,
                decoder,
            };
            sample.label = match metric {
                Metric::AssistType => sample.measured_label(scope),
                Metric::RewardSource | Metric::RewardGrantStrategy if reward => {
                    sample.measured_label(scope)
                }
                Metric::AbilityTuningType => tuning_slot(edit, raw),
                Metric::RewardWord => {
                    // The checked member table pins relative handles +1..+9.
                    sample.indices.push(m.field.handle - owner.handle - 1);
                    match (reward && raw != 0, crc) {
                        (true, 2586379184) => Some("credit_component"),
                        (true, 357274855) => Some("point_component"),
                        _ => None,
                    }
                }
                _ => None,
            };
            out.push(sample);
        }
        path.pop();
    }
}

impl Decoder {
    /// Check the live receiver, argument, slot counts, spelling and full
    /// window. Unknown roots return None. Unseen codes in a measured layout
    /// keep their integer. Consult the ordinary array for companion writes.
    pub fn analytics(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
    ) -> Option<Result<Vec<Numeric>, Error>> {
        let crc = row.compatible_checksum?;
        let metric = match crc {
            1086860633 => Metric::CompletionState,
            2305320373 => Metric::RequestState,
            2048697847 => Metric::PurchasableTransactionSource,
            2753932650 => Metric::CommActionEnum,
            107481604 => Metric::EquipSource,
            2666583754 => Metric::ReplicatedMovementMode,
            3151779304 => Metric::AuthEquipSpeed,
            3363157907 | 976048801 | 1374206702 | 2281685007 | 1274837508 | 1349268968 => {
                return Some(self.array(schema, row, scope)?.map(|update| {
                    let mut found = Vec::new();
                    collect(
                        self,
                        scope,
                        &update.delta,
                        Field {
                            handle: update.binding.field_handle(),
                            compatible_checksum: crc,
                        },
                        &mut SmallVec::new(),
                        &mut found,
                    );
                    found
                }));
            }
            _ => return None,
        };
        Some(
            DIRECT
                .resolve(self, schema, row, scope)?
                .and_then(|binding| {
                    let raw = row.raw_bits.as_deref().ok_or(Error::Projection)?;
                    let v = value::decode(raw, row.bit_count, binding.kind().ok_or(Error::Scope)?)?;
                    if !properties::consistent(&row.value, &v) {
                        return Err(Error::Projection);
                    }
                    let Value::Code(code) = v else {
                        return Err(Error::Declaration);
                    };
                    let mut sample = Numeric {
                        metric,
                        compatible_checksum: crc,
                        raw: u32::from(code),
                        indices: SmallVec::new(),
                        bit_offset: 0,
                        bit_count: row.bit_count,
                        label: None,
                        decoder: self,
                    };
                    if matches!(
                        metric,
                        Metric::PurchasableTransactionSource
                            | Metric::CommActionEnum
                            | Metric::EquipSource
                            | Metric::AuthEquipSpeed
                    ) {
                        sample.label = sample.measured_label(scope);
                    }
                    Ok(vec![sample])
                }),
        )
    }
}
