#![forbid(unsafe_code)]

//! Measured property signatures and sparse window reconstruction.
use super::*;
use crate::counters::declared;
use std::collections::BTreeSet;
use vrf_base::Cursor;
use vrf_decode::{ArrayDecodeStats, FVector, StructArrayDecoder};
use vrf_records::PacketSchema;

const WAVE: &str =
    "/Game/Characters/Mage/S0/Ability_X/GameObject_Mage_X_TidalWave.GameObject_Mage_X_TidalWave_C";
pub(super) const CHUNK: &str = "/Game/Characters/Mage/S0/Ability_X/GameObject_Mage_X_TidalWave_Chunk.GameObject_Mage_X_TidalWave_Chunk_C";
const REWIND: &str =
    "/Game/Characters/Terra/S0/Ability_E/Ability_Terra_E_RewindTime.Ability_Terra_E_RewindTime_C";
const MISSILE: &str = "/Game/Characters/Cashew/S0/Ability_E/AIPawn_Cashew_E_SeekingTargetMissile.AIPawn_Cashew_E_SeekingTargetMissile_C";

pub(super) struct Patch {
    size: usize,
    window: Window,
}

impl Path {
    pub(super) fn class(path: &str) -> Option<Self> {
        match path {
            WAVE => Some(Self::AliveChunks),
            REWIND => Some(Self::Rewind),
            MISSILE => Some(Self::Missile),
            _ => None,
        }
    }
    fn supports(self, version: &str) -> bool {
        match self {
            Self::AliveChunks => mage(version),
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
    fn declaration(self, version: &str) -> (u32, &'static str, u32, u32) {
        match self {
            Self::AliveChunks => (15, "AliveChunks", 2_654_240_405, 2_056_926_411),
            Self::Rewind => (
                match version {
                    "11.09" => 64,
                    "12.09" => 62,
                    _ => 63,
                },
                "RewindPath",
                2_339_181_609,
                4_092_020_915,
            ),
            Self::Missile => (62, "CurrentPathPoints", 1_988_749_543, 2_806_934_028),
        }
    }
    fn edits(
        self,
        decoder: &mut StructArrayDecoder,
        row: &FieldRecord,
        at: Position,
        member: u32,
    ) -> Option<(usize, Vec<Sample>)> {
        if !row.value.is_none() {
            return None;
        }
        let raw = row.raw_bits.as_deref()?;
        let mut reader = Cursor::with_bit_len(raw, u64::from(row.bit_count)).ok()?;
        let size = reader.read_minimal_int_packed().ok()??;
        if size > vrf_decode::MAX_ELEMENTS {
            return None;
        }
        let mut stats = ArrayDecodeStats::default();
        let leaves = decoder.decode_checked(raw, row.bit_count, None, &[], &mut stats, |m| {
            m.depth == 0
                && !m.is_array
                && m.handle == member
                && (self == Self::AliveChunks || m.bit_count == 192)
        })?;
        if stats.elements_decoded != leaves.len() as u64 {
            return None;
        }
        let mut edits = Vec::with_capacity(leaves.len());
        for leaf in leaves {
            let index = leaf
                .path
                .strip_prefix('[')?
                .split_once(']')?
                .0
                .parse()
                .ok()?;
            let bits = leaf.bit_count;
            let raw = leaf.raw_bits.as_slice();
            let value = match self {
                Self::AliveChunks => {
                    let reference = vrf_decode::replicated::net_guid(raw, bits).ok()?;
                    if reference % 2 != 0 {
                        return None;
                    }
                    Value::Chunk {
                        reference,
                        target: None,
                    }
                }
                _ => Value::Location(FVector::from_finite_doubles(raw, bits)?.to_array()),
            };
            edits.push(Sample { index, at, value });
        }
        Some((size as usize, edits))
    }
    fn capture(
        self,
        decoder: &mut StructArrayDecoder,
        actors: &Actors,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        at: Position,
        version: &str,
    ) -> Result<Patch, Issue> {
        if !self.supports(version) || actors.class_at(row) != Some(&row.group_path) {
            return Err(Issue::Route);
        }
        let (handle, label, crc, member) = self.declaration(version);
        if !declared(schema, row, handle, label, crc)
            || schema.field(&row.group_path, handle + 1) != Some((label, member))
        {
            return Err(Issue::Declaration);
        }
        let lifetime =
            Lifetime::read(actors, row.actor_net_guid, row.channel_index).ok_or(Issue::Lifetime)?;
        let (size, edits) = self
            .edits(decoder, row, at, handle + 1)
            .ok_or(Issue::Window)?;
        Ok(Patch {
            size,
            window: Window {
                lifetime,
                at,
                path: self,
                edits,
                slots: Vec::new(),
            },
        })
    }
}
impl Builder {
    pub(super) fn capture_paths(
        &mut self,
        actors: &Actors,
        batch: ReplayRecords<'_>,
        base: u64,
        version: &str,
    ) {
        for (i, row) in batch.fields.iter().enumerate() {
            if row.object_net_guid.is_some() {
                continue;
            }
            let name = row.field_name.as_deref();
            let path = Path::class(&row.group_path).or_else(|| match name {
                Some("AliveChunks" | "CurrentPathPoints" | "RewindPath") => {
                    Path::class(actors.class_at(row)?)
                }
                _ => None,
            });
            let Some(path) = path else { continue };
            let (handle, expected, _, _) = path.declaration(version);
            if row.handle != handle && name != Some(expected) {
                continue;
            }
            let at = Position::new(row, base + i as u64);
            let patch = path.capture(&mut self.decoder, actors, batch.schema, row, at, version);
            self.patches
                .push(patch.map_err(|issue| reject(at, 1, issue)));
        }
    }
}
impl Patch {
    fn apply(mut self, prior: Option<&Window>, actors: &Table<'_>) -> Result<Window, Issue> {
        let w = &mut self.window;
        w.lifetime = actors
            .live(w.lifetime.actor, w.at, &w.lifetime.path)
            .ok_or(Issue::Lifetime)?;
        if let Some(prev) = prior {
            if !prev.at.precedes(w.at) || prev.path != w.path || prev.lifetime != w.lifetime {
                return Err(Issue::Clock);
            }
            w.slots.extend(prev.slots.iter().take(self.size).cloned());
        }
        w.slots.resize(self.size, None);
        for edit in &mut w.edits {
            if let Value::Chunk { reference, target } = &mut edit.value {
                *target = actors.live(*reference, w.at, CHUNK);
            }
            *w.slots.get_mut(edit.index as usize).ok_or(Issue::Window)? = Some(edit.clone());
        }
        let mut ids = BTreeSet::new();
        for sample in w.slots.iter().flatten() {
            if let Value::Chunk { reference, .. } = sample.value {
                if reference != 0 && !ids.insert(reference) {
                    return Err(Issue::Window);
                }
            }
        }
        Ok(self.window)
    }
}
impl History {
    pub(super) fn windows(&mut self, edits: Vec<Result<Patch, Refusal>>, actors: &Table<'_>) {
        let mut recent = BTreeMap::<u32, usize>::new();
        for edit in edits {
            let patch = match edit {
                Ok(v) => v,
                Err(r) => {
                    recent.remove(&r.first.source.actor_net_guid);
                    self.rejected.push(r);
                    continue;
                }
            };
            let at = patch.window.at;
            let id = at.source.actor_net_guid;
            let prior = recent.remove(&id).map(|i| &self.windows[i]);
            match patch.apply(prior, actors) {
                Ok(window) => {
                    recent.insert(id, self.windows.len());
                    self.windows.push(window);
                }
                Err(issue) => self.rejected.push(reject(at, 1, issue)),
            }
        }
    }
}
