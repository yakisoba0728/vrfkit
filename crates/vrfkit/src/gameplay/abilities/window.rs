//! Read only the selected component, with all four sparse array shapes.
//! Check each projected child against its exact window in the parent.

use super::{
    Array, ArrayPresence, Effect, Error, FVector, Label, Player, RecordProvenance, Result, Shape,
    Target, Update, Values, Write, sources::Accounts,
};
use crate::gameplay::{actors::Actors, roster};
use crate::wire::{health, matches_payload};
use crate::{FieldRecord, PacketSchema};
use std::sync::Arc;
use vrf_bitio::BitReader;
use vrf_decode::{FTextTree, decode_ftext_tree};

pub(super) const GROUP: &str =
    "/Game/Characters/_Core/Comp_AbilityStatisticsReplicator.Comp_AbilityStatisticsReplicator_C";
pub(super) const ROOT: &str = "AbilityCastsThisRound";
const COMPONENT: &str = "Comp_AbilityStatisticsReplicator";
pub(super) const REPORT: &str =
    "/Game/UI/InGame/CombatReport/AbilityEffects_Strings.AbilityEffects_Strings";
pub(super) const GLOBAL: &str =
    "/Game/Characters/Global/StringTables/Characters_Global_Strings.Characters_Global_Strings";
pub(super) const MATCH: &str =
    "/Game/UI/Screens/OutOfGame/MainMenu/MatchDetails/UI_Match_Strings.UI_Match_Strings";
const TABLES: &[&str] = &[REPORT, GLOBAL, MATCH];

pub(super) fn legacy(branch: &str) -> bool {
    use vrf_decode::replicated::ModifierLayout;
    ModifierLayout::for_branch(branch) == Some(ModifierLayout::Components)
        && !branch.ends_with("-12.03")
}

// Full property names distinguish sibling members such as the two Values.
// The component reserves 25 slots. Most of them arrive incrementally.
pub(super) fn signature(handle: u32, legacy: bool) -> Option<(&'static str, u32)> {
    Some(match handle {
        2 => (ROOT, 576266545),
        3 => ("Player_11_0963330440D68BDF1A8E34B035420342", 1654862958),
        4 => ("Slot_12_22D571914FAFD5F0EBD400B7E2F28B36", 4228208913),
        5 => ("Round_22_905E6CC0448D2C6270A94C9690101E49", 2136933654),
        6 => ("RoundPhase_25_84478C0047988409FEEC9E95C15DFB02", 2267879547),
        7 => ("CastTime_4_5AE288704801A9B74D6D159DFC2BD147", 3411988874),
        8 => (
            "CastLocation_21_61F4B6BC47A10FE8CD34D29141FC9B88",
            2086392256,
        ),
        h @ (9 | 10) => (
            "EffectLocations_43_87E1E5154C2FB9C8A2D7FABF07AB5AF2",
            if h == 9 { 4177120669 } else { 157437919 },
        ),
        12 => (
            "DestroyedCount_36_5936AB33418F8A2AB3A52DBF4492CF7F",
            3570241064,
        ),
        13 => ("Effects_16_261D1D464B8B155AEE02A58E843AACB8", 4212215710),
        14 => (
            "Statistic_2_0868666A4F6501815AB301BB615B2B5C",
            if legacy { 2902927578 } else { 1046360960 },
        ),
        15 => (
            "LocalizedStat_14_C3A26F5E46CDAD94571AE6B0EDEA058B",
            1501442154,
        ),
        16 => ("Value_7_E46F38AE4D245059AF7BB09E301C3C65", 1381242086),
        17 => ("Time_8_6CD58DD7441CBD0407DD1F89FDD05167", 3277153980),
        18 => (
            "AffectedTargetsArray_29_CA57B47B4F4CB9D69F7E61865EB48BD4",
            1657992962,
        ),
        19 => (
            "AffectedPlayer_2_BAF988E34EAAE6B7A1D4758455186559",
            1155505403,
        ),
        20 => ("Value_5_203891704B7EF064EDB5528BFECC4807", 1449763166),
        _ => return None,
    })
}

/// The export grows in cohorts. Handles 9 and 10 can arrive after 12.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Stage {
    #[default]
    Absent,
    Scalars,
    Locations,
    Effects,
    Targets,
}

