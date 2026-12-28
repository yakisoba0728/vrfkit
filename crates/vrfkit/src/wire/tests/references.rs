use super::*;
use vrf_schema::NetworkGuid;

const CONTEXT: &str = "/Script/ShooterGame.ActorListTransitionContext";
const FINITE: &str = "/Script/ShooterGame.FiniteSpeedMovementComponent";
const PRECALCULATED: &str = "/Script/ShooterGame.PrecalculatedProjectileMovementComponent";
const CURVE: &str = "/Game/Characters/Components/Comp_Projectile_FloatCurveMovement.Comp_Projectile_FloatCurveMovement_C";

fn source(path: &str, slot: u32, capacity: u32, id: u32) -> (NetGuidCache, FieldRecord) {
    let (name, parent, child) = if path == CONTEXT {
        ("Actors", 898531397, 4246115841)
    } else {
        ("RequestedIgnoreActors", 1063739204, 3344674359)
    };
    let mut cache = NetGuidCache::new();
    declare(&mut cache, 1, path, slot, &[(name, parent), (name, child)]);
    let mut bits = BitWriter::new();
    bits.int_packed(capacity);
    if capacity != 0 {
        let mut guid = BitWriter::new();
        guid.int_packed(id);
        bits.int_packed(capacity)
            .int_packed(slot + 2)
            .int_packed(guid.bit_len())
            .extend_bits(&guid)
            .int_packed(0);
    }
    let (raw, _) = bits.int_packed(0).finish();
    (cache, field(path, slot, name, parent, &raw))
}

fn observe(
    cache: &NetGuidCache,
    row: &FieldRecord,
    build: &str,
    checkpoint: bool,
) -> Result<Value, Error> {
    let route = if row.group_path.as_ref() == CONTEXT {
        Route::ActorList
    } else {
        Route::RequestedIgnoreActors
    };
    Capture::scoped(build, checkpoint).one_property(cache, row, route)
}

#[test]
fn context_slot_branch_registry_and_snapshot_shape_must_agree() {
    for (version, slot, other) in [("11.06", 0, "11.07"), ("13.11", 1, "11.06")] {
        let (mut cache, row) = source(CONTEXT, slot, 1, 221);
        assert_eq!(
            observe(&cache, &row, version, false),
            Err(Error::Declaration)
        );
        cache.set_net_guid_path(221, "Static", None).unwrap();
        for checkpoint in [false, true] {
            let Ok(Value::ActorList(list)) = observe(&cache, &row, version, checkpoint) else {
                panic!();
            };
            assert_eq!(list.writes(), [(0, 221)]);
            assert_eq!(
                observe(&cache, &row, other, checkpoint),
                Err(Error::Declaration)
            );
            assert_eq!(
                observe(&cache, &row, "13.00", checkpoint),
                Err(Error::Unmeasured)
            );
        }
        let (_, null) = source(CONTEXT, slot, 2, 0);
        assert!(observe(&cache, &null, version, false).is_ok());
        assert_eq!(
            observe(&cache, &null, version, true),
            Err(Error::Declaration)
        );
        let (_, clear) = source(CONTEXT, slot, 0, 0);
        assert!(observe(&cache, &clear, version, true).is_ok());
        let mut wrong = clear.clone();
        wrong.object_net_guid = Some(wrong.actor_net_guid);
        assert_eq!(
            observe(&cache, &wrong, version, false),
            Err(Error::Declaration)
        );
        set_field(&mut cache, 1, slot + 1, "Actors", 1);
        assert_eq!(
            observe(&cache, &clear, version, false),
            Err(Error::Declaration)
        );
    }
}

#[test]
fn movement_lists_require_exact_owner_and_class_but_no_target_open() {
    for (path, component) in [
        (FINITE, "FiniteSpeedMovement"),
        (CURVE, "Comp_Projectile_FloatCurveMovement"),
        (PRECALCULATED, "PrecalculatedProjectileMovement"),
    ] {
        let (mut cache, row) = source(path, 4, 1, 220);
        for (name, actor) in [("Other", 4), (component, 8)] {
            cache
                .set_net_guid_path(6, name, Some(NetworkGuid(actor)))
                .unwrap();
            assert_eq!(
                observe(&cache, &row, "13.11", false),
                Err(Error::Declaration)
            );
        }
        cache
            .set_net_guid_path(6, component, Some(NetworkGuid(4)))
            .unwrap();
        let Ok(Value::RequestedIgnoreActors(list)) = observe(&cache, &row, "13.11", false) else {
            panic!()
        };
        assert_eq!(list.writes(), [(0, 220)]);
        assert_eq!(
            observe(&cache, &row, "12.06", false).is_ok(),
            path != PRECALCULATED
        );
        assert_eq!(observe(&cache, &row, "13.11", true), Err(Error::Unmeasured));
        cache
            .set_net_guid_path(220, "Component", Some(NetworkGuid(4)))
            .unwrap();
        assert_eq!(
            observe(&cache, &row, "13.11", false),
            Err(Error::Declaration)
        );
        let (_, mut self_ref) = source(path, 4, 1, 222);
        self_ref.actor_net_guid = 222;
        cache
            .set_net_guid_path(6, component, Some(NetworkGuid(222)))
            .unwrap();
        assert_eq!(
            observe(&cache, &self_ref, "13.11", false),
            Err(Error::Declaration)
        );
    }
}
