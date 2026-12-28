//! A zero terminator can precede the first parameter declaration. Never
//! accept an ambiguous parameter group as if the declaration were absent.

use super::{
    Error, FieldRecord, NetGuidCache, Plan, Route, Signature, Value, declares, matches_parameter,
    require,
};
use vrf_bitio::BitReader;
use vrf_decode::notifications::{Error as DecodeError, Notification};

pub(crate) const HALO_RPC: &str = "UpdateHalosEvent";
pub(crate) const BEEP_RPC: &str = "MulticastBeep";
const MAGE: &str = "/Game/Characters/Mage/Mage_PC.Mage_PC_C_ClassNetCache";
const BOMB: &str = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C_ClassNetCache";

pub(crate) struct Spec {
    pub route: Route,
    function: Signature,
    parameters: &'static str,
    argument: Signature,
    decoder: Notification,
}

pub(crate) const HALO: Spec = Spec {
    route: Route::HaloAction,
    function: (HALO_RPC, 30_883_245),
    parameters: "/Game/Characters/_Core/BasePlayerCharacter.BasePlayerCharacter_C:UpdateHalosEvent",
    argument: ("CommActionEnum", 2_753_932_650),
    decoder: Notification::UpdateHalosEvent,
};

pub(crate) const BEEP: Spec = Spec {
    route: Route::BombBeep,
    function: (BEEP_RPC, 3_522_596_993),
    parameters: "/Game/GameModes/Bomb/PlantedBomb.PlantedBomb_C:MulticastBeep",
    argument: ("BombTickState", 1_266_963_872),
    decoder: Notification::MulticastBeep,
};

pub(in crate::wire) fn character_slot(path: &str) -> Option<u32> {
    let (name, class) = path.rsplit('/').next()?.split_once('.')?;
    (path.starts_with("/Game/Characters/")
        && !path.contains(':')
        && name.ends_with("_PC")
        && class.strip_suffix("_C_ClassNetCache") == Some(name))
    .then_some(u32::from(path == MAGE))
}

impl Spec {
    fn check_origin(&self, cache: &NetGuidCache, row: &FieldRecord) -> Result<(), Error> {
        let path = row.group_path.as_ref();
        let slot = if self.route == Route::HaloAction {
            character_slot(path).ok_or(Error::Declaration)?
        } else {
            require(path == BOMB)?;
            1
        };
        require(
            row.actor_net_guid != 0
                && row.actor_net_guid & 1 == 0
                && row.object_net_guid.is_none()
                && row.handle == slot
                && row.value.is_none()
                && cache.get_group_by_path(path).is_some_and(|group| {
                    group.path == path && declares(group, slot, &[self.function])
                }),
        )
    }

    fn check_parameters(
        &self,
        cache: &NetGuidCache,
        path: Option<&str>,
        empty: bool,
    ) -> Result<(), Error> {
        if empty && path.is_none() {
            return require(!cache.groups().iter().any(|g| {
                g.path
                    .rsplit_once(':')
                    .is_some_and(|(_, name)| name == self.function.0)
            }));
        }
        require(
            path == Some(self.parameters)
                && cache
                    .get_group_by_path(self.parameters)
                    .is_some_and(|group| {
                        group.path == self.parameters && declares(group, 0, &[self.argument])
                    }),
        )
    }

    pub(in crate::wire) fn decode(
        &self,
        plan: Plan,
        cache: &NetGuidCache,
        fields: &[FieldRecord],
        parameters: Option<&str>,
        payload: BitReader<'_>,
    ) -> Result<Value, Error> {
        if !plan.characters {
            return Err(Error::Unmeasured);
        }
        let [row] = fields else {
            return Err(DecodeError::Framing.into());
        };
        self.check_origin(cache, row)?;
        let code = self.decoder.decode_rpc(payload)?;
        if self.route == Route::BombBeep && !plan.bomb_tick && code.is_some() {
            return Err(Error::Unmeasured);
        }
        self.check_parameters(cache, parameters, code.is_none())?;
        if let Some(value) = code {
            require(matches_parameter(row, self.function.0, self.argument))?;
            if row.bit_count != u32::from(self.decoder.width())
                || row.raw_bits.as_deref() != Some(&[value][..])
            {
                return Err(DecodeError::Framing.into());
            }
        } else if row.field_name.as_deref() != Some(self.function.0)
            || row.compatible_checksum.is_some()
            || row.bit_count != 9
            || row.raw_bits.as_deref() != Some(&[0, 0][..])
        {
            return Err(DecodeError::Framing.into());
        }
        Ok(if self.route == Route::HaloAction {
            Value::HaloAction(code)
        } else {
            Value::BombBeep(code)
        })
    }
}
