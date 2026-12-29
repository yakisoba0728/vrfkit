#![forbid(unsafe_code)]

//! Spatial evidence for the original ground-volume envelope and sparse
//! patch points. Nonfinite coordinates are summarized by lane, never
//! projected into usable geometry.

use super::{Decoder, Error, MemberValue, Result, Scope};
use crate::{
    replicated::{
        self,
        fragments::{self, Member},
    },
    wire::{Packet, UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME as TAIL, checks::component, enums},
};
pub use fragments::{Entry as GroundEntry, Fragment};
use vrf_base::Cursor;
use vrf_records::{
    FieldRecord, PacketSchema, UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as UNRESOLVED,
};

const CLASS: &str = "/Script/DynamicVolume.GroundVolumeComponent";
const CACHE: &str = "/Script/DynamicVolume.GroundVolumeComponent_ClassNetCache";

pub fn fragment_status(fragment: &Fragment) -> Option<enums::Code> {
    Some(enums::Code {
        signature: enums::signature(2380676387)?,
        value: fragment.status?,
    })
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NonFinite {
    pub nan: u64,
    pub positive_infinity: u64,
    pub negative_infinity: u64,
}

impl NonFinite {
    fn observe(&mut self, x: f64) {
        if x.is_nan() {
            self.nan += 1
        } else if x == f64::INFINITY {
            self.positive_infinity += 1
        } else if x == f64::NEG_INFINITY {
            self.negative_infinity += 1
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PatchPointCounts {
    pub finite: u64,
    pub gaps: u64,
    pub lanes: [NonFinite; 3],
}

impl Decoder {
    pub fn ground_volume(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
    ) -> Option<Result<Vec<GroundEntry>>> {
        let object = match row.group_path.as_ref() {
            CLASS => "GroundVolume",
            "PatchVolume" => "PatchVolume",
            _ => return None,
        };
        let handle = match row.field_name.as_deref()? {
            UNRESOLVED => u32::MAX,
            TAIL => 0,
            _ => return None,
        };
        Some(self.ground_entries(schema, row, scope, object, handle))
    }

    fn ground_entries(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
        object: &str,
        h: u32,
    ) -> Result<Vec<GroundEntry>> {
        let catalog = self.catalog(scope);
        let source = catalog
            .ground_source(&row.group_path, h)
            .ok_or(Error::Scope)?;
        let group = schema.group(CLASS).ok_or(Error::Declaration)?;
        if row.actor_net_guid & 1 != 0
            || component(schema, row) != Some(object)
            || row.handle != h
            || row.compatible_checksum.is_some()
            || group.len() != source.slots
            || schema.slot_count(CACHE) != Some(2)
            || schema.field(CACHE, 0) != Some(("FragmentInfo", 2225407835))
        {
            return Err(Error::Declaration);
        }
        if !row.value.is_none() {
            return Err(Error::Projection);
        }
        let bytes = row.raw_bits.as_deref().ok_or(Error::Projection)?;
        fragments::decode(bytes, row.bit_count, |handle| {
            let fact = catalog.ground(source.slots, handle)?;
            let field = group.get_field(handle)?;
            if field.handle != handle
                || field.name != fact.name
                || field.compatible_checksum != fact.compatible_checksum
            {
                return None;
            }
            let ty = match fact.kind {
                Member::Status => {
                    return enums::signature(fact.compatible_checksum)?
                        .verifies(fact.name)
                        .then_some(Member::Status);
                }
                Member::Point => "FVector",
                Member::PointCeiling | Member::PointDistance => "float",
                _ => return Some(fact.kind),
            };
            group.repeated_array_element(handle.checked_sub(1)?, ty, None)?;
            Some(fact.kind)
        })
        .map_err(|e| {
            if e == replicated::Error::Scope {
                Error::Declaration
            } else {
                Error::Wire(e)
            }
        })
    }

    pub fn ground_volumes(
        self,
        packet: Packet<'_>,
        scope: Scope,
    ) -> impl Iterator<Item = (usize, Result<Vec<GroundEntry>>)> {
        packet
            .fields
            .iter()
            .enumerate()
            .filter_map(move |(i, row)| {
                self.ground_volume(packet.schema, row, scope)
                    .map(|r| (i, r))
            })
    }

    pub fn patch_point_counts(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
    ) -> Option<Result<PatchPointCounts>> {
        if row.compatible_checksum != Some(3532098156) {
            return None;
        }
        Some(self.array(schema, row, scope)?.and_then(|update| {
            let bytes = row.raw_bits.as_deref().ok_or(Error::Projection)?;
            let window =
                Cursor::with_bit_len(bytes, row.bit_count.into()).map_err(|_| Error::Framing)?;
            let mut counts = PatchPointCounts::default();
            for edit in update.delta.edits {
                let [point] = edit.members.as_slice() else {
                    return Err(Error::Declaration);
                };
                if point.value != MemberValue::Opaque {
                    counts.finite += 1;
                    continue;
                }
                counts.gaps += 1;
                let mut r = window.clone();
                r.skip_bits(point.bit_offset.into())
                    .map_err(|_| Error::Framing)?;
                for lane in &mut counts.lanes {
                    lane.observe(r.read_f64().map_err(|_| Error::Framing)?);
                }
            }
            Ok(counts)
        }))
    }
}
