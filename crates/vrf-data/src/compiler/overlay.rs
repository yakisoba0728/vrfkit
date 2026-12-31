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

struct Scoped {
    ty: FieldType,
    projection: Option<Projection>,
}

enum Projection {
    RecordsOnly,
    Checked { slot: Option<u32>, raw: bool },
}

#[derive(Default)]
struct Overlay {
    entries: BTreeMap<(String, &'static str), FieldType>,
    handles: BTreeMap<(String, u32), &'static str>,
    scoped: BTreeMap<(&'static str, String, u32), Scoped>,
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
        self.scoped_type(group, name, crc, ty, None);
    }

    fn scoped_type(
        &mut self,
        group: &str,
        name: &'static str,
        crc: u32,
        ty: FieldType,
        projection: Option<Projection>,
    ) {
        let old = self
            .scoped
            .insert((name, group.to_owned(), crc), Scoped { ty, projection });
        assert!(old.is_none(), "duplicate scoped type {group} {name} {crc}");
    }

    // These descriptors are not attempted by the diagnostic reader.
    fn record_only(&mut self, group: &str, name: &'static str, crc: u32, ty: FieldType) {
        self.scoped_type(group, name, crc, ty, Some(Projection::RecordsOnly));
    }

    // Row projections extend the scalar catalog without changing the
    // count-only diagnostic vocabulary. They may never replace a typed field.
    fn project(
        &mut self,
        group: &str,
        name: &'static str,
        crc: u32,
        ty: FieldType,
        slot: Option<u32>,
    ) {
        let raw = match self.entries.remove(&(group.to_owned(), name)) {
            Some(Raw) => true,
            None => false,
            Some(_) => panic!("projection shadows an overlay field {group} {name}"),
        };
        self.scoped_type(
            group,
            name,
            crc,
            ty,
            Some(Projection::Checked { slot, raw }),
        );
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

mod abilities;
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

pub(super) fn emit(strings: &mut super::Strings) -> String {
    let mut data = Overlay::default();
    blueprints::register(&mut data);
    components::register(&mut data);
    scoped::register(&mut data);
    abilities::register(&mut data);
    checksums::register(&mut data);
    // Both tables are ordered by group. Include scoped-only groups too,
    // so a prepared lookup can retain the exact group for CRC matching.
    let mut groups = BTreeMap::<&str, (usize, usize)>::new();
    for (group, _) in data.entries.keys() {
        groups.entry(group).or_default().0 += 1;
    }
    for (group, _) in data.handles.keys() {
        groups.entry(group).or_default().1 += 1;
    }
    for (_, group, _) in data.scoped.keys() {
        groups.entry(group).or_default();
    }
    let mut out = format!("static GROUPS: [PackedGroup;{}] = [\n", groups.len());
    let (mut i, mut j) = (0, 0);
    for (group, (names, handles)) in groups {
        writeln!(
            out,
            "PackedGroup {{path:{}, names:SliceRef({i},{}), handles:SliceRef({j},{})}},",
            strings.intern(group),
            i + names,
            j + handles
        )
        .unwrap();
        i += names;
        j += handles;
    }
    writeln!(
        out,
        "];\nstatic ENTRIES_DATA: [PackedEntry;{}] = [",
        data.entries.len()
    )
    .unwrap();
    for ((group, name), ty) in &data.entries {
        writeln!(
            out,
            "PackedEntry {{group_path:{},field_name:{},field_type:FIELD_TYPES[{}]}},",
            strings.intern(group),
            strings.intern(name),
            descriptor(*ty)
        )
        .unwrap();
    }
    writeln!(
        out,
        "];\nstatic HANDLES_DATA: [PackedHandle;{}] = [",
        data.handles.len()
    )
    .unwrap();
    for ((group, handle), name) in data.handles {
        assert!(
            data.entries.contains_key(&(group.clone(), name)),
            "handle without descriptor"
        );
        writeln!(
            out,
            "PackedHandle {{group_path:{},handle:{handle},field_name:{}}},",
            strings.intern(&group),
            strings.intern(name)
        )
        .unwrap();
    }
    writeln!(
        out,
        "];\nstatic SCOPED_DATA: [PackedScoped;{}] = [",
        data.scoped.len()
    )
    .unwrap();
    for ((name, group, crc), Scoped { ty, projection }) in data.scoped {
        if projection.is_some() {
            assert!(ty.is_typed() && !data.checksums.contains_key(&crc));
            assert!(!data.entries.contains_key(&(group.clone(), name)));
        }
        let (slot, base, records_only) = match projection {
            None => (None, "None", false),
            Some(Projection::RecordsOnly) => (None, "None", true),
            Some(Projection::Checked { slot, raw }) => {
                let base = if raw {
                    "Some(ProjectionBase::Raw)"
                } else {
                    "Some(ProjectionBase::Unlisted)"
                };
                (slot, base, false)
            }
        };
        writeln!(
            out,
            "PackedScoped {{field_name:{},group_path:{},compatible_checksum:{crc},field_type:FIELD_TYPES[{}],slot:{slot:?},projection_base:{base},records_only:{records_only}}},",
            strings.intern(name), strings.intern(&group), descriptor(ty)
        ).unwrap();
    }
    out.push_str("];\npub static CHECKSUMS: &[(u32,FieldType)] = &[\n");
    for (crc, ty) in data.checksums {
        writeln!(out, "({crc},FIELD_TYPES[{}]),", descriptor(ty)).unwrap();
    }
    out.push_str("];\n");
    out
}
