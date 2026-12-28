//! Checked physical arguments of EffectManager calls. Parent RPC handles
//! differ from parameter handles, and tagged values have two more children.
use crate::{
    FieldRecord, PacketSchema,
    wire::{EffectSource, Tagged},
};
use vrf_bitio::BitReader;
use vrf_decode::{EffectArrayKind, decode_effect_blob_json};

/// Look up a typed member from an already validated ServerActiveEffects
/// window. Indices in its tag table are local to this replay pass.
pub(super) fn tagged<T: Copy>(
    schema: PacketSchema<'_>,
    values: Option<&[Tagged<T>]>,
    name: &str,
) -> Option<T> {
    let mut found = values?
        .iter()
        .filter(|v| schema.field("NetworkGameplayTagNodeIndex", v.tag_index) == Some((name, 0)));
    let value = found.next()?.value;
    found.next().is_none().then_some(value)
}

pub(super) fn source(f: &FieldRecord, expected: EffectSource) -> Option<()> {
    if f.bit_count != expected.bit_count()
        || (!f.value.is_none() && f.value_str() != Some(expected.as_str()))
    {
        return None;
    }
    let raw = f.raw_bits.as_deref()?;
    match expected {
        EffectSource::IndexedZero => (raw == [1, 0]).then_some(()),
        EffectSource::DedicatedServerWorld => {
            let mut reader = window(f)?;
            if reader.read_bit().ok()?
                || reader.read_i32().ok()? != expected.as_str().len() as i32 + 1
            {
                return None;
            }
            for byte in expected.as_str().bytes().chain([0]) {
                if reader.read_u8().ok()? != byte {
                    return None;
                }
            }
            (reader.read_i32().ok()? == 0 && reader.at_end()).then_some(())
        }
        _ => None,
    }
}

pub(super) fn raw_id(f: &FieldRecord) -> Option<i64> {
    Some(i64::from_le_bytes(f.raw_bits.as_deref()?.try_into().ok()?))
}

pub(super) fn id(f: &FieldRecord) -> Option<i64> {
    let n = raw_id(f)?;
    (f.bit_count == 64 && n > 0 && (f.value.is_none() || f.value_i64() == Some(n))).then_some(n)
}

fn window(f: &FieldRecord) -> Option<BitReader<'_>> {
    let bits = f.bit_count;
    let raw = f.raw_bits.as_deref()?;
    if raw.len() != bits.div_ceil(8) as usize || (bits % 8 != 0 && raw.last()? >> (bits % 8) != 0) {
        return None;
    }
    BitReader::with_bit_len(raw, bits.into()).ok()
}

fn packed(r: &mut BitReader<'_>) -> Option<u32> {
    r.read_minimal_int_packed().ok()?
}

fn object(r: &mut BitReader<'_>) -> Option<u32> {
    let width = packed(r)?;
    let start = r.position();
    let value = packed(r)?;
    (r.position() == start + u64::from(width)).then_some(value)
}

pub(super) enum Pair {
    Context(u32),
    Location([f64; 3]),
    Duration(f32),
}

