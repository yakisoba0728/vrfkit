//! Exercise companion values through real RPC, frame and checkpoint dispatch.

#![forbid(unsafe_code)]

mod common;

use common::*;
use std::convert::Infallible;
use vrfkit::wire::{Counts, Error, Route, Routes, Value};
use vrfkit::{CheckpointEvent, ReadOptions, ReplayEvent, ReplayReader, ValidationVerdict};

/// Three independent copies of one call. The middle scope declares a
/// different checksum for a member that is empty on the wire.
fn replay() -> Vec<u8> {
    const CLASS: &str = "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C";
    const FUNCTION: &str = "TriggerVOLineToTeam";
    let mut data = replay_preamble();
    let mut switches = BitWriter::new();
    switches.int_packed(1).int_packed(1);
    for slot in [9, 10] {
        switches.int_packed(slot + 1).int_packed(32).i32(0);
    }
    switches.int_packed(0).int_packed(0);
    let mut rpc = BitWriter::new();
    rpc.bit(false)
        .int_packed(9)
        .int_packed(switches.bit_len())
        .extend_bits(&switches)
        .int_packed(0);
    let mut plain = BitWriter::new();
    plain
        .serialized_int(2, 3)
        .int_packed(rpc.bit_len())
        .extend_bits(&rpc);
    // Handle 1 occupies one bit. Empty calls make a whole number of words.
    while plain.len() % 64 != 0 {
        plain.serialized_int(1, 3).int_packed(0);
    }
    let packet = reliable_packet(
        2,
        BitWriter::new()
            .int_packed(3)
            .extend_bits(&actor_block(&plain, 3)),
        true,
        None,
    );
    let frames = |crc| {
        actor_frame(
            2.0,
            &[
                declare_export_group(1, &format!("{CLASS}_ClassNetCache"), 3),
                export_field_with_checksum(1, 2, FUNCTION, 2373596187),
                declare_export_group(2, &format!("{CLASS}:{FUNCTION}"), 11),
                export_field_with_checksum(2, 8, "AKSwitchArray", 529631908),
                export_field_with_checksum(
                    2,
                    9,
                    "Group_4_2284C73E48C4CFE92376BB9EBCB23D16",
                    4015796765,
                ),
                export_field_with_checksum(2, 10, "State_5_0CB1F7E342A29E59B5B9D880FA5BEB5A", crc),
            ],
            3,
            CLASS,
            &[&packet, &[1]],
        )
    };
    let valid = frames(90970890);
    data.extend(chunk(1, &replay_data(&valid, valid.len())));
    for (index, frame) in [frames(0), valid].into_iter().enumerate() {
        data.extend(chunk(
            2,
            &checkpoint(index as u32, &checkpoint_tables(&frame), 0),
        ));
    }
    data
}

fn check_counts(counts: Option<&Counts>, routes: Routes, valid: bool) {
    assert_eq!(counts.is_some(), routes != Routes::NONE);
    if let Some(counts) = counts {
        assert_eq!(counts.routes, routes);
        assert!(counts.iter().map(|(route, _)| route).eq(Route::all()));
        for (route, c) in counts.iter() {
            assert_eq!(c, counts.get(route));
            if route != Route::TeamSwitches || !routes.contains(route) {
                assert_eq!(*c, Default::default());
                continue;
            }
            assert_eq!(c.observed, 1);
            assert_eq!(c.decoded, u64::from(valid));
            assert_eq!(c.declaration_refusals, u64::from(!valid));
            assert_eq!((c.unmeasured, c.wire_errors), (0, 0));
            assert_eq!(
                (c.consumed_bits, c.elements, c.leaves),
                if valid { (128, 1, 2) } else { (0, 0, 0) }
            );
        }
    }
}

