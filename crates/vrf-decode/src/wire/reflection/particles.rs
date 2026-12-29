#![forbid(unsafe_code)]

use super::{ArrayUpdate, MemberValue, Name, Value};
use crate::{
    FRotator, FVector,
    wire::enums::{Code, particle_time_dilation, particle_variant},
};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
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

pub(super) fn verifies(parent: u32, relative: u32, name: &str, crc: u32) -> bool {
    let Some(sig) = particle_time_dilation(parent) else {
        return true;
    };
    let ty = match relative {
        1 => "TSoftObjectPtr<UParticleSystem>",
        2 | 8 | 10 | 19..=24 => "bool",
        3 => "FString",
        4 => "FName",
        5 => "FVector",
        6 => "FRotator",
        7 => return true,
        9 => "int32",
        25 => "float",
        26 => return particle_variant(parent).is_some_and(|v| v.compatible_checksum == crc),
        27 => return sig.compatible_checksum == crc,
        _ => return false,
    };
    vrf_data::property_checksum(name, ty, sig.parent) == Some(crc)
}

impl ArrayUpdate {
    pub fn particles(&self) -> Option<impl ExactSizeIterator<Item = Particle<'_>>> {
        let crc = self.binding.compatible_checksum;
        let variant = particle_variant(crc)?;
        let time = particle_time_dilation(crc)?;
        let h = self.binding.field_handle();
        Some(self.delta.edits.iter().map(move |edit| {
            let mut p = Particle {
                index: edit.index,
                ..Default::default()
            };
            for m in &edit.members {
                let MemberValue::Scalar(v) = &m.value else {
                    continue;
                };
                let Some(offset) = m.field.handle.checked_sub(h) else {
                    continue;
                };
                match (offset, v) {
                    (1, Value::String(path)) => p.asset = Some(path),
                    (3, Value::String(slot)) => p.attachment_slot = Some(slot),
                    (4, Value::Name(name)) => p.attach_point = Some(name),
                    (5, Value::Vector(pos)) => p.location_offset = Some(*pos),
                    (6, Value::Rotation(rot)) => p.rotation_offset = Some(*rot),
                    (7, Value::Code(code)) => p.mirroring_ignore_type = Some(*code),
                    (9, Value::I32(order)) => p.sort_priority = Some(*order),
                    (25, Value::F32(delay)) => p.hide_time_after_fire = Some(*delay),
                    (26, Value::Code(n)) => {
                        p.variant = Some(Code {
                            signature: variant,
                            value: *n,
                        })
                    }
                    (27, Value::Code(n)) => {
                        p.time_dilation = Some(Code {
                            signature: time,
                            value: *n,
                        })
                    }
                    (slot, Value::Flag(flag)) => {
                        let target = match slot {
                            2 => &mut p.equippable_attachment,
                            8 => &mut p.first_person,
                            10 => &mut p.attach_to_camera,
                            19 => &mut p.hide_on_fire,
                            20 => &mut p.hide_on_equip,
                            21 => &mut p.hide_on_reload,
                            22 => &mut p.hide_on_idle,
                            23 => &mut p.hide_on_ads,
                            24 => &mut p.hide_on_inspect,
                            _ => continue,
                        };
                        *target = Some(*flag);
                    }
                    _ => {}
                }
            }
            p
        }))
    }
}
