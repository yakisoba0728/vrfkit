#![forbid(unsafe_code)]

//! Measured assist profiles on base and point damage notifications.

use crate::{BuildId, strict};
use vrf_base::{Cursor, Fault};
use vrf_data::{AssistFields, AssistLayout};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Route {
    Base,
    Point,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Equippable {
    Instance(u32),
    Class(u32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Assist {
    pub assist_type: u8,
    pub player_state_net_guid: u32,
    pub equippable: Option<Equippable>,
    pub tag_index: Option<u16>,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] Fault),
    #[error("unmeasured assist list build or route")]
    Scope,
    #[error("invalid assist length, padding or residual bits")]
    Window,
    #[error("unexpected assist count, index, handle, width or terminator")]
    Layout,
    #[error("invalid assist value or reference")]
    Value,
}

type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Layout(AssistLayout);

pub fn decode(raw: &[u8], bits: u32, branch: &str, route: Route) -> Result<Vec<Assist>> {
    Layout::for_branch(branch)
        .ok_or(Error::Scope)?
        .decode(raw, bits, route)
}

fn reference(r: &mut Cursor<'_>, h: u32) -> Result<u32> {
    strict::small(r, h + 1, Error::Layout)?;
    let width = r.read_u8()?;
    if width & 1 != 0 {
        return Err(Error::Layout);
    }
    strict::exact(r.sub_reader(u64::from(width >> 1))?, Error::Window)
}

impl Layout {
    pub fn for_branch(branch: &str) -> Option<Self> {
        BuildId::for_branch(branch)?.damage_assists().map(Self)
    }
    pub const fn parent(self, route: Route) -> u8 {
        match route {
            Route::Base => self.0.base as u8,
            Route::Point => self.0.point as u8,
        }
    }
    pub const fn member_count(self) -> u8 {
        self.0.member_count() as u8
    }

    pub fn decode(self, raw: &[u8], bits: u32, route: Route) -> Result<Vec<Assist>> {
        if route == Route::Base && !self.0.base_measured {
            return Err(Error::Scope);
        }
        let r = strict::window(raw, bits, Error::Window)?;
        let h = u32::from(self.parent(route));
        strict::array(r, 1..=4, Error::Layout, Error::Window, |r, seen, _| {
            self.item(r, h, seen)
        })
    }

    fn item(self, r: &mut Cursor<'_>, h: u32, seen: &[Assist]) -> Result<Assist> {
        strict::small(r, h + 2, Error::Layout)?;
        strict::small(r, 5, Error::Layout)?;
        let assist_type = r.read_bits(5)? as u8;
        let player_state_net_guid = reference(r, h + 2)?;
        if !(1..=15).contains(&assist_type)
            || player_state_net_guid == 0
            || player_state_net_guid & 1 != 0
            || seen
                .iter()
                .any(|p| p.player_state_net_guid == player_state_net_guid)
        {
            return Err(Error::Value);
        }
        let equippable = if self.0.fields == AssistFields::Player {
            None
        } else {
            let id = reference(r, h + 3)?;
            let instance = self.0.fields == AssistFields::Instance;
            if id != 0 && (id & 1 == 0) != instance {
                return Err(Error::Value);
            }
            Some(if instance {
                Equippable::Instance(id)
            } else {
                Equippable::Class(id)
            })
        };
        let tag_index = if self.0.fields == AssistFields::Tagged {
            let tag = reference(r, h + 4)?;
            if tag == 0 {
                return Err(Error::Value);
            }
            Some(u16::try_from(tag).map_err(|_| Error::Value)?)
        } else {
            None
        };
        strict::small(r, 0, Error::Layout)?;
        Ok(Assist {
            assist_type,
            player_state_net_guid,
            equippable,
            tag_index,
        })
    }
}
