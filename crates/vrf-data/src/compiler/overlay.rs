//! Exact descriptors beyond the empirical reflection tables. Shared layouts are
//! expanded only for the listed classes. No prefix rule runs on replay data.

use crate::field::{
    FIELD_TYPES, FieldType, FieldType::*, RotatorQuantization::*, VectorQuantization::*,
};
use std::collections::BTreeMap;
use std::fmt::Write;

const MOVEMENT: FieldType = RepMovement {
    rotation: ByteComponents,
    location: RoundWholeNumber,
};
const PRECISE: FieldType = RepMovement {
    rotation: ShortComponents,
    location: RoundTwoDecimals,
};
const HUNDREDTHS: FieldType = VectorNetQuantize { scale: 100 };
const WHOLE: FieldType = VectorNetQuantize { scale: 1 };
const FOUR_BITS: FieldType = SerializedInt { max: 16 };
const PING: FieldType = SerializedInt { max: 65536 };

#[derive(Default)]
struct Overlay {
    entries: BTreeMap<(String, &'static str), FieldType>,
    handles: BTreeMap<(String, u32), &'static str>,
    scoped: BTreeMap<(&'static str, String, u32), FieldType>,
    checksums: BTreeMap<u32, FieldType>,
}

impl Overlay {
    fn add(&mut self, group: &str, name: &'static str, ty: FieldType) {
        let old = self.entries.insert((group.to_owned(), name), ty);
        assert!(old.is_none(), "duplicate overlay field {group} {name}");
    }

    fn handle(&mut self, group: &str, h: u32, name: &'static str) {
        let old = self.handles.insert((group.to_owned(), h), name);
        assert!(old.is_none(), "duplicate overlay handle {group} {h}");
    }

    fn scope(&mut self, group: &str, name: &'static str, crc: u32, ty: FieldType) {
        let old = self.scoped.insert((name, group.to_owned(), crc), ty);
        assert!(old.is_none(), "duplicate scoped type {group} {name} {crc}");
    }
}

fn game(package: &str) -> String {
    let (asset, suffix) = if let Some((asset, method)) = package.split_once(':') {
        (asset, format!(":{method}"))
    } else if let Some(asset) = package.strip_suffix("_ClassNetCache") {
        (asset, "_ClassNetCache".into())
    } else {
        (package, String::new())
    };
    let leaf = asset.rsplit('/').next().unwrap();
    format!("/Game/{asset}.{leaf}_C{suffix}")
}

fn character(package: &str) -> String {
    game(&format!("Characters/{package}"))
}

fn native(name: &str) -> String {
    format!("/Script/ShooterGame.{name}")
}

macro_rules! fields {
    ($db:expr, $group:expr; $($ty:expr => $($name:literal),+);+ $(;)?) => {{
        let group = &$group;
        $($($db.add(group, $name, $ty);)+)+
    }};
}

mod blueprints;
mod checksums;
mod components;
mod scoped;

fn descriptor(ty: FieldType) -> usize {
    FIELD_TYPES
        .iter()
        .position(|&x| x == ty)
        .expect("catalog field type")
}

pub(super) fn emit() -> String {
    let mut data = Overlay::default();
    blueprints::register(&mut data);
    components::register(&mut data);
    scoped::register(&mut data);
    checksums::register(&mut data);
    let mut out = String::from("pub static ENTRIES: &[OverlayEntry] = &[\n");
    for ((group, name), ty) in &data.entries {
        writeln!(
            out,
            "OverlayEntry {{group_path:{group:?},field_name:{name:?},field_type:FIELD_TYPES[{}]}},",
            descriptor(*ty)
        )
        .unwrap();
    }
    out.push_str("];\npub static HANDLES: &[OverlayHandleEntry] = &[\n");
    for ((group, handle), name) in data.handles {
        assert!(
            data.entries.contains_key(&(group.clone(), name)),
            "handle without descriptor"
        );
        writeln!(
            out,
            "OverlayHandleEntry {{group_path:{group:?},handle:{handle},field_name:{name:?}}},"
        )
        .unwrap();
    }
    out.push_str("];\npub static SCOPED: &[ScopedType] = &[\n");
    for ((name, group, crc), ty) in data.scoped {
        writeln!(out,"ScopedType {{field_name:{name:?},group_path:{group:?},compatible_checksum:{crc},field_type:FIELD_TYPES[{}]}},",descriptor(ty)).unwrap();
    }
    out.push_str("];\npub static CHECKSUMS: &[(u32,FieldType)] = &[\n");
    for (crc, ty) in data.checksums {
        writeln!(out, "({crc},FIELD_TYPES[{}]),", descriptor(ty)).unwrap();
    }
    out.push_str("];\n");
    out
}
