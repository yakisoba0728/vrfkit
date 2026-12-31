#![forbid(unsafe_code)]

use super::*;

fn link(hits: &[u32], kills: &[u32]) -> (Timeline, usize) {
    let mut window = Window::default();
    let mut out = Timeline::default();
    for &t in hits {
        window.hits.push((t, out.events.len()));
        out.emit(
            t,
            1,
            Some(1),
            Activity::Damage {
                target: 2,
                amount: 99.5,
                taken: Some(95.0),
                credit: Some(1),
                lethal: true,
                impact: Impact {
                    region: Some("head"),
                    zoomed: Some(false),
                    wallbang: Some(true),
                    weapon: Some("Guardian"),
                    ..Impact::default()
                },
            },
        );
    }
    for &t in kills {
        window.kills.push((t, out.events.len()));
        out.emit(
            t,
            2,
            Some(1),
            Activity::Kill {
                target: Some(2),
                impact: Impact::default(),
            },
        );
    }
    let matched = window.attach(&mut out);
    (out, matched)
}

#[test]
fn a_valid_pair_copies_hit_flags_without_copying_damage_or_kill_credit() {
    let (timeline, count) = link(&[100], &[200]);
    assert_eq!(count, 1);
    assert_eq!(
        serde_json::to_string(&timeline.events[1]).unwrap(),
        r#"{"t":200,"kind":"kill","p":1,"target":2,"weapon":"Guardian","hitRegion":"head","zoomed":false,"head":true,"wallbang":true}"#
    );
    assert_eq!(
        serde_json::to_string(&timeline.events[0]).unwrap(),
        r#"{"t":100,"kind":"damage","p":1,"target":2,"weapon":"Guardian","amount":99.5,"taken":95.0,"credit":1,"hitRegion":"head","zoomed":false,"lethal":true,"head":true,"wallbang":true}"#
    );
}

#[test]
fn the_hundred_ms_window_requires_mutual_uniqueness_and_saturates() {
    for (hits, kills, ambiguities) in [
        (&[100, 50][..], &[130][..], 1),
        (&[105], &[205, 5], 2),
        (&[10, 10], &[10], 1),
    ] {
        let (timeline, linked) = link(hits, kills);
        assert_eq!(linked, 0);
        assert_eq!(timeline.diagnostics["ambiguousKillDamage"], ambiguities);
    }
    assert_eq!(link(&[101], &[0]).1, 0);
    assert_eq!(link(&[0, u32::MAX], &[u32::MAX - 100, 100]).1, 2);
}
