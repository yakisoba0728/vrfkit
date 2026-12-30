#![forbid(unsafe_code)]

//! A selected but invalid write shadows earlier evidence for its field.
//! This prevents a stale reciprocal identity surviving a malformed update.
use super::{Actors, Builder, RecordProvenance, health, profiles};
use crate::{
    counters::{declared, player},
    identity::SPAWN_CHECKSUM,
};
use vrf_records::{FieldRecord, PacketSchema};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum EvidenceKind {
    PlayerState,
    SpawnedCharacter,
    Owner,
    Instigator,
    TransformTime,
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum EvidenceValue {
    Reference(u32),
    TransformTime(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Evidence {
    pub row_ordinal: u64,
    pub source: RecordProvenance,
    pub kind: EvidenceKind,
    pub value: Option<EvidenceValue>,
}

impl EvidenceKind {
    fn named(name: &str) -> Option<Self> {
        match name {
            "PlayerState" => Some(Self::PlayerState),
            "SpawnedCharacter" => Some(Self::SpawnedCharacter),
            "Owner" => Some(Self::Owner),
            "Instigator" => Some(Self::Instigator),
            "ReplayLastTransformUpdateTimeStamp" => Some(Self::TransformTime),
            _ => None,
        }
    }
    fn at(handle: u32, spawn: u32) -> Option<Self> {
        match handle {
            11 => Some(Self::Owner),
            13 => Some(Self::Instigator),
            14 => Some(Self::PlayerState),
            26 => Some(Self::TransformTime),
            h if h == spawn => Some(Self::SpawnedCharacter),
            _ => None,
        }
    }

    #[inline]
    fn candidates(
        row: &FieldRecord,
        spawn: u32,
        include: impl Fn(&Self) -> bool,
    ) -> Option<(Option<Self>, Option<Self>)> {
        let slot = if row.object_net_guid.is_none() {
            Self::at(row.handle, spawn).filter(&include)
        } else {
            None
        };
        let named = row
            .field_name
            .as_deref()
            .and_then(Self::named)
            .filter(include);
        (slot.is_some() || named.is_some()).then_some((slot, named))
    }

    pub(crate) fn relevant(self, class: &str) -> bool {
        match self {
            Self::PlayerState => class.ends_with("_PC_C"),
            Self::SpawnedCharacter => player(class),
            Self::TransformTime => class.ends_with("_PC_C") || profiles::UTILITY.contains(&class),
            Self::Owner => {
                player(class)
                    || profiles::CHAINS.iter().any(|(agent, chain)| {
                        agent.character_class() == class || chain.contains(&class)
                    })
            }
            Self::Instigator => profiles::CHAINS
                .iter()
                .any(|(_, chain)| chain.contains(&class)),
        }
    }

    fn decode(
        self,
        row: &FieldRecord,
        schema: PacketSchema<'_>,
        spawn: u32,
    ) -> Option<EvidenceValue> {
        let (handle, crc) = match self {
            Self::PlayerState => (14, 3_964_024_390),
            Self::SpawnedCharacter => (spawn, SPAWN_CHECKSUM),
            Self::Owner => (11, 1_022_089_157),
            Self::Instigator => (13, 220_456_479),
            Self::TransformTime => (26, 1_381_193_882),
        };
        if row.object_net_guid.is_some()
            || !declared(schema, row, handle, row.field_name.as_deref()?, crc)
        {
            return None;
        }
        if self == Self::TransformTime {
            return health::field_float(row)
                .ok()
                .map(EvidenceValue::TransformTime);
        }
        let target = health::field_guid(row).ok()?;
        if matches!(self, Self::Owner | Self::Instigator) && target & 1 != 0 {
            return None;
        }
        Some(EvidenceValue::Reference(target))
    }
}

impl Evidence {
    #[inline]
    pub(crate) fn binding(
        actors: &Actors,
        spawn: u32,
        row: &FieldRecord,
        schema: PacketSchema<'_>,
        ordinal: u64,
    ) -> Option<Self> {
        // Scores, ultimates and lives need only reciprocal identity writes.
        // Filter both paths before touching the actor table, including writes
        // with a valid handle but a conflicting name (and vice versa).
        let keys = EvidenceKind::candidates(row, spawn, |kind| {
            matches!(
                kind,
                EvidenceKind::PlayerState | EvidenceKind::SpawnedCharacter
            )
        })?;
        Self::from_keys(
            actors,
            spawn,
            row,
            schema,
            ordinal,
            keys,
            EvidenceKind::relevant,
        )
    }

    pub(crate) fn capture(
        actors: &Actors,
        spawn: u32,
        row: &FieldRecord,
        schema: PacketSchema<'_>,
        row_ordinal: u64,
        select: impl Fn(EvidenceKind, &str) -> bool,
    ) -> Option<Self> {
        let keys = EvidenceKind::candidates(row, spawn, |_| true)?;
        Self::from_keys(actors, spawn, row, schema, row_ordinal, keys, select)
    }

    fn from_keys(
        actors: &Actors,
        spawn: u32,
        row: &FieldRecord,
        schema: PacketSchema<'_>,
        row_ordinal: u64,
        (by_slot, named): (Option<EvidenceKind>, Option<EvidenceKind>),
        select: impl Fn(EvidenceKind, &str) -> bool,
    ) -> Option<Self> {
        let actor = actors.get(row.actor_net_guid)?;
        let class = actor.class.as_ref();
        let kind = by_slot
            .filter(|&k| class == row.group_path.as_ref() && select(k, class))
            .or_else(|| named.filter(|&k| select(k, class)))?;
        let value = if named == Some(kind) && actor.class_at(row) == Some(&row.group_path) {
            kind.decode(row, schema, spawn)
        } else {
            None
        };
        Some(Self {
            row_ordinal,
            source: RecordProvenance::of(row),
            kind,
            value,
        })
    }
}

impl Builder {
    // Secondary ability evidence is confined to ownership. Filtering on
    // both spellings and slots still catches conflicting declarations.
    #[inline]
    pub(crate) fn ownership(
        &self,
        row: &FieldRecord,
        schema: PacketSchema<'_>,
        ordinal: u64,
        select: impl Fn(EvidenceKind, &str) -> bool,
    ) -> Option<Evidence> {
        let keys = EvidenceKind::candidates(row, self.spawn, |kind| {
            matches!(kind, EvidenceKind::Owner | EvidenceKind::Instigator)
        })?;
        Evidence::from_keys(&self.actors, self.spawn, row, schema, ordinal, keys, select)
    }

    pub(crate) fn supporting(
        &self,
        row: &FieldRecord,
        schema: PacketSchema<'_>,
        ordinal: u64,
        select: impl Fn(EvidenceKind, &str) -> bool,
    ) -> Option<Evidence> {
        Evidence::capture(&self.actors, self.spawn, row, schema, ordinal, select)
    }
}
