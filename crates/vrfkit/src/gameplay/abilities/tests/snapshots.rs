use super::*;

fn saved(f: &Fixture) -> Result<Snapshot> {
    snapshot_with(f, |_| {})
}

fn snapshot_with(
    f: &Fixture,
    adjust: impl FnOnce(&mut crate::CheckpointSummary),
) -> Result<Snapshot> {
    let mut reader = SnapshotBuilder::new(&f.summary.metadata.header.replay_version.branch, 3)?;
    let mut summary = crate::gameplay::tests::empty_snapshot(3);
    summary.actor_rows = f.actors.len() as u64;
    summary.field_rows = f.fields.len() as u64;
    summary.packets = 2;
    let split = f.fields.partition_point(|r| r.packet_id == 0);
    for (actors, fields) in [
        (f.actors.as_slice(), &f.fields[..split]),
        (&[][..], &f.fields[split..]),
    ] {
        reader.observe(
            &summary.metadata,
            ReplayRecords {
                schema: PacketSchema(&f.cache),
                fields,
                actors,
                ..batch(&[], &[])
            },
        )?;
    }
    adjust(&mut summary);
    reader.finish(&summary)
}

fn snapshot_fixture() -> Fixture {
    let mut f = Fixture::new();
    let mut identity = f.fields.remove(0);
    let mut spawn = f.fields.pop().unwrap();
    f.add(array(2, [(0, cast(5.)), (1, initial())]));
    identity.packet_id = 1;
    spawn.packet_id = 1;
    f.fields.extend([identity, spawn]);
    f
}

#[test]
fn later_snapshot_evidence_never_becomes_an_earlier_account_or_body() {
    let f = snapshot_fixture();
    let snapshot = saved(&f).unwrap();
    let end = f.fields.len() as u64;
    assert_eq!(snapshot.checkpoint_index, 3);
    assert_eq!(snapshot.updates().len(), 1);
    let u = &snapshot.updates()[0];
    assert_eq!(u.observed.fields, 1..end - 2);
    assert_eq!(u.observed.frames, 0..2);
    assert!(u.observed.body.is_none());
    let body = u.body.unwrap();
    assert_eq!(body.player_state_row_ordinal, 0);
    assert_eq!(body.spawned_row_ordinal, end - 1);
    assert_eq!(snapshot.frames().len(), 2);
    for (i, p) in snapshot.frames().iter().enumerate() {
        assert_eq!((p.update, p.position), (0, i as u8));
        assert!(p.values.player.value.is_none());
        assert_eq!(p.source, Some(body));
        assert_eq!(p.player.unwrap().identity_row_ordinal, end - 2);
        assert_eq!(p.player.unwrap().player_state_net_guid, 12);
    }
    let present = snapshot.presence(0).unwrap();
    assert!(present.locations && present.effects && present.targets(0));
    assert_eq!(snapshot.presence(1), Some(ArrayPresence::default()));
    assert_eq!(snapshot.presence(2), None);
    assert_eq!(snapshot.frames()[0].values.effects.len(), 1);
    assert!(snapshot.frames()[1].values.effects.is_empty());
    let row = f.fields.iter().find(|r| r.handle == 3).unwrap();
    assert!(!format!("{snapshot:?}").contains(row.value_str().unwrap()));
    assert_eq!(snapshot, saved(&f).unwrap());
}

#[test]
fn independent_claims_must_agree_with_one_reciprocal_pair() {
    for variant in 0..5 {
        let mut f = snapshot_fixture();
        f.actors.push(actor(14, STATE));
        let mut extra = account(14, "a");
        extra.packet_id = 1;
        match variant {
            0 => f.fields.push(extra),
            1 => {
                f.fields.pop();
            }
            2 => {
                let mut row = field(14, STATE, SPAWN, 2);
                row.packet_id = 1;
                f.fields.push(row);
            }
            3 => {
                f.fields.remove(f.fields.len() - 2);
                f.fields.push(extra);
            }
            _ => {
                f.fields.remove(f.fields.len() - 2);
            }
        }
        let s = saved(&f).unwrap();
        assert!(s.frames().iter().all(|p| p.source.is_none()));
        assert_eq!(s.updates()[0].body.is_none(), matches!(variant, 1 | 2));
        assert_eq!(s.frames()[0].player.is_none(), matches!(variant, 0 | 4));
    }
}

