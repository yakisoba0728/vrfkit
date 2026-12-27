use super::*;
use crate::{
    ActorRecord, FieldRecord, PacketSchema, ReplayReader,
    gameplay::tests::{batch, declaration, group},
    groups::{BOMB_GAME_STATE, BOMB_PLAYER_STATE},
    wire::example_spawn,
};
use vrf_schema::NetGuidCache;

pub(crate) fn collect(route: Route, case: &str) -> Result<History, Error> {
    let mut summary = ReplayReader
        .read(&vrf_testkit::replay_preamble(), |_| Ok::<_, ()>(()))
        .unwrap();
    summary.metadata.header.replay_version.branch = "++Ares-Core+release-13.11".into();
    let mut builder = Builder::default();
    builder.observe(&ReplayEvent::Metadata(&summary.metadata))?;
    let (mut args, mut obs) = example_spawn(
        "13.11",
        route,
        &[0, 1, 2, 3],
        if case == "refused" { "raw" } else { "self" },
    );
    // The reference in either synthetic call is 6.
    let (state, pawn) = if route == Route::Resurrect {
        (6, 8)
    } else {
        (8, 6)
    };
    let class = Agent::Grenadier.character_class();
    let mut cache = NetGuidCache::new();
    group(
        &mut cache,
        1,
        BOMB_PLAYER_STATE,
        &[(198, "SpawnedCharacter", 1_413_303_948)],
    );
    group(&mut cache, 2, class, &[(14, "PlayerState", 3_964_024_390)]);
    let actors = [
        (4, BOMB_GAME_STATE),
        (state, BOMB_PLAYER_STATE),
        (pawn, class),
        (10, BOMB_PLAYER_STATE),
    ]
    .map(|(id, path)| ActorRecord {
        actor_net_guid: id,
        channel_index: if id == 4 { 3 } else { id },
        class_path: Some(path.into()),
        event: "open",
        ..Default::default()
    });
    let spawn = |id, body| FieldRecord {
        handle: 198,
        time_ms: 1,
        ..declaration(2, id, body)
    };
    let mut fields = vec![
        FieldRecord {
            time_ms: if case == "future" { 2 } else { 1 },
            group_path: class.into(),
            field_name: Some("PlayerState".into()),
            compatible_checksum: Some(3_964_024_390),
            ..declaration(2, pawn, state)
        },
        spawn(state, pawn),
    ];
    match case {
        "clear" => fields.push(spawn(state, 0)),
        "other" => fields.push(spawn(10, pawn)),
        "stale" => fields[1].compatible_checksum = None,
        "late" => {
            fields.pop();
        }
        _ => (),
    }
    let mut counts = Counts::default();
    counts.routes = Routes::only(Builder::WIRE_ROUTES);
    counts.get_mut(route).observe(&args, &obs.value);
    obs.fields = fields.len()..fields.len() + args.len();
    fields.append(&mut args);
    if case == "late" {
        fields.push(spawn(state, pawn));
    }
    let mut observations = vec![obs];
    match case {
        "absent" => observations.clear(),
        "overlap" => observations.push(observations[0].clone()),
        "partial" => observations[0].fields.end -= 1,
        "routes" => counts.routes = Routes::NONE,
        _ => (),
    }
    let records = ReplayRecords {
        schema: PacketSchema(&cache),
        wire_routes: counts.routes,
        wire_values: Some(&[]),
        actors: &actors,
        ..batch(&[], &[])
    };
    builder.observe(&ReplayEvent::Records(records))?;
    builder.observe(&ReplayEvent::Records(ReplayRecords {
        fields: &fields,
        actors: &[],
        wire_values: Some(&observations),
        ..records
    }))?;
    summary.actor_rows = actors.len() as u64;
    summary.field_rows = fields.len() as u64;
    summary.packets = 3;
    summary.wire_counts = Some(counts);
    builder.finish(&summary)
}

#[test]
fn only_the_prior_unique_reciprocal_body_can_supply_an_identity() {
    for &route in Builder::WIRE_ROUTES {
        let h = collect(route, "").unwrap();
        let [call] = h.calls() else { panic!() };
        assert_eq!(h.in_window(1..2).next(), Some(call));
        assert_eq!(h.in_window(0..1).count(), 0);
        let b = call.target.unwrap();
        assert_eq!((b.player_state_row_ordinal, b.spawned_row_ordinal), (0, 1));
        match call.event {
            Event::Reset(pose) => assert_eq!(pose.character_net_guid, b.character_net_guid),
            Event::Resurrect { caster, value } => {
                assert_eq!(caster, Some(b));
                assert_eq!(value.target_player_state, b.player_state_net_guid);
            }
        }
        for case in ["clear", "other", "future", "late", "stale"] {
            let h = collect(route, case).unwrap();
            assert_eq!(h.calls()[0].target, None, "{case}");
        }
    }
}

#[test]
fn refused_wire_calls_remain_counted_and_missing_callbacks_fail() {
    for &route in Builder::WIRE_ROUTES {
        let h = collect(route, "refused").unwrap();
        assert_eq!(h.wire.get(route).wire_errors, 1);
        assert!(h.calls().is_empty());
        for case in ["partial", "overlap", "absent"] {
            assert_eq!(collect(route, case), Err(Error::Incomplete), "{case}");
        }
        assert_eq!(collect(route, "routes"), Err(Error::MissingWire));
    }
}
