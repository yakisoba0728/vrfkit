//! A RoundInfos parent is authoritative only when its exact signed values
//! and the entire emitted child sequence agree, including sparse slots.

use vrf_bitio::BitReader;
use vrf_decode::structs::decode_round_infos;

use super::{Error, FieldRecord, PacketSchema, Updates, VIEW, declaration};
use crate::gameplay::{economy::owners::Delta, records::split_index};

const ARRAY: &str = "RoundInfos";
const MEMBERS: [(&str, u32); 5] = [
    ("RoundNumber", 3_206_196_468),
    ("StartOfRoundMoney", 2_663_644_575),
    ("StartOfRoundLoadoutValue", 645_144_304),
    ("EndOfRoundMoney", 37_311_277),
    ("EndOfRoundLoadoutValue", 1_601_533_977),
];

pub(super) fn read(
    schema: PacketSchema<'_>,
    handle: u32,
    rows: &[FieldRecord],
    ordinal: u64,
    updates: &mut Updates,
) -> Result<(), Error> {
    let (row, children) = rows.split_last().ok_or(Error::RoundInfos)?;
    declaration(schema, row, handle, (ARRAY, 2_783_881_932))?;
    // Both measured layouts fit in 48 slots. Restrict the blob decoder
    // to these five declarations, even if the group repeats a name.
    let mut names = [None; 48];
    for (offset, sig) in MEMBERS.into_iter().enumerate() {
        let index = handle as usize + 1 + offset;
        if schema.field(VIEW, index as u32) != Some(sig) {
            return Err(Error::Field);
        }
        names[index] = Some(sig.0);
    }
    let raw = row.raw_bits.as_deref().ok_or(Error::RoundInfos)?;
    if !row.value.is_none() || !vrf_decode::is_zero_padded(raw, row.bit_count) {
        return Err(Error::RoundInfos);
    }
    let mut reader =
        BitReader::with_bit_len(raw, row.bit_count.into()).map_err(|_| Error::RoundInfos)?;
    let decoded = decode_round_infos(&mut reader, &names).map_err(|_| Error::RoundInfos)?;
    let mut seen = children.iter();
    for info in decoded {
        let values = [
            info.round_number,
            info.start_of_round_money,
            info.start_of_round_loadout_value,
            info.end_of_round_money,
            info.end_of_round_loadout_value,
        ];
        if values.iter().all(Option::is_none) {
            continue;
        }
        for ((name, _), value) in MEMBERS.into_iter().zip(values) {
            let Some(value) = value else { continue };
            let child = seen.next().ok_or(Error::RoundInfos)?;
            let key = child
                .field_name
                .as_deref()
                .and_then(|n| n.strip_prefix(ARRAY))
                .and_then(split_index);
            if key != Some((info.index as usize, name))
                || child.value_i64() != Some(value.into())
                || child.handle != 0
                || child.bit_count != 0
                || child.compatible_checksum.is_some()
                || child.raw_bits.is_some()
            {
                return Err(Error::RoundInfos);
            }
        }
        updates.push(Delta {
            point: (row.time_ms, row.packet_id),
            ordinal,
            actor: row.actor_net_guid,
            info,
        });
    }
    if seen.next().is_some() {
        return Err(Error::RoundInfos);
    }
    Ok(())
}
