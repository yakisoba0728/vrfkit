//! Values written by the table compiler. All group and field handles are zero based.

use crate::{BuildMask, DeclarationKey, DeclarationKind};

/// Scalar representation. Quantization carries its divisor and codes their bit width.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Kind {
    Flag,
    I32,
    U32,
    Word,
    I64,
    U64,
    F32,
    F64,
    NetGuid,
    Packed,
    Name,
    AttributePath,
    String,
    TaggedString,
    Subject,
    UniqueSubject,
    Text,
    Vector,
    Quantized(u32),
    Triple,
    Rotation,
    Normal,
    Code(u8),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Resize {
    RequireEdits,
    AllowDoubleZero,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Layout {
    Scalar(Kind),
    Array(Resize),
    Empty,
    Opaque,
    FalliblePoint,
}

/// The supporting parameter declaration can belong to a base class.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Argument {
    pub function_checksum: u32,
    pub group: &'static str,
    pub handle: u32,
    pub slots: u32,
}

/// Evidence obtained from one packet. The receiver is the actual property
/// or outer function on the wire. A function also needs its inherited
/// parameter declaration and the size of that parameter group.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LiveBinding<'a> {
    pub receiver: DeclarationKey<'a>,
    pub slots: u32,
    pub parameter: Option<(DeclarationKey<'a>, u32)>,
    pub row_name: &'a str,
    pub actor: u32,
    pub object: Option<u32>,
}

impl<'a> LiveBinding<'a> {
    pub const fn field(self) -> DeclarationKey<'a> {
        match self.parameter {
            Some((field, _)) => field,
            None => self.receiver,
        }
    }

    pub fn owns(self, component: bool) -> bool {
        self.actor != 0
            && match self.object {
                Some(id) => component && id != 0 && id != self.actor,
                None => !component,
            }
    }
}

/// The receiver handle and the actual field handle are distinct on RPCs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Binding {
    pub receiver: &'static str,
    pub name: &'static str,
    pub compatible_checksum: u32,
    pub component: bool,
    pub handle: u32,
    pub slots: u32,
    pub argument: Option<Argument>,
    pub coverage: BuildMask,
    pub layout: Layout,
}

impl Binding {
    pub const fn field_handle(&self) -> u32 {
        match self.argument {
            Some(a) => a.handle,
            None => self.handle,
        }
    }

