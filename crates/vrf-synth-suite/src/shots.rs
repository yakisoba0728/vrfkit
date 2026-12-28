//! A two-projectile shot and an optional sparse list with no first vector.
//! A missing ray is never a zero vector or a second shot.
use crate::{gear, wire::*};
use vrf_testkit::BitWrite;

const FX: &str = "/Script/ShooterGame.ReplayEffectComponent";
const PLAY: &str = "ReplayPlayContinuousEffectAtLocation";

fn tagged(h: u32, children: Cells) -> Bits {
    let n = children.len() as u32;
    let entries = children
        .into_iter()
        .enumerate()
        .map(|(i, (tag, value))| (i as u32, vec![(h + 1, guid(tag)), (h + 2, value)]))
        .collect();
    array(n, entries)
}
fn fire(s: &mut Stream, t: u32, sparse: bool) {
    let mut vectors = vec![(9, vector([0., -1., 0.]))];
    if !sparse {
        vectors.insert(0, (3, vector([1., 0., 0.])));
    }
    let args = layout(vec![
        (0, guid(751)),
        (1, Bits::new().bits(t.into(), 64).clone()),
        (2, name("DedicatedServerWorldSourceID")),
        (3, vec![false]),
        (4, vec![true]),
        (5, guid(0)),
        (
            6,
            tagged(6, vec![(1, float(2.)), (7, float(24.)), (2, float(43.))]),
        ),
        (10, tagged(10, vectors)),
        (
            14,
            tagged(14, vec![(4, guid(552)), (5, guid(20)), (6, guid(40))]),
        ),
        (26, vector([10., 100., 150.])),
        (27, vec![false; 3]),
        (28, uint(3, 3)),
        (29, float(t as f32 / 1000.)),
    ]);
    s.calls(t, 4, Some((550, FX)), 3, vec![(0, args)], false);
}

pub fn scenario(s: &mut Stream, with_sparse: bool) {
    gear::items(s, 0);
    gear::slots(s, 1500, 0);
    s.schema.path(550, 4, "ReplayEffect");
    s.schema.path(552, 700, "FiringState");
    s.schema.path(749, 0, "/Game/Synthetic/FXC_Pulse");
    s.schema.path(751, 749, "FXC_Pulse_C");
    s.schema.group(
        "NetworkGameplayTagNodeIndex",
        256,
        &[
            (1, "FiringState.NumProjectiles", 0),
            (2, "FiringState.RandomSeed", 0),
            (3, "FiringState.AttackVector.1", 0),
            (4, "FiringState.FiringState", 0),
            (5, "FiringState.FiringPlayerState", 0),
            (6, "FXC.EffectContext", 0),
            (7, "FiringState.AmmoRemaining", 0),
            (9, "FiringState.AttackVector.2", 0),
        ],
    );
    s.schema.cache(FX, 3, &[(0, PLAY, 351127592)]);
    s.schema.group(
        &format!("{FX}:{PLAY}"),
        30,
        &[
            (0, "EffectContainer", 2464220081),
            (1, "EffectID", 2251343646),
            (2, "SourceID", 3053323779),
            (3, "bLocalEffect", 2037285509),
            (4, "bTransient", 2529322967),
            (5, "WaitOnReplicationActor", 320507500),
            (6, "FloatValues", 1776347100),
            (7, "58", 2145146086),
            (8, "Float", 3654548506),
            (10, "VectorValues", 303434240),
            (11, "58", 359220249),
            (12, "59", 364538706),
            (14, "ObjectValues", 2603685570),
            (15, "58", 1012937640),
            (16, "100", 2873024973),
            (26, "248", 598402184),
            (27, "249", 2526428638),
            (28, "AllianceFilter", 2270825073),
            (29, "StartMovementTime", 2613419017),
        ],
    );
    fire(s, 3000, false);
    if with_sparse {
        fire(s, 4000, true);
    }
}
