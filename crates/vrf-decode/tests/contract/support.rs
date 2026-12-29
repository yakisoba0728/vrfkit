#![forbid(unsafe_code)]

use vrf_base::Cursor;
use vrf_records::{FieldRecord, FieldValue, Registry};
use vrf_testkit::{BitBuf, BitWrite, frame::Frame, schema::Snapshot};

pub const RELEASE: &str = "++Ares-Core+release-13.11";

pub fn registry(schema: Snapshot) -> Registry {
    let frame = Frame::new(1.).schema(&schema).encode();
    let mut r = Cursor::new(&frame);
    r.take(64).unwrap();
    let mut registry = Registry::new();
    registry.apply(&mut r).unwrap();
    registry
}

pub fn row(path: &str, h: u32, label: &str, crc: u32, b: &BitBuf) -> FieldRecord {
    let (raw, bit_count) = b.finish();
    FieldRecord {
        time_ms: 4500,
        packet_id: 7,
        channel_index: 4,
        actor_net_guid: 66,
        object_net_guid: None,
        group_path: path.into(),
        handle: h,
        field_name: Some(label.into()),
        compatible_checksum: Some(crc),
        bit_count,
        raw_bits: Some(raw.into()),
        value: FieldValue::None,
    }
}

use vrf_data::{
    DeclarationKind,
    routes::{Group as Family, Requirement},
};
use vrf_decode::{BuildId, Route, Scope};
use vrf_testkit::schema::{ExportField, Group, Guid};

/// Construct a sparse live schema from a chosen profile. Tests can then
/// replace individual physical slots without changing the candidate rows.
pub struct Plan {
    pub build: BuildId,
    pub route: Route,
    pub source: &'static str,
    pub root: &'static Requirement,
    pub declarations: Vec<&'static Requirement>,
    pub snapshot: Snapshot,
}

impl Plan {
    pub fn new(route: Route) -> Self {
        Self::for_version("13.11", route)
    }
    pub fn for_version(version: &str, route: Route) -> Self {
        let build = BuildId::for_version(version).unwrap();
        let plan = route.admission(build, Scope::Main);
        let root = &plan.required[0];
        let source = match root.group {
            Family::Exact(group) => group,
            Family::Gun => "/Game/Equippables/Guns/Example.Example_C",
            Family::Voice => {
                "/Game/Audio/VOComponent/TestVOComponent.TestVOComponent_C_ClassNetCache"
            }
            Family::CharacterExceptMage => "/Game/Characters/Test/Test_PC.Test_PC_C_ClassNetCache",
        };
        let mut snapshot = Snapshot::default();
        let mut declarations = Vec::new();
        for key in plan
            .required
            .iter()
            .chain(plan.watch)
            .filter(|k| k.alternative == 0 || k.alternative == root.alternative)
        {
            let path = match key.group {
                Family::Exact(s) => s,
                _ => source,
            };
            let groups = &mut snapshot.groups;
            let index = groups
                .iter()
                .position(|g| g.path == path)
                .unwrap_or_else(|| {
                    let index = groups.len();
                    let slots = plan
                        .groups
                        .iter()
                        .find(|r| r.path == path)
                        .and_then(|g| g.slots)
                        .unwrap_or(128);
                    groups.push(Group::new(1 + index as u32, path, slots));
                    index
                });
            assert!(
                groups[index]
                    .fields
                    .insert(key.handle, ExportField::new(key.handle, key.name, key.crc))
                    .is_none()
            );
            declarations.push(key);
        }
        Self {
            build,
            route,
            source,
            root,
            declarations,
            snapshot,
        }
    }
    pub fn bound(&mut self, object: u32, owner: u32, name: &str) {
        self.snapshot.guids.push(Guid::new(object, owner, name));
    }
    pub fn field(&self, bits: &BitBuf) -> FieldRecord {
        row(
            self.source,
            self.root.handle,
            self.root.name,
            self.root.crc,
            bits,
        )
    }
    pub fn arg(&self, h: u32, bits: &BitBuf) -> FieldRecord {
        let p = self
            .declarations
            .iter()
            .find(|p| p.kind == DeclarationKind::Parameter && p.handle == h)
            .unwrap();
        row(
            self.source,
            self.root.handle,
            &format!("{}.{}", self.root.name, p.name),
            p.crc,
            bits,
        )
    }
    pub fn params(&self) -> Option<&'static str> {
        let p = self
            .declarations
            .iter()
            .find(|p| p.kind == DeclarationKind::Parameter)?;
        let Family::Exact(path) = p.group else {
            panic!()
        };
        Some(path)
    }
    pub fn live(&self) -> Registry {
        registry(self.snapshot.clone())
    }
}