#[test]
fn saved_components_cannot_supply_each_others_baselines_or_overwrite_claims() {
    for kind in 0..7 {
        let mut f = Fixture::new();
        match kind {
            0 => {
                f.add(array(1, [(0, initial())]));
                f.add(array(0, []));
            }
            1 => {
                f.add(one(12, amount(0.)));
            }
            2 => f.fields.push(account(12, "a")),
            3 => f.fields.push(field(2, HERO, PLAYER, 12)),
            4 => f.fields[0].time_ms += 1,
            5 => {
                f.fields[0].raw_bits = None;
            }
            _ => {
                f.fields[1].compatible_checksum = None;
            }
        }
        assert!(saved(&f).is_err(), "{kind}");
    }
    let mut f = Fixture::new();
    f.add(array(0, []));
    let s = saved(&f).unwrap();
    assert!(s.frames().is_empty());
    let u = &s.updates()[0];
    assert_eq!(u.body, u.observed.body);
    assert!(u.body.is_some());
}

#[test]
fn one_snapshot_declaration_prefix_is_not_a_live_branch_exception() {
    let mut f = Fixture::schema(|g| g.fields[13..].fill(None));
    f.summary.metadata.header.replay_version.branch = "++Ares-Core+release-13.02".into();
    f.add(array(1, [(0, initial())]));
    let s = saved(&f).unwrap();
    assert_eq!(s.frames().len(), 1);
    assert!(s.frames()[0].source.is_some());
    assert_eq!(f.collect(), Err(Error::Declaration));
}

#[test]
fn streaming_snapshot_checks_index_id_counts_and_prior_failure() {
    let branch = "++Ares-Core+release-13.02";
    let mut summary = crate::gameplay::tests::empty_snapshot(3);
    let builder = || SnapshotBuilder::new(branch, 3).unwrap();
    assert!(builder().finish(&summary).unwrap().frames().is_empty());
    let mut mixed = builder();
    let mut other = summary.metadata.clone();
    other.identity.checkpoint_index += 1;
    assert_eq!(
        mixed.observe(&other, batch(&[], &[])),
        Err(Error::Incomplete)
    );
    assert_eq!(
        mixed.observe(&summary.metadata, batch(&[], &[])),
        Err(Error::Incomplete)
    );
    assert_eq!(mixed.finish(&summary), Err(Error::Incomplete));
    let mut changed = builder();
    changed.observe(&summary.metadata, batch(&[], &[])).unwrap();
    summary.metadata.identity.checkpoint_id = "other".into();
    assert_eq!(changed.finish(&summary), Err(Error::Incomplete));
    summary.field_rows += 1;
    assert_eq!(builder().finish(&summary), Err(Error::Incomplete));
}

#[test]
fn snapshot_comparison_uses_the_last_same_component_update_and_completed_player() {
    let snapshot = saved(&snapshot_fixture()).unwrap();
    let mut f = Fixture::new();
    f.add(array(2, [(0, cast(1.)), (1, initial())]));
    f.add(array(2, [(0, cast(5.)), (1, initial())]));
    let h = f.collect().unwrap();
    assert_eq!(h.update_at(2, 4, 999), None);
    assert_eq!(h.update_at(2, 6, 1000), None);
    assert_eq!(h.update_at(2, 4, 1000), Some(1));
    let m = h.compare_snapshot(&snapshot).next().unwrap();
    assert_eq!((m.saved, m.main), (0, Some(1)));
    assert_eq!(m.positions, [PositionMatch::Equal; 2]);
    let empty = History::default();
    let m = empty.compare_snapshot(&snapshot).next().unwrap();
    assert_eq!(m.main, None);
    assert_eq!(m.positions, [PositionMatch::MissingMain; 2]);
}

