#![forbid(unsafe_code)]

//! Child row values are useful only after corroborating name, width and
//! exact bits. A complete set of scalar writes resets all optional arrays.
use super::{
    Array, Element, Error, GLOBAL, MATCH, Projection, REPORT, Result, State, raw, signature,
};
use crate::{
    RecordProvenance,
    abilities::{Effect, FVector, Label, Target, Values, Write},
    roster,
};
use std::sync::Arc;
use vrf_base::Cursor;
use vrf_decode::{FTextTree, decode_ftext_tree, wire::health};
use vrf_records::FieldRecord;

fn byte(row: &FieldRecord) -> Result<u8> {
    let [v] = raw(row)? else {
        return Err(Error::Window);
    };
    let width = if row.handle == 14 { 7 } else { 8 };
    if row.bit_count != width
        || u16::from(*v) >= (1 << width)
        || row.value_i64() != Some(i64::from(*v))
    {
        return Err(Error::Window);
    }
    Ok(*v)
}
fn float(row: &FieldRecord) -> Result<f32> {
    health::field_float(row).map_err(|_| Error::Window)
}
fn int(row: &FieldRecord) -> Result<i32> {
    health::field_int(row).map_err(|_| Error::Window)
}
fn vector(row: &FieldRecord) -> Result<FVector> {
    crate::checked_location(row).ok_or(Error::Window)
}

fn label(row: &FieldRecord) -> Result<Label> {
    const TABLES: [&str; 3] = [REPORT, GLOBAL, MATCH];
    let max = TABLES.iter().map(|t| t.len()).max().unwrap_or_default();
    let size = row.bit_count as usize;
    if size > 137 + 8 * (max + 257) {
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
    let path = TABLES
        .into_iter()
        .find(|&name| name == table.name)
        .ok_or(Error::Window)?;
    if table.number != 0
        || !(1..=255).contains(&key.len())
        || !key.is_ascii()
        || key.contains('\0')
        || size != 137 + 8 * (key.len() + path.len() + 2)
        || row.value_str() != Some(&key)
    {
        return Err(Error::Window);
    }
    Ok(Label {
        table: path,
        key: key.into(),
    })
}

impl<'a> Projection<'a, '_> {
    fn consume(
        &mut self,
        item: &Element<'a>,
        slot: usize,
        bits: &Cursor<'a>,
    ) -> Result<&'a FieldRecord> {
        let field = self.rows.next().ok_or(Error::Window)?;
        let expected = signature(slot as u32, self.decoder.legacy)
            .ok_or(Error::Declaration)?
            .0;
        let suffix = field
            .field_name
            .as_deref()
            .and_then(|s| s.strip_prefix(&item.path))
            .ok_or(Error::Window)?;
        let named = if slot == 10 {
            suffix.is_empty()
        } else {
            suffix.strip_prefix('.') == Some(expected)
        };
        if field.handle != slot as u32
            || !named
            || field.compatible_checksum.is_some()
            || field.value.is_none() != (slot == 9)
            || !bits.matches_remaining(raw(field)?, u64::from(field.bit_count))
        {
            return Err(Error::Window);
        }
        self.ordinal += 1;
        Ok(field)
    }

    fn scalar<T: Clone>(
        &mut self,
        item: &Element<'a>,
        slot: usize,
        prior: Option<&Write<T>>,
        decode: impl FnOnce(&FieldRecord) -> Result<T>,
    ) -> Result<Write<T>> {
        if let Some(bits) = &item.payloads[slot] {
            let ordinal = self.ordinal;
            let value = decode(self.consume(item, slot, bits)?)?;
            Ok(Write { ordinal, value })
        } else {
            prior.cloned().ok_or(Error::Baseline)
        }
    }

    pub(super) fn cast(&mut self, mut item: Element<'a>, old: Option<&State>) -> Result<State> {
        let full = [3, 4, 5, 6, 7, 8, 12]
            .into_iter()
            .all(|h| item.payloads[h].is_some());
        let old = old.filter(|_| !full);
        let mut presence = old.map(|s| s.presence).unwrap_or_default();
        let base = old.map(|s| s.values.as_ref());
        let cast = item.index;
        let context = self.decoder;
        let ordinal = self.ordinal;
        let player = self.scalar(&item, 3, base.map(|v| &v.player), |r| {
            let id = roster::read_account(r).ok_or(Error::Window)?;
            Ok(context
                .accounts
                .resolve(&id, RecordProvenance::of(r), ordinal, context.actors))
        })?;
        let slot = self.scalar(&item, 4, base.map(|v| &v.slot), byte)?;
        let round = self.scalar(&item, 5, base.map(|v| &v.round), int)?;
        let round_phase = self.scalar(&item, 6, base.map(|v| &v.round_phase), byte)?;
        let cast_time = self.scalar(&item, 7, base.map(|v| &v.cast_time), float)?;
        let location = self.scalar(&item, 8, base.map(|v| &v.location), vector)?;
        let mut locations = base.map(|v| v.locations.clone()).unwrap_or_default();
        if let Some(bits) = item.payloads[9].take() {
            let field = self.ordinal;
            self.consume(&item, 9, &bits)?;
            presence.locations = true;
            locations = self.array(
                Array::Locations { cast },
                Some(field),
                bits,
                locations,
                |p, v, b| p.scalar(&v, 10, b, vector),
            )?;
        }
        let destroyed = self.scalar(&item, 12, base.map(|v| &v.destroyed), int)?;
        let mut effects = base.map(|v| v.effects.clone()).unwrap_or_default();
        if let Some(bits) = item.payloads[13].take() {
            presence.effects = true;
            effects = self.array(Array::Effects { cast }, None, bits, effects, |p, v, b| {
                presence.targets[v.index as usize] |= v.payloads[18].is_some();
                p.effect(cast, v, b)
            })?;
            presence.targets[effects.len()..].fill(false);
        }
        Ok(State {
            presence,
            values: Arc::new(Values {
                player,
                slot,
                round,
                round_phase,
                cast_time,
                location,
                destroyed,
                locations,
                effects,
            }),
        })
    }

    fn effect(&mut self, cast: u8, mut item: Element<'a>, base: Option<&Effect>) -> Result<Effect> {
        let statistic = self.scalar(&item, 14, base.map(|v| &v.statistic), byte)?;
        let label = self.scalar(&item, 15, base.map(|v| &v.label), label)?;
        let value = self.scalar(&item, 16, base.map(|v| &v.value), float)?;
        let time = self.scalar(&item, 17, base.map(|v| &v.time), float)?;
        let mut targets = base.map(|v| v.targets.clone()).unwrap_or_default();
        if let Some(bits) = item.payloads[18].take() {
            let which = Array::Targets {
                cast,
                effect: item.index,
            };
            targets = self.array(which, None, bits, targets, |p, v, b| {
                let player_state = p.scalar(&v, 19, b.map(|t| &t.player_state), |r| {
                    health::field_guid(r).map_err(|_| Error::Window)
                })?;
                let value = p.scalar(&v, 20, b.map(|t| &t.value), float)?;
                Ok(Target {
                    player_state,
                    value,
                })
            })?;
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
