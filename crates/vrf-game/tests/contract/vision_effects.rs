#![forbid(unsafe_code)]

use super::support::{count, field, open, reference, schema, spawned, subject, summary};
use vrf_decode::{Observation, Route, Routes, Value, continuous_effects::Layout};
use vrf_engine::{ReplayEvent, ReplayReader, ReplayRecords};
use vrf_game::vision_effects::*;
use vrf_records::{ActorRecord, FieldRecord};
use vrf_testkit::{
    BitBuf, BitWrite, Build, Replay,
    actor::{Actor, Spawn, SpawnVector},
    frame::Frame,
    replication::{dense, float, guid, uint},
    schema::{Group, Guid, Snapshot},
};

const BREACH: &str = "/Game/Characters/Breach/S0/Ability_Q/Projectile_Breach_Q_ThroughWalls_Flash.Projectile_Breach_Q_ThroughWalls_Flash_C";
const BLINDS: &str = "/Script/ShooterGame.BlindManagerComponent";

fn exit() -> BitBuf {
    exit_with_item(None)
}

fn exit_with_item(item: Option<i32>) -> BitBuf {
    let mut b = BitBuf::new();
    b.u8(if item.is_some() { 0x68 } else { 0x78 })
        .f32(0.25)
        .quantized_vector([390, -7, 9], true)
        .u16(65535)
        .u16(32768)
        .u16(32768)
        .quantized_vector([393, -7, 9], true)
        .quantized_vector([300, -7, 9], true)
        .quantized_vector([420, -7, 9], true);
    if let Some(id) = item {
        b.i32(id);
    }
    b.int_packed(0)
        .int_packed(500)
        .int_packed(0)
        .i32(-1)
        .int_packed(502)
        .bit(false)
        .fstring("SyntheticBone")
        .i32(0)
        .u8(2);
    b
}

#[test]
fn exit_is_reversed_and_retains_the_complete_wire_tail() {
    let (raw, bits) = exit().finish();
    let hit = decode_breach_exit_hit(&raw, bits).unwrap();
    assert_eq!(hit.trace_fraction, 0.25);
    assert_eq!(hit.location, [390, -7, 9]);
    assert_eq!(hit.normal, [32767, 0, 0]);
    assert_eq!(hit.impact_point(), [393, -7, 9]);
    assert_eq!(hit.impact_normal(), hit.normal);
    assert_eq!(hit.impact_normal, None);
    assert_eq!(hit.trace_start, [300, -7, 9]);
    assert_eq!(hit.trace_end, [420, -7, 9]);
    assert_eq!(hit.penetration_depth, None);
    assert_eq!((hit.actor_net_guid, hit.component_net_guid), (500, 502));
    assert_eq!(hit.bone_name.as_deref(), Some("SyntheticBone"));
    assert_eq!(hit.element_index, 2);
    assert_eq!(hit.item, None);
    let (with_item, n) = exit_with_item(Some(13)).finish();
    let variant = decode_breach_exit_hit(&with_item, n).unwrap();
    assert_eq!((variant.flags, variant.item), (0x68, Some(13)));
    assert_eq!(variant.location, hit.location);
    assert_eq!(variant.component_net_guid, hit.component_net_guid);
    let (invalid, n) = exit_with_item(Some(-1)).finish();
    assert!(decode_breach_exit_hit(&invalid, n).is_err());
    for n in 0..bits {
        assert!(decode_breach_exit_hit(&raw[..n.div_ceil(8) as usize], n).is_err());
    }
    let mut extra = exit();
    extra.bit(false);
    let (raw, n) = extra.finish();
    assert!(decode_breach_exit_hit(&raw, n).is_err());
}

fn movement() -> BitBuf {
    let mut raw = uint(4, 4);
    raw.quantized_vector([11, 22, 33], true)
        .rotator([None, Some(64), None], 8)
        .quantized_vector([5, -6, 7], true)
        .int_packed(411);
    raw
}

