//! Model types for Unreal replay values, as plain data; their `Display` impls
//! produce the string written to `value_str`.

use core::fmt;

use crate::format::WriteNumbers;

/// One layout for direct strings and Display, including the movement JSON.
pub(crate) trait Geometry {
    fn write_to(&self, out: &mut impl WriteNumbers) -> fmt::Result;

    /// First allocation for a standalone value. These hints do not limit
    /// output and do not apply to components written into a larger value.
    fn initial_capacity(&self) -> usize {
        0
    }
}

/// How [`FRepMovement`] serializes its rotation, per axis:
/// - `ByteComponents`: 1 flag bit + 8 data bits (+/-1.4deg precision)
/// - `ShortComponents`: 1 flag bit + 16 data bits (+/-0.005deg)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RotatorQuantization {
    ByteComponents,
    ShortComponents,
}

/// Location quantization for [`FRepMovement`] (Unreal's `EVectorQuantization`):
/// the decimals the sending class rounds to before packing. Not on the wire --
/// the packed header says only "scaled" -- so every `RepMovement` entry states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VectorQuantization {
    /// Whole units: the packed integer is the coordinate.
    RoundWholeNumber,
    /// One decimal: the packed integer is ten times the coordinate.
    RoundOneDecimal,
    /// Two decimals: the packed integer is a hundred times the coordinate.
    RoundTwoDecimals,
}

impl VectorQuantization {
    /// The divisor that turns a scaled packed integer back into world units.
    pub const fn scale(self) -> u32 {
        match self {
            Self::RoundWholeNumber => 1,
            Self::RoundOneDecimal => 10,
            Self::RoundTwoDecimals => 100,
        }
    }
}

/// A 3D vector; components are `f64` whatever the wire width (f32 is widened).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FVector {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl FVector {
    /// Components in wire order.
    #[must_use]
    pub const fn to_array(self) -> [f64; 3] {
        [self.x, self.y, self.z]
    }

    /// Whether every component is finite.
    #[must_use]
    pub fn is_finite(self) -> bool {
        self.to_array().into_iter().all(f64::is_finite)
    }
}

impl Geometry for FVector {
    fn initial_capacity(&self) -> usize {
        // Most integral vectors fit in eight bytes. Fractional vectors
        // frequently carry three full-precision components.
        if self.to_array().into_iter().all(|v| v as i64 as f64 == v) {
            8
        } else {
            64
        }
    }

    fn write_to(&self, f: &mut impl WriteNumbers) -> fmt::Result {
        f.write_str("(")?;
        f.write_f64(self.x)?;
        f.write_str(",")?;
        f.write_f64(self.y)?;
        f.write_str(",")?;
        f.write_f64(self.z)?;
        f.write_str(")")
    }
}

/// Euler rotation (degrees).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FRotator {
    pub pitch: f32,
    pub yaw: f32,
    pub roll: f32,
}

impl Geometry for FRotator {
    fn initial_capacity(&self) -> usize {
        20
    }

    fn write_to(&self, f: &mut impl WriteNumbers) -> fmt::Result {
        f.write_str("rot(")?;
        f.write_f32(self.pitch)?;
        f.write_str(",")?;
        f.write_f32(self.yaw)?;
        f.write_str(",")?;
        f.write_f32(self.roll)?;
        f.write_str(")")
    }
}

/// Quaternion rotation (4 x f32).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FQuat {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

impl Geometry for FQuat {
    fn write_to(&self, f: &mut impl WriteNumbers) -> fmt::Result {
        f.write_str("quat(")?;
        f.write_f32(self.x)?;
        f.write_str(",")?;
        f.write_f32(self.y)?;
        f.write_str(",")?;
        f.write_f32(self.z)?;
        f.write_str(",")?;
        f.write_f32(self.w)?;
        f.write_str(")")
    }
}

/// Transform = rotation (quat) + translation (vec3) + scale (vec3).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FTransform {
    pub rotation: FQuat,
    pub translation: FVector,
    pub scale: FVector,
}

impl Geometry for FTransform {
    fn write_to(&self, f: &mut impl WriteNumbers) -> fmt::Result {
        f.write_str("xform(")?;
        self.rotation.write_to(f)?;
        f.write_str(";")?;
        self.translation.write_to(f)?;
        f.write_str(";")?;
        self.scale.write_to(f)?;
        f.write_str(")")
    }
}

