#![forbid(unsafe_code)]
//! Compose independent testkit packets. The ordered map sorts frames, never the
//! packets inside a frame. Snapshot declarations are emitted outside the frame.
use std::collections::BTreeMap;
use vrf_testkit::{
    BitBuf, BitWrite, Build, Replay,
    actor::{Actor, Spawn, SpawnVector, Target},
    event::EventKind,
    frame::Frame,
    movement::{self, Move, Update},
    packet::Bunch,
    replication::{Members, calls, guid, layout, uint},
    schema::{Group, Guid, Name, Snapshot},
};

pub const GAME: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
pub const HERO: &str = "/Game/Characters/Grenadier/Grenadier_PC.Grenadier_PC_C";
pub const TEAM: &str = "/Script/ShooterGame.BaseTeamState";
pub const MONEY: &str = "/Script/ShooterGame.MoneyManagementComponent";
pub const OWNER: &str = "/Script/ShooterGame.OwnerExclusivePlayerInfo";
pub const REPORT: &str =
    "/Game/GameModes/Bomb/Bomb_CombatReportComponent.Bomb_CombatReportComponent_C";

pub enum Lineup {
    Standard,
    Swift,
    ScoutOwner,
}

pub fn subject(slot: u32) -> String {
    [8, 4, 4, 4, 12]
        .map(|width| format!("{:0width$x}", slot + 1))
        .join("-")
}
pub const CONTROLLER: u32 = 4;

pub fn body(slot: u32) -> u32 {
    40 + 2 * slot
}
pub fn player(slot: u32) -> u32 {
    20 + 2 * slot
}
pub fn word(n: u32) -> BitBuf {
    uint(n.into(), 32)
}
pub fn name(s: &str) -> BitBuf {
    let mut bits = vec![];
    Name::text(s).write_bits(&mut bits);
    bits
}
pub fn vector(xyz: [f64; 3]) -> BitBuf {
    let mut bits = vec![];
    for n in xyz {
        bits.f64(n);
    }
    bits
}
pub fn movement_call(id: u32, tick: u32, xyz: [f32; 3], yaw: u16) -> (u32, BitBuf) {
    let sample = Move::new(tick, xyz, yaw);
    (0, movement::rpc(1, &[(0, Update::new(id, [sample]))], None))
}

pub struct Scene {
    pub build: Build,
    pub schema: Snapshot,
    pub frames: BTreeMap<u32, Frame>,
    pub events: Vec<(u32, EventKind)>,
    emitted_events: usize,
}

