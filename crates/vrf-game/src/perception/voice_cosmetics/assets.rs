#![forbid(unsafe_code)]

//! Only pass through static game packages and matching generated classes.
//! A loose substring check would count RemoteBees as an emote.
use super::CosmeticCategory::{self, *};
use vrf_records::PacketSchema;

fn package_leaf(package: &str) -> Option<&str> {
    let path = package.strip_prefix("/Game/")?;
    (path.len() <= 512
        && path.split('/').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        }))
    .then_some(())?;
    path.rsplit('/').next()
}

pub(super) fn selection(
    schema: PacketSchema<'_>,
    id: u32,
    buddy: bool,
) -> Option<(CosmeticCategory, &str)> {
    let (name, Some(parent)) = schema.guid(id)? else {
        return None;
    };
    let (package, None) = schema.guid(parent)? else {
        return None;
    };
    let leaf = package_leaf(package)?;
    if id & parent & 1 == 0
        || !leaf.ends_with("_PrimaryAsset")
        || name.strip_prefix("Default__")?.strip_suffix("_C")? != leaf
    {
        return None;
    }
    let category = if buddy && package.starts_with("/Game/Equippables/Buddies/") {
        Buddy
    } else if !buddy && package.starts_with("/Game/Equippables/Melee/") {
        MeleeSkin
    } else if !buddy && package.starts_with("/Game/Equippables/Guns/") {
        WeaponSkin
    } else {
        return None;
    };
    Some((category, package))
}

pub(super) fn class(path: &str) -> Option<CosmeticCategory> {
    let (package, class) = path.split_once('.')?;
    let leaf = package_leaf(package)?;
    if class.strip_suffix("_C")? != leaf {
        return None;
    }
    let root = package.strip_prefix("/Game/")?;
    let item = root.strip_prefix("Equippables/").unwrap_or(root);
    if item.starts_with("Finishers/") || (leaf.starts_with("FXC_") && leaf.contains("_Finisher")) {
        Some(Finisher)
    } else if item.starts_with("Melee/") && leaf.starts_with("Melee_") && leaf.contains("_Skin") {
        Some(MeleeSkin)
    } else if item.starts_with("Guns/") && leaf.contains("_Skin") {
        Some(WeaponSkin)
    } else if item.starts_with("Buddies/") || leaf.starts_with("GunBuddy_") {
        Some(Buddy)
    } else if item.starts_with("Sprays/")
        || leaf.starts_with("Spray_")
        || leaf.starts_with("FXC_Spray_")
    {
        Some(Spray)
    } else if item.starts_with("Flex/") || leaf.starts_with("Flex_") {
        Some(Flex)
    } else if item.starts_with("Emotes/") || leaf.starts_with("Emote_") {
        Some(Emote)
    } else if leaf.starts_with("Inspect_") {
        Some(Other)
    } else {
        None
    }
}
