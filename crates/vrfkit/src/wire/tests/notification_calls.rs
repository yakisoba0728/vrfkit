use super::*;

const MAGE: &str = "/Game/Characters/Mage/Mage_PC.Mage_PC_C_ClassNetCache";
const PAWN: &str = "/Game/Characters/Sample/Sample_PC.Sample_PC_C_ClassNetCache";
const BOMB: &str = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C_ClassNetCache";

struct TestCall {
    cache: NetGuidCache,
    function: &'static str,
    params: &'static str,
    row: FieldRecord,
    bits: BitWriter,
}

impl TestCall {
    fn new(path: &str, slot: u32, code: Option<u8>, declared: bool) -> Self {
        let (function, crc, params, member, signature, width) = if path == BOMB {
            (
                BEEP_RPC,
                3522596993,
                "/Game/GameModes/Bomb/PlantedBomb.PlantedBomb_C:MulticastBeep",
                "BombTickState",
                1266963872,
                3,
            )
        } else {
            (
                HALO_RPC,
                30883245,
                "/Game/Characters/_Core/BasePlayerCharacter.BasePlayerCharacter_C:UpdateHalosEvent",
                "CommActionEnum",
                2753932650,
                7,
            )
        };
        let mut cache = NetGuidCache::new();
        declare(&mut cache, 1, path, slot, &[(function, crc)]);
        if declared {
            declare(&mut cache, 2, params, 0, &[(member, signature)]);
        }
        let mut bits = BitWriter::new();
        bits.bit(false);
        let mut row = if let Some(code) = code {
            bits.int_packed(1)
                .int_packed(width)
                .bits(code.into(), width);
            let mut row = field(
                path,
                slot,
                &format!("{function}.{member}"),
                signature,
                &[code],
            );
            row.bit_count = width;
            row
        } else {
            let mut row = field(path, slot, function, 0, &[0, 0]);
            row.compatible_checksum = None;
            row.bit_count = 9;
            row
        };
        row.object_net_guid = None;
        bits.int_packed(0);
        Self {
            cache,
            function,
            params,
            row,
            bits,
        }
    }

    fn decode(&self, parameters: Option<&str>, checkpoint: bool, branch: &str) -> Capture {
        let mut capture = Capture::new(branch, Routes::ALL);
        if checkpoint {
            capture.set_checkpoint();
        }
        let (raw, n) = self.bits.finish();
        let reader = BitReader::with_bit_len(&raw, n.into()).unwrap();
        let call = capture
            .capture_call(
                &self.row.group_path,
                self.row.handle,
                Some(self.function),
                &reader,
            )
            .unwrap();
        capture.call(
            &self.cache,
            std::slice::from_ref(&self.row),
            0,
            parameters,
            call,
        );
        assert_eq!(capture.rows[0].fields, 0..1);
        capture
    }
}

#[test]
fn empty_notifications_are_observed_even_before_the_first_parameter_group() {
    for (path, slot, route, width) in [
        (MAGE, 1, Route::HaloAction, 7),
        (PAWN, 0, Route::HaloAction, 7),
        (BOMB, 1, Route::BombBeep, 3),
    ] {
        for (code, declared) in [(None, false), (None, true), (Some(4), true)] {
            let test = TestCall::new(path, slot, code, declared);
            let capture = test.decode(declared.then_some(test.params), false, BUILD);
            let obs = &capture.rows[0];
            assert_eq!(obs.route, route);
            assert_eq!(
                obs.value,
                Ok(if path == BOMB {
                    Value::BombBeep(code)
                } else {
                    Value::HaloAction(code)
                })
            );
            let c = capture.counts.get(route);
            assert_eq!(
                (c.decoded, c.elements, c.leaves, c.consumed_bits),
                (
                    1,
                    1,
                    u64::from(code.is_some()),
                    if code.is_some() { width } else { 9 }
                )
            );
            for (cp, b) in [(true, BUILD), (false, "++Ares-Core+release-12.11")] {
                assert_eq!(
                    test.decode(declared.then_some(test.params), cp, b).rows[0].value,
                    Err(Error::Unmeasured)
                );
            }
        }
    }
}

#[test]
fn an_empty_beep_does_not_establish_tick_state_support() {
    for code in [None, Some(1)] {
        let test = TestCall::new(BOMB, 1, code, true);
        let capture = test.decode(Some(test.params), false, "++Ares-Core+release-13.09");
        assert_eq!(
            capture.rows[0].value,
            if code.is_none() {
                Ok(Value::BombBeep(None))
            } else {
                Err(Error::Unmeasured)
            }
        );
    }
}

#[test]
fn ambiguous_absent_or_contradictory_notification_declarations_stay_raw() {
    let refusal = |t: &TestCall, params: Option<&str>| {
        let capture = t.decode(params, false, BUILD);
        assert_eq!(capture.rows[0].value, Err(Error::Declaration));
        assert_eq!(capture.counts.get(capture.rows[0].route).consumed_bits, 0);
    };
    for (path, slot) in [(MAGE, 0), (PAWN, 1), (BOMB, 0), ("Other", 0)] {
        let test = TestCall::new(path, slot, Some(4), true);
        refusal(&test, Some(test.params));
    }
    let test = TestCall::new(PAWN, 0, Some(7), false);
    refusal(&test, None);
    refusal(&test, Some(test.params));
    let mut test = TestCall::new(BOMB, 1, None, true);
    refusal(&test, None);
    refusal(&test, Some("unrelated"));
    declare(
        &mut test.cache,
        3,
        "Other:MulticastBeep",
        0,
        &[("BombTickState", 1266963872)],
    );
    refusal(&test, None);
    for i in 0..6 {
        let mut test = TestCall::new(PAWN, 0, Some(7), true);
        match i {
            0 => test.row.actor_net_guid = 0,
            1 => test.row.actor_net_guid = 3,
            2 => test.row.object_net_guid = Some(8),
            3 => test.row.field_name = Some("UpdateHalosEvent.Unknown".into()),
            4 => test.row.compatible_checksum = Some(0),
            _ => test.row.value = FieldValue::Bool(true),
        }
        refusal(&test, Some(test.params));
    }
}

#[test]
fn notification_requires_both_the_bounded_rpc_and_exact_exported_row() {
    for code in [None, Some(4)] {
        for i in 0..3 {
            let mut test = TestCall::new(BOMB, 1, code, true);
            match i {
                0 => {
                    test.bits.bit(false);
                }
                1 => test.row.bit_count -= 1,
                _ => test.row.raw_bits.as_mut().unwrap()[0] ^= 1,
            }
            let capture = test.decode(Some(test.params), false, BUILD);
            assert!(matches!(capture.rows[0].value, Err(Error::Notification(_))));
            assert_eq!(capture.counts.get(Route::BombBeep).wire_errors, 1);
        }
    }
}
