#![forbid(unsafe_code)]
//! The bare component has no cache of its own. Preserve each window intact
//! so that a later consumer can apply the independently saved slot count.
use crate::scene::{Scene, vector, word};
use vrf_testkit::{
    BitBuf, BitWrite,
    replication::{calls, dense, float, guid, layout, members, uint},
};

const VOLUME: &str = "/Script/DynamicVolume.GroundVolumeComponent";
const PATCH: &str =
    "/Game/Characters/Deadeye/S0/Ability_4/Patch_Deadeye_E_Slow_Large.Patch_Deadeye_E_Slow_Large_C";
const BARE: &str = "PatchVolume";

impl Scene {
    pub fn volume_schema(&mut self) {
        self.cache(VOLUME, 2, &[(0, "FragmentInfo", 2225407835)]);
        self.declare(
            VOLUME,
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

    pub fn patches(&mut self) {
        self.volume_schema();
        self.archetype(27, PATCH);
        self.path(29, 0, BARE);
        for (actor, object, shape, count) in [(80, 530, 781, 0), (82, 534, 783, 1)] {
            self.path(object, actor, BARE);
            self.path(object + 2, actor, "SceneRoot");
            self.path(shape, object, "CapsuleComponent_0");
            self.open_initial(6750, actor, 27, Some([0., 0., 10.]), &[]);
            let prefix = layout(&[
                (1, vec![true]),
                (2, guid(object + 2)),
                (4, dense(&[vec![(5, guid(shape))]])),
                (9, vector([320.; 3])),
                (14, vec![true]),
                (19, guid(shape)),
            ]);
            self.component(6800, actor, object, 29, true, prefix);
            if count > 0 {
                self.component(7000, actor, object, 29, false, window(1, &[(1, 2, 80.)]));
                // Invalidate the old triangle and replace it at the same grid position.
                self.component(
                    7500,
                    actor,
                    object,
                    29,
                    false,
                    window(2, &[(1, 3, 80.), (2, 0, 110.)]),
                );
            }
            self.component(7750, actor, object, 29, true, layout(&[(21, word(count))]));
            self.close(8250, actor);
        }
    }
}

fn window(key: u32, changes: &[(u32, u64, f64)]) -> BitBuf {
    let mut out = vec![true];
    out.u32(key).u32(key - 1).u32(0).u32(changes.len() as u32);
    for &(id, status, tip) in changes {
        out.u32(id);
        let points = [[0., 160., 10.], [160., 160., 10.], [tip, 240., 10.]];
        let vertices = dense(&points.map(|p| vec![(31, vector(p))]));
        let ceilings = dense(&points.map(|_| vec![(34, float(30.))]));
        let travel = dense(&[1., 2., 1.5].map(|d| vec![(37, float(d))]));
        let edge = dense(&[vec![(27, uint(1, 8)), (28, uint(2, 8))]]);
        members(
            &mut out,
            &[
                (23, word(4)),
                (24, vec![false]),
                (25, uint(status, 3)),
                (26, edge),
                (30, vertices),
                (33, ceilings),
                (36, travel),
                (39, word(0)),
                (40, word(1)),
                (41, float(1.5)),
                (42, float(30.)),
                (43, float(10.)),
            ],
        );
    }
    calls(2, &[(0, out)])
}
