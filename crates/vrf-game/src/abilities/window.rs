#![forbid(unsafe_code)]

//! Consume each parent in lockstep with its projected children. Array
//! capacities are bounded before any allocation. Each nested cursor is
//! scoped to the member's declared bit width.
mod declaration;
mod members;
use super::{
    Array, ArrayPresence, Error, FieldWidth, MAX_EFFECTS, RecordProvenance, Result, Shape, Update,
    Values, sources::Accounts,
};
use crate::actors::Actors;
pub(super) use declaration::{GLOBAL, GROUP, MATCH, REPORT, ROOT, Stage, legacy};
use declaration::{LOCATIONS, signature};
use std::sync::Arc;
use vrf_base::Cursor;
use vrf_records::{FieldRecord, PacketSchema};

pub(super) enum Input<'a> {
    Other(u64, &'a FieldRecord),
    Cast(u64, &'a [FieldRecord]),
}

pub(super) fn inputs(
    mut tail: &[FieldRecord],
    mut ordinal: u64,
) -> impl Iterator<Item = Result<Input<'_>>> {
    fn relevant(row: &FieldRecord) -> bool {
        row.group_path.as_ref() == GROUP
            || row
                .field_name
                .as_deref()
                .is_some_and(|s| s.starts_with(ROOT))
    }
    std::iter::from_fn(move || {
        let (first, rest) = tail.split_first()?;
        let start = ordinal;
        if !relevant(first) {
            ordinal += 1;
            tail = rest;
            return Some(Ok(Input::Other(start, first)));
        }
        let Some(last) = tail
            .iter()
            .take_while(|r| relevant(r))
            .position(|r| r.handle == 2)
        else {
            tail = &[];
            return Some(Err(Error::Window));
        };
        let (block, next) = tail.split_at(last + 1);
        tail = next;
        ordinal += block.len() as u64;
        Some(Ok(Input::Cast(start, block)))
    })
}

impl Update {
    pub(super) fn new(first: u64, block: &[FieldRecord]) -> Result<Self> {
        let parent = block.last().ok_or(Error::Window)?;
        let widths = block
            .iter()
            .map(|row| FieldWidth {
                handle: row.handle,
                bit_count: row.bit_count,
            })
            .collect();
        Ok(Self {
            fields: first..first + block.len() as u64,
            source: RecordProvenance::of(parent),
            widths,
            shapes: Vec::new(),
            frames: 0..0,
            body: None,
            possession: None,
        })
    }
}

impl Array {
    fn accepts(self, h: u32) -> bool {
        match self {
            Self::Casts => matches!(h, 3..=9 | 12 | 13),
            Self::Effects { .. } => (14..=18).contains(&h),
            Self::Targets { .. } => h == 19 || h == 20,
            Self::Locations { .. } => h == 10,
        }
    }
    fn limit(self) -> usize {
        match self {
            Self::Casts => 16,
            Self::Effects { .. } => MAX_EFFECTS,
            _ => 5,
        }
    }
    fn path(self, i: u8) -> String {
        match self {
            Self::Casts => format!("{ROOT}[{i}]"),
            Self::Locations { cast } => format!("{ROOT}[{cast}].{LOCATIONS}[{i}]"),
            Self::Effects { cast } => format!("{ROOT}[{cast}].Effects[{i}]"),
            Self::Targets { cast, effect } => {
                format!("{ROOT}[{cast}].Effects[{effect}].AffectedTargetsArray[{i}]")
            }
        }
    }
}

fn packed(bits: &mut Cursor<'_>) -> Result<u32> {
    bits.read_minimal_int_packed()
        .ok()
        .flatten()
        .ok_or(Error::Window)
}

fn raw(row: &FieldRecord) -> Result<&[u8]> {
    row.raw_bits.as_deref().ok_or(Error::Window)
}

pub(super) struct Decoder<'a> {
    pub actors: &'a Actors,
    pub accounts: &'a Accounts,
    pub schema: PacketSchema<'a>,
    pub legacy: bool,
}
pub(super) struct State {
    pub values: Arc<Values>,
    pub presence: ArrayPresence,
}

struct Element<'a> {
    index: u8,
    path: String,
    payloads: [Option<Cursor<'a>>; 21],
}
struct Projection<'a, 'b> {
    decoder: &'b Decoder<'a>,
    rows: std::slice::Iter<'a, FieldRecord>,
    ordinal: u64,
    shapes: &'b mut Vec<Shape>,
}

