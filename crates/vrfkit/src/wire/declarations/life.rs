//! Only the LifeChangeEvents parameter. Other arguments have separate evidence.

use super::{
    Error, FieldRecord, NetGuidCache, Route, Value, call_group, matches_parameter, payload,
    require, source_component,
};
use crate::groups::{
    BOMB_STATE_CNC, DOWNED_BASE, DOWNED_POINT, SWIFT_STATE_CNC, TEMPORARY_BASE, TEMPORARY_POINT,
};
use vrf_decode::temporary_death::{
    Layout as Sections,
    Route::{Base, Point},
};

const COMPONENT: &str = "/Script/ShooterGame.LifeStateEventsComponent_ClassNetCache";

pub(super) fn parameter(name: &str) -> Option<Route> {
    match name {
        "MulticastReceivePlayerTemporaryDeathEvent_Base.LifeChangeEvents" => {
            Some(Route::TemporaryDeathBase)
        }
        "MulticastReceivePlayerTemporaryDeathEvent_Point.LifeChangeEvents" => {
            Some(Route::TemporaryDeathPoint)
        }
        "MulticastReceivePlayerDownedEvent_Base.LifeChangeEvents" => Some(Route::DownedBase),
        "MulticastReceivePlayerDownedEvent_Point.LifeChangeEvents" => Some(Route::DownedPoint),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Layout {
    base: Option<Sections>,
    point: Option<Sections>,
    downed_base: Option<Sections>,
    downed_point: Option<Sections>,
    swift: bool,
}

impl Layout {
    pub(super) fn new(branch: &str, version: &str) -> Self {
        Self {
            base: Sections::for_branch(branch, Base),
            point: Sections::for_branch(branch, Point),
            downed_base: Sections::downed_for_branch(branch, Base),
            downed_point: Sections::downed_for_branch(branch, Point),
            swift: matches!(
                version,
                "13.01" | "13.02" | "13.04" | "13.05" | "13.10" | "13.11"
            ),
        }
    }

    pub(super) fn decode(
        self,
        cache: &NetGuidCache,
        route: Route,
        row: &FieldRecord,
        path: &str,
        handle: u32,
    ) -> Result<Value, Error> {
        let (parameters, slot, crc, layout) = match route {
            Route::TemporaryDeathBase => (TEMPORARY_BASE, 21, 3867273617, self.base),
            Route::TemporaryDeathPoint => (TEMPORARY_POINT, 22, 2563080754, self.point),
            Route::DownedBase => (DOWNED_BASE, 0, 1184978359, self.downed_base),
            Route::DownedPoint => (DOWNED_POINT, 1, 2458579694, self.downed_point),
            _ => return Err(Error::Declaration),
        };
        let layout = layout.ok_or(Error::Unmeasured)?;
        let owner = row.group_path.as_ref();
        let source = if matches!(route, Route::DownedBase | Route::DownedPoint) {
            source_component(cache, row, COMPONENT, |name| {
                name == "LifeStateEventsComponent"
            })
        } else {
            row.object_net_guid.is_none()
                && (owner == BOMB_STATE_CNC
                    || (route == Route::TemporaryDeathPoint
                        && self.swift
                        && owner == SWIFT_STATE_CNC))
        };
        require(
            source
                && row.actor_net_guid != 0
                && row.actor_net_guid & 1 == 0
                && row.handle == slot
                && handle == u32::from(layout.parent())
                && row.value.is_none(),
        )?;
        let (_, function) = parameters.split_once(':').ok_or(Error::Declaration)?;
        let group = call_group(cache, Some(path), owner, slot, (function, crc), parameters)?;
        let parent = group.get_field(handle).ok_or(Error::Declaration)?;
        require(
            parent.name == "LifeChangeEvents"
                && matches_parameter(
                    row,
                    function,
                    ("LifeChangeEvents", parent.compatible_checksum),
                )
                && crate::sink::declares_life_change(group, layout.schema(), handle),
        )?;
        let (raw, bits) = payload(row)?;
        let changes = layout.decode(raw, bits)?;
        let mut sections = 0;
        for change in &changes {
            let id = change.component_net_guid;
            require(cache.get_outer_guid(id).is_some_and(|guid| guid.0 != 0))?;
            sections |= match cache.get_path_by_guid(id) {
                Some("HealthDamageSection") => 1,
                Some("ShieldDamageSection") => 2,
                Some("AttachedDamageSection") => 4,
                _ => return Err(Error::Declaration),
            };
        }
        require(matches!((changes.len(), sections), (2, 3) | (3, 7)))?;
        Ok(Value::LifeNotification(changes))
    }
}
