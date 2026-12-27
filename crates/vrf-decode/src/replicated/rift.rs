use super::{Error, Result, expect, fixed, packed, wire};

/// The same timer uses doubles in MultiCastStartTimer and floats in
/// RiftReplenishTimesWithCD. The first value is a game time.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct RiftTimer<T> {
    pub recharge_end_time: T,
    pub recharge_seconds: T,
}

impl RiftTimer<f64> {
    /// Decode the two declared arguments in order, preserving both doubles.
    pub fn arguments(end: [u8; 8], seconds: [u8; 8]) -> Result<Self> {
        let timer = Self {
            recharge_end_time: f64::from_le_bytes(end),
            recharge_seconds: f64::from_le_bytes(seconds),
        };
        timer.replicated().validate()?;
        Ok(timer)
    }

    /// Round once to the precision of the replicated array. A matching
    /// pair may arrive in a later packet on the same component.
    #[must_use]
    pub fn replicated(self) -> RiftTimer<f32> {
        RiftTimer {
            recharge_end_time: self.recharge_end_time as f32,
            recharge_seconds: self.recharge_seconds as f32,
        }
    }
}

impl RiftTimer<f32> {
    fn validate(self) -> Result<()> {
        [self.recharge_end_time, self.recharge_seconds]
            .iter()
            .all(|&v| v.is_finite() && v > 0.0)
            .then_some(())
            .ok_or(Error::Value)
    }
}

/// A clear or a single write to the final slot of the resulting array.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum RiftUpdate {
    Clear,
    Append { index: u8, timer: RiftTimer<f32> },
}

impl RiftUpdate {
    /// Decode the complete h2 property after checking its live declarations.
    pub fn decode(raw: &[u8], bits: u32) -> Result<Self> {
        let mut r = wire::window(raw, bits, Error::Window)?;
        let update = match packed(&mut r)? {
            0 => Self::Clear,
            capacity @ 1..=5 => {
                expect(&mut r, capacity as u8)?;
                fixed(&mut r, 3, 32)?;
                let recharge_end_time = r.read_f32()?;
                fixed(&mut r, 4, 32)?;
                let timer = RiftTimer {
                    recharge_end_time,
                    recharge_seconds: r.read_f32()?,
                };
                expect(&mut r, 0)?;
                timer.validate()?;
                Self::Append {
                    index: capacity as u8 - 1,
                    timer,
                }
            }
            _ => return Err(Error::Layout),
        };
        expect(&mut r, 0)?;
        r.at_end().then_some(update).ok_or(Error::Window)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vrf_testkit::{BitWrite, BitWriter};

    fn array(n: u32, slot: u32, end: f32, seconds: f32) -> (Vec<u8>, u32) {
        let mut w = BitWriter::new();
        w.int_packed(n);
        if slot != 0 {
            w.int_packed(slot)
                .int_packed(4)
                .int_packed(32)
                .f32(end)
                .int_packed(5)
                .int_packed(32)
                .f32(seconds)
                .int_packed(0);
        }
        w.int_packed(0).finish()
    }

    #[test]
    fn double_arguments_round_once_to_a_final_slot() {
        let end = 123.456789_f64;
        let call = RiftTimer::arguments(end.to_le_bytes(), 8_f64.to_le_bytes()).unwrap();
        assert_eq!(call.recharge_end_time, end);
        assert_ne!(f64::from(call.replicated().recharge_end_time), end);
        for n in 1..=5 {
            let (raw, bits) = array(n, n, end as f32, 8.);
            assert_eq!(
                RiftUpdate::decode(&raw, bits),
                Ok(RiftUpdate::Append {
                    index: n as u8 - 1,
                    timer: call.replicated()
                })
            );
            for cut in 0..bits {
                assert!(RiftUpdate::decode(&raw[..(cut as usize).div_ceil(8)], cut).is_err());
            }
        }
        let (raw, bits) = array(0, 0, 0., 0.);
        assert_eq!(RiftUpdate::decode(&raw, bits), Ok(RiftUpdate::Clear));
    }

    #[test]
    fn require_both_positive_values_and_the_exact_suffix() {
        for (n, slot) in [(0, 1), (1, 0), (2, 1), (3, 4), (6, 6)] {
            let (raw, bits) = array(n, slot, 1., 2.);
            assert!(RiftUpdate::decode(&raw, bits).is_err());
        }
        for v in [
            0.,
            -1.,
            f64::NAN,
            f64::INFINITY,
            f64::MAX,
            f64::MIN_POSITIVE,
        ] {
            assert_eq!(
                RiftTimer::arguments(v.to_le_bytes(), 1_f64.to_le_bytes()),
                Err(Error::Value)
            );
            let (raw, bits) = array(1, 1, 1., v as f32);
            assert_eq!(RiftUpdate::decode(&raw, bits), Err(Error::Value));
        }
        let (mut raw, bits) = array(2, 2, 1., 2.);
        raw.push(0);
        assert_eq!(RiftUpdate::decode(&raw, bits + 8), Err(Error::Window));
    }
}