    pub const fn field_group(&self) -> &'static str {
        match self.argument {
            Some(a) => a.group,
            None => self.receiver,
        }
    }

    pub fn field_name(&self) -> &'static str {
        self.name
            .split_once('.')
            .map_or(self.name, |(_, name)| name)
    }

    pub const fn kind(&self) -> Option<Kind> {
        match self.layout {
            Layout::Scalar(kind) => Some(kind),
            _ => None,
        }
    }

    /// Match the physical declaration. Callers also check the receiving group,
    /// slot counts, ownership and the enclosing function in their packet schema.
    pub fn matches(&self, key: DeclarationKey<'_>) -> bool {
        key.handle() == self.field_handle()
            && key.crc() == self.compatible_checksum
            && key.group() == self.field_group()
            && match self.argument {
                Some(_) => {
                    key.kind() == DeclarationKind::Parameter
                        && super::parameter_name(
                            key.name(),
                            self.field_name(),
                            self.compatible_checksum,
                        )
                }
                None => key.kind() == DeclarationKind::Property && key.name() == self.name,
            }
    }

    /// Two status declarations also require the adjacent
    /// counter field. Check the returned key against the live schema.
    pub fn counter(&self) -> Option<DeclarationKey<'static>> {
        let crc = match self.compatible_checksum {
            2_280_432_031 => 3_423_010_364,
            3_401_222_917 => 1_827_127_373,
            _ => return None,
        };
        DeclarationKey::new(
            self.receiver,
            "Counter",
            self.handle.checked_add(1)?,
            crc,
            DeclarationKind::Property,
        )
    }

    pub fn matches_live(&self, live: LiveBinding<'_>) -> bool {
        let outer = live.receiver;
        if !live.owns(self.component)
            || self.receiver != outer.group()
            || self.handle != outer.handle()
            || self.slots != live.slots
            || !self.matches(live.field())
        {
            return false;
        }
        match (self.argument, live.parameter) {
            (None, None) => live.row_name == self.name,
            (Some(arg), Some((field, slots))) => {
                outer.kind() == DeclarationKind::Function
                    && outer.crc() == arg.function_checksum
                    && self
                        .name
                        .split_once('.')
                        .is_some_and(|(name, _)| name == outer.name())
                    && live.row_name.split_once('.') == Some((outer.name(), field.name()))
                    && slots == arg.slots
            }
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Body {
    ZeroBits,
    Omitted,
    Parameters,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ParameterGroup {
    pub path: &'static str,
    pub slots: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ParameterKind {
    Scalar(Kind),
    Array,
    Enum(u8),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Parameter {
    pub group: &'static str,
    pub slots: u32,
    pub handle: u32,
    pub name: &'static str,
    pub compatible_checksum: u32,
    pub kind: ParameterKind,
    pub coverage: BuildMask,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Method {
    pub receiver: &'static str,
    pub name: &'static str,
    pub handle: u32,
    pub compatible_checksum: u32,
    pub slots: u32,
    pub component: bool,
    pub parameters: Option<ParameterGroup>,
    pub body: Body,
    pub transmitted: u64,
    pub coverage: BuildMask,
}

fn bits(mut handles: u64) -> impl Iterator<Item = u32> {
    std::iter::from_fn(move || {
        if handles == 0 {
            return None;
        }
        let h = handles.trailing_zeros();
        handles &= handles - 1;
        Some(h)
    })
}

impl Method {
    /// Only handles that are transmitted for this particular call shape.
    pub fn handles(&self) -> impl Iterator<Item = u32> + use<> {
        bits(self.transmitted)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Member {
    pub root: u32,
    pub parent: u32,
    pub relative_handle: u32,
    pub compatible_checksum: u32,
    pub name: &'static str,
    pub spelling_crc: Option<u32>,
    pub layout: Layout,
    pub repeated_type: Option<&'static str>,
    pub enum_width: Option<u8>,
    pub coverage: BuildMask,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResizeRule {
    pub compatible_checksum: u32,
    pub coverage: BuildMask,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Spelling {
    pub compatible_checksum: u32,
    pub spelling_crc: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GroundKind {
    Id,
    Active,
    Status,
    Segments,
    Begin,
    End,
    Points,
    Point,
    Ceilings,
    PointCeiling,
    Distances,
    PointDistance,
    Junctions,
    X,
    Y,
    TravelDistance,
    Ceiling,
    Floor,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ground {
    pub slots: u32,
    pub handle: u32,
    pub name: &'static str,
    pub compatible_checksum: u32,
    pub kind: GroundKind,
    pub coverage: BuildMask,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GroundSource {
    pub receiver: &'static str,
    pub handle: u32,
    pub slots: u32,
    pub coverage: BuildMask,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Label {
    pub compatible_checksum: u32,
    pub raw: u32,
    pub observed_behavior: &'static str,
    pub coverage: BuildMask,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RewardShape {
    pub name: &'static str,
    /// Source, grant strategy, and reward words 1, 4 and 5 in the same edit.
    pub key: [u32; 5],
    pub coverage: BuildMask,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InstanceSource {
    Component,
    Nested,
    Actor,
    Level,
    Placed,
    MapTargeting,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Instance {
    pub name: &'static str,
    pub source: InstanceSource,
    pub context: &'static str,
}

impl Instance {
    /// Placed actors must include a complete, uppercase placement suffix.
    pub fn matches_name(&self, name: &str) -> bool {
        if self.source != InstanceSource::Placed {
            return self.name == name;
        }
        let Some((base, rest)) = name.split_once("_UAID_") else {
            return false;
        };
        let Some((hex, number)) = rest.split_once('_') else {
            return false;
        };
        base == self.name
            && hex.len() == 18
            && number.len() == 10
            && hex
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_lowercase())
            && number.bytes().all(|b| b.is_ascii_digit())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InstanceMethod {
    pub instance: Instance,
    pub receiver: &'static str,
    pub slots: u32,
    pub handle: u32,
    pub name: &'static str,
    pub compatible_checksum: u32,
    pub parameters: Option<ParameterGroup>,
    pub body: Body,
    pub transmitted: u64,
    pub coverage: BuildMask,
}

impl InstanceMethod {
    pub fn handles(&self) -> impl Iterator<Item = u32> + use<> {
        bits(self.transmitted)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InstanceParameter {
    pub group: &'static str,
    pub slots: u32,
    pub handle: u32,
    pub name: &'static str,
    pub compatible_checksum: u32,
    pub layout: Layout,
    pub parent: Option<u32>,
    pub spelling_crc: Option<u32>,
    pub coverage: BuildMask,
}

impl InstanceParameter {
    /// A repeated vector needs the parent's element declaration in addition
    /// to the member's own name and checksum.
    pub const fn repeated_type(&self) -> Option<&'static str> {
        match self.compatible_checksum {
            3_965_480_401 => Some("FVector"),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InstanceProperty {
    pub instance: Instance,
    pub support: &'static str,
    pub slots: u32,
    /// Pairs of support handle and checksum, in strictly increasing handle order.
    pub fields: &'static [(u32, u32)],
    pub coverage: BuildMask,
}

impl InstanceProperty {
    pub fn value(&self, handle: u32) -> Option<&'static InstanceValue> {
        let index = self
            .fields
            .binary_search_by_key(&handle, |pair| pair.0)
            .ok()?;
        super::instance_value(self.fields[index].1)
    }
}

/// A single anonymous write and its supporting declaration. The checksum
/// remains evidence about the support group, never the unnamed source row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InstanceBinding {
    pub group: &'static InstanceProperty,
    pub handle: u32,
    pub value: &'static InstanceValue,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InstanceValue {
    pub compatible_checksum: u32,
    pub name: &'static str,
    pub spelling_crc: Option<u32>,
    pub layout: Layout,
    pub child_checksum: Option<u32>,
    pub child_type: Option<&'static str>,
    pub widths: &'static [u32],
}