impl Stage {
    fn advance(&mut self, schema: PacketSchema<'_>, legacy: bool) -> Result<()> {
        let group = schema
            .0
            .get_group_by_path(GROUP)
            .ok_or(Error::Declaration)?;
        if group.fields.len() != 25 {
            return Err(Error::Declaration);
        }
        let mut mask = 0u32;
        for (slot, item) in group.fields.iter().enumerate() {
            if let Some(f) = item {
                if f.handle as usize != slot
                    || signature(f.handle, legacy) != Some((&f.name, f.compatible_checksum))
                {
                    return Err(Error::Declaration);
                }
                mask |= 1 << slot;
            }
        }
        let next = match mask {
            0x11fc => Self::Scalars,   // 2..=8, 12
            0x17fc => Self::Locations, // 2..=10, 12
            0x3f7fc => Self::Effects,  // 2..=10, 12..=17
            0x1ff7fc => Self::Targets, // 2..=10, 12..=20
            _ => return Err(Error::Declaration),
        };
        if next < *self {
            return Err(Error::Declaration);
        }
        *self = next;
        Ok(())
    }

    pub fn finish(self, branch: &str, checkpoint: bool) -> Result<()> {
        match self {
            Self::Absent | Self::Targets => Ok(()),
            Self::Locations | Self::Effects if branch.ends_with("-13.01") => Ok(()),
            Self::Locations if checkpoint && branch.ends_with("-13.02") => Ok(()),
            _ => Err(Error::Declaration),
        }
    }
}

/// Split physical fields into complete cast updates and unrelated rows.
/// A child window cannot cross a packet or skip an unrelated field.
pub(super) enum Input<'a> {
    Cast(u64, &'a [FieldRecord]),
    Other(u64, &'a FieldRecord),
}

fn selected(row: &FieldRecord) -> bool {
    row.group_path.as_ref() == GROUP
        || row
            .field_name
            .as_deref()
            .is_some_and(|s| s.starts_with(ROOT))
}

pub(super) fn inputs(
    fields: &[FieldRecord],
    offset: u64,
) -> impl Iterator<Item = Result<Input<'_>>> {
    let mut i = 0;
    std::iter::from_fn(move || {
        let row = fields.get(i)?;
        let start = i;
        let ordinal = offset + start as u64;
        i += 1;
        if !selected(row) {
            return Some(Ok(Input::Other(ordinal, row)));
        }
        while fields[i - 1].handle != 2 {
            if !fields.get(i).is_some_and(selected) {
                return Some(Err(Error::Window));
            }
            i += 1;
        }
        Some(Ok(Input::Cast(ordinal, &fields[start..i])))
    })
}

impl Update {
    pub(super) fn new(start: u64, rows: &[FieldRecord]) -> Result<Self> {
        Ok(Self {
            source: RecordProvenance::of(rows.last().ok_or(Error::Window)?),
            fields: start..start + rows.len() as u64,
            widths: rows
                .iter()
                .map(|row| super::FieldWidth {
                    handle: row.handle,
                    bit_count: row.bit_count,
                })
                .collect(),
            shapes: Vec::new(),
            frames: 0..0,
            body: None,
            possession: None,
        })
    }
}

impl Array {
    fn admits(self, h: u32) -> bool {
        match self {
            Self::Casts => matches!(h, 3..=9 | 12 | 13),
            Self::Locations { .. } => h == 10,
            Self::Effects { .. } => matches!(h, 14..=18),
            Self::Targets { .. } => matches!(h, 19 | 20),
        }
    }
    fn prefix(self) -> String {
        match self {
            Self::Casts => ROOT.to_owned(),
            Self::Locations { cast } => format!(
                "{ROOT}[{cast}].{}",
                signature(9, false).expect("fixed handle").0
            ),
            Self::Effects { cast } => format!("{ROOT}[{cast}].Effects"),
            Self::Targets { cast, effect } => {
                format!("{ROOT}[{cast}].Effects[{effect}].AffectedTargetsArray")
            }
        }
    }
}

fn raw(row: &FieldRecord) -> Result<&[u8]> {
    row.raw_bits.as_deref().ok_or(Error::Window)
}

fn packed(r: &mut BitReader<'_>) -> Result<u32> {
    r.read_minimal_int_packed()
        .ok()
        .flatten()
        .ok_or(Error::Window)
}

fn small(row: &FieldRecord) -> Result<u8> {
    let width = if row.handle == 14 { 7 } else { 8 };
    let [v] = raw(row)? else {
        return Err(Error::Window);
    };
    (row.bit_count == width && u16::from(*v) < 1 << width && row.value_i64() == Some((*v).into()))
        .then_some(*v)
        .ok_or(Error::Window)
}

