#![forbid(unsafe_code)]

//! Continuous effect commands, blinds and server snapshots. Branch facts
//! select the measured order of the source and identifier pair.

mod active;
mod blinds;
use crate::{FRotator, FVector, strict};
pub use active::*;
pub use blinds::*;
use vrf_base::{Cursor, Fault};
use vrf_data::{BuildId, EffectLayout, LocationSupport};

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] Fault),
    #[error("invalid continuous-effect framing")]
    Framing,
    #[error("unmeasured continuous-effect value")]
    Value,
    #[error("location effect outside the measured profile")]
    LocationProfile,
}

type Result<T> = std::result::Result<T, Error>;

const SERVER: &str = "DedicatedServerWorldSourceID";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EffectSource {
    IndexedZero,
    DedicatedServerWorld,
}

impl EffectSource {
    pub const fn bit_count(self) -> u32 {
        match self {
            Self::IndexedZero => 9,
            Self::DedicatedServerWorld => 297,
        }
    }
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IndexedZero => "0",
            Self::DedicatedServerWorld => SERVER,
        }
    }
    fn read(self, r: &mut Cursor<'_>) -> Result<()> {
        let valid = match self {
            Self::IndexedZero => r.read_bits(9)? == 1,
            Self::DedicatedServerWorld => {
                if r.read_bit()? || r.read_i32()? != SERVER.len() as i32 + 1 {
                    return Err(Error::Value);
                }
                let mut buffer = [0; SERVER.len()];
                r.copy_bits_to(&mut buffer, 8 * SERVER.len() as u64)?;
                buffer == SERVER.as_bytes() && r.read_u8()? == 0 && r.read_i32()? == 0
            }
        };
        valid.then_some(()).ok_or(Error::Value)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EffectId {
    pub effect_id: i64,
    pub source_id: EffectSource,
    pub local: bool,
    pub transient: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectStop {
    pub effect_id: i64,
    pub source_id: EffectSource,
    pub local: bool,
    pub transient: bool,
    pub stop_effect_type: Option<u8>,
    pub stop_movement_time: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tagged<T> {
    pub tag_index: u32,
    pub value: T,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LocationPlay {
    pub effect_container_net_guid: u32,
    pub id: EffectId,
    pub wait_on_actor_net_guid: u32,
    pub floats: Vec<Tagged<f32>>,
    pub vectors: Vec<Tagged<[f64; 3]>>,
    pub objects: Vec<Tagged<u32>>,
    pub position: FVector,
    pub rotation: FRotator,
    pub alliance_filter: Option<u8>,
    pub start_movement_time: f32,
}

impl LocationPlay {
    pub fn handles(&self) -> impl Iterator<Item = u32> + '_ {
        [0, 1, 2, 3, 4, 5, 6, 10, 14, 26, 27, 28, 29]
            .into_iter()
            .filter(|h| match h {
                6 => !self.floats.is_empty(),
                10 => !self.vectors.is_empty(),
                14 => !self.objects.is_empty(),
                28 => self.alliance_filter.is_some(),
                _ => true,
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocationStop {
    pub id: EffectId,
    pub stop_movement_time: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Layout(EffectLayout);

impl From<BuildId> for Layout {
    fn from(id: BuildId) -> Self {
        Self(id.effects())
    }
}

impl Layout {
    pub fn for_branch(branch: &str) -> Option<Self> {
        BuildId::for_branch(branch).map(Self::from)
    }
    pub fn source_first(self) -> bool {
        self.0.source_first
    }
    pub fn source_id(self) -> EffectSource {
        match self.0.source {
            vrf_data::EffectSource::IndexedZero => EffectSource::IndexedZero,
            vrf_data::EffectSource::DedicatedServerWorld => EffectSource::DedicatedServerWorld,
        }
    }
    pub fn has_location_play(self) -> bool {
        self.0.location != LocationSupport::Absent
    }
    pub fn has_location_stop(self) -> bool {
        matches!(
            self.0.location,
            LocationSupport::Full | LocationSupport::Legacy
        )
    }

    fn command(self, r: &mut Cursor<'_>, base: u32) -> Result<EffectId> {
        let source_id = self.source_id();
        let mut effect_id = 0;
        for offset in 0..=1 {
            if (offset == 0) == self.source_first() {
                fixed(r, base + offset, source_id.bit_count())?;
                source_id.read(r)?;
            } else {
                fixed(r, base + offset, 64)?;
                effect_id = r.read_u64()? as i64;
            }
        }
        fixed(r, base + 2, 1)?;
        let local = r.read_bit()?;
        fixed(r, base + 3, 1)?;
        let transient = r.read_bit()?;
        if local || effect_id <= 0 {
            return Err(Error::Value);
        }
        Ok(EffectId {
            effect_id,
            source_id,
            local,
            transient,
        })
    }

    pub fn decode_stop(self, mut r: Cursor<'_>) -> Result<EffectStop> {
        if r.read_bit()? {
            return Err(Error::Framing);
        }
        let EffectId {
            effect_id,
            source_id,
            local,
            transient,
        } = self.command(&mut r, 0)?;
        let stop_effect_type = match strict::short(&mut r, 5) {
            None => None,
            Some(2) if self.0.stop_type && r.read_bits(2)? == 1 => Some(1),
            _ => return Err(Error::Value),
        };
        let stop_movement_time = if stop_effect_type.is_some() || r.remaining() != 8 {
            fixed(&mut r, 6, 32)?;
            let v = r.read_f32()?;
            if !v.is_finite() || (v < 0. && v != -1.) {
                return Err(Error::Value);
            }
            Some(v)
        } else {
            None
        };
        close(&mut r)?;
        Ok(EffectStop {
            effect_id,
            source_id,
            local,
            transient,
            stop_effect_type,
            stop_movement_time,
        })
    }

    pub fn decode_location_stop(self, mut r: Cursor<'_>) -> Result<LocationStop> {
        if !self.has_location_stop() || r.read_bit()? {
            return Err(Error::Framing);
        }
        let id = self.command(&mut r, 0)?;
        let stop_movement_time = float(field(&mut r, 4)?)?;
        close(&mut r)?;
        if stop_movement_time != -1. {
            return Err(Error::LocationProfile);
        }
        Ok(LocationStop {
            id,
            stop_movement_time,
        })
    }

    pub fn decode_location_play(self, mut r: Cursor<'_>) -> Result<LocationPlay> {
        if !self.has_location_play() || r.read_bit()? {
            return Err(Error::Framing);
        }
        let max = if self.0.location == LocationSupport::Legacy {
            3
        } else {
            4
        };
        let effect_container_net_guid = guid(field(&mut r, 0)?)?;
        let id = self.command(&mut r, 1)?;
        let wait_on_actor_net_guid = guid(field(&mut r, 5)?)?;
        let floats = optional_list(&mut r, 6, 6, float)?;
        let vectors = optional_list(&mut r, 10, 15, vector)?;
        let objects = optional_list(&mut r, 14, max, guid)?;
        let position = vector(field(&mut r, 26)?)?.into();
        let mut angles = field(&mut r, 27)?;
        let bits = angles.remaining();
        let axes = angles.read_rotator(16)?;
        let present = axes.iter().filter(|&&v| v != 0.).count() as u64;
        if !angles.at_end() || bits != 3 + 16 * present {
            return Err(Error::Framing);
        }
        let rotation = axes.into();
        let alliance_filter = match strict::short(&mut r, 28) {
            Some(3) => Some(r.read_bits(3)? as u8),
            None => None,
            _ => return Err(Error::Framing),
        };
        let start_movement_time = float(field(&mut r, 29)?)?;
        close(&mut r)?;
        let lists = match alliance_filter {
            Some(1 | 3) => floats.is_empty() || !vectors.is_empty() || !objects.is_empty(),
            None => vectors.is_empty() && !(floats.is_empty() && objects.is_empty()),
            _ => false,
        };
        if !lists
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
            position,
            rotation,
            alliance_filter,
            start_movement_time,
        })
    }
}

fn field<'a>(r: &mut Cursor<'a>, h: u32) -> Result<Cursor<'a>> {
    strict::field(r, h, Error::Framing)
}

fn fixed(r: &mut Cursor<'_>, h: u32, bits: u32) -> Result<()> {
    let actual = strict::header(r, h, Error::Framing, |_| Error::Framing)?;
    (actual == bits).then_some(()).ok_or(Error::Framing)
}

fn close(r: &mut Cursor<'_>) -> Result<()> {
    strict::small(r, 0, Error::Framing)?;
    r.at_end().then_some(()).ok_or(Error::Framing)
}

fn guid(r: Cursor<'_>) -> Result<u32> {
    strict::exact(r, Error::Framing)
}
fn vector(mut r: Cursor<'_>) -> Result<[f64; 3]> {
    let v = FVector::read_doubles(&mut r)?;
    (r.at_end() && v.is_finite())
        .then_some(v.to_array())
        .ok_or(Error::Value)
}
fn float(mut r: Cursor<'_>) -> Result<f32> {
    let n = r.read_f32()?;
    (r.at_end() && n.is_finite())
        .then_some(n)
        .ok_or(Error::Value)
}

fn optional_list<T>(
    r: &mut Cursor<'_>,
    h: u32,
    max: u8,
    decode: fn(Cursor<'_>) -> Result<T>,
) -> Result<Vec<Tagged<T>>> {
    if u32::from(r.clone().read_u8()?) == 2 * (h + 1) {
        pairs(field(r, h)?, h, max, false, decode)
    } else {
        Ok(Vec::new())
    }
}

fn pairs<T>(
    r: Cursor<'_>,
    h: u32,
    max: u8,
    checkpoint: bool,
    decode: fn(Cursor<'_>) -> Result<T>,
) -> Result<Vec<Tagged<T>>> {
    strict::array(
        r,
        u8::from(!checkpoint)..=max,
        Error::Framing,
        Error::Framing,
        |r, prior: &[Tagged<T>], _| {
            let tag_index = guid(field(r, h + 1)?)?;
            if prior.iter().any(|v| v.tag_index == tag_index) {
                return Err(Error::Value);
            }
            let value = decode(field(r, h + 2)?)?;
            strict::small(r, 0, Error::Framing)?;
            Ok(Tagged { tag_index, value })
        },
    )
}
