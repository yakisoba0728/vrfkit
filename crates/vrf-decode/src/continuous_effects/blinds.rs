#![forbid(unsafe_code)]

use super::{EffectSource, Error, Layout, Result, strict};
use vrf_base::Cursor;

#[derive(Clone, Debug, PartialEq)]
pub struct ActiveBlinds {
    pub capacity: u8,
    pub writes: Vec<BlindWrite>,
    pub trailing_zero: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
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
    pub fn handles(&self) -> impl Iterator<Item = u32> + '_ {
        (3..=11).filter(|h| self.members & (1 << h) != 0)
    }
    pub fn leaf_count(&self) -> u32 {
        self.members.count_ones()
    }

    fn valid(&self) -> bool {
        self.effect_id.is_none_or(|id| id > 0)
            && self.local != Some(true)
            && self.transient != Some(true)
            && self
                .initial_duration
                .is_none_or(|n| n.is_finite() && n > 0.)
            && self
                .start_net_movement_time
                .is_none_or(|n| n >= 0. && (f64::from(n) * 128.).fract() == 0.)
            && self.blind_config_net_guid.is_none_or(|id| id & 1 == 1)
            && self.causing_actor_net_guid.is_none_or(|id| id & 1 == 0)
    }
}

fn number(r: &mut Cursor<'_>) -> Result<u8> {
    let octet = r.read_u8()?;
    (octet & 1 == 0).then_some(octet >> 1).ok_or(Error::Framing)
}

impl Layout {
    pub fn decode_blinds(self, raw: &[u8], bits: u32) -> Result<ActiveBlinds> {
        let mut r = strict::window(raw, bits, Error::Framing)?;
        let capacity = number(&mut r)?;
        if capacity > 3 + u8::from(self.0.fourth_blind) {
            return Err(Error::Framing);
        }
        let mut writes = Vec::new();
        let mut min = 0;
        while let Some(index) = number(&mut r)?.checked_sub(1) {
            if index < min || index >= capacity {
                return Err(Error::Framing);
            }
            min = index + 1;
            writes.push(self.blind(&mut r, index)?);
        }
        if capacity == 4 {
            // The fourth slot is measured only for append-only tails:
            // one new blind at index 3, or a pair at indices 2 and 3.
            let start = match writes.len() {
                1 => 3,
                2 => 2,
                _ => return Err(Error::Framing),
            };
            if !writes.iter().zip(start..).all(|(write, index)| {
                write.index == index
                    && write.leaf_count() == 9
                    && write.causing_actor_net_guid != Some(0)
            }) {
                return Err(Error::Framing);
            }
        }
        let trailing_zero = capacity != 0 && writes.is_empty();
        if trailing_zero {
            strict::small(&mut r, 0, Error::Framing)?;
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

    fn blind(self, r: &mut Cursor<'_>, index: u8) -> Result<BlindWrite> {
        let mut row = BlindWrite {
            index,
            ..Default::default()
        };
        let mut min = 3;
        let source_slot = if self.source_first() { 4 } else { 5 };
        while let Some(h) = strict::packed(r, Error::Framing)?.checked_sub(1) {
            if !(min..=11).contains(&h) {
                return Err(Error::Framing);
            }
            row.members |= 1 << h;
            min = h + 1;
            let bits = strict::packed(r, Error::Framing)?;
            let mut payload = r.sub_reader(bits.into())?;
            match (h, bits) {
                (3, 32) => row.blind_id = Some(payload.read_u32()?),
                _ if h == source_slot => {
                    self.source_id().read(&mut payload)?;
                    row.source_id = Some(self.source_id());
                }
                (4 | 5, 64) => row.effect_id = Some(payload.read_u64()? as i64),
                (6, 1) => row.local = Some(payload.read_bit()?),
                (7, 1) => row.transient = Some(payload.read_bit()?),
                (8, 32) => row.initial_duration = Some(payload.read_f32()?),
                (9, 32) => row.start_net_movement_time = Some(payload.read_f32()?),
                (10, 16) => {
                    row.blind_config_net_guid = Some(strict::packed(&mut payload, Error::Framing)?)
                }
                (11, 8 | 16 | 24) => {
                    row.causing_actor_net_guid = Some(strict::packed(&mut payload, Error::Framing)?)
                }
                _ => return Err(Error::Framing),
            }
            if !payload.at_end() {
                return Err(Error::Framing);
            }
        }
        if row.members == 0 {
            return Err(Error::Framing);
        }
        row.valid().then_some(row).ok_or(Error::Value)
    }
}
