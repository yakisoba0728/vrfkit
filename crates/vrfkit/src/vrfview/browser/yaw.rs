//! The Wasm and native asin implementations round differently. A one-ulp
//! disagreement is visible in serialized reset poses. Evaluate the small
//! number of yaw-only resets with a compensated series before converting
//! radians to degrees, leaving ordinary movement and native decoding alone.

#[derive(Clone, Copy)]
struct Pair(f64, f64);

impl Pair {
    fn sum(a: f64, b: f64) -> Self {
        let hi = a + b;
        let z = hi - a;
        Self(hi, (a - (hi - z)) + (b - z))
    }

    fn add(self, rhs: Self) -> Self {
        let Self(hi, lo) = Self::sum(self.0, rhs.0);
        Self::sum(hi, lo + (self.1 + rhs.1))
    }

    fn mul(self, rhs: Self) -> Self {
        let hi = self.0 * rhs.0;
        let lo = self.0.mul_add(rhs.0, -hi) + (self.0 * rhs.1 + self.1 * rhs.0);
        Self::sum(hi, lo)
    }

    fn div(self, d: f64) -> Self {
        let q = self.0 / d;
        Self::sum(q, ((-q).mul_add(d, self.0) + self.1) / d)
    }
}

// asin(x) = x + x^3/6 + 3x^5/40 + ... . For x in [0, 1/2], each
// term is less than a quarter of the previous term. The low part captures
// the rounding error in the products, divisions and partial sums.
fn small(x: Pair) -> Pair {
    let square = x.mul(x);
    let mut term = x;
    let mut sum = x;
    for i in 1..=50 {
        let k = f64::from(2 * i);
        let factor = (k - 1.) * (k - 1.);
        term = term.mul(square).mul(Pair(factor, 0.)).div(k * (k + 1.));
        sum = sum.add(term);
        if term.0 < 1e-31 {
            break;
        }
    }
    sum
}

fn positive(x: f64) -> Pair {
    if x <= 0.5 {
        small(Pair(x, 0.))
    } else if x == 1. {
        Pair(std::f64::consts::FRAC_PI_2, 0.)
    } else {
        // asin(x) = pi/2 - 2 asin(sqrt((1-x)/2)). The subtraction in
        // (1-x) is exact here. Recover the low part of the rounded root.
        const HALF_PI: Pair = Pair(std::f64::consts::FRAC_PI_2, 6.123_233_995_736_766e-17);
        let half = (1. - x) * 0.5;
        let root = half.sqrt();
        let low = (-root).mul_add(root, half) / (2. * root);
        HALF_PI.add(small(Pair(root, low)).mul(Pair(-2., 0.)))
    }
}

fn asin(z: f64) -> f64 {
    let x = z.abs();
    if x < 1e-9 {
        return z;
    }
    let radians = positive(x);
    // Preserve the reference platform's final addition. For small arguments
    // the correction is cubic. In the middle range, split at the angle of
    // the midpoint of the containing 1/256 interval. Compute that angle
    // directly, with no platform-specific coefficient table.
    let rounded = if x < 0.125 {
        let p = radians.add(Pair(-x, 0.)).div(x).div(x).div(x);
        x + x * x * x * p.0
    } else if x < 0.96875 {
        let center = ((x * 256.).floor() + 0.5) / 256.;
        let base = positive(center).0;
        // Split off the linear term at the midpoint. The radicand is an
        // exact dyadic fraction. Recover the low part of the derivative
        // so that the nonlinear remainder is independent of its rounding.
        let square = 1. - center * center;
        let root = square.sqrt();
        let low = (-root).mul_add(root, square) / (2. * root);
        let d = root.recip();
        let derivative = Pair::sum(d, ((-d).mul_add(root, 1.) - low * d) / root);
        let dx = x - center;
        let rest = radians
            .add(Pair(-base, 0.))
            .add(derivative.mul(Pair(-dx, 0.)));
        base + derivative.0.mul_add(dx, rest.0)
    } else {
        radians.0
    };
    rounded.copysign(z)
}

pub(in crate::vrfview) fn degrees(z: f64) -> f64 {
    let yaw = (2. * asin(z)).to_degrees().rem_euclid(360.);
    if yaw == 0. || yaw >= 360. { 0. } else { yaw }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaw_only_quaternion_rounding_and_normalization() {
        // Reference binary64 encodings of asin(x), including the half-angle
        // boundary, a value next to a pole, and both signs of zero.
        for (z, angle) in [
            (0., 0.),
            (0.030_692_5, 0.030_697_320_917_623_373),
            (0.25, 0.252_680_255_142_078_65),
            (0.5, std::f64::consts::FRAC_PI_6),
            (0.75, 0.848_062_078_981_481),
            (1. - f64::EPSILON / 2., 1.570_796_311_893_735_4),
            (1., std::f64::consts::FRAC_PI_2),
        ] {
            assert_eq!(asin(z), angle);
            assert_eq!(asin(-z), -angle);
        }
        assert_eq!(degrees(-0.).to_bits(), 0);
        assert_eq!(degrees(-f64::MIN_POSITIVE), 0.);
        assert_eq!(degrees(-1.), 180.);
        assert_eq!(degrees(1.), 180.);
        assert_eq!(degrees(-0.5), 300.);
    }
}