fn integer(row: &FieldRecord) -> Result<i32> {
    let v = i32::from_le_bytes(raw(row)?.try_into().map_err(|_| Error::Window)?);
    (row.bit_count == 32 && row.value_i64() == Some(v.into()))
        .then_some(v)
        .ok_or(Error::Window)
}

fn float(row: &FieldRecord) -> Result<f32> {
    health::field_float(row).map_err(|_| Error::Window)
}

fn reference(row: &FieldRecord) -> Result<u32> {
    health::field_guid(row).map_err(|_| Error::Window)
}

fn vector(row: &FieldRecord) -> Result<FVector> {
    let mut r = BitReader::new(raw(row)?);
    let mut axis = || {
        r.read_f64()
            .ok()
            .filter(|v| v.is_finite())
            .ok_or(Error::Window)
    };
    let v = FVector {
        x: axis()?,
        y: axis()?,
        z: axis()?,
    };
    (row.bit_count == 192 && r.at_end() && row.value_str() == Some(v.to_string().as_str()))
        .then_some(v)
        .ok_or(Error::Window)
}

fn label(row: &FieldRecord) -> Result<Label> {
    const MAX_KEY: usize = 255;
    let max_table = TABLES.iter().map(|s| s.len()).max().expect("known tables");
    if row.bit_count as usize > 137 + (max_table + MAX_KEY + 2) * 8 {
        return Err(Error::Window);
    }
    let FTextTree::StringTable {
        flags: 0,
        table,
        key,
    } = decode_ftext_tree(raw(row)?, row.bit_count).map_err(|_| Error::Window)?
    else {
        return Err(Error::Window);
    };
    let name = TABLES
        .iter()
        .copied()
        .find(|&s| s == table.name)
        .ok_or(Error::Window)?;
    let width = 137 + (key.len() + name.len() + 2) * 8;
    if table.number != 0
        || !key.is_ascii()
        || key.contains('\0')
        || !(1..=MAX_KEY).contains(&key.len())
        || row.bit_count as usize != width
        || row.value_str() != Some(&key)
    {
        return Err(Error::Window);
    }
    Ok(Label {
        table: name,
        key: key.into(),
    })
}

struct Node<'a> {
    index: u8,
    path: String,
    members: [Option<BitReader<'a>>; 21],
}

impl<'a> Node<'a> {
    fn member(&self, h: usize) -> Option<BitReader<'a>> {
        self.members[h].clone()
    }
}

pub(super) struct Decoder<'a> {
    pub schema: PacketSchema<'a>,
    pub accounts: &'a Accounts,
    pub actors: &'a Actors,
    pub legacy: bool,
}

pub(super) struct State {
    pub values: Arc<Values>,
    pub presence: ArrayPresence,
}

struct Cursor<'a, 'b> {
    context: &'b Decoder<'a>,
    children: std::slice::Iter<'a, FieldRecord>,
    ordinal: u64,
    shapes: &'b mut Vec<Shape>,
}

impl<'a> Decoder<'a> {
    pub fn decode(
        &self,
        stage: &mut Stage,
        update: &mut Update,
        rows: &'a [FieldRecord],
        old: Vec<State>,
    ) -> Result<Vec<State>> {
        let (parent, children) = rows.split_last().ok_or(Error::Window)?;
        let actor = parent.actor_net_guid;
        let obj = parent.object_net_guid.ok_or(Error::Actor)?;
        if actor == 0
            || actor & 1 != 0
            || obj == 0
            || obj & 1 != 0
            || obj == actor
            || self.schema.guid(obj) != Some((COMPONENT, Some(actor)))
            || !self
                .actors
                .class_at(parent)
                .is_some_and(|path| path.ends_with("_PC_C"))
        {
            return Err(Error::Actor);
        }
        stage.advance(self.schema, self.legacy)?;
        if parent.handle != 2
            || !parent.value.is_none()
            || parent.field_name.as_deref() != Some(ROOT)
            || parent.compatible_checksum != Some(576266545)
        {
            return Err(Error::Declaration);
        }
        if rows
            .iter()
            .any(|r| r.group_path.as_ref() != GROUP || RecordProvenance::of(r) != update.source)
        {
            return Err(Error::Window);
        }
        let bytes = raw(parent)?;
        let r =
            BitReader::with_bit_len(bytes, parent.bit_count.into()).map_err(|_| Error::Window)?;
        if !matches_payload(r.clone(), bytes, parent.bit_count) {
            return Err(Error::Window);
        }
        let mut cursor = Cursor {
            context: self,
            children: children.iter(),
            ordinal: update.fields.start,
            shapes: &mut update.shapes,
        };
        let positions = cursor.array(
            r,
            Array::Casts,
            Some(update.fields.end - 1),
            old,
            |c, n, prior| c.cast(n, prior),
        )?;
        if cursor.children.len() != 0 {
            return Err(Error::Window);
        }
        Ok(positions)
    }
}

