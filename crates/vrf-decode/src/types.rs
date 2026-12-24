//! Model types for Unreal replay values, as plain data; their `Display` impls
//! produce the string written to `value_str`.

use core::fmt;

use crate::format::{fmt_f32, fmt_f64, fmt_u32, push_f32, push_f64, push_u32};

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

impl fmt::Display for FVector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("(")?;
        fmt_f64(f, self.x)?;
        f.write_str(",")?;
        fmt_f64(f, self.y)?;
        f.write_str(",")?;
        fmt_f64(f, self.z)?;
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

impl fmt::Display for FRotator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("rot(")?;
        fmt_f32(f, self.pitch)?;
        f.write_str(",")?;
        fmt_f32(f, self.yaw)?;
        f.write_str(",")?;
        fmt_f32(f, self.roll)?;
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

impl fmt::Display for FQuat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("quat(")?;
        fmt_f32(f, self.x)?;
        f.write_str(",")?;
        fmt_f32(f, self.y)?;
        f.write_str(",")?;
        fmt_f32(f, self.z)?;
        f.write_str(",")?;
        fmt_f32(f, self.w)?;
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

impl fmt::Display for FTransform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("xform(")?;
        fmt::Display::fmt(&self.rotation, f)?;
        f.write_str(";")?;
        fmt::Display::fmt(&self.translation, f)?;
        f.write_str(";")?;
        fmt::Display::fmt(&self.scale, f)?;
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

impl fmt::Display for VectorJson<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let FVector { x, y, z } = self.0;
        f.write_str("{\"x\":")?;
        fmt_f64(f, *x)?;
        f.write_str(",\"y\":")?;
        fmt_f64(f, *y)?;
        f.write_str(",\"z\":")?;
        fmt_f64(f, *z)?;
        f.write_str("}")
    }
}

/// A JSON object whose member names and order match the reference bundle byte
/// for byte. Finiteness is `DecodeError::NonFiniteComponent`'s job, not the
/// type's: the raw-float fallback can carry NaN, so any other constructor owes
/// that check (docs/OVERLAY_RESOLUTION.md "FRepMovement finiteness is enforced").
impl fmt::Display for FRepMovement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("{\"linear_velocity\":")?;
        fmt::Display::fmt(&VectorJson(&self.linear_velocity), f)?;
        f.write_str(",\"angular_velocity\":")?;
        match &self.angular_velocity {
            Some(v) => fmt::Display::fmt(&VectorJson(v), f)?,
            None => f.write_str("null")?,
        }
        f.write_str(",\"location\":")?;
        fmt::Display::fmt(&VectorJson(&self.location), f)?;
        let FRotator { pitch, yaw, roll } = self.rotation;
        f.write_str(",\"rotation\":{\"pitch\":")?;
        fmt_f32(f, pitch)?;
        f.write_str(",\"yaw\":")?;
        fmt_f32(f, yaw)?;
        f.write_str(",\"roll\":")?;
        fmt_f32(f, roll)?;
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
            Some(v) => fmt_u32(f, v)?,
            None => f.write_str("null")?,
        }
        f.write_str(",\"server_physics_handle\":")?;
        match self.server_physics_handle {
            Some(v) => fmt_u32(f, v)?,
            None => f.write_str("null")?,
        }
        f.write_str("}")
    }
}

impl FVector {
    pub(crate) fn write_to(&self, out: &mut String) {
        out.push('(');
        push_f64(out, self.x);
        out.push(',');
        push_f64(out, self.y);
        out.push(',');
        push_f64(out, self.z);
        out.push(')');
    }

    pub(crate) fn write_json_to(&self, out: &mut String) {
        out.push_str("{\"x\":");
        push_f64(out, self.x);
        out.push_str(",\"y\":");
        push_f64(out, self.y);
        out.push_str(",\"z\":");
        push_f64(out, self.z);
        out.push('}');
    }
}

impl FRotator {
    pub(crate) fn write_to(&self, out: &mut String) {
        out.push_str("rot(");
        push_f32(out, self.pitch);
        out.push(',');
        push_f32(out, self.yaw);
        out.push(',');
        push_f32(out, self.roll);
        out.push(')');
    }
}

impl FQuat {
    pub(crate) fn write_to(&self, out: &mut String) {
        out.push_str("quat(");
        push_f32(out, self.x);
        out.push(',');
        push_f32(out, self.y);
        out.push(',');
        push_f32(out, self.z);
        out.push(',');
        push_f32(out, self.w);
        out.push(')');
    }
}

impl FTransform {
    pub(crate) fn write_to(&self, out: &mut String) {
        out.push_str("xform(");
        self.rotation.write_to(out);
        out.push(';');
        self.translation.write_to(out);
        out.push(';');
        self.scale.write_to(out);
        out.push(')');
    }
}

impl FRepMovement {
    pub(crate) fn write_to(&self, out: &mut String) {
        out.push_str("{\"linear_velocity\":");
        self.linear_velocity.write_json_to(out);
        out.push_str(",\"angular_velocity\":");
        match &self.angular_velocity {
            Some(v) => v.write_json_to(out),
            None => out.push_str("null"),
        }
        out.push_str(",\"location\":");
        self.location.write_json_to(out);
        out.push_str(",\"rotation\":{\"pitch\":");
        push_f32(out, self.rotation.pitch);
        out.push_str(",\"yaw\":");
        push_f32(out, self.rotation.yaw);
        out.push_str(",\"roll\":");
        push_f32(out, self.rotation.roll);
        out.push_str("},\"simulated_physics_sleep\":");
        out.push_str(if self.simulated_physics_sleep {
            "true"
        } else {
            "false"
        });
        out.push_str(",\"rep_physics\":");
        out.push_str(if self.rep_physics { "true" } else { "false" });
        out.push_str(",\"server_frame\":");
        match self.server_frame {
            Some(v) => push_u32(out, v),
            None => out.push_str("null"),
        }
        out.push_str(",\"server_physics_handle\":");
        match self.server_physics_handle {
            Some(v) => push_u32(out, v),
            None => out.push_str("null"),
        }
        out.push('}');
    }
}

pub(crate) fn push_vector_json(out: &mut String, value: &FVector) {
    value.write_json_to(out);
}
