//! Transition context and projectile movement properties.

use super::{
    Error, FieldRecord, NetFieldExportGroup, NetGuidCache, SnapshotScope, Value, declares,
    owned_component, require,
};
use vrf_decode::replicated::ReferenceList;

pub(super) const CONTEXT: &str = "/Script/ShooterGame.ActorListTransitionContext";
const FINITE: &str = "/Script/ShooterGame.FiniteSpeedMovementComponent";
const PRECALCULATED: &str = "/Script/ShooterGame.PrecalculatedProjectileMovementComponent";
const CURVE: &str = "/Game/Characters/Components/Comp_Projectile_FloatCurveMovement.Comp_Projectile_FloatCurveMovement_C";

#[derive(Clone, Copy, Debug)]
pub(super) struct Layout {
    slot: u32,
    precalculated: bool,
}

impl Layout {
    pub(super) fn new(version: &str) -> Self {
        Self {
            slot: u32::from(version != "11.06"),
            precalculated: !matches!(version, "11.06" | "12.06" | "12.07" | "13.09"),
        }
    }

    pub(super) fn decode(
        self,
        cache: &NetGuidCache,
        group: &NetFieldExportGroup,
        row: &FieldRecord,
        scope: SnapshotScope,
        raw: &[u8],
    ) -> Result<Value, Error> {
        let actor = row.actor_net_guid;
        let obj = row.object_net_guid.ok_or(Error::Declaration)?;
        require(
            row.value.is_none()
                && group.path == row.group_path.as_ref()
                && actor != 0
                && obj != 0
                && obj != actor
                && (actor | obj) & 1 == 0,
        )?;
        let check = |handle, name, parent, child| {
            row.handle == handle
                && row.field_name.as_deref() == Some(name)
                && row.compatible_checksum == Some(parent)
                && declares(group, handle, &[(name, parent), (name, child)])
        };
        if group.path == CONTEXT {
            // These objects have no path entry, unlike movement components.
            require(
                check(self.slot, "Actors", 898_531_397, 4_246_115_841)
                    && cache.get_path_by_guid(obj).is_none(),
            )?;
            let list = ReferenceList::actors(raw, row.bit_count, self.slot)?;
            require(
                (scope == SnapshotScope::Main || list.is_complete())
                    && list.writes().iter().all(|&(_, id)| {
                        id != actor
                            && id != obj
                            && (id & 1 == 1) == cache.get_path_by_guid(id).is_some()
                    }),
            )?;
            return Ok(Value::ActorList(list));
        }
        if scope != SnapshotScope::Main {
            return Err(Error::Unmeasured);
        }
        let component = match group.path.as_str() {
            FINITE => "FiniteSpeedMovement",
            CURVE => "Comp_Projectile_FloatCurveMovement",
            PRECALCULATED if self.precalculated => "PrecalculatedProjectileMovement",
            PRECALCULATED => return Err(Error::Unmeasured),
            _ => return Err(Error::Declaration),
        };
        require(
            check(4, "RequestedIgnoreActors", 1_063_739_204, 3_344_674_359)
                && owned_component(cache, row, |name| name == component),
        )?;
        let list = ReferenceList::requested_ignore_actors(raw, row.bit_count)?;
        require(
            list.writes()
                .iter()
                .all(|&(_, id)| id != actor && cache.get_path_by_guid(id).is_none()),
        )?;
        Ok(Value::RequestedIgnoreActors(list))
    }
}
