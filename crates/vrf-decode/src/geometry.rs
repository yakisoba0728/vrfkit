#![forbid(unsafe_code)]

//! Primitive Unreal geometry and the two movement property encodings.

use crate::{DecodeError, RotatorQuantization, VectorQuantization};
use std::fmt::{self, Display};
use vrf_base::{Cursor, Fault, json::Optional};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FVector {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FRotator {
    pub pitch: f32,
    pub yaw: f32,
    pub roll: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FQuat {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FTransform {
    pub rotation: FQuat,
    pub translation: FVector,
    pub scale: FVector,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FRepMovement {
    pub location: FVector,
    pub rotation: FRotator,
    pub linear_velocity: FVector,
    pub angular_velocity: Option<FVector>,
    pub simulated_physics_sleep: bool,
    pub rep_physics: bool,
    pub server_frame: Option<u32>,
    pub server_physics_handle: Option<u32>,
}

impl From<[f64; 3]> for FVector {
    fn from([x, y, z]: [f64; 3]) -> Self {
        Self { x, y, z }
    }
}

impl From<[f32; 3]> for FRotator {
    fn from([pitch, yaw, roll]: [f32; 3]) -> Self {
        Self { pitch, yaw, roll }
    }
}

impl FVector {
    pub const fn to_array(self) -> [f64; 3] {
        [self.x, self.y, self.z]
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }

    pub fn from_finite_doubles(raw: &[u8], bit_count: u32) -> Option<Self> {
        if raw.len() != 24 || bit_count != 192 {
            return None;
        }
        let v = Self::read_doubles(&mut Cursor::new(raw)).ok()?;
        v.is_finite().then_some(v)
    }

    pub(crate) fn read_doubles(r: &mut Cursor<'_>) -> Result<Self, Fault> {
        r.read_vector().map(Into::into)
    }

    pub(crate) fn floats(r: &mut Cursor<'_>) -> Result<Self, Fault> {
        Ok(r.read_vector_f32()?.map(f64::from).into())
    }

    pub(crate) fn normal(r: &mut Cursor<'_>) -> Result<Self, Fault> {
        let parts = [r.read_u16()?, r.read_u16()?, r.read_u16()?];
        Ok(parts.map(|n| (f64::from(n) - 32768.) / 32767.).into())
    }

    pub(crate) fn packed(r: &mut Cursor<'_>, scale: u32) -> Result<Self, DecodeError> {
        if scale == 0 {
            return Err(DecodeError::InvalidQuantizationScale { scale });
        }
        let v = Self::from(r.read_packed_vector(scale)?);
        v.is_finite()
            .then_some(v)
            .ok_or(DecodeError::NonFiniteComponent {
                context: "quantized vector",
            })
    }

    pub(crate) fn capacity(self) -> usize {
        if self.to_array().into_iter().all(|n| n as i64 as f64 == n) {
            8
        } else {
            64
        }
    }
}

impl FTransform {
    pub(crate) fn read(r: &mut Cursor<'_>) -> Result<Self, Fault> {
        let [x, y, z] = r.read_vector_f32()?;
        Ok(Self {
            rotation: FQuat {
                x,
                y,
                z,
                w: r.read_f32()?,
            },
            translation: FVector::floats(r)?,
            scale: FVector::floats(r)?,
        })
    }
}

impl FRepMovement {
    /// A missing rotation width selects the strictly stationary profile.
    /// Even a transmitted zero rotation is outside this measured form.
    pub fn read(
        input: &mut Cursor<'_>,
        location: VectorQuantization,
        rotation: Option<RotatorQuantization>,
    ) -> Result<Self, DecodeError> {
        let Some(rotation) = rotation else {
            if input.read_bits(4)? != 0 || input.clone().read_uint(128)? <= 64 {
                return Err(DecodeError::UnsupportedStationaryMovement);
            }
            let location = FVector::packed(input, location.scale())?;
            if input.read_bits(3)? != 0 || input.read_uint(128)? != 65 || input.read_bits(3)? != 0 {
                return Err(DecodeError::UnsupportedStationaryMovement);
            }
            return Ok(Self {
                location,
                ..Self::default()
            });
        };
        let simulated_physics_sleep = input.read_bit()?;
        let rep_physics = input.read_bit()?;
        let frame = input.read_bit()?;
        let physics = input.read_bit()?;
        let width = match rotation {
            RotatorQuantization::ByteComponents => 8,
            RotatorQuantization::ShortComponents => 16,
        };
        Ok(Self {
            simulated_physics_sleep,
            rep_physics,
            location: FVector::packed(input, location.scale())?,
            rotation: input.read_rotator(width)?.into(),
            linear_velocity: FVector::packed(input, 1)?,
            angular_velocity: rep_physics.then(|| FVector::packed(input, 1)).transpose()?,
            server_frame: frame.then(|| input.packed()).transpose()?,
            server_physics_handle: physics.then(|| input.packed()).transpose()?,
        })
    }
}

// Preserve the sign of zero. Let Display choose the shortest representation
// for fractions and numbers outside the consecutive-integer range.
trait Coordinate: Display + Copy {
    fn axis(self, f: &mut fmt::Formatter<'_>) -> fmt::Result;
}
macro_rules! coordinate {
    ($ty:ty) => {
        impl Coordinate for $ty {
            #[inline]
            fn axis(self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                let n = self as i64;
                if self.abs() <= (1u64 << <$ty>::MANTISSA_DIGITS) as $ty && n as $ty == self {
                    match n {
                        0 if self.is_sign_negative() => f.write_str("-0"),
                        0 => f.write_str("0"),
                        1 => f.write_str("1"),
                        _ => write!(f, "{n}"),
                    }
                } else {
                    Display::fmt(&self, f)
                }
            }
        }
    };
}
coordinate!(f64);
coordinate!(f32);

fn tuple(f: &mut fmt::Formatter<'_>, prefix: &str, values: &[impl Coordinate]) -> fmt::Result {
    f.write_str(prefix)?;
    for (i, &v) in values.iter().enumerate() {
        if i > 0 {
            f.write_str(",")?;
        }
        v.axis(f)?;
    }
    f.write_str(")")
}

impl Display for FVector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        tuple(f, "(", &self.to_array())
    }
}
impl Display for FRotator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        tuple(f, "rot(", &[self.pitch, self.yaw, self.roll])
    }
}
impl Display for FQuat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        tuple(f, "quat(", &[self.x, self.y, self.z, self.w])
    }
}
impl Display for FTransform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("xform(")?;
        self.rotation.fmt(f)?;
        f.write_str(";")?;
        self.translation.fmt(f)?;
        f.write_str(";")?;
        self.scale.fmt(f)?;
        f.write_str(")")
    }
}

