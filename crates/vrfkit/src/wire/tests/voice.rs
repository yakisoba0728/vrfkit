use super::*;
use VoiceRequest::*;
use vrf_net::types::NetworkGuid;

const COMPONENT: &str = "/Game/Audio/VOComponent/Sample.SampleVOComponent_C_ClassNetCache";
const BOUNTY: &str =
    "/Game/Audio/VOComponent/AudBountyHunterVOComponent.AudBountyHunterVOComponent_C_ClassNetCache";
const TOKEN: &str = "Play_VO_BountyHunter_MatchS_Chat_BountyHunterSmonk";
const EARLY: u32 = 3577416193;
const LATE: u32 = 2146801015;

struct Request {
    cache: NetGuidCache,
    group: String,
    event: FieldRecord,
    priority: FieldRecord,
}

impl Request {
    fn new(request: VoiceRequest, path: &str, priority_crc: u32) -> Self {
        let mut cache = NetGuidCache::new();
        let (slot, function, crc) = match request {
            ToTeam => (2, "TriggerVOLineToTeam", 2373596187),
            ToAll => (1, "TriggerVOLineToAll", 1677810941),
        };
        let group = format!("/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:{function}");
        declare(&mut cache, 1, path, slot, &[(function, crc)]);
        declare(
            &mut cache,
            2,
            &group,
            0,
            &[("Event", 2578340958), ("Priority", priority_crc)],
        );
        let label = if path == BOUNTY {
            "AudBountyHunterVOComponent"
        } else {
            "SampleVOComponent"
        };
        cache
            .set_net_guid_path(6, label, Some(NetworkGuid(4)))
            .unwrap();
        cache
            .set_net_guid_path(129, "Play_Sample", Some(NetworkGuid(131)))
            .unwrap();
        cache
            .set_net_guid_path(131, "/Game/WwiseAudio/Events/VO/Test/Play_Sample", None)
            .unwrap();
        let event = field(
            path,
            slot,
            &format!("{function}.Event"),
            2578340958,
            &[3, 2],
        );
        let mut priority = field(
            path,
            slot,
            &format!("{function}.Priority"),
            priority_crc,
            &[1],
        );
        priority.bit_count = 3;
        Self {
            cache,
            group,
            event,
            priority,
        }
    }

    fn capture(&self, build: &str, selection: Routes) -> Capture {
        let mut capture = Capture::new(&format!("++Ares-Core+release-{build}"), selection);
        let rows = [self.event.clone(), self.priority.clone()];
        capture.rpc(&self.cache, &rows[..1], &self.group, 0);
        capture.rpc(&self.cache, &rows, &self.group, 1);
        capture.block(&self.cache, &rows);
        capture
    }
}

#[test]
fn voice_request_parameters_have_separate_ranges_and_selection() {
    for kind in [ToTeam, ToAll] {
        let r = Request::new(kind, COMPONENT, LATE);
        let selected = r.capture("13.11", Routes::only(&[Route::VoicePriority]));
        let both = r.capture("13.11", Routes::ALL);
        assert_eq!(both.rows.len(), 2);
        assert_eq!(both.rows[0].fields, 0..1);
        assert_eq!(both.rows[1].fields, 1..2);
        assert_eq!(selected.rows, both.rows[1..]);
        assert_eq!(
            *selected.counts.get(Route::VoiceEvent),
            RouteCounts::default()
        );
        assert_eq!(
            both.rows[0].value,
            Ok(Value::VoiceEvent(VoiceEvent {
                request: kind,
                net_guid: 129,
                name: "Play_Sample".into(),
                package: "/Game/WwiseAudio/Events/VO/Test/Play_Sample".into(),
            }))
        );
        assert_eq!(
            both.rows[1].value,
            Ok(Value::VoicePriority {
                request: kind,
                code: 1
            })
        );
        for (route, bits) in [(Route::VoiceEvent, 16), (Route::VoicePriority, 3)] {
            let c = both.counts.get(route);
            assert_eq!(
                (c.observed, c.decoded, c.consumed_bits, c.elements, c.leaves),
                (1, 1, bits, 1, 1)
            );
        }
        let mut cp = Capture::new(BUILD, Routes::ALL);
        cp.set_checkpoint();
        cp.rpc(&r.cache, &[r.event], &r.group, 0);
        assert_eq!(cp.rows[0].value, Err(Error::Unmeasured));
    }
}