impl<'a> Decoder<'a> {
    pub(super) fn decode(
        &self,
        stage: &mut Stage,
        update: &mut Update,
        rows: &'a [FieldRecord],
        base: Vec<State>,
    ) -> Result<Vec<State>> {
        let (parent, children) = rows.split_last().ok_or(Error::Window)?;
        let actor = parent.actor_net_guid;
        let component = parent.object_net_guid.ok_or(Error::Actor)?;
        if (actor | component) & 1 != 0
            || actor == 0
            || component == 0
            || actor == component
            || self.schema.guid(component)
                != Some(("Comp_AbilityStatisticsReplicator", Some(actor)))
            || !self
                .actors
                .class_at(parent)
                .is_some_and(|s| s.ends_with("_PC_C"))
        {
            return Err(Error::Actor);
        }
        stage.advance(self.schema, self.legacy)?;
        if parent.handle != 2
            || parent.field_name.as_deref() != Some(ROOT)
            || !parent.value.is_none()
            || parent.compatible_checksum != Some(576_266_545)
        {
            return Err(Error::Declaration);
        }
        if !rows
            .iter()
            .all(|r| r.group_path.as_ref() == GROUP && RecordProvenance::of(r) == update.source)
        {
            return Err(Error::Window);
        }
        let bytes = raw(parent)?;
        let len = u64::from(parent.bit_count);
        let bits = Cursor::with_bit_len(bytes, len).map_err(|_| Error::Window)?;
        if !bits.matches_remaining(bytes, len) {
            return Err(Error::Window);
        }
        let mut projection = Projection {
            decoder: self,
            rows: children.iter(),
            ordinal: update.fields.start,
            shapes: &mut update.shapes,
        };
        let frames = projection.array(
            Array::Casts,
            Some(update.fields.end - 1),
            bits,
            base,
            Projection::cast,
        )?;
        if projection.rows.len() != 0 {
            return Err(Error::Window);
        }
        Ok(frames)
    }

    fn element(&self, which: Array, index: u8, bits: &mut Cursor<'a>) -> Result<Element<'a>> {
        let mut payloads = std::array::from_fn(|_| None);
        let mut last = 0;
        loop {
            let h = packed(bits)?;
            if h == 0 {
                break;
            }
            let handle = h - 1;
            if handle <= last || !which.accepts(handle) {
                return Err(Error::Window);
            }
            if self.schema.field(GROUP, handle) != signature(handle, self.legacy) {
                return Err(Error::Declaration);
            }
            let length = packed(bits)?;
            if length == 0 {
                return Err(Error::Window);
            }
            payloads[handle as usize] =
                Some(bits.sub_reader(length.into()).map_err(|_| Error::Window)?);
            last = handle;
        }
        if last == 0 {
            return Err(Error::Window);
        }
        Ok(Element {
            index,
            path: which.path(index),
            payloads,
        })
    }
}

impl<'a> Projection<'a, '_> {
    fn array<T>(
        &mut self,
        which: Array,
        ordinal: Option<u64>,
        mut bits: Cursor<'a>,
        mut base: Vec<T>,
        mut read: impl FnMut(&mut Self, Element<'a>, Option<&T>) -> Result<T>,
    ) -> Result<Vec<T>> {
        let bound = packed(&mut bits)? as usize;
        if bound > which.limit() {
            return Err(Error::Window);
        }
        base.truncate(bound);
        let position = self.shapes.len();
        self.shapes.push(Shape {
            array: which,
            capacity: bound as u8,
            ordinal,
            written: Vec::new(),
            extra_zero: false,
        });
        let mut last = 0;
        loop {
            let code = packed(&mut bits)? as usize;
            if code == 0 {
                break;
            }
            if code <= last || code > bound {
                return Err(Error::Window);
            }
            let index = code - 1;
            if index > base.len() {
                return Err(Error::Baseline);
            }
            self.shapes[position].written.push(index as u8);
            let item = self.decoder.element(which, index as u8, &mut bits)?;
            let value = read(self, item, base.get(index))?;
            if let Some(prior) = base.get_mut(index) {
                *prior = value
            } else {
                base.push(value)
            }
            last = code;
        }
        // A small set of nested arrays have an explicit no-change marker.
        if last == 0 && bound > 0 {
            if !matches!(
                (which, bound),
                (Array::Locations { .. }, 1) | (Array::Targets { .. }, 1..=3)
            ) || packed(&mut bits)? != 0
            {
                return Err(Error::Window);
            }
            self.shapes[position].extra_zero = true;
        }
        if !bits.at_end() {
            return Err(Error::Window);
        }
        if base.len() != bound {
            return Err(Error::Baseline);
        }
        Ok(base)
    }
}