pub(crate) struct JsonVector(pub FVector);

impl Display for JsonVector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("{\"x\":")?;
        self.0.x.axis(f)?;
        f.write_str(",\"y\":")?;
        self.0.y.axis(f)?;
        f.write_str(",\"z\":")?;
        self.0.z.axis(f)?;
        f.write_str("}")
    }
}

impl Display for FRepMovement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("{\"linear_velocity\":")?;
        JsonVector(self.linear_velocity).fmt(f)?;
        f.write_str(",\"angular_velocity\":")?;
        Optional(self.angular_velocity.map(JsonVector)).fmt(f)?;
        f.write_str(",\"location\":")?;
        JsonVector(self.location).fmt(f)?;
        f.write_str(",\"rotation\":{\"pitch\":")?;
        self.rotation.pitch.axis(f)?;
        f.write_str(",\"yaw\":")?;
        self.rotation.yaw.axis(f)?;
        f.write_str(",\"roll\":")?;
        self.rotation.roll.axis(f)?;
        write!(
            f,
            r#"}},"simulated_physics_sleep":{},"rep_physics":{},"server_frame":{},"server_physics_handle":{}}}"#,
            self.simulated_physics_sleep,
            self.rep_physics,
            Optional(self.server_frame),
            Optional(self.server_physics_handle)
        )
    }
}
