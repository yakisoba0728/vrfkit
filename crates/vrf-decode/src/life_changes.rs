#![forbid(unsafe_code)]

//! Life section changes share their four-member envelope with temporary
//! death and downed notifications. The latter narrow the allowed handles,
//! reference widths and value ranges.

use crate::strict;
use vrf_base::{Cursor, Fault};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Layout {
    Section = 0,
    BySection = 1,
    Damage = 9,
    DamageWithIcon = 10,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Change {
    pub component_net_guid: u32,
    pub life_result: f32,
    pub delta_life: f32,
    pub alive_after_change: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] Fault),
    #[error("invalid life-change window or unconsumed bits")]
    Window,
    #[error("unexpected life-change count, index, handle, width or terminator")]
    Layout,
    #[error("invalid life-change reference or non-finite value")]
    Value,
}

impl Layout {
    pub const fn parent(self) -> u8 {
        self as u8
    }

    pub fn decode(self, raw: &[u8], bits: u32) -> Result<Vec<Change>, Error> {
        let r = strict::window(raw, bits, Error::Window)?;
        strict::array(r, 1..=4, Error::Layout, Error::Window, |r, _, _| {
            read_change(r, self.parent(), false, Error::Layout, Error::Value)
        })
    }
}

pub(crate) fn read_change<E: From<Fault> + Clone>(
    r: &mut Cursor<'_>,
    parent: u8,
    notification: bool,
    layout: E,
    value: E,
) -> Result<Change, E> {
    let parent = u32::from(parent);
    strict::small(r, parent + 2, layout.clone())?;
    let width = r.read_u8()?;
    if !matches!(width, 16 | 32 | 48 | 64 | 80) || (notification && !matches!(width, 32 | 48)) {
        return Err(layout);
    }
    let component_net_guid = strict::exact(r.sub_reader(u64::from(width / 2))?, value.clone())?;
    if notification && component_net_guid & 1 != 0 {
        return Err(value);
    }
    let mut fields = [0.; 2];
    for (offset, slot) in fields.iter_mut().enumerate() {
        strict::small(r, parent + 3 + offset as u32, layout.clone())?;
        strict::small(r, 32, layout.clone())?;
        *slot = r.read_f32()?;
        if !slot.is_finite() {
            return Err(value);
        }
    }
    strict::small(r, parent + 5, layout.clone())?;
    strict::small(r, 1, layout.clone())?;
    let alive_after_change = r.read_bit()?;
    strict::small(r, 0, layout)?;
    Ok(Change {
        component_net_guid,
        life_result: fields[0],
        delta_life: fields[1],
        alive_after_change,
    })
}
