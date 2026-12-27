//! Complete SetTripWireLocation calls and two separate Breach properties.

use super::{
    Error, FieldRecord, NetFieldExportGroup, NetGuidCache, Route, Signature, SnapshotScope, Value,
    argument, call_group, declares, matches_payload, physical_material, require,
};
use vrf_bitio::BitReader;
use vrf_decode::hit_result::{self, HitResult, Kind};

pub(in crate::wire) const TRIP_RPC: &str = "SetTripWireLocation";
const MARKERS: &[Signature] = &[
    ("HitResultMarker1", 1_782_917_251),
    ("HitResultMarker2", 748_101_095),
];
const BLAST: &str = "/Game/Characters/Breach/S0/Ability_4/GameObject_Breach_4_FusionBlast.GameObject_Breach_4_FusionBlast_C";
const PROJECTILE: &str = "/Game/Characters/Breach/S0/Ability_4/Projectile_Breach_4_FusionBlast.Projectile_Breach_4_FusionBlast_C";
const FLASH: &str = "/Game/Characters/Breach/S0/Ability_Q/Projectile_Breach_Q_ThroughWalls_Flash.Projectile_Breach_Q_ThroughWalls_Flash_C";
const PROPERTIES: &[Signature] = &[
    ("EntranceResults", 2_081_587_991),
    ("ExitResults", 3_834_864_442),
];

#[derive(Debug)]
struct TripWire {
    receivers: [&'static str; 2],
    parameters: &'static str,
}

// Both wire objects inherit the primary object's parameter group.
macro_rules! trip_wire {
    ($key:literal) => {{
        macro_rules! path {
            ($suffix:literal) => {
                concat!(
                    "/Game/Characters/Gumshoe/S0/Ability_",
                    $key,
                    "/GameObject_Gumshoe_",
                    $key,
                    "_TripWire",
                    $suffix,
                    ".GameObject_Gumshoe_",
                    $key,
                    "_TripWire",
                    $suffix,
                    "_C"
                )
            };
        }
        TripWire {
            receivers: [
                concat!(path!(""), "_ClassNetCache"),
                concat!(path!("_SecondWire"), "_ClassNetCache"),
            ],
            parameters: concat!(path!(""), ":SetTripWireLocation"),
        }
    }};
}

const EARLY: TripWire = trip_wire!("E");
const LATE: TripWire = trip_wire!("4");

#[derive(Debug, Clone, Copy)]
pub(in crate::wire) struct Layout {
    trip: Option<&'static TripWire>,
    projectile: Option<u32>,
}

impl Layout {
    pub(super) fn new(version: &str) -> Self {
        Self {
            trip: match version {
                "11.06" | "11.07" | "11.10" | "11.11" | "12.02" | "12.06" | "12.08" => Some(&EARLY),
                "13.01" | "13.02" | "13.04" | "13.05" | "13.10" | "13.11" | "china-13.11" => {
                    Some(&LATE)
                }
                _ => None,
            },
            projectile: match version {
                "11.06" | "11.07" | "11.09" => Some(14),
                "11.11" | "12.00" | "12.01" | "12.02" | "12.03" | "12.05" | "12.07" | "12.08"
                | "12.09" | "13.01" | "13.02" | "13.04" | "13.05" | "13.11" => Some(15),
                _ => None,
            },
        }
    }

    pub(super) fn property(
        self,
        cache: &NetGuidCache,
        group: &NetFieldExportGroup,
        row: &FieldRecord,
        route: Route,
        scope: SnapshotScope,
        raw: &[u8],
    ) -> Result<Value, Error> {
        let projectile = self
            .projectile
            .filter(|_| scope == SnapshotScope::Main)
            .ok_or(Error::Unmeasured)?;
        let slot = match row.group_path.as_ref() {
            BLAST => 15,
            PROJECTILE | FLASH => projectile,
            _ => return Err(Error::Declaration),
        };
        let (offset, kind) = match route {
            Route::EntranceResults => (0, Kind::Entrance),
            Route::ExitResults => (1, Kind::Exit),
            _ => return Err(Error::Unmeasured),
        };
        let (name, crc) = PROPERTIES[offset];
        require(
            owner(row)
                && group.path == row.group_path.as_ref()
                && declares(group, slot, PROPERTIES)
                && row.handle == slot + offset as u32
                && row.compatible_checksum == Some(crc)
                && row.field_name.as_deref() == Some(name),
        )?;
        let hit = kind.decode(raw, row.bit_count).map_err(Error::Hit)?;
        require(references(cache, &hit))?;
        Ok(Value::Hit(Box::new(hit)))
    }

