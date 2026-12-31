//! Remote-character updates from the native move up to a packet with schema.
#![forbid(unsafe_code)]

use crate::actor::{Actor, Spawn};
use crate::event::EventKind;
use crate::frame::Frame;
use crate::packet::Bunch;
use crate::replication::{array, guid, layout, uint};
use crate::schema::{Group, Guid, Snapshot};
use crate::{BitBuf, BitWrite, Build, Replay, size};

pub const RPC: &str = "ReplaysClientReceiveRemoteCharacterUpdatesSingleArrayNoAutonomous";
pub const CONTROLLER: &str = "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C";
pub const SLOTS: u32 = 23;
pub const PLAYER_STATE: &str = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C";

/// The base controller owns the cache. Its movement parameters are inherited
/// from ReplayPlayerController, and therefore use a separate export group.
pub fn schema(first_index: u32, archetype: u32) -> Snapshot {
    controller_schema(first_index, archetype, CONTROLLER, SLOTS)
}

/// A custom controller class and function count for static and inherited RPCs.
pub fn controller_schema(first_index: u32, id: u32, class: &str, slots: u32) -> Snapshot {
    let args = format!("/Script/ShooterGame.ReplayPlayerController:{RPC}");
    Snapshot {
        guids: vec![Guid::new(id, 0, class)],
        groups: vec![
            Group::cache(first_index, class, slots).field(0, RPC, 1_292_596_038),
            Group::new(first_index + 1, args, 6)
                .field(1, "RemoteCharacterUpdates", 3_517_287_995)
                .field(2, "ShooterCharacterNetGuidValue", 1_346_155_746)
                .field(3, "ComponentDataStream", 639_077_222),
        ],
    }
}

