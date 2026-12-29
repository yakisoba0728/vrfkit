//! Search the small, pointer-free rows. Only a returned reference needs an
//! expanded row, so a miss never populates the cache or walks the whole table.

use super::facts::*;
use crate::{
    BuildMask,
    pool::{Packed, SliceRef, StrRef, packed},
};
use std::{cmp::Ordering, sync::OnceLock};

pub(super) struct Rows<P: Packed> {
    pub(super) data: &'static [P],
    pub(super) cache: &'static [OnceLock<P::Row>],
}

impl<P: Packed> Rows<P> {
    pub(super) fn select(
        &'static self,
        index: &'static [u16],
        compare: impl Fn(&P) -> Ordering,
    ) -> super::Matches<Self> {
        super::Matches {
            rows: self,
            ordinals: super::ordinals(self.data, index, compare).iter(),
        }
    }
}

impl<P: Packed> std::ops::Index<usize> for Rows<P> {
    type Output = P::Row;

    fn index(&self, i: usize) -> &Self::Output {
        self.cache[i].get_or_init(|| self.data[i].row())
    }
}

macro_rules! catalog {
    ($rows:ident, $data:ident, $packed:ident) => {
        pub(super) static $rows: Rows<$packed> = {
            use super::$data;
            static CACHE: [OnceLock<<$packed as Packed>::Row>; $data.len()] =
                [const { OnceLock::new() }; $data.len()];
            Rows {
                data: &$data,
                cache: &CACHE,
            }
        };
    };
}

catalog!(ANALYTICS_ROWS, ANALYTICS_DATA, PackedBinding);
catalog!(ARRAYS_ROWS, ARRAYS_DATA, PackedBinding);
catalog!(PROPERTIES_ROWS, PROPERTIES_DATA, PackedBinding);
catalog!(MEMBERS_ROWS, MEMBERS_DATA, PackedMember);
catalog!(ARGUMENTS_ROWS, ARGUMENTS_DATA, PackedParameter);
catalog!(METHODS_ROWS, METHODS_DATA, PackedMethod);
catalog!(GROUND_ROWS, GROUND_DATA, PackedGround);
catalog!(GROUND_SOURCES_ROWS, GROUND_SOURCES_DATA, PackedGroundSource);
catalog!(REWARD_SHAPES_ROWS, REWARD_SHAPES_DATA, PackedRewardShape);
catalog!(
    INSTANCE_VALUES_ROWS,
    INSTANCE_VALUES_DATA,
    PackedInstanceValue
);
catalog!(
    INSTANCE_PROPERTIES_ROWS,
    INSTANCE_PROPERTIES_DATA,
    PackedInstanceProperty
);
catalog!(
    INSTANCE_BINDINGS_ROWS,
    INSTANCE_BINDINGS_DATA,
    PackedInstanceBinding
);
catalog!(
    INSTANCE_METHODS_ROWS,
    INSTANCE_METHODS_DATA,
    PackedInstanceMethod
);
catalog!(
    INSTANCE_PARAMETERS_ROWS,
    INSTANCE_PARAMETERS_DATA,
    PackedInstanceParameter
);

packed!(PackedArgument => Argument {
    function_checksum: u32,
    group: StrRef => StrRef::get,
    handle: u32,
    slots: u32,
});

const fn argument(a: Option<PackedArgument>) -> Option<Argument> {
    match a {
        Some(a) => Some(a.expand()),
        None => None,
    }
}

packed!(PackedBinding => Binding {
    receiver: StrRef => StrRef::get,
    name: StrRef => StrRef::get,
    compatible_checksum: u32,
    component: bool,
    handle: u32,
    slots: u32,
    argument: Option<PackedArgument> => self::argument,
    coverage: BuildMask,
    layout: Layout,
});

impl PackedBinding {
    pub(super) fn field(self) -> (&'static [u8], u32) {
        match self.argument {
            Some(a) => (a.group.bytes(), a.handle),
            None => (self.receiver.bytes(), self.handle),
        }
    }
}

const fn parameters(p: Option<(StrRef, u32)>) -> Option<ParameterGroup> {
    match p {
        Some((path, slots)) => Some(ParameterGroup {
            path: path.get(),
            slots,
        }),
        None => None,
    }
}

