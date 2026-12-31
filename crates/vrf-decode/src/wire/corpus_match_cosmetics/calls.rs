#![forbid(unsafe_code)]

//! Parameter rows keep the outer function handle. Named arguments resolve
//! through the inherited declaration. The two handle-only modifiers instead
//! require the complete live set of candidate parameter groups to agree.

use super::{eligible, install};
use crate::{
    Catalog, FTextTree,
    reflection::{Body, Decoder, Name, ParameterKind, Value},
    replicated::value,
    wire::{checks::component, same_source},
};
use vrf_data::reflection::HandleModifier;
use vrf_records::{FieldRecord, FieldValue, PacketSchema, Registry};

pub(super) fn omitted(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
) -> Option<FieldValue> {
    let call = Decoder::from(catalog.build)
        .method_call(
            schema,
            catalog.scope,
            std::slice::from_ref(row),
            row.raw_bits.as_deref()?,
            row.bit_count,
        )
        .ok()?;
    // A nine-bit empty parameter list conveys no winning-team reference.
    (call.method.body == Body::Omitted).then(|| {
        FieldValue::Str(
            r#"{"method":"ClientOnWinningTeam","body":"omitted","arguments":[]}"#.into(),
        )
    })
}

pub(super) fn character_path(path: &str) -> bool {
    path.strip_prefix("/Game/Characters/").is_some_and(|rest| {
        rest.split('/')
            .all(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
    })
}

// The table stream contains one row per argument. Refuse to treat the
// prefix of a longer call as an observed shape. A repeated head starts a
// separate call, even when both were carried by the same packet.
fn extra_argument(tail: &[FieldRecord], count: usize) -> bool {
    tail.get(count).is_some_and(|row| {
        let head = &tail[0];
        same_source(head, row) && head.handle == row.handle && row.field_name != head.field_name
    })
}

pub(super) fn class(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    tail: &mut [FieldRecord],
    remaining: &mut usize,
) -> Option<()> {
    if extra_argument(tail, 3) {
        return None;
    }
    let rows = tail.first_chunk_mut::<3>()?;
    let first = &rows[0];
    let decoder = Decoder::from(catalog.build);
    let argument = |index: usize| {
        let row = &rows[index];
        if !eligible(row) || !same_source(first, row) || row.handle != first.handle {
            return None;
        }
        let update = decoder.scalar(schema, row, catalog.scope)?.ok()?;
        (update.binding.field_handle() as usize == index).then_some(update.value)
    };
    let Value::Name(Name::Inline {
        text: package,
        number: 0,
    }) = argument(0)?
    else {
        return None;
    };
    let Value::Name(Name::Inline {
        text: asset,
        number: 0,
    }) = argument(1)?
    else {
        return None;
    };
    let Value::String(subpath) = argument(2)? else {
        return None;
    };
    if !character_path(&package)
        || asset.strip_suffix("_C")? != package.rsplit('/').next()?
        || !subpath.is_empty()
        || rows[2].bit_count != 32
    {
        return None;
    }
    install(
        rows,
        [package, asset, subpath].map(FieldValue::Str),
        remaining,
    );
    Some(())
}

pub(super) fn modifier(
    catalog: Catalog,
    registry: &Registry,
    tail: &mut [FieldRecord],
    remaining: &mut usize,
) -> Option<()> {
    let head = tail.first()?;
    let receiver = &head.group_path;
    let modifier = catalog.handle_modifier(receiver)?;
    let schema = registry.packet_schema();
    if head.compatible_checksum.is_some()
        || head.bit_count != 8
        || component(schema, head)? != modifier.component()
        || !modifier.supported(
            registry.groups().iter().map(|g| g.path.as_str()),
            |path| schema.slot_count(path),
            |path, h| schema.field(path, h),
        )
    {
        return None;
    }

    // A lone h0 is measured only for the boolean input modifier. A present
    // h1 must prove its own declaration and source before either cell changes.
    let second = tail
        .get(1)
        .filter(|row| row.field_name.as_deref() == Some("ClientNotifyValueChanged._h1"));
    if extra_argument(tail, if second.is_some() { 2 } else { 1 }) {
        return None;
    }
    let mask = if second.is_some() { 3 } else { 1 };
    let function = schema.field(receiver, head.handle)?;
    let slots = schema.slot_count(receiver)?;
    let method = catalog.methods(receiver, head.handle).find(|m| {
        (m.name, m.compatible_checksum) == function
            && m.name == "ClientNotifyValueChanged"
            && m.component
            && m.slots == slots
            && m.transmitted == mask
            && m.parameters == Some(modifier.parameters())
    })?;
    let argument = |row: &FieldRecord, h| {
        let parameter = catalog.parameter(method, h)?;
        if schema.field(parameter.group, h)? != (parameter.name, parameter.compatible_checksum) {
            return None;
        }
        let ParameterKind::Scalar(kind) = parameter.kind else {
            return None;
        };
        value::decode(row.raw_bits.as_deref()?, row.bit_count, kind).ok()
    };
    let Value::NetGuid(id) = argument(head, 0)? else {
        return None;
    };
    if id == 0 || id & 1 != 0 {
        return None;
    }
    let caller = FieldValue::I64(id.into());
    let Some(row) = second else {
        install(tail, [caller], remaining);
        return Some(());
    };
    if !eligible(row)
        || row.compatible_checksum.is_some()
        || !same_source(head, row)
        || row.handle != head.handle
    {
        return None;
    }
    let change = match (modifier, row.bit_count, argument(row, 1)?) {
        (HandleModifier::GhostInput, 1, Value::Flag(v)) => FieldValue::Bool(v),
        (HandleModifier::CharacterChange, 689 | 713, Value::Text(tree)) => {
            let FTextTree::StringTable {
                flags: 0,
                table,
                key,
            } = tree.as_ref()
            else {
                return None;
            };
            let (path, name) = table.name.split_once('.')?;
            if table.number != 0
                || !character_path(path)
                || path.rsplit('/').next()? != name
                || key.is_empty()
                || !key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            {
                return None;
            }
            FieldValue::Str(tree.to_json())
        }
        _ => return None,
    };
    install(tail, [caller, change], remaining);
    Some(())
}
