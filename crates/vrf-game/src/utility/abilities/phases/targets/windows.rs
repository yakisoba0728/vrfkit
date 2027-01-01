#![forbid(unsafe_code)]

//! Strict flat path references and dense levitation geometry.
use super::{Issue, Levitation, Position, Trail, TrailWindow, ZONE, declared};
use crate::{
    groups::{STATE, SWIFT_RPC},
    rpc,
};
use std::collections::BTreeSet;
use vrf_base::Cursor;
use vrf_decode::{ArrayDecodeStats, ArrayFieldSchema, FVector, StructArrayDecoder, replicated};
use vrf_records::{CLASS_NET_CACHE_SUFFIX, FieldRecord, PacketSchema, property_checksum};
const TRAILS: &str = "/Game/Characters/BountyHunter/S0/Global/Trails/Comp_GameState_BountyHunter_TrailManager.Comp_GameState_BountyHunter_TrailManager_C";
const LAYOUT: ArrayFieldSchema = ArrayFieldSchema {
    arrays: &[],
    leaves: &[(3, "Trails")],
};

fn data(row: &FieldRecord) -> Option<(&[u8], u32)> {
    if !row.value.is_none() {
        return None;
    }
    let bytes = row.raw_bits.as_deref()?;
    let size = Cursor::with_bit_len(bytes, row.bit_count.into())
        .ok()?
        .read_minimal_int_packed()
        .ok()??;
    Some((bytes, size))
}
pub(in crate::utility::abilities::phases) fn trails(
    decoder: &mut StructArrayDecoder,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    at: Position,
    class: &str,
) -> Result<TrailWindow, Issue> {
    if (class != STATE && Some(class) != SWIFT_RPC.strip_suffix(CLASS_NET_CACHE_SUFFIX))
        || !row
            .object_net_guid
            .is_some_and(|id| id != 0 && id % 2 == 0 && id != row.actor_net_guid)
    {
        return Err(Issue::Owner);
    }
    if row.group_path.as_ref() != TRAILS
        || !declared(schema, row, 2, "Trails", 452_421_793)
        || schema.field(TRAILS, 3) != Some(("Trails", 2_532_514_693))
    {
        return Err(Issue::Declaration);
    }
    let (bytes, size) = data(row).ok_or(Issue::Window)?;
    let mut counts = ArrayDecodeStats::default();
    let fields = decoder
        .decode_checked(bytes, row.bit_count, Some(&LAYOUT), &[], &mut counts, |m| {
            m.depth == 0 && !m.is_array && m.handle == 3
        })
        .ok_or(Issue::Window)?;
    if counts.elements_decoded != fields.len() as u64 {
        return Err(Issue::Window);
    }
    let mut writes = Vec::with_capacity(fields.len());
    for f in fields {
        let index = f
            .path
            .strip_prefix('[')
            .and_then(|v| v.strip_suffix("].Trails"))
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|&v| v < size)
            .ok_or(Issue::Window)?;
        let reference =
            replicated::net_guid(&f.raw_bits, f.bit_count).map_err(|_| Issue::Window)?;
        if reference % 2 != 0 {
            return Err(Issue::Window);
        }
        writes.push(Trail {
            index,
            reference,
            path: None,
        });
    }
    Ok(TrailWindow { at, size, writes })
}
fn geometry_schema(schema: PacketSchema<'_>, row: &FieldRecord) -> Option<()> {
    if !declared(schema, row, 15, "PlayerLevitatePositions", 2_706_379_034) {
        return None;
    }
    let entries = [
        (16, "Player", "Player_7_", 1_627_709_180, "AActor*"),
        (
            17,
            "PlayerStartLocation",
            "PlayerStartLocation_2_",
            1_653_133_176,
            "FVector",
        ),
        (
            18,
            "FloorLocation",
            "FloorLocation_4_",
            824_292_044,
            "FVector",
        ),
    ];
    for (slot, key, prefix, crc, ty) in entries {
        let (label, declared) = schema.field(ZONE, slot)?;
        if declared != crc
            || !rpc::member(label, key)
            || !label.starts_with(prefix)
            || property_checksum(label, ty, 2_744_927_690) != Some(crc)
        {
            return None;
        }
    }
    Some(())
}
pub(in crate::utility::abilities::phases) fn geometry(
    decoder: &mut StructArrayDecoder,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    at: Position,
) -> Result<Vec<Levitation>, Issue> {
    geometry_schema(schema, row).ok_or(Issue::Declaration)?;
    let (bytes, size) = data(row)
        .filter(|(_, n)| (1..=5).contains(n))
        .ok_or(Issue::Window)?;
    let mut counts = ArrayDecodeStats::default();
    let mut next = 16;
    let fields = decoder
        .decode_checked(bytes, row.bit_count, None, &[], &mut counts, |m| {
            let slot = next;
            next = if slot == 18 { 16 } else { slot + 1 };
            m.depth == 0 && !m.is_array && m.handle == slot && (slot == 16 || m.bit_count == 192)
        })
        .ok_or(Issue::Window)?;
    if counts.elements_decoded != u64::from(size) || fields.len() != size as usize * 3 {
        return Err(Issue::Window);
    }
    let mut values = Vec::with_capacity(size as usize);
    let mut seen = BTreeSet::new();
    for (index, triple) in fields.chunks_exact(3).enumerate() {
        let header = format!("[{index}]");
        if triple.iter().any(|v| !v.path.starts_with(&header)) {
            return Err(Issue::Window);
        }
        let reference = replicated::net_guid(&triple[0].raw_bits, triple[0].bit_count)
            .map_err(|_| Issue::Window)?;
        let vector = |i: usize| {
            FVector::from_finite_doubles(&triple[i].raw_bits, triple[i].bit_count)
                .map(FVector::to_array)
                .ok_or(Issue::Window)
        };
        let start = vector(1)?;
        let floor = vector(2)?;
        if reference == 0
            || reference % 2 != 0
            || !seen.insert(reference)
            || start[..2] != floor[..2]
            || start[2] < floor[2]
        {
            return Err(Issue::Window);
        }
        values.push(Levitation {
            at,
            index: index as u32,
            reference,
            target: None,
            start,
            floor,
        });
    }
    Ok(values)
}
