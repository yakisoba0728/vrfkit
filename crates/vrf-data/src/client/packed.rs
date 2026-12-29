//! Client rows share both spelling ranges and measured group-size runs.

use super::*;
use crate::pool::packed;

#[derive(Clone, Copy)]
pub(super) struct PackedGroups {
    pub(super) opens: BuildMask,
    pub(super) sizes: SliceRef,
}

impl PackedGroups {
    const fn expand(self) -> Groups {
        Groups {
            opens: self.opens,
            sizes: self.sizes.get(&SIZES),
        }
    }
}

packed!(PackedBody => Body {
    path: StrRef => StrRef::get,
    agent: Agent,
    codename: StrRef => StrRef::get,
    groups: PackedGroups => PackedGroups::expand,
});

packed!(PackedSpec => Spec {
    path: StrRef => StrRef::get,
    agent: Agent,
    live: Option<Live>,
    ui_slot: Option<Slot>,
    client_category: Option<Category>,
    client_ability: Option<StrRef> => StrRef::optional,
    blueprint: bool,
    groups: PackedGroups => PackedGroups::expand,
    references: BuildMask,
    first: u16,
    end: u16,
});

#[derive(Clone, Copy)]
pub(super) enum PackedMetric {
    Radius,
    InnerRadius,
    Width,
    Thickness,
    Length,
    Height,
    Windup,
    ActiveDuration,
    Fade,
    Additional(StrRef),
}

impl PackedMetric {
    const fn expand(self) -> Metric {
        match self {
            Self::Radius => Metric::Radius,
            Self::InnerRadius => Metric::InnerRadius,
            Self::Width => Metric::Width,
            Self::Thickness => Metric::Thickness,
            Self::Length => Metric::Length,
            Self::Height => Metric::Height,
            Self::Windup => Metric::Windup,
            Self::ActiveDuration => Metric::ActiveDuration,
            Self::Fade => Metric::Fade,
            Self::Additional(label) => Metric::Additional(label.get()),
        }
    }
}

packed!(PackedMeasurement => Measurement {
    path: StrRef => StrRef::get,
    metric: PackedMetric => PackedMetric::expand,
    unit: Unit,
    value: f64,
    source_asset: StrRef => StrRef::get,
    field: StrRef => StrRef::get,
});

packed!(PackedTuning => Tuning {
    table: StrRef => StrRef::get,
    key: StrRef => StrRef::get,
    unit: Unit,
    value: f64,
});
