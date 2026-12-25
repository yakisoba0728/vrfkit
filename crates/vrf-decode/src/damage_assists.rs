//! Exact `AssistsList` arrays on the two damage notification RPCs.
//!
//! Supply the complete parameter window, after checking the function and
//! member declarations. For example, `AssistingEquippable` changed to
//! `AssistingEquippableClass` in 12.04 without adding a member. A successful
//! structural parse alone cannot identify which role a null reference has.
//! The caller resolves NetGUIDs and tag indices within the source population.

use crate::wire::{is_zero_padded, read_minimal_packed};
use vrf_bitio::{BitError, BitReader};

#[cfg(test)]
mod tests;

/// The two functions have different parameter handles throughout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// `MulticastNotifyDamage_Base`
    Base,
    /// `MulticastNotifyDamage_Point`
    Point,
}

/// A transmitted reference. Zero in either variant means explicitly null.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Equippable {
    /// Dynamic actor NetGUID, 12.01 through 12.03.
    Instance(u32),
    /// Class NetGUID in the registry, from 12.04.
    Class(u32),
}

/// One entry in wire order. Do not infer an equippable or tag on older builds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Assist {
    /// Five-bit value, also observed in the separate combat report.
    pub assist_type: u8,
    /// The assisting player state, distinct from a pawn and a player ID.
    pub player_state_net_guid: u32,
    /// `None` if this layout has no equippable field.
    pub equippable: Option<Equippable>,
    /// Raw index in `NetworkGameplayTagNodeIndex`. The value 65535 has no
    /// declaration in this role. `None` denotes a layout without this field.
    pub tag_index: Option<u16>,
}

/// An error invalidates the complete parameter, including earlier elements.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] BitError),
    #[error("unmeasured assist list build or route")]
    Scope,
    #[error("invalid assist length, padding or residual bits")]
    Window,
    #[error("unexpected assist count, index, handle, width or terminator")]
    Layout,
    #[error("invalid assist value or reference")]
    Value,
}

#[derive(Clone, Copy)]
enum Fields {
    Player,
    Instance,
    Class,
    Tagged,
}

fn layout(branch: &str, route: Route) -> Result<(u8, Fields), Error> {
    let version = branch
        .strip_prefix("++Ares-Core+release-")
        .ok_or(Error::Scope)?;
    if route == Route::Base && matches!(version, "11.09" | "12.05" | "13.08" | "13.09") {
        return Err(Error::Scope);
    }
    let (point_handle, fields) = match version {
        "11.06" | "11.07" | "11.08" | "11.09" | "11.10" | "11.11" | "12.00" => (33, Fields::Player),
        "12.01" | "12.02" | "12.03" => (33, Fields::Instance),
        "12.04" | "12.05" | "12.06" | "12.07" => (33, Fields::Class),
        "12.08" | "12.09" => (33, Fields::Tagged),
        "13.01" | "13.02" | "13.04" | "13.05" | "13.06" | "13.08" | "13.09" => (34, Fields::Tagged),
        "13.10" | "13.11" | "china-13.11" => (35, Fields::Tagged),
        _ => return Err(Error::Scope),
    };
    Ok((
        if route == Route::Base {
            point_handle - 8
        } else {
            point_handle
        },
        fields,
    ))
}

// Every count, index, handle, width and terminator here occupies exactly
// one IntPacked byte. The references and tag can use several groups.
fn small(r: &mut BitReader<'_>) -> Result<u8, Error> {
    let byte = r.read_u8()?;
    if byte & 1 != 0 {
        return Err(Error::Layout);
    }
    Ok(byte >> 1)
}

fn expect(r: &mut BitReader<'_>, value: u8) -> Result<(), Error> {
    if small(r)? != value {
        return Err(Error::Layout);
    }
    Ok(())
}

fn packed_field(r: &mut BitReader<'_>, handle: u8) -> Result<u32, Error> {
    expect(r, handle + 1)?;
    let width = small(r)?;
    let mut leaf = r.sub_reader(width.into())?;
    let value = read_minimal_packed(&mut leaf)?.ok_or(Error::Window)?;
    if !leaf.at_end() {
        return Err(Error::Window);
    }
    Ok(value)
}

/// One element after its index: kind, player, the fields this route carries
/// and the terminator. A player already in `seen` is refused before the
/// equippable and tag are read.
fn read_assist(
    r: &mut BitReader<'_>,
    parent: u8,
    fields: Fields,
    seen: &[Assist],
) -> Result<Assist, Error> {
    expect(r, parent + 2)?;
    expect(r, 5)?;
    let code = r.read_bits(5)? as u8;
    let player = packed_field(r, parent + 2)?;
    if !(1..=15).contains(&code)
        || player == 0
        || player & 1 != 0
        || seen.iter().any(|x| x.player_state_net_guid == player)
    {
        return Err(Error::Value);
    }
    let equippable = match fields {
        Fields::Player => None,
        Fields::Instance => {
            let id = packed_field(r, parent + 3)?;
            if id & 1 != 0 {
                return Err(Error::Value);
            }
            Some(Equippable::Instance(id))
        }
        Fields::Class | Fields::Tagged => {
            let id = packed_field(r, parent + 3)?;
            if id != 0 && id & 1 == 0 {
                return Err(Error::Value);
            }
            Some(Equippable::Class(id))
        }
    };
    let tag_index = if matches!(fields, Fields::Tagged) {
        let tag = packed_field(r, parent + 4)?;
        if !(1..=65535).contains(&tag) {
            return Err(Error::Value);
        }
        Some(tag as u16)
    } else {
        None
    };
    expect(r, 0)?;
    Ok(Assist {
        assist_type: code,
        player_state_net_guid: player,
        equippable,
        tag_index,
    })
}

/// Decode one present `AssistsList` from a full `replay_build` string and
/// measured RPC. An omitted array is not an encoded empty list. Keep the
/// source bits and the rejection on error.
pub fn decode(
    raw: &[u8],
    bit_count: u32,
    branch: &str,
    route: Route,
) -> Result<Vec<Assist>, Error> {
    let (parent, fields) = layout(branch, route)?;
    if !is_zero_padded(raw, bit_count) {
        return Err(Error::Window);
    }
    let mut r = BitReader::with_bit_len(raw, bit_count.into())?;
    let count = small(&mut r)?;
    if !(1..=4).contains(&count) {
        return Err(Error::Layout);
    }
    let mut result = Vec::with_capacity(count.into());
    for index in 1..=count {
        expect(&mut r, index)?;
        let assist = read_assist(&mut r, parent, fields, &result)?;
        result.push(assist);
    }
    expect(&mut r, 0)?;
    if !r.at_end() {
        return Err(Error::Window);
    }
    Ok(result)
}
