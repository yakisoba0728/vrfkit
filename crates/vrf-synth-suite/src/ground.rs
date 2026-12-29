//! Measured empty and populated components use the same prefix. Only the
//! second one sends FastArray fragments. Its declaration width is also
//! saved in a separate checkpoint, as required by the ground extractor.
use crate::wire::*;
use vrf_testkit::BitWrite;

const CLASS: &str = "/Script/DynamicVolume.GroundVolumeComponent";
const PATCH: &str =
    "/Game/Characters/Deadeye/S0/Ability_4/Patch_Deadeye_E_Slow_Large.Patch_Deadeye_E_Slow_Large_C";
const BARE: &str = "PatchVolume";

fn declare(s: &mut Stream) {
    s.schema.cache(CLASS, 2, &[(0, "FragmentInfo", 2225407835)]);
    s.schema.group(
        CLASS,
        44,
        &[
            (1, "bIsActive", 2967469237),
            (2, "AttachParent", 4168371630),
            (4, "AttachChildren", 810359350),
            (5, "AttachChildren", 204961225),
            (9, "RelativeScale3D", 2597833350),
            (14, "bShouldBeAttached", 78135473),
            (19, "VolumeMaxExtentShape", 3308540791),
            (21, "FinalCount", 2642881703),
            (23, "253", 1175316786),
            (24, "bIsActive", 518428974),
            (25, "Status", 2380676387),
            (26, "ExteriorSegments", 3326329067),
            (27, "Begin", 3658211664),
            (28, "End", 1988330146),
            (30, "ConvexHullPoints", 3039966384),
            (31, "ConvexHullPoints", 2749781999),
            (33, "ConvexHullCeilings", 3975907906),
            (34, "ConvexHullCeilings", 1547370894),
            (36, "ConvexHullTravelDistances", 1031017464),
            (37, "ConvexHullTravelDistances", 1566128181),
            (39, "X", 2123226522),
            (40, "Y", 2134384775),
            (41, "TravelDistance", 956522941),
            (42, "Ceiling", 1959526051),
            (43, "Floor", 3454040167),
        ],
    );
}
fn batch(status: u32, last: f64) -> Cells {
    let points = [[0., 160., 10.], [160., 160., 10.], [last, 240., 10.]];
    let series = |h, values: [Bits; 3]| {
        array(
            3,
            values
                .into_iter()
                .enumerate()
                .map(|(i, v)| (i as u32, vec![(h, v)]))
                .collect(),
        )
    };
    vec![
        (23, uint(4, 32)),
        (24, vec![false]),
        (25, uint(status, 3)),
        (
            26,
            array(1, vec![(0, vec![(27, uint(1, 8)), (28, uint(2, 8))])]),
        ),
        (30, series(31, points.map(vector))),
        (33, series(34, [30.; 3].map(float))),
        (36, series(37, [1., 2., 1.5].map(float))),
        (39, uint(0, 32)),
        (40, uint(1, 32)),
        (41, float(1.5)),
        (42, float(30.)),
        (43, float(10.)),
    ]
}
fn delta(key: u32) -> Bits {
    let mut buf = vec![true];
    buf.u32(key).u32(key - 1).u32(0).u32(key);
    buf.u32(1);
    leaves(&mut buf, batch(if key == 1 { 2 } else { 3 }, 80.));
    if key == 2 {
        buf.u32(2);
        leaves(&mut buf, batch(0, 110.));
    }
    buf
}
pub fn scenario(s: &mut Stream) {
    declare(s);
    for i in 0..2 {
        let actor = 80 + 2 * i;
        let component = 530 + 4 * i;
        let root = component + 2;
        let shape = 781 + 2 * i;
        s.schema.path(component, actor, BARE);
        s.schema.path(root, actor, "SceneRoot");
        s.schema.path(shape, component, "CapsuleComponent_0");
        s.open_at(6750, actor, PATCH, Some([0., 0., 10.]));
        s.component(
            6800,
            actor,
            (component, BARE),
            vec![
                (1, vec![true]),
                (2, guid(root)),
                (4, array(1, vec![(0, vec![(5, guid(shape))])])),
                (9, vector([320.; 3])),
                (14, vec![true]),
                (19, guid(shape)),
            ],
        );
        if i == 1 {
            for (t, key) in [(7000, 1), (7500, 2)] {
                s.calls(
                    t,
                    actor,
                    Some((component, BARE)),
                    2,
                    vec![(0, delta(key))],
                    false,
                );
            }
        }
        s.component(7750, actor, (component, BARE), vec![(21, uint(i, 32))]);
        s.close(8250, actor);
    }
}
pub fn checkpoint() -> Vec<u8> {
    let mut cp = Stream::default();
    declare(&mut cp);
    cp.open(6500, 20, crate::core::STATE);
    crate::gear::money(&mut cp, 6500, 0, 1234);
    cp.checkpoint(0, 6500)
}
