use super::*;
use crate::groups::{
    BOMB_STATE_CNC, DOWNED_BASE, DOWNED_POINT, SWIFT_STATE_CNC, TEMPORARY_BASE, TEMPORARY_POINT,
};
use vrf_schema::NetworkGuid;

const COMPONENT: &str = "/Script/ShooterGame.LifeStateEventsComponent_ClassNetCache";

struct Fixture {
    cache: NetGuidCache,
    row: FieldRecord,
    group: &'static str,
    parent: u32,
}

impl Fixture {
    fn new(route: Route, parent: u32, swift: bool) -> Self {
        let (group, slot, crc) = match route {
            Route::TemporaryDeathBase => (TEMPORARY_BASE, 21, 3867273617),
            Route::TemporaryDeathPoint => (TEMPORARY_POINT, 22, 2563080754),
            Route::DownedBase => (DOWNED_BASE, 0, 1184978359),
            Route::DownedPoint => (DOWNED_POINT, 1, 2458579694),
            _ => panic!(),
        };
        let down = slot < 2;
        let path = match (down, swift) {
            (true, _) => COMPONENT,
            (false, true) => SWIFT_STATE_CNC,
            _ => BOMB_STATE_CNC,
        };
        let params = if matches!(route, Route::TemporaryDeathPoint | Route::DownedPoint) {
            [1586954979, 2985638132, 2384793873, 1890135745, 592661714]
        } else {
            [3810534704, 3104845624, 3993067715, 3252486140, 3294617829]
        };
        let function = group.rsplit_once(':').unwrap().1;
        let mut cache = NetGuidCache::new();
        declare(&mut cache, 1, path, slot, &[(function, crc)]);
        let names = [
            "LifeChangeEvents",
            "ChangedComponent",
            "LifeResult",
            "DeltaLife",
            "bAliveAfterChange",
        ];
        declare(
            &mut cache,
            2,
            group,
            parent,
            &names.into_iter().zip(params).collect::<Vec<_>>(),
        );
        let mut bits = BitWriter::new();
        bits.int_packed(3);
        for (i, name) in [
            "AttachedDamageSection",
            "ShieldDamageSection",
            "HealthDamageSection",
        ]
        .into_iter()
        .enumerate()
        {
            let id = 160 + 2 * i as u32;
            cache
                .set_net_guid_path(id, name, Some(NetworkGuid(12)))
                .unwrap();
            vrf_testkit::life_change(&mut bits, parent, i as u32, id, 0., -(i as f32), true);
        }
        let (raw, n) = bits.int_packed(0).finish();
        let mut row = field(
            path,
            slot,
            &format!("{function}.LifeChangeEvents"),
            params[0],
            &raw,
        );
        row.bit_count = n;
        if down {
            cache
                .set_net_guid_path(6, "LifeStateEventsComponent", Some(NetworkGuid(4)))
                .unwrap();
        } else {
            row.object_net_guid = None;
        }
        Self {
            cache,
            row,
            group,
            parent,
        }
    }

    fn observe(&self, branch: &str, checkpoint: bool) -> Result<Value, Error> {
        let mut capture = Capture::scoped(branch, checkpoint);
        let fields = [
            field("Other", 2, "LifeChangeEvents[0].LifeResult", 0, &[0]),
            self.row.clone(),
        ];
        capture.rpc(&self.cache, &fields, self.group, self.parent);
        let [obs] = capture.rows.as_slice() else {
            panic!()
        };
        assert_eq!(obs.fields, 1..2);
        let counts = capture.counts.get(obs.route);
        if let Ok(Value::LifeNotification(changes)) = &obs.value {
            let n = changes.len() as u64;
            assert_eq!((counts.elements, counts.leaves), (n, 4 * n));
            assert_eq!(counts.consumed_bits, u64::from(self.row.bit_count));
        }
        obs.value.clone()
    }
}

#[test]
fn compare_each_notification_to_its_own_function_and_local_members() {
    for (route, version, parent) in [
        (Route::TemporaryDeathBase, "13.04", 11),
        (Route::TemporaryDeathPoint, "11.10", 11),
        (Route::TemporaryDeathPoint, "china-13.11", 12),
        (Route::DownedBase, "13.02", 11),
        (Route::DownedPoint, "13.11", 12),
    ] {
        let mut f = Fixture::new(route, parent, false);
        let Ok(Value::LifeNotification(changes)) = f.observe(version, false) else {
            panic!()
        };
        assert_eq!(changes.last().unwrap().delta_life, -2.);
        assert!(changes.iter().all(|v| v.alive_after_change));
        assert_eq!(f.observe(version, true), Err(Error::Unmeasured));
        assert_eq!(f.observe("12.06", false), Err(Error::Unmeasured));
        set_field(&mut f.cache, 2, parent + 3, "DeltaLife", 1);
        assert_eq!(f.observe(version, false), Err(Error::Declaration));
    }
}

#[test]
fn shifted_point_without_an_attachment_still_requires_shield_and_health() {
    let mut f = Fixture::new(Route::TemporaryDeathPoint, 12, false);
    let mut bits = BitWriter::new();
    bits.int_packed(2);
    vrf_testkit::life_change(&mut bits, 12, 0, 162, 0., 0., true);
    vrf_testkit::life_change(&mut bits, 12, 1, 164, 100., -10., true);
    let (raw, n) = bits.int_packed(0).finish();
    f.row.bit_count = n;
    f.row.raw_bits = Some(raw.into());
    let Ok(Value::LifeNotification(changes)) = f.observe("13.11", false) else {
        panic!()
    };
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[1].life_result, 100.);
    assert_eq!(changes[1].delta_life, -10.);
    assert_eq!(
        f.observe("13.10", false),
        Err(Error::LifeNotification(
            vrf_decode::temporary_death::Error::Layout,
        ))
    );
    f.cache
        .set_net_guid_path(162, "AttachedDamageSection", Some(NetworkGuid(12)))
        .unwrap();
    assert_eq!(f.observe("13.11", false), Err(Error::Declaration));
}

#[test]
fn inherited_function_component_and_reference_are_not_interchangeable() {
    let mut f = Fixture::new(Route::TemporaryDeathPoint, 12, true);
    let Ok(Value::LifeNotification(changes)) = f.observe("13.10", false) else {
        panic!()
    };
    assert_eq!(changes.len(), 3);
    assert_eq!(
        f.observe("13.11", false),
        Ok(Value::LifeNotification(changes))
    );
    assert_eq!(f.observe("china-13.11", false), Err(Error::Declaration));
    f.group = DOWNED_POINT;
    assert_eq!(f.observe("13.10", false), Err(Error::Declaration));
    let mut f = Fixture::new(Route::DownedPoint, 11, false);
    f.row.actor_net_guid = 8;
    assert_eq!(f.observe("13.02", false), Err(Error::Declaration));
    f.row.actor_net_guid = 4;
    f.cache
        .set_net_guid_path(160, "Other", Some(NetworkGuid(12)))
        .unwrap();
    assert_eq!(f.observe("13.02", false), Err(Error::Declaration));
}
