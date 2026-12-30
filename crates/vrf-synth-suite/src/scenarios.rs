#![forbid(unsafe_code)]
use crate::scene::{Scene, body, name, subcall, vector, word};
use vrf_testkit::{
    BitWrite,
    effects::pair,
    event::EventKind,
    replication::{array, calls, dense, float, guid, layout, uint},
};

impl Scene {
    pub fn motion(&mut self) {
        for i in 0..6 {
            self.reset(2500 + 1000 * i, 40, (15 + 10 * i).into());
        }
        for (t, x, z) in [
            (2980, 20., 0.),
            (3981, 30., 0.),
            (4510, -50000., -50000.),
            (4520, 40., 0.),
            (5510, 1e18, 0.),
            (5520, 50., 0.),
            (6500, 59., 0.),
            (6500, 60., 0.),
            (6510, 61., 0.),
            (6520, 62., 0.),
            (6530, 62., 500.),
            (6540, 62., 501.),
        ] {
            self.movement(t, 40, [x, 100., z], false);
        }
        self.close(7550, 40);
        self.open(7600, 60, 7);
        self.props(7600, 20, vec![(198, guid(60))]);
        self.props(7600, 60, vec![(14, guid(20))]);
        self.movement(7700, 60, [70., 100., 0.], false);
        self.reset(8500, 60, 80.);
        self.close(8510, 60);
        self.movement(8600, 60, [82., 100., 0.], false);
        for (i, time) in [3000, 3010, 4010, 4020, 5021, 5030].into_iter().enumerate() {
            self.movement(time, 42, [110. + i as f32, 100., 0.], false);
        }
        self.frame(9200);
        for t in [9200, 9200, 12000] {
            self.events.push((
                t,
                EventKind::CharacterDeath {
                    instigator: 42,
                    victim: 42,
                },
            ));
        }
        self.events
            .push((12000, EventKind::CharacterUltimateUsed(42)));
        self.revive(9200, 22);
        self.revive(11900, 22);
    }
    pub fn objective(&mut self, case: &str) {
        let item = "/Game/Equippables/Bomb/BombEquippable.BombEquippable_C";
        let timer = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C";
        let proxy = "/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade.Pawn_Aggrobot_SeekerNade_C";
        self.archetype(17, item);
        self.archetype(19, timer);
        self.archetype(21, proxy);
        self.declare(item, 12, &[(11, "Owner", 1022089157)]);
        self.declare(proxy, 14, &[(13, "Instigator", 220456479)]);
        self.declare(
            timer,
            23,
            &[
                (15, "TimeRemainingToExplode", 513457490),
                (16, "PlantedAtSite", 1767712565),
                (18, "BombDefuseState", 1734112453),
                (19, "CurrentDefuser", 199454979),
                (20, "DefuseProgress", 195753536),
                (22, "CurrentDefuseSection", 899085191),
            ],
        );
        self.open(3000, 60, 17);
        self.open(4000, 62, 21);
        self.props(4100, 60, vec![(11, guid(40))]);
        self.select_objective(4150, 0, 60);
        for (id, h, owner) in [(62, 13, 40), (60, 11, 62), (62, 13, 42)] {
            self.props(44100, id, vec![(h, guid(owner))]);
        }
        for (t, id, reset, delay, x) in [(43500, 40, 15., 480, 16.), (44200, 42, 105., 481, 110.)] {
            self.reset(t, id, reset);
            self.movement(t + delay, id, [x, 100., 0.], false);
        }
        let events = "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C";
        self.path(23, 0, events);
        self.path(306, 2, "Comp_BombEvents");
        self.cache(events, 13, &[(12, "BombPlantStartRPC", 4239199107)]);
        self.declare(
            &format!("{events}:BombPlantStartRPC"),
            2,
            &[(0, "Planter", 3204108415), (1, "PlantSite", 2721616182)],
        );
        for (ms, who) in [(45000, 42), (47000, 40)] {
            self.component(
                ms,
                2,
                306,
                23,
                false,
                subcall(12, 13, vec![(0, guid(who)), (1, uint(1, 2))]),
            );
        }
        self.close(45000, 60);
        let fresh = if case == "reopen" { 60 } else { 64 };
        self.open(46000, fresh, 17);
        self.props(46010, fresh, vec![(11, guid(40))]);
        self.open(48000, 66, 19);
        self.close(48001, fresh);
        self.props(
            48000,
            66,
            vec![(15, uint(45f64.to_bits(), 64)), (16, uint(1, 2))],
        );
        self.props(
            49000,
            66,
            vec![(18, uint(1, 2)), (19, guid(42)), (22, word(0))],
        );
        for (t, on) in [(52600, false), (54000, true)] {
            self.props(
                t,
                66,
                vec![
                    (18, uint(on.into(), 2)),
                    (19, guid(if on { 42 } else { 0 })),
                ],
            );
        }
        for (t, index) in [
            (52500, if case == "section-invalid" { 3 } else { 1 }),
            (57500, 2),
        ] {
            self.props(t, 66, vec![(22, word(index))]);
        }
        self.props(50000, 66, vec![(20, uint(1f64.to_bits(), 64))]);
        self.events.extend([
            (48000, EventKind::SpikePlanted),
            (57500, EventKind::SpikeDefused),
        ]);
    }
    pub fn armor(&mut self, rival: bool) {
        let equipped = if rival { 1 } else { 2 };
        self.weapons(equipped, true);
        if !rival {
            self.transfer();
            self.rewards();
            self.round_balances();
        }
        let armor = "/Game/Gear/PlasmaArmor/PlasmaArmorItem.PlasmaArmorItem_C";
        let section =
            "/Game/Gear/BasicArmorAttachedDamageSection.BasicArmorAttachedDamageSection_C";
        self.archetype(17, armor);
        self.path(19, 0, section);
        self.path(400, 40, "DamageHandlerComponent");
        self.declare(
            armor,
            20,
            &[
                (11, "Owner", 1022089157),
                (15, "CurrentRegenPool", 2095197785),
            ],
        );
        self.cache(
            section,
            3,
            &[
                (0, "MulticastClearDamageOwner", 3028079814),
                (1, "MulticastSetNewDamageOwner", 3554924304),
                (2, "MulticastNotifySetLife", 34054743),
            ],
        );
        self.declare(
            "/Script/ShooterGame.AttachedDamageSectionComponent:MulticastSetNewDamageOwner",
            1,
            &[(0, "NewDamageOwner", 860202361)],
        );
        self.declare(
            "/Script/ShooterGame.DamageSectionComponent:MulticastNotifySetLife",
            2,
            &[(0, "NewLife", 483411744), (1, "bNewAlive", 3653658445)],
        );
        for slot in 0..equipped {
            let item = 704 + 6 * slot;
            self.open(700, item, 17);
            self.props(750, item, vec![(11, guid(body(slot)))]);
        }
        self.path(900, 704, "AttachedDamageSection");
        if rival {
            self.path(902, 704, "AttachedDamageSection");
            self.component(
                3800,
                704,
                902,
                19,
                false,
                subcall(2, 3, vec![(0, float(8.)), (1, vec![true])]),
            );
        }
        for (ms, op, hp) in [
            (1400, 1, 0.),
            (1400, 2, 25.),
            (3500, 2, 17.),
            (3600, 0, 0.),
            (3650, 2, 9.),
            (3700, 1, 0.),
            (3750, 2, 12.),
        ] {
            let payload = match op {
                0 => calls(3, &[(0, vec![])]),
                1 => subcall(1, 3, vec![(0, guid(400))]),
                _ => subcall(2, 3, vec![(0, float(hp)), (1, vec![true])]),
            };
            self.component(ms, 704, 900, 19, false, payload);
        }
        // Within a frame the pool update follows the section's life write.
        for (ms, pool) in [(1400, 50f64), (3750, 47.)] {
            self.props(ms, 704, vec![(15, uint(pool.to_bits(), 64))]);
        }
    }
    pub fn shots(&mut self, sparse: bool) {
        self.weapons(1, false);
        let path = "/Script/ShooterGame.ReplayEffectComponent";
        let rpc = "ReplayPlayContinuousEffectAtLocation";
        self.path(17, 0, path);
        self.path(550, 4, "ReplayEffect");
        self.path(552, 700, "FiringState");
        self.path(749, 0, "/Game/Synthetic/FXC_Pulse");
        self.path(751, 749, "FXC_Pulse_C");
        self.declare(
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
        self.cache(path, 3, &[(0, rpc, 351127592)]);
        self.declare(
            &format!("{path}:{rpc}"),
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
        for i in 0..=u32::from(sparse) {
            let ms = 3000 + i * 1000;
            let rays = [
                pair(10, 3, &vector([1., 0., 0.])),
                pair(10, 9, &vector([0., -1., 0.])),
            ];
            let nums = [(1, 2.), (7, 24.), (2, 43.)].map(|(tag, n)| pair(6, tag, &float(n)));
            let refs = [(4, 552), (5, 20), (6, 40)].map(|(tag, id)| pair(14, tag, &guid(id)));
            let args = vec![
                (0, guid(751)),
                (1, uint(ms.into(), 64)),
                (2, name("DedicatedServerWorldSourceID")),
                (3, vec![false]),
                (4, vec![true]),
                (5, guid(0)),
                (6, dense(&nums)),
                (10, dense(&rays[i as usize..])),
                (14, dense(&refs)),
                (26, vector([10., 100., 150.])),
                (27, vec![false; 3]),
                (28, uint(3, 3)),
                (29, float(ms as f32 / 1000.)),
            ];
            self.component(ms, 4, 550, 17, false, subcall(0, 3, args));
        }
    }
    pub fn blinds(&mut self) {
        let path = "/Script/ShooterGame.BlindManagerComponent";
        self.path(19, 0, path);
        self.path(510, body(1), "BlindManagerComponent");
        self.path(
            765,
            0,
            "/Game/Characters/Grenadier/S0/Ability_4/BlindConfig_Grenadier_Flash",
        );
        self.path(767, 765, "BlindConfig_Grenadier_Flash_C");
        self.declare(
            path,
            15,
            &[
                (2, "ActiveBlinds", 3853965310),
                (3, "BlindId", 2836858544),
                (4, "EffectID", 3321413110),
                (5, "SourceID", 4130766059),
                (6, "bLocalEffect", 2802682995),
                (7, "bTransient", 815378154),
                (8, "InitialDuration", 1370668337),
                (9, "StartNetMovementTime", 2358118895),
                (10, "BlindConfig", 4121438116),
                (11, "CausingActor", 2370661694),
                (13, "LongestActiveBlindDuration", 3668710569),
            ],
        );
        self.path(
            761,
            0,
            "/Game/Characters/Guide/S0/Ability_E/BlindConfig_Guide_E_Flash",
        );
        self.path(763, 761, "BlindConfig_Guide_E_Flash_C");
        self.archetype(35, "/Game/Characters/Guide/Guide_PC.Guide_PC_C");
        self.linked_class(37, "/Game/Characters/Guide/S0/Ability_E/Ability_Guide_E_HawkFlash.Ability_Guide_E_HawkFlash_C");
        self.linked_class(39, "/Game/Characters/Guide/S0/Ability_E/GameObject_Guide_E_HawkFlash_FlashSource.GameObject_Guide_E_HawkFlash_FlashSource_C");
        self.open(4200, 76, 35);
        self.open_initial(4600, 78, 37, None, &[(11, guid(76)), (13, guid(76))]);
        self.open_initial(4700, 70, 39, None, &[(11, guid(78)), (13, guid(76))]);

        // Only the newly appended entry is present. The late refresh carries
        // four fields and inherits its config and source from the prior item.
        for (index, ms) in [3000u32, 3125, 3250, 3375, 5000, 6094]
            .into_iter()
            .enumerate()
        {
            let id = index as u32;
            let slot = if id < 4 { id } else { 0 };
            let duration = if id == 4 { 1.1 } else { 1.5 };
            let clock = if id == 5 {
                5. + 140. / 128.
            } else {
                ms as f32 / 1000.
            };
            let mut item = vec![(3, word(id)), (4, uint(84 + index as u64, 64))];
            if id < 5 {
                item.extend([
                    (5, name("DedicatedServerWorldSourceID")),
                    (6, vec![false]),
                    (7, vec![false]),
                ]);
            }
            item.extend([(8, float(duration)), (9, float(clock))]);
            if id < 5 {
                item.extend([
                    (10, guid(if id == 4 { 763 } else { 767 })),
                    (11, guid(62 + 2 * id)),
                ]);
            }
            let data = array(slot + 1, &[(slot, item)]);
            self.component(
                ms,
                42,
                510,
                19,
                true,
                layout(&[(2, data), (13, float(duration))]),
            );
        }
        for time in [4500, 7600] {
            self.component(
                time,
                42,
                510,
                19,
                true,
                layout(&[(2, array(0, &[])), (13, float(0.))]),
            );
        }
        let mut keep = array(1, &[]);
        keep.int_packed(0);
        self.component(5500, 42, 510, 19, true, layout(&[(2, keep)]));
    }
}