impl Scene {
    pub fn new(build: Build) -> Self {
        let mut schema = movement::schema(1, 3);
        schema.guids.clear();
        let mut scene = Self {
            build,
            schema,
            frames: BTreeMap::new(),
            events: Vec::new(),
            emitted_events: 0,
        };
        scene.archetype(3, movement::CONTROLLER);
        scene
    }
    pub fn frame(&mut self, ms: u32) -> &mut Frame {
        self.frames
            .entry(ms)
            .or_insert_with(|| Frame::new(ms as f32 / 1000.))
    }
    pub fn actor(&self, id: u32) -> Actor {
        Actor::new(self.build, id, id)
    }
    pub fn declare(&mut self, path: &str, slots: u32, fields: &[(u32, &str, u32)]) {
        let index = self.schema.groups.len() as u32 + 1;
        let mut group = Group::new(index, path, slots);
        for &(slot, label, crc) in fields {
            group = group.field(slot, label, crc);
        }
        assert!(!self.schema.groups.iter().any(|g| g.path == path));
        self.schema.groups.push(group);
    }
    pub fn extend_group(&mut self, path: &str, fields: &[(u32, &str, u32)]) {
        let group = self
            .schema
            .groups
            .iter_mut()
            .find(|group| group.path == path)
            .expect("group declared before adding fields");
        for &(slot, label, crc) in fields {
            assert!(
                slot < group.slots
                    && group
                        .fields
                        .insert(
                            slot,
                            vrf_testkit::schema::ExportField::new(slot, label, crc)
                        )
                        .is_none()
            );
        }
    }
    pub fn cache(&mut self, path: &str, slots: u32, fields: &[(u32, &str, u32)]) {
        self.declare(&format!("{path}_ClassNetCache"), slots, fields);
    }
    pub fn path(&mut self, id: u32, parent: u32, label: &str) {
        self.schema.guids.push(Guid::new(id, parent, label));
    }
    // Dynamic actors require both the package and its class leaf to prove
    // the receiver. A single combined string only resolves the field group.
    pub fn archetype(&mut self, id: u32, class: &str) {
        let (outer, leaf) = class.rsplit_once('.').unwrap();
        self.path(id + 1000, 0, outer);
        self.path(id, id + 1000, leaf);
    }
    pub fn open(&mut self, ms: u32, id: u32, archetype: u32) {
        self.open_initial(ms, id, archetype, None, &[]);
    }
    /// Source attribution can require ownership evidence on the exact
    /// packet that admitted the actor, even at a shared frame time.
    pub fn open_initial(
        &mut self,
        ms: u32,
        id: u32,
        archetype: u32,
        position: Option<[f64; 3]>,
        fields: &[(u32, BitBuf)],
    ) {
        let actor = self.actor(id);
        let spawn = Spawn {
            archetype,
            location: position.map(SpawnVector::Exact),
            ..Default::default()
        };
        let initial = if fields.is_empty() {
            vec![]
        } else {
            actor.properties(fields)
        };
        let bunch = actor.open(Some(spawn), &initial);
        self.frame(ms).bunch(bunch);
    }
    pub fn close(&mut self, ms: u32, id: u32) {
        let bunch = self.actor(id).destroy();
        self.frame(ms).bunch(bunch);
    }
    pub fn props(&mut self, ms: u32, id: u32, fields: Members) {
        let actor = self.actor(id);
        self.frame(ms)
            .bunch(actor.update(actor.properties(&fields)));
    }
    pub fn component(
        &mut self,
        ms: u32,
        id: u32,
        object: u32,
        class: u32,
        properties: bool,
        raw: BitBuf,
    ) {
        let actor = self.actor(id);
        let target = Target::Subobject {
            id: object,
            class,
            outer: None,
        };
        self.frame(ms)
            .bunch(actor.update(actor.block(target, properties, &raw)));
    }
    pub fn rpc(&mut self, ms: u32, id: u32, slots: u32, entries: Members) {
        let actor = self.actor(id);
        self.frame(ms)
            .bunch(actor.update(actor.calls(slots, &entries)));
    }
    pub fn movement(&mut self, ms: u32, id: u32, xyz: [f32; 3], fragmented: bool) {
        let controller = self.actor(CONTROLLER);
        let args = movement_call(id, ms, xyz, 16384);
        let bunch = controller.update(controller.calls(movement::SLOTS, &[args]));
        if fragmented {
            for part in bunch.fragments(19) {
                self.frame(ms).packet(part.packet());
            }
        } else {
            self.frame(ms).bunch(bunch);
        }
    }
    pub fn roster(&mut self, ms: u32, count: u32, active: u32, lineup: Lineup) {
        let state = if matches!(lineup, Lineup::Swift) {
            "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_PlayerState.Swiftplay_EoRCredits_PlayerState_C"
        } else {
            movement::PLAYER_STATE
        };
        for (id, path) in [(5, state), (7, HERO), (9, TEAM)] {
            self.archetype(id, path);
        }
        self.declare(
            state,
            210,
            &[
                (23, "Subject", 739601100),
                (26, "AssignedTeamState", 2746033454),
                (198, "SpawnedCharacter", 1413303948),
            ],
        );
        self.declare(HERO, 200, &[(14, "PlayerState", 3964024390)]);
        let lead = if matches!(lineup, Lineup::ScoutOwner) {
            let class = "/Game/Characters/Guide/Guide_PC.Guide_PC_C";
            self.archetype(53, class);
            self.declare(
                class,
                200,
                &[(11, "Owner", 1022089157), (14, "PlayerState", 3964024390)],
            );
            53
        } else {
            7
        };
        self.declare(
            TEAM,
            26,
            &[
                (14, "TeamPlayerStates", 980191012),
                (15, "TeamPlayerStates", 3871860030),
                (17, "TeamComponent", 2617938597),
                (18, "InitialRole", 17080206),
                (19, "TeamRole", 3396208747),
            ],
        );
        self.path(11, 0, MONEY);
        self.declare(MONEY, 5, &[(2, "Money", 2437143533)]);
        self.open(ms, CONTROLLER, 3);
        for team in 0..2 {
            let team_id = 10 + team * 2;
            self.open(ms, team_id, 9);
            self.path(
                300 + 2 * team,
                2,
                if team == 0 { "RedTeam" } else { "BlueTeam" },
            );
            let members: Vec<_> = (0..count)
                .filter(|&p| u32::from(p >= count.div_ceil(2)) == team)
                .map(|p| vec![(15, guid(player(p)))])
                .collect();
            let role = uint((1 + team).into(), 3);
            self.props(
                ms,
                team_id,
                vec![
                    (14, vrf_testkit::replication::dense(&members)),
                    (17, guid(300 + 2 * team)),
                    (18, role.clone()),
                    (19, role),
                ],
            );
        }
        for slot in 0..count {
            let id = player(slot);
            self.open(ms, id, 5);
            self.path(600 + 2 * slot, id, "MoneyManagementComponent");
            let synthetic = subject(slot);
            let mut subject = vec![];
            subject.fstring(&synthetic);
            let team = if slot < count.div_ceil(2) { 10 } else { 12 };
            let mut fields = vec![(23, subject), (26, guid(team))];
            if slot < active {
                self.open(ms, body(slot), if slot == 0 { lead } else { 7 });
                fields.push((198, guid(body(slot))));
                self.props(ms, body(slot), vec![(14, guid(id))]);
            }
            self.props(ms, id, fields);
        }
    }
    /// Independent membership witnesses for main roster and report projections.
    pub fn teams(&mut self, ms: u32, count: u32) {
        self.archetype(43, OWNER);
        self.team_report(ms, count, 43);
    }