    pub(in crate::wire) fn trip_wire(
        self,
        cache: &NetGuidCache,
        rows: &[FieldRecord],
        parameters: Option<&str>,
        payload: BitReader<'_>,
    ) -> Result<Value, Error> {
        let trip = self.trip.ok_or(Error::Unmeasured)?;
        let markers = hit_result::trip_wire(payload.clone()).map_err(Error::Hit)?;
        let [first, _] = rows else {
            return Err(Error::Hit(hit_result::Error::Framing));
        };
        let path = first.group_path.as_ref();
        require(trip.receivers.contains(&path))?;
        let args = call_group(
            cache,
            parameters,
            path,
            1,
            (TRIP_RPC, 129_904_656),
            trip.parameters,
        )?;
        require(
            declares(args, 0, MARKERS)
                && rows
                    .iter()
                    .zip(MARKERS)
                    .all(|(row, &sig)| owner(row) && argument(first, row, 1, TRIP_RPC, sig))
                && markers.iter().all(|hit| references(cache, hit)),
        )?;
        if !matches_call(payload, rows) {
            return Err(Error::Hit(hit_result::Error::Framing));
        }
        Ok(Value::TripWire(Box::new(markers)))
    }
}

fn owner(row: &FieldRecord) -> bool {
    row.actor_net_guid != 0
        && row.actor_net_guid & 1 == 0
        && row.object_net_guid.is_none()
        && row.value.is_none()
}

pub(super) fn references(cache: &NetGuidCache, hit: &HitResult) -> bool {
    (hit.physical_material_net_guid == 0
        || physical_material(cache, hit.physical_material_net_guid))
        && (hit.component_net_guid == 0
            || cache.get_outer_guid(hit.component_net_guid).map(|g| g.0)
                == Some(hit.actor_net_guid))
}

// Both calls use consecutive parameter handles starting at zero.
pub(super) fn matches_call(mut payload: BitReader<'_>, rows: &[FieldRecord]) -> bool {
    if payload.read_bit() != Ok(false) {
        return false;
    }
    for (h, row) in rows.iter().enumerate() {
        let Some(raw) = row.raw_bits.as_deref() else {
            return false;
        };
        if payload.read_minimal_int_packed() != Ok(Some(h as u32 + 1))
            || payload.read_minimal_int_packed() != Ok(Some(row.bit_count))
            || !payload
                .sub_reader(row.bit_count.into())
                .is_ok_and(|p| matches_payload(p, raw, row.bit_count))
        {
            return false;
        }
    }
    payload.read_u8() == Ok(0) && payload.at_end()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::tests::field;
    use vrf_testkit::replay::{melee_hit, melee_rpc};
    use vrf_testkit::{BitWrite, pack};

    #[test]
    fn every_hit_signature_is_a_direct_hit_result() {
        for &(name, crc) in PROPERTIES
            .iter()
            .chain(MARKERS)
            .chain(&super::super::MELEE_FIELDS[..1])
        {
            assert_eq!(
                vrf_schema::property_checksum(name, "FHitResult", 0),
                Some(crc)
            );
        }
    }

    #[test]
    fn equal_sizes_do_not_establish_argument_identity() {
        let bits = melee_hit(0x79, None);
        let (raw, n) = melee_rpc(&bits, None).finish();
        let body = BitReader::with_bit_len(&raw, n.into()).unwrap();
        let mut row = field("Synthetic", 1, "Marker", 0, &pack(&bits));
        row.bit_count = bits.bit_len();
        assert!(matches_call(body.clone(), std::slice::from_ref(&row)));
        row.raw_bits.as_mut().unwrap()[1] ^= 1;
        assert!(!matches_call(body, &[row]));
    }
}