/// Minimal roster declarations for joining a player's two identity fields
/// with a movement update by character GUID, including late arrivals.
pub fn player_schema(index: u32, archetype: u32) -> Snapshot {
    Snapshot {
        guids: vec![Guid::new(archetype, 0, PLAYER_STATE)],
        groups: vec![
            Group::new(index, PLAYER_STATE, 199)
                .field(23, "Subject", 739_601_100)
                .field(198, "SpawnedCharacter", 1_413_303_948),
        ],
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Vector {
    Float([f32; 3]),
    Double([f64; 3]),
    /// Signed wire components. Scaled positions use hundredths and scaled
    /// velocities use tenths of the decoded unit.
    Packed {
        components: [i64; 3],
        scaled: bool,
    },
}

impl Vector {
    fn write(self, out: &mut BitBuf) {
        match self {
            Self::Float(xyz) => out.vector_f32(xyz),
            Self::Double(xyz) => out.vector_f64(xyz),
            Self::Packed { components, scaled } => out.quantized_vector(components, scaled),
        };
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Variant {
    Angles { external: bool, word: u32 },
    Velocity { flag: bool, value: Vector },
}

/// Raw angular values are fractions of a turn in 65536 steps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Move {
    pub timestamp: u32,
    pub position: Vector,
    pub pitch: u16,
    pub yaw: u16,
    pub state: u8,
    pub multiplier: u8,
    pub unused: u8,
    pub rotation_input: [u16; 3],
    pub optional: Option<u8>,
    pub flag48: bool,
    pub variant: Variant,
}

impl Move {
    pub fn new(timestamp: u32, position: [f32; 3], yaw: u16) -> Self {
        Self {
            timestamp,
            position: Vector::Float(position),
            yaw,
            state: 3,
            multiplier: 2,
            unused: 0,
            pitch: 0,
            rotation_input: [32768; 3],
            optional: None,
            flag48: false,
            variant: Variant::Velocity {
                flag: true,
                value: Vector::Float([0.; 3]),
            },
        }
    }

    fn write(&self, out: &mut BitBuf) {
        out.bit(matches!(self.variant, Variant::Velocity { .. }))
            .u8(self.multiplier)
            .u8(self.state)
            .u8(self.unused);
        for axis in self.rotation_input {
            out.u16(axis);
        }
        out.int_packed(self.timestamp);
        self.position.write(out);
        out.bit(self.optional.is_some());
        if let Some(byte) = self.optional {
            out.u8(byte);
        }
        out.bit(self.flag48).u16(self.pitch).u16(self.yaw);
        match self.variant {
            Variant::Angles { external, word } => {
                out.bit(external).u32(word);
            }
            Variant::Velocity { flag, value } => {
                out.bit(flag);
                value.write(out);
            }
        }
        out.bit(false);
    }
}

/// A single update. Non-empty input or discrepancy bodies exercise the
/// unresolved-component path after the complete movement prefix.
#[derive(Clone, Debug)]
pub struct Update {
    pub character: u32,
    pub moves: Vec<Move>,
    pub input: BitBuf,
    pub discrepancy: Option<BitBuf>,
}

impl Update {
    pub fn new(character: u32, moves: impl Into<Vec<Move>>) -> Self {
        Self {
            character,
            moves: moves.into(),
            input: Vec::new(),
            discrepancy: Some(Vec::new()),
        }
    }

    /// Byte-counted native movement data with an absolute input boundary
    /// and a final count of high padding bits.
    pub fn component(&self) -> BitBuf {
        let mut body = BitBuf::new();
        body.u8(0x52);
        for (i, movement) in self.moves.iter().enumerate() {
            body.bits((i % 7 + 1) as u64, 3);
            movement.write(&mut body);
        }
        body.bits(0, 3);
        let end = body.len() + 16 + 8 + self.input.len();
        body.u16(end.try_into().expect("movement input end must fit u16"))
            .u8(0xa3)
            .extend_bits(&self.input);
        if let Some(data) = &self.discrepancy {
            body.u8(0xa4).extend_bits(data);
        }
        let bytes = body.len().div_ceil(8);
        let padding = bytes * 8 - body.len();
        let mut out = BitBuf::with_capacity(32 + bytes * 8 + 8);
        out.i32(size(bytes))
            .extend_bits(&body)
            .repeat(false, padding)
            .u8(padding as u8);
        out
    }
}

/// A full movement RPC argument list. Repeated update indices are retained.
pub fn rpc(capacity: u32, updates: &[(u32, Update)], fast_forward: Option<bool>) -> BitBuf {
    let edits: Vec<_> = updates
        .iter()
        .map(|(slot, update)| {
            (
                *slot,
                vec![
                    (2, uint(update.character.into(), 32)),
                    (3, update.component()),
                ],
            )
        })
        .collect();
    let mut fields = Vec::new();
    if let Some(flag) = fast_forward {
        fields.push((0, vec![flag]));
    }
    fields.push((1, array(capacity, &edits)));
    layout(&fields)
}

/// Open a dynamic replay controller and send the first movement call.
pub fn opening(actor: Actor, archetype: u32, args: BitBuf) -> Bunch {
    let spawn = Spawn {
        archetype,
        player_index: Some(0),
        ..Spawn::default()
    };
    actor.open(Some(spawn), &actor.calls(SLOTS, &[(0, args)]))
}

/// A small complete viewer input. Two poses precede a late roster binding.
/// It contains only generated identifiers and requires no local files.
pub fn viewer_replay(build: Build) -> Vec<u8> {
    let mut replay = Replay::new(build);
    replay.event(&EventKind::RoundStarted(0).at(1000));
    let mut frames = Vec::new();
    let controller = Actor::new(build, 2, 4);
    let poses = [
        Move::new(1200, [1., -2., 3.], 16384),
        Move::new(1250, [2., -2., 3.], 32768),
    ];
    let args = rpc(1, &[(0, Update::new(54, poses))], None);
    Frame::new(1.25)
        .schema(&schema(7, 3))
        .bunch(opening(controller, 3, args))
        .write_to(&mut frames);

    let mut subject = BitBuf::new();
    let synthetic = [8, 4, 4, 4, 12].map(|n| "a".repeat(n)).join("-");
    subject.fstring(&synthetic);
    let player = Actor::new(build, 4, 12);
    let data = player.properties(&[(23, subject), (198, guid(54))]);
    let spawn = Spawn {
        archetype: 5,
        ..Spawn::default()
    };
    Frame::new(1.5)
        .schema(&player_schema(9, 5))
        .bunch(player.open(Some(spawn), &data))
        .write_to(&mut frames);
    replay.data(1250, 1500, &frames);
    replay.finish()
}
