//! An update is atomic. A rejected window drops the inherited snapshot,
//! and a shorter window retires every slot outside its new capacity.
use super::*;
use crate::{PacketSchema, gameplay::counters::declared};
use std::collections::BTreeSet;
use vrf_bitio::BitReader;
use vrf_decode::{ArrayDecodeStats, StructArrayDecoder};

const WAVE: &str =
    "/Game/Characters/Mage/S0/Ability_X/GameObject_Mage_X_TidalWave.GameObject_Mage_X_TidalWave_C";
pub(super) const CHUNK: &str = "/Game/Characters/Mage/S0/Ability_X/GameObject_Mage_X_TidalWave_Chunk.GameObject_Mage_X_TidalWave_Chunk_C";
const REWIND: &str =
    "/Game/Characters/Terra/S0/Ability_E/Ability_Terra_E_RewindTime.Ability_Terra_E_RewindTime_C";
const MISSILE: &str = "/Game/Characters/Cashew/S0/Ability_E/AIPawn_Cashew_E_SeekingTargetMissile.AIPawn_Cashew_E_SeekingTargetMissile_C";

impl Path {
    pub(super) fn class(path: &str) -> Option<Self> {
        match path {
            WAVE => Some(Self::AliveChunks),
            REWIND => Some(Self::Rewind),
            MISSILE => Some(Self::Missile),
            _ => None,
        }
    }
    pub(super) fn slot(self, version: &str) -> u32 {
        match self {
            Self::AliveChunks => 15,
            Self::Missile => 62,
            Self::Rewind => match version {
                "11.09" => 64,
                "12.09" => 62,
                _ => 63,
            },
        }
    }

    fn supports(self, version: &str) -> bool {
        match self {
            Self::AliveChunks => matches!(
                version,
                "12.00" | "13.01" | "13.02" | "13.04" | "13.05" | "13.10" | "13.11" | "china-13.11"
            ),
            Self::Missile => matches!(
                version,
                "12.05" | "12.08" | "13.01" | "13.02" | "13.04" | "13.05" | "13.10" | "13.11"
            ),
            Self::Rewind => matches!(
                version,
                "11.07"
                    | "11.09"
                    | "12.01"
                    | "12.02"
                    | "12.04"
                    | "12.09"
                    | "13.01"
                    | "13.02"
                    | "13.04"
                    | "13.05"
                    | "13.06"
                    | "13.10"
                    | "13.11"
                    | "china-13.11"
            ),
        }
    }

    fn declaration(self) -> (&'static str, u32, u32) {
        match self {
            Self::AliveChunks => ("AliveChunks", 2654240405, 2056926411),
            Self::Rewind => ("RewindPath", 2339181609, 4092020915),
            Self::Missile => ("CurrentPathPoints", 1988749543, 2806934028),
        }
    }

    pub(super) fn read(
        self,
        arrays: &mut StructArrayDecoder,
        f: &FieldRecord,
        at: Position,
        child: u32,
    ) -> Option<(usize, Vec<Sample>)> {
        if !f.value.is_none() {
            return None;
        }
        let raw = f.raw_bits.as_deref()?;
        let capacity = BitReader::with_bit_len(raw, u64::from(f.bit_count))
            .ok()?
            .read_minimal_int_packed()
            .ok()??;
        if capacity > vrf_decode::MAX_ELEMENTS {
            return None;
        }
        let mut stats = ArrayDecodeStats::default();
        let fields = arrays.decode_checked(raw, f.bit_count, None, &[], &mut stats, |m| {
            m.depth == 0
                && !m.is_array
                && m.handle == child
                && (self == Self::AliveChunks || m.bit_count == 192)
        })?;
        if stats.elements_decoded != fields.len() as u64 {
            return None;
        }
        let mut edits = Vec::with_capacity(fields.len());
        for leaf in fields {
            let index = leaf
                .path
                .strip_prefix('[')?
                .split_once(']')?
                .0
                .parse()
                .ok()?;
            let value = if self == Self::AliveChunks {
                let reference =
                    vrf_decode::replicated::net_guid(&leaf.raw_bits, leaf.bit_count).ok()?;
                if reference & 1 != 0 {
                    return None;
                }
                Value::Chunk {
                    reference,
                    target: None,
                }
            } else {
                Value::Location(
                    vrf_decode::FVector::from_finite_doubles(&leaf.raw_bits, leaf.bit_count)?
                        .to_array(),
                )
            };
            edits.push(Sample { index, at, value });
        }
        Some((capacity as usize, edits))
    }

