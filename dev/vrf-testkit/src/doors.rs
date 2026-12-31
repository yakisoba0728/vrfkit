//! Opt-in 13.11 proximity door and A Heaven window fixtures.
//! The class cache and property declarations are intentionally separate.
#![forbid(unsafe_code)]

use crate::actor::Actor;
use crate::frame::Frame;
use crate::replication::{Members, guid, layout, uint};
use crate::schema::{Group, Guid, Snapshot};
use crate::{BitBuf, Build, Header, Info, Replay};

pub const TIMED_DOOR: &str = "/Game/Interactable/TimedDoorEvac.TimedDoorEvac_C";
pub const WINDOW: &str = "/Game/Interactable/RespawningDestructible.RespawningDestructible_C";
pub const DEATH: &str = "/Game/Interactable/RespawningDestructible.RespawningDestructible_C:OnDie";

/// The property group omits any local position field.
pub fn timed_groups(first: u32) -> [Group; 2] {
    [
        Group::new(first, TIMED_DOOR, 22)
            .field(17, "DoorState", 1_168_757_683)
            .field(18, "Transition", 3_431_642_597),
        Group::cache(first + 1, TIMED_DOOR, 1).field(0, "MulticastRoundBegin", 3_153_099_415),
    ]
}

/// The window's first function is OnDie. There is no wall-plate phase RPC.
pub fn window_groups(first: u32) -> [Group; 3] {
    [
        Group::new(first, WINDOW, 17)
            .field(1, "bHidden", 4_123_802_426)
            .field(15, "IsAlive", 445_799_890),
        Group::cache(first + 1, WINDOW, 2)
            .field(0, "OnDie", 2_178_076_575)
            .field(1, "RoundBeginBroadcast", 3_486_129_426),
        Group::new(first + 2, DEATH, 2).field(0, "DamageCauser", 60_302_591),
    ]
}

pub fn timed_fields(state: u8, transition: u8) -> Members {
    vec![
        (17, uint(state.into(), 3)),
        (18, uint(transition.into(), 2)),
    ]
}

pub fn window_fields(hidden: bool, alive: bool) -> Members {
    vec![(1, vec![hidden]), (15, vec![alive])]
}

pub fn on_die(causer: u32) -> (u32, BitBuf) {
    (0, layout(&[(0, guid(causer))]))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Site {
    Bind,
    Breeze,
    Fracture,
    Ascent,
}

impl Site {
    pub const fn class(self) -> &'static str {
        match self {
            Self::Ascent => WINDOW,
            _ => TIMED_DOOR,
        }
    }

    pub const fn round_begin(self) -> (u32, BitBuf) {
        let handle = match self {
            Self::Ascent => 1,
            _ => 0,
        };
        (handle, Vec::new())
    }

    fn placement(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Bind => ("Duality", "Duality_Gameplay", "TimedDoorEvac3"),
            Self::Breeze => ("Foxtrot", "Foxtrot_Gameplay", "TimedDoorEvac_0"),
            Self::Fracture => ("Canyon", "Canyon_Gameplay", "TimedDoorEvac_0"),
            Self::Ascent => (
                "Ascent",
                "Ascent_Gameplay_Dynamic",
                "RespawningDestructible_2",
            ),
        }
    }

    /// Direct class declaration suitable for testing a resolved block in isolation.
    pub fn schema(self, first_group: u32, actor: u32) -> Snapshot {
        Snapshot {
            guids: vec![Guid::new(actor, 0, self.class())],
            groups: if self == Self::Ascent {
                window_groups(first_group).into()
            } else {
                timed_groups(first_group).into()
            },
        }
    }

    /// Alternative placed-actor path via package, world and persistent level.
    /// The actor's own GUID is first_guid + 6.
    pub fn placed_schema(self, first_group: u32, first_guid: u32) -> Snapshot {
        assert!(first_guid > 1 && first_guid % 2 == 1);
        let (area, world, leaf) = self.placement();
        let mut schema = self.schema(first_group, first_guid + 6);
        schema.guids = vec![
            Guid::new(first_guid, 0, format!("/Game/Maps/{area}/{world}")),
            Guid::new(first_guid + 2, first_guid, world),
            Guid::new(first_guid + 4, first_guid + 2, "PersistentLevel"),
            Guid::new(first_guid + 6, first_guid + 4, leaf),
        ];
        schema
    }

    /// One static open with two properties and a separate RPC block.
    pub fn replay(self) -> Vec<u8> {
        let actor = Actor::new(Build::V1311, 2, 3);
        let (fields, slots, calls) = if self == Self::Ascent {
            (
                window_fields(false, true),
                2,
                vec![self.round_begin(), on_die(54)],
            )
        } else {
            (timed_fields(3, 1), 1, vec![self.round_begin()])
        };
        let mut blocks = actor.properties(&fields);
        blocks.extend(actor.calls(slots, &calls));
        let frame = Frame::new(1.)
            .schema(&self.schema(1, actor.guid))
            .packet(actor.open(None, &blocks).packet())
            .encode();
        let header = Header {
            levels: vec![(self.placement().0, 0)],
            ..Header::for_build(actor.build)
        };
        let mut replay = Replay::from_parts(&Info::default(), &header);
        replay.data(1000, 1000, &frame);
        replay.finish()
    }
}
