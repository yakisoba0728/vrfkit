#![forbid(unsafe_code)]

use super::*;
use crate::vision_effects::{
    FlashDurationSource, NearsightHitCorrelation, NearsightKind, correlate::finish,
};
use vrf_records::NetGuidRecord;

fn actor(id: u32, class: &str) -> ActorRecord {
    ActorRecord {
        actor_net_guid: id,
        channel_index: id,
        packet_id: 12,
        time_ms: 1000,
        event: "open",
        class_path: Some(class.into()),
        ..Default::default()
    }
}
fn effect(context: u32, id: i64) -> Effect {
    Effect {
        at: Moment {
            time_ms: 1000,
            packet_id: 13,
        },
        target: 20,
        context,
        container: None,
        id: Some(id),
        start: Some(0.5),
        duration: Some(2.),
        near: true,
        end: Some((
            Moment {
                time_ms: 3020,
                packet_id: 30,
            },
            Some(2.5),
        )),
    }
}

#[test]
fn direct_context_can_precede_spawn_in_the_same_frame_only() {
    for (time_ms, count) in [(999, 0), (1000, 1)] {
        let mut c = Capture::default();
        c.bind(20, 6).unwrap();
        c.actor(&actor(2, "Default__Projectile_Wraith_Q_NearsightMissile_C"));
        let mut application = effect(2, 123);
        application.at = Moment {
            time_ms,
            packet_id: 3,
        };
        c.effects.push(application);
        let h = finish(c, &blinds::History::default(), &[]);
        assert_eq!(h.nearsights.hits.len(), count);
        if count != 0 {
            let hit = &h.nearsights.hits[0];
            assert_eq!(hit.kind, NearsightKind::OmenParanoia);
            assert_eq!(
                hit.correlation,
                NearsightHitCorrelation::EffectContextProjectile
            );
            assert_eq!(hit.observed_duration_seconds, Some(2.));
            assert_eq!(hit.at.packet_id, 3);
        }
    }
}

#[test]
fn untagged_nearsight_requires_the_matching_effect_class_and_keeps_the_interval() {
    let mut c = Capture::default();
    c.bind(20, 6).unwrap();
    c.actor(&actor(2, "Default__Projectile_Wraith_Q_NearsightMissile_C"));
    let registry = [
        NetGuidRecord {
            net_guid: 3,
            path: "FXC_Vampire_4_NearsightAOE_Nearsight_C".into(),
            outer_net_guid: None,
        },
        NetGuidRecord {
            net_guid: 5,
            path: "FXC_Wraith_Q_NearsightMissile_Nearsight_C".into(),
            outer_net_guid: None,
        },
    ];
    for (id, container) in [(121, None), (122, Some(3)), (123, Some(5))] {
        c.effects.push(Effect {
            duration: None,
            container,
            ..effect(2, id)
        });
    }
    let n = finish(c, &blinds::History::default(), &registry).nearsights;
    assert_eq!(n.hits.len(), 1);
    assert_eq!(n.effect_ends.len(), 1);
    assert_eq!(n.hits[0].effect_id, 123);
    assert_eq!(n.hits[0].duration_seconds, None);
    assert!(!n.hits[0].duration_until_removed);
    assert_eq!(n.hits[0].observed_duration_seconds, Some(2.));
}

#[test]
fn repeated_leer_applications_retain_both_intervals_and_only_one_hit() {
    let mut c = Capture::default();
    c.bind(20, 6).unwrap();
    let mut missile = actor(2, "Default__Projectile_Vampire_4_NearsightAoE_C");
    c.actor(&missile);
    missile.event = "close";
    c.actor(&missile);
    c.actor(&actor(
        4,
        "Default__GameObject_Vampire_4_NearsightAOE_Source_C",
    ));
    let mut first = effect(4, 123);
    first.duration = Some(-1.);
    let mut second = effect(4, 124);
    second.at = Moment {
        time_ms: 3200,
        packet_id: 31,
    };
    second.end = Some((
        Moment {
            time_ms: 3325,
            packet_id: 32,
        },
        Some(-1.),
    ));
    c.effects.extend([first, second]);
    let n = finish(c, &blinds::History::default(), &[]).nearsights;
    assert_eq!(n.activations[0].source_actor_net_guid, Some(4));
    assert_eq!(n.hits.len(), 1);
    assert!(n.hits[0].duration_until_removed);
    assert_eq!(n.hits[0].duration_seconds, None);
    assert_eq!(
        n.hits[0].correlation,
        NearsightHitCorrelation::EffectContextSource
    );
    assert_eq!(n.effect_ends.len(), 2);
    assert_eq!(n.effect_ends[1].observed_duration_seconds, 0.125);
}

