//! FragmentInfo is a FastArray with its own item grammar. An instance
//! name or a matching polygon width alone is insufficient evidence.

use super::table::{Coverage, number, rows};
use super::{Decoder, Error, Scope};
use crate::UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as UNRESOLVED;
use crate::wire::UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME as TAIL;
use crate::wire::enums;
use crate::{FieldRecord, PacketSchema, ReplayRecords};
use std::sync::LazyLock;
use vrf_decode::replicated::fragments::{self, Member};
pub use vrf_decode::replicated::fragments::{Entry as GroundEntry, Fragment};
use vrf_schema::{FxHashMap, NetFieldExportGroup};

const CLASS: &str = "/Script/DynamicVolume.GroundVolumeComponent";
const CACHE: &str = "/Script/DynamicVolume.GroundVolumeComponent_ClassNetCache";
const INSTANCE: &str = "PatchVolume";
const ROOT: (&str, u32) = ("FragmentInfo", 2_225_407_835);

/// Numeric fragment status, only for updates that supplied this member.
#[must_use]
pub fn fragment_status(fragment: &Fragment) -> Option<enums::Code> {
    Some(enums::Code {
        signature: enums::signature(2_380_676_387)?,
        value: fragment.status?,
    })
}

struct Source {
    path: &'static str,
    handle: u32,
    slots: u32,
    coverage: Coverage,
}

struct Fact {
    name: &'static str,
    checksum: u32,
    member: Member,
    coverage: Coverage,
}

static SOURCES: LazyLock<Vec<Source>> = LazyLock::new(|| {
    rows(include_str!("ground_sources.tsv"))
        .map(|[path, handle, slots, coverage]| Source {
            path,
            handle: number(handle),
            slots: number(slots),
            coverage: Coverage::parse(coverage),
        })
        .collect()
});

static MEMBERS: LazyLock<FxHashMap<(u32, u32), Fact>> = LazyLock::new(|| {
    rows(include_str!("ground.tsv"))
        .map(|[slots, h, name, crc, label, coverage]| {
            let member = match label {
                "Id" => Member::Id,
                "Active" => Member::Active,
                "Status" => Member::Status,
                "Segments" => Member::Segments,
                "Begin" => Member::Begin,
                "End" => Member::End,
                "Points" => Member::Points,
                "Point" => Member::Point,
                "Ceilings" => Member::Ceilings,
                "PointCeiling" => Member::PointCeiling,
                "Distances" => Member::Distances,
                "PointDistance" => Member::PointDistance,
                "Junctions" => Member::Junctions,
                "X" => Member::X,
                "Y" => Member::Y,
                "TravelDistance" => Member::TravelDistance,
                "Ceiling" => Member::Ceiling,
                "Floor" => Member::Floor,
                _ => panic!("unknown fragment member"),
            };
            let fact = Fact {
                name,
                checksum: number(crc),
                member,
                coverage: Coverage::parse(coverage),
            };
            ((number(slots), number(h)), fact)
        })
        .collect()
});

fn member(decoder: Decoder, scope: Scope, group: &NetFieldExportGroup, h: u32) -> Option<Member> {
    let fact = MEMBERS.get(&(group.len(), h))?;
    let live = group.get_field(h)?;
    if !fact.coverage.contains(decoder, scope)
        || live.handle != h
        || live.name != fact.name
        || live.compatible_checksum != fact.checksum
    {
        return None;
    }
    let repeated = match fact.member {
        Member::Status => {
            let descriptor = enums::signature(fact.checksum)?;
            return descriptor.verifies(&live.name).then_some(fact.member);
        }
        Member::Point => "FVector",
        Member::PointCeiling | Member::PointDistance => "float",
        _ => return Some(fact.member),
    };
    group.repeated_array_element(h.checked_sub(1)?, repeated, None)?;
    Some(fact.member)
}

impl Decoder {
    /// Query an unresolved PatchVolume block or the retained tail after
    /// RepLayout. A row can contain more than one independent delta.
    pub fn ground_volume(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
    ) -> Option<Result<Vec<GroundEntry>, Error>> {
        let object = match row.group_path.as_ref() {
            CLASS => "GroundVolume",
            INSTANCE => INSTANCE,
            _ => return None,
        };
        let handle = match row.field_name.as_deref()? {
            UNRESOLVED => u32::MAX,
            TAIL => 0,
            _ => return None,
        };
        Some(self.fragments(schema, row, scope, object, handle))
    }

    fn fragments(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
        object: &str,
        handle: u32,
    ) -> Result<Vec<GroundEntry>, Error> {
        let source = SOURCES
            .iter()
            .find(|s| {
                s.path == row.group_path.as_ref()
                    && s.handle == handle
                    && s.coverage.contains(self, scope)
            })
            .ok_or(Error::Scope)?;
        let actor = row.actor_net_guid;
        let id = row.object_net_guid.ok_or(Error::Declaration)?;
        let group = schema.group(CLASS).ok_or(Error::Declaration)?;
        if actor == 0
            || id == 0
            || id == actor
            || (id | actor) & 1 != 0
            || schema.guid(id) != Some((object, Some(actor)))
            || row.handle != handle
            || row.compatible_checksum.is_some()
            || group.len() != source.slots
            || schema.slot_count(CACHE) != Some(2)
            || schema.field(CACHE, 0) != Some(ROOT)
        {
            return Err(Error::Declaration);
        }
        if !row.value.is_none() {
            return Err(Error::Projection);
        }
        let raw = row.raw_bits.as_deref().ok_or(Error::Projection)?;
        fragments::decode(raw, row.bit_count, |h| member(self, scope, group, h)).map_err(
            |e| match e {
                vrf_decode::replicated::Error::Scope => Error::Declaration,
                _ => Error::Wire(e),
            },
        )
    }

    /// Source ordinals and entire accepted windows, including refusals.
    pub fn ground_volumes(
        self,
        packet: ReplayRecords<'_>,
        scope: Scope,
    ) -> impl Iterator<Item = (usize, Result<Vec<GroundEntry>, Error>)> {
        packet
            .fields
            .iter()
            .enumerate()
            .filter_map(move |(i, row)| {
                self.ground_volume(packet.schema, row, scope)
                    .map(|r| (i, r))
            })
    }
}

#[cfg(test)]
mod tests;
