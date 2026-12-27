use super::*;
use crate::{
    ActorRecord, ReplayReader,
    gameplay::{
        RosterBuilder,
        classes::Category,
        tests::{batch, declaration, subject},
    },
    groups::{BOMB_PLAYER_STATE, JANUS_CONTROLLER, REPLAY_CONTROLLER},
    wire::{Counts, Routes, example_location},
};

const PRIMARY: &str = "/Game/Equippables/Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C";

fn collect(case: &str) -> Result<History, Error> {
    let mut summary = ReplayReader
        .read(&vrf_testkit::replay_preamble(), |_| Ok::<_, ()>(()))
        .unwrap();
    summary.metadata.header.replay_version.branch = format!(
        "++Ares-Core+release-{}",
        if case == "branch" { "12.99" } else { "12.06" }
    );
    let mut builder = Builder::default();
    builder.observe(&ReplayEvent::Metadata(&summary.metadata))?;
    let mut actors = Vec::new();
    let gun = Agent::Deadeye
        .classes()
        .find(|c| c.category == Category::AbilityWeapon)
        .unwrap();
    for (id, channel, path) in [
        (4, 3, JANUS_CONTROLLER),
        (12, 5, gun.path),
        (14, 7, BOMB_PLAYER_STATE),
        (16, 8, Agent::Deadeye.character_class()),
    ] {
        let class = match (case, id) {
            ("controller", 4) => REPLAY_CONTROLLER,
            ("wrong", 16) => Agent::Wushu.character_class(),
            ("state", 14) => JANUS_CONTROLLER,
            ("asset", 12) => "/Game/Equippables/Bomb/BombEquippable.BombEquippable_C",
            ("primary", 12) => PRIMARY,
            ("missing", 16) => continue,
            _ => path,
        };
        actors.push(ActorRecord {
            actor_net_guid: id,
            channel_index: if case == "channel" && id == 4 {
                8
            } else {
                channel
            },
            class_path: Some(class.into()),
            event: "open",
            ..Default::default()
        });
    }
    let (fields, obs) = example_location(
        true,
        match case {
            "ping" => "ping",
            "refused" => "payload",
            _ => "",
        },
    );
    let mut counts = Counts::default();
    let route = Route::LocationPlay;
    counts.routes = Routes::only(Builder::WIRE_ROUTES);
    counts.get_mut(route).observe(&fields, &obs.value);
    let mut observations = vec![obs];
    match case {
        "overlap" => observations.push(observations[0].clone()),
        "short" => observations[0].fields.end -= 1,
        "overrun" => observations[0].fields.end += 1,
        "stream" => observations.clear(),
        "wire" => counts.routes = Routes::NONE,
        _ => {}
    }
    let mut records = ReplayRecords {
        wire_routes: counts.routes,
        wire_values: Some(&[]),
        actors: &actors,
        ..batch(&[], &[])
    };
    builder.observe(&ReplayEvent::Records(records))?;
    let mut transition = actors[1].clone();
    if matches!(case, "closed" | "dormant") {
        transition.packet_id = 1;
        transition.event = if case == "closed" { "close" } else { "dormant" };
        records.actors = std::slice::from_ref(&transition);
        builder.observe(&ReplayEvent::Records(records))?;
    }
    records.actors = &[];
    records.fields = &fields;
    records.wire_values = Some(&observations);
    builder.observe(&ReplayEvent::Records(records))?;
    if case == "repeat" {
        builder.observe(&ReplayEvent::Records(records))?;
    }
    if case == "reopen" {
        let mut later = actors[1].clone();
        later.packet_id = 3;
        builder.observe(&ReplayEvent::Records(ReplayRecords {
            fields: &[],
            actors: &[later],
            wire_values: Some(&[]),
            ..records
        }))?;
    }
    summary.actor_rows = actors.len() as u64 + u64::from(case == "reopen");
    summary.packets = 4;
    summary.field_rows = fields.len() as u64 + u64::from(case == "summary");
    summary.wire_counts = Some(counts);
    builder.finish(&summary)
}

pub(crate) fn history() -> History {
    collect("primary").unwrap()
}

#[test]
fn complete_firing_plays_keep_their_source_and_projectile_order() {
    let h = history();
    assert_eq!(h.plays.decoded, 1);
    assert_eq!(h.projectiles(), 1);
    let [s] = h.shots() else { panic!() };
    assert_eq!(h.in_window(0..1).count(), 0);
    assert_eq!(h.in_window(1..2).next(), Some(s));
    assert_eq!(s.fields, 0..13);
    assert_eq!(s.position.source.packet_id, 2);
    assert_eq!(s.agent, Agent::Deadeye);
    assert_eq!(s.weapon, "Vandal");
    assert_eq!(&*s.vectors, &[[1., 0., 0.]]);
    assert_eq!(
        (
            s.controller_open,
            s.weapon_open,
            s.player_state_open,
            s.character_open
        ),
        (0, 1, 2, 3)
    );
    let a = collect("ability").unwrap();
    assert!(matches!(
        a.shots()[0].weapon,
        "Headhunter" | "Tour de Force"
    ));
    let ping = collect("ping").unwrap();
    assert_eq!(ping.plays.decoded, 1);
    assert!(ping.shots().is_empty());
}

#[test]
fn firing_evidence_requires_complete_coverage_and_compatible_live_actors() {
    for case in [
        "controller",
        "wrong",
        "state",
        "asset",
        "missing",
        "closed",
        "dormant",
        "channel",
        "reopen",
    ] {
        assert_eq!(collect(case), Err(Error::Actor), "{case}");
    }
    for case in ["repeat", "overlap", "short", "overrun", "summary", "stream"] {
        assert_eq!(collect(case), Err(Error::Incomplete), "{case}");
    }
    assert_eq!(collect("refused"), Err(Error::Play));
    assert_eq!(collect("wire"), Err(Error::MissingWire));
    assert_eq!(collect("branch"), Err(Error::Unsupported));
}

#[test]
fn whole_replay_claim_must_agree_with_explicit_firing_state() {
    let h = history();
    let shot = &h.shots()[0];
    let roster = |fields: &[_]| {
        let mut r = RosterBuilder::default();
        r.observe(&ReplayEvent::Records(ReplayRecords {
            fields,
            ..batch(&[], &[])
        }))
        .unwrap();
        r.finish().unwrap()
    };
    let mut evidence = vec![declaration(2, 14, 16)];
    assert!(shot.player(&roster(&evidence)).is_none());
    evidence.push(subject(14, "1"));
    let current = roster(&evidence);
    assert_eq!(shot.player(&current).unwrap().player_state_net_guid, 14);
    evidence.push(declaration(3, 14, 32));
    assert!(shot.player(&roster(&evidence)).is_some());
    evidence.push(declaration(4, 20, 16));
    assert!(shot.player(&roster(&evidence)).is_none());
    assert!(
        shot.player(&roster(&[subject(20, "2"), declaration(2, 20, 16)]))
            .is_none()
    );
}
