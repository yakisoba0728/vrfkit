#![forbid(unsafe_code)]

//! RPC child rows use the function handle. Parameter and member handles
//! select a grammar, and are never substituted for the parent function.

use super::{
    Decoder,
    arrays::{preflight, scalar, vector},
    rpc::Invocation,
};
use smallvec::SmallVec;
use vrf_data::{Catalog, DeclarationKey, DeclarationKind, arrays::ArrayRoute};
use vrf_decode::{
    ArrayDecodeStats, ArrayFieldSchema, DecodedValue, FieldType, FlattenedField, life_change_schema,
};
use vrf_records::{FieldValue, NetFieldExport, NetFieldExportGroup as Group};

const CLICK: &str =
    "/Script/ShooterGame.MapTargetingStateComponent:MulticastRespondToValidMapClick";
const PATH: &str = "/Script/ShooterGame.PrecalculatedProjectileMovementComponent_ClassNetCache";
const BOMB: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C_ClassNetCache";
const SWIFT: &str = concat!(
    "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/",
    "Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C_ClassNetCache"
);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Children {
    Life(u32),
    MapClick,
    Path,
    Alarm,
}

impl Children {
    pub fn select(
        catalog: Catalog,
        group: &str,
        function: &str,
        d: &NetFieldExport,
    ) -> Option<Self> {
        let recent = catalog.build.version() >= "13.10";
        let parent = match (function, d.name.as_str()) {
            ("MulticastReceivePlayerTemporaryDeathEvent_Point", "LifeChangeEvents") if recent => 12,
            ("MulticastNotifyDamage_Base" | "MulticastNotifyDamage_Point", "LifeChangeEvents") => {
                if recent {
                    10
                } else {
                    9
                }
            }
            ("MulticastSectionLifeChange", "LifeChangeEvents") => 0,
            ("MulticastNotifyHeal" | "MulticastNotifyOverhealDecay", "LifeChangeBySection") => 1,
            ("MulticastRespondToValidMapClick", "WorldLocation")
                if group == CLICK && d.handle == 0 && d.compatible_checksum == 2_052_180_909 =>
            {
                return Some(Self::MapClick);
            }
            _ if d.handle == 0 => {
                let key = DeclarationKey::new(
                    group,
                    &d.name,
                    d.handle,
                    d.compatible_checksum,
                    DeclarationKind::Parameter,
                )?;
                return match (catalog.expansion(key)?, function) {
                    (ArrayRoute::NetworkedProjectilePath, "MulticastSetPath") => Some(Self::Path),
                    (ArrayRoute::SpottedCharactersOnDeath, "SoundTheAlarm") => Some(Self::Alarm),
                    _ => None,
                };
            }
            _ => return None,
        };
        Some(Self::Life(parent))
    }

    fn exact(self, block: &str, group: &Group) -> Option<&'static [Member]> {
        match self {
            Self::Path if block == PATH => Some(&[
                Member("ElapsedSeconds", FieldType::Float),
                Member("Location", FieldType::VectorDouble),
                Member("Velocity", FieldType::VectorDouble),
            ]),
            Self::Alarm if matches!(block, BOMB | SWIFT) => {
                let character = group.get_field(1)?;
                let location = group.get_field(2)?;
                (character.name.starts_with("SpottedCharacter_")
                    && character.compatible_checksum == 2_283_422_916
                    && location.name.starts_with("CharacterPosition_")
                    && location.compatible_checksum == 18_986_202)
                    .then_some(&[
                        Member("SpottedCharacter", FieldType::ObjectNetGuid),
                        Member("CharacterPosition", FieldType::VectorDouble),
                    ])
            }
            Self::MapClick => {
                let point = group.get_field(1)?;
                (point.name == "WorldLocation" && point.compatible_checksum == 3_965_480_401)
                    .then_some(&[Member("WorldLocation", FieldType::VectorDouble)])
            }
            _ => None,
        }
    }
}

fn life_schema(group: &Group, slot: u32, expected: u32) -> Option<&'static ArrayFieldSchema> {
    if expected != slot {
        return None;
    }
    let checksums = match group.path.as_str() {
        "/Script/ShooterGame.DamageableComponent:MulticastNotifyDamage_Base" => {
            [771135212, 1477578271, 1537455328, 4098809706, 3883502598]
        }
        "/Script/ShooterGame.DamageableComponent:MulticastNotifyDamage_Point" => {
            [314962236, 1435614478, 3234979, 3709621854, 3155865075]
        }
        "/Script/ShooterGame.DamageableComponent:MulticastSectionLifeChange" => {
            [785272984, 1916404200, 2548634715, 1295195562, 68895389]
        }
        "/Script/ShooterGame.DamageableComponent:MulticastNotifyHeal"
        | "/Script/ShooterGame.DamageableComponent:MulticastNotifyOverhealDecay" => {
            [163390906, 432306714, 1180204994, 3211876783, 2136162893]
        }
        "/Script/ShooterGame.ShooterGameState:MulticastReceivePlayerTemporaryDeathEvent_Point"
        | "/Script/ShooterGame.LifeStateEventsComponent:MulticastReceivePlayerDownedEvent_Point" => {
            [1586954979, 2985638132, 2384793873, 1890135745, 592661714]
        }
        "/Script/ShooterGame.ShooterGameState:MulticastReceivePlayerTemporaryDeathEvent_Base"
        | "/Script/ShooterGame.LifeStateEventsComponent:MulticastReceivePlayerDownedEvent_Base" => {
            [3810534704, 3104845624, 3993067715, 3252486140, 3294617829]
        }
        _ => return None,
    };
    let schema = life_change_schema(expected)?;
    if group.get_field(slot)?.compatible_checksum != checksums[0] || schema.leaves.len() != 4 {
        return None;
    }
    for (&(handle, name), crc) in schema.leaves.iter().zip(&checksums[1..]) {
        let field = group.get_field(handle)?;
        if field.name != name || field.compatible_checksum != *crc {
            return None;
        }
    }
    Some(schema)
}

