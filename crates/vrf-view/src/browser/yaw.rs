#![forbid(unsafe_code)]

//! Wasm's asin can differ from the native result by an ulp. Only the
//! occasional yaw-only reset needs extra precision. The ordinary wire
//! rotations stay in their original binary32 representation.

use std::{
    f64::consts::FRAC_PI_2,
    ops::{Add, Div, Mul},
};

#[derive(Clone, Copy)]
struct Extended {
    high: f64,
    tail: f64,
}

impl Extended {
    fn exact(high: f64) -> Self {
        Self { high, tail: 0.0 }
    }

    fn combine(a: f64, b: f64) -> Self {
        let high = a + b;
        let rounded_b = high - a;
        let tail = (a - (high - rounded_b)) + (b - rounded_b);
        Self { high, tail }
    }

    fn root(x: f64) -> Self {
        let high = x.sqrt();
        let tail = (-high).mul_add(high, x) / (2.0 * high);
        Self { high, tail }
    }

    fn reciprocal(self) -> Self {
        let inverse = self.high.recip();
        let error = (-inverse).mul_add(self.high, 1.0) - inverse * self.tail;
        Self::combine(inverse, error / self.high)
    }
}

impl Add for Extended {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        let sum = Self::combine(self.high, rhs.high);
        Self::combine(sum.high, sum.tail + (self.tail + rhs.tail))
    }
}

impl Mul for Extended {
    type Output = Self;

    fn mul(self, rhs: Self) -> Self {
        let product = self.high * rhs.high;
        let error = self.high.mul_add(rhs.high, -product);
        Self::combine(
            product,
            error + (self.high * rhs.tail + self.tail * rhs.high),
        )
    }
}

impl Div<f64> for Extended {
    type Output = Self;

    fn div(self, rhs: f64) -> Self {
        let quotient = self.high / rhs;
        let residual = (-quotient).mul_add(rhs, self.high) + self.tail;
        Self::combine(quotient, residual / rhs)
    }
}

// On [0, 1/2] consecutive terms of the inverse sine series have ratio
// x^2 * (2n-1)^2 / (2n * (2n+1)), strictly below 1/4.
fn series(x: Extended) -> Extended {
    let square = x * x;
    let mut term = x;
    let mut sum = term;
    for n in 1..=50 {
        let k = f64::from(2 * n);
        term = term * square * Extended::exact((k - 1.0).powi(2)) / (k * (k + 1.0));
        sum = sum + term;
        if term.high < 1e-31 {
            break;
        }
    }
    sum
}

fn angle(x: f64) -> Extended {
    if x <= 0.5 {
        return series(Extended::exact(x));
    }
    if x == 1.0 {
        return Extended::exact(FRAC_PI_2);
    }
    // Halving the complementary angle makes the series converge even
    // next to the pole, where the subtraction (1-x) is exact.
    let half = Extended::root(0.5 * (1.0 - x));
    let pole = Extended {
        high: FRAC_PI_2,
        tail: 6.123_233_995_736_766e-17,
    };
    pole + series(half) * Extended::exact(-2.0)
}

fn radians(z: f64) -> f64 {
    let x = z.abs();
    if x < 1e-9 {
        return z;
    }
    let value = angle(x);
    let magnitude = if x < 0.125 {
        let cubic = (value + Extended::exact(-x)) / x / x / x;
        x + x * x * x * cubic.high
    } else if x < 0.96875 {
        // Reproduce the final rounding at the midpoint of this 1/256
        // interval. Evaluate the midpoint and derivative directly.
        let midpoint = ((256.0 * x).floor() + 0.5) / 256.0;
        let origin = angle(midpoint).high;
        let slope = Extended::root(1.0 - midpoint * midpoint).reciprocal();
        let step = x - midpoint;
        let nonlinear = value + Extended::exact(-origin) + slope * Extended::exact(-step);
        origin + slope.high.mul_add(step, nonlinear.high)
    } else {
        value.high
    };
    magnitude.copysign(z)
}

pub(crate) fn degrees(z: f64) -> f64 {
    let result = (2.0 * radians(z)).to_degrees().rem_euclid(360.0);
    if result == 0.0 || result >= 360.0 {
        0.0
    } else {
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_angle_range_reduction_preserves_last_native_bit() {
        for (input, expected) in [
            (0.030_692_5, 0.030_697_320_917_623_373),
            (0.25, 0.252_680_255_142_078_65),
            (0.5, std::f64::consts::FRAC_PI_6),
            (0.75, 0.848_062_078_981_481),
            (1.0 - f64::EPSILON * 0.5, 1.570_796_311_893_735_4),
            (1.0, FRAC_PI_2),
        ] {
            assert_eq!(radians(input).to_bits(), expected.to_bits());
            assert_eq!(radians(-input).to_bits(), (-expected).to_bits());
        }
    }

    #[test]
    fn wrap_and_signed_zero_match_native_reset_pose() {
        for z in [0.0, -0.0, -f64::MIN_POSITIVE] {
            assert_eq!(degrees(z).to_bits(), 0);
        }
        assert_eq!(degrees(1.0), 180.0);
        assert_eq!(degrees(-1.0), 180.0);
        assert_eq!(degrees(-0.5), 300.0);
    }
}
