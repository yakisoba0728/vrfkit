//! Sparse BlindManager updates. A missing member carries no new value.

use super::{EffectSource, Error, Layout, wire};
use vrf_bitio::BitReader;

type Result<T> = std::result::Result<T, Error>;

/// Resize to the advertised capacity before applying the ordered writes.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ActiveBlinds {
    pub capacity: u8,
    pub writes: Vec<BlindWrite>,
    /// A positive-capacity update with no edits has an extra zero octet.
    pub trailing_zero: bool,
}

/// One changed slot in ActiveBlinds. `Some(0)` explicitly clears the causer.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct BlindWrite {
    pub index: u8,
    pub blind_id: Option<u32>,
    pub source_id: Option<EffectSource>,
    pub effect_id: Option<i64>,
    pub local: Option<bool>,
    pub transient: Option<bool>,
    pub initial_duration: Option<f32>,
    pub start_net_movement_time: Option<f32>,
    pub blind_config_net_guid: Option<u32>,
    pub causing_actor_net_guid: Option<u32>,
    members: u16,
}

impl BlindWrite {
    /// Wire handles in the order transmitted on this branch.
    pub fn handles(&self) -> impl Iterator<Item = u32> {
        (3..=11).filter(|&slot| self.members & (1 << slot) != 0)
    }

    #[must_use]
    pub fn leaf_count(&self) -> u32 {
        self.members.count_ones()
    }
}

impl Layout {
    /// A fourth slot is measured only as a full append on 13.11. Check
    /// owner, declarations and config references in the current pass.
    pub fn decode_blinds(self, raw: &[u8], bits: u32) -> Result<ActiveBlinds> {
        let mut r = wire::window(raw, bits, Error::Framing)?;
        let number = |r: &mut BitReader<'_>| {
            let byte = r.read_u8()?;
            (byte & 1 == 0).then_some(byte >> 1).ok_or(Error::Framing)
        };
        let capacity = number(&mut r)?;
        if capacity > 3 && !(self.fourth_blind && capacity == 4) {
            return Err(Error::Framing);
        }
        let mut writes = Vec::new();
        let mut last = 0;
        while let slot @ 1.. = number(&mut r)? {
            if slot <= last || slot > capacity {
                return Err(Error::Framing);
            }
            last = slot;
            writes.push(self.blind(&mut r, slot - 1)?);
        }
        if capacity == 4
            && !matches!(writes.as_slice(), [w] if w.index == 3 && w.leaf_count() == 9 && w.causing_actor_net_guid != Some(0))
        {
            return Err(Error::Framing);
        }
        let trailing_zero = capacity > 0 && writes.is_empty();
        if trailing_zero {
            wire::expect_small(&mut r, 0, Error::Framing)?;
        }
        if !r.at_end() {
            return Err(Error::Framing);
        }
        Ok(ActiveBlinds {
            capacity,
            writes,
            trailing_zero,
        })
    }

    fn blind(self, r: &mut BitReader<'_>, index: u8) -> Result<BlindWrite> {
        let mut write = BlindWrite {
            index,
            ..BlindWrite::default()
        };
        let mut last = 2;
        let packed =
            |reader: &mut BitReader<'_>| reader.read_minimal_int_packed()?.ok_or(Error::Framing);
        while let Some(handle) = packed(r)?.checked_sub(1) {
            if handle <= last || handle > 11 {
                return Err(Error::Framing);
            }
            last = handle;
            write.members |= 1 << handle;
            let width = packed(r)?;
            let mut field = r.sub_reader(width.into())?;
            match (handle, width) {
                (3, 32) => write.blind_id = Some(field.read_u32()?),
                (4 | 5, _) if (handle == 4) == self.source_first => {
                    self.source.read(&mut field)?;
                    write.source_id = Some(self.source);
                }
                (4 | 5, 64) => write.effect_id = Some(field.read_u64()? as i64),
                (6, 1) => write.local = Some(field.read_bit()?),
                (7, 1) => write.transient = Some(field.read_bit()?),
                (8, 32) => write.initial_duration = Some(field.read_f32()?),
                (9, 32) => write.start_net_movement_time = Some(field.read_f32()?),
                (10, 16) => write.blind_config_net_guid = Some(packed(&mut field)?),
                (11, 8 | 16 | 24) => write.causing_actor_net_guid = Some(packed(&mut field)?),
                _ => return Err(Error::Framing),
            }
            if !field.at_end() {
                return Err(Error::Framing);
            }
        }
        if write.members == 0 {
            return Err(Error::Framing);
        }
        if write.effect_id.is_some_and(|v| v <= 0)
            || write.local == Some(true)
            || write.transient == Some(true)
            || write
                .initial_duration
                .is_some_and(|v| !v.is_finite() || v <= 0.)
            || write
                .start_net_movement_time
                .is_some_and(|v| v < 0. || (f64::from(v) * 128.).fract() != 0.)
            || write.blind_config_net_guid.is_some_and(|v| v & 1 == 0)
            || write.causing_actor_net_guid.is_some_and(|v| v & 1 != 0)
        {
            return Err(Error::Value);
        }
        Ok(write)
    }
}
