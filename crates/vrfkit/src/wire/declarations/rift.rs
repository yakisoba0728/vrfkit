use super::{
    Error, FieldRecord, NetFieldExportGroup, NetGuidCache, Plan, Signature, SnapshotScope, Value,
    argument, call_group, declares, matches_call, require, source_component,
};
use vrf_bitio::BitReader;
use vrf_decode::replicated::{RiftTimer, RiftUpdate};

macro_rules! path {
    ($tail:literal) => {
        concat!(
            "/Game/Characters/Rift/Global/Comp_Rift_X_RiftTracker.Comp_Rift_X_RiftTracker_C",
            $tail
        )
    };
}
const GROUP: &str = path!("");
const RECEIVER: &str = path!("_ClassNetCache");
const PARAMS: &str = path!(":MultiCastStartTimer");
pub(in crate::wire) const RPC: &str = "MultiCastStartTimer";
const ARGS: &[Signature] = &[
    ("NewRefeshTime", 3_019_889_415),
    ("TotalRefreshTime", 4_007_466_311),
];
const PARENT: Signature = ("RiftReplenishTimesWithCD", 2_278_557_060);

pub(super) fn measured(version: &str) -> bool {
    matches!(
        version,
        "11.10"
            | "12.04"
            | "12.05"
            | "12.07"
            | "12.09"
            | "13.01"
            | "13.02"
            | "13.04"
            | "13.05"
            | "13.10"
            | "13.11"
    )
}

fn owner(cache: &NetGuidCache, row: &FieldRecord, path: &str) -> bool {
    row.actor_net_guid & 1 == 0
        && row.value.is_none()
        && source_component(cache, row, path, |s| s == "Comp_Rift_X_RiftTracker")
}

fn member(
    group: &NetFieldExportGroup,
    slot: u32,
    prefix: &str,
    checksum: u32,
    direct: u32,
) -> bool {
    group.get_field(slot).is_some_and(|f| {
        f.compatible_checksum == checksum
            && crate::wire::generated_name(&f.name, prefix)
            && vrf_schema::property_checksum(&f.name, "float", 0) == Some(direct)
    })
}

pub(super) fn property(
    cache: &NetGuidCache,
    group: &NetFieldExportGroup,
    row: &FieldRecord,
    scope: SnapshotScope,
    raw: &[u8],
) -> Result<Value, Error> {
    require(
        owner(cache, row, GROUP)
            && group.path == GROUP
            && row.handle == 2
            && row.compatible_checksum == Some(PARENT.1)
            && declares(group, 2, &[PARENT])
            && member(group, 3, "RechargeEndTime_4_", 41_516_519, 294_737_550)
            && member(group, 4, "RechargeSeconds_5_", 2_155_748_084, 2_476_093_853),
    )?;
    let delta = RiftUpdate::decode(raw, row.bit_count)?;
    if scope == SnapshotScope::Checkpoint && delta != RiftUpdate::Clear {
        return Err(Error::Unmeasured);
    }
    Ok(Value::RiftReplenishTimes(delta))
}