fn breach_replay(component_outer: Option<u32>) -> Vec<u8> {
    let (package, leaf) = BREACH.rsplit_once('.').unwrap();
    let mut snapshot = Snapshot {
        guids: vec![
            Guid::new(3, 0, package),
            Guid::new(5, 3, format!("Default__{leaf}")),
        ],
        groups: vec![
            Group::new(1, BREACH, 17)
                .field(10, "ReplicatedMovement", 2_749_104_612)
                .field(15, "EntranceResults", 2_081_587_991)
                .field(16, "ExitResults", 3_834_864_442),
        ],
    };
    let mut properties = vec![(10, movement())];
    if let Some(outer) = component_outer {
        snapshot.guids.push(Guid::new(502, outer, "WallComponent"));
        properties.push((16, exit()));
    }
    let actor = Actor::new(Build::V1200, 2, 8);
    let spawn = Spawn {
        archetype: 5,
        location: Some(SpawnVector::Exact([1., 2., 3.])),
        ..Default::default()
    };
    let frame = Frame::new(1.)
        .schema(&snapshot)
        .bunch(actor.open(Some(spawn), &actor.properties(&properties)))
        .bunch(actor.destroy())
        .encode();
    let mut replay = Replay::new(Build::V1200);
    replay.data(0, 1000, &frame);
    replay.finish()
}

#[test]
fn wire_exit_requires_the_referenced_component_to_belong_to_the_hit_actor() {
    let decoded = read(&breach_replay(Some(500))).unwrap();
    let f = &decoded.value.flashes;
    assert_eq!(decoded.value.summary().breach_exit_hits, 1);
    let explosion = &f.explosions[0];
    assert_eq!(explosion.location.unwrap().to_array(), [390., -7., 9.]);
    assert_ne!(explosion.location, f.path_samples[1].location);
    assert_eq!(
        explosion.breach_exit_hit.as_ref().unwrap().actor_net_guid,
        500
    );
    assert!(matches!(
        read(&breach_replay(Some(504))),
        Err(vrf_engine::ReadError::Consumer(Error::Evidence))
    ));
}

#[test]
fn real_reader_and_shared_walk_preserve_trajectory_and_default_output() {
    let bytes = breach_replay(None);
    let plain = vrf_game::read(&bytes).unwrap();
    let decoded = read(&bytes).unwrap();
    let mut observer = VisionEffectsObserver::default();
    let opts = observer.requirements();
    let summary = ReplayReader::new(opts.with_routes(opts.routes().union(Routes::GAMEPLAY)))
        .read(&bytes, &mut observer)
        .unwrap();
    assert_eq!(observer.finish(&summary).unwrap(), decoded.value);
    let f = &decoded.value.flashes;
    assert_eq!(f.casts.len(), 1);
    assert_eq!(f.casts[0].kind, FlashKind::BreachFlashpoint);
    assert_eq!(f.path_samples.len(), 2);
    assert_eq!(f.path_samples[0].source, PathSampleSource::SpawnTransform);
    assert_eq!(f.path_samples[0].location.unwrap().to_array(), [1., 2., 3.]);
    let last = f.path_samples[1];
    assert_eq!(last.sample_index, 1);
    assert_eq!(last.source, PathSampleSource::ReplicatedMovement);
    assert_eq!(last.server_frame, Some(411));
    assert_eq!(last.rotation.unwrap().yaw, 90.);
    assert_eq!(last.linear_velocity.unwrap().to_array(), [5., -6., 7.]);
    assert_eq!(f.explosions[0].location, last.location);
    assert_eq!(
        f.explosions[0].evidence,
        FlashExplosionEvidence::ActorDestroyedFallback
    );
    assert!(
        !plain
            .summary
            .wire_counts
            .as_ref()
            .unwrap()
            .routes
            .contains(Route::ActiveBlinds)
    );
    assert!(
        !plain
            .value
            .to_json(&plain.summary)
            .unwrap()
            .contains("BreachFlashpoint")
    );
}