/// Replicated movement state, in wire order:
///
/// ```text
/// 4 bits: bSimulatedPhysicsSleep, bRepPhysics, bRepServerFrame, bRepServerHandle
/// location: packed quantized vector / VectorQuantization::scale()
/// rotation: RotationShort or RotationByte; linear velocity: whole units
/// if bRepPhysics: angular velocity (whole units)
/// if bRepServerFrame / bRepServerHandle: IntPacked server frame / physics handle
/// ```
///
/// The location divisor and rotator width are per-class choices the wire does
/// not carry; `FieldType::RepMovement` supplies both.
#[derive(Debug, Clone, PartialEq)]
pub struct FRepMovement {
    pub location: FVector,
    pub rotation: FRotator,
    pub linear_velocity: FVector,
    pub angular_velocity: Option<FVector>,
    pub simulated_physics_sleep: bool,
    pub rep_physics: bool,
    /// `None` when `bRepServerFrame` is clear: not sent, not frame 0.
    pub server_frame: Option<u32>,
    /// `None` when `bRepServerHandle` is clear.
    pub server_physics_handle: Option<u32>,
}

/// An [`FVector`] as the JSON object `{"x":..,"y":..,"z":..}`, not its compact
/// `Display`; the effect JSON writes vectors the same way.
pub(crate) struct VectorJson<'a>(pub(crate) &'a FVector);

impl Geometry for VectorJson<'_> {
    fn write_to(&self, f: &mut impl WriteNumbers) -> fmt::Result {
        let FVector { x, y, z } = self.0;
        f.write_str("{\"x\":")?;
        f.write_f64(*x)?;
        f.write_str(",\"y\":")?;
        f.write_f64(*y)?;
        f.write_str(",\"z\":")?;
        f.write_f64(*z)?;
        f.write_str("}")
    }
}

/// A JSON object whose member names and order match the reference bundle byte
/// for byte. Finiteness is `DecodeError::NonFiniteComponent`'s job, not the
/// type's: the raw-float fallback can carry NaN, so any other constructor owes
/// that check (docs/OVERLAY_RESOLUTION.md "FRepMovement finiteness is enforced").
impl Geometry for FRepMovement {
    fn initial_capacity(&self) -> usize {
        280
    }

    fn write_to(&self, f: &mut impl WriteNumbers) -> fmt::Result {
        f.write_str("{\"linear_velocity\":")?;
        VectorJson(&self.linear_velocity).write_to(f)?;
        f.write_str(",\"angular_velocity\":")?;
        match &self.angular_velocity {
            Some(v) => VectorJson(v).write_to(f)?,
            None => f.write_str("null")?,
        }
        f.write_str(",\"location\":")?;
        VectorJson(&self.location).write_to(f)?;
        let FRotator { pitch, yaw, roll } = self.rotation;
        f.write_str(",\"rotation\":{\"pitch\":")?;
        f.write_f32(pitch)?;
        f.write_str(",\"yaw\":")?;
        f.write_f32(yaw)?;
        f.write_str(",\"roll\":")?;
        f.write_f32(roll)?;
        f.write_str("},\"simulated_physics_sleep\":")?;
        f.write_str(if self.simulated_physics_sleep {
            "true"
        } else {
            "false"
        })?;
        f.write_str(",\"rep_physics\":")?;
        f.write_str(if self.rep_physics { "true" } else { "false" })?;
        f.write_str(",\"server_frame\":")?;
        match self.server_frame {
            Some(v) => f.write_u32(v)?,
            None => f.write_str("null")?,
        }
        f.write_str(",\"server_physics_handle\":")?;
        match self.server_physics_handle {
            Some(v) => f.write_u32(v)?,
            None => f.write_str("null")?,
        }
        f.write_str("}")
    }
}

macro_rules! display_geometry {
    ($($ty:ty),* $(,)?) => {
        $(
            impl fmt::Display for $ty {
                fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    self.write_to(f)
                }
            }
        )*
    };
}

display_geometry!(
    FVector,
    FRotator,
    FQuat,
    FTransform,
    VectorJson<'_>,
    FRepMovement
);
