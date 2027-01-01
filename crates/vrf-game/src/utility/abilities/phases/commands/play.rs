#![forbid(unsafe_code)]

//! Validate a play command as one ordered argument block. Slot order of
//! EffectID and SourceID is a build property.
use super::{
    Anchor, Command, Cue, EffectId, Layout, MANAGER, PARAMS,
    argument::{self, Pair},
};
use crate::{actors::Actors, counters::Position, rpc};
use vrf_decode::wire::health;
use vrf_records::{FieldRecord, PacketSchema};

fn slot(h: u32, layout: Layout) -> Option<(&'static str, u32)> {
    Some(match h {
        0 => ("EffectContainer", 2_464_220_081),
        1 => ("WaitOnReplicationActor", 320_507_500),
        2 => ("FloatValues", 1_776_347_100),
        6 => ("VectorValues", 303_434_240),
        10 => ("ObjectValues", 2_603_685_570),
        22 => ("249", 747_197_698),
        23 => ("Translation", 2_235_276_067),
        24 => ("Scale3D", 2_983_776_962),
        26 | 27 if h == 26 + u32::from(layout.source_first()) => ("EffectID", 2_340_855_891),
        26 | 27 => ("SourceID", 3_091_751_246),
        28 => ("bLocalEffect", 3_706_366_729),
        29 => ("bTransient", 2_114_604_817),
        30 => ("ClientControllerThatTriggered", 176_186_666),
        31 => ("StartMovementTime", 2_613_419_017),
        32 => ("AllianceFilter", 2_270_825_073),
        _ => return None,
    })
}

struct Arguments<'a>([Option<&'a FieldRecord>; 33]);
impl<'a> Arguments<'a> {
    fn read(rows: &'a [FieldRecord], schema: PacketSchema<'_>, layout: Layout) -> Option<Self> {
        let first = rows.first()?;
        let mut args = [None; 33];
        let mut minimum = 0;
        for row in rows {
            let d = schema.declaration(row)?;
            let h = d.handle;
            if d.group_path != PARAMS
                || h < minimum
                || slot(h, layout)? != (d.name, d.compatible_checksum)
                || !rpc::same(first, row)
            {
                return None;
            }
            args[h as usize] = Some(row);
            minimum = h + 1;
        }
        args[0]?;
        if health::field_guid(args[1]?).ok()? != 0
            || rpc::vector(args[22]?)? != [0.; 3]
            || rpc::vector(args[23]?)? != [0.; 3]
            || rpc::vector(args[24]?)? != [1.; 3]
            || rpc::raw_byte(args[32]?, 3)? != 3
        {
            return None;
        }
        if let Some(trigger) = args[30] {
            let id = health::field_guid(trigger).ok()?;
            if id == 0 || id % 2 != 0 {
                return None;
            }
        }
        Some(Self(args))
    }
    fn key(&self, layout: Layout) -> Option<EffectId> {
        let bias = usize::from(layout.source_first());
        let effect_id = argument::id(self.0[26 + bias]?)?;
        let source_id = layout.source_id();
        argument::source(self.0[27 - bias]?, source_id)?;
        let local = health::field_bool(self.0[28]?).ok()?;
        let transient = health::field_bool(self.0[29]?).ok()?;
        (!local && !transient).then_some(EffectId {
            effect_id,
            source_id,
            local,
            transient,
        })
    }
    fn attach(&self, schema: PacketSchema<'_>, anchor: &mut Anchor) -> Option<()> {
        let args = &self.0;
        if matches!(anchor.cue, Cue::Blind(_)) {
            if args[2].is_some() || args[10].is_some() {
                return None;
            }
            let Pair::Location(location) = argument::pair(args[6]?, schema, 6)? else {
                return None;
            };
            anchor.location = Some(location);
        } else {
            if args[6].is_some()
                || args[30].is_some()
                || (args[2].is_some() != (anchor.cue == Cue::Aggrobot))
            {
                return None;
            }
            let Pair::Context(id) = argument::pair(args[10]?, schema, 10)? else {
                return None;
            };
            anchor.actor_context = Some(id);
            if let Some(duration) = args[2] {
                let Pair::Duration(t) = argument::pair(duration, schema, 2)? else {
                    return None;
                };
                anchor.duration = Some(t);
            }
        }
        Some(())
    }
}
pub(super) fn parse(
    actors: &Actors,
    schema: PacketSchema<'_>,
    rows: &[FieldRecord],
    base: u64,
    layout: Layout,
    cue: Cue,
) -> Option<Anchor> {
    let start = rows.first()?;
    actors.class_at(start)?;
    let obj = start.object_net_guid?;
    if start.handle != 0
        || obj == 0
        || obj % 2 != 0
        || obj == start.actor_net_guid
        || schema.guid(obj)? != ("EffectManager", Some(start.actor_net_guid))
        || start.group_path.as_ref() != MANAGER
        || schema.field(MANAGER, 0)? != ("MulticastPlayContinuousEffect", 2_600_637_629)
    {
        return None;
    }
    let args = Arguments::read(rows, schema, layout)?;
    let movement_time = args.0[31].map(health::field_float).transpose().ok()?;
    let point = Command {
        first: Position::new(start, base),
        last_row: base + rows.len() as u64 - 1,
        movement_time,
        difference_ticks: None,
    };
    let mut anchor = Anchor {
        point,
        key: args.key(layout)?,
        cue,
        location: None,
        initial: false,
        timestamp: None,
        actor_context: None,
        duration: None,
    };
    args.attach(schema, &mut anchor)?;
    Some(anchor)
}