#[test]
fn harbor_uses_the_latest_prior_cast_of_its_ability_and_bounds_outer_cycles() {
    let mut c = Capture::default();
    c.bind(20, 6).unwrap();
    for id in [2, 4, 6] {
        let mut projectile = actor(id, "Default__Projectile_Mage_4_SplashGrenade_C");
        projectile.packet_id = id + 8;
        c.actor(&projectile);
        c.tracks.last_mut().unwrap().owner = Some(8);
    }
    c.effects.extend([effect(8, 100), effect(9, 101)]);
    let registry = [NetGuidRecord {
        net_guid: 9,
        path: "cycle".into(),
        outer_net_guid: Some(9),
    }];
    let n = finish(c, &blinds::History::default(), &registry).nearsights;
    assert_eq!(n.hits.len(), 1);
    assert_eq!(n.hits[0].actor_net_guid, 4);
    assert_eq!(
        n.hits[0].correlation,
        NearsightHitCorrelation::EffectContextAbility
    );
}

#[test]
fn timed_state_fallback_requires_an_explosion_and_deduplicates() {
    let mut c = Capture::default();
    c.bind(20, 6).unwrap();
    c.actor(&actor(2, "Default__Projectile_Stealth_Q_BounceFlash_C"));
    c.tracks[0].stop = Some(Moment {
        time_ms: 1000,
        packet_id: 12,
    });
    for (id, time_ms) in [(100, 990), (101, 1001), (101, 1002)] {
        let mut e = effect(2, id);
        e.near = false;
        e.at.time_ms = time_ms;
        c.effects.push(e);
    }
    let f = finish(c, &blinds::History::default(), &[]).flashes;
    assert_eq!(f.hits.len(), 1);
    assert_eq!(f.hits[0].effect_id, Some(101));
    assert_eq!(
        f.hits[0].duration_source,
        FlashDurationSource::EffectDataGameplayTag
    );
}

#[test]
fn only_the_matching_flashbulb_windup_stop_detonates_once() {
    use crate::vision_effects::FlashExplosionEvidence;
    use vrf_decode::{
        Observation, Routes,
        wire::{EffectSource, EffectStop},
    };
    let mut c = Capture::default();
    c.actor(&actor(2, "Default__Projectile_Paprika_Q_RedirectFlash_C"));
    c.tracks[0].windup = Some(42);
    for (packet_id, actor_net_guid, effect_id) in
        [(13, 4, 42), (14, 2, 40), (15, 2, 42), (16, 2, 42)]
    {
        let row = FieldRecord {
            actor_net_guid,
            packet_id,
            time_ms: 900 + packet_id * 10,
            channel_index: actor_net_guid,
            object_net_guid: Some(actor_net_guid + 100),
            group_path: "/Script/ShooterGame.EffectManagerComponent_ClassNetCache".into(),
            handle: 2,
            field_name: Some("MulticastStopContinuousEffect".into()),
            compatible_checksum: Some(3_464_519_559),
            bit_count: 0,
            raw_bits: None,
            value: vrf_records::FieldValue::None,
        };
        let value = Observation {
            route: Route::EffectStop,
            fields: 0..1,
            value: Ok(Value::EffectStop(EffectStop {
                effect_id,
                source_id: EffectSource::DedicatedServerWorld,
                local: false,
                transient: false,
                stop_effect_type: None,
                stop_movement_time: None,
            })),
        };
        c.packet(ReplayRecords {
            fields: &[row],
            wire_routes: Routes::only(VisionEffectsObserver::WIRE_ROUTES),
            wire_values: Some(&[value]),
            ..Default::default()
        })
        .unwrap();
    }
    let flashes = finish(c, &blinds::History::default(), &[]).flashes;
    assert_eq!(flashes.explosions.len(), 1);
    let explosion = &flashes.explosions[0];
    assert_eq!(explosion.at.packet_id, 15);
    assert_eq!(explosion.evidence, FlashExplosionEvidence::FlashWindupEnded);
}