struct Member(&'static str, FieldType);

impl Member {
    fn value(&self, f: &FlattenedField, rows: bool) -> Option<FieldValue> {
        if f.path.rsplit_once('.')?.1 != self.0 {
            return None;
        }
        match (self.1, f.bit_count) {
            (FieldType::VectorDouble, 192) => vector(f, rows),
            (FieldType::Float, 32) => {
                match vrf_decode::decode_field(self.1, &f.raw_bits, f.bit_count).ok()? {
                    DecodedValue::F64(v) if v.is_finite() => Some(FieldValue::F64(v)),
                    _ => None,
                }
            }
            (FieldType::ObjectNetGuid, 8 | 16 | 24) => {
                vrf_decode::replicated::net_guid(&f.raw_bits, f.bit_count)
                    .ok()
                    .map(|n| FieldValue::I64(n.into()))
            }
            _ => None,
        }
    }
}

impl Decoder<'_> {
    pub(super) fn argument_rows(
        &mut self,
        call: &Invocation<'_>,
        slot: u32,
        family: Children,
        prefix: &str,
        raw: &[u8],
        bits: u32,
    ) {
        let Some(group) = call.declaration else {
            return;
        };
        if let Children::Life(expected) = family {
            let Some(schema) = life_schema(group, slot, expected) else {
                self.stats.array_leaf_refusals += 1;
                self.stats.array_leaf_decode_errors += 1;
                return;
            };
            self.life_rows(schema, call.handle, prefix, raw, bits);
            return;
        }
        let Some(members) = family.exact(&self.binding.path, group) else {
            return;
        };
        if family != Children::MapClick && !preflight(raw, bits, &[1, 2, 3][..members.len()]) {
            self.stats.array.errors += 1;
            return;
        }
        let count = self.exact_rows(members, call.handle, prefix, raw, bits);
        match family {
            Children::MapClick => self.stats.targeting_world_locations_decoded += count,
            Children::Alarm => self.stats.route_children_spotted_characters += count,
            Children::Path => self.stats.route_children_projectile_path += count,
            Children::Life(_) => unreachable!(),
        }
    }

    fn life_rows(
        &mut self,
        schema: &ArrayFieldSchema,
        handle: u32,
        prefix: &str,
        raw: &[u8],
        bits: u32,
    ) {
        self.array_walk(|this, scratch| {
            let mut stats = ArrayDecodeStats::default();
            let fields =
                scratch
                    .outer
                    .decode_checked(raw, bits, Some(schema), &[], &mut stats, |m| {
                        this.stats.array_leaf_refusals += u64::from(m.schema_name.is_none());
                        m.schema_name.is_some()
                    });
            let Some(fields) = this.stats.accept_array(&stats, fields) else {
                return;
            };
            for f in fields {
                let ty = match schema.name(f.handle) {
                    Some("ChangedComponent") => FieldType::ObjectNetGuid,
                    Some("LifeResult" | "DeltaLife") => FieldType::Float,
                    Some("bAliveAfterChange") => FieldType::Bool,
                    _ => continue,
                };
                let value = scalar(
                    ty,
                    f,
                    &mut this.stats.array_leaf_decode_errors,
                    this.mode.rows(),
                );
                this.child(handle, &[prefix, &f.path], f, value);
            }
        });
    }

    fn exact_rows(
        &mut self,
        members: &[Member],
        handle: u32,
        prefix: &str,
        raw: &[u8],
        bits: u32,
    ) -> u64 {
        let mut labels = [None; 4];
        for (label, m) in labels[1..].iter_mut().zip(members) {
            *label = Some(m.0);
        }
        self.array_walk(|this, scratch| {
            let mut stats = ArrayDecodeStats::default();
            let fields = scratch
                .outer
                .decode_checked(raw, bits, None, &labels, &mut stats, |_| true);
            let Some(fields) = this.stats.accept_array(&stats, fields) else {
                return 0;
            };
            let retain = this.mode.rows();
            let mut values = SmallVec::<[FieldValue; 8]>::new();
            let complete = stats.fields_emitted == fields.len() as u64
                && stats.fields_emitted
                    == stats.elements_decoded.saturating_mul(members.len() as u64)
                && fields.iter().all(|f| {
                    let member = members.get(f.handle.wrapping_sub(1) as usize);
                    let Some(value) = member.and_then(|m| m.value(f, retain)) else {
                        return false;
                    };
                    if retain {
                        values.push(value);
                    }
                    true
                });
            if !complete {
                this.stats.array_leaf_decode_errors += 1;
                return 0;
            }
            if retain {
                for (f, value) in fields.iter().zip(values) {
                    this.child(handle, &[prefix, &f.path], f, value);
                }
            } else {
                this.stats.fields_emitted += stats.fields_emitted;
            }
            stats.fields_emitted
        })
    }
}