    pub fn team_report(&mut self, ms: u32, count: u32, owner_class: u32) {
        const CODE: &str = "/Script/ShooterGame.BombTeamComponent";
        self.open(ms, 8, owner_class);
        self.path(45, 0, CODE);
        self.path(47, 0, REPORT);
        self.path(304, 8, "CombatReport");
        self.declare(CODE, 3, &[(2, "241", 965928656)]);
        self.declare(
            REPORT,
            32,
            &[
                (2, "Rounds", 3363157907),
                (4, "Reports", 385022507),
                (10, "Interactions", 1722537436),
                (11, "ParticipantSubject", 1665285997),
                (12, "ParticipantTeamName", 857091899),
            ],
        );
        let mut interactions = vec![];
        for p in 0..count {
            let blue = p >= count.div_ceil(2);
            let component = 320 + 2 * p;
            self.path(component, player(p), "BombTeam");
            self.component(
                ms,
                player(p),
                component,
                45,
                true,
                layout(&[(2, uint(blue.into(), 8))]),
            );
            let mut token = vec![];
            token.fstring(&subject(p));
            interactions.push(vec![
                (11, token),
                (12, name(if blue { "Blue" } else { "Red" })),
            ]);
        }
        let report = vrf_testkit::replication::dense(&[vec![(
            10,
            vrf_testkit::replication::dense(&interactions),
        )]]);
        let rounds = vrf_testkit::replication::dense(&[vec![(4, report)]]);
        self.component(ms, 8, 304, 47, true, layout(&[(2, rounds)]));
    }
    pub fn money(&mut self, ms: u32, slot: u32, amount: u32) {
        self.component(
            ms,
            player(slot),
            600 + slot * 2,
            11,
            true,
            layout(&[(2, word(amount))]),
        );
    }
    pub fn saved_players(&mut self, index: u32, time: u32, count: u32) {
        for p in 0..count {
            self.money(time, p, 900 + index + p);
            self.movement(
                time,
                body(p),
                [(2000 + 100 * index + p) as f32, 100., 0.],
                false,
            );
        }
    }

    pub fn write_events(&mut self, replay: &mut Replay) {
        self.events.sort_by_key(|(time, _)| *time);
        for (time, kind) in self.events.drain(..) {
            let mut event = kind.at(time);
            event.id = format!("synthetic-{}", self.emitted_events);
            replay.event(&event);
            self.emitted_events += 1;
        }
    }
    pub fn write_main(&mut self, replay: &mut Replay) {
        self.frames
            .first_entry()
            .unwrap()
            .get_mut()
            .schema(&self.schema);
        let mut buf = vec![];
        let start = *self.frames.first_key_value().unwrap().0;
        let end = *self.frames.last_key_value().unwrap().0;
        for frame in self.frames.values() {
            frame.write_to(&mut buf);
        }
        replay.data(start, end, &buf);
    }
}

pub fn snapshot(replay: &mut Replay, index: u32, time: u32, count: u32, variant: &str) {
    let mut saved = Scene::new(Build::V1311);
    saved.game(time, false, false);
    saved.roster(time, count, count, Lineup::Standard);
    saved.teams(time, count);
    saved.saved_players(index, time, count);
    if index == 1 {
        match variant {
            // Keep the RPC handle but withhold the argument declaration. A
            // reader must not use the preceding snapshot's parameter table.
            "schema-loss" => saved.schema.groups.retain(|group| {
                !group
                    .path
                    .starts_with("/Script/ShooterGame.ReplayPlayerController:")
            }),
            "partial" => {
                let mut bunch = Bunch::new(99, guid(99));
                bunch.open = true;
                bunch.partial = Some((true, false));
                saved.frame(time).packet(bunch.packet());
            }
            _ => (),
        }
    }
    let frame = saved.frame(time).encode();
    replay.checkpoint(index, time, &saved.schema.encode(&frame));
}

pub fn subcall(handle: u32, slots: u32, args: Members) -> BitBuf {
    calls(slots, &[(handle, layout(&args))])
}