impl<'a> Cursor<'a, '_> {
    fn node(
        &self,
        r: &mut BitReader<'a>,
        array: Array,
        index: u8,
        prefix: &str,
    ) -> Result<Node<'a>> {
        let mut node = Node {
            index,
            path: format!("{prefix}[{index}]"),
            members: std::array::from_fn(|_| None),
        };
        let mut previous = None;
        while let Some(h) = packed(r)?.checked_sub(1) {
            if !array.admits(h) || previous.is_some_and(|k| k >= h) {
                return Err(Error::Window);
            }
            if self.context.schema.field(GROUP, h) != signature(h, self.context.legacy) {
                return Err(Error::Declaration);
            }
            let width = packed(r)?;
            if width == 0 {
                return Err(Error::Window);
            }
            node.members[h as usize] = Some(r.sub_reader(width.into()).map_err(|_| Error::Window)?);
            previous = Some(h);
        }
        previous.ok_or(Error::Window)?;
        Ok(node)
    }

    // Each capacity is the largest observed on the corresponding branch.
    // Replacing a shorter list drops its suffix. Appends must fill every
    // newly announced position, including after a clear.
    fn array<T>(
        &mut self,
        mut r: BitReader<'a>,
        array: Array,
        ordinal: Option<u64>,
        mut values: Vec<T>,
        mut apply: impl FnMut(&mut Self, &Node<'a>, Option<&T>) -> Result<T>,
    ) -> Result<Vec<T>> {
        let limit = match array {
            Array::Casts => 16,
            Array::Effects { .. } => super::MAX_EFFECTS as u32,
            Array::Locations { .. } | Array::Targets { .. } => 5,
        };
        let capacity = packed(&mut r)?;
        if capacity > limit {
            return Err(Error::Window);
        }
        values.truncate(capacity as usize);
        let shape = self.shapes.len();
        self.shapes.push(Shape {
            array,
            ordinal,
            capacity: capacity as u8,
            written: Vec::new(),
            extra_zero: false,
        });
        let prefix = array.prefix();
        let mut next = 0;
        while let Some(n) = packed(&mut r)?.checked_sub(1) {
            if n < next || n >= capacity {
                return Err(Error::Window);
            }
            let index = n as usize;
            if index > values.len() {
                return Err(Error::Baseline);
            }
            self.shapes[shape].written.push(n as u8);
            let node = self.node(&mut r, array, n as u8, &prefix)?;
            let value = apply(self, &node, values.get(index))?;
            if index == values.len() {
                values.push(value)
            } else {
                values[index] = value
            }
            next = n + 1;
        }
        // A nonempty array with no writes always has a second packed
        // zero, and occurs on only two branches. A clear never has it.
        if capacity != 0 && next == 0 {
            if !matches!(
                (array, capacity),
                (Array::Locations { .. }, 1) | (Array::Targets { .. }, 1..=3)
            ) || packed(&mut r)? != 0
            {
                return Err(Error::Window);
            }
            self.shapes[shape].extra_zero = true;
        }
        if !r.at_end() {
            return Err(Error::Window);
        }
        if values.len() != capacity as usize {
            return Err(Error::Baseline);
        }
        Ok(values)
    }

    fn physical(
        &mut self,
        node: &Node<'a>,
        h: usize,
        window: BitReader<'a>,
    ) -> Result<&'a FieldRecord> {
        let row = self.children.next().ok_or(Error::Window)?;
        let name = signature(h as u32, self.context.legacy)
            .ok_or(Error::Declaration)?
            .0;
        let suffix = row
            .field_name
            .as_deref()
            .and_then(|s| s.strip_prefix(&node.path));
        let named = if h == 10 {
            suffix == Some("")
        } else {
            suffix.and_then(|s| s.strip_prefix('.')) == Some(name)
        };
        if !named
            || row.handle != h as u32
            || row.compatible_checksum.is_some()
            || !matches_payload(window, raw(row)?, row.bit_count)
            || row.value.is_none() != (h == 9)
        {
            return Err(Error::Window);
        }
        self.ordinal += 1;
        Ok(row)
    }

    fn field<T: Clone>(
        &mut self,
        node: &Node<'a>,
        h: usize,
        old: Option<&Write<T>>,
        read: fn(&FieldRecord) -> Result<T>,
    ) -> Result<Write<T>> {
        let Some(window) = node.member(h) else {
            return old.cloned().ok_or(Error::Baseline);
        };
        let ordinal = self.ordinal;
        Ok(Write {
            ordinal,
            value: read(self.physical(node, h, window)?)?,
        })
    }

    fn player(&mut self, node: &Node<'a>, prior: Option<&Values>) -> Result<Write<Option<Player>>> {
        let Some(window) = node.member(3) else {
            return prior.map(|v| v.player).ok_or(Error::Baseline);
        };
        let ordinal = self.ordinal;
        let row = self.physical(node, 3, window)?;
        let subject = roster::read_account(row).ok_or(Error::Window)?;
        let value = self.context.accounts.resolve(
            &subject,
            RecordProvenance::of(row),
            ordinal,
            self.context.actors,
        );
        Ok(Write { ordinal, value })
    }

    fn cast(&mut self, n: &Node<'a>, prior: Option<&State>) -> Result<State> {
        // A complete scalar replacement starts with no inherited subarrays,
        // even if it also supplies a partial update for an effect.
        let reset = [3, 4, 5, 6, 7, 8, 12]
            .iter()
            .all(|&h| n.members[h].is_some());
        let prior = prior.filter(|_| !reset);
        let mut presence = prior.map(|s| s.presence).unwrap_or_default();
        let p = prior.map(|s| s.values.as_ref());
        let player = self.player(n, p)?;
        let slot = self.field(n, 4, p.map(|v| &v.slot), small)?;
        let round = self.field(n, 5, p.map(|v| &v.round), integer)?;
        let round_phase = self.field(n, 6, p.map(|v| &v.round_phase), small)?;
        let cast_time = self.field(n, 7, p.map(|v| &v.cast_time), float)?;
        let location = self.field(n, 8, p.map(|v| &v.location), vector)?;
        let mut locations = p.map(|v| v.locations.clone()).unwrap_or_default();
        let cast = n.index;
        if let Some(r) = n.member(9) {
            presence.locations = true;
            let ordinal = self.ordinal;
            self.physical(n, 9, r.clone())?;
            locations = self.array(
                r,
                Array::Locations { cast },
                Some(ordinal),
                locations,
                |c, n, old| c.field(n, 10, old, vector),
            )?;
        }
        let destroyed = self.field(n, 12, p.map(|v| &v.destroyed), integer)?;
        let mut effects = p.map(|v| v.effects.clone()).unwrap_or_default();
        if let Some(r) = n.member(13) {
            presence.effects = true;
            effects = self.array(r, Array::Effects { cast }, None, effects, |c, n, old| {
                if n.members[18].is_some() {
                    presence.targets[n.index as usize] = true;
                }
                c.effect(cast, n, old)
            })?;
            presence.targets[effects.len()..].fill(false);
        }
        let values = Arc::new(Values {
            player,
            slot,
            round,
            round_phase,
            cast_time,
            location,
            destroyed,
            locations,
            effects,
        });
        Ok(State { values, presence })
    }

    fn effect(&mut self, cast: u8, n: &Node<'a>, p: Option<&Effect>) -> Result<Effect> {
        let statistic = self.field(n, 14, p.map(|v| &v.statistic), small)?;
        let label = self.field(n, 15, p.map(|v| &v.label), label)?;
        let value = self.field(n, 16, p.map(|v| &v.value), float)?;
        let time = self.field(n, 17, p.map(|v| &v.time), float)?;
        let mut targets = p.map(|v| v.targets.clone()).unwrap_or_default();
        if let Some(r) = n.member(18) {
            targets = self.array(
                r,
                Array::Targets {
                    cast,
                    effect: n.index,
                },
                None,
                targets,
                |c, n, old| {
                    Ok(Target {
                        player_state: c.field(n, 19, old.map(|t| &t.player_state), reference)?,
                        value: c.field(n, 20, old.map(|t| &t.value), float)?,
                    })
                },
            )?;
        }
        Ok(Effect {
            statistic,
            label,
            value,
            time,
            targets,
        })
    }
}