fn payload(mut f: FieldRecord, b: BitBuf) -> FieldRecord {
    let (raw, n) = b.finish();
    f.bit_count = n;
    f.raw_bits = Some(raw.into());
    f
}

fn observe(
    actors: &[ActorRecord],
    fields: &[FieldRecord],
    values: &[Observation],
) -> VisionEffectsHistory {
    let routes = Routes::only(VisionEffectsObserver::WIRE_ROUTES);
    let mut replay = summary(routes);
    let registry = schema(&Snapshot {
        guids: vec![
            Guid::new(90, 20, "BlindManagerComponent"),
            Guid::new(301, 0, "BlindConfig_Breach_Q_Flash_C"),
        ],
        groups: vec![Group::new(1, BLINDS, 14).field(2, "ActiveBlinds", 3_853_965_310)],
    });
    let mut observer = VisionEffectsObserver::default();
    observer
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    observer
        .observe(&ReplayEvent::Records(ReplayRecords {
            schema: registry.packet_schema(),
            actors,
            fields,
            wire_values: Some(values),
            wire_routes: routes,
            ..Default::default()
        }))
        .unwrap();
    replay.net_guids = registry.net_guid_rows();
    count(&mut replay, fields, actors, values);
    observer.finish(&replay).unwrap()
}

fn blind(cause: u32) -> (FieldRecord, Value) {
    let mut source = BitBuf::new();
    source
        .bit(false)
        .fstring("DedicatedServerWorldSourceID")
        .i32(0);
    let bits = dense(&[vec![
        (3, uint(4, 32)),
        (4, uint(12, 64)),
        (5, source),
        (6, vec![false]),
        (7, vec![false]),
        (8, float(1.25)),
        (9, float(0.5)),
        (10, guid(301)),
        (11, guid(cause)),
    ]]);
    let mut row = payload(field(20, BLINDS, 2, "ActiveBlinds", 3_853_965_310), bits);
    row.object_net_guid = Some(90);
    let layout = Layout::for_branch("++Ares-Core+release-13.11").unwrap();
    let delta = layout
        .decode_blinds(row.raw_bits.as_deref().unwrap(), row.bit_count)
        .unwrap();
    (row, Value::ActiveBlinds(delta))
}

#[test]
fn exit_overrides_motion_and_possession_does_not_replace_the_agent() {
    let mut close = open(8, BREACH);
    close.event = "close";
    let actors = [open(8, BREACH), open(20, "SyntheticBody"), close];
    let (blind, delta) = blind(8);
    let exit = payload(field(8, BREACH, 16, "ExitResults", 3_834_864_442), exit());
    let hit = decode_breach_exit_hit(exit.raw_bits.as_deref().unwrap(), exit.bit_count).unwrap();
    let fields = [
        reference(
            field(
                6,
                super::support::PLAYER,
                199,
                "PossessedCharacter",
                338_293_695,
            ),
            24,
        ),
        spawned(6, 20),
        subject(6, 'a'),
        reference(field(8, BREACH, 13, "Instigator", 220_456_479), 20),
        payload(
            field(8, BREACH, 10, "ReplicatedMovement", 2_749_104_612),
            movement(),
        ),
        exit,
        blind,
    ];
    let values = [
        Observation {
            route: Route::ExitResults,
            fields: 5..6,
            value: Ok(Value::Hit(Box::new(hit.clone()))),
        },
        Observation {
            route: Route::ActiveBlinds,
            fields: 6..7,
            value: Ok(delta),
        },
    ];
    let history = observe(&actors, &fields, &values);
    let f = &history.flashes;
    let caster = f.casts[0].caster.unwrap();
    assert_eq!(caster.character_net_guid, 20);
    assert_eq!(caster.player_state_net_guid, Some(6));
    assert_eq!(
        f.explosions[0].location.unwrap().to_array(),
        [390., -7., 9.]
    );
    assert_eq!(f.explosions[0].breach_exit_hit.as_ref(), Some(&hit));
    assert_eq!(f.hits[0].target, caster);
    assert_eq!(f.hits[0].duration_seconds, 1.25);
    assert_eq!(
        f.hits[0].correlation,
        FlashHitCorrelation::CausingProjectile
    );
    assert_eq!(history.summary().breach_exit_hits, 1);
    let json = history.to_redacted_json();
    assert!(json.contains("\"impact_point\":[393,-7,9]"));
    assert!(!json.contains("SyntheticBone"));
    assert!(!json.contains("aaaaaaaa"));
    assert!(!json.contains('/'));
}

