//! ReplayEffect location commands. Every present tagged list is dense.
//! Omission is the only measured representation of an empty list.

use super::{
    EffectSource, Error, Layout, Tagged,
    active::{float, guid, member, pairs, vector},
    wire,
};
use crate::{FRotator, FVector};
use vrf_bitio::BitReader;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Support {
    None,
    PlayOnly,
    Legacy,
    Full,
}

impl Support {
    pub(super) fn new(version: &str) -> Self {
        match version {
            "13.00" => Self::None,
            "12.10" | "12.11" => Self::PlayOnly,
            v if v.starts_with("11.") => Self::Legacy,
            _ => Self::Full,
        }
    }
}

/// A command ID is scoped to its component. All four members participate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct EffectId {
    pub effect_id: i64,
    pub source_id: EffectSource,
    pub local: bool,
    pub transient: bool,
}

/// One complete ReplayPlayContinuousEffectAtLocation call. An empty list
/// means its argument was absent. Tag indices belong to the live replay.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct LocationPlay {
    pub effect_container_net_guid: u32,
    pub id: EffectId,
    pub wait_on_actor_net_guid: u32,
    pub floats: Vec<Tagged<f32>>,
    pub vectors: Vec<Tagged<[f64; 3]>>,
    pub objects: Vec<Tagged<u32>>,
    /// Three doubles transmitted as member 248.
    pub position: FVector,
    /// Compressed short rotator transmitted as member 249.
    pub rotation: FRotator,
    pub alliance_filter: Option<u8>,
    pub start_movement_time: f32,
}

impl LocationPlay {
    /// Transmitted argument handles in wire order.
    pub fn handles(&self) -> impl Iterator<Item = u32> + '_ {
        [0, 1, 2, 3, 4, 5, 6, 10, 14, 26, 27, 28, 29]
            .into_iter()
            .filter(|&h| match h {
                6 => !self.floats.is_empty(),
                10 => !self.vectors.is_empty(),
                14 => !self.objects.is_empty(),
                28 => self.alliance_filter.is_some(),
                _ => true,
            })
    }
}

/// One ReplayStopContinuousEffectAtLocation call. A corresponding
/// play need not be present in the recording.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct LocationStop {
    pub id: EffectId,
    /// The only observed wire value is -1. This is not a replay timestamp.
    pub stop_movement_time: f32,
}

fn list<T>(
    r: &mut BitReader<'_>,
    slot: u32,
    max: u8,
    decode: fn(BitReader<'_>) -> Result<T, Error>,
) -> Result<Vec<Tagged<T>>, Error> {
    if r.clone().read_u8()? == ((slot + 1) << 1) as u8 {
        pairs(member(r, slot)?, (slot, max), false, decode)
    } else {
        Ok(Vec::new())
    }
}

fn rotation(mut r: BitReader<'_>) -> Result<FRotator, Error> {
    let width = r.bits_remaining();
    let [pitch, yaw, roll] = r.read_compressed_rotator(16)?;
    let present = [pitch, yaw, roll]
        .iter()
        .filter(|&&axis| axis != 0.)
        .count() as u64;
    if !r.at_end() || width != 3 + 16 * present {
        return Err(Error::Framing);
    }
    Ok(FRotator { pitch, yaw, roll })
}

fn end(r: &mut BitReader<'_>) -> Result<(), Error> {
    wire::expect_small(r, 0, Error::Framing)?;
    r.at_end().then_some(()).ok_or(Error::Framing)
}

impl Layout {
    /// Location plays occur on all supported builds except 13.00.
    #[must_use]
    pub fn has_location_play(self) -> bool {
        self.location != Support::None
    }

    /// No stops were observed on 12.10, 12.11 or 13.00.
    #[must_use]
    pub fn has_location_stop(self) -> bool {
        matches!(self.location, Support::Legacy | Support::Full)
    }

    /// Check the original bounded RPC, including every nested terminator.
    /// The caller verifies the component, declarations, tags and references.
    pub fn decode_location_play(self, mut r: BitReader<'_>) -> Result<LocationPlay, Error> {
        if !self.has_location_play() || r.read_bit()? {
            return Err(Error::Framing);
        }
        let effect_container_net_guid = guid(member(&mut r, 0)?)?;
        let id = self.command_id(&mut r, 1)?;
        let wait_on_actor_net_guid = guid(member(&mut r, 5)?)?;
        let floats = list(&mut r, 6, 6, float)?;
        let vectors = list(&mut r, 10, 15, vector)?;
        let max_objects = if self.location == Support::Legacy {
            3
        } else {
            4
        };
        let objects = list(&mut r, 14, max_objects, guid)?;
        let [x, y, z] = vector(member(&mut r, 26)?)?;
        let rotation = rotation(member(&mut r, 27)?)?;
        let alliance_filter = if let Some(width) = wire::short_field_width(&mut r, 28) {
            if width != 3 {
                return Err(Error::Framing);
            }
            Some(r.read_bits(3)? as u8)
        } else {
            None
        };
        let start_movement_time = float(member(&mut r, 29)?)?;
        end(&mut r)?;
        let measured_lists = if alliance_filter.is_some() {
            floats.is_empty() || !vectors.is_empty() || !objects.is_empty()
        } else {
            vectors.is_empty() && (!floats.is_empty() || !objects.is_empty())
        };
        if !measured_lists
            || !matches!(alliance_filter, None | Some(1 | 3))
            || !id.transient
            || effect_container_net_guid & 1 == 0
            || wait_on_actor_net_guid & 1 != 0
            || start_movement_time <= 0.
        {
            return Err(Error::LocationProfile);
        }
        Ok(LocationPlay {
            effect_container_net_guid,
            id,
            wait_on_actor_net_guid,
            floats,
            vectors,
            objects,
            position: FVector { x, y, z },
            rotation,
            alliance_filter,
            start_movement_time,
        })
    }

    /// Check a complete location stop. Both transient flag values occur.
    pub fn decode_location_stop(self, mut r: BitReader<'_>) -> Result<LocationStop, Error> {
        if !self.has_location_stop() || r.read_bit()? {
            return Err(Error::Framing);
        }
        let id = self.command_id(&mut r, 0)?;
        let stop_movement_time = float(member(&mut r, 4)?)?;
        end(&mut r)?;
        if stop_movement_time != -1. {
            return Err(Error::LocationProfile);
        }
        Ok(LocationStop {
            id,
            stop_movement_time,
        })
    }
}
