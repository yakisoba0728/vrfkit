use super::*;
use vrf_testkit::{BitWrite, BitWriter};

fn row(w: &mut BitWriter, slot: u32, actor: u32, duration: Option<(f32, bool)>, team: Option<u32>) {
    let guid = |w: &mut BitWriter, handle: u32, id: u32| {
        let mut v = BitWriter::new();
        v.int_packed(id);
        w.int_packed(handle + 1)
            .int_packed(v.bit_len())
            .extend_bits(&v);
    };
    w.int_packed(slot);
    guid(w, 3, actor);
    if let Some((end, infinite)) = duration {
        w.int_packed(5)
            .int_packed(32)
            .f32(end)
            .int_packed(6)
            .int_packed(1)
            .bit(infinite);
    }
    if let Some(id) = team {
        guid(w, 6, id);
    }
    w.int_packed(0);
}

fn single(actor: u32, duration: Option<(f32, bool)>, team: Option<u32>) -> (Vec<u8>, u32) {
    let mut w = BitWriter::new();
    row(w.int_packed(1), 1, actor, duration, team);
    w.int_packed(0).finish()
}

#[test]
fn duration_and_team_are_independent_and_scope_checked() {
    for d in [None, Some((0., true))] {
        for team in [None, Some(24), Some(220)] {
            let (raw, bits) = single(16384, d, team);
            let update = RevealLayout::ActorsWithTeam.decode(&raw, bits).unwrap();
            let [entry] = update.writes() else { panic!() };
            assert_eq!(entry.actor_net_guid, 16384);
            assert_eq!(entry.instigator_team_net_guid, team);
            assert_eq!(entry.duration.map(|x| (x.expected_end_time, x.infinite)), d);
            assert_eq!(
                entry.leaf_count(),
                1 + 2 * u32::from(d.is_some()) + u32::from(team.is_some())
            );
            assert_eq!(
                RevealLayout::Actors.decode(&raw, bits).is_ok(),
                team.is_none()
            );
            assert!(RevealLayout::Characters.decode(&raw, bits).is_err());
            for cut in 0..bits {
                assert!(
                    RevealLayout::ActorsWithTeam
                        .decode(&raw[..(cut as usize).div_ceil(8)], cut)
                        .is_err()
                );
            }
        }
    }
}

#[test]
fn apply_writes_the_entire_suffix_before_membership_comparison() {
    let delta = |n: u32, slots: &[(u32, u32)]| {
        let mut w = BitWriter::new();
        w.int_packed(n);
        for &(slot, actor) in slots {
            row(&mut w, slot, actor, None, None);
        }
        let (raw, bits) = w.int_packed(0).finish();
        RevealLayout::Characters.decode(&raw, bits)
    };
    let mut targets = Vec::new();
    delta(3, &[(2, 240), (3, 250)]).unwrap().apply(&mut targets);
    assert_eq!(targets, [None, Some(240), Some(250)]);
    delta(2, &[(1, 250), (2, 240)]).unwrap().apply(&mut targets);
    assert_eq!(targets, [Some(250), Some(240)]);
    delta(1, &[(1, 240)]).unwrap().apply(&mut targets);
    assert_eq!(targets, [Some(240)]);
    delta(0, &[]).unwrap().apply(&mut targets);
    assert!(targets.is_empty());
    assert!(delta(2, &[]).is_err());
    assert!(delta(2, &[(1, 240)]).is_err());
    assert!(delta(3, &[(1, 240), (3, 250)]).is_err());
    assert!(delta(3, &[(2, 240), (3, 240)]).is_err());
    assert!(delta(5, &[(5, 240)]).is_err());
}

#[test]
fn invalid_identity_or_incomplete_members_refuse_the_whole_parent() {
    for (raw, bits) in [
        single(0, None, None),
        single(240, Some((0., false)), None),
        single(240, Some((1., true)), None),
        single(240, Some((-0., true)), None),
        single(241, None, None),
        single(240, None, Some(241)),
        single(240, None, Some(240)),
        single(240, None, Some(0)),
        single(240, None, Some(16384)),
    ] {
        assert!(RevealLayout::ActorsWithTeam.decode(&raw, bits).is_err());
    }
    let (raw, bits) = single(240, Some((0., true)), None);
    assert!(RevealLayout::Characters.decode(&raw, bits).is_err());
    let mut tainted = raw;
    *tainted.last_mut().unwrap() |= 128;
    assert!(RevealLayout::ActorsWithTeam.decode(&tainted, bits).is_err());
}
