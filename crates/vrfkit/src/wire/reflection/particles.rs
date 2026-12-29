//! Five particle arrays use the same generated member names but distinct
//! struct seeds. A slot in each declaration is relative to its own parent.

use super::{ArrayUpdate, MemberValue, Name, Value};
use crate::wire::enums::{Code, particle_time_dilation, particle_variant};
use vrf_decode::{FRotator, FVector};

/// An explicit particle edit, preserving omitted fields and numeric codes.
/// The soft reference does not establish an actor or a playback lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[non_exhaustive]
pub struct Particle<'a> {
    pub index: u32,
    pub asset: Option<&'a str>,
    pub equippable_attachment: Option<bool>,
    pub attachment_slot: Option<&'a str>,
    pub attach_point: Option<&'a Name>,
    pub location_offset: Option<FVector>,
    pub rotation_offset: Option<FRotator>,
    pub mirroring_ignore_type: Option<u8>,
    pub first_person: Option<bool>,
    pub sort_priority: Option<i32>,
    pub attach_to_camera: Option<bool>,
    pub hide_on_fire: Option<bool>,
    pub hide_on_equip: Option<bool>,
    pub hide_on_reload: Option<bool>,
    pub hide_on_idle: Option<bool>,
    pub hide_on_ads: Option<bool>,
    pub hide_on_inspect: Option<bool>,
    pub hide_time_after_fire: Option<f32>,
    pub variant: Option<Code>,
    pub time_dilation: Option<Code>,
}

// The sixteen non-enum siblings reproduce the same seed as the two-bit
// descriptor. The generated suffix is part of every reflected spelling.
pub(super) fn verifies(root: u32, relative: u32, name: &str, crc: u32) -> bool {
    let Some(sig) = particle_time_dilation(root) else {
        return true;
    };
    let cpp = match relative {
        1 => "TSoftObjectPtr<UParticleSystem>",
        2 | 8 | 10 | 19..=24 => "bool",
        3 => "FString",
        4 => "FName",
        5 => "FVector",
        6 => "FRotator",
        9 => "int32",
        25 => "float",
        // MirroringIgnoreType has a known location and width only.
        7 => return true,
        26 => return particle_variant(root).is_some_and(|v| v.compatible_checksum == crc),
        27 => return sig.compatible_checksum == crc,
        _ => return false,
    };
    vrf_schema::property_checksum(name, cpp, sig.parent) == Some(crc)
}

impl ArrayUpdate {
    /// Begin, duration, end, ground-end and damage particle arrays. The
    /// binding identifies the phase. No defaults are filled for sparse edits.
    pub fn particles(&self) -> Option<impl ExactSizeIterator<Item = Particle<'_>>> {
        let signature = particle_time_dilation(self.binding.compatible_checksum)?;
        let variant = particle_variant(self.binding.compatible_checksum)?;
        let h = self.binding.field_handle();
        Some(self.delta.edits.iter().map(move |edit| {
            let mut p = Particle {
                index: edit.index,
                ..Particle::default()
            };
            for m in &edit.members {
                let MemberValue::Scalar(v) = &m.value else {
                    continue;
                };
                match (m.field.handle.checked_sub(h), v) {
                    (Some(1), Value::String(s)) => p.asset = Some(s),
                    (Some(2), Value::Flag(v)) => p.equippable_attachment = Some(*v),
                    (Some(3), Value::String(s)) => p.attachment_slot = Some(s),
                    (Some(4), Value::Name(n)) => p.attach_point = Some(n),
                    (Some(5), Value::Vector(v)) => p.location_offset = Some(*v),
                    (Some(6), Value::Rotation(r)) => p.rotation_offset = Some(*r),
                    (Some(7), Value::Code(v)) => p.mirroring_ignore_type = Some(*v),
                    (Some(8), Value::Flag(v)) => p.first_person = Some(*v),
                    (Some(9), Value::I32(v)) => p.sort_priority = Some(*v),
                    (Some(10), Value::Flag(v)) => p.attach_to_camera = Some(*v),
                    (Some(19), Value::Flag(v)) => p.hide_on_fire = Some(*v),
                    (Some(20), Value::Flag(v)) => p.hide_on_equip = Some(*v),
                    (Some(21), Value::Flag(v)) => p.hide_on_reload = Some(*v),
                    (Some(22), Value::Flag(v)) => p.hide_on_idle = Some(*v),
                    (Some(23), Value::Flag(v)) => p.hide_on_ads = Some(*v),
                    (Some(24), Value::Flag(v)) => p.hide_on_inspect = Some(*v),
                    (Some(25), Value::F32(v)) => p.hide_time_after_fire = Some(*v),
                    (Some(26), Value::Code(value)) => {
                        p.variant = Some(Code {
                            signature: variant,
                            value: *value,
                        });
                    }
                    (Some(27), Value::Code(value)) => {
                        p.time_dilation = Some(Code {
                            signature,
                            value: *value,
                        });
                    }
                    _ => {}
                }
            }
            p
        }))
    }
}