#[test]
fn device_blind_proves_flashbulb_detonation_but_is_not_a_player_hit() {
    let (row, delta) = blind(8);
    let actors = [
        open(8, "Default__Projectile_Paprika_Q_RedirectFlash_Underhand_C"),
        open(20, "SyntheticDevice"),
    ];
    let h = observe(
        &actors,
        &[row],
        &[Observation {
            route: Route::ActiveBlinds,
            fields: 0..1,
            value: Ok(delta),
        }],
    );
    assert_eq!(
        h.flashes.explosions[0].evidence,
        FlashExplosionEvidence::BlindObserved
    );
    assert!(h.flashes.hits.is_empty());
}

#[test]
fn absent_routes_and_malformed_samples_fail_closed() {
    let mut observer = VisionEffectsObserver::default();
    let replay = summary(Routes::NONE);
    observer
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    assert!(
        observer
            .observe(&ReplayEvent::Records(ReplayRecords::default()))
            .is_err()
    );
    assert!(observer.finish(&replay).is_err());
    let mut observer = VisionEffectsObserver::default();
    observer
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    let f = payload(
        field(8, BREACH, 10, "ReplicatedMovement", 2_749_104_612),
        vec![true],
    );
    let records = ReplayRecords {
        actors: &[open(8, BREACH)],
        fields: &[f],
        wire_values: Some(&[]),
        wire_routes: observer.requirements().routes(),
        ..Default::default()
    };
    assert_eq!(
        observer.observe(&ReplayEvent::Records(records)),
        Err(Error::Evidence)
    );
}

#[test]
fn exact_archetypes_are_distinct_and_similar_names_are_ignored() {
    use FlashKind::*;
    use NearsightKind::*;
    let flashes = [
        ("Projectile_Guide_E_HawkFlash", SkyeGuidingLight),
        ("Projectile_C_Grenadier_Flash", KayoFlashDriveOverhand),
        (
            "Projectile_C_Grenadier_Flash_Underhand",
            KayoFlashDriveUnderhand,
        ),
        ("Projectile_Breach_Q_ThroughWalls_Flash", BreachFlashpoint),
        (
            "Projectile_Phoenix_E_FlareCurve_Synced",
            PhoenixCurveballLeft,
        ),
        (
            "Projectile_Phoenix_E_FlareCurve_Synced_Right",
            PhoenixCurveballRight,
        ),
        ("GameObject_Nox_StealthingTrap_Flash_2", VyseArcRose),
        ("Projectile_Stealth_Q_BounceFlash", YoruBlindside),
        ("Projectile_Paprika_Q_RedirectFlash", HushFlashbulbOverhand),
        (
            "Projectile_Paprika_Q_RedirectFlash_Underhand",
            HushFlashbulbUnderhand,
        ),
    ];
    let nearsights = [
        ("Projectile_Wraith_Q_NearsightMissile", OmenParanoia),
        ("Projectile_Vampire_4_NearsightAoE", ReynaLeer),
        ("Projectile_Mage_4_SplashGrenade", HarborStormSurge),
    ];
    let actors = flashes
        .iter()
        .map(|v| v.0)
        .chain(nearsights.iter().map(|v| v.0))
        .chain([
            "GameObject_Wraith_Q_NearsightMissile_TrajectoryWarning",
            "Pawn_Stealth_4_Decoy_V2",
            "Projectile_Paprika_Q_RedirectFlash_Unknown",
        ])
        .enumerate()
        .map(|(i, name)| ActorRecord {
            class_path: None,
            archetype_path: Some(format!("Default__{name}_C").into()),
            ..open(2 * (i as u32 + 1), "")
        })
        .collect::<Vec<_>>();
    let h = observe(&actors, &[], &[]);
    assert!(
        h.flashes
            .casts
            .iter()
            .map(|c| c.kind)
            .eq(flashes.map(|(_, k)| k))
    );
    assert!(
        h.nearsights
            .casts
            .iter()
            .map(|c| c.kind)
            .eq(nearsights.map(|(_, k)| k))
    );
    assert_eq!(h.nearsights.activations.len(), 1);
    assert_eq!(h.nearsights.activations[0].kind, OmenParanoia);
    assert!(h.flashes.explosions.is_empty());
}

