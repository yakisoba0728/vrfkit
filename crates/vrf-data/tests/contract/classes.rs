use super::{compiler::digest, streams};
use std::fmt::Write;
use vrf_data::client::*;
use vrf_data::{BuildId, Catalog, Scope};

fn role(handle: u32) -> Option<(&'static str, u32)> {
    ROLE_FIELDS
        .into_iter()
        .find(|f| f.0 == handle)
        .map(|(_, name, crc)| (name, crc))
}

#[test]
fn client_lookups_match_every_exported_row_in_source_order() {
    assert_eq!(specs(), CLASSES);
    assert_eq!(tuning(), TUNING);
    assert!(specs().iter().flat_map(Spec::measurements).eq(MEASUREMENTS));
    for row in BODIES {
        assert_eq!(body(row.path), Some(row));
    }
}

#[test]
fn live_actor_links_and_ui_metadata_are_independent() {
    let mut links = String::new();
    let mut totals = [0; 4];
    for spec in specs() {
        assert_eq!(lookup(spec.path), Some(spec));
        assert!(lookup(spec.path.rsplit_once('.').unwrap().1).is_none());
        assert!(lookup(&spec.path.to_lowercase()).is_none());
        assert_eq!(spec.ui_slot.is_some(), spec.client_ability.is_some());
        if let Some(live) = spec.live {
            assert_eq!(live.agent, spec.agent);
            writeln!(
                links,
                "{}\t{:?}\t{:?}\t{:?}",
                spec.path, live.agent, live.slot, live.role
            )
            .unwrap();
        }
        totals[match (spec.live, spec.ui_slot) {
            (Some(l), Some(s)) if l.slot == s => 0,
            (Some(l), Some(_)) => {
                assert_eq!(l.slot, Slot::Passive);
                assert!(matches!(
                    l.agent,
                    Agent::Rift | Agent::Sequoia | Agent::Vampire
                ));
                1
            }
            (Some(_), None) => 2,
            (None, Some(_)) => 3,
            (None, None) => panic!("unlinked class"),
        }] += 1;
    }
    assert_eq!(totals, [334, 8, 48, 43]);
    // Path, agent, replay slot and role in frozen catalog order.
    assert_eq!(
        digest::hex(links.as_bytes()),
        "6b1745764e0245f6f067370f6cb72b3dbc85263151e83969b5336628deb7c93f"
    );
    let darts = specs()
        .iter()
        .filter(|s| s.path.ends_with(".GameObject_Hunter_E_Drone_RevealDart_C"));
    assert!(darts.map(|s| s.live.is_some()).eq([true, false]));
    let gun = specs()
        .iter()
        .find(|s| s.path.contains("FIreRatePrototype."))
        .unwrap();
    assert_eq!(gun.live.unwrap().role, Role::AbilityWeapon);
    assert!(lookup(&gun.path.replace("FIre", "Fire")).is_none());
}

#[test]
fn each_body_and_ability_registration_uses_the_packet_stream() {
    let (mut groups, mut opens, mut references, mut ui_refs) = (0, 0, 0, 0);
    for body in BODIES {
        let a = body.agent;
        assert_eq!(a.character_class(), body.path);
        assert_eq!(a.codename(), body.codename);
        assert_eq!(Agent::from_character_class(body.path), Some(a));
        for c in streams() {
            let slots = body.groups.slots(c.build, c.scope);
            groups += usize::from(slots.is_some());
            assert_eq!(
                registered_agent(body.path, c, slots, role),
                slots.map(|_| a)
            );
            assert!(registered(body.path, c, slots, role).is_none());
        }
    }
    for spec in specs() {
        let mut opened = false;
        let mut referenced = false;
        for c in streams() {
            let e = spec.evidence(c.build, c.scope);
            opened |= e.opened;
            referenced |= e.static_reference;
            groups += usize::from(e.slots.is_some());
            assert_eq!(
                registered(spec.path, c, e.slots, role),
                e.slots.map(|_| spec)
            );
            assert_eq!(registered_agent(spec.path, c, e.slots, role), None);
            assert!(!e.opened || e.slots.is_some());
        }
        opens += usize::from(opened);
        references += usize::from(referenced);
        ui_refs += usize::from(referenced && spec.live.is_none());
    }
    assert_eq!(BODIES.len(), 30);
    assert_eq!((groups, opens, references, ui_refs), (11714, 389, 134, 10));
}

#[test]
fn full_role_and_slot_evidence_required_before_opening() {
    let spec = specs()
        .iter()
        .find(|s| s.path.ends_with(".GameObject_Iris_E_Smoke_C"))
        .unwrap();
    let b = BuildId::for_version("china-13.11").unwrap();
    for scope in Scope::ALL {
        let c = Catalog::new(b, scope);
        assert_eq!(registered(spec.path, c, Some(17), role), Some(spec));
        assert_eq!(spec.evidence(b, scope).opened, scope == Scope::Main);
        for bad in [None, Some(16), Some(18)] {
            assert_eq!(registered(spec.path, c, bad, role), None);
        }
        for (handle, _, _) in ROLE_FIELDS {
            for bad in [None, Some(("215", 0)), role(15 - handle)] {
                assert_eq!(
                    registered(spec.path, c, Some(17), |h| if h == handle {
                        bad
                    } else {
                        role(h)
                    }),
                    None
                );
            }
        }
    }
    assert_eq!(opening_class(spec.path, 2250887200), Some(spec.path));
    let escape =
        opening_class("/Script/ShooterGame.ExternalResourceComponent", 4096927958).unwrap();
    assert_eq!(lookup(escape).unwrap().agent, Agent::Vampire);
    assert_eq!(opening_class(spec.path, 0), None);
}

#[test]
fn nonunique_supplementary_metrics_cannot_overwrite_other_observations() {
    assert!(CLIENT_BUILD.is_none());
    let mut quantities = [0; 2];
    let mut owners = [0; 2];
    for spec in specs() {
        let mut has = [false; 2];
        for row in spec.measurements() {
            assert_eq!(row.path, spec.path);
            assert!(row.source_asset.starts_with("/Game/") && !row.field.is_empty());
            let j = usize::from(matches!(row.metric, Metric::Additional(_)));
            if j == 0 {
                assert_eq!(spec.measurement(row.metric), Some(row));
            }
            quantities[j] += 1;
            has[j] = true;
        }
        for (count, present) in owners.iter_mut().zip(has) {
            *count += usize::from(present);
        }
    }
    assert_eq!((quantities, owners), ([143, 250], [73, 113]));
    let smoke = specs()
        .iter()
        .find(|s| s.path.ends_with(".GameObject_Iris_E_Smoke_C"))
        .unwrap();
    let metric = Metric::Additional("SmokeExpandDuration");
    let hits = smoke.measurements().iter().filter(|m| m.metric == metric);
    assert!(
        hits.map(|m| (m.value, m.unit))
            .eq([(500.0, Unit::Milliseconds), (750.0, Unit::Milliseconds)])
    );
    assert_eq!(smoke.measurement(metric), None);
    assert_eq!(smoke.measurement(Metric::Length), None);
    assert_eq!(tuning().len(), 28);
    for row in tuning() {
        assert_eq!(lookup_tuning(row.table, row.key), Some(row));
        assert_eq!(lookup_tuning(row.table, ""), None);
    }
}
