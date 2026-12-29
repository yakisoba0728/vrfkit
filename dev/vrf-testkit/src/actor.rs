//! Actor lifecycles and content blocks. A channel and its actor GUID are
//! separate inputs. Subobjects still use the owning actor's transform seed.
#![forbid(unsafe_code)]

use crate::packet::Bunch;
use crate::replication::{calls, layout};
use crate::{BitBuf, BitWrite, Build};

/// Unquantized doubles or integer components in tenths of a world unit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SpawnVector {
    Exact([f64; 3]),
    Tenths([i64; 3]),
}

impl SpawnVector {
    fn write(value: Option<Self>, out: &mut BitBuf) {
        out.bit(value.is_some());
        match value {
            None => (),
            Some(Self::Exact(xyz)) => {
                out.bit(false);
                for n in xyz {
                    out.f64(n);
                }
            }
            Some(Self::Tenths(xyz)) => {
                out.bit(true).quantized_vector(xyz, true);
            }
        }
    }
}

/// Dynamic spawn metadata following an even actor GUID.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct Spawn {
    pub archetype: u32,
    pub level: u32,
    pub location: Option<SpawnVector>,
    pub rotation: Option<[Option<u16>; 3]>,
    pub scale: Option<SpawnVector>,
    pub velocity: Option<SpawnVector>,
    /// Set this for a replay controller carrying content after the spawn.
    pub player_index: Option<u8>,
}

impl Spawn {
    pub fn write_to(&self, out: &mut BitBuf) {
        out.int_packed(self.archetype).int_packed(self.level);
        SpawnVector::write(self.location, out);
        out.bit(self.rotation.is_some());
        if let Some(axes) = self.rotation {
            out.rotator(axes.map(|axis| axis.map(u32::from)), 16);
        }
        SpawnVector::write(self.scale, out);
        SpawnVector::write(self.velocity, out);
        if let Some(index) = self.player_index {
            out.u8(index);
        }
    }
}

/// Object addressed by the block. A missing subobject outer means the actor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Actor,
    Stable(u32),
    Subobject {
        id: u32,
        class: u32,
        outer: Option<u32>,
    },
}

impl Target {
    fn write_to(self, out: &mut BitBuf) {
        match self {
            Self::Actor => {
                out.bit(true);
            }
            Self::Stable(id) => {
                out.bit(false).int_packed(id).bit(true);
            }
            Self::Subobject { id, class, outer } => {
                assert_ne!(class, 0, "a zero class is an implicit deletion");
                out.bit(false)
                    .int_packed(id)
                    .bit(false)
                    .bit(false)
                    .int_packed(class)
                    .bit(outer.is_none());
                if let Some(guid) = outer {
                    out.int_packed(guid);
                }
            }
        }
    }
}

/// Deletions have no length word. None selects the invalid-class form.
pub fn delete(id: u32, flags: Option<u8>) -> BitBuf {
    let mut out = vec![false, false];
    out.int_packed(id).bit(false).bit(flags.is_some());
    if let Some(value) = flags {
        out.u8(value);
    } else {
        out.int_packed(0);
    }
    out
}

/// Reuse this descriptor across opening, data and closing bunches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Actor {
    pub build: Build,
    pub channel: u32,
    pub guid: u32,
}

impl Actor {
    pub fn new(build: Build, channel: u32, guid: u32) -> Self {
        assert!(guid > 1, "use a non-default actor GUID");
        Self {
            build,
            channel,
            guid,
        }
    }

    /// Encode a complete block. For a combined block, append the RPC sequence
    /// to the terminated layout before calling this method.
    pub fn block(self, target: Target, has_layout: bool, plain: &[bool]) -> BitBuf {
        let mut out = vec![has_layout];
        target.write_to(&mut out);
        out.sized(&self.build.encode(self.guid, plain));
        out
    }

    pub fn properties(self, fields: &[(u32, BitBuf)]) -> BitBuf {
        self.block(Target::Actor, true, &layout(fields))
    }

    pub fn calls(self, slots: u32, entries: &[(u32, BitBuf)]) -> BitBuf {
        self.block(Target::Actor, false, &calls(slots, entries))
    }

    /// Spawn data is mandatory for a dynamic actor and absent for a static one.
    pub fn open(self, spawn: Option<Spawn>, blocks: &[bool]) -> Bunch {
        assert_eq!(
            spawn.is_some(),
            self.guid & 1 == 0,
            "dynamic actor GUIDs are even"
        );
        let mut payload = BitBuf::new();
        payload.int_packed(self.guid);
        if let Some(spawn) = spawn {
            spawn.write_to(&mut payload);
        }
        payload.extend_bits(blocks);
        let mut bunch = self.update(payload);
        bunch.open = true;
        bunch
    }

    pub fn update(self, blocks: impl Into<BitBuf>) -> Bunch {
        Bunch::new(self.channel, blocks)
    }

    pub fn destroy(self) -> Bunch {
        Bunch::close(self.channel, 0)
    }
}