#[test]
fn sources_choose_the_nearest_close_once_and_respect_the_window() {
    let projectile = "Default__Projectile_Guide_E_HawkFlash_C";
    let source = "Default__GameObject_Guide_E_HawkFlash_FlashSource_C";
    let position = |id, class, x| ActorRecord {
        spawn_x: Some(x),
        spawn_y: Some(0.),
        spawn_z: Some(0.),
        ..open(id, class)
    };
    let close = |id| ActorRecord {
        event: "close",
        ..open(id, projectile)
    };
    let actors = [
        position(2, projectile, 10.),
        position(4, projectile, 50.),
        close(2),
        close(4),
        ActorRecord {
            time_ms: 550,
            ..position(6, source, 51.)
        },
        ActorRecord {
            time_ms: 551,
            ..position(8, source, 10.)
        },
    ];
    let h = observe(&actors, &[], &[]);
    assert_eq!(h.flashes.casts.len(), 2);
    let a = &h.flashes.explosions[0];
    let b = &h.flashes.explosions[1];
    assert_eq!(
        (a.actor_net_guid, a.evidence),
        (2, FlashExplosionEvidence::ActorDestroyedFallback)
    );
    assert_eq!((b.actor_net_guid, b.source_actor_net_guid), (4, Some(6)));
    assert_eq!(b.evidence, FlashExplosionEvidence::SkyeFlashSource);
    assert_eq!(b.location.unwrap().x, 51.);
}

#[test]
fn config_only_requires_a_unique_explosion() {
    for ambiguous in [false, true] {
        let mut actors = vec![open(20, "SyntheticBody")];
        for id in [8, 10].into_iter().take(if ambiguous { 2 } else { 1 }) {
            actors.push(open(id, BREACH));
            actors.push(ActorRecord {
                event: "close",
                ..open(id, BREACH)
            });
        }
        let (row, delta) = blind(0);
        let h = observe(
            &actors,
            &[spawned(6, 20), row],
            &[Observation {
                route: Route::ActiveBlinds,
                fields: 1..2,
                value: Ok(delta),
            }],
        );
        let hit = h.flashes.hits[0];
        if ambiguous {
            assert_eq!(hit.actor_net_guid, None);
            assert_eq!(hit.correlation, FlashHitCorrelation::Unresolved);
        } else {
            assert_eq!(hit.actor_net_guid, Some(8));
            assert_eq!(
                hit.correlation,
                FlashHitCorrelation::BlindConfigAndUniqueExplosion
            );
        }
    }
}

