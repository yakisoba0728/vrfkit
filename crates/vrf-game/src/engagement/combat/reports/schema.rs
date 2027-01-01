#![forbid(unsafe_code)]

//! Convert measured physical handles to logical keys before applying patches.
//! Keep wire spelling checks separate from projection labels.
use crate::{
    array::{self, Element, Patch, Value},
    context::Context,
    counters, groups,
    records::parent,
    roster::read_account,
    rpc,
};
use vrf_data::{Catalog, Scope};
use vrf_decode::{DecodedValue, FieldType, decode_field, wire::health};
use vrf_engine::ReplayRecords;
use vrf_records::{FieldRecord, PacketSchema};

const ROUNDS: u32 = 3_363_157_907;

fn member(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    container: u32,
    handle: u32,
) -> Option<array::Member> {
    let late = matches!(catalog.build.version(), "13.10" | "13.11" | "china-13.11");
    let key = match (late, handle) {
        (false, 36 | 71) | (true, 37) => return None,
        (true, 38..=72) => handle - 1,
        (true, 73..) => handle - 2,
        _ => handle,
    };
    let (parent_crc, origin) = match (container, key) {
        (2, 3..=4) => (ROUNDS, 2),
        (4, 5..=10 | 98..=108) => (385_022_507, 4),
        (10, 11..=26 | 61 | 96) => (1_722_537_436, 10),
        (26, 27..=36 | 44) => (2_666_639_944, 26),
        (44, 45..=50) => (1_079_137_736, 44 + u32::from(late)),
        (61, 62..=71 | 79) => (3_232_674_248, 61 + u32::from(late)),
        (79, 80..=85) => (2_511_148_387, 79 + 2 * u32::from(late)),
        _ => return None,
    };
    let (name, crc) = schema.field(groups::REPORT, handle)?;
    let relative = if key == 71 {
        10
    } else {
        handle.checked_sub(origin)?
    };
    let edge = catalog.member(ROUNDS, parent_crc, relative, crc, name)?;
    let label = match key {
        26 => "DealtInteractions",
        44 | 79 if !late => "Regions",
        _ => edge.name,
    };
    Some((key, label, matches!(key, 4 | 10 | 26 | 44 | 61 | 79)))
}

pub(super) fn integer(row: &FieldRecord) -> Option<i32> {
    row.value_i64()?;
    health::field_int(row).ok()
}
pub(super) fn amount(row: &FieldRecord) -> Option<f32> {
    row.value_f64()?;
    health::field_float(row).ok()
}
pub(super) fn boolean(row: &FieldRecord) -> Option<bool> {
    row.value_bool()?;
    health::field_bool(row).ok()
}

fn scalar(key: u32, row: &FieldRecord) -> bool {
    match key {
        3 | 5 | 19 | 21 | 46 | 81 | 96 => integer(row).is_some(),
        7 | 8 | 15 | 16 | 18 | 20 | 28 | 29 | 32 | 33 | 47 | 63 | 64 | 67 | 68 | 82 | 100 | 101
        | 106 | 107 => amount(row).is_some(),
        22 | 25 | 48 | 49 | 83 | 84 | 103 => boolean(row).is_some(),
        9 | 17 | 30 | 34 | 45 | 65 | 69 | 80 | 102 | 108 => rpc::byte(row, 8).is_some(),
        23 => matches!(rpc::byte(row, 5), Some(0..=15)),
        11 => read_account(row).is_some(),
        12 => row.raw_bits.as_deref().is_some_and(|bytes| {
            match decode_field(FieldType::FName, bytes, row.bit_count) {
                Ok(DecodedValue::Str(name)) => row.value_str() == Some(name.as_str()),
                _ => false,
            }
        }),
        104 => crate::checked_location(row).is_some(),
        _ => rpc::reference(row).is_some(),
    }
}

fn valid(patch: &Patch<'_>) -> bool {
    patch
        .items
        .iter()
        .flat_map(|v| &v.fields)
        .all(|(key, v)| match v {
            Value::Nested(tree) => valid(tree),
            Value::Child(_, row) => scalar(*key, row),
        })
}

fn initial(round: &Element<'_>) -> bool {
    let Some(reports) = round.nested(4) else {
        return false;
    };
    let [view] = reports.items.as_slice() else {
        return false;
    };
    let n = Some(round.index as i32);
    round.fields.len() == 2
        && round.child(3).and_then(|(_, f)| integer(f)) == n
        && reports.size == 1
        && view.index == 0
        && view.fields.len() == 16
        && view.child(5).and_then(|(_, f)| integer(f)) == n
        && view.nested(10).is_none()
        && view.child(98).and_then(|(_, f)| rpc::reference(f)) == Some(0)
        && view.child(103).and_then(|(_, f)| boolean(f)) == Some(false)
}

fn initial_only(patch: &Patch<'_>, snapshot: bool) -> bool {
    if !snapshot {
        return matches!(&*patch.items, [entry] if entry.index + 1 == patch.size && initial(entry));
    }
    patch.size != 0
        && patch.items.len() == patch.size as usize
        && patch
            .items
            .iter()
            .enumerate()
            .all(|(i, item)| item.index as usize == i && initial(item))
}

pub(super) fn read<'a>(
    ctx: &Context,
    batch: ReplayRecords<'a>,
    i: usize,
    ordinal: u64,
    snapshot: bool,
) -> Option<(Patch<'a>, u64)> {
    let row = &batch.fields[i];
    let id = row.object_net_guid?;
    if id == 0
        || id & 1 != 0
        || id == row.actor_net_guid
        || row.group_path.as_ref() != groups::REPORT
        || ctx.actors().class_at(row) != Some(groups::INFO)
        || !counters::declared(batch.schema, row, 2, "Rounds", ROUNDS)
    {
        return None;
    }
    let scope = if snapshot {
        Scope::Checkpoint
    } else {
        Scope::Main
    };
    let catalog = Catalog::for_branch(ctx.stream.branch.as_deref()?, scope)?;
    let rows = parent(batch.fields, i, "Rounds");
    let patch = array::decode(rows, ordinal, 2, false, |p, h| {
        member(catalog, batch.schema, p, h)
    })?;
    if matches!(catalog.build.version(), "12.10" | "12.11" | "13.00")
        && !initial_only(&patch, snapshot)
    {
        return None;
    }
    valid(&patch).then_some((patch, ordinal + 1 - rows.len() as u64))
}