impl Plan {
    pub(in crate::wire) fn rift_timer(
        self,
        cache: &NetGuidCache,
        rows: &[FieldRecord],
        parameters: Option<&str>,
        bits: BitReader<'_>,
    ) -> Result<Value, Error> {
        if !self.rift {
            return Err(Error::Unmeasured);
        }
        let [first, second] = rows else {
            return Err(Error::Declaration);
        };
        let group = call_group(cache, parameters, RECEIVER, 1, (RPC, 2_854_659_980), PARAMS)?;
        require(
            owner(cache, first, RECEIVER)
                && declares(group, 0, ARGS)
                && rows.iter().zip(ARGS).all(|(r, &sig)| {
                    r.value.is_none() && r.bit_count == 64 && argument(first, r, 1, RPC, sig)
                })
                && matches_call(bits, rows),
        )?;
        let word = |r: &FieldRecord| {
            r.raw_bits
                .as_deref()
                .and_then(|s| s.try_into().ok())
                .ok_or(Error::Declaration)
        };
        Ok(Value::RiftStartTimer(RiftTimer::arguments(
            word(first)?,
            word(second)?,
        )?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{
        Capture, Route, Routes,
        tests::{declare, field},
    };
    use vrf_schema::NetworkGuid;
    use vrf_testkit::{BitWrite, BitWriter};

    #[test]
    fn declarations_pin_the_native_argument_width_and_spelling() {
        assert_eq!(
            vrf_schema::property_checksum(PARENT.0, "TArray", 0),
            Some(PARENT.1)
        );
        for &(name, checksum) in ARGS {
            assert_eq!(
                vrf_schema::property_checksum(name, "double", 0),
                Some(checksum)
            );
        }
    }

    #[test]
    fn generated_names_include_the_live_suffix_even_on_a_clear() {
        let prefix = "RechargeEndTime_4_";
        let name = format!("{prefix}{}", "A".repeat(32));
        let direct = vrf_schema::property_checksum(&name, "float", 0).unwrap();
        let mut cache = NetGuidCache::new();
        declare(&mut cache, 1, GROUP, 2, &[PARENT, (&name, 41_516_519)]);
        let group = cache.get_group_by_path(GROUP).unwrap();
        assert!(member(group, 3, prefix, 41_516_519, direct));
        assert!(!member(group, 3, prefix, 41_516_519, direct ^ 1));
        assert!(!member(group, 3, prefix, 41_516_518, direct));
        assert!(!member(group, 3, "RechargeEndTime_", 41_516_519, direct));
        assert!(!member(group, 4, prefix, 41_516_519, direct));
        cache
            .set_net_guid_path(6, "Comp_Rift_X_RiftTracker", Some(NetworkGuid(4)))
            .unwrap();
        let row = field(GROUP, 2, PARENT.0, PARENT.1, &[0; 2]);
        let mut capture = Capture::new("++Ares-Core+release-13.11", Routes::ALL);
        capture.block(&cache, &[row]);
        assert_eq!(capture.rows[0].value, Err(Error::Declaration));
    }

    #[test]
    fn timer_needs_both_words_from_one_exact_call() {
        let mut cache = NetGuidCache::new();
        declare(&mut cache, 1, RECEIVER, 1, &[(RPC, 2_854_659_980)]);
        declare(&mut cache, 2, PARAMS, 0, ARGS);
        cache
            .set_net_guid_path(6, "Comp_Rift_X_RiftTracker", Some(NetworkGuid(4)))
            .unwrap();
        let mut payload = BitWriter::new();
        payload.bit(false);
        let mut fields = Vec::new();
        for (i, (&(name, crc), v)) in ARGS.iter().zip([123.456789_f64, 8.0]).enumerate() {
            fields.push(field(
                RECEIVER,
                1,
                &format!("{RPC}.{name}"),
                crc,
                &v.to_le_bytes(),
            ));
            payload
                .int_packed(i as u32 + 1)
                .int_packed(64)
                .bits(v.to_bits(), 64);
        }
        let (raw, n) = payload.int_packed(0).finish();
        let call = |rows: &[FieldRecord], version: &str, width: u32| {
            let mut capture = Capture::new(
                &format!("++Ares-Core+release-{version}"),
                Routes::only(&[Route::RiftStartTimer]),
            );
            let body = BitReader::with_bit_len(&raw, width.into()).unwrap();
            let call = capture.capture_call(RECEIVER, 1, Some(RPC), &body).unwrap();
            capture.call(&cache, rows, 0, Some(PARAMS), call);
            assert_eq!(capture.rows[0].fields, 0..rows.len());
            capture.rows.pop().unwrap().value
        };
        let Ok(Value::RiftStartTimer(timer)) = call(&fields, "13.11", n) else {
            panic!()
        };
        assert_eq!(timer.recharge_end_time, 123.456789);
        assert_eq!(timer.recharge_seconds, 8.0);
        assert_eq!(call(&fields, "china-13.11", n), Err(Error::Unmeasured));
        assert!(call(&fields, "13.11", n - 8).is_err());
        assert!(call(&fields[..1], "13.11", n).is_err());
        fields[1].actor_net_guid += 2;
        assert!(call(&fields, "13.11", n).is_err());
        fields[1].actor_net_guid -= 2;
        fields[1].raw_bits.as_mut().unwrap()[0] ^= 1;
        assert!(call(&fields, "13.11", n).is_err());
    }
}