#[test]
fn redirect_stop_is_not_a_flashbulb_explosion() {
    let paprika = "/Game/Characters/Paprika/S0/Ability_Q/Projectile_Paprika_Q_RedirectFlash.Projectile_Paprika_Q_RedirectFlash_C";
    for (class, handle) in [(BREACH, 3), (paprika, 8)] {
        let (package, leaf) = class.rsplit_once('.').unwrap();
        let snapshot = Snapshot {
            guids: vec![
                Guid::new(3, 0, package),
                Guid::new(5, 3, format!("Default__{leaf}")),
            ],
            groups: vec![
                Group::new(1, class, 17).field(10, "ReplicatedMovement", 2_749_104_612),
                Group::cache(2, class, handle + 1).field(
                    handle,
                    "MulticastStopProjectile",
                    3_372_807_587,
                ),
            ],
        };
        let actor = Actor::new(Build::V1311, 2, 8);
        let spawn = Spawn {
            archetype: 5,
            ..Default::default()
        };
        let frame = Frame::new(1.)
            .schema(&snapshot)
            .bunch(actor.open(Some(spawn), &actor.calls(handle + 1, &[(handle, vec![])])))
            .encode();
        let mut replay = Replay::new(Build::V1311);
        replay.data(0, 1000, &frame);
        let h = read(&replay.finish()).unwrap();
        assert_eq!(h.value.flashes.casts.len(), 1);
        assert_eq!(
            h.summary
                .wire_counts
                .unwrap()
                .get(Route::DeclaredRpc)
                .decoded,
            1
        );
        if class == BREACH {
            assert_eq!(
                h.value.flashes.explosions[0].evidence,
                FlashExplosionEvidence::StopProjectileRpc
            );
        } else {
            assert!(h.value.flashes.explosions.is_empty());
        }
    }
}

#[test]
fn sage_wall_lineage_keeps_spawned_body_while_piloting_a_drone() {
    use super::support::PLAYER;
    use vrf_game::review::{Builder, Selection};
    const BODY: &str = "/Game/Characters/Thorne/Thorne_PC.Thorne_PC_C";
    const DRONE: &str =
        "/Game/Characters/Hunter/S0/Ability_E/Drone/Pawn_Hunter_E_Drone.Pawn_Hunter_E_Drone_C";
    const WALL: &str = "/Game/Characters/Thorne/S0/Ability_E/GameObject_Thorne_E_Wall_Fortifying.GameObject_Thorne_E_Wall_Fortifying_C";
    let registry = schema(&Snapshot {
        guids: vec![],
        groups: vec![
            Group::new(1, PLAYER, 200)
                .field(198, "SpawnedCharacter", 1_413_303_948)
                .field(199, "PossessedCharacter", 338_293_695),
            Group::new(2, BODY, 16).field(14, "PlayerState", 3_964_024_390),
            Group::new(3, WALL, 16)
                .field(11, "Owner", 1_022_089_157)
                .field(13, "Instigator", 220_456_479),
        ],
    });
    let actors = [
        open(2, PLAYER),
        open(4, BODY),
        open(6, DRONE),
        open(8, WALL),
    ];
    let fields = [
        subject(2, 'a'),
        spawned(2, 4),
        reference(field(2, PLAYER, 199, "PossessedCharacter", 338_293_695), 6),
        reference(field(4, BODY, 14, "PlayerState", 3_964_024_390), 2),
        reference(field(8, WALL, 11, "Owner", 1_022_089_157), 4),
        reference(field(8, WALL, 13, "Instigator", 220_456_479), 4),
    ];
    let mut observer = Builder::new(Selection {
        lineage: true,
        ..Default::default()
    });
    let mut replay = summary(observer.requirements().routes());
    observer
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    observer
        .observe(&ReplayEvent::Records(ReplayRecords {
            actors: &actors,
            fields: &fields,
            schema: registry.packet_schema(),
            ..Default::default()
        }))
        .unwrap();
    count(&mut replay, &fields, &actors, &[]);
    let lineage = observer.finish(&replay).unwrap().lineage.unwrap();
    let wall = lineage.for_actor(8).unwrap();
    assert_eq!(wall.player(), Some(2));
    assert_eq!(wall.observations[0].primary.body.character_net_guid, 4);
}