#[test]
fn location_destroyed_effect_presence_and_different_identities_are_separate() {
    let snapshot = saved(&snapshot_fixture()).unwrap();
    let mut f = Fixture::new();
    let mut a = cast(5.);
    a[6].1 = array(0, []);
    a[7].1 = unpack(&1_i32.to_le_bytes());
    let mut b = initial();
    b.push((13, array(0, [])));
    f.add(array(3, [(0, a), (1, b), (2, initial())]));
    let h = f.collect().unwrap();
    let m = h.compare_snapshot(&snapshot).next().unwrap();
    assert_eq!(
        m.positions,
        [
            PositionMatch::Changed(Differences {
                locations: true,
                destroyed: true,
                ..Default::default()
            }),
            PositionMatch::Changed(Differences {
                effect_presence: true,
                ..Default::default()
            }),
            PositionMatch::MissingSaved,
        ]
    );

    let mut f = Fixture::new();
    let mut a = cast(5.);
    a[1].1 = unpack(&[3]);
    f.add(array(1, [(0, a)]));
    let h = f.collect().unwrap();
    let m = h.compare_snapshot(&snapshot).next().unwrap();
    assert_eq!(
        m.positions,
        [PositionMatch::DifferentCast, PositionMatch::MissingMain]
    );
}

#[test]
fn real_zero_clock_matches_but_a_non_finite_clock_on_either_side_is_refused() {
    fn at_zero() -> Fixture {
        let mut f = Fixture::new();
        f.add(array(1, [(0, initial())]));
        f.events = vec![round(0, 0)];
        f.summary.frame_times = Some(crate::FrameTimeRange::at(0));
        for row in &mut f.fields {
            row.time_ms = 0;
        }
        f
    }
    let mut f = at_zero();
    let saved = snapshot_with(&f, |s| s.frame_times = f.summary.frame_times).unwrap();
    assert_eq!(
        snapshot_with(&f, |s| s.non_finite_frame_times = 1),
        Err(Error::Clock)
    );
    assert_eq!(
        snapshot_with(&f, |s| s.frame_times = Some(crate::FrameTimeRange::at(1))),
        Err(Error::Incomplete)
    );
    f.summary.non_finite_frame_times = 1;
    assert_eq!(f.collect(), Err(Error::Clock));
    let main = at_zero().collect().unwrap();
    assert_eq!(
        main.compare_snapshot(&saved).next().unwrap().positions,
        [PositionMatch::Equal]
    );
}

#[test]
fn equal_positions_and_ranked_identities_are_independent() {
    let mut f = Fixture::new();
    f.add(array(2, [(0, initial()), (1, initial())]));
    let h = f.collect().unwrap();
    for (capacity, variant, rank) in [
        (2, 0, Some(true)),
        (2, 1, Some(false)),
        (2, 2, None),
        (1, 0, Some(false)),
    ] {
        let mut f = Fixture::new();
        let mut second = initial();
        match variant {
            1 => second[1].1 = unpack(&[3]),
            2 => second[0].1 = unpack(subject(14, "b").raw_bits.as_deref().unwrap()),
            _ => (),
        }
        let slots = [(0, initial()), (1, second)];
        f.add(array(capacity, slots.into_iter().take(capacity as usize)));
        let s = saved(&f).unwrap();
        let m = h.compare_snapshot(&s).next().unwrap();
        assert_eq!(m.positions[0], PositionMatch::Equal);
        assert_eq!(m.main_capacity, Some(2));
        assert_eq!(m.saved_capacity, capacity as usize);
        assert_eq!(m.rank_agreement[0], rank);
        assert_eq!(m.identity_agrees(0), rank.filter(|_| capacity == 2));
        assert_eq!(m.identity_agrees(usize::MAX), None);
        assert_eq!(
            m.identity_agrees(1),
            match (capacity, variant) {
                (2, 0) => Some(true),
                (2, 1) => Some(false),
                _ => None,
            }
        );
    }
}