    fn decode(
        self,
        arrays: &mut StructArrayDecoder,
        actors: &Actors,
        s: PacketSchema<'_>,
        f: &FieldRecord,
        at: Position,
        version: &str,
    ) -> Result<Window, Issue> {
        let (name, parent, child) = self.declaration();
        let h = self.slot(version);
        if !self.supports(version) || actors.class_at(f) != Some(f.group_path.as_ref()) {
            return Err(Issue::Route);
        }
        if !declared(s, f, h, name, parent) || s.field(&f.group_path, h + 1) != Some((name, child))
        {
            return Err(Issue::Declaration);
        }
        let lifetime =
            Lifetime::read(actors, f.actor_net_guid, f.channel_index).ok_or(Issue::Lifetime)?;
        let (size, edits) = self.read(arrays, f, at, h + 1).ok_or(Issue::Window)?;
        Ok(Window {
            lifetime,
            at,
            path: self,
            edits,
            slots: vec![None; size],
        })
    }
}

impl Builder {
    pub(super) fn patches(
        &mut self,
        actors: &Actors,
        batch: ReplayRecords<'_>,
        first: u64,
        version: &str,
    ) {
        for (i, f) in batch.fields.iter().enumerate() {
            if f.object_net_guid.is_some() {
                continue;
            }
            let Some(kind) = Path::class(&f.group_path).or_else(|| {
                // A broken label must break continuity for this actor too.
                matches!(
                    f.field_name.as_deref(),
                    Some("AliveChunks" | "CurrentPathPoints" | "RewindPath")
                )
                .then(|| actors.class_at(f).and_then(Path::class))
                .flatten()
            }) else {
                continue;
            };
            if f.handle != kind.slot(version)
                && f.field_name.as_deref() != Some(kind.declaration().0)
            {
                continue;
            }
            let at = Position::new(f, first + i as u64);
            let update = kind
                .decode(&mut self.arrays, actors, batch.schema, f, at, version)
                .map_err(|issue| reject(at, 1, issue));
            self.patches.push(update);
        }
    }
}

impl Window {
    pub(super) fn apply(
        &mut self,
        prior: Option<&Self>,
        actors: &Actors,
        channels: &BTreeMap<u32, u32>,
    ) -> Result<(), Issue> {
        if let Some(prev) = prior {
            if !prev.at.precedes(self.at)
                || prev.lifetime != self.lifetime
                || prev.path != self.path
            {
                return Err(Issue::Clock);
            }
            for (slot, last) in self.slots.iter_mut().zip(&prev.slots) {
                slot.clone_from(last);
            }
        }
        for sample in &mut self.edits {
            if let Value::Chunk { reference, target } = &mut sample.value {
                *target = live(actors, channels, *reference, self.at, CHUNK);
            }
            let slot = self
                .slots
                .get_mut(sample.index as usize)
                .ok_or(Issue::Window)?;
            *slot = Some(sample.clone());
        }
        let mut seen = BTreeSet::new();
        for s in self.slots.iter().flatten() {
            if let Value::Chunk { reference, .. } = s.value {
                if reference != 0 && !seen.insert(reference) {
                    return Err(Issue::Window);
                }
            }
        }
        Ok(())
    }
}

impl History {
    pub(super) fn fold_paths(
        &mut self,
        patches: Vec<Result<Window, Refusal>>,
        actors: &Actors,
        channels: &BTreeMap<u32, u32>,
    ) {
        let mut latest = BTreeMap::<u32, usize>::new();
        for entry in patches {
            let mut window = match entry {
                Ok(w) => w,
                Err(e) => {
                    latest.remove(&e.first.source.actor_net_guid);
                    self.rejected.push(e);
                    continue;
                }
            };
            let id = window.lifetime.actor;
            let prev = latest.remove(&id).map(|i| &self.windows[i]);
            let Some(lifetime) = live(actors, channels, id, window.at, &window.lifetime.path)
            else {
                self.rejected.push(reject(window.at, 1, Issue::Lifetime));
                continue;
            };
            window.lifetime = lifetime;
            if let Err(issue) = window.apply(prev, actors, channels) {
                self.rejected.push(reject(window.at, 1, issue));
                continue;
            }
            latest.insert(id, self.windows.len());
            self.windows.push(window);
        }
    }
}