pub(super) fn pair(f: &FieldRecord, s: PacketSchema<'_>, slot: u32) -> Option<Pair> {
    let (kind, name, child1, child2) = match slot {
        2 => (
            EffectArrayKind::Float,
            "FXC.Duration",
            ("58", 2145146086),
            ("Float", 3654548506),
        ),
        6 => (
            EffectArrayKind::Vector,
            "FXC.FinalLocation",
            ("58", 359220249),
            ("59", 364538706),
        ),
        10 => (
            EffectArrayKind::Object,
            "FXC.EffectContext",
            ("58", 1012937640),
            ("100", 2873024973),
        ),
        _ => return None,
    };
    if s.field(super::PARAMS, slot + 1) != Some(child1)
        || s.field(super::PARAMS, slot + 2) != Some(child2)
    {
        return None;
    }
    let mut r = window(f)?;
    if packed(&mut r)? != 1 || packed(&mut r)? != 1 || packed(&mut r)? != slot + 2 {
        return None;
    }
    let tag = object(&mut r)?;
    if s.field("NetworkGameplayTagNodeIndex", tag) != Some((name, 0)) || packed(&mut r)? != slot + 3
    {
        return None;
    }
    let value = match kind {
        EffectArrayKind::Object => Pair::Context(object(&mut r)?),
        EffectArrayKind::Float => {
            if packed(&mut r)? != 32 {
                return None;
            }
            let n = r.read_f32().ok()?;
            Pair::Duration(n.is_finite().then_some(n)?)
        }
        EffectArrayKind::Vector => {
            if packed(&mut r)? != 192 {
                return None;
            }
            let v = [r.read_f64().ok()?, r.read_f64().ok()?, r.read_f64().ok()?];
            Pair::Location(v.into_iter().all(f64::is_finite).then_some(v)?)
        }
    };
    if packed(&mut r)? != 0 || packed(&mut r)? != 0 || !r.at_end() {
        return None;
    }
    if !f.value.is_none()
        && f.value_str()?
            != decode_effect_blob_json(kind, f.raw_bits.as_deref()?, f.bit_count).ok()?
    {
        return None;
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        FieldValue,
        gameplay::tests::{declaration, group, packed, packet},
    };
    use vrf_schema::NetGuidCache;

    fn row(bytes: Vec<u8>) -> FieldRecord {
        FieldRecord {
            bit_count: bytes.len() as u32 * 8,
            raw_bits: Some(bytes.into()),
            value: FieldValue::None,
            ..declaration(1, 2, 0)
        }
    }
    fn context(tag: &str) -> NetGuidCache {
        let mut c = NetGuidCache::new();
        group(
            &mut c,
            1,
            super::super::PARAMS,
            &[(7, "58", 359220249), (8, "59", 364538706)],
        );
        group(&mut c, 2, "NetworkGameplayTagNodeIndex", &[(9, tag, 0)]);
        c
    }
    #[test]
    fn snapshot_arguments_follow_the_local_tag_table_and_never_default_to_zero() {
        let cache = context("FXC.Duration");
        let schema = packet(&cache, &[], &[]).schema;
        let duration = Tagged {
            tag_index: 9,
            value: 7_f32,
        };
        let select = |v: &[Tagged<f32>]| tagged(schema, Some(v), "FXC.Duration");
        assert_eq!(select(&[duration]), Some(7.));
        assert_eq!(select(&[duration, duration]), None);
        assert_eq!(
            select(&[Tagged {
                tag_index: 10,
                value: 7.
            }]),
            None
        );
        assert_eq!(select(&[]), None);
        assert_eq!(tagged(schema, Some(&[duration]), "FXC.EffectContext"), None);
        let cache = context("FXC.EffectContext");
        let schema = packet(&cache, &[], &[]).schema;
        let flags = [Tagged {
            tag_index: 9,
            value: 0u32,
        }];
        assert_eq!(tagged(schema, Some(&flags), "FXC.EffectContext"), Some(0));
        assert_eq!(tagged::<u32>(schema, None, "FXC.EffectContext"), None);
    }

    fn vector_pair(x: f64) -> Vec<u8> {
        let mut raw: Vec<u8> = [1, 1, 8, 8, 9, 9, 192]
            .into_iter()
            .flat_map(packed)
            .collect();
        raw.extend([x, 2., 3.].into_iter().flat_map(f64::to_le_bytes));
        raw.extend([0, 0]);
        raw
    }

    #[test]
    fn location_needs_a_complete_finite_pair_with_the_exact_tag() {
        let c = context("FXC.FinalLocation");
        let s = packet(&c, &[], &[]).schema;
        let mut raw = vector_pair(1.);
        let f = row(raw.clone());
        assert!(matches!(pair(&f, s, 6), Some(Pair::Location([1., 2., 3.]))));
        let swapped = context("FXC.OtherLocation");
        assert!(pair(&f, packet(&swapped, &[], &[]).schema, 6).is_none());
        assert!(pair(&f, s, 10).is_none());
        assert!(pair(&row(vector_pair(f64::NAN)), s, 6).is_none());
        raw.push(0);
        assert!(pair(&row(raw.clone()), s, 6).is_none());
        raw.truncate(raw.len() - 2);
        assert!(pair(&row(raw), s, 6).is_none());
    }

    #[test]
    fn command_id_and_source_reject_padding_and_projection_conflicts() {
        let mut id_row = row(15i64.to_le_bytes().to_vec());
        assert_eq!(id(&id_row), Some(15));
        id_row.value = FieldValue::I64(16);
        assert_eq!(raw_id(&id_row), Some(15));
        assert_eq!(id(&id_row), None);
        let mut f = row(vec![1, 0]);
        f.bit_count = 9;
        assert!(source(&f, EffectSource::IndexedZero).is_some());
        assert!(source(&f, EffectSource::DedicatedServerWorld).is_none());
        f.raw_bits = Some(vec![1, 2].into());
        assert!(source(&f, EffectSource::IndexedZero).is_none());
    }
}