#[test]
fn wire_values_preserve_raw_rows_and_follow_each_snapshots_declarations() {
    let data = replay();
    let mut observations = Vec::new();
    let base = ReadOptions::default().with_checkpoints(true);
    for options in [
        base,
        base.with_wire_values(true),
        base.with_wire_routes(&[Route::TeamSwitches, Route::TeamSwitches]),
        base.with_wire_values(true)
            .with_wire_routes(&[Route::AllSwitches, Route::Skin]),
        base.with_wire_values(true).with_wire_routes(&[]),
    ] {
        let routes = options.wire_routes;
        let mut batches = Vec::new();
        let mut scopes = Vec::new();
        let summary = ReplayReader
            .read_with_options(&data, options, |event| {
                let (batch, index) = match event {
                    ReplayEvent::Records(batch) => (batch, None),
                    ReplayEvent::Checkpoint(CheckpointEvent::Records {
                        checkpoint,
                        records,
                        ..
                    }) => (records, Some(checkpoint.identity.checkpoint_index)),
                    ReplayEvent::Checkpoint(CheckpointEvent::Summary(s)) => {
                        check_counts(
                            s.wire_counts.as_ref(),
                            routes,
                            s.metadata.identity.checkpoint_index != 0,
                        );
                        return Ok::<(), Infallible>(());
                    }
                    _ => return Ok(()),
                };
                let group =
                    "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToTeam";
                assert_eq!(
                    batch.schema.field(group, 10),
                    Some((
                        "State_5_0CB1F7E342A29E59B5B9D880FA5BEB5A",
                        if index == Some(0) { 0 } else { 90970890 }
                    ))
                );
                assert_eq!(
                    batch
                        .schema
                        .field("BaseVOComponent_C:TriggerVOLineToTeam", 10),
                    None
                );
                batches.push(format!("{:?}", batch.fields));
                assert_eq!(batch.wire_routes, routes);
                assert_eq!(batch.wire_values.is_some(), routes != Routes::NONE);
                if let Some(rows) = batch.wire_values {
                    if batch.fields.is_empty() || !routes.contains(Route::TeamSwitches) {
                        assert!(rows.is_empty());
                        return Ok(());
                    }
                    assert_eq!(rows.len(), 1);
                    let row = &rows[0];
                    scopes.push(index);
                    assert_eq!(row.route, Route::TeamSwitches);
                    assert_eq!(row.fields, 0..1);
                    let [source] = row.source(batch.fields).unwrap() else {
                        panic!()
                    };
                    assert!(row.source(&[]).is_none());
                    assert_eq!(source.handle, 2);
                    assert_eq!(
                        source.field_name.as_deref(),
                        Some("TriggerVOLineToTeam.AKSwitchArray")
                    );
                    assert_eq!(source.raw_bits.as_ref().unwrap().len(), 16);
                    if index == Some(0) {
                        assert_eq!(row.value, Err(Error::Declaration));
                    } else {
                        let Ok(Value::VoiceSwitches(pairs)) = &row.value else {
                            panic!("{row:?}")
                        };
                        assert_eq!(pairs.len(), 1);
                        assert!(pairs[0].group.is_empty() && pairs[0].state.is_empty());
                    }
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(summary.block_verdict(), ValidationVerdict::Passed);
        assert_eq!(summary.checkpoints.chunks, 2);
        check_counts(summary.wire_counts.as_ref(), routes, true);
        if routes.contains(Route::TeamSwitches) {
            assert_eq!(scopes, [None, Some(0), Some(1)]);
        }
        observations.push((batches, summary.network.counters(), summary.decode_counters));
    }
    assert!(observations.windows(2).all(|w| w[0] == w[1]));
}

#[test]
fn fixed_legacy_array_retains_its_type_and_discriminants() {
    #[allow(deprecated)]
    const LEGACY: [Route; 31] = Route::ALL;
    assert_eq!(Route::SUPPORTED[..31], LEGACY);
    assert_eq!(
        LEGACY,
        [
            Route::SlotModifiers,
            Route::MultiContents,
            Route::AttachmentDataAssetIds,
            Route::TeamSwitches,
            Route::AllSwitches,
            Route::SpecificAllies,
            Route::PredictedForceModules,
            Route::ForceCleanup,
            Route::Skin,
            Route::SkinLevel,
            Route::Charm,
            Route::CharmLevel,
            Route::Chroma,
            Route::TrackedRewards,
            Route::InputCapture,
            Route::EffectStop,
            Route::MeleeImpact,
            Route::ActiveEffects,
            Route::AbilityTunings,
            Route::HaloAction,
            Route::BombBeep,
            Route::ZoomTransition,
            Route::ZoomCooldown,
            Route::VoiceEvent,
            Route::VoicePriority,
            Route::GameplayEffects,
            Route::DamageBase,
            Route::DamagePoint,
            Route::Heal,
            Route::OverhealDecay,
            Route::SectionLifeChange,
        ]
    );
    let original = Routes::only(&LEGACY);
    assert_eq!(original.len(), 31);
    assert!(original.iter().eq(LEGACY));
    assert!(!original.contains(Route::ActiveBlinds));
    assert!(Routes::ALL.contains(Route::ActiveBlinds));
    assert!(Route::all().eq(Route::SUPPORTED.iter().copied()));
}

#[test]
fn route_selection_replaces_previous_choices_and_keeps_counter_order() {
    assert_eq!(ReadOptions::default().wire_routes, Routes::NONE);
    assert!(Routes::NONE.is_empty());
    assert_eq!(Routes::ALL.len(), Route::all().len());
    assert!(
        Route::all()
            .enumerate()
            .all(|(i, route)| route as usize == i)
    );
    assert!(Routes::ALL.iter().eq(Route::all()));
    assert_eq!(Routes::NONE.iter().next(), None);
    for route in Route::all() {
        let one = ReadOptions::default()
            .with_wire_values(true)
            .with_wire_routes(&[route, route]);
        assert!(one.wire_routes.iter().eq([route]));
        assert_eq!(one.with_wire_values(true).wire_routes, Routes::ALL);
        assert_eq!(one.with_wire_values(false).wire_routes, Routes::NONE);
        assert!(format!("{:?}", one.wire_routes).contains(&format!("{route:?}")));
    }
    let mixed = Routes::only(&[Route::MeleeImpact, Route::Skin, Route::SlotModifiers]);
    let extra = ReadOptions::default()
        .with_wire_routes(&[Route::Skin])
        .with_additional_wire_routes(&[Route::MeleeImpact, Route::Skin, Route::SlotModifiers]);
    assert_eq!(extra.wire_routes, mixed);
    assert_eq!(extra.wire_routes.len(), 3);
    assert_eq!(extra.with_wire_routes(&[]).wire_routes, Routes::NONE);
    assert!(
        mixed
            .iter()
            .eq([Route::SlotModifiers, Route::Skin, Route::MeleeImpact])
    );
}

#[test]
fn empty_matches_distinguish_disabled_routes_from_empty_history() {
    use vrfkit::gameplay::{InputTimeline, InputTimelineError, MatchBuilder};
    for requested in [
        &[][..],
        &[Route::MultiContents],
        &[Route::InputCapture],
        InputTimeline::WIRE_ROUTES,
        MatchBuilder::WIRE_ROUTES,
        Route::SUPPORTED,
    ] {
        let mut game = MatchBuilder::default();
        let mut inputs = InputTimeline::default();
        let options = ReadOptions::default().with_wire_routes(requested);
        let summary = ReplayReader
            .read_with_options(&replay_preamble(), options, |event| {
                game.observe(&event).unwrap();
                inputs.observe(&event).unwrap();
                Ok::<_, Infallible>(())
            })
            .unwrap();
        let rewards = game.finish(&summary).unwrap().rewards;
        assert_eq!(
            rewards.is_some(),
            requested.contains(&Route::TrackedRewards)
        );
        let result = inputs.finish(&summary);
        if requested.contains(&Route::InputCapture) && requested.contains(&Route::MultiContents) {
            assert_eq!(result.unwrap().calls, 0);
        } else {
            assert_eq!(result.unwrap_err(), InputTimelineError::MissingWire);
        }
    }
}