packed!(PackedParameter => Parameter {
    group: StrRef => StrRef::get,
    slots: u32,
    handle: u32,
    name: StrRef => StrRef::get,
    compatible_checksum: u32,
    kind: ParameterKind,
    coverage: BuildMask,
});

packed!(PackedMethod => Method {
    receiver: StrRef => StrRef::get,
    name: StrRef => StrRef::get,
    handle: u32,
    compatible_checksum: u32,
    slots: u32,
    component: bool,
    parameters: Option<(StrRef, u32)> => self::parameters,
    body: Body,
    transmitted: u64,
    coverage: BuildMask,
});

packed!(PackedMember => Member {
    root: u32,
    parent: u32,
    relative_handle: u32,
    compatible_checksum: u32,
    name: StrRef => StrRef::get,
    spelling_crc: Option<u32>,
    layout: Layout,
    repeated_type: Option<StrRef> => StrRef::optional,
    enum_width: Option<u8>,
    coverage: BuildMask,
});

packed!(PackedGround => Ground {
    slots: u32,
    handle: u32,
    name: StrRef => StrRef::get,
    compatible_checksum: u32,
    kind: GroundKind,
    coverage: BuildMask,
});

packed!(PackedGroundSource => GroundSource {
    receiver: StrRef => StrRef::get,
    handle: u32,
    slots: u32,
    coverage: BuildMask,
});

packed!(PackedLabel => Label {
    compatible_checksum: u32,
    raw: u32,
    observed_behavior: StrRef => StrRef::get,
    coverage: BuildMask,
});

packed!(PackedRewardShape => RewardShape {
    name: StrRef => StrRef::get,
    key: [u32; 5],
    coverage: BuildMask,
});

packed!(PackedInstance => Instance {
    name: StrRef => StrRef::get,
    source: InstanceSource,
    context: StrRef => StrRef::get,
});

packed!(PackedInstanceMethod => InstanceMethod {
    instance: PackedInstance => PackedInstance::expand,
    receiver: StrRef => StrRef::get,
    slots: u32,
    handle: u32,
    name: StrRef => StrRef::get,
    compatible_checksum: u32,
    parameters: Option<(StrRef, u32)> => self::parameters,
    body: Body,
    transmitted: u64,
    coverage: BuildMask,
});

packed!(PackedInstanceParameter => InstanceParameter {
    group: StrRef => StrRef::get,
    slots: u32,
    handle: u32,
    name: StrRef => StrRef::get,
    compatible_checksum: u32,
    layout: Layout,
    parent: Option<u32>,
    spelling_crc: Option<u32>,
    coverage: BuildMask,
});

const fn widths(range: SliceRef) -> &'static [u32] {
    range.get(&super::WIDTHS)
}

packed!(PackedInstanceValue => InstanceValue {
    compatible_checksum: u32,
    name: StrRef => StrRef::get,
    spelling_crc: Option<u32>,
    layout: Layout,
    child_checksum: Option<u32>,
    child_type: Option<StrRef> => StrRef::optional,
    widths: SliceRef => self::widths,
});

const fn fields(range: SliceRef) -> &'static [(u32, u32)] {
    range.get(&super::INSTANCE_FIELDS)
}

packed!(PackedInstanceProperty => InstanceProperty {
    instance: PackedInstance => PackedInstance::expand,
    support: StrRef => StrRef::get,
    slots: u32,
    fields: SliceRef => self::fields,
    coverage: BuildMask,
});

#[derive(Clone, Copy)]
pub(super) struct PackedInstanceBinding {
    pub(super) group: u16,
    pub(super) handle: u32,
    pub(super) value: u16,
}

impl PackedInstanceBinding {
    pub(super) const fn expand(self) -> InstanceBinding {
        InstanceBinding {
            group: &super::INSTANCE_PROPERTIES[self.group as usize],
            handle: self.handle,
            value: &super::INSTANCE_VALUES[self.value as usize],
        }
    }
}

// Preserve the shared group/value references for indexed access, without
// retaining the public instance slices in binaries that never enumerate them.
impl Packed for PackedInstanceBinding {
    type Row = InstanceBinding;

    fn row(self) -> InstanceBinding {
        InstanceBinding {
            group: &INSTANCE_PROPERTIES_ROWS[usize::from(self.group)],
            handle: self.handle,
            value: &INSTANCE_VALUES_ROWS[usize::from(self.value)],
        }
    }
}