#[test]
fn priority_codes_depend_on_both_the_function_and_the_declaration_version() {
    for (kind, build, crc, codes) in [
        (ToTeam, "12.07", EARLY, &[1, 2, 3][..]),
        (ToTeam, "12.08", LATE, &[1, 2, 3, 4]),
        (ToAll, "12.07", EARLY, &[1, 3, 5]),
        (ToAll, "12.08", LATE, &[1, 3, 4, 5, 6]),
    ] {
        let mut r = Request::new(kind, COMPONENT, crc);
        for code in 0..=8 {
            r.priority.raw_bits.as_mut().unwrap()[0] = code;
            let obs = r.capture(build, Routes::ALL);
            assert_eq!(
                obs.rows[1].value,
                if codes.contains(&code) {
                    Ok(Value::VoicePriority {
                        request: kind,
                        code,
                    })
                } else {
                    Err(Error::Code)
                }
            );
        }
        let other = if build == "12.07" { "12.08" } else { "12.07" };
        assert_eq!(
            r.capture(other, Routes::ALL).rows[1].value,
            Err(Error::Declaration)
        );
    }
    let request = Request::new(ToAll, COMPONENT, LATE);
    assert!(
        request
            .capture("12.11", Routes::ALL)
            .rows
            .iter()
            .all(|o| o.value == Err(Error::Unmeasured))
    );
}

#[test]
fn component_identity_and_function_slot_are_live_for_both_parameters() {
    for change in 0..5 {
        let mut r = Request::new(ToTeam, COMPONENT, LATE);
        match change {
            0 => r
                .cache
                .set_net_guid_path(6, "OtherVOComponent", Some(NetworkGuid(4)))
                .unwrap(),
            1 => r
                .cache
                .set_net_guid_path(6, "SampleVOComponent", Some(NetworkGuid(8)))
                .unwrap(),
            2 => r.group.push_str("Changed"),
            3 => {
                r.event.handle = 1;
                r.priority.handle = 1;
            }
            _ => {
                r.event.object_net_guid = None;
                r.priority.object_net_guid = None;
            }
        }
        let capture = r.capture("13.11", Routes::ALL);
        assert!(
            capture
                .rows
                .iter()
                .all(|v| v.value == Err(Error::Declaration))
        );
    }
}

#[test]
fn a_voice_event_needs_a_canonical_guid_and_matching_static_package() {
    for change in 0..7 {
        let mut r = Request::new(ToAll, COMPONENT, LATE);
        match change {
            0 => r.cache.set_net_guid_path(129, "Play_Sample", None).unwrap(),
            1 => r
                .cache
                .set_net_guid_path(129, "Play_Other", Some(NetworkGuid(131)))
                .unwrap(),
            2 => r
                .cache
                .set_net_guid_path(131, "/Game/Other/Play_Sample", None)
                .unwrap(),
            3 => r
                .cache
                .set_net_guid_path(
                    131,
                    "/Game/WwiseAudio/Events/VO/Test/Play_Sample",
                    Some(NetworkGuid(133)),
                )
                .unwrap(),
            4 => r.event.raw_bits.as_mut().unwrap()[1] = 0,
            5 => r.event.raw_bits.as_mut().unwrap()[0] = 1,
            _ => r.event.value = FieldValue::I64(130),
        }
        let capture = r.capture("13.11", Routes::ALL);
        assert!(capture.rows[0].value.is_err());
        assert!(capture.rows[1].value.is_ok());
    }
}

#[test]
fn the_one_extra_voice_package_is_function_component_and_build_specific() {
    for (kind, path, build, ok) in [
        (ToTeam, BOUNTY, "13.01", true),
        (ToTeam, BOUNTY, "13.06", false),
        (ToTeam, BOUNTY, "china-13.11", false),
        (ToAll, BOUNTY, "13.01", false),
        (ToTeam, COMPONENT, "13.01", false),
    ] {
        let mut r = Request::new(kind, path, LATE);
        r.cache
            .set_net_guid_path(129, TOKEN, Some(NetworkGuid(131)))
            .unwrap();
        r.cache
            .set_net_guid_path(
                131,
                format!("/Game/WwiseAudio/Events/Default_Work_Unit/{TOKEN}"),
                None,
            )
            .unwrap();
        assert_eq!(r.capture(build, Routes::ALL).rows[0].value.is_ok(), ok);
    }
}
